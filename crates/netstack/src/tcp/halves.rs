//! The engine's side of a connection: the offer, the accept future and the
//! two stream halves, and the state they share with the loop.
use super::{ConnId, Control, FlowKey, Outgoing, SendItem};
use crate::handoff::{self, InboxReceiver, InboxSender, MailboxSender, PushError};
use futures_util::task::AtomicWaker;
use rivulet_core::{
    buf::{AllocHint, Buf},
    component::BoxFuture,
    error::{FlowError, FlowErrorKind},
    offer::{AcceptReply, StreamOffer},
    stream::{Duplex, RecvStream, SendStream},
};
use std::{
    future::Future,
    io,
    net::SocketAddr,
    pin::Pin,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicU64, AtomicUsize, Ordering::SeqCst},
    },
    task::{Context, Poll},
};

/// Handshake progress, as seen by the accept future; it starts pending (0).
pub(crate) const PHASE_ESTABLISHED: u8 = 1;
pub(crate) const PHASE_FAILED: u8 = 2;

/// Why a connection ended abnormally, as reported to the halves.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub(crate) enum EndReason {
    None = 0,
    /// The application reset the connection.
    Reset = 1,
    /// Retransmissions or keepalive probes went unanswered.
    TimedOut = 2,
    /// The connection was aborted on this side (engine abort, stack stop).
    Aborted = 3,
    /// A connection the stack opened was refused: the peer answered the SYN
    /// with a reset, or with ICMP port unreachable.
    Refused = 4,
    /// ICMP reported the peer unreachable while the stack was connecting.
    Unreachable = 5,
    /// No local port was free for a connection the stack opened.
    NoPort = 6,
    /// The requested local address and port are already in use with this
    /// peer.
    AddrInUse = 7,
    /// The connection table was full.
    TableFull = 8,
}
impl EndReason {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Reset,
            2 => Self::TimedOut,
            3 => Self::Aborted,
            4 => Self::Refused,
            5 => Self::Unreachable,
            6 => Self::NoPort,
            7 => Self::AddrInUse,
            8 => Self::TableFull,
            _ => Self::None,
        }
    }
    fn error(self) -> io::Error {
        use io::ErrorKind as K;
        let (kind, message) = match self {
            Self::Reset => (K::ConnectionReset, "the peer reset the connection"),
            Self::TimedOut => (K::TimedOut, "the peer stopped acknowledging"),
            Self::Refused => (K::ConnectionRefused, "the peer refused the connection"),
            Self::Unreachable => (K::HostUnreachable, "the peer is unreachable"),
            Self::NoPort => (K::AddrNotAvailable, "no free local port"),
            Self::AddrInUse => (K::AddrInUse, "the local address is in use"),
            Self::TableFull => (K::OutOfMemory, "the connection table is full"),
            Self::None | Self::Aborted => (K::ConnectionAborted, "connection aborted"),
        };
        io::Error::new(kind, message)
    }
    /// How a connection the stack opened failed, for the dialer.
    pub(crate) fn flow_error(self) -> FlowError {
        let kind = match self {
            Self::Refused | Self::Reset => FlowErrorKind::Refused,
            Self::TimedOut => FlowErrorKind::Timeout,
            Self::Aborted => FlowErrorKind::Cancelled,
            Self::Unreachable | Self::NoPort | Self::AddrInUse | Self::TableFull | Self::None => {
                FlowErrorKind::Io
            }
        };
        FlowError::new(kind, self.error())
    }
}

/// A queue whose remaining bytes were accounted for on teardown.
/// Far below any real balance.
const POISONED: i64 = i64::MIN / 2;

/// State shared by the loop's connection entry and the engine's halves.
#[derive(Debug, Default)]
pub(crate) struct ConnShared {
    pub(crate) phase: AtomicU8,
    pub(crate) accept_waker: AtomicWaker,
    /// An [`EndReason`]; set before the loop drops the inbox sender and
    /// before it wakes the send half for the last time.
    end: AtomicU8,
    /// The application's FIN was received: the receive half ends cleanly.
    pub(crate) fin: AtomicBool,
    /// Bytes in the inbox: added by the loop after a push, subtracted by the
    /// receiver as it reads. [`POISONED`] once the receiver is gone.
    pub(crate) inbox_bytes: AtomicI64,
    /// Chunks the receiver has read.
    pub(crate) consumed_chunks: AtomicU64,
    /// Bytes the receiver has read.
    pub(crate) consumed: AtomicU64,
    /// When `consumed` reaches this, the receiver asks the loop for a window
    /// update; `u64::MAX` when not armed.
    pub(crate) notify_at: AtomicU64,
    /// Bytes the engine handed over and the application has not yet
    /// acknowledged. Set to POISONED when the loop removes this connection.
    pub(crate) send_queued: AtomicI64,
    /// One share request at most, in the control mailbox or on the loop.
    pub(crate) waiting_for_share: AtomicBool,
    pub(crate) send_waker: AtomicWaker,
    /// No more data can be sent: the connection ended or the stack sent FIN.
    pub(crate) send_closed: AtomicBool,
    /// The receive half (or the unanswered offer holding it) is gone.
    pub(crate) receiver_gone: AtomicBool,
    /// The connection's id, set by the loop once it exists. For a
    /// connection the stack opens, the caller learns it only this way.
    pub(crate) id: OnceLock<ConnId>,
    /// The stack's address of the connection, once known.
    pub(crate) local: OnceLock<SocketAddr>,
    /// The caller gave up on a connection the stack was opening.
    pub(crate) cancelled: AtomicBool,
}
impl ConnShared {
    pub(crate) fn new() -> Self {
        Self {
            notify_at: AtomicU64::new(u64::MAX),
            ..Self::default()
        }
    }
    pub(crate) fn set_end(&self, reason: EndReason) {
        let _ = self
            .end
            .compare_exchange(EndReason::None as u8, reason as u8, SeqCst, SeqCst);
    }
    pub(crate) fn end(&self) -> EndReason {
        EndReason::from_u8(self.end.load(SeqCst))
    }
    /// Records a push of `len` bytes into the inbox. Returns false if the
    /// receiver already accounted for its inbox, so the bytes must not count.
    pub(crate) fn pushed(&self, len: usize, global: &TcpGlobal) -> bool {
        let prev = self.inbox_bytes.fetch_add(len as i64, SeqCst);
        crossed(&global.rx_busy, prev, prev + len as i64);
        prev > POISONED / 2
    }
    /// Reserve before publishing the new balance: finish can take the
    /// entire balance even before the data reaches the mailbox.
    fn queue_bytes(&self, len: i64, global: &TcpGlobal) -> io::Result<()> {
        global.tx_queued.fetch_add(len, SeqCst);
        let mut queued = self.send_queued.load(SeqCst);
        loop {
            if queued == POISONED {
                global.tx_queued.fetch_sub(len, SeqCst);
                // The loop may have checked share waiters before this refund.
                global.control.wake();
                return Err(self.end().error());
            }
            if queued == 0 {
                global.tx_busy.fetch_add(1, SeqCst);
            }
            match self
                .send_queued
                .compare_exchange(queued, queued + len, SeqCst, SeqCst)
            {
                Ok(_) => return Ok(()),
                Err(now) => {
                    if queued == 0 {
                        global.tx_busy.fetch_sub(1, SeqCst);
                    }
                    queued = now;
                }
            }
        }
    }
    /// The balance includes undrained messages and the send half's pending
    /// chunk. A stale message must never debit a reused slot.
    pub(crate) fn finish_send(&self, global: &TcpGlobal) {
        let left = self.send_queued.swap(POISONED, SeqCst);
        if left > 0 {
            global.tx_busy.fetch_sub(1, SeqCst);
            global.tx_queued.fetch_sub(left, SeqCst);
        }
    }
    /// Records that `len` bytes the engine sent left the send queue
    /// (acknowledged, or never to be sent).
    pub(crate) fn unqueued(&self, len: usize, global: &TcpGlobal) {
        let prev = self.send_queued.fetch_sub(len as i64, SeqCst);
        crossed(&global.tx_busy, prev, prev - len as i64);
        global.tx_queued.fetch_sub(len as i64, SeqCst);
    }
    /// Bytes in the inbox as the loop sees them.
    pub(crate) fn inbox_bytes(&self) -> usize {
        self.inbox_bytes.load(SeqCst).max(0) as usize
    }
}

/// State shared by all connections of a stack.
#[derive(Debug)]
pub(crate) struct TcpGlobal {
    /// Bytes in all inboxes.
    pub(crate) rx_buffered: AtomicI64,
    /// Connections with bytes in their inbox.
    pub(crate) rx_busy: AtomicUsize,
    /// Configured limit of `rx_buffered`.
    pub(crate) rx_limit: usize,
    /// Storage limit for a gathered receive chunk, if set.
    pub(crate) rx_gather_buffer: Option<usize>,
    /// Set by the loop while some window is limited by memory pressure; the
    /// receiver that brings `rx_buffered` below half the limit clears it and
    /// tells the loop.
    pub(crate) pressure: AtomicBool,
    /// Bytes from the engine not yet acknowledged, on all connections.
    pub(crate) tx_queued: AtomicI64,
    /// Connections with such bytes.
    pub(crate) tx_busy: AtomicUsize,
    /// Configured limit of `tx_queued`.
    pub(crate) tx_limit: usize,
    /// [`super::TcpConfig::send_share_floor`].
    pub(crate) tx_floor: usize,
    pub(crate) control: MailboxSender<Control>,
    /// Where gathered payloads are allocated (see [`GATHER`]).
    pub(crate) pool: rivulet_core::buf::BufPool,
}

/// Small queued payloads are copied together into chunks of up to this
/// many bytes before the engine gets them. Without receive offload (macOS,
/// or Linux without it) each payload is one segment, at most an MTU, and
/// the engine writes every chunk it gets with a system call of its own: on
/// macOS that call costs more than copying the bytes. With offload the
/// payloads are already this large and pass untouched.
const GATHER: usize = 64 << 10;
/// Payloads at least this large are handed over as they are.
const GATHER_BELOW: usize = 16 << 10;

/// Keeps `busy` counting the connections whose counter is above zero, from
/// one change of a counter from `prev` to `new`. Every change is a single
/// atomic operation, so each crossing of zero is seen exactly once.
pub(crate) fn crossed(busy: &AtomicUsize, prev: i64, new: i64) {
    if prev <= 0 && new > 0 {
        busy.fetch_add(1, SeqCst);
    } else if prev > 0 && new <= 0 {
        busy.fetch_sub(1, SeqCst);
    }
}

/// The share of `limit` a connection gets while `queued` is above half of
/// it: an equal part for every busy connection, counting this one, and at
/// least `floor`. `None` without pressure.
pub(crate) fn fair_share(
    limit: usize,
    queued: i64,
    busy: &AtomicUsize,
    this_busy: bool,
    floor: usize,
) -> Option<usize> {
    if queued <= (limit / 2) as i64 {
        return None;
    }
    let busy = busy.load(SeqCst);
    let sharing = if this_busy { busy.max(1) } else { busy + 1 };
    Some((limit / sharing).max(floor))
}
impl TcpGlobal {
    pub(crate) fn has_send_share(&self, queued: i64) -> bool {
        fair_share(
            self.tx_limit,
            self.tx_queued.load(SeqCst),
            &self.tx_busy,
            queued > 0,
            self.tx_floor,
        )
        .is_none_or(|share| queued < share as i64)
    }
    pub(crate) fn rx_buffered(&self) -> usize {
        self.rx_buffered.load(SeqCst).max(0) as usize
    }
}

/// Everything an offer needs to become a connection.
#[derive(Debug)]
pub(crate) struct OfferParts {
    pub(crate) id: ConnId,
    pub(crate) shared: Arc<ConnShared>,
    pub(crate) global: Arc<TcpGlobal>,
    pub(crate) inbox: InboxReceiver<Buf>,
    pub(crate) data: MailboxSender<Outgoing>,
    pub(crate) send_buffer: usize,
}

/// A TCP connection the application opened, waiting for the engine's answer.
///
/// Accepting sends the SYN-ACK and resolves with the stream once the
/// application acknowledges it; it fails if the application resets the
/// connection or never completes the handshake. Rejecting it, or dropping it,
/// answers the SYN with a reset, except that a rejection with
/// [`FlowErrorKind::Dropped`] answers nothing.
///
/// An offer not answered within [`TcpConfig::offer_timeout`] is reset by the
/// stack; accepting it afterwards fails.
///
/// [`TcpConfig::offer_timeout`]: super::TcpConfig::offer_timeout
#[derive(Debug)]
pub struct TcpOffer {
    source: SocketAddr,
    destination: SocketAddr,
    parts: Option<OfferParts>,
}
impl TcpOffer {
    pub(crate) fn new(key: FlowKey, parts: OfferParts) -> Self {
        Self {
            source: key.remote,
            destination: key.local,
            parts: Some(parts),
        }
    }
    /// The application's address.
    pub fn source(&self) -> SocketAddr {
        self.source
    }
    /// Where the application is connecting to.
    pub fn destination(&self) -> SocketAddr {
        self.destination
    }
}
impl StreamOffer for TcpOffer {
    fn accept(
        mut self: Box<Self>,
        reply: AcceptReply,
    ) -> BoxFuture<'static, Result<Duplex, FlowError>> {
        let parts = self.parts.take().expect("offer answered once");
        let _ = parts
            .global
            .control
            .try_send(Control::Accept(parts.id, reply.alloc.headroom));
        let shared = parts.shared.clone();
        let duplex = make_duplex(
            parts.id,
            parts.shared,
            parts.global,
            parts.inbox,
            parts.data,
            parts.send_buffer,
            reply.alloc,
        );
        Box::pin(Accepting {
            shared,
            duplex: Some(duplex),
        })
    }
    /// [`FlowErrorKind::Dropped`] sends nothing (and the stack swallows the
    /// application's retries for a while); any other kind resets the SYN.
    fn reject(mut self: Box<Self>, reason: FlowError) -> BoxFuture<'static, ()> {
        if let Some(parts) = self.parts.take() {
            parts.reject(reason.kind);
        }
        Box::pin(std::future::ready(()))
    }
}
impl OfferParts {
    fn reject(self, kind: FlowErrorKind) {
        // The inbox receiver is dropped with the parts; mark it first so the
        // loop does not count bytes queued for nobody.
        self.shared.receiver_gone.store(true, SeqCst);
        let _ = self.global.control.try_send(Control::Reject(self.id, kind));
    }
}
impl Drop for TcpOffer {
    /// An offer dropped unanswered is a rejection with
    /// [`FlowErrorKind::Io`], as the offer contract says: it is reset.
    fn drop(&mut self) {
        if let Some(parts) = self.parts.take() {
            parts.reject(FlowErrorKind::Io);
        }
    }
}

/// The engine's halves of an established connection.
fn make_duplex(
    id: ConnId,
    shared: Arc<ConnShared>,
    global: Arc<TcpGlobal>,
    inbox: InboxReceiver<Buf>,
    data: MailboxSender<Outgoing>,
    send_buffer: usize,
    hint: AllocHint,
) -> Duplex {
    Duplex {
        recv: Box::pin(TcpRecv {
            id,
            inbox,
            shared: shared.clone(),
            global: global.clone(),
            hint,
            pending: None,
        }),
        send: Box::pin(TcpSend {
            id,
            data,
            shared,
            global,
            pending: None,
            fin_queued: false,
            limit: send_buffer as i64,
        }),
    }
}

/// Opens TCP connections on a running stack. Cheap to clone; obtained from
/// [`StackHandle`](crate::stack::StackHandle).
#[derive(Clone, Debug)]
pub(crate) struct TcpDialer {
    pub(crate) global: Arc<TcpGlobal>,
    pub(crate) data: MailboxSender<Outgoing>,
    pub(crate) send_buffer: usize,
}
impl TcpDialer {
    /// Starts connecting from `local` (port 0 picks a free one) to `remote`.
    pub(crate) fn connect(&self, local: SocketAddr, remote: SocketAddr) -> TcpConnect {
        let shared = Arc::new(ConnShared::new());
        let (inbox_tx, inbox_rx) = handoff::inbox_unbounded();
        let request = DialRequest {
            local,
            remote,
            shared: shared.clone(),
            inbox: Some(inbox_tx),
        };
        let stopped = self
            .global
            .control
            .try_send(Control::Connect(Box::new(request)))
            .is_err();
        TcpConnect {
            parts: Some(ConnectParts {
                shared,
                inbox: inbox_rx,
                global: self.global.clone(),
                data: self.data.clone(),
                send_buffer: self.send_buffer,
            }),
            stopped,
        }
    }
}

/// What the loop needs to open a connection for a caller.
#[derive(Debug)]
pub(crate) struct DialRequest {
    pub(crate) local: SocketAddr,
    pub(crate) remote: SocketAddr,
    pub(crate) shared: Arc<ConnShared>,
    /// Taken by the loop for the connection.
    pub(crate) inbox: Option<InboxSender<Buf>>,
}
impl DialRequest {
    /// Fails the request: the caller's future resolves with `reason`.
    pub(crate) fn fail(&self, reason: EndReason) {
        self.shared.set_end(reason);
        self.shared.phase.store(PHASE_FAILED, SeqCst);
        self.shared.accept_waker.wake();
    }
}
impl Drop for DialRequest {
    /// A request the loop never took over (the stack stopped first) fails,
    /// so the caller's future does not wait forever.
    fn drop(&mut self) {
        if self.shared.id.get().is_none() && self.shared.phase.load(SeqCst) == 0 {
            self.fail(EndReason::Aborted);
        }
    }
}

#[derive(Debug)]
struct ConnectParts {
    shared: Arc<ConnShared>,
    inbox: InboxReceiver<Buf>,
    global: Arc<TcpGlobal>,
    data: MailboxSender<Outgoing>,
    send_buffer: usize,
}

/// A TCP connection the stack is opening: resolves with the stream once the
/// handshake completes, or with the failure (see
/// [`StackHandle::connect_tcp`](crate::stack::StackHandle::connect_tcp)).
/// Dropping it before then abandons the connection.
#[derive(Debug)]
#[must_use = "the connection is abandoned when this is dropped"]
pub struct TcpConnect {
    parts: Option<ConnectParts>,
    /// The stack was not running when the connection was requested.
    stopped: bool,
}
impl Future for TcpConnect {
    type Output = Result<Duplex, FlowError>;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if self.stopped {
            self.parts = None;
            return Poll::Ready(Err(FlowError::new(
                FlowErrorKind::Io,
                "network stack stopped",
            )));
        }
        let shared = self
            .parts
            .as_ref()
            .expect("polled after completion")
            .shared
            .clone();
        let mut phase = shared.phase.load(SeqCst);
        if phase == 0 {
            shared.accept_waker.register(cx.waker());
            phase = shared.phase.load(SeqCst);
        }
        match phase {
            PHASE_ESTABLISHED => {
                let parts = self.parts.take().expect("checked above");
                let id = *shared.id.get().expect("set before the handshake completes");
                Poll::Ready(Ok(make_duplex(
                    id,
                    parts.shared,
                    parts.global,
                    parts.inbox,
                    parts.data,
                    parts.send_buffer,
                    AllocHint::default(),
                )))
            }
            PHASE_FAILED => {
                self.parts = None;
                Poll::Ready(Err(shared.end().flow_error()))
            }
            _ => Poll::Pending,
        }
    }
}
impl Drop for TcpConnect {
    fn drop(&mut self) {
        let Some(parts) = self.parts.take() else {
            return;
        };
        let shared = &*parts.shared;
        shared.cancelled.store(true, SeqCst);
        // Nobody will read what the connection received.
        shared.receiver_gone.store(true, SeqCst);
        let left = shared.inbox_bytes.swap(POISONED, SeqCst);
        crossed(&parts.global.rx_busy, left, POISONED);
        parts.global.rx_buffered.fetch_sub(left, SeqCst);
        // If the loop already created the connection, abort it; otherwise it
        // sees `cancelled` (it checks again after publishing the id).
        if let Some(&id) = shared.id.get() {
            let _ = parts.global.control.try_send(Control::SendDropped(id));
        }
    }
}

/// Resolves when the handshake completes. Dropping it drops the halves,
/// which aborts the connection.
struct Accepting {
    shared: Arc<ConnShared>,
    duplex: Option<Duplex>,
}
impl Future for Accepting {
    type Output = Result<Duplex, FlowError>;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let check = |shared: &ConnShared| match shared.phase.load(SeqCst) {
            PHASE_ESTABLISHED => Some(true),
            PHASE_FAILED => Some(false),
            _ => None,
        };
        let mut state = check(&self.shared);
        if state.is_none() {
            self.shared.accept_waker.register(cx.waker());
            state = check(&self.shared);
        }
        match state {
            Some(true) => Poll::Ready(Ok(self.duplex.take().expect("polled after completion"))),
            Some(false) => {
                let reason = match self.shared.end() {
                    EndReason::TimedOut => "the application did not complete the TCP handshake",
                    EndReason::Reset => "the application reset the TCP connection",
                    _ => "the TCP connection was aborted",
                };
                Poll::Ready(Err(FlowError::new(FlowErrorKind::Io, reason)))
            }
            None => Poll::Pending,
        }
    }
}

/// Receive half of an accepted connection.
#[derive(Debug)]
struct TcpRecv {
    id: ConnId,
    inbox: InboxReceiver<Buf>,
    shared: Arc<ConnShared>,
    global: Arc<TcpGlobal>,
    /// Recorded but applied only to payloads the loop copies: other chunks
    /// are the device's receive buffers, whose headroom the device and the
    /// headers fix.
    hint: AllocHint,
    /// A payload taken from the inbox that did not fit a gathered chunk:
    /// the next one handed over. Still counted as in the inbox.
    pending: Option<Buf>,
}
impl TcpRecv {
    /// `first`, followed by the payloads already queued behind it while
    /// they are small, and how many inbox chunks were gathered.
    fn gather(&mut self, first: Buf) -> (Buf, u64) {
        if first.as_slice().len() >= GATHER_BELOW {
            return (first, 1);
        }
        let Some(next) = self.inbox.try_recv() else {
            return (first, 1);
        };
        let AllocHint {
            headroom, tailroom, ..
        } = self.hint;
        let limit = self
            .global
            .rx_gather_buffer
            .map(|size| size.saturating_sub(headroom).saturating_sub(tailroom));
        if limit.is_some_and(|limit| first.as_slice().len() + next.as_slice().len() > limit) {
            self.pending = Some(next);
            return (first, 1);
        }
        let mut out = self
            .global
            .pool
            .allocate(headroom, limit.unwrap_or(GATHER), tailroom);
        let capacity = limit.unwrap_or(out.tailroom() - tailroom);
        out.append(first.as_slice());
        let mut chunks = 1;
        let mut next = Some(next);
        while let Some(buf) = next.take() {
            if buf.as_slice().len() > capacity - out.as_slice().len() {
                // Next in line: handed over (or gathered from) next time.
                self.pending = Some(buf);
                break;
            }
            out.append(buf.as_slice());
            chunks += 1;
            next = self.inbox.try_recv();
        }
        (out, chunks)
    }
    fn consumed(&self, len: usize, chunks: u64) {
        let shared = &*self.shared;
        let total = shared.consumed.fetch_add(len as u64, SeqCst) + len as u64;
        shared.consumed_chunks.fetch_add(chunks, SeqCst);
        let prev = shared.inbox_bytes.fetch_sub(len as i64, SeqCst);
        crossed(&self.global.rx_busy, prev, prev - len as i64);
        let before = self.global.rx_buffered.fetch_sub(len as i64, SeqCst);
        if total >= shared.notify_at.load(SeqCst)
            && shared.notify_at.swap(u64::MAX, SeqCst) != u64::MAX
        {
            let _ = self.global.control.try_send(Control::WindowUpdate(self.id));
        }
        let after = before - len as i64;
        if self.global.pressure.load(SeqCst)
            && after < (self.global.rx_limit / 2) as i64
            && self.global.pressure.swap(false, SeqCst)
        {
            let _ = self.global.control.try_send(Control::PressureRelieved);
        }
    }
}
impl RecvStream for TcpRecv {
    fn poll_recv(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        let this = self.get_mut();
        let next = match this.pending.take() {
            Some(buf) => Poll::Ready(Some(buf)),
            None => this.inbox.poll_recv(cx),
        };
        match next {
            Poll::Ready(Some(buf)) => {
                let (buf, chunks) = this.gather(buf);
                this.consumed(buf.as_slice().len(), chunks);
                Poll::Ready(Ok(Some(buf)))
            }
            Poll::Ready(None) => {
                if this.shared.fin.load(SeqCst) {
                    Poll::Ready(Ok(None))
                } else {
                    Poll::Ready(Err(this.shared.end().error()))
                }
            }
            Poll::Pending => Poll::Pending,
        }
    }
    fn set_alloc_hint(self: Pin<&mut Self>, hint: AllocHint) {
        self.get_mut().hint = hint;
    }
}
impl Drop for TcpRecv {
    fn drop(&mut self) {
        let shared = &*self.shared;
        shared.receiver_gone.store(true, SeqCst);
        // Whatever the loop accounted for and nobody will read: from here on
        // the loop's pushes do not count (see `ConnShared::pushed`).
        let left = shared.inbox_bytes.swap(POISONED, SeqCst);
        crossed(&self.global.rx_busy, left, POISONED);
        self.global.rx_buffered.fetch_sub(left, SeqCst);
        let _ = self.global.control.try_send(Control::ReceiverGone(self.id));
    }
}

/// Send half of an accepted connection.
#[derive(Debug)]
struct TcpSend {
    id: ConnId,
    data: MailboxSender<Outgoing>,
    shared: Arc<ConnShared>,
    global: Arc<TcpGlobal>,
    pending: Option<Outgoing>,
    fin_queued: bool,
    limit: i64,
}

impl TcpSend {
    fn has_room(&self, queued: i64) -> bool {
        queued < self.limit && self.global.has_send_share(queued)
    }
    fn check_open(&self) -> io::Result<()> {
        if self.fin_queued {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "the sending direction is closed",
            ));
        }
        if self.shared.send_closed.load(SeqCst) {
            return Err(self.shared.end().error());
        }
        Ok(())
    }
    fn stopped() -> io::Error {
        io::Error::new(io::ErrorKind::NotConnected, "network stack stopped")
    }
    /// Pushes the pending item, if any, to the loop.
    fn poll_push(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let Some(item) = self.pending.take() else {
            return Poll::Ready(Ok(()));
        };
        match self.data.send_or_register(item, cx) {
            Ok(()) => Poll::Ready(Ok(())),
            Err(PushError::Full(item)) => {
                self.pending = Some(item);
                Poll::Pending
            }
            Err(PushError::Closed(_)) => Poll::Ready(Err(Self::stopped())),
        }
    }
    fn queue(&mut self, item: SendItem) -> io::Result<()> {
        let item = Outgoing { id: self.id, item };
        match self.data.try_send(item) {
            Ok(()) => Ok(()),
            Err(PushError::Full(item)) => {
                self.pending = Some(item);
                Ok(())
            }
            Err(PushError::Closed(_)) => Err(Self::stopped()),
        }
    }
}
impl SendStream for TcpSend {
    /// Headers are built in buffers of their own, so payload needs no room.
    fn headroom(&self) -> usize {
        0
    }
    fn tailroom(&self) -> usize {
        0
    }
    /// The stack's address of the connection: the address the application
    /// connected to, or the local address of a connection the stack opened.
    fn local_addr(&self) -> Option<SocketAddr> {
        self.shared.local.get().copied()
    }
    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        this.check_open()?;
        if this.poll_push(cx)?.is_pending() {
            return Poll::Pending;
        }
        if this.has_room(this.shared.send_queued.load(SeqCst)) {
            return Poll::Ready(Ok(()));
        }
        this.shared.send_waker.register(cx.waker());
        // The loop may have freed room, or closed, before registration.
        this.check_open()?;
        let queued = this.shared.send_queued.load(SeqCst);
        if this.has_room(queued) {
            return Poll::Ready(Ok(()));
        }
        // A full local buffer always needs an ACK of its own. Otherwise,
        // another connection alone can make this sender ready. The loop
        // rechecks the share even if it changed before this request arrived.
        if queued < this.limit && !this.shared.waiting_for_share.swap(true, SeqCst) {
            let _ = this.global.control.try_send(Control::WaitForShare(this.id));
        }
        Poll::Pending
    }
    fn start_send(self: Pin<&mut Self>, buf: Buf) -> io::Result<()> {
        let this = self.get_mut();
        this.check_open()?;
        if this.pending.is_some() {
            return Err(io::Error::other("start_send without a ready poll_ready"));
        }
        let len = buf.as_slice().len();
        if len == 0 {
            return Ok(());
        }
        this.shared.queue_bytes(len as i64, &this.global)?;
        this.queue(SendItem::Data(buf.freeze()))
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.get_mut().poll_push(cx)
    }
    /// Sends FIN after the queued data. Completes once the FIN is handed to
    /// the stack, without waiting for the application's acknowledgment.
    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if !this.fin_queued {
            if this.shared.send_closed.load(SeqCst) {
                return Poll::Ready(Err(this.shared.end().error()));
            }
            if this.poll_push(cx)?.is_pending() {
                return Poll::Pending;
            }
            this.queue(SendItem::Fin)?;
            this.fin_queued = true;
        }
        this.poll_push(cx)
    }
}
impl Drop for TcpSend {
    fn drop(&mut self) {
        // A FIN (or data) still pending gets one more try; if it cannot be
        // queued, the loop sees a send half gone without closing and aborts.
        let lost = self
            .pending
            .take()
            .is_some_and(|item| self.data.try_send(item).is_err());
        if !self.fin_queued || lost {
            let _ = self.global.control.try_send(Control::SendDropped(self.id));
        }
    }
}
