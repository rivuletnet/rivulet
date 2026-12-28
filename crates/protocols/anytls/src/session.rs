//! One AnyTLS session: the session layer over one TLS connection
//! (`docs/protocol.md`, "会话").
//!
//! A writer task owns the TLS send half and applies the padding scheme to
//! the session's first writes; a reader task owns the receive half, parses
//! frames and hands stream data to the streams. A stream is usable at once:
//! its open request (`cmdSYN` and the target) goes out with the program's
//! first data, or alone after [`OPEN_DELAY`], and nothing waits for the
//! server's `cmdSYNACK`, which reports a failure to reach the target and,
//! when it does not come in time, a session that stopped answering (see
//! [`SYNACK_TIMEOUT`]).
//!
//! The protocol has no stream reset, so a stream abandoned without an
//! orderly end aborts its whole session: the server then sees the TLS
//! connection end and drops the stream's upstream connection instead of
//! closing it in an orderly way.
use crate::{
    frame::{self, Cmd, HEADER_LEN, MAX_DATA},
    padding::Scheme,
};
use rivulet_core::{
    addr::{Target, wire},
    buf::{Buf, BufPool},
    cancel::CancellationToken,
    error::{FlowError, FlowErrorKind},
    path::{PathSource, Throttled},
    stream::{Duplex, RecvStream, SendStream},
};
use std::{
    collections::{HashMap, VecDeque},
    fmt,
    future::poll_fn,
    io,
    pin::Pin,
    sync::{Arc, Mutex, Weak},
    task::{Context, Poll, Waker},
    time::Duration,
};
use tokio::time::{sleep, timeout};

/// Bytes queued for the writer before stream senders wait.
const SEND_LIMIT: usize = 256 << 10;
/// With this many items queued, heartbeats go unanswered: a server that sends
/// them without reading the answers would fill the queue.
const ANSWER_LIMIT: usize = 1024;
/// Bytes a stream may hold unread before the session stops reading.
const RECV_LIMIT: usize = 512 << 10;
/// A version 2 server must answer a stream's open request (`cmdSYNACK`,
/// or data for the stream) within this long, or the session is closed.
/// The official client's deadline, observed with `rivulet-conformance
/// anytls observe`; it counts only `cmdSYNACK`.
pub const SYNACK_TIMEOUT: Duration = Duration::from_secs(3);
/// A stream's open request waits this long for the program's first data, so
/// the target and the data reach the server together; a program that only
/// reads (the server speaks first) waits no longer than this. The shared
/// transport's lazy handshakes use the same delay.
pub const OPEN_DELAY: Duration = rivulet_transport::lazy::DELAY;
/// After our `cmdFIN`, the receive half ends once nothing has arrived for
/// twice the session's round-trip time, within these bounds (servers never
/// answer a `cmdFIN`; what they sent before seeing it arrives within about
/// one round trip). The floor only matters on loopback and LANs, where
/// 1 ms is far above the round trip; a longer floor leaves a program that
/// half-closes and waits for the end (connection after connection) idle
/// for that long each time.
pub const AFTER_FIN: (Duration, Duration) = (Duration::from_millis(1), Duration::from_millis(250));
/// A control frame (the settings, an open request, `cmdFIN`, a heartbeat
/// answer) that cannot be written within this long closes the session, as
/// the official client's write deadline does.
pub const CONTROL_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a graceful close may take to send TLS close_notify.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);

/// Why a session or stream ended abnormally.
#[derive(Clone, Debug)]
pub(crate) struct Failure {
    kind: io::ErrorKind,
    message: Arc<str>,
    /// The server's reply that it could not reach the target.
    destination: bool,
}

impl Failure {
    pub(crate) fn new(kind: io::ErrorKind, message: impl Into<Arc<str>>) -> Self {
        Self {
            kind,
            message: message.into(),
            destination: false,
        }
    }
    /// The server could not reach the target: it said so in its answer.
    fn destination(message: impl Into<Arc<str>>) -> Self {
        Self {
            destination: true,
            ..Self::new(io::ErrorKind::ConnectionRefused, message)
        }
    }
    fn io(&self) -> io::Error {
        if self.kind == io::ErrorKind::PermissionDenied {
            io::Error::new(
                self.kind,
                FlowError::new(FlowErrorKind::Auth, self.message.to_string()),
            )
        } else if self.destination {
            io::Error::new(
                self.kind,
                FlowError::new(FlowErrorKind::Refused, self.message.to_string())
                    .with_destination_reply(),
            )
        } else {
            io::Error::new(self.kind, self.message.to_string())
        }
    }
    fn from_io(e: &io::Error) -> Self {
        Self::new(e.kind(), e.to_string())
    }
}

/// What a session reports to the client that owns it.
pub(crate) trait Owner: Send + Sync + 'static {
    /// The server sent a new padding scheme for later sessions.
    fn update_scheme(&self, scheme: Scheme);
    /// The session's last stream ended and the session can be reused.
    fn idle(&self, session: Arc<Session>);
}

struct State {
    /// Items to write, and whether each is a control frame (see
    /// [`CONTROL_WRITE_TIMEOUT`]).
    queue: VecDeque<(Buf, bool)>,
    queued: usize,
    /// Items ever queued and ever flushed, for [`SendStream::poll_flush`].
    pushed: u64,
    flushed: u64,
    writer: Option<Waker>,
    senders: Vec<Waker>,
    streams: HashMap<u32, Arc<Stream>>,
    next_sid: u32,
    /// The settings frame, sent with the first stream's open request.
    settings: Option<Vec<u8>>,
    closed: Option<Failure>,
    graceful: bool,
    /// The server's protocol version; 1 until `cmdServerSettings` says otherwise.
    server_version: u32,
    /// Chunks received so far, to tell whether the server said anything
    /// since some point.
    received: u64,
    /// Round-trip estimate: the time to the server's first answer (the
    /// settings are sent at once), until then half the carrier's setup.
    rtt: Duration,
    started: tokio::time::Instant,
    active: usize,
    /// Cleared when the session must not be reused after its streams end.
    reusable: bool,
}

impl State {
    fn push(&mut self, buf: Buf) {
        self.push_item(buf, false);
    }
    /// Queues a control frame: written with [`CONTROL_WRITE_TIMEOUT`].
    fn push_control(&mut self, buf: Buf) {
        self.push_item(buf, true);
    }
    fn push_item(&mut self, buf: Buf, control: bool) {
        self.queued += buf.as_slice().len();
        self.queue.push_back((buf, control));
        self.pushed += 1;
        if let Some(w) = self.writer.take() {
            w.wake();
        }
    }
    fn wake_senders(&mut self) {
        for w in self.senders.drain(..) {
            w.wake();
        }
    }
    fn wait(&mut self, cx: &Context<'_>) {
        if !self.senders.iter().any(|w| w.will_wake(cx.waker())) {
            self.senders.push(cx.waker().clone());
        }
    }
}

/// A session shared by its streams, its tasks and the client's idle pool.
pub(crate) struct Session {
    seq: u64,
    /// From [`rivulet_core::flow::next_session_id`].
    id: u64,
    /// When the session was established (Unix milliseconds).
    established_ms: u64,
    /// The path its connection runs over, read at most once a second.
    path: Option<Arc<dyn PathSource>>,
    pool: BufPool,
    state: Mutex<State>,
    cancel: CancellationToken,
    owner: Weak<dyn Owner>,
    /// This session, for handing it back to the owner.
    me: Weak<Session>,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("seq", &self.seq)
            .finish_non_exhaustive()
    }
}

/// Everything needed to start a session over an established TLS stream.
pub(crate) struct Start {
    pub(crate) seq: u64,
    /// The path the connection runs over, if the dial handed one over.
    pub(crate) path: Option<Arc<dyn PathSource>>,
    /// How long dialing and TLS took (about two round trips).
    pub(crate) connect_time: Duration,
    pub(crate) tls: Duplex,
    /// The authentication: password hash, padding length and padding.
    pub(crate) auth: Buf,
    /// The settings frame.
    pub(crate) settings: Vec<u8>,
    pub(crate) scheme: Arc<Scheme>,
    pub(crate) pool: BufPool,
    pub(crate) owner: Weak<dyn Owner>,
}

impl Session {
    /// What a flow on the session is told: its streams now.
    pub(crate) fn facts(&self) -> rivulet_core::flow::SessionFacts {
        let flows = self.state.lock().unwrap().active;
        rivulet_core::flow::SessionFacts {
            id: self.id,
            established_ms: self.established_ms,
            flows: u32::try_from(flows).unwrap_or(u32::MAX),
            remote: self.remote(),
        }
    }
    /// The address the session's connection reached, when known.
    pub(crate) fn remote(&self) -> Option<std::net::SocketAddr> {
        self.path.as_ref()?.remote()
    }
    /// The path the session's connection runs over.
    pub(crate) fn path(&self) -> Option<Arc<dyn PathSource>> {
        self.path.clone()
    }
    /// Queues the authentication and starts the session's tasks.
    pub(crate) fn start(start: Start) -> Arc<Self> {
        let Start {
            seq,
            path,
            connect_time,
            tls,
            auth,
            settings,
            scheme,
            pool,
            owner,
        } = start;
        let session = Arc::new_cyclic(|me| Self {
            seq,
            id: rivulet_core::flow::next_session_id(),
            established_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            path: path.map(|path| Throttled::new(path) as Arc<dyn PathSource>),
            pool,
            cancel: CancellationToken::new(),
            owner,
            me: me.clone(),
            state: Mutex::new(State {
                queue: VecDeque::new(),
                queued: 0,
                pushed: 0,
                flushed: 0,
                writer: None,
                senders: Vec::new(),
                streams: HashMap::new(),
                next_sid: 1,
                settings: Some(settings),
                closed: None,
                graceful: false,
                server_version: 1,
                received: 0,
                rtt: connect_time / 2,
                started: tokio::time::Instant::now(),
                active: 0,
                reusable: true,
            }),
        });
        session.state.lock().unwrap().push(auth);
        let Duplex { recv, send } = tls;
        tokio::spawn(write_loop(session.clone(), send, scheme));
        tokio::spawn(read_loop(session.clone(), recv));
        session
    }

    /// Order of creation within the client; newer sessions are reused first.
    pub(crate) fn seq(&self) -> u64 {
        self.seq
    }

    /// Whether the session can carry new streams.
    pub(crate) fn usable(&self) -> bool {
        let state = self.state.lock().unwrap();
        state.closed.is_none() && state.reusable
    }

    /// Keeps the session from being reused once its streams end.
    pub(crate) fn retire(&self) {
        self.state.lock().unwrap().reusable = false;
    }

    /// Ends an idle session in an orderly way (TLS close_notify).
    pub(crate) fn close(&self) {
        let mut state = self.state.lock().unwrap();
        if state.closed.is_some() {
            return;
        }
        state.closed = Some(Failure::new(
            io::ErrorKind::ConnectionAborted,
            "session closed",
        ));
        state.graceful = true;
        let streams: Vec<_> = state.streams.values().cloned().collect();
        if let Some(w) = state.writer.take() {
            w.wake();
        }
        state.wake_senders();
        let failure = state.closed.clone().expect("just set");
        drop(state);
        for stream in streams {
            stream.fail(&failure);
        }
    }

    /// Ends the session abnormally: every stream fails with `failure`.
    pub(crate) fn fail(&self, failure: Failure) {
        let mut state = self.state.lock().unwrap();
        if state.closed.is_some() && !state.graceful {
            return;
        }
        state.closed = Some(failure.clone());
        state.graceful = false;
        let streams: Vec<_> = state.streams.values().cloned().collect();
        state.wake_senders();
        drop(state);
        self.cancel.cancel();
        for stream in streams {
            stream.fail(&failure);
        }
    }

    fn failure(&self) -> Option<Failure> {
        self.state.lock().unwrap().closed.clone()
    }

    /// Opens a stream to `target`: `cmdSYN` and the target address in one
    /// write, preceded by the settings on the session's first stream.
    pub(crate) fn open(self: &Arc<Self>, target: &Target) -> Result<Duplex, FlowError> {
        let mut address = Vec::with_capacity(wire::MAX_LEN);
        wire::encode_to_vec(wire::SOCKS, target, &mut address);
        let mut state = self.state.lock().unwrap();
        if let Some(f) = &state.closed {
            return Err(FlowError::new(FlowErrorKind::Io, f.io()));
        }
        if !state.reusable && state.active == 0 && state.settings.is_none() {
            return Err(FlowError::new(FlowErrorKind::Io, "session retired"));
        }
        let sid = state.next_sid;
        state.next_sid = sid
            .checked_add(1)
            .ok_or_else(|| FlowError::new(FlowErrorKind::Protocol, "stream IDs exhausted"))?;
        let stream = Arc::new(Stream {
            sid,
            state: Mutex::new(StreamState {
                data: VecDeque::new(),
                bytes: 0,
                eof: false,
                failure: None,
                recv_waker: None,
                reader_waker: None,
                recv_dropped: false,
                acked: false,
                peer_fin: false,
                fin_sent: false,
                send_closed: false,
                released: false,
                pieces: 0,
                pending_open: Some(address),
                opened: false,
            }),
        });
        state.streams.insert(sid, stream.clone());
        state.active += 1;
        drop(state);
        tokio::spawn(open_later(Arc::downgrade(self), Arc::downgrade(&stream)));
        let done = Arc::new(Done {
            session: self.clone(),
            sid,
        });
        Ok(Duplex {
            recv: Box::pin(StreamRecv {
                stream: stream.clone(),
                _done: done.clone(),
            }),
            send: Box::pin(StreamSend {
                session: self.clone(),
                stream,
                closed: false,
                last: 0,
                _done: done,
            }),
        })
    }

    /// Sends the stream's open request (`cmdSYN` and the target, after the
    /// settings on the session's first stream) if it has not gone out yet.
    /// Called with the session state locked, before the stream's first
    /// data, on its end, or after [`OPEN_DELAY`].
    fn open_pending(&self, state: &mut State, stream: &Arc<Stream>) {
        let Some(address) = stream.state.lock().unwrap().pending_open.take() else {
            return;
        };
        let mut bytes = state.settings.take().unwrap_or_default();
        frame::push(&mut bytes, Cmd::Syn, stream.sid, &[]);
        frame::push(&mut bytes, Cmd::Psh, stream.sid, &address);
        let mut buf = self.pool.allocate(0, bytes.len(), 0);
        buf.append(&bytes);
        state.push_control(buf);
        stream.state.lock().unwrap().opened = true;
        // As the official client: not on a session's first stream, whose
        // open goes out with the settings on a fresh connection.
        if stream.sid >= 2 {
            tokio::spawn(watch_open(self.me.clone(), Arc::downgrade(stream)));
        }
    }

    /// Both halves of stream `sid` are gone.
    fn finished(&self, sid: u32) {
        self.release(sid);
    }

    /// Releases stream `sid` once both directions ended in an orderly way,
    /// before the halves are dropped: the session can take the next stream
    /// at once (a relay drops the halves only after passing the end on).
    fn release_if_done(&self, stream: &Stream) {
        let done = {
            let state = stream.state.lock().unwrap();
            !state.released && state.eof && state.send_closed
        };
        if done {
            self.release(stream.sid);
        }
    }

    /// Ends the session's part in stream `sid`, once.
    fn release(&self, sid: u32) {
        let Some(stream) = self.stream(sid) else {
            return;
        };
        if std::mem::replace(&mut stream.state.lock().unwrap().released, true) {
            return;
        }
        let mut state = self.state.lock().unwrap();
        let stream = state.streams.remove(&sid);
        state.active -= 1;
        // The server has not closed the stream: close it now, before the
        // session can carry another one.
        if state.closed.is_none()
            && stream.is_some_and(|s| {
                let mut s = s.state.lock().unwrap();
                // A stream that never went out ends without a trace.
                s.pending_open = None;
                s.opened && !s.peer_fin && !s.fin_sent
            })
        {
            let mut buf = self.pool.allocate(0, HEADER_LEN, 0);
            buf.append(&frame::header(Cmd::Fin, sid, 0));
            state.push_control(buf);
        }
        let idle = state.active == 0 && state.closed.is_none();
        let reusable = state.reusable;
        drop(state);
        if !idle {
            return;
        }
        match (self.owner.upgrade(), self.me.upgrade()) {
            (Some(owner), Some(me)) if reusable => owner.idle(me),
            _ => self.close(),
        }
    }

    fn answer(&self, cmd: Cmd, sid: u32) {
        let mut buf = self.pool.allocate(0, HEADER_LEN, 0);
        buf.append(&frame::header(cmd, sid, 0));
        let mut state = self.state.lock().unwrap();
        if state.closed.is_none() && state.queue.len() < ANSWER_LIMIT {
            state.push_control(buf);
        }
    }

    fn stream(&self, sid: u32) -> Option<Arc<Stream>> {
        self.state.lock().unwrap().streams.get(&sid).cloned()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

// Sends the open request of a stream that has not written within
// `OPEN_DELAY`.
async fn open_later(session: Weak<Session>, stream: Weak<Stream>) {
    sleep(OPEN_DELAY).await;
    let (Some(session), Some(stream)) = (session.upgrade(), stream.upgrade()) else {
        return;
    };
    let mut state = session.state.lock().unwrap();
    if state.closed.is_none() {
        session.open_pending(&mut state, &stream);
    }
}

// Closes the session when a version 2 server has not answered a stream's
// open request in time: neither `cmdSYNACK` nor data for the stream (the
// official client counts only `cmdSYNACK`).
async fn watch_open(session: Weak<Session>, stream: Weak<Stream>) {
    sleep(SYNACK_TIMEOUT).await;
    let (Some(session), Some(stream)) = (session.upgrade(), stream.upgrade()) else {
        return;
    };
    {
        let s = stream.state.lock().unwrap();
        // Data or an end from the server on the stream also answers it: a
        // session that is delivering is never closed.
        if s.acked || s.pieces > 0 || s.peer_fin || s.released || s.failure.is_some() {
            return;
        }
    }
    if session.state.lock().unwrap().server_version < 2 {
        return;
    }
    session.fail(Failure::new(
        io::ErrorKind::TimedOut,
        "the AnyTLS server did not answer the stream's open request in time",
    ));
}

async fn write_loop(session: Arc<Session>, mut tls: Pin<Box<dyn SendStream>>, scheme: Arc<Scheme>) {
    let cancel = session.cancel.clone();
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => return,
        result = write_all(&session, &mut tls, &scheme) => result,
    };
    match result {
        Ok(()) => {
            let _ = timeout(CLOSE_TIMEOUT, poll_fn(|cx| tls.as_mut().poll_close(cx))).await;
            session.cancel.cancel();
        }
        Err(e) => session.fail(Failure::from_io(&e)),
    }
}

/// Writes queued items until the session closes; `Ok` after a graceful close.
async fn write_all(
    session: &Session,
    tls: &mut Pin<Box<dyn SendStream>>,
    scheme: &Scheme,
) -> io::Result<()> {
    let mut packet: u32 = 0;
    let mut written: u64 = 0;
    let mut dirty = false;
    loop {
        let next = poll_fn(|cx| {
            let mut state = session.state.lock().unwrap();
            if let Some((buf, control)) = state.queue.pop_front() {
                state.queued -= buf.as_slice().len();
                state.wake_senders();
                return Poll::Ready(Ok(Some((buf, control))));
            }
            if dirty {
                return Poll::Ready(Ok(None));
            }
            if let Some(f) = &state.closed {
                return Poll::Ready(if state.graceful {
                    Err(None)
                } else {
                    Err(Some(f.io()))
                });
            }
            state.writer = Some(cx.waker().clone());
            Poll::Pending
        })
        .await;
        match next {
            Ok(Some((buf, control))) => {
                let index = packet;
                packet = packet.saturating_add(1);
                written += 1;
                let write = async {
                    if index == 0 || index >= scheme.stop() {
                        send(tls, buf).await?;
                    } else {
                        let pieces = scheme.split(index, buf.as_slice(), &session.pool);
                        drop(buf);
                        for piece in pieces {
                            send(tls, piece).await?;
                        }
                    }
                    if control {
                        poll_fn(|cx| tls.as_mut().poll_flush(cx)).await?;
                    }
                    io::Result::Ok(())
                };
                if control {
                    // A control frame goes out at once, within a deadline,
                    // as the official client writes them.
                    timeout(CONTROL_WRITE_TIMEOUT, write).await.map_err(|_| {
                        io::Error::new(
                            io::ErrorKind::TimedOut,
                            "an AnyTLS control frame could not be written in time",
                        )
                    })??;
                    dirty = false;
                    let mut state = session.state.lock().unwrap();
                    state.flushed = written;
                    state.wake_senders();
                } else {
                    write.await?;
                    dirty = true;
                }
            }
            Ok(None) => {
                poll_fn(|cx| tls.as_mut().poll_flush(cx)).await?;
                dirty = false;
                let mut state = session.state.lock().unwrap();
                state.flushed = written;
                state.wake_senders();
            }
            Err(None) => return Ok(()),
            Err(Some(e)) => return Err(e),
        }
    }
}

async fn send(tls: &mut Pin<Box<dyn SendStream>>, buf: Buf) -> io::Result<()> {
    poll_fn(|cx| tls.as_mut().poll_ready(cx)).await?;
    tls.as_mut().start_send(buf)
}

async fn read_loop(session: Arc<Session>, mut tls: Pin<Box<dyn RecvStream>>) {
    let cancel = session.cancel.clone();
    let failure = tokio::select! {
        biased;
        _ = cancel.cancelled() => return,
        failure = read_all(&session, &mut tls) => failure,
    };
    session.fail(failure);
}

async fn read_all(session: &Session, tls: &mut Pin<Box<dyn RecvStream>>) -> Failure {
    let mut parser = Parser::Header {
        bytes: [0; HEADER_LEN],
        have: 0,
    };
    loop {
        match poll_fn(|cx| tls.as_mut().poll_recv(cx)).await {
            Ok(Some(buf)) => {
                {
                    let mut state = session.state.lock().unwrap();
                    if state.received == 0 {
                        state.rtt = state.started.elapsed();
                    }
                    state.received += 1;
                }
                if let Err(f) = parser.feed(session, buf).await {
                    return f;
                }
            }
            Ok(None) if session.state.lock().unwrap().received == 0 => return rejected(),
            Ok(None) => {
                return Failure::new(
                    io::ErrorKind::ConnectionReset,
                    "the AnyTLS server closed the session",
                );
            }
            Err(e)
                if e.kind() == io::ErrorKind::ConnectionReset
                    && session.state.lock().unwrap().received == 0 =>
            {
                return rejected();
            }
            Err(e) => return Failure::from_io(&e),
        }
    }
}

/// A server that ends the session without having said anything turned the
/// password down: it closes silently (or falls back to a web server, which
/// shows up as garbage instead), while a version 2 server that accepted it
/// answers the settings at once. Reported as `PermissionDenied`, which maps
/// to [`FlowErrorKind::Auth`](rivulet_core::error::FlowErrorKind::Auth).
fn rejected() -> Failure {
    Failure::new(
        io::ErrorKind::PermissionDenied,
        "the AnyTLS server closed the session without answering (wrong password?)",
    )
}

enum Parser {
    Header {
        bytes: [u8; HEADER_LEN],
        have: usize,
    },
    Data {
        sid: u32,
        left: usize,
    },
    Control {
        cmd: u8,
        sid: u32,
        left: usize,
        data: Vec<u8>,
    },
}

impl Parser {
    async fn feed(&mut self, session: &Session, mut buf: Buf) -> Result<(), Failure> {
        loop {
            if buf.as_slice().is_empty() {
                // A frame without data completes without further input.
                if let Self::Control { left: 0, .. } = self {
                } else {
                    return Ok(());
                }
            }
            match self {
                Self::Header { bytes, have } => {
                    let n = (HEADER_LEN - *have).min(buf.as_slice().len());
                    bytes[*have..*have + n].copy_from_slice(&buf.as_slice()[..n]);
                    buf.advance(n);
                    *have += n;
                    if *have < HEADER_LEN {
                        continue;
                    }
                    let head = frame::decode(bytes);
                    *self = if head.cmd == Cmd::Psh as u8 && head.len > 0 {
                        Self::Data {
                            sid: head.sid,
                            left: head.len,
                        }
                    } else {
                        Self::Control {
                            cmd: head.cmd,
                            sid: head.sid,
                            left: head.len,
                            data: Vec::new(),
                        }
                    };
                }
                Self::Data { sid, left } => {
                    let n = (*left).min(buf.as_slice().len());
                    let piece = if n == buf.as_slice().len() {
                        std::mem::replace(&mut buf, session.pool.allocate(0, 0, 0))
                    } else {
                        buf.split_to(n)
                    };
                    *left -= n;
                    let sid = *sid;
                    if *left == 0 {
                        *self = Self::header();
                    }
                    deliver(session, sid, piece).await;
                }
                Self::Control {
                    cmd,
                    sid,
                    left,
                    data,
                } => {
                    let n = (*left).min(buf.as_slice().len());
                    if *cmd != Cmd::Waste as u8 {
                        data.extend_from_slice(&buf.as_slice()[..n]);
                    }
                    buf.advance(n);
                    *left -= n;
                    if *left > 0 {
                        continue;
                    }
                    let (cmd, sid, data) = (*cmd, *sid, std::mem::take(data));
                    *self = Self::header();
                    control(session, cmd, sid, data)?;
                }
            }
        }
    }

    fn header() -> Self {
        Self::Header {
            bytes: [0; HEADER_LEN],
            have: 0,
        }
    }
}

async fn deliver(session: &Session, sid: u32, piece: Buf) {
    let Some(stream) = session.stream(sid) else {
        return;
    };
    let mut piece = Some(piece);
    poll_fn(|cx| {
        let mut state = stream.state.lock().unwrap();
        if state.recv_dropped || state.eof || state.failure.is_some() {
            return Poll::Ready(());
        }
        if state.bytes >= RECV_LIMIT {
            state.reader_waker = Some(cx.waker().clone());
            return Poll::Pending;
        }
        let piece = piece.take().expect("delivered once");
        state.pieces += 1;
        state.bytes += piece.as_slice().len();
        Buf::gather(&mut state.data, piece, &session.pool);
        if let Some(w) = state.recv_waker.take() {
            w.wake();
        }
        Poll::Ready(())
    })
    .await;
}

fn text(data: &[u8]) -> String {
    String::from_utf8_lossy(data).into_owned()
}

fn control(session: &Session, cmd: u8, sid: u32, data: Vec<u8>) -> Result<(), Failure> {
    match Cmd::from_u8(cmd) {
        Some(Cmd::Fin) => {
            if let Some(stream) = session.stream(sid) {
                stream.peer_fin();
                session.release_if_done(&stream);
            }
        }
        Some(Cmd::SynAck) => {
            if let Some(stream) = session.stream(sid) {
                if data.is_empty() {
                    stream.state.lock().unwrap().acked = true;
                } else {
                    let failure = Failure::destination(format!(
                        "the AnyTLS server could not connect: {}",
                        text(&data)
                    ));
                    stream.refused(&failure);
                }
            }
        }
        Some(Cmd::HeartRequest) => session.answer(Cmd::HeartResponse, sid),
        Some(Cmd::ServerSettings) => {
            let text = text(&data);
            if let Some(v) = frame::setting(&text, "v").and_then(|v| v.parse().ok()) {
                session.state.lock().unwrap().server_version = v;
            }
        }
        Some(Cmd::UpdatePaddingScheme) => match Scheme::parse(&text(&data)) {
            Ok(scheme) => {
                if let Some(owner) = session.owner.upgrade() {
                    owner.update_scheme(scheme);
                }
            }
            Err(e) => tracing::warn!("ignoring an invalid AnyTLS padding scheme: {e}"),
        },
        Some(Cmd::Alert) => {
            let message = text(&data);
            tracing::warn!("AnyTLS server alert: {message}");
            return Err(Failure::new(
                io::ErrorKind::ConnectionAborted,
                format!("AnyTLS server alert: {message}"),
            ));
        }
        // Padding, heartbeat answers, frames only a server receives and
        // unknown commands are ignored.
        Some(Cmd::Waste | Cmd::HeartResponse | Cmd::Syn | Cmd::Psh | Cmd::Settings) | None => {}
    }
    Ok(())
}

struct Stream {
    sid: u32,
    state: Mutex<StreamState>,
}

struct StreamState {
    data: VecDeque<Buf>,
    bytes: usize,
    eof: bool,
    failure: Option<Failure>,
    recv_waker: Option<Waker>,
    reader_waker: Option<Waker>,
    recv_dropped: bool,
    acked: bool,
    /// The server closed the stream (`cmdFIN`, or a failed open).
    peer_fin: bool,
    /// We sent `cmdFIN`.
    fin_sent: bool,
    /// Our sending direction ended (`poll_close`).
    send_closed: bool,
    /// The session no longer counts the stream (see `Session::release`).
    released: bool,
    /// The target, until the open request goes out (see [`OPEN_DELAY`]).
    pending_open: Option<Vec<u8>>,
    /// The open request went out.
    opened: bool,
    /// Data pieces received so far, for [`AFTER_FIN`].
    pieces: u64,
}

impl StreamState {
    fn wake(&mut self) {
        if let Some(w) = self.recv_waker.take() {
            w.wake();
        }
        if let Some(w) = self.reader_waker.take() {
            w.wake();
        }
    }
}

impl Stream {
    fn fail(&self, failure: &Failure) {
        let mut state = self.state.lock().unwrap();
        if state.failure.is_none() {
            state.failure = Some(failure.clone());
        }
        state.wake();
    }
    fn refused(&self, failure: &Failure) {
        let mut state = self.state.lock().unwrap();
        state.peer_fin = true;
        if state.failure.is_none() {
            state.failure = Some(failure.clone());
        }
        state.wake();
    }
    fn peer_fin(&self) {
        let mut state = self.state.lock().unwrap();
        // After a failed open the failure is the answer, not an EOF.
        state.eof = state.failure.is_none();
        state.peer_fin = true;
        state.wake();
    }
}

/// Held by both halves; the stream ends when both are gone.
struct Done {
    session: Arc<Session>,
    sid: u32,
}

impl Drop for Done {
    fn drop(&mut self) {
        self.session.finished(self.sid);
    }
}

struct StreamRecv {
    stream: Arc<Stream>,
    _done: Arc<Done>,
}

impl RecvStream for StreamRecv {
    fn poll_recv(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        let mut state = self.stream.state.lock().unwrap();
        if let Some(buf) = state.data.pop_front() {
            state.bytes -= buf.as_slice().len();
            if state.bytes < RECV_LIMIT / 2
                && let Some(w) = state.reader_waker.take()
            {
                w.wake();
            }
            return Poll::Ready(Ok(Some(buf)));
        }
        if state.eof {
            return Poll::Ready(Ok(None));
        }
        if let Some(f) = &state.failure {
            return Poll::Ready(Err(f.io()));
        }
        state.recv_waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

impl Drop for StreamRecv {
    fn drop(&mut self) {
        let mut state = self.stream.state.lock().unwrap();
        state.recv_dropped = true;
        state.data.clear();
        state.bytes = 0;
        if let Some(w) = state.reader_waker.take() {
            w.wake();
        }
    }
}

struct StreamSend {
    session: Arc<Session>,
    stream: Arc<Stream>,
    /// `poll_close` queued the end.
    closed: bool,
    /// Sequence number of this stream's last queued item.
    last: u64,
    _done: Arc<Done>,
}

impl StreamSend {
    fn check(&self) -> io::Result<()> {
        if self.closed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let state = self.stream.state.lock().unwrap();
        match &state.failure {
            Some(f) => Err(f.io()),
            None => Ok(()),
        }
    }
}

impl SendStream for StreamSend {
    fn headroom(&self) -> usize {
        HEADER_LEN
    }
    fn tailroom(&self) -> usize {
        0
    }
    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check()?;
        let mut state = self.session.state.lock().unwrap();
        if let Some(f) = &state.closed {
            return Poll::Ready(Err(f.io()));
        }
        if state.queued < SEND_LIMIT {
            return Poll::Ready(Ok(()));
        }
        state.wait(cx);
        Poll::Pending
    }
    fn start_send(mut self: Pin<&mut Self>, mut buf: Buf) -> io::Result<()> {
        self.check()?;
        let sid = self.stream.sid;
        let pool = &self.session.pool;
        let frame = |mut piece: Buf| {
            let n = piece.as_slice().len();
            let header = frame::header(Cmd::Psh, sid, n);
            if piece.prepend(&header) {
                piece
            } else {
                let mut copy = pool.allocate(0, HEADER_LEN + n, 0);
                copy.append(&header);
                copy.append(piece.as_slice());
                copy
            }
        };
        // Only oversized writes need a staging allocation before taking the lock.
        let mut frames = Vec::new();
        while buf.as_slice().len() > MAX_DATA {
            frames.push(frame(buf.split_to(MAX_DATA)));
        }
        let tail = (!buf.as_slice().is_empty()).then(|| frame(buf));
        let mut state = self.session.state.lock().unwrap();
        if let Some(f) = &state.closed {
            return Err(f.io());
        }
        // The open request goes out with the first data.
        self.session.open_pending(&mut state, &self.stream);
        for piece in frames.into_iter().chain(tail) {
            state.push(piece);
        }
        let last = state.pushed;
        drop(state);
        self.last = last;
        Ok(())
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut state = self.session.state.lock().unwrap();
        if state.flushed >= self.last {
            return Poll::Ready(Ok(()));
        }
        if let Some(f) = &state.closed {
            return Poll::Ready(Err(f.io()));
        }
        state.wait(cx);
        Poll::Pending
    }
    /// Sends `cmdFIN`. Servers take it as the end of both directions:
    /// they close the target connection and answer nothing, not even with
    /// a `cmdFIN`. The receive half therefore ends by itself: data the
    /// server sent before it saw the `cmdFIN` is still delivered, and the
    /// half returns EOF once nothing has arrived for [`AFTER_FIN`].
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if !self.closed {
            let peer_fin = {
                let state = self.stream.state.lock().unwrap();
                if let Some(f) = &state.failure
                    && !state.peer_fin
                {
                    return Poll::Ready(Err(f.io()));
                }
                state.peer_fin
            };
            // After the server closed the stream nothing more is sent.
            if !peer_fin {
                let mut buf = self.session.pool.allocate(0, HEADER_LEN, 0);
                buf.append(&frame::header(Cmd::Fin, self.stream.sid, 0));
                let mut state = self.session.state.lock().unwrap();
                if let Some(f) = &state.closed {
                    return Poll::Ready(Err(f.io()));
                }
                self.session.open_pending(&mut state, &self.stream);
                state.push_control(buf);
                let last = state.pushed;
                drop(state);
                self.last = last;
                let quiet =
                    (self.session.state.lock().unwrap().rtt * 2).clamp(AFTER_FIN.0, AFTER_FIN.1);
                let pieces = {
                    let mut state = self.stream.state.lock().unwrap();
                    state.fin_sent = true;
                    state.pieces
                };
                tokio::spawn(end_after_fin(
                    Arc::downgrade(&self.session),
                    Arc::downgrade(&self.stream),
                    pieces,
                    quiet,
                ));
            }
            self.closed = true;
            self.stream.state.lock().unwrap().send_closed = true;
            self.session.release_if_done(&self.stream);
        }
        self.poll_flush(cx)
    }
}

/// Ends the receive half of a stream we sent `cmdFIN` on once no data has
/// arrived for `quiet` (see [`AFTER_FIN`]).
async fn end_after_fin(session: Weak<Session>, stream: Weak<Stream>, pieces: u64, quiet: Duration) {
    let mut seen = Some(pieces);
    loop {
        sleep(quiet).await;
        let Some(stream) = stream.upgrade() else {
            return;
        };
        let mut state = stream.state.lock().unwrap();
        if state.eof || state.failure.is_some() || state.recv_dropped {
            return;
        }
        if seen == Some(state.pieces) {
            state.eof = true;
            state.wake();
            drop(state);
            if let Some(session) = session.upgrade() {
                session.release_if_done(&stream);
            }
            return;
        }
        seen = Some(state.pieces);
    }
}

impl Drop for StreamSend {
    fn drop(&mut self) {
        {
            let state = self.stream.state.lock().unwrap();
            // Nothing reached the server, or it already closed the stream.
            if self.closed || state.peer_fin || state.pending_open.is_some() {
                return;
            }
        }
        // No reset in the protocol: abort the session so the server drops
        // the upstream connection instead of ending it in an orderly way.
        if self.session.failure().is_none() {
            self.session.fail(Failure::new(
                io::ErrorKind::ConnectionAborted,
                "a stream was abandoned",
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::compat;

    struct Nobody;
    impl Owner for Nobody {
        fn update_scheme(&self, _: Scheme) {}
        fn idle(&self, _: Arc<Session>) {}
    }

    #[tokio::test]
    async fn heartbeats_do_not_fill_the_queue() {
        let pool = BufPool::new(16 << 20);
        let (_server, ours) = tokio::io::duplex(1);
        let session = Session::start(Start {
            seq: 0,
            path: None,
            connect_time: Duration::ZERO,
            tls: compat::from_tokio(ours, pool.clone()),
            auth: pool.allocate(0, 0, 0),
            settings: Vec::new(),
            scheme: Arc::new(Scheme::default_scheme()),
            pool,
            owner: Weak::<Nobody>::new(),
        });
        for _ in 0..10 * ANSWER_LIMIT {
            control(&session, Cmd::HeartRequest as u8, 0, Vec::new()).unwrap();
        }
        assert_eq!(session.state.lock().unwrap().queue.len(), ANSWER_LIMIT);
    }
}
