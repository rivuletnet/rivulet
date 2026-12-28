//! The session engine smux v1 and yamux share: the stream table, each
//! stream's receive queue and backpressure, close semantics, and one reader
//! and one writer task per session.
//!
//! - **Sending.** A stream's chunk gets its frame header written into the
//!   chunk's headroom and joins the session's queue; the writer task hands
//!   queued frames to the stream below in order. Control frames (window
//!   updates, ping answers, resets) go first, batched into one chunk. A
//!   stream waits while the queue holds [`SEND_QUEUE`] bytes, and yamux
//!   streams also wait for the peer's window.
//! - **Receiving.** The reader task cuts frames out of the chunks it
//!   receives without copying their payloads and queues them on their
//!   streams. yamux has a window per stream, so the queues are bounded by
//!   what each stream granted ([`YAMUX_WINDOW`]). smux v1 has none: the
//!   session stops reading once its streams hold [`SMUX_RECV_BUFFER`] bytes
//!   between them, as xtaci/smux does, so **one stream that is not read
//!   holds up every stream of the session**.
//! - **Opening.** Streams open lazily: the opening frame (smux `SYN`, yamux
//!   window update with `SYN`) and the stream's prefix (sing-box's stream
//!   request) go out with the first data, when the sending direction
//!   closes, or alone once the receive half has waited [`lazy::DELAY`] for
//!   a first write.
//! - **Closing.** yamux has half-close (`FIN`) and resets (`RST`). smux v1
//!   has only `FIN`, which xtaci/smux takes as the end of both directions:
//!   after sending it the peer stops writing, and an abort can only be sent
//!   as a `FIN` too.
use super::Failure;
use crate::{lazy, pool::SessionState};
use rivulet_core::{
    buf::{Buf, BufPool},
    stream::{Duplex, RecvStream, SendStream},
};
use std::{
    collections::{HashMap, VecDeque},
    future::Future,
    io,
    net::SocketAddr,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    task::{Context, Poll, Waker, ready},
};
use tokio::{
    sync::watch,
    time::{Sleep, sleep},
};

/// The two framings the engine runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// xtaci/smux, protocol version 1.
    Smux,
    /// hashicorp/yamux.
    Yamux,
}

impl Kind {
    const fn header(self) -> usize {
        match self {
            Self::Smux => 8,
            Self::Yamux => 12,
        }
    }
}

const SMUX_VERSION: u8 = 1;
const SMUX_SYN: u8 = 0;
const SMUX_FIN: u8 = 1;
const SMUX_PSH: u8 = 2;
const SMUX_NOP: u8 = 3;
/// The largest smux payload: the length field has 16 bits.
const SMUX_MAX_FRAME: usize = 65535;
/// Bytes the streams of a smux session may hold before the session stops
/// reading (xtaci/smux's default `MaxReceiveBuffer`).
pub(crate) const SMUX_RECV_BUFFER: usize = 4 << 20;

const YAMUX_VERSION: u8 = 0;
const YAMUX_DATA: u8 = 0;
const YAMUX_WINDOW_UPDATE: u8 = 1;
const YAMUX_PING: u8 = 2;
const YAMUX_GO_AWAY: u8 = 3;
const FLAG_SYN: u16 = 1;
const FLAG_ACK: u16 = 2;
const FLAG_FIN: u16 = 4;
const FLAG_RST: u16 = 8;
const GO_AWAY_NORMAL: u32 = 0;
const GO_AWAY_PROTOCOL: u32 = 1;
/// Every yamux stream starts with this window in both directions.
const YAMUX_INITIAL_WINDOW: u32 = 256 * 1024;
/// The receive window each yamux stream grants the peer (hashicorp/yamux
/// grants 256 KiB, which caps a stream at 256 KiB per round trip).
pub(crate) const YAMUX_WINDOW: u32 = 4 << 20;

/// Bytes queued for the writer before streams wait.
pub(crate) const SEND_QUEUE: usize = 512 << 10;
/// Bytes of control frames queued for the writer before the session stops
/// reading: a peer that takes no answers gets no more of them.
const CONTROL_QUEUE: usize = 64 << 10;
/// Opened streams a server keeps waiting to be accepted.
const ACCEPT_BACKLOG: usize = 1024;
/// Header space a stream's chunks need beyond the stream below: an opening
/// frame header, the data frame header and the longest prefix.
pub(crate) const fn overhead(prefix: usize) -> usize {
    2 * 12 + prefix
}

/// What a stream must send before its first frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Opening {
    /// Already sent, or nothing to send (a stream the peer opened on smux).
    Done,
    /// A client's stream: smux `SYN`, or a yamux window update with `SYN`.
    Syn,
}

struct Stream {
    // Receiving.
    queue: VecDeque<Buf>,
    queued: usize,
    recv_waker: Option<Waker>,
    peer_fin: bool,
    /// The peer reset the stream.
    reset: bool,
    recv_dropped: bool,
    /// yamux: bytes the peer may still send.
    recv_window: u32,
    /// yamux: bytes consumed since the last window update.
    consumed: u32,
    // Sending.
    opening: Opening,
    prefix: Option<Vec<u8>>,
    /// yamux: bytes the peer accepts.
    send_window: u32,
    /// yamux: the rest of a chunk larger than the window.
    pending: Option<Buf>,
    /// The `FIN` waits for `pending`.
    fin_after_pending: bool,
    send_waker: Option<Waker>,
    /// The sending direction ended (`FIN` queued or waiting for `pending`).
    fin_sent: bool,
    send_dropped: bool,
    /// The send half was dropped without closing.
    aborted: bool,
    /// Sequence number of this stream's last queued data frame.
    last_seq: u64,
    /// yamux: both halves are gone but the peer has not ended its
    /// direction. Like a closed socket, the stream is reset if data still
    /// arrives, and forgotten at the peer's `FIN`. (Resetting at once
    /// would make hashicorp/yamux discard what it received and not yet
    /// read, such as a refusal.)
    closed: bool,
}

impl Stream {
    fn new(opening: Opening, prefix: Option<Vec<u8>>) -> Self {
        Self {
            queue: VecDeque::new(),
            queued: 0,
            recv_waker: None,
            peer_fin: false,
            reset: false,
            recv_dropped: false,
            recv_window: YAMUX_WINDOW,
            consumed: 0,
            opening,
            prefix,
            send_window: YAMUX_INITIAL_WINDOW,
            pending: None,
            fin_after_pending: false,
            send_waker: None,
            fin_sent: false,
            send_dropped: false,
            aborted: false,
            last_seq: 0,
            closed: false,
        }
    }

    fn wake(&mut self) {
        if let Some(w) = self.recv_waker.take() {
            w.wake();
        }
        if let Some(w) = self.send_waker.take() {
            w.wake();
        }
    }

    /// Nothing of the stream has gone out yet.
    fn unopened(&self) -> bool {
        self.opening != Opening::Done || self.prefix.is_some()
    }
}

#[derive(Default)]
struct Inner {
    streams: HashMap<u32, Stream>,
    next_id: u32,
    /// Data frames in order, with their headers.
    data: VecDeque<Buf>,
    data_bytes: usize,
    /// Encoded control frames.
    control: Vec<u8>,
    /// Data frames queued so far, popped by the writer, and written and
    /// flushed below.
    queued_seq: u64,
    popped_seq: u64,
    flushed_seq: u64,
    writer: Option<Waker>,
    reader: Option<Waker>,
    room_waiters: Vec<Waker>,
    flush_waiters: Vec<Waker>,
    accepted: VecDeque<u32>,
    accept_waker: Option<Waker>,
    failure: Option<Failure>,
    /// No new streams: the peer sent GoAway, or stream IDs ran out.
    draining: bool,
    /// The session handle is gone; close once the last stream is released.
    closing: bool,
    /// The writer closed the stream below; the reader may stop.
    finished: bool,
    /// smux: bytes queued on streams.
    buffered: usize,
    /// Streams in the table that are only waiting for the peer's end.
    closed: usize,
}

impl Inner {
    fn wake_writer(&mut self) {
        if let Some(w) = self.writer.take() {
            w.wake();
        }
    }

    fn wake_reader(&mut self) {
        if let Some(w) = self.reader.take() {
            w.wake();
        }
    }
}

pub(crate) struct Shared {
    kind: Kind,
    client: bool,
    pool: BufPool,
    /// Header and trailer space of the stream below.
    lower_headroom: usize,
    lower_tailroom: usize,
    local_addr: Option<SocketAddr>,
    inner: Mutex<Inner>,
    state: watch::Sender<SessionState>,
}

/// A session handle. Dropping it lets the session close once its last
/// stream is released.
pub(crate) struct Engine(Arc<Shared>);

impl Engine {
    /// Starts a session over `lower`, as the client (which opens streams)
    /// or the server (which accepts them).
    pub(crate) fn new(kind: Kind, client: bool, lower: Duplex, pool: BufPool) -> Self {
        let next_id = match (kind, client) {
            // xtaci/smux advances before use: the client's first ID is 3.
            (Kind::Smux, true) => 1,
            (Kind::Smux, false) => 0,
            (Kind::Yamux, true) => 1,
            (Kind::Yamux, false) => 2,
        };
        let shared = Arc::new(Shared {
            kind,
            client,
            pool,
            lower_headroom: lower.send.headroom(),
            lower_tailroom: lower.send.tailroom(),
            local_addr: lower.send.local_addr(),
            inner: Mutex::new(Inner {
                next_id,
                ..Inner::default()
            }),
            state: watch::channel(SessionState::Ready).0,
        });
        tokio::spawn(Writer::new(shared.clone(), lower.send));
        tokio::spawn(Reader::new(shared.clone(), lower.recv));
        Self(shared)
    }

    /// Opens a stream whose first data is preceded by `prefix`. Nothing is
    /// sent until the stream's first write (see the module documentation).
    pub(crate) fn open(&self, prefix: Option<Vec<u8>>) -> io::Result<Duplex> {
        let shared = &self.0;
        let mut inner = shared.lock();
        if let Some(f) = &inner.failure {
            return Err(f.error());
        }
        if inner.draining {
            return Err(io::Error::other(
                "the multiplexed session takes no new streams",
            ));
        }
        let id = match shared.kind {
            Kind::Smux => {
                let Some(id) = inner.next_id.checked_add(2) else {
                    shared.drain(&mut inner);
                    return Err(io::Error::other("smux stream IDs exhausted"));
                };
                inner.next_id = id;
                id
            }
            Kind::Yamux => {
                let id = inner.next_id;
                if id >= u32::MAX - 1 {
                    shared.drain(&mut inner);
                    return Err(io::Error::other("yamux stream IDs exhausted"));
                }
                inner.next_id = id + 2;
                id
            }
        };
        inner.streams.insert(id, Stream::new(Opening::Syn, prefix));
        drop(inner);
        Ok(shared.clone().halves(id, true))
    }

    /// Waits for a stream the peer opened; `None` once the session ended.
    pub(crate) fn poll_accept(&self, cx: &mut Context<'_>) -> Poll<Option<Duplex>> {
        let shared = &self.0;
        let mut inner = shared.lock();
        if let Some(id) = inner.accepted.pop_front() {
            drop(inner);
            return Poll::Ready(Some(shared.clone().halves(id, false)));
        }
        if inner.failure.is_some() || inner.finished {
            return Poll::Ready(None);
        }
        inner.accept_waker = Some(cx.waker().clone());
        Poll::Pending
    }

    /// The session's admission state for the pool.
    pub(crate) fn state(&self) -> watch::Receiver<SessionState> {
        self.0.state.subscribe()
    }

    /// Streams currently in the table, for tests.
    #[cfg(test)]
    pub(crate) fn streams(&self) -> usize {
        self.0.lock().streams.len()
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let mut inner = self.0.lock();
        inner.closing = true;
        inner.draining = true;
        // Streams the peer opened that were never accepted.
        while let Some(id) = inner.accepted.pop_front() {
            if let Some(s) = inner.streams.get_mut(&id) {
                s.recv_dropped = true;
                s.send_dropped = true;
                s.aborted = true;
            }
            if self.0.kind == Kind::Yamux {
                let frame = Shared::yamux_header(YAMUX_WINDOW_UPDATE, FLAG_RST, id, 0);
                self.0.push_control(&mut inner, &frame);
            } else {
                let frame = Shared::smux_header(SMUX_FIN, 0, id);
                self.0.push_control(&mut inner, &frame);
            }
            inner.streams.remove(&id);
        }
        inner.wake_writer();
        drop(inner);
        self.0.state.send_if_modified(|s| {
            let changed = *s == SessionState::Ready;
            if changed {
                *s = SessionState::Draining;
            }
            changed
        });
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn halves(self: Arc<Self>, id: u32, kick: bool) -> Duplex {
        Duplex {
            recv: Box::pin(Recv {
                shared: self.clone(),
                id,
                kick: kick.then_some(Kick::Idle),
            }),
            send: Box::pin(Send { shared: self, id }),
        }
    }

    fn drain(&self, inner: &mut Inner) {
        inner.draining = true;
        self.state.send_if_modified(|s| {
            let changed = *s == SessionState::Ready;
            if changed {
                *s = SessionState::Draining;
            }
            changed
        });
    }

    /// Ends the session abnormally: every stream fails with `failure`.
    fn fail(&self, failure: Failure) {
        let mut inner = self.lock();
        if inner.failure.is_some() {
            return;
        }
        inner.failure = Some(failure);
        inner.draining = true;
        for s in inner.streams.values_mut() {
            s.wake();
        }
        inner.wake_writer();
        inner.wake_reader();
        if let Some(w) = inner.accept_waker.take() {
            w.wake();
        }
        let mut waiters = std::mem::take(&mut inner.room_waiters);
        waiters.append(&mut inner.flush_waiters);
        waiters.into_iter().for_each(Waker::wake);
        drop(inner);
        self.state.send_replace(SessionState::Closed);
    }

    // Frame encoding.

    fn smux_header(cmd: u8, len: usize, id: u32) -> [u8; 8] {
        let len = u16::try_from(len).expect("smux frame length");
        let mut h = [0; 8];
        h[0] = SMUX_VERSION;
        h[1] = cmd;
        h[2..4].copy_from_slice(&len.to_le_bytes());
        h[4..8].copy_from_slice(&id.to_le_bytes());
        h
    }

    fn yamux_header(kind: u8, flags: u16, id: u32, len: u32) -> [u8; 12] {
        let mut h = [0; 12];
        h[0] = YAMUX_VERSION;
        h[1] = kind;
        h[2..4].copy_from_slice(&flags.to_be_bytes());
        h[4..8].copy_from_slice(&id.to_be_bytes());
        h[8..12].copy_from_slice(&len.to_be_bytes());
        h
    }

    /// The opening frame a stream still owes, as bytes (empty if none).
    /// `fin` folds the end of the sending direction into yamux's window
    /// update.
    fn opening(&self, s: &mut Stream, id: u32, fin: bool) -> ([u8; 12], usize) {
        let mut out = [0; 12];
        if s.opening == Opening::Done {
            return (out, 0);
        }
        s.opening = Opening::Done;
        match self.kind {
            Kind::Smux => {
                out[..8].copy_from_slice(&Self::smux_header(SMUX_SYN, 0, id));
                (out, 8)
            }
            Kind::Yamux => {
                let flags = if fin { FLAG_SYN | FLAG_FIN } else { FLAG_SYN };
                let delta = YAMUX_WINDOW - YAMUX_INITIAL_WINDOW;
                out = Self::yamux_header(YAMUX_WINDOW_UPDATE, flags, id, delta);
                (out, 12)
            }
        }
    }

    /// `buf` with `header` in front: in its headroom, or copied when the
    /// headroom is too small.
    fn prepend(&self, mut buf: Buf, header: &[u8]) -> Buf {
        if header.is_empty() || buf.prepend(header) {
            return buf;
        }
        let mut copy = self.pool.allocate(
            self.lower_headroom + overhead(super::MAX_PREFIX),
            header.len() + buf.as_slice().len(),
            self.lower_tailroom,
        );
        copy.append(header);
        copy.append(buf.as_slice());
        copy
    }

    /// A new chunk holding `bytes`, with room for headers.
    fn chunk(&self, bytes: &[u8]) -> Buf {
        let mut buf = self.pool.allocate(
            self.lower_headroom + overhead(super::MAX_PREFIX),
            bytes.len(),
            self.lower_tailroom,
        );
        buf.append(bytes);
        buf
    }

    /// Splits `buf` after `at` bytes, copying the smaller part, so both
    /// parts keep room for a header.
    fn split(&self, mut buf: Buf, at: usize) -> (Buf, Buf) {
        let len = buf.as_slice().len();
        if at <= len - at {
            let head = self.chunk(&buf.as_slice()[..at]);
            // Advancing turns the consumed bytes into headroom.
            buf.advance(at);
            (head, buf)
        } else {
            let tail = self.chunk(&buf.as_slice()[at..]);
            buf.truncate(at);
            (buf, tail)
        }
    }

    fn push_data(&self, inner: &mut Inner, id: u32, buf: Buf) {
        inner.data_bytes += buf.as_slice().len();
        inner.data.push_back(buf);
        inner.queued_seq += 1;
        let seq = inner.queued_seq;
        if let Some(s) = inner.streams.get_mut(&id) {
            s.last_seq = seq;
        }
        inner.wake_writer();
    }

    fn push_control(&self, inner: &mut Inner, frame: &[u8]) {
        inner.control.extend_from_slice(frame);
        inner.wake_writer();
    }

    /// Queues one data frame of `buf` (with the stream's opening frame in
    /// front when it is the first).
    fn queue_frame(&self, inner: &mut Inner, id: u32, buf: Buf) {
        let s = inner.streams.get_mut(&id).expect("stream exists");
        let (opening, n) = self.opening(s, id, false);
        let len = buf.as_slice().len();
        let buf = match self.kind {
            Kind::Smux => self.prepend(buf, &Self::smux_header(SMUX_PSH, len, id)),
            Kind::Yamux => {
                let len = u32::try_from(len).expect("chunk fits in a frame");
                self.prepend(buf, &Self::yamux_header(YAMUX_DATA, 0, id, len))
            }
        };
        let buf = self.prepend(buf, &opening[..n]);
        self.push_data(inner, id, buf);
    }

    /// Sends `buf` on stream `id`, with the stream's prefix in front if it
    /// is still owed, split as the framing and yamux's window require.
    fn send_data(&self, inner: &mut Inner, id: u32, mut buf: Buf) {
        let s = inner.streams.get_mut(&id).expect("stream exists");
        if let Some(prefix) = s.prefix.take() {
            buf = self.prepend(buf, &prefix);
        }
        match self.kind {
            Kind::Smux => loop {
                if buf.as_slice().len() <= SMUX_MAX_FRAME {
                    self.queue_frame(inner, id, buf);
                    return;
                }
                let (head, tail) = self.split(buf, SMUX_MAX_FRAME);
                self.queue_frame(inner, id, head);
                buf = tail;
            },
            Kind::Yamux => {
                s.pending = Some(buf);
                self.release_pending(inner, id);
            }
        }
    }

    /// yamux: sends as much of the stream's pending chunk as its window
    /// allows, then the `FIN` that waited for it.
    fn release_pending(&self, inner: &mut Inner, id: u32) {
        loop {
            let s = inner.streams.get_mut(&id).expect("stream exists");
            let window = s.send_window as usize;
            let Some(buf) = s.pending.take() else { break };
            if window == 0 {
                s.pending = Some(buf);
                break;
            }
            let now = if buf.as_slice().len() <= window {
                buf
            } else {
                let (head, tail) = self.split(buf, window);
                s.pending = Some(tail);
                head
            };
            s.send_window -= now.as_slice().len() as u32;
            self.queue_frame(inner, id, now);
        }
        let s = inner.streams.get_mut(&id).expect("stream exists");
        if s.pending.is_none() && s.fin_after_pending {
            s.fin_after_pending = false;
            self.queue_fin(inner, id);
        }
    }

    /// Sends what the stream owes before data, alone: its opening frame
    /// and prefix.
    fn kick(&self, inner: &mut Inner, id: u32) {
        if inner.failure.is_some() {
            return;
        }
        let Some(s) = inner.streams.get_mut(&id) else {
            return;
        };
        if s.fin_sent || s.aborted {
            return;
        }
        if let Some(prefix) = s.prefix.take() {
            let buf = self.chunk(&prefix);
            match self.kind {
                Kind::Smux => self.queue_frame(inner, id, buf),
                Kind::Yamux => {
                    s.pending = Some(buf);
                    self.release_pending(inner, id);
                }
            }
        } else if s.opening != Opening::Done {
            let (opening, n) = self.opening(s, id, false);
            let buf = self.chunk(&opening[..n]);
            self.push_data(inner, id, buf);
        }
    }

    /// Queues the end of the sending direction after everything queued.
    fn queue_fin(&self, inner: &mut Inner, id: u32) {
        let s = inner.streams.get_mut(&id).expect("stream exists");
        if s.prefix.is_some() {
            // The prefix must reach the peer before the end.
            let prefix = s.prefix.take().expect("checked");
            let buf = self.chunk(&prefix);
            if self.kind == Kind::Yamux && prefix.len() > s.send_window as usize {
                s.pending = Some(buf);
                s.fin_after_pending = true;
                self.release_pending(inner, id);
                return;
            }
            if self.kind == Kind::Yamux {
                s.send_window -= prefix.len() as u32;
            }
            self.queue_frame(inner, id, buf);
        }
        let s = inner.streams.get_mut(&id).expect("stream exists");
        let frame = match self.kind {
            Kind::Smux => {
                let (opening, n) = self.opening(s, id, false);
                let mut frame = opening[..n].to_vec();
                frame.extend_from_slice(&Self::smux_header(SMUX_FIN, 0, id));
                frame
            }
            Kind::Yamux => {
                let (opening, n) = self.opening(s, id, true);
                if n > 0 {
                    opening[..n].to_vec()
                } else {
                    Self::yamux_header(YAMUX_WINDOW_UPDATE, FLAG_FIN, id, 0).to_vec()
                }
            }
        };
        let buf = self.chunk(&frame);
        self.push_data(inner, id, buf);
    }

    /// The send half went away without closing: tell the peer.
    fn abort(&self, inner: &mut Inner, id: u32) {
        let s = inner.streams.get_mut(&id).expect("stream exists");
        s.aborted = true;
        s.pending = None;
        s.fin_after_pending = false;
        s.wake();
        if s.opening != Opening::Done || s.reset || inner.failure.is_some() {
            // The peer never heard of the stream, or it is already gone.
            s.prefix = None;
            s.opening = Opening::Done;
            return;
        }
        match self.kind {
            Kind::Smux => {
                if !s.fin_sent {
                    s.fin_sent = true;
                    s.prefix = None;
                    self.queue_fin(inner, id);
                }
            }
            Kind::Yamux => {
                s.fin_sent = true;
                let frame = Self::yamux_header(YAMUX_WINDOW_UPDATE, FLAG_RST, id, 0);
                self.push_control(inner, &frame);
            }
        }
    }

    /// yamux: credits `n` consumed bytes, sending a window update once
    /// half the window was used.
    fn credit(&self, inner: &mut Inner, id: u32, n: usize) {
        if self.kind != Kind::Yamux || n == 0 {
            return;
        }
        let s = inner.streams.get_mut(&id).expect("stream exists");
        s.consumed += n as u32;
        if s.consumed < YAMUX_WINDOW / 2 || s.peer_fin || s.reset {
            return;
        }
        let delta = std::mem::take(&mut s.consumed);
        s.recv_window += delta;
        let frame = Self::yamux_header(YAMUX_WINDOW_UPDATE, 0, id, delta);
        self.push_control(inner, &frame);
    }

    /// Removes the stream once both halves are gone.
    fn release(&self, inner: &mut Inner, id: u32) {
        let Some(s) = inner.streams.get_mut(&id) else {
            return;
        };
        if !(s.recv_dropped && s.send_dropped) || s.closed {
            return;
        }
        if self.kind == Kind::Yamux
            && !s.aborted
            && !s.reset
            && !s.peer_fin
            && s.opening == Opening::Done
            && inner.failure.is_none()
        {
            s.closed = true;
            inner.closed += 1;
        } else {
            inner.streams.remove(&id);
        }
        self.check_closing(inner);
    }

    /// Wakes the writer to close the session once only closed streams are
    /// left.
    fn check_closing(&self, inner: &mut Inner) {
        if inner.closing && inner.streams.len() == inner.closed {
            inner.wake_writer();
        }
    }

    /// Forgets a closed stream; with `reset`, tells the peer first.
    fn forget(&self, inner: &mut Inner, id: u32, reset: bool) {
        inner.streams.remove(&id);
        inner.closed -= 1;
        if reset {
            let frame = Self::yamux_header(YAMUX_WINDOW_UPDATE, FLAG_RST, id, 0);
            self.push_control(inner, &frame);
        }
    }

    // Received frames.

    fn protocol_error(&self, message: &str) -> io::Error {
        if self.kind == Kind::Yamux {
            let mut inner = self.lock();
            let frame = Self::yamux_header(YAMUX_GO_AWAY, 0, 0, GO_AWAY_PROTOCOL);
            self.push_control(&mut inner, &frame);
        }
        io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
    }

    /// A stream the peer opened.
    fn incoming(&self, inner: &mut Inner, id: u32) -> io::Result<()> {
        if self.client || inner.closing || inner.accepted.len() >= ACCEPT_BACKLOG {
            // Refuse: this side does not accept streams.
            match self.kind {
                Kind::Smux => {}
                Kind::Yamux => {
                    let frame = Self::yamux_header(YAMUX_WINDOW_UPDATE, FLAG_RST, id, 0);
                    self.push_control(inner, &frame);
                }
            }
            return Ok(());
        }
        if inner.streams.contains_key(&id) {
            return match self.kind {
                // xtaci/smux ignores a repeated SYN.
                Kind::Smux => Ok(()),
                Kind::Yamux => Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "duplicate yamux stream",
                )),
            };
        }
        inner.streams.insert(id, Stream::new(Opening::Done, None));
        if self.kind == Kind::Yamux {
            // Acknowledge at once: hashicorp/yamux gives up on a stream
            // whose ACK does not come within its open timeout.
            let delta = YAMUX_WINDOW - YAMUX_INITIAL_WINDOW;
            let frame = Self::yamux_header(YAMUX_WINDOW_UPDATE, FLAG_ACK, id, delta);
            let buf = self.chunk(&frame);
            self.push_data(inner, id, buf);
        }
        inner.accepted.push_back(id);
        if let Some(w) = inner.accept_waker.take() {
            w.wake();
        }
        Ok(())
    }

    /// A received piece of a data frame.
    fn deliver(&self, id: u32, piece: Buf) -> io::Result<()> {
        let mut inner = self.lock();
        let len = piece.as_slice().len();
        let Some(s) = inner.streams.get_mut(&id) else {
            return Ok(());
        };
        if s.closed {
            self.forget(&mut inner, id, true);
            return Ok(());
        }
        if self.kind == Kind::Yamux {
            // The frame was let through before the stream was there: it was
            // for an ID not opened yet.
            let Some(left) = s.recv_window.checked_sub(len as u32) else {
                drop(inner);
                return Err(self.protocol_error("yamux receive window exceeded"));
            };
            s.recv_window = left;
        }
        if s.recv_dropped || s.aborted {
            self.credit(&mut inner, id, len);
            return Ok(());
        }
        Buf::gather(&mut s.queue, piece, &self.pool);
        s.queued += len;
        if let Some(w) = s.recv_waker.take() {
            w.wake();
        }
        if self.kind == Kind::Smux {
            inner.buffered += len;
        }
        Ok(())
    }

    /// The peer ended its sending direction, or reset the stream.
    fn peer_end(&self, id: u32, reset: bool) {
        let mut inner = self.lock();
        if inner.streams.get(&id).is_some_and(|s| s.closed) {
            self.forget(&mut inner, id, false);
            return;
        }
        if let Some(s) = inner.streams.get_mut(&id) {
            if reset {
                s.reset = true;
                s.pending = None;
            } else {
                s.peer_fin = true;
            }
            s.wake();
        }
    }

    fn window_update(&self, id: u32, delta: u32) {
        let mut inner = self.lock();
        let Some(s) = inner.streams.get_mut(&id) else {
            return;
        };
        s.send_window = s.send_window.saturating_add(delta);
        if let Some(w) = s.send_waker.take() {
            w.wake();
        }
        if !s.aborted && !s.reset {
            self.release_pending(&mut inner, id);
        }
    }
}

/// The receive half's wait for a first write before it sends the stream's
/// opening alone.
enum Kick {
    Idle,
    Waiting(Pin<Box<Sleep>>),
    Done,
}

struct Recv {
    shared: Arc<Shared>,
    id: u32,
    kick: Option<Kick>,
}

impl RecvStream for Recv {
    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        let this = &mut *self;
        let shared = &*this.shared;
        loop {
            let mut inner = shared.lock();
            let failure = inner.failure.clone();
            let s = inner.streams.get_mut(&this.id).expect("stream exists");
            if let Some(buf) = s.queue.pop_front() {
                let len = buf.as_slice().len();
                s.queued -= len;
                if shared.kind == Kind::Smux {
                    let before = inner.buffered;
                    inner.buffered -= len;
                    if before >= SMUX_RECV_BUFFER && inner.buffered < SMUX_RECV_BUFFER {
                        inner.wake_reader();
                    }
                } else {
                    shared.credit(&mut inner, this.id, len);
                }
                return Poll::Ready(Ok(Some(buf)));
            }
            if s.aborted {
                return Poll::Ready(Err(io::ErrorKind::ConnectionAborted.into()));
            }
            if s.reset {
                return Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::ConnectionReset,
                    "the peer reset the multiplexed stream",
                )));
            }
            if s.peer_fin {
                return Poll::Ready(Ok(None));
            }
            if let Some(f) = failure {
                return Poll::Ready(Err(f.error()));
            }
            s.recv_waker = Some(cx.waker().clone());
            let unopened = s.unopened() && !s.fin_sent;
            match &mut this.kick {
                Some(Kick::Idle) if unopened => {
                    this.kick = Some(Kick::Waiting(Box::pin(sleep(lazy::DELAY))));
                }
                Some(Kick::Waiting(_)) if !unopened => this.kick = Some(Kick::Done),
                _ => {}
            }
            if let Some(Kick::Waiting(timer)) = &mut this.kick
                && timer.as_mut().poll(cx).is_ready()
            {
                this.kick = Some(Kick::Done);
                shared.kick(&mut inner, this.id);
                continue;
            }
            return Poll::Pending;
        }
    }
}

impl Drop for Recv {
    fn drop(&mut self) {
        let shared = &*self.shared;
        let mut inner = shared.lock();
        let s = inner.streams.get_mut(&self.id).expect("stream exists");
        s.recv_dropped = true;
        s.queue.clear();
        let queued = std::mem::take(&mut s.queued);
        match shared.kind {
            Kind::Smux => {
                inner.buffered -= queued;
                inner.wake_reader();
            }
            Kind::Yamux => shared.credit(&mut inner, self.id, queued),
        }
        shared.release(&mut inner, self.id);
    }
}

struct Send {
    shared: Arc<Shared>,
    id: u32,
}

impl Send {
    fn check(&self, inner: &Inner) -> io::Result<()> {
        if let Some(f) = &inner.failure {
            return Err(f.error());
        }
        let s = &inner.streams[&self.id];
        if s.reset {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionReset,
                "the peer reset the multiplexed stream",
            ));
        }
        Ok(())
    }

    fn poll_sent(&self, inner: &mut Inner, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check(inner)?;
        let s = inner.streams.get_mut(&self.id).expect("stream exists");
        if s.pending.is_some() {
            s.send_waker = Some(cx.waker().clone());
            return Poll::Pending;
        }
        if inner.flushed_seq >= s.last_seq {
            return Poll::Ready(Ok(()));
        }
        inner.flush_waiters.push(cx.waker().clone());
        Poll::Pending
    }
}

impl SendStream for Send {
    fn headroom(&self) -> usize {
        self.shared.lower_headroom + overhead(super::MAX_PREFIX)
    }
    fn tailroom(&self) -> usize {
        self.shared.lower_tailroom
    }
    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut inner = self.shared.lock();
        self.check(&inner)?;
        let s = inner.streams.get_mut(&self.id).expect("stream exists");
        if s.fin_sent {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if self.shared.kind == Kind::Yamux && (s.pending.is_some() || s.send_window == 0) {
            s.send_waker = Some(cx.waker().clone());
            return Poll::Pending;
        }
        if inner.data_bytes >= SEND_QUEUE {
            inner.room_waiters.push(cx.waker().clone());
            return Poll::Pending;
        }
        Poll::Ready(Ok(()))
    }
    fn start_send(self: Pin<&mut Self>, buf: Buf) -> io::Result<()> {
        let mut inner = self.shared.lock();
        self.check(&inner)?;
        if inner.streams[&self.id].fin_sent {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if !buf.as_slice().is_empty() {
            self.shared.send_data(&mut inner, self.id, buf);
        }
        Ok(())
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut inner = self.shared.lock();
        self.poll_sent(&mut inner, cx)
    }
    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut inner = self.shared.lock();
        self.check(&inner)?;
        let s = inner.streams.get_mut(&self.id).expect("stream exists");
        if s.aborted {
            return Poll::Ready(Err(io::ErrorKind::ConnectionAborted.into()));
        }
        if !s.fin_sent {
            s.fin_sent = true;
            if s.pending.is_some() {
                s.fin_after_pending = true;
            } else {
                self.shared.queue_fin(&mut inner, self.id);
            }
        }
        self.poll_sent(&mut inner, cx)
    }
    fn local_addr(&self) -> Option<SocketAddr> {
        self.shared.local_addr
    }
}

impl Drop for Send {
    fn drop(&mut self) {
        let shared = &*self.shared;
        let mut inner = shared.lock();
        let s = inner.streams.get_mut(&self.id).expect("stream exists");
        s.send_dropped = true;
        let unfinished = !s.fin_sent || s.fin_after_pending;
        if unfinished {
            shared.abort(&mut inner, self.id);
        }
        shared.release(&mut inner, self.id);
    }
}

/// The writer task: hands queued frames to the stream below.
struct Writer {
    shared: Arc<Shared>,
    send: Pin<Box<dyn SendStream>>,
    /// A frame taken from the queue, with its data sequence number.
    held: Option<(Buf, Option<u64>)>,
    /// The last data frame handed below.
    written: u64,
    /// Something was handed below since the last flush.
    dirty: bool,
    flushing: Option<u64>,
    closing: bool,
    /// The session failed: write out the last control frames (a GoAway)
    /// and stop.
    ending: bool,
}

impl Writer {
    fn new(shared: Arc<Shared>, send: Pin<Box<dyn SendStream>>) -> Self {
        Self {
            shared,
            send,
            held: None,
            written: 0,
            dirty: false,
            flushing: None,
            closing: false,
            ending: false,
        }
    }

    /// `Ok(true)` once the session closed in an orderly way, `Ok(false)`
    /// when it failed elsewhere.
    fn poll_write(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<bool>> {
        loop {
            if !self.ending {
                let mut inner = self.shared.lock();
                if inner.failure.is_some() {
                    self.ending = true;
                    let control = std::mem::take(&mut inner.control);
                    drop(inner);
                    self.held = (!control.is_empty()).then(|| (self.shared.chunk(&control), None));
                    continue;
                }
                if !inner
                    .writer
                    .as_ref()
                    .is_some_and(|w| w.will_wake(cx.waker()))
                {
                    inner.writer = Some(cx.waker().clone());
                }
            }
            if self.ending {
                if self.held.is_some() {
                    ready!(self.send.as_mut().poll_ready(cx))?;
                    let (buf, _) = self.held.take().expect("checked");
                    self.send.as_mut().start_send(buf)?;
                }
                ready!(self.send.as_mut().poll_flush(cx))?;
                return Poll::Ready(Ok(false));
            }
            if let Some(upto) = self.flushing {
                ready!(self.send.as_mut().poll_flush(cx))?;
                self.flushing = None;
                let mut inner = self.shared.lock();
                inner.flushed_seq = upto;
                for w in inner.flush_waiters.drain(..) {
                    w.wake();
                }
                continue;
            }
            if self.closing {
                ready!(self.send.as_mut().poll_close(cx))?;
                return Poll::Ready(Ok(true));
            }
            if self.held.is_none() {
                let mut inner = self.shared.lock();
                if !inner.control.is_empty() {
                    let control = std::mem::take(&mut inner.control);
                    if control.len() >= CONTROL_QUEUE {
                        inner.wake_reader();
                    }
                    drop(inner);
                    self.held = Some((self.shared.chunk(&control), None));
                } else if let Some(buf) = inner.data.pop_front() {
                    let before = inner.data_bytes;
                    inner.data_bytes -= buf.as_slice().len();
                    inner.popped_seq += 1;
                    if before >= SEND_QUEUE && inner.data_bytes < SEND_QUEUE {
                        for w in inner.room_waiters.drain(..) {
                            w.wake();
                        }
                    }
                    self.held = Some((buf, Some(inner.popped_seq)));
                } else if self.dirty {
                    self.dirty = false;
                    self.flushing = Some(self.written);
                    continue;
                } else if inner.closing && inner.streams.len() == inner.closed {
                    self.closing = true;
                    continue;
                } else {
                    return Poll::Pending;
                }
            }
            ready!(self.send.as_mut().poll_ready(cx))?;
            let (buf, seq) = self.held.take().expect("held");
            self.send.as_mut().start_send(buf)?;
            self.dirty = true;
            if let Some(seq) = seq {
                self.written = seq;
            }
        }
    }
}

impl Future for Writer {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let result = ready!(self.poll_write(cx));
        let shared = self.shared.clone();
        match result {
            Ok(true) => {
                let mut inner = shared.lock();
                inner.finished = true;
                inner.wake_reader();
                if let Some(w) = inner.accept_waker.take() {
                    w.wake();
                }
                drop(inner);
                shared.state.send_replace(SessionState::Closed);
            }
            Ok(false) => {}
            Err(e) => shared.fail(Failure::from_io(&e)),
        }
        Poll::Ready(())
    }
}

/// What the reader is in the middle of.
#[derive(Clone, Copy)]
enum Body {
    /// Reading a header.
    Header,
    /// The payload of a data frame for stream `id`; `end` is the yamux
    /// `FIN` or `RST` to apply after it.
    Data {
        id: u32,
        remaining: usize,
        end: Option<bool>,
    },
}

/// The reader task: cuts frames out of the stream below.
struct Reader {
    shared: Arc<Shared>,
    recv: Pin<Box<dyn RecvStream>>,
    header: [u8; 12],
    have: usize,
    body: Body,
}

impl Reader {
    fn new(shared: Arc<Shared>, recv: Pin<Box<dyn RecvStream>>) -> Self {
        Self {
            shared,
            recv,
            header: [0; 12],
            have: 0,
            body: Body::Header,
        }
    }

    fn poll_read(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        loop {
            {
                let mut inner = self.shared.lock();
                if inner.failure.is_some() || inner.finished {
                    return Poll::Ready(Ok(()));
                }
                if !inner
                    .reader
                    .as_ref()
                    .is_some_and(|w| w.will_wake(cx.waker()))
                {
                    inner.reader = Some(cx.waker().clone());
                }
                if self.shared.kind == Kind::Smux && inner.buffered >= SMUX_RECV_BUFFER
                    || inner.control.len() >= CONTROL_QUEUE
                {
                    return Poll::Pending;
                }
            }
            let Some(buf) = ready!(self.recv.as_mut().poll_recv(cx))? else {
                let inner = self.shared.lock();
                if inner.finished {
                    return Poll::Ready(Ok(()));
                }
                return Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::ConnectionReset,
                    "the multiplexed session ended",
                )));
            };
            self.parse(buf)?;
        }
    }

    fn parse(&mut self, mut buf: Buf) -> io::Result<()> {
        let size = self.shared.kind.header();
        loop {
            let len = buf.as_slice().len();
            if len == 0 {
                return Ok(());
            }
            match self.body {
                Body::Data { id, remaining, end } => {
                    if remaining > len {
                        self.body = Body::Data {
                            id,
                            remaining: remaining - len,
                            end,
                        };
                        return self.shared.deliver(id, buf);
                    }
                    self.body = Body::Header;
                    if remaining == len {
                        self.shared.deliver(id, buf)?;
                        if let Some(reset) = end {
                            self.shared.peer_end(id, reset);
                        }
                        return Ok(());
                    }
                    let piece = buf.split_to(remaining);
                    self.shared.deliver(id, piece)?;
                    if let Some(reset) = end {
                        self.shared.peer_end(id, reset);
                    }
                }
                Body::Header => {
                    let n = (size - self.have).min(len);
                    self.header[self.have..self.have + n].copy_from_slice(&buf.as_slice()[..n]);
                    self.have += n;
                    buf.advance(n);
                    if self.have == size {
                        self.have = 0;
                        let header = self.header;
                        match self.shared.kind {
                            Kind::Smux => self.smux(&header)?,
                            Kind::Yamux => self.yamux(&header)?,
                        }
                    }
                }
            }
        }
    }

    fn smux(&mut self, h: &[u8; 12]) -> io::Result<()> {
        if h[0] != SMUX_VERSION {
            return Err(self.shared.protocol_error("unexpected smux version"));
        }
        let len = usize::from(u16::from_le_bytes([h[2], h[3]]));
        let id = u32::from_le_bytes([h[4], h[5], h[6], h[7]]);
        match h[1] {
            SMUX_NOP => {}
            SMUX_SYN => {
                let mut inner = self.shared.lock();
                self.shared.incoming(&mut inner, id)?;
            }
            SMUX_FIN => self.shared.peer_end(id, false),
            SMUX_PSH => {
                if len > 0 {
                    self.body = Body::Data {
                        id,
                        remaining: len,
                        end: None,
                    };
                }
            }
            _ => return Err(self.shared.protocol_error("unknown smux command")),
        }
        Ok(())
    }

    fn yamux(&mut self, h: &[u8; 12]) -> io::Result<()> {
        if h[0] != YAMUX_VERSION {
            return Err(self.shared.protocol_error("unexpected yamux version"));
        }
        let flags = u16::from_be_bytes([h[2], h[3]]);
        let id = u32::from_be_bytes([h[4], h[5], h[6], h[7]]);
        let len = u32::from_be_bytes([h[8], h[9], h[10], h[11]]);
        match h[1] {
            kind @ (YAMUX_DATA | YAMUX_WINDOW_UPDATE) => {
                if flags & FLAG_SYN != 0 {
                    let mut inner = self.shared.lock();
                    self.shared.incoming(&mut inner, id)?;
                }
                let end = if flags & FLAG_RST != 0 {
                    Some(true)
                } else if flags & FLAG_FIN != 0 {
                    Some(false)
                } else {
                    None
                };
                if kind == YAMUX_WINDOW_UPDATE {
                    self.shared.window_update(id, len);
                    if let Some(reset) = end {
                        self.shared.peer_end(id, reset);
                    }
                    return Ok(());
                }
                {
                    let inner = self.shared.lock();
                    if let Some(s) = inner.streams.get(&id)
                        && len > s.recv_window
                    {
                        drop(inner);
                        return Err(self.shared.protocol_error("yamux receive window exceeded"));
                    }
                }
                if len > 0 {
                    // Data for an unknown stream is read and discarded.
                    self.body = Body::Data {
                        id,
                        remaining: len as usize,
                        end,
                    };
                } else if let Some(reset) = end {
                    self.shared.peer_end(id, reset);
                }
            }
            YAMUX_PING => {
                if flags & FLAG_SYN != 0 {
                    let mut inner = self.shared.lock();
                    let frame = Shared::yamux_header(YAMUX_PING, FLAG_ACK, 0, len);
                    self.shared.push_control(&mut inner, &frame);
                }
            }
            YAMUX_GO_AWAY => {
                if len != GO_AWAY_NORMAL {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        format!("the peer ended the yamux session with error {len}"),
                    ));
                }
                let mut inner = self.shared.lock();
                self.shared.drain(&mut inner);
            }
            _ => return Err(self.shared.protocol_error("unknown yamux frame type")),
        }
        Ok(())
    }
}

impl Future for Reader {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let result = ready!(self.poll_read(cx));
        let shared = self.shared.clone();
        match result {
            Ok(()) => {
                let inner = shared.lock();
                if !inner.finished && inner.failure.is_none() {
                    drop(inner);
                    shared.fail(Failure::new(
                        io::ErrorKind::ConnectionReset,
                        "the multiplexed session ended",
                    ));
                }
            }
            Err(e) => shared.fail(Failure::from_io(&e)),
        }
        Poll::Ready(())
    }
}
