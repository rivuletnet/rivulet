//! One client HTTP/2 connection with the official client's behaviour
//! (net/spdy/spdy_session.cc): initial frames, SETTINGS ACK, PING handling,
//! flow-control thresholds, stream concurrency and GOAWAY draining.
//!
//! A reader task parses frames from the TLS stream, a writer task drains the
//! frame queues into it, and stream handles exchange buffers through the
//! shared state. Frame headers are written into the payload buffer's headroom.
use super::{
    frame::{self, ErrorCode, Head},
    hpack::{Decoder, Encoder},
    priority::{Dependencies, SpdyPriority},
};
use crate::rand;
use rivulet_core::{
    buf::{AllocHint, Buf, BufPool},
    cancel::CancellationToken,
    flow::ConnectObservation,
    session::{SessionPhase, SessionProtocol, SessionSignal, SessionTrace},
    stream::{RecvStream, SendStream},
};
use rivulet_transport::pool::SessionState;
use std::{
    collections::{HashMap, VecDeque},
    fmt, io,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard},
    task::{Context, Poll, Waker},
    time::Duration,
};
use tokio::{
    sync::{Notify, watch},
    time::{Instant, sleep_until},
};

/// HEADER_TABLE_SIZE we advertise.
pub(crate) const HEADER_TABLE_SIZE: u32 = 65536;
/// The receive windows a connection advertises: for each stream (SETTINGS)
/// and for the connection (its first WINDOW_UPDATE). They bound how much the
/// server may send that nothing has read yet, which stays in memory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Windows {
    pub(crate) stream: u32,
    pub(crate) conn: u32,
}

impl Windows {
    /// The official client's (`naive_proxy_bin.cc`): 64 MiB per stream,
    /// 128 MiB for the connection.
    pub(crate) const OFFICIAL: Self = Self {
        stream: 64 << 20,
        conn: 128 << 20,
    };
    /// Under a hard memory limit (an iOS network extension,
    /// [`rivulet_core::component::BuildContext::compact`]): 2 MiB per stream,
    /// 4 MiB for the connection. What a slow reader leaves buffered stays
    /// under 4 MiB; at a 200 ms round trip the connection still carries about
    /// 160 Mbit/s. Measured in an iOS network extension: with the official
    /// windows a video's worth of buffering took the extension past 200 MB,
    /// with Chrome's (6 and 15 MiB) it peaked near 49 MB, with these near 36
    /// MB.
    pub(crate) const COMPACT: Self = Self {
        stream: 2 << 20,
        conn: 4 << 20,
    };

    // On a high-BDP path the peer can spend the remaining half window before
    // the update arrives. Compact mode batches 256 KiB per stream and 512 KiB
    // per connection unless the usual timeout comes first.
    fn update_due(self, window: u32, consumed: i64, elapsed: Duration) -> bool {
        if elapsed >= WINDOW_UPDATE_DELAY {
            return true;
        }
        if self == Self::COMPACT {
            consumed >= i64::from(window / 8)
        } else {
            consumed > i64::from(window / 2)
        }
    }
}
/// MAX_HEADER_LIST_SIZE we advertise.
pub(crate) const MAX_HEADER_LIST: u32 = 256 << 10;
/// Concurrency assumed before the peer's SETTINGS (`kInitialMaxConcurrentStreams`).
pub(crate) const INITIAL_MAX_STREAMS: usize = 100;
/// Upper bound on the peer's MAX_CONCURRENT_STREAMS (`kMaxConcurrentStreamLimit`).
pub(crate) const MAX_STREAMS_LIMIT: usize = 256;
/// Idle reading time after which HEADERS or DATA are preceded by a PING
/// (`kSpdyDefaultConnectionAtRiskOfLossSeconds`).
pub(crate) const PREFACE_PING_AFTER: Duration = Duration::from_secs(10);
/// Time to wait for a read after a PING (`kHungIntervalSeconds`).
pub(crate) const HUNG_INTERVAL: Duration = Duration::from_secs(10);
/// Small window updates are held at most this long
/// (`kDefaultTimeToBufferSmallWindowUpdates`).
pub(crate) const WINDOW_UPDATE_DELAY: Duration = Duration::from_secs(5);
/// A stream accepts another write while less than this is queued.
const SEND_QUEUE_LIMIT: usize = 256 << 10;
/// Control frames queued for the writer before reading stops.
const CONTROL_LIMIT: usize = 1024;
/// Largest batch one writer pass hands to TLS before rechecking the queues.
const WRITE_BATCH: usize = 256 << 10;
/// Flow-control windows before SETTINGS (RFC 9113 Section 6.9.2).
const DEFAULT_WINDOW: i64 = 65535;

/// Why a stream or the connection stopped.
#[derive(Debug, Clone)]
pub(crate) enum StreamError {
    /// The request was never processed (GOAWAY or a draining session): safe to retry.
    Refused,
    /// The peer reset the stream with this error code.
    Reset(u32),
    /// The connection is closed.
    Closed(Arc<str>),
}

impl fmt::Display for StreamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused => f.write_str("stream refused before processing"),
            Self::Reset(code) => write!(f, "stream reset by peer (error code {code})"),
            Self::Closed(reason) => write!(f, "HTTP/2 connection closed: {reason}"),
        }
    }
}
impl std::error::Error for StreamError {}

impl StreamError {
    /// The error as reported through stream halves.
    pub(crate) fn io(&self) -> io::Error {
        let kind = match self {
            Self::Refused | Self::Reset(_) => io::ErrorKind::ConnectionReset,
            Self::Closed(_) => io::ErrorKind::ConnectionAborted,
        };
        io::Error::new(kind, self.clone())
    }
}

/// A request to open a stream.
#[derive(Debug, Clone)]
pub(crate) struct Request {
    /// Pseudo-headers then regular headers, in wire order.
    pub(crate) headers: Vec<(String, String)>,
    /// Scheduling priority (also selects the weight on the wire).
    pub(crate) priority: SpdyPriority,
    /// Sets END_STREAM on HEADERS (requests without a body).
    pub(crate) end_stream: bool,
}

/// A final (non-1xx) response.
#[derive(Debug, Clone)]
pub(crate) struct Response {
    /// The `:status` code.
    pub(crate) status: u16,
    /// Regular header fields in order.
    pub(crate) fields: Vec<(String, String)>,
}

impl Response {
    /// Values of a header in order, as received.
    pub(crate) fn values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.fields
            .iter()
            .filter(move |(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// How the bytes of one write are cut into DATA frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Split {
    /// Frames as large as the windows and the chunk size allow.
    Whole,
    /// Batches of 100 to 200 bytes, each in its own frames
    /// (`NaivePaddingSocket::WritePaddingV1Drain`).
    Batches,
}

#[derive(Debug)]
struct Unit {
    buf: Buf,
    split: Split,
    batch_left: usize,
}

#[derive(Debug)]
struct Stream {
    // Sending.
    send_window: i64,
    units: VecDeque<Unit>,
    // Backing storage in compact mode, remaining payload bytes otherwise.
    queued: usize,
    in_ready: bool,
    end_after_units: bool,
    local_end: bool,
    send_waker: Option<Waker>,
    // Receiving.
    recv: VecDeque<Buf>,
    peer_avail: i64,
    unacked: i64,
    last_update: Instant,
    remote_end: bool,
    response: Option<Response>,
    connect_observation: Option<ConnectObservation>,
    recv_waker: Option<Waker>,
    // Lifetime.
    closed: bool,
    cancelled: bool,
    failure: Option<StreamError>,
    refs: usize,
    hint: AllocHint,
}

impl Stream {
    // Connection credit gates the whole queue. Stream credit determines
    // membership. Return true when the queue becomes nonempty.
    fn enqueue(&mut self, id: u32, ready: &mut VecDeque<u32>) -> bool {
        if self.in_ready || self.units.is_empty() || self.send_window <= 0 {
            return false;
        }
        self.in_ready = true;
        ready.push_back(id);
        ready.len() == 1
    }

    fn wake(&mut self) {
        if let Some(w) = self.send_waker.take() {
            w.wake();
        }
        if let Some(w) = self.recv_waker.take() {
            w.wake();
        }
    }
}

#[derive(Debug)]
struct State {
    streams: HashMap<u32, Stream>,
    active: usize,
    next_id: u32,
    max_concurrent: usize,
    queue: VecDeque<u64>,
    next_ticket: u64,
    deps: Dependencies,
    encoder: Encoder,
    decoder: Decoder,
    conn_send_window: i64,
    initial_send_window: i64,
    conn_peer_avail: i64,
    conn_unacked: i64,
    conn_last_update: Instant,
    control: VecDeque<Buf>,
    ready: VecDeque<u32>,
    #[cfg(test)]
    ready_visits: usize,
    last_read: Instant,
    ping_in_flight: bool,
    /// When the outstanding PING was sent.
    ping_sent_at: Option<Instant>,
    /// Round trip of the latest acknowledged PING.
    rtt: Option<Duration>,
    /// Next PING status check: (deadline, time of the previous check).
    ping_check: Option<(Instant, Instant)>,
    next_ping_id: u64,
    goaway: Option<u32>,
    /// No new streams: GOAWAY, exhausted stream IDs or an abandoned session.
    draining: bool,
    abandoned: bool,
    /// Close once the queued frames are written.
    terminate: Option<Arc<str>>,
    error: Option<Arc<str>>,
    /// Header block being assembled from CONTINUATION frames.
    continuation: Option<(u32, u8, Vec<u8>)>,
    started: bool,
}

/// State shared by the reader, the writer and stream handles.
pub(crate) struct Shared {
    pub(crate) trace: SessionTrace,
    st: Mutex<State>,
    write_wake: Notify,
    timer_wake: Notify,
    /// The writer took the queued control frames.
    control_taken: Notify,
    slots: Notify,
    shutdown: CancellationToken,
    status: watch::Sender<SessionState>,
    pool: BufPool,
    recv: Mutex<Option<Pin<Box<dyn RecvStream>>>>,
    windows: Windows,
    send_queue_limit: usize,
}

impl fmt::Debug for Shared {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Shared").finish_non_exhaustive()
    }
}

/// SETTINGS payload of the official client, in its order.
pub(crate) fn settings_payload(windows: Windows) -> Vec<u8> {
    let mut p = Vec::with_capacity(24);
    for (id, value) in [
        (frame::SETTINGS_HEADER_TABLE_SIZE, HEADER_TABLE_SIZE),
        (frame::SETTINGS_ENABLE_PUSH, 0),
        (frame::SETTINGS_INITIAL_WINDOW_SIZE, windows.stream),
        (frame::SETTINGS_MAX_HEADER_LIST_SIZE, MAX_HEADER_LIST),
    ] {
        p.extend(id.to_be_bytes());
        p.extend(value.to_be_bytes());
    }
    p
}

/// The bytes Chromium writes in one go when a session starts: preface,
/// SETTINGS and the connection WINDOW_UPDATE (`SendInitialData`).
pub(crate) fn initial_bytes(windows: Windows) -> Vec<u8> {
    let mut out = frame::PREFACE.to_vec();
    frame::push(&mut out, frame::SETTINGS, 0, 0, &settings_payload(windows));
    let delta = windows.conn - DEFAULT_WINDOW as u32;
    frame::push(&mut out, frame::WINDOW_UPDATE, 0, 0, &delta.to_be_bytes());
    out
}

fn refused(st: &State) -> Option<StreamError> {
    if let Some(e) = &st.error {
        return Some(StreamError::Closed(e.clone()));
    }
    if st.draining || st.terminate.is_some() {
        return Some(StreamError::Refused);
    }
    None
}

impl Shared {
    /// Starts a connection over an established TLS stream that negotiated h2.
    /// The writer sends the initial frames immediately; reading starts with
    /// the first stream (see [`Shared::start`]) so that request HEADERS
    /// precede the SETTINGS ACK, as in the official client.
    pub(crate) fn new(
        recv: Pin<Box<dyn RecvStream>>,
        send: Pin<Box<dyn SendStream>>,
        pool: BufPool,
        windows: Windows,
    ) -> Arc<Self> {
        let now = Instant::now();
        let shared = Arc::new(Self {
            st: Mutex::new(State {
                streams: HashMap::new(),
                active: 0,
                next_id: 1,
                max_concurrent: INITIAL_MAX_STREAMS,
                queue: VecDeque::new(),
                next_ticket: 0,
                deps: Dependencies::default(),
                encoder: Encoder::default(),
                decoder: Decoder::new(HEADER_TABLE_SIZE as usize),
                conn_send_window: DEFAULT_WINDOW,
                initial_send_window: DEFAULT_WINDOW,
                conn_peer_avail: i64::from(windows.conn),
                conn_unacked: 0,
                conn_last_update: now,
                control: VecDeque::new(),
                ready: VecDeque::new(),
                #[cfg(test)]
                ready_visits: 0,
                last_read: now,
                ping_in_flight: false,
                ping_sent_at: None,
                rtt: None,
                ping_check: None,
                next_ping_id: 1,
                goaway: None,
                draining: false,
                abandoned: false,
                terminate: None,
                error: None,
                continuation: None,
                started: false,
            }),
            write_wake: Notify::new(),
            timer_wake: Notify::new(),
            control_taken: Notify::new(),
            slots: Notify::new(),
            shutdown: CancellationToken::new(),
            status: watch::channel(SessionState::Ready).0,
            trace: SessionTrace::default(),
            pool,
            recv: Mutex::new(Some(recv)),
            windows,
            send_queue_limit: if windows == Windows::COMPACT {
                rivulet_core::ios_shape::NAIVE_SEND_QUEUE
            } else {
                SEND_QUEUE_LIMIT
            },
        });
        let initial = shared.buf_from(&initial_bytes(windows));
        tokio::spawn(writer(shared.clone(), send, initial));
        shared
    }

    // Count protocol streams before any are failed or woken. The preamble
    // can be one of them, so this is not the number of user flows.
    fn observe(
        &self,
        st: &State,
        phase: SessionPhase,
        signal: SessionSignal,
        code: Option<u32>,
        last: Option<u32>,
    ) {
        self.trace.note(
            SessionProtocol::Http2,
            phase,
            signal,
            Some(u32::try_from(st.active).unwrap_or(u32::MAX)),
            code.map(u64::from),
            last,
        );
    }

    fn terminal(&self, signal: SessionSignal) {
        self.observe(&self.lock(), SessionPhase::Closed, signal, None, None);
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.st.lock().unwrap()
    }

    fn buf_from(&self, bytes: &[u8]) -> Buf {
        let mut buf = self.pool.allocate(0, bytes.len(), 0);
        buf.append(bytes);
        buf
    }

    fn push_control(&self, st: &mut State, wire: &[u8]) {
        let buf = self.buf_from(wire);
        st.control.push_back(buf);
        self.write_wake.notify_one();
    }

    /// Starts the reader if it is not running yet.
    pub(crate) fn start(self: &Arc<Self>) {
        let mut st = self.lock();
        if std::mem::replace(&mut st.started, true) {
            return;
        }
        drop(st);
        if let Some(recv) = self.recv.lock().unwrap().take() {
            tokio::spawn(reader(self.clone(), recv));
        }
    }

    /// Subscribes to admission state for the session pool.
    pub(crate) fn status(&self) -> watch::Receiver<SessionState> {
        self.status.subscribe()
    }

    /// True once the connection stopped.
    pub(crate) fn is_closed(&self) -> bool {
        self.shutdown.is_cancelled()
    }

    /// Opens a stream, waiting FIFO for a concurrency slot. Returns the stream
    /// ID holding one handle reference.
    pub(crate) async fn open(self: &Arc<Self>, request: Request) -> Result<u32, StreamError> {
        let ticket = {
            let mut st = self.lock();
            if let Some(e) = refused(&st) {
                return Err(e);
            }
            let t = st.next_ticket;
            st.next_ticket += 1;
            st.queue.push_back(t);
            t
        };
        let mut guard = Ticket {
            shared: self,
            ticket: Some(ticket),
        };
        loop {
            let notified = self.slots.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut st = self.lock();
                if let Some(e) = refused(&st) {
                    return Err(e);
                }
                if st.queue.front() == Some(&ticket) && st.active < st.max_concurrent {
                    st.queue.pop_front();
                    guard.ticket = None;
                    let id = self.create(&mut st, request);
                    drop(st);
                    // The next queued request may fit as well.
                    self.slots.notify_waiters();
                    return Ok(id);
                }
            }
            notified.await;
        }
    }

    fn create(&self, st: &mut State, request: Request) -> u32 {
        let id = st.next_id;
        st.next_id += 2;
        if st.next_id > 0x7fff_ffff {
            self.observe(
                st,
                SessionPhase::Draining,
                SessionSignal::StreamIdsExhausted,
                None,
                None,
            );
            st.draining = true;
            self.status.send_replace(SessionState::Draining);
        }
        let parent = st.deps.on_create(id, request.priority);
        self.maybe_ping(st);
        let block = st.encoder.encode(
            request
                .headers
                .iter()
                .map(|(n, v)| (n.as_str(), v.as_str())),
        );
        let priority = Dependencies::field(parent, request.priority);
        let (first, mut rest) = block.split_at(block.len().min(frame::MAX_FRAME - priority.len()));
        let mut flags = frame::FLAG_PRIORITY;
        if request.end_stream {
            flags |= frame::FLAG_END_STREAM;
        }
        if rest.is_empty() {
            flags |= frame::FLAG_END_HEADERS;
        }
        let mut payload = priority.to_vec();
        payload.extend_from_slice(first);
        let mut wire = Vec::with_capacity(block.len() + 32);
        frame::push(&mut wire, frame::HEADERS, flags, id, &payload);
        while !rest.is_empty() {
            let (chunk, tail) = rest.split_at(rest.len().min(frame::MAX_FRAME));
            let flags = if tail.is_empty() {
                frame::FLAG_END_HEADERS
            } else {
                0
            };
            frame::push(&mut wire, frame::CONTINUATION, flags, id, chunk);
            rest = tail;
        }
        self.push_control(st, &wire);
        st.active += 1;
        st.streams.insert(
            id,
            Stream {
                send_window: st.initial_send_window,
                units: VecDeque::new(),
                queued: 0,
                in_ready: false,
                end_after_units: false,
                local_end: request.end_stream,
                send_waker: None,
                recv: VecDeque::new(),
                peer_avail: i64::from(self.windows.stream),
                unacked: 0,
                last_update: Instant::now(),
                remote_end: false,
                response: None,
                connect_observation: None,
                recv_waker: None,
                closed: false,
                cancelled: false,
                failure: None,
                refs: 1,
                hint: AllocHint::default(),
            },
        );
        id
    }

    // `MaybeSendPrefacePing`: before HEADERS or nonempty DATA when nothing
    // was read for a while and no PING is outstanding.
    fn maybe_ping(&self, st: &mut State) {
        if st.ping_in_flight || st.ping_check.is_some() {
            return;
        }
        let now = Instant::now();
        if now <= st.last_read + PREFACE_PING_AFTER {
            return;
        }
        let mut wire = Vec::with_capacity(17);
        frame::push(&mut wire, frame::PING, 0, 0, &st.next_ping_id.to_be_bytes());
        st.next_ping_id += 1;
        st.ping_in_flight = true;
        st.ping_sent_at = Some(now);
        st.ping_check = Some((now + HUNG_INTERVAL, now));
        self.push_control(st, &wire);
        self.timer_wake.notify_one();
    }

    /// Round trip of the latest acknowledged PING.
    pub(crate) fn rtt(&self) -> Option<Duration> {
        self.lock().rtt
    }

    /// Adds a handle reference to a stream.
    pub(crate) fn retain(&self, id: u32) {
        if let Some(s) = self.lock().streams.get_mut(&id) {
            s.refs += 1;
        }
    }

    /// Drops a handle reference. The last one cancels a stream that is still
    /// open, or forgets a finished one.
    pub(crate) fn release(&self, id: u32) {
        let mut st = self.lock();
        let Some(s) = st.streams.get_mut(&id) else {
            return;
        };
        s.refs -= 1;
        if s.refs > 0 {
            return;
        }
        if !s.closed {
            if s.local_end && s.remote_end {
                self.close(&mut st, id, None);
            } else {
                self.reset(&mut st, id, ErrorCode::Cancel);
            }
        }
        st.streams.remove(&id);
    }

    /// Sets the buffer framing reserved for DATA received on a stream.
    pub(crate) fn set_hint(&self, id: u32, hint: AllocHint) {
        if let Some(s) = self.lock().streams.get_mut(&id) {
            s.hint = hint;
        }
    }

    /// Cancels an open stream: padded empty DATA with END_STREAM, then
    /// RST_STREAM (CANCEL), in one write (`EnqueueResetStreamFrame`).
    /// Pending writes are discarded; reads end after buffered data.
    pub(crate) fn cancel(&self, id: u32) {
        let mut st = self.lock();
        if st.streams.get(&id).is_some_and(|s| !s.closed) {
            self.reset(&mut st, id, ErrorCode::Cancel);
        }
    }

    fn reset(&self, st: &mut State, id: u32, code: ErrorCode) {
        let mut wire = Vec::with_capacity(80);
        // The padded DATA needs room in the connection send window.
        if st.conn_send_window >= 72 {
            const NON_PADDING: usize = frame::HEADER_LEN + frame::HEADER_LEN + 4;
            let len = rand::range(48, 72) - NON_PADDING;
            let mut payload = vec![0; len];
            payload[0] = (len - 1) as u8;
            frame::push(
                &mut wire,
                frame::DATA,
                frame::FLAG_PADDED | frame::FLAG_END_STREAM,
                id,
                &payload,
            );
            st.conn_send_window -= len as i64;
        }
        frame::push(
            &mut wire,
            frame::RST_STREAM,
            0,
            id,
            &(code as u32).to_be_bytes(),
        );
        self.push_control(st, &wire);
        if let Some(s) = st.streams.get_mut(&id) {
            s.cancelled = true;
        }
        self.close(st, id, None);
    }

    // Marks a stream closed on the wire; handles keep reading buffered data.
    fn close(&self, st: &mut State, id: u32, failure: Option<StreamError>) {
        let Some(s) = st.streams.get_mut(&id) else {
            return;
        };
        if s.closed {
            return;
        }
        s.closed = true;
        // The connection can stay out of credit across many stream lifetimes.
        if s.in_ready {
            st.ready.retain(|&queued| queued != id);
            s.in_ready = false;
        }
        s.units.clear();
        s.queued = 0;
        if failure.is_some() {
            s.failure = failure;
        }
        s.wake();
        st.active -= 1;
        st.deps.on_destroy(id);
        if s.refs == 0 {
            st.streams.remove(&id);
        }
        self.slots.notify_waiters();
        self.maybe_finish(st);
    }

    // Closes a draining or abandoned connection without open streams.
    fn maybe_finish(&self, st: &mut State) {
        if (st.goaway.is_some() || st.abandoned) && st.active == 0 && st.queue.is_empty() {
            self.observe(st, SessionPhase::Closed, SessionSignal::Drained, None, None);
            self.terminate(st, "no streams left on a draining session");
        }
    }

    fn terminate(&self, st: &mut State, reason: &str) {
        if st.terminate.is_none() {
            st.terminate = Some(reason.into());
            st.draining = true;
            self.status.send_replace(SessionState::Draining);
            self.slots.notify_waiters();
            self.write_wake.notify_one();
        }
    }

    /// Closes the connection if no stream is open (the idle cleanup tick).
    /// Like Chromium, no GOAWAY is sent.
    pub(crate) fn close_if_idle(&self) -> bool {
        let mut st = self.lock();
        if st.active == 0 && st.queue.is_empty() {
            self.observe(&st, SessionPhase::Closed, SessionSignal::Idle, None, None);
            self.terminate(&mut st, "idle session closed");
            true
        } else {
            false
        }
    }

    /// Refuses new streams and closes once the open ones finish; called when
    /// the last session handle goes away.
    pub(crate) fn abandon(&self) {
        let mut st = self.lock();
        self.observe(
            &st,
            SessionPhase::Draining,
            SessionSignal::Retired,
            None,
            None,
        );
        st.abandoned = true;
        st.draining = true;
        self.status.send_replace(SessionState::Draining);
        self.slots.notify_waiters();
        self.maybe_finish(&mut st);
    }

    /// Fails everything and stops both tasks.
    fn shut(&self, reason: Arc<str>) {
        let mut st = self.lock();
        if st.error.is_none() {
            self.observe(
                &st,
                SessionPhase::Closed,
                SessionSignal::Unspecified,
                None,
                None,
            );
            st.error = Some(reason.clone());
        }
        st.draining = true;
        let ids: Vec<u32> = st.streams.keys().copied().collect();
        for id in ids {
            self.close(&mut st, id, Some(StreamError::Closed(reason.clone())));
        }
        drop(st);
        self.status.send_replace(SessionState::Closed);
        self.slots.notify_waiters();
        self.shutdown.cancel();
    }

    // ---- stream sending ----

    fn send_error(s: &Stream) -> Option<io::Error> {
        if let Some(e) = &s.failure {
            return Some(e.io());
        }
        if s.closed || s.local_end || s.end_after_units {
            return Some(io::ErrorKind::BrokenPipe.into());
        }
        None
    }

    /// Ready while the stream accepts another write.
    pub(crate) fn poll_send_ready(&self, id: u32, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut st = self.lock();
        let Some(s) = st.streams.get_mut(&id) else {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        };
        if let Some(e) = Self::send_error(s) {
            return Poll::Ready(Err(e));
        }
        if s.queued < self.send_queue_limit {
            Poll::Ready(Ok(()))
        } else {
            s.send_waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }

    /// Queues one write; its bytes go out in order, cut per `split`.
    pub(crate) fn send(&self, id: u32, buf: Buf, split: Split) -> io::Result<()> {
        let mut guard = self.lock();
        let st = &mut *guard;
        let Some(s) = st.streams.get_mut(&id) else {
            return Err(io::ErrorKind::BrokenPipe.into());
        };
        if let Some(e) = Self::send_error(s) {
            return Err(e);
        }
        let len = buf.as_slice().len();
        if len == 0 {
            return Ok(());
        }
        s.queued += if self.windows == Windows::COMPACT {
            buf.storage_len()
        } else {
            len
        };
        s.units.push_back(Unit {
            buf,
            split,
            batch_left: 0,
        });
        if s.enqueue(id, &mut st.ready) && st.conn_send_window > 0 {
            drop(guard);
            self.write_wake.notify_one();
        }
        Ok(())
    }

    /// Ready once all queued writes were handed to the connection writer.
    pub(crate) fn poll_send_flushed(&self, id: u32, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut st = self.lock();
        let Some(s) = st.streams.get_mut(&id) else {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        };
        if let Some(e) = &s.failure {
            return Poll::Ready(Err(e.io()));
        }
        if s.units.is_empty() {
            Poll::Ready(Ok(()))
        } else {
            s.send_waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }

    // ---- stream receiving ----

    /// A Fast Open stream may already have received its final headers by the
    /// time the caller registers. Both paths use the same response classifier.
    pub(crate) fn observe_connect(&self, id: u32, observation: ConnectObservation) {
        let mut state = self.lock();
        if let Some(stream) = state.streams.get_mut(&id) {
            if let Some(response) = &stream.response {
                let result = crate::tunnel::destination_outcome(response);
                drop(state);
                if let Some(success) = result {
                    observation.complete(success);
                }
            } else if !stream.closed {
                stream.connect_observation = Some(observation);
            }
        }
    }

    /// Waits for the final response of a stream.
    pub(crate) fn poll_response(
        &self,
        id: u32,
        cx: &mut Context<'_>,
    ) -> Poll<Result<Response, StreamError>> {
        let mut st = self.lock();
        let Some(s) = st.streams.get_mut(&id) else {
            return Poll::Ready(Err(StreamError::Closed("stream closed".into())));
        };
        if let Some(r) = &s.response {
            return Poll::Ready(Ok(r.clone()));
        }
        if let Some(e) = &s.failure {
            return Poll::Ready(Err(e.clone()));
        }
        if s.closed || s.remote_end {
            return Poll::Ready(Err(StreamError::Closed(
                "stream ended without a response".into(),
            )));
        }
        s.recv_waker = Some(cx.waker().clone());
        Poll::Pending
    }

    /// Returns received DATA content, or `None` after END_STREAM or a local
    /// cancel. Consuming data returns flow-control credit like Chromium.
    pub(crate) fn poll_data(&self, id: u32, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        let mut st = self.lock();
        let Some(s) = st.streams.get_mut(&id) else {
            return Poll::Ready(Ok(None));
        };
        if let Some(buf) = s.recv.pop_front() {
            let n = buf.as_slice().len() as i64;
            self.consume(&mut st, Some(id), n);
            return Poll::Ready(Ok(Some(buf)));
        }
        if let Some(e) = &s.failure {
            return Poll::Ready(Err(e.io()));
        }
        if s.remote_end || s.cancelled || s.closed {
            return Poll::Ready(Ok(None));
        }
        s.recv_waker = Some(cx.waker().clone());
        Poll::Pending
    }

    // Returns credit to the connection first, then the stream
    // (`SpdySession::IncreaseRecvWindowSize`, `SpdyStream::IncreaseRecvWindowSize`).
    fn consume(&self, st: &mut State, id: Option<u32>, n: i64) {
        // A final DATA frame can exhaust the connection after another
        // stream made a small read. No further consume call is guaranteed.
        let exhausted = st.conn_peer_avail == 0;
        if n == 0 && !(exhausted && st.conn_unacked > 0) {
            return;
        }
        let now = Instant::now();
        st.conn_unacked += n;
        if exhausted
            || self.windows.update_due(
                self.windows.conn,
                st.conn_unacked,
                now - st.conn_last_update,
            )
        {
            st.conn_last_update = now;
            let mut wire = Vec::with_capacity(13);
            frame::push(
                &mut wire,
                frame::WINDOW_UPDATE,
                0,
                0,
                &(st.conn_unacked as u32).to_be_bytes(),
            );
            st.conn_peer_avail += st.conn_unacked;
            st.conn_unacked = 0;
            self.push_control(st, &wire);
        }
        if n == 0 {
            return;
        }
        let Some(id) = id else { return };
        let Some(s) = st.streams.get_mut(&id) else {
            return;
        };
        if s.closed {
            return;
        }
        s.unacked += n;
        if self
            .windows
            .update_due(self.windows.stream, s.unacked, now - s.last_update)
        {
            s.last_update = now;
            let mut wire = Vec::with_capacity(13);
            frame::push(
                &mut wire,
                frame::WINDOW_UPDATE,
                0,
                id,
                &(s.unacked as u32).to_be_bytes(),
            );
            s.peer_avail += s.unacked;
            s.unacked = 0;
            self.push_control(st, &wire);
        }
    }

    // ---- writer side ----

    // Takes the next batch: control frames first, then DATA round robin over
    // streams with credit. Returns the termination reason once nothing is left.
    fn collect(&self, out: &mut Vec<Buf>) -> Option<Arc<str>> {
        let compact = self.windows == Windows::COMPACT;
        let mut guard = self.lock();
        let st = &mut *guard;
        let mut bytes = 0;
        while let Some(f) = st.control.pop_front() {
            bytes += f.as_slice().len();
            out.push(f);
        }
        self.control_taken.notify_one();
        // Preserve the round-robin cursor across connection stalls.
        while bytes < WRITE_BATCH
            && st.conn_send_window > 0
            && let Some(id) = st.ready.pop_front()
        {
            #[cfg(test)]
            {
                st.ready_visits += 1;
            }
            let conn_window = st.conn_send_window;
            let s = st.streams.get_mut(&id).expect("queued stream");
            s.in_ready = false;
            debug_assert!(!s.closed && s.send_window > 0);
            let unit = s.units.front_mut().expect("nonempty");
            let mut max = (frame::MAX_DATA_CHUNK as i64)
                .min(s.send_window)
                .min(conn_window) as usize;
            if unit.split == Split::Batches {
                if unit.batch_left == 0 {
                    unit.batch_left = rand::range(100, 200);
                }
                max = max.min(unit.batch_left);
            }
            let len = unit.buf.as_slice().len();
            let take = max.min(len);
            let (chunk, released) = if take == len {
                let buf = s.units.pop_front().expect("nonempty").buf;
                let released = if compact { buf.storage_len() } else { take };
                (buf, released)
            } else {
                unit.batch_left = unit.batch_left.saturating_sub(take);
                (unit.buf.split_to(take), if compact { 0 } else { take })
            };
            s.queued -= released;
            s.send_window -= take as i64;
            let mut flags = 0;
            if s.units.is_empty() && s.end_after_units {
                flags |= frame::FLAG_END_STREAM;
                s.end_after_units = false;
                s.local_end = true;
            }
            if let Some(w) = s.send_waker.take() {
                w.wake();
            }
            s.enqueue(id, &mut st.ready);
            let finished = s.local_end && s.remote_end;
            st.conn_send_window -= take as i64;
            // The preface PING goes before nonempty DATA.
            let pings = st.control.len();
            self.maybe_ping(st);
            out.extend(st.control.drain(pings..));
            let frame = framed(&self.pool, chunk, frame::DATA, flags, id);
            bytes += frame.as_slice().len();
            out.push(frame);
            if finished {
                self.close(st, id, None);
            }
        }
        if out.is_empty() {
            st.terminate.clone()
        } else {
            None
        }
    }

    /// Sends an empty DATA with END_STREAM after pending writes, as Chromium
    /// does when the peer ended its side (`MaybeSendEndStream`).
    fn end_after_writes(&self, st: &mut State, id: u32) {
        let Some(s) = st.streams.get_mut(&id) else {
            return;
        };
        if s.closed {
            return;
        }
        if s.local_end {
            self.close(st, id, None);
            return;
        }
        if s.units.is_empty() {
            s.local_end = true;
            let mut wire = Vec::with_capacity(9);
            frame::push(&mut wire, frame::DATA, frame::FLAG_END_STREAM, id, &[]);
            self.push_control(st, &wire);
            self.close(st, id, None);
        } else {
            s.end_after_units = true;
        }
    }

    // ---- reader side ----

    fn on_read(&self) {
        self.lock().last_read = Instant::now();
    }

    /// Waits while [`CONTROL_LIMIT`] frames wait for the writer: a server that
    /// asks (PING, SETTINGS) without reading the answers is read no further.
    async fn answers_taken(&self) -> Result<(), Arc<str>> {
        // Asked after every read, so without a timer when there is no wait.
        if self.lock().control.len() < CONTROL_LIMIT {
            return Ok(());
        }
        let taken = async {
            while self.lock().control.len() >= CONTROL_LIMIT {
                self.control_taken.notified().await;
            }
        };
        tokio::select! {
            biased;
            _ = self.shutdown.cancelled() => Err("connection closed".into()),
            r = tokio::time::timeout(HUNG_INTERVAL, taken) => {
                r.map_err(|_| "the server does not read its answers".into())
            }
        }
    }

    fn ping_deadline(&self) -> Option<Instant> {
        self.lock().ping_check.map(|(d, _)| d)
    }

    // `CheckPingStatus`: without any read since the PING, the session fails.
    fn check_ping(&self) -> Result<(), Arc<str>> {
        let mut st = self.lock();
        let Some((deadline, last_check)) = st.ping_check else {
            return Ok(());
        };
        let now = Instant::now();
        if now < deadline {
            return Ok(());
        }
        if !st.ping_in_flight {
            st.ping_check = None;
            return Ok(());
        }
        if now > st.last_read + HUNG_INTERVAL || st.last_read < last_check {
            st.ping_check = None;
            self.observe(
                &st,
                SessionPhase::Closed,
                SessionSignal::PingTimeout,
                None,
                None,
            );
            return Err("PING timed out".into());
        }
        st.ping_check = Some((st.last_read + HUNG_INTERVAL, now));
        Ok(())
    }

    fn connection_error(&self, st: &mut State, code: ErrorCode, reason: &str) {
        self.observe(
            st,
            SessionPhase::Closed,
            SessionSignal::ProtocolError,
            Some(code as u32),
            None,
        );
        let mut payload = 0u32.to_be_bytes().to_vec();
        payload.extend((code as u32).to_be_bytes());
        let mut wire = Vec::with_capacity(17);
        frame::push(&mut wire, frame::GOAWAY, 0, 0, &payload);
        self.push_control(st, &wire);
        let ids: Vec<u32> = st.streams.keys().copied().collect();
        for id in ids {
            self.close(st, id, Some(StreamError::Closed(reason.into())));
        }
        self.terminate(st, reason);
    }

    fn on_data(&self, st: &mut State, head: Head, mut buf: Buf) -> Result<(), ()> {
        if head.stream == 0 {
            self.connection_error(st, ErrorCode::Protocol, "DATA on stream 0");
            return Err(());
        }
        let total = head.len as i64;
        if total > st.conn_peer_avail {
            self.connection_error(st, ErrorCode::FlowControl, "connection window exceeded");
            return Err(());
        }
        st.conn_peer_avail -= total;
        let Some((offset, len)) = frame::unpad(head.flags, buf.as_slice()) else {
            self.connection_error(st, ErrorCode::Protocol, "invalid DATA padding");
            return Err(());
        };
        let Some(s) = st.streams.get_mut(&head.stream).filter(|s| !s.closed) else {
            // A stream we already closed: discard and return the credit.
            self.consume(st, None, total);
            return Ok(());
        };
        if s.remote_end || s.response.is_none() || total > s.peer_avail {
            let code = if total > s.peer_avail {
                ErrorCode::FlowControl
            } else {
                ErrorCode::Protocol
            };
            self.reset(st, head.stream, code);
            self.consume(st, None, total);
            return Ok(());
        }
        s.peer_avail -= total;
        buf.advance(offset);
        buf.truncate(len);
        if len > 0 {
            Buf::gather(&mut s.recv, buf, &self.pool);
        }
        let end = head.flags & frame::FLAG_END_STREAM != 0;
        s.remote_end |= end;
        s.wake();
        // HTTP/2 padding is consumed on arrival (`OnStreamPadding`).
        self.consume(st, Some(head.stream), total - len as i64);
        if end {
            self.end_after_writes(st, head.stream);
        }
        Ok(())
    }

    fn on_frame(&self, head: Head, payload: Payload) -> Result<(), ()> {
        let mut guard = self.lock();
        let st = &mut *guard;
        if let Some((id, _, _)) = &st.continuation
            && (head.kind != frame::CONTINUATION || head.stream != *id)
        {
            self.connection_error(st, ErrorCode::Protocol, "interrupted header block");
            return Err(());
        }
        let p = match payload {
            Payload::Data(buf) => return self.on_data(st, head, buf),
            Payload::Other(v) => v,
        };
        match head.kind {
            frame::HEADERS => {
                if head.stream == 0 {
                    self.connection_error(st, ErrorCode::Protocol, "HEADERS on stream 0");
                    return Err(());
                }
                let Some((offset, len)) = frame::unpad(head.flags, &p) else {
                    self.connection_error(st, ErrorCode::Protocol, "invalid HEADERS padding");
                    return Err(());
                };
                let mut block = &p[offset..offset + len];
                if head.flags & frame::FLAG_PRIORITY != 0 {
                    let Some(rest) = block.get(5..) else {
                        self.connection_error(st, ErrorCode::Protocol, "truncated priority");
                        return Err(());
                    };
                    block = rest;
                }
                if head.flags & frame::FLAG_END_HEADERS == 0 {
                    st.continuation = Some((head.stream, head.flags, block.to_vec()));
                    return Ok(());
                }
                let block = block.to_vec();
                return self.on_header_block(guard, head.stream, head.flags, &block);
            }
            frame::CONTINUATION => {
                let Some((id, flags, mut block)) = st.continuation.take() else {
                    self.connection_error(st, ErrorCode::Protocol, "unexpected CONTINUATION");
                    return Err(());
                };
                block.extend_from_slice(&p);
                if block.len() > MAX_HEADER_LIST as usize {
                    self.connection_error(st, ErrorCode::Protocol, "header block too large");
                    return Err(());
                }
                if head.flags & frame::FLAG_END_HEADERS == 0 {
                    st.continuation = Some((id, flags, block));
                    return Ok(());
                }
                return self.on_header_block(guard, id, flags, &block);
            }
            frame::RST_STREAM => {
                if p.len() != 4 || head.stream == 0 {
                    self.connection_error(st, ErrorCode::FrameSize, "invalid RST_STREAM");
                    return Err(());
                }
                self.close(st, head.stream, Some(StreamError::Reset(frame::u32_at(&p))));
            }
            frame::SETTINGS => {
                if head.stream != 0 || !p.len().is_multiple_of(6) {
                    self.connection_error(st, ErrorCode::FrameSize, "invalid SETTINGS");
                    return Err(());
                }
                if head.flags & frame::FLAG_ACK != 0 {
                    return Ok(());
                }
                for s in p.as_chunks::<6>().0 {
                    self.apply_setting(
                        st,
                        u16::from_be_bytes([s[0], s[1]]),
                        frame::u32_at(&s[2..]),
                    );
                }
                let mut wire = Vec::with_capacity(9);
                frame::push(&mut wire, frame::SETTINGS, frame::FLAG_ACK, 0, &[]);
                self.push_control(st, &wire);
            }
            frame::PING => {
                if head.stream != 0 || p.len() != 8 {
                    self.connection_error(st, ErrorCode::FrameSize, "invalid PING");
                    return Err(());
                }
                if head.flags & frame::FLAG_ACK != 0 {
                    st.ping_in_flight = false;
                    if let Some(sent) = st.ping_sent_at.take() {
                        st.rtt = Some(sent.elapsed());
                    }
                } else {
                    let mut wire = Vec::with_capacity(17);
                    frame::push(&mut wire, frame::PING, frame::FLAG_ACK, 0, &p);
                    self.push_control(st, &wire);
                }
            }
            frame::GOAWAY => {
                if head.stream != 0 || p.len() < 8 {
                    self.connection_error(st, ErrorCode::FrameSize, "invalid GOAWAY");
                    return Err(());
                }
                let last = frame::u31(&p);
                self.observe(
                    st,
                    SessionPhase::Draining,
                    SessionSignal::PeerGoaway,
                    Some(frame::u32_at(&p[4..])),
                    Some(last),
                );
                st.goaway = Some(last);
                st.draining = true;
                self.status.send_replace(SessionState::Draining);
                let refused: Vec<u32> =
                    st.streams.keys().copied().filter(|&id| id > last).collect();
                for id in refused {
                    self.close(st, id, Some(StreamError::Refused));
                }
                self.slots.notify_waiters();
                self.maybe_finish(st);
            }
            frame::WINDOW_UPDATE => {
                if p.len() != 4 {
                    self.connection_error(st, ErrorCode::FrameSize, "invalid WINDOW_UPDATE");
                    return Err(());
                }
                let inc = i64::from(frame::u31(&p));
                if head.stream == 0 {
                    if inc == 0 || st.conn_send_window + inc > 0x7fff_ffff {
                        self.connection_error(
                            st,
                            ErrorCode::FlowControl,
                            "invalid connection window",
                        );
                        return Err(());
                    }
                    let stalled = st.conn_send_window == 0;
                    st.conn_send_window += inc;
                    if stalled && !st.ready.is_empty() {
                        self.write_wake.notify_one();
                    }
                } else if let Some(s) = st.streams.get_mut(&head.stream).filter(|s| !s.closed) {
                    if inc == 0 || s.send_window + inc > 0x7fff_ffff {
                        self.reset(st, head.stream, ErrorCode::FlowControl);
                        return Ok(());
                    }
                    s.send_window += inc;
                    if s.enqueue(head.stream, &mut st.ready) && st.conn_send_window > 0 {
                        self.write_wake.notify_one();
                    }
                }
            }
            frame::PUSH_PROMISE => {
                self.connection_error(st, ErrorCode::Protocol, "PUSH_PROMISE with push disabled");
                return Err(());
            }
            // PRIORITY and unknown frame types are ignored.
            _ => {}
        }
        Ok(())
    }

    fn apply_setting(&self, st: &mut State, id: u16, value: u32) {
        match id {
            frame::SETTINGS_HEADER_TABLE_SIZE => st.encoder.set_table_size(value as usize),
            frame::SETTINGS_MAX_CONCURRENT_STREAMS => {
                st.max_concurrent = (value as usize).min(MAX_STREAMS_LIMIT);
                self.slots.notify_waiters();
            }
            // Out-of-range values are ignored, as in Chromium.
            frame::SETTINGS_INITIAL_WINDOW_SIZE if value <= 0x7fff_ffff => {
                let delta = i64::from(value) - st.initial_send_window;
                st.initial_send_window = i64::from(value);
                for (&id, s) in st.streams.iter_mut() {
                    s.send_window += delta;
                    if delta > 0 {
                        s.enqueue(id, &mut st.ready);
                    } else if s.send_window <= 0 {
                        s.in_ready = false;
                    }
                }
                if delta < 0 {
                    st.ready.retain(|id| st.streams[id].in_ready);
                }
                // Queuing the SETTINGS ACK also wakes the writer.
            }
            _ => {}
        }
    }

    fn on_header_block(
        &self,
        mut state: MutexGuard<'_, State>,
        id: u32,
        flags: u8,
        block: &[u8],
    ) -> Result<(), ()> {
        let st = &mut *state;
        let fields = match st.decoder.decode(block) {
            Ok(f) => f,
            Err(e) => {
                self.connection_error(st, ErrorCode::Compression, e.0);
                return Err(());
            }
        };
        let Some(s) = st.streams.get_mut(&id).filter(|s| !s.closed) else {
            return Ok(());
        };
        let mut status = None;
        let mut regular = Vec::with_capacity(fields.len());
        for (name, value) in fields {
            let (Ok(name), Ok(value)) = (String::from_utf8(name), String::from_utf8(value)) else {
                self.reset(st, id, ErrorCode::Protocol);
                return Ok(());
            };
            if name == ":status" {
                status = value.parse::<u16>().ok();
            } else if !name.starts_with(':') {
                regular.push((name, value));
            }
        }
        let mut observed = None;
        if s.response.is_none() {
            match status {
                // Informational responses are skipped.
                Some(code) if (100..200).contains(&code) => {}
                Some(code) => {
                    let response = Response {
                        status: code,
                        fields: regular,
                    };
                    if let Some(observer) = s.connect_observation.take()
                        && let Some(success) = crate::tunnel::destination_outcome(&response)
                    {
                        observed = Some((observer, success));
                    }
                    s.response = Some(response);
                }
                None => {
                    self.reset(st, id, ErrorCode::Protocol);
                    return Ok(());
                }
            }
        }
        let end = flags & frame::FLAG_END_STREAM != 0;
        s.remote_end |= end;
        s.wake();
        if end {
            self.end_after_writes(st, id);
        }
        drop(state);
        if let Some((observer, success)) = observed {
            observer.complete(success);
        }
        Ok(())
    }

    fn alloc_hint(&self, id: u32) -> AllocHint {
        self.lock()
            .streams
            .get(&id)
            .map(|s| s.hint)
            .unwrap_or_default()
    }
}

// Removes a waiting request from the queue when its future is dropped.
struct Ticket<'a> {
    shared: &'a Shared,
    ticket: Option<u64>,
}
impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        if let Some(t) = self.ticket {
            let mut st = self.shared.lock();
            st.queue.retain(|&q| q != t);
            self.shared.maybe_finish(&mut st);
            drop(st);
            self.shared.slots.notify_waiters();
        }
    }
}

/// Prepends a frame header, in place when the buffer has the headroom and
/// with one copy otherwise.
pub(crate) fn framed(pool: &BufPool, mut payload: Buf, kind: u8, flags: u8, id: u32) -> Buf {
    let len = payload.as_slice().len();
    let head = Head {
        len,
        kind,
        flags,
        stream: id,
    }
    .encode();
    if payload.prepend(&head) {
        return payload;
    }
    let mut buf = pool.allocate(0, frame::HEADER_LEN + len, 0);
    buf.append(&head);
    buf.append(payload.as_slice());
    buf
}

enum Payload {
    Data(Buf),
    Other(Vec<u8>),
}

async fn write_one(send: &mut Pin<Box<dyn SendStream>>, buf: Buf) -> io::Result<()> {
    std::future::poll_fn(|cx| send.as_mut().poll_ready(cx)).await?;
    send.as_mut().start_send(buf)?;
    std::future::poll_fn(|cx| send.as_mut().poll_ready(cx)).await
}

async fn writer(shared: Arc<Shared>, mut send: Pin<Box<dyn SendStream>>, initial: Buf) {
    let run = async {
        write_one(&mut send, initial).await?;
        std::future::poll_fn(|cx| send.as_mut().poll_flush(cx)).await?;
        let mut frames = Vec::new();
        loop {
            let notified = shared.write_wake.notified();
            if let Some(reason) = shared.collect(&mut frames) {
                return Ok::<_, io::Error>(reason);
            }
            if frames.is_empty() {
                notified.await;
                continue;
            }
            for f in frames.drain(..) {
                write_one(&mut send, f).await?;
            }
            std::future::poll_fn(|cx| send.as_mut().poll_flush(cx)).await?;
        }
    };
    let reason: Arc<str> = tokio::select! {
        biased;
        _ = shared.shutdown.cancelled() => "connection closed".into(),
        r = run => match r {
            Ok(reason) => reason,
            Err(e) => {
                shared.terminal(SessionSignal::WriteError);
                format!("write failed: {e}").into()
            },
        },
    };
    shared.shut(reason);
}

struct Input {
    recv: Pin<Box<dyn RecvStream>>,
    cur: Option<Buf>,
}

impl Input {
    async fn chunk(&mut self, shared: &Shared) -> Result<(), Arc<str>> {
        loop {
            let deadline = shared.ping_deadline();
            tokio::select! {
                biased;
                _ = shared.shutdown.cancelled() => return Err("connection closed".into()),
                r = std::future::poll_fn(|cx| self.recv.as_mut().poll_recv(cx)) => {
                    return match r {
                        Ok(Some(buf)) => {
                            shared.on_read();
                            self.cur = Some(buf);
                            Ok(())
                        }
                        Ok(None) => {
                            shared.terminal(SessionSignal::PeerEof);
                            Err("peer closed the connection".into())
                        }
                        Err(e) => {
                            shared.terminal(SessionSignal::ReadError);
                            Err(format!("read failed: {e}").into())
                        }
                    };
                }
                _ = async { sleep_until(deadline.expect("guarded")).await }, if deadline.is_some() => {
                    shared.check_ping()?;
                }
                _ = shared.timer_wake.notified() => {}
            }
        }
    }

    fn available(&self) -> usize {
        self.cur.as_ref().map_or(0, |b| b.as_slice().len())
    }

    async fn exact(&mut self, shared: &Shared, out: &mut [u8]) -> Result<(), Arc<str>> {
        let mut filled = 0;
        while filled < out.len() {
            if self.available() == 0 {
                self.chunk(shared).await?;
                continue;
            }
            let cur = self.cur.as_mut().expect("available");
            let n = (out.len() - filled).min(cur.as_slice().len());
            out[filled..filled + n].copy_from_slice(&cur.as_slice()[..n]);
            cur.advance(n);
            filled += n;
        }
        Ok(())
    }

    // A DATA payload: zero-copy when it lies inside one received chunk.
    async fn data(
        &mut self,
        shared: &Shared,
        len: usize,
        hint: AllocHint,
    ) -> Result<Buf, Arc<str>> {
        if len == 0 {
            return Ok(shared.pool.allocate(0, 0, 0));
        }
        if self.available() == 0 {
            self.chunk(shared).await?;
        }
        let cur = self.cur.as_mut().expect("chunk read");
        if cur.as_slice().len() >= len {
            return Ok(cur.split_to(len));
        }
        let mut buf = shared.pool.allocate(hint.headroom, len, hint.tailroom);
        let mut left = len;
        while left > 0 {
            if self.available() == 0 {
                self.chunk(shared).await?;
                continue;
            }
            let cur = self.cur.as_mut().expect("available");
            let n = left.min(cur.as_slice().len());
            buf.append(&cur.as_slice()[..n]);
            cur.advance(n);
            left -= n;
        }
        Ok(buf)
    }
}

async fn reader(shared: Arc<Shared>, recv: Pin<Box<dyn RecvStream>>) {
    let mut input = Input { recv, cur: None };
    let reason = loop {
        let mut head = [0; frame::HEADER_LEN];
        if let Err(e) = input.exact(&shared, &mut head).await {
            break e;
        }
        let head = Head::parse(&head);
        if head.len > frame::MAX_FRAME {
            let mut st = shared.lock();
            shared.connection_error(&mut st, ErrorCode::FrameSize, "frame exceeds 16384 bytes");
            return;
        }
        let payload = if head.kind == frame::DATA {
            match input
                .data(&shared, head.len, shared.alloc_hint(head.stream))
                .await
            {
                Ok(b) => Payload::Data(b),
                Err(e) => break e,
            }
        } else {
            let mut v = vec![0; head.len];
            if let Err(e) = input.exact(&shared, &mut v).await {
                break e;
            }
            Payload::Other(v)
        };
        if shared.on_frame(head, payload).is_err() {
            // The writer sends GOAWAY, then closes.
            return;
        }
        if let Err(e) = shared.answers_taken().await {
            break e;
        }
    };
    shared.shut(reason);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stalled(streams: usize, windows: Windows) -> (Arc<Shared>, tokio::io::DuplexStream) {
        let pool = BufPool::new(1 << 20);
        let (socket, peer) = tokio::io::duplex(64 << 10);
        let io = crate::testing::duplex(socket, pool.clone());
        let shared = Shared::new(io.recv, io.send, pool, windows);
        {
            let mut st = shared.lock();
            st.conn_send_window = 0;
            for _ in 0..streams {
                shared.create(
                    &mut st,
                    Request {
                        headers: vec![(":method".into(), "CONNECT".into())],
                        priority: crate::h2::priority::TUNNEL,
                        end_stream: false,
                    },
                );
            }
        }
        (shared, peer)
    }

    fn receiving(streams: usize, windows: Windows) -> Arc<Shared> {
        let (shared, _peer) = stalled(streams, windows);
        // Drive both sides before yielding to the writer.
        shared.collect(&mut Vec::new()); // request HEADERS
        for i in 0..streams {
            shared
                .on_header_block(shared.lock(), (2 * i + 1) as u32, 0, &[0x88]) // :status 200
                .unwrap();
        }
        shared
    }

    fn data(shared: &Shared, id: u32, byte: u8) {
        let head = Head {
            len: frame::MAX_FRAME,
            kind: frame::DATA,
            flags: 0,
            stream: id,
        };
        let buf = shared.buf_from(&[byte; frame::MAX_FRAME]);
        shared.on_frame(head, Payload::Data(buf)).unwrap();
    }

    fn read_data(shared: &Shared, id: u32, byte: u8) {
        let mut cx = Context::from_waker(Waker::noop());
        let Poll::Ready(Ok(Some(buf))) = shared.poll_data(id, &mut cx) else {
            panic!("missing DATA on stream {id}");
        };
        assert!(buf.as_slice() == [byte; frame::MAX_FRAME]);
    }

    #[tokio::test(start_paused = true)]
    async fn compact_credit_keeps_up_with_delayed_window_updates() {
        // One 16 KiB DATA per tick. An update takes 3/4 of a window to reach
        // the peer: stream-limited with one stream, connection-limited with four.
        for (streams, delay) in [(1, 96), (4, 192)] {
            let shared = receiving(streams, Windows::COMPACT);
            let mut credit = vec![Windows::COMPACT.stream; 2 * streams];
            credit[0] = Windows::COMPACT.conn;
            let mut flight = VecDeque::<(usize, usize, u32)>::new();
            let mut out = Vec::new();
            let mut sent = 0;
            let mut updates = 0;
            for tick in 0..1024 {
                while let Some((_, id, n)) = flight.pop_front_if(|(due, ..)| *due == tick) {
                    credit[id] += n;
                }
                let id = 2 * (sent % streams) + 1;
                let size = frame::MAX_FRAME as u32;
                if credit[0] < size || credit[id] < size {
                    continue;
                }
                credit[0] -= size;
                credit[id] -= size;
                data(&shared, id as u32, sent as u8);
                read_data(&shared, id as u32, sent as u8);
                sent += 1;
                shared.collect(&mut out);
                for buf in out.drain(..) {
                    let wire = buf.as_slice();
                    let (header, payload) = wire.split_at(frame::HEADER_LEN);
                    let head = Head::parse(header.try_into().unwrap());
                    assert_eq!(
                        (head.kind, head.len, payload.len()),
                        (frame::WINDOW_UPDATE, 4, 4)
                    );
                    let n = frame::u31(payload);
                    assert_eq!(
                        n,
                        if head.stream == 0 {
                            512 << 10
                        } else {
                            256 << 10
                        }
                    );
                    flight.push_back((tick + delay, head.stream as usize, n));
                    updates += 1;
                }
            }
            assert_eq!(sent, 1024, "credit stall with {streams} stream(s)");
            assert_eq!(updates, 96); // Six per MiB across both levels.
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_busy_stream_can_reuse_the_last_frame_beside_stalled_readers() {
        for read_first in [false, true] {
            let shared = receiving(3, Windows::COMPACT);
            data(&shared, 5, 42);
            if read_first {
                read_data(&shared, 5, 42);
            }
            // Two stalled readers occupy everything but one frame.
            for i in 0..255 {
                data(&shared, if i < 128 { 1 } else { 3 }, 0);
            }
            if !read_first {
                read_data(&shared, 5, 42);
            }
            for _ in 0..3 {
                assert_eq!(shared.lock().conn_peer_avail, frame::MAX_FRAME as i64);
                data(&shared, 5, 42);
                read_data(&shared, 5, 42);
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn compact_slow_readers_only_return_consumed_credit() {
        let shared = receiving(2, Windows::COMPACT);
        for byte in 0..128 {
            for id in [1, 3] {
                data(&shared, id, byte);
            }
        }
        {
            let st = shared.lock();
            assert!(st.control.is_empty());
            assert_eq!(st.conn_peer_avail, 0);
            assert!(st.streams.values().all(|s| s.peer_avail == 0));
        }
        for byte in 0..32 {
            read_data(&shared, 1, byte);
        }
        let st = shared.lock();
        assert_eq!(st.conn_peer_avail, frame::MAX_FRAME as i64);
        assert_eq!(st.conn_peer_avail + st.conn_unacked, 512 << 10);
        assert_eq!(st.streams[&1].peer_avail, 512 << 10);
        assert_eq!(st.streams[&3].peer_avail, 0);
        assert_eq!(st.control.len(), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn official_windows_still_require_more_than_half_consumed() {
        let shared = receiving(2, Windows::OFFICIAL);
        // Two streams at 32 MiB each also put the connection at half.
        for i in 0..2048 {
            for id in [1, 3] {
                data(&shared, id, i as u8);
                read_data(&shared, id, i as u8);
            }
        }
        assert!(shared.lock().control.is_empty());
        data(&shared, 1, 0);
        read_data(&shared, 1, 0);
        let st = shared.lock();
        assert_eq!(st.control.len(), 2);
        assert_eq!(st.conn_unacked, 0);
        assert_eq!(st.streams[&1].unacked, 0);
        assert_eq!(st.streams[&3].unacked, 32 << 20);
    }

    #[tokio::test(start_paused = true)]
    async fn connection_credit_resumes_round_robin_without_visiting_idle_streams() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::time::timeout;
        let (shared, mut peer) = stalled(MAX_STREAMS_LIMIT, Windows::OFFICIAL);
        shared.start();
        for id in [1, 3] {
            shared
                .send(id, shared.buf_from(&[id as u8; 32]), Split::Whole)
                .unwrap();
        }
        let mut preface = vec![0; initial_bytes(Windows::OFFICIAL).len()];
        peer.read_exact(&mut preface).await.unwrap();
        let mut head = [0; frame::HEADER_LEN];
        for _ in 0..MAX_STREAMS_LIMIT {
            peer.read_exact(&mut head).await.unwrap();
            let head = Head::parse(&head);
            assert_eq!(head.kind, frame::HEADERS);
            peer.read_exact(&mut vec![0; head.len]).await.unwrap();
        }
        assert_eq!(shared.lock().ready_visits, 0);
        let mut update = Vec::new();
        frame::push(&mut update, frame::WINDOW_UPDATE, 0, 0, &1u32.to_be_bytes());
        for n in 0..64 {
            peer.write_all(&update).await.unwrap();
            timeout(Duration::from_secs(1), peer.read_exact(&mut head))
                .await
                .unwrap()
                .unwrap();
            let head = Head::parse(&head);
            let id = if n % 2 == 0 { 1 } else { 3 };
            assert_eq!((head.kind, head.stream, head.len), (frame::DATA, id, 1));
            assert_eq!(peer.read_u8().await.unwrap(), id as u8);
        }
        let st = shared.lock();
        assert_eq!(st.ready_visits, 64);
        assert!(st.ready.is_empty());
    }

    #[tokio::test]
    async fn window_updates_only_wake_for_newly_writable_data() {
        use futures_util::FutureExt;
        // Drive the collector before yielding to the writer so that every
        // notification can be counted independently.
        let (shared, _peer) = stalled(2, Windows::OFFICIAL);
        let notified = || shared.write_wake.notified().now_or_never().is_some();
        let update = |stream, inc: u32| {
            let head = Head {
                len: 4,
                kind: frame::WINDOW_UPDATE,
                flags: 0,
                stream,
            };
            shared
                .on_frame(head, Payload::Other(inc.to_be_bytes().to_vec()))
                .unwrap();
        };
        let initial = |size: u32| {
            let head = Head {
                len: 6,
                kind: frame::SETTINGS,
                flags: 0,
                stream: 0,
            };
            let mut settings = frame::SETTINGS_INITIAL_WINDOW_SIZE.to_be_bytes().to_vec();
            settings.extend_from_slice(&size.to_be_bytes());
            shared.on_frame(head, Payload::Other(settings)).unwrap();
            assert!(notified()); // SETTINGS ACK
        };
        assert!(notified()); // HEADERS
        shared.collect(&mut Vec::new());
        for id in [1, 3] {
            shared
                .send(id, shared.buf_from(b"abcdef"), Split::Whole)
                .unwrap();
        }
        assert!(!notified());
        update(0, 1);
        assert!(notified());
        update(0, 1);
        assert!(!notified());
        shared.collect(&mut Vec::new());
        assert_eq!(shared.lock().ready, [3, 1]);
        initial(0);
        assert!(shared.lock().ready.is_empty());
        update(0, 1);
        update(1, 2); // -2 to zero
        assert!(!notified());
        update(1, 1);
        assert!(notified());
        shared.collect(&mut Vec::new());
        assert_eq!(shared.lock().streams[&1].queued, 3);
        initial(1);
        shared.release(3);
        assert!(notified()); // RST_STREAM
        assert_eq!(shared.lock().ready, [1]);
        update(0, 1);
        assert!(notified());
        shared.collect(&mut Vec::new());
        assert_eq!(shared.lock().streams[&1].queued, 2);
        shared.release(1);
        assert!(notified());
        update(0, 1);
        assert!(!notified());
        assert!(shared.lock().ready.is_empty());
    }

    #[test]
    fn initial_frames_match_the_official_client() {
        let bytes = initial_bytes(Windows::OFFICIAL);
        let capture =
            include_bytes!("../../../../../tools/conformance/tests/fixtures/naive-h2-single.bin");
        assert_eq!(bytes.len(), 24 + 9 + 24 + 9 + 4);
        assert_eq!(bytes[..], capture[..bytes.len()]);
    }

    #[test]
    fn compact_windows_change_only_the_two_window_values() {
        let official = initial_bytes(Windows::OFFICIAL);
        let compact = initial_bytes(Windows::COMPACT);
        assert_eq!(official.len(), compact.len());
        let differs: Vec<usize> = (0..official.len())
            .filter(|&i| official[i] != compact[i])
            .collect();
        // SETTINGS_INITIAL_WINDOW_SIZE's value and the WINDOW_UPDATE increment.
        let settings = frame::PREFACE.len() + 9;
        assert!(
            differs
                .iter()
                .all(|&i| (settings + 14..settings + 18).contains(&i) || i >= compact.len() - 4)
        );
        assert_eq!(
            compact[settings + 14..settings + 18],
            (2u32 << 20).to_be_bytes()
        );
        assert_eq!(
            compact[compact.len() - 4..],
            ((4u32 << 20) - 65535).to_be_bytes()
        );
    }
}
