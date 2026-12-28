//! UDP sessions: tracking by (source, destination), the offers handed to the
//! engine and the async halves of an accepted session.
//!
//! The session table lives on the stack's loop thread. A new key produces a
//! [`UdpOffer`]; its datagrams are queued in the session's inbox right away,
//! so nothing is lost while the engine decides. Accepting returns a
//! [`DatagramSession`] whose halves talk to the loop through
//! [`handoff`](crate::handoff) queues.
use crate::handoff::{InboxReceiver, InboxSender, MailboxSender, PushError};
use rivulet_core::{
    addr::Target,
    buf::AllocHint,
    component::BoxFuture,
    datagram::{Datagram, DatagramSession, RecvDatagrams, SendDatagrams},
    error::{FlowError, FlowErrorKind},
    offer::{AcceptReply, DatagramOffer},
};
use std::{
    collections::HashMap,
    io,
    net::SocketAddr,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
    time::{Duration, Instant},
};

/// UDP settings.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct UdpConfig {
    /// A session with no datagram in either direction for this long ends.
    pub idle_timeout: Duration,
    /// Most sessions at once; a new one beyond it evicts the least recently
    /// used.
    pub max_sessions: usize,
    /// Datagrams queued per session towards the engine; more are dropped.
    pub inbox_capacity: usize,
    /// Local ports, inclusive, that
    /// [`StackHandle::bind_udp`](crate::stack::StackHandle::bind_udp) picks
    /// from when asked for none.
    pub local_ports: (u16, u16),
    /// Answer a rejected session with ICMP port unreachable. A rejection with
    /// `FlowErrorKind::Dropped` is never answered.
    pub reject_with_icmp: bool,
}
impl Default for UdpConfig {
    fn default() -> Self {
        Self {
            idle_timeout: Duration::from_secs(60),
            max_sessions: 16384,
            inbox_capacity: 256,
            reject_with_icmp: true,
            local_ports: (49152, 65535),
        }
    }
}
impl UdpConfig {
    /// Sets the idle timeout.
    pub fn with_idle_timeout(mut self, timeout: Duration) -> Self {
        self.idle_timeout = timeout;
        self
    }
    /// Sets the session limit (at least 1).
    pub fn with_max_sessions(mut self, max: usize) -> Self {
        self.max_sessions = max.max(1);
        self
    }
    /// Sets the per-session inbox capacity.
    pub fn with_inbox_capacity(mut self, capacity: usize) -> Self {
        self.inbox_capacity = capacity.max(1);
        self
    }
    /// Sets the local port range for bound ports (the bounds in either
    /// order).
    pub fn with_local_ports(mut self, first: u16, last: u16) -> Self {
        self.local_ports = (first.min(last).max(1), first.max(last).max(1));
        self
    }
    /// Sets whether rejections are answered with ICMP.
    pub fn with_reject_with_icmp(mut self, on: bool) -> Self {
        self.reject_with_icmp = on;
        self
    }
}

/// A session's slot index and generation, valid across threads.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct SessionId {
    slot: u32,
    generation: u32,
}

/// The original (source, destination) of a session's first datagram.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct FlowKey {
    pub(crate) src: SocketAddr,
    pub(crate) dst: SocketAddr,
}

/// An answer from the engine's side.
#[derive(Debug)]
pub(crate) enum Control {
    Accepted(SessionId),
    Rejected(SessionId, FlowErrorKind),
    /// Accepted while its route was undecided, which then refused it. The
    /// refusal is remembered; another reason not to take a session is not.
    Refused(SessionId, FlowErrorKind),
    /// Both halves of an accepted session are gone.
    Ended(SessionId),
}

/// A datagram the engine sends to the application.
#[derive(Debug)]
pub(crate) struct Outgoing {
    pub(crate) id: SessionId,
    pub(crate) datagram: Datagram,
}

/// State shared between the loop's session entry and the async halves.
#[derive(Debug, Default)]
pub(crate) struct SessionShared {
    /// Set by the loop when the session ends.
    closed: AtomicBool,
    /// Set when the receive half (or the unanswered offer holding it) is
    /// dropped: nobody reads the inbox any more.
    receiver_gone: AtomicBool,
    /// Set by `accept` before the halves exist, so a gone receiver of an
    /// accepted session is told apart from a rejection in flight.
    accepted: AtomicBool,
}

/// The inbox's receiving end, flagging [`SessionShared::receiver_gone`]
/// when dropped.
#[derive(Debug)]
struct Receiver {
    inbox: InboxReceiver<Datagram>,
    shared: Arc<SessionShared>,
}
impl Drop for Receiver {
    fn drop(&mut self) {
        self.shared.receiver_gone.store(true, Ordering::Release);
    }
}

/// Held by both halves of an accepted session: tells the loop when the last
/// one is gone, so the session does not stay until its idle timeout.
#[derive(Debug)]
struct Halves {
    id: SessionId,
    control: MailboxSender<Control>,
}
impl Drop for Halves {
    fn drop(&mut self) {
        let _ = self.control.try_send(Control::Ended(self.id));
    }
}

/// Loop-side state of one session.
#[derive(Debug)]
pub(crate) struct Session {
    pub(crate) key: FlowKey,
    pub(crate) inbox: InboxSender<Datagram>,
    shared: Arc<SessionShared>,
    last_active: Instant,
    /// The leading bytes of the first packet, kept for an ICMP error while
    /// the offer is unanswered.
    pub(crate) invoking: Option<Box<[u8]>>,
    /// Whether the inbox is in this batch's wake list.
    pub(crate) wake_queued: bool,
}
impl Session {
    /// Whether nobody reads this session's inbox any more.
    pub(crate) fn receiver_gone(&self) -> bool {
        self.shared.receiver_gone.load(Ordering::Acquire)
    }
    /// Whether the offer was accepted.
    pub(crate) fn accepted(&self) -> bool {
        self.shared.accepted.load(Ordering::Acquire)
    }
    pub(crate) fn new(
        key: FlowKey,
        inbox: InboxSender<Datagram>,
        invoking: Box<[u8]>,
    ) -> (Self, Arc<SessionShared>) {
        let shared = Arc::new(SessionShared::default());
        (
            Self {
                key,
                inbox,
                shared: shared.clone(),
                last_active: Instant::now(),
                invoking: Some(invoking),
                wake_queued: false,
            },
            shared,
        )
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::Release);
    }
}

/// Conversations the engine refused, remembered for a while so their
/// next packets are answered the same way without a new offer (one
/// rejection per conversation, not per packet), like TCP's
/// [`drop_hold`](crate::tcp::TcpConfig::drop_hold). Entries all live
/// equally long, so they expire in the order they came; the oldest gives
/// way when the table is full.
#[derive(Debug)]
pub(crate) struct Refused {
    hold: Duration,
    max: usize,
    by_key: HashMap<FlowKey, (Instant, FlowErrorKind)>,
    order: std::collections::VecDeque<(Instant, FlowKey)>,
}
impl Refused {
    pub(crate) fn new(hold: Duration, max: usize) -> Self {
        Self {
            hold,
            max: max.max(1),
            by_key: HashMap::new(),
            order: std::collections::VecDeque::new(),
        }
    }
    /// Remembers that `key` was refused with `kind`.
    pub(crate) fn insert(&mut self, key: FlowKey, kind: FlowErrorKind, now: Instant) {
        if self.hold.is_zero() {
            return;
        }
        while self.by_key.len() >= self.max {
            let Some((_, oldest)) = self.order.pop_front() else {
                break;
            };
            self.by_key.remove(&oldest);
        }
        let until = now + self.hold;
        self.by_key.insert(key, (until, kind));
        self.order.push_back((until, key));
    }
    /// How `key` was refused, while that is remembered.
    pub(crate) fn get(&self, key: &FlowKey, now: Instant) -> Option<FlowErrorKind> {
        self.by_key
            .get(key)
            .filter(|(until, _)| now < *until)
            .map(|(_, kind)| *kind)
    }
    /// Forgets what has been held long enough.
    pub(crate) fn expire(&mut self, now: Instant) {
        while let Some(&(until, key)) = self.order.front() {
            if now < until {
                break;
            }
            self.order.pop_front();
            // A key refused again later has a newer entry.
            if self.by_key.get(&key).is_some_and(|(u, _)| *u == until) {
                self.by_key.remove(&key);
            }
        }
    }
    /// Forgets everything: the next packet of each key is offered again.
    pub(crate) fn clear(&mut self) {
        self.by_key.clear();
        self.order.clear();
    }
    /// When the oldest entry expires.
    pub(crate) fn next_expiry(&self) -> Option<Instant> {
        self.order.front().map(|(until, _)| *until)
    }
}

const NONE: u32 = u32::MAX;

#[derive(Debug)]
struct Slot {
    generation: u32,
    prev: u32,
    next: u32,
    session: Option<Session>,
}

/// Sessions by key and by id, in least-recently-used order.
///
/// Slots form an intrusive doubly linked list from most (`head`) to least
/// (`tail`) recently active, so touching, evicting and expiring are O(1).
/// Because every activity moves a session to the head, the tail is always
/// the next to expire.
#[derive(Debug)]
pub(crate) struct SessionTable {
    by_key: HashMap<FlowKey, u32>,
    slots: Vec<Slot>,
    free: Vec<u32>,
    head: u32,
    tail: u32,
    len: usize,
    max: usize,
    idle: Duration,
    /// Sessions both halves of which are gone.
    ended: Vec<SessionId>,
}
impl SessionTable {
    pub(crate) fn new(max: usize, idle: Duration) -> Self {
        Self {
            by_key: HashMap::new(),
            slots: Vec::new(),
            free: Vec::new(),
            head: NONE,
            tail: NONE,
            len: 0,
            max: max.max(1),
            idle,
            ended: Vec::new(),
        }
    }
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.len
    }
    /// The original (source, destination) of every session.
    pub(crate) fn keys(&self) -> impl Iterator<Item = &FlowKey> {
        self.by_key.keys()
    }
    pub(crate) fn find(&self, key: &FlowKey) -> Option<SessionId> {
        let slot = *self.by_key.get(key)?;
        Some(SessionId {
            slot,
            generation: self.slots[slot as usize].generation,
        })
    }
    pub(crate) fn get_mut(&mut self, id: SessionId) -> Option<&mut Session> {
        let slot = self.slots.get_mut(id.slot as usize)?;
        if slot.generation != id.generation {
            return None;
        }
        slot.session.as_mut()
    }
    /// Returns the id a new session will get, without inserting. Used to
    /// build the offer before the session exists.
    pub(crate) fn next_id(&self) -> SessionId {
        match self.free.last() {
            Some(&slot) => SessionId {
                slot,
                generation: self.slots[slot as usize].generation,
            },
            None => SessionId {
                slot: self.slots.len() as u32,
                generation: 0,
            },
        }
    }
    /// Makes room for one more session, returning the evicted one.
    pub(crate) fn make_room(&mut self) -> Option<Session> {
        if self.len < self.max || self.tail == NONE {
            return None;
        }
        let tail = self.tail;
        self.remove_slot(tail)
    }
    /// Inserts a session at the id [`SessionTable::next_id`] returned; call
    /// [`SessionTable::make_room`] first.
    pub(crate) fn insert(&mut self, mut session: Session, now: Instant) -> SessionId {
        session.last_active = now;
        let key = session.key;
        let slot = match self.free.pop() {
            Some(slot) => slot,
            None => {
                self.slots.push(Slot {
                    generation: 0,
                    prev: NONE,
                    next: NONE,
                    session: None,
                });
                (self.slots.len() - 1) as u32
            }
        };
        self.slots[slot as usize].session = Some(session);
        self.link_front(slot);
        self.by_key.insert(key, slot);
        self.len += 1;
        SessionId {
            slot,
            generation: self.slots[slot as usize].generation,
        }
    }
    /// Records activity: the session becomes the most recently used.
    pub(crate) fn touch(&mut self, id: SessionId, now: Instant) {
        let Some(session) = self.get_mut(id) else {
            return;
        };
        session.last_active = now;
        if self.head != id.slot {
            self.unlink(id.slot);
            self.link_front(id.slot);
        }
    }
    pub(crate) fn remove(&mut self, id: SessionId) -> Option<Session> {
        self.get_mut(id)?;
        self.remove_slot(id.slot)
    }
    /// Marks a session as ended; what its halves sent last may still be
    /// queued.
    pub(crate) fn end(&mut self, id: SessionId) {
        self.ended.push(id);
    }
    /// Removes the ended sessions, once everything queued before has left.
    pub(crate) fn remove_ended(&mut self) {
        while let Some(id) = self.ended.pop() {
            self.remove(id);
        }
    }
    /// Removes and returns the least recently used session if it has been
    /// idle for the timeout.
    pub(crate) fn pop_expired(&mut self, now: Instant) -> Option<Session> {
        let tail = self.slots.get(self.tail as usize)?;
        let last = tail.session.as_ref()?.last_active;
        if now.saturating_duration_since(last) < self.idle {
            return None;
        }
        let tail = self.tail;
        self.remove_slot(tail)
    }
    /// When the next session expires, if any.
    pub(crate) fn next_expiry(&self) -> Option<Instant> {
        let tail = self.slots.get(self.tail as usize)?;
        Some(tail.session.as_ref()?.last_active + self.idle)
    }

    fn remove_slot(&mut self, slot: u32) -> Option<Session> {
        let session = self.slots[slot as usize].session.take()?;
        self.unlink(slot);
        let entry = &mut self.slots[slot as usize];
        entry.generation = entry.generation.wrapping_add(1);
        self.free.push(slot);
        self.by_key.remove(&session.key);
        self.len -= 1;
        Some(session)
    }
    fn link_front(&mut self, slot: u32) {
        let old = self.head;
        {
            let s = &mut self.slots[slot as usize];
            s.prev = NONE;
            s.next = old;
        }
        if old != NONE {
            self.slots[old as usize].prev = slot;
        } else {
            self.tail = slot;
        }
        self.head = slot;
    }
    fn unlink(&mut self, slot: u32) {
        let (prev, next) = {
            let s = &self.slots[slot as usize];
            (s.prev, s.next)
        };
        if prev != NONE {
            self.slots[prev as usize].next = next;
        } else {
            self.head = next;
        }
        if next != NONE {
            self.slots[next as usize].prev = prev;
        } else {
            self.tail = prev;
        }
        let s = &mut self.slots[slot as usize];
        s.prev = NONE;
        s.next = NONE;
    }
}

/// Everything an offer needs to become a session.
#[derive(Debug)]
struct OfferParts {
    id: SessionId,
    receiver: Receiver,
    data: MailboxSender<Outgoing>,
    control: MailboxSender<Control>,
    shared: Arc<SessionShared>,
    headroom: usize,
}

/// A new UDP session waiting for the engine's answer.
///
/// Accepting returns the session; datagrams that arrived meanwhile are
/// already queued in it. Rejecting (or dropping the offer) ends the session
/// and, if configured, answers the first datagram with ICMP port
/// unreachable; a rejection with `FlowErrorKind::Dropped` answers nothing.
#[derive(Debug)]
pub struct UdpOffer {
    source: SocketAddr,
    destination: SocketAddr,
    parts: Option<OfferParts>,
}
impl UdpOffer {
    pub(crate) fn new(
        key: FlowKey,
        id: SessionId,
        inbox: InboxReceiver<Datagram>,
        data: MailboxSender<Outgoing>,
        control: MailboxSender<Control>,
        shared: Arc<SessionShared>,
        headroom: usize,
    ) -> Self {
        Self {
            source: key.src,
            destination: key.dst,
            parts: Some(OfferParts {
                id,
                receiver: Receiver {
                    inbox,
                    shared: shared.clone(),
                },
                data,
                control,
                shared,
                headroom,
            }),
        }
    }
    /// The application's address.
    pub fn source(&self) -> SocketAddr {
        self.source
    }
    /// Where the application sent its first datagram.
    pub fn destination(&self) -> SocketAddr {
        self.destination
    }
}
impl DatagramOffer for UdpOffer {
    fn accept(
        mut self: Box<Self>,
        reply: AcceptReply,
    ) -> BoxFuture<'static, Result<DatagramSession, FlowError>> {
        let parts = self.parts.take().expect("offer answered once");
        let result = if parts.shared.closed.load(Ordering::Acquire) {
            Err(FlowError::new(
                FlowErrorKind::Io,
                "UDP session expired before it was accepted",
            ))
        } else {
            parts.shared.accepted.store(true, Ordering::Release);
            let halves = Arc::new(Halves {
                id: parts.id,
                control: parts.control.clone(),
            });
            let pending_route = if reply.pending_datagram_route {
                Some((parts.id, parts.control))
            } else {
                let _ = parts.control.try_send(Control::Accepted(parts.id));
                None
            };
            let recv = UdpRecv {
                receiver: parts.receiver,
                pending_route,
                hint: reply.alloc,
                _halves: halves.clone(),
            };
            Ok(DatagramSession {
                recv: Box::pin(recv),
                send: Box::pin(UdpSend {
                    id: parts.id,
                    data: parts.data,
                    shared: parts.shared,
                    pending: None,
                    closed: false,
                    headroom: parts.headroom,
                    _halves: halves,
                }),
            })
        };
        Box::pin(std::future::ready(result))
    }
    fn reject(mut self: Box<Self>, reason: FlowError) -> BoxFuture<'static, ()> {
        if let Some(parts) = self.parts.take() {
            let _ = parts
                .control
                .try_send(Control::Rejected(parts.id, reason.kind));
        }
        Box::pin(std::future::ready(()))
    }
}
impl Drop for UdpOffer {
    fn drop(&mut self) {
        if let Some(parts) = self.parts.take() {
            let _ = parts
                .control
                .try_send(Control::Rejected(parts.id, FlowErrorKind::Io));
        }
    }
}

/// A new ICMP or ICMPv6 echo conversation waiting for the engine's answer:
/// the echo requests an application sends to one destination with one
/// identifier.
///
/// Its datagrams carry one echo message each: the peer is the destination
/// (port 0), the payload the sequence number (two bytes, big endian)
/// followed by the echo data. The engine sends replies the same way; the
/// stack writes them back as echo replies with the application's
/// identifier. Rejecting answers the first request with ICMP "destination
/// unreachable, administratively prohibited" (rate limited), except a
/// rejection with `FlowErrorKind::Dropped`, which answers nothing.
#[derive(Debug)]
pub struct EchoOffer(UdpOffer);
impl EchoOffer {
    pub(crate) fn new(inner: UdpOffer) -> Self {
        Self(inner)
    }
    /// The application's address.
    pub fn source(&self) -> std::net::IpAddr {
        self.0.source.ip()
    }
    /// The address it pings.
    pub fn destination(&self) -> std::net::IpAddr {
        self.0.destination.ip()
    }
    /// The identifier of its echo requests.
    pub fn ident(&self) -> u16 {
        self.0.source.port()
    }
}
impl DatagramOffer for EchoOffer {
    fn accept(
        self: Box<Self>,
        reply: AcceptReply,
    ) -> BoxFuture<'static, Result<DatagramSession, FlowError>> {
        Box::new(self.0).accept(reply)
    }
    fn reject(self: Box<Self>, reason: FlowError) -> BoxFuture<'static, ()> {
        Box::new(self.0).reject(reason)
    }
}

/// A new conversation of another IP protocol (GRE, ESP, ...) waiting for
/// the engine's answer: the packets of one protocol between one source and
/// one destination.
///
/// Its datagrams carry IP payloads (what follows the IP header), with port
/// 0 as the peer's port; replies the engine sends the same way are written
/// back with an IP header. Rejecting drops the
/// packets without an answer.
#[derive(Debug)]
pub struct IpOffer(UdpOffer);
impl IpOffer {
    pub(crate) fn new(inner: UdpOffer) -> Self {
        Self(inner)
    }
    /// The application's address.
    pub fn source(&self) -> std::net::IpAddr {
        self.0.source.ip()
    }
    /// The other host.
    pub fn destination(&self) -> std::net::IpAddr {
        self.0.destination.ip()
    }
    /// The IP protocol number.
    pub fn protocol(&self) -> u8 {
        self.0.destination.port() as u8
    }
}
impl DatagramOffer for IpOffer {
    fn accept(
        self: Box<Self>,
        reply: AcceptReply,
    ) -> BoxFuture<'static, Result<DatagramSession, FlowError>> {
        Box::new(self.0).accept(reply)
    }
    fn reject(self: Box<Self>, reason: FlowError) -> BoxFuture<'static, ()> {
        Box::new(self.0).reject(reason)
    }
}

/// Receive half of an accepted session.
#[derive(Debug)]
struct UdpRecv {
    receiver: Receiver,
    pending_route: Option<(SessionId, MailboxSender<Control>)>,
    /// Recorded but not applied: datagram buffers are the device's receive
    /// buffers, whose headroom the device fixes.
    hint: AllocHint,
    _halves: Arc<Halves>,
}
impl RecvDatagrams for UdpRecv {
    fn poll_recv(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Option<Datagram>>> {
        self.receiver.inbox.poll_recv(cx).map(Ok)
    }
    fn finish_route(mut self: Pin<&mut Self>, refusal: Option<FlowErrorKind>) {
        if let Some((id, control)) = self.pending_route.take() {
            let decision = refusal.map_or(Control::Accepted(id), |kind| Control::Refused(id, kind));
            let _ = control.try_send(decision);
        }
    }
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.hint = hint;
    }
}

/// Send half of an accepted session.
#[derive(Debug)]
struct UdpSend {
    id: SessionId,
    data: MailboxSender<Outgoing>,
    shared: Arc<SessionShared>,
    pending: Option<Outgoing>,
    closed: bool,
    headroom: usize,
    _halves: Arc<Halves>,
}
impl UdpSend {
    fn check_open(&self) -> io::Result<()> {
        if self.closed || self.shared.closed.load(Ordering::Acquire) {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "UDP session ended",
            ));
        }
        Ok(())
    }
    /// Pushes the pending datagram, if any, to the loop.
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
            Err(PushError::Closed(_)) => Poll::Ready(Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "network stack stopped",
            ))),
        }
    }
}
impl SendDatagrams for UdpSend {
    fn headroom(&self) -> usize {
        self.headroom
    }
    fn tailroom(&self) -> usize {
        0
    }
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check_open()?;
        self.poll_push(cx)
    }
    fn start_send(mut self: Pin<&mut Self>, datagram: Datagram) -> io::Result<()> {
        self.check_open()?;
        if self.pending.is_some() {
            return Err(io::Error::other("start_send without a ready poll_ready"));
        }
        let item = Outgoing {
            id: self.id,
            datagram,
        };
        match self.data.try_send(item) {
            Ok(()) => Ok(()),
            Err(PushError::Full(item)) => {
                self.pending = Some(item);
                Ok(())
            }
            Err(PushError::Closed(_)) => Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "network stack stopped",
            )),
        }
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_push(cx)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let flushed = self.poll_push(cx);
        if flushed.is_ready() {
            self.closed = true;
        }
        flushed
    }
}

/// The peer a received datagram reports: where the application sent it.
pub(crate) fn peer_of(key: &FlowKey) -> Target {
    Target::Socket(key.dst)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handoff;

    fn session(port: u16) -> Session {
        let key = FlowKey {
            src: SocketAddr::from(([10, 0, 0, 1], port)),
            dst: SocketAddr::from(([10, 0, 0, 2], 53)),
        };
        let (tx, rx) = handoff::inbox(1);
        std::mem::forget(rx);
        Session::new(key, tx, Box::new([])).0
    }
    fn port(s: &Session) -> u16 {
        s.key.src.port()
    }

    #[test]
    fn refusals_are_held_then_forgotten() {
        let key = |p: u16| session(p).key;
        let mut refused = Refused::new(Duration::from_secs(60), 2);
        let t0 = Instant::now();
        refused.insert(key(1), FlowErrorKind::Unsupported, t0);
        refused.insert(key(2), FlowErrorKind::Dropped, t0 + Duration::from_secs(1));
        assert_eq!(refused.get(&key(1), t0), Some(FlowErrorKind::Unsupported));
        assert_eq!(refused.next_expiry(), Some(t0 + Duration::from_secs(60)));
        // Full: the oldest gives way.
        refused.insert(key(3), FlowErrorKind::Dropped, t0 + Duration::from_secs(2));
        assert_eq!(refused.get(&key(1), t0), None);
        assert_eq!(refused.get(&key(2), t0), Some(FlowErrorKind::Dropped));
        // Held for the whole period, then forgotten.
        let late = t0 + Duration::from_secs(61);
        assert_eq!(refused.get(&key(2), late), None);
        refused.expire(late);
        assert_eq!(
            refused.get(&key(3), t0 + Duration::from_secs(3)),
            Some(FlowErrorKind::Dropped)
        );
        refused.expire(t0 + Duration::from_secs(62));
        assert_eq!(refused.next_expiry(), None);
        // A reload forgets everything at once.
        refused.insert(key(4), FlowErrorKind::Dropped, t0);
        refused.clear();
        assert_eq!(refused.get(&key(4), t0), None);
        assert_eq!(refused.next_expiry(), None);
        // A zero hold remembers nothing.
        let mut none = Refused::new(Duration::ZERO, 2);
        none.insert(key(1), FlowErrorKind::Dropped, t0);
        assert_eq!(none.get(&key(1), t0), None);
    }

    #[test]
    fn lru_order_eviction_and_expiry() {
        let idle = Duration::from_secs(10);
        let mut table = SessionTable::new(3, idle);
        let t0 = Instant::now();
        let mut ids = Vec::new();
        for (i, p) in [1, 2, 3].into_iter().enumerate() {
            assert!(table.make_room().is_none());
            let id = table.next_id();
            assert_eq!(
                table.insert(session(p), t0 + Duration::from_secs(i as u64)),
                id
            );
            ids.push(id);
        }
        assert_eq!(table.len(), 3);
        // Touching 1 makes 2 the least recently used.
        table.touch(ids[0], t0 + Duration::from_secs(5));
        let evicted = table.make_room().unwrap();
        assert_eq!(port(&evicted), 2);
        assert!(table.get_mut(ids[1]).is_none(), "stale id after removal");
        // The freed slot is reused with a new generation.
        let id = table.next_id();
        assert_ne!(id, ids[1]);
        table.insert(session(4), t0 + Duration::from_secs(6));
        assert_eq!(table.find(&session(4).key), Some(id));
        // Expiry goes from the least recently active: 3 (t=2), 1 (t=5), 4 (t=6).
        assert_eq!(table.next_expiry(), Some(t0 + Duration::from_secs(12)));
        assert!(table.pop_expired(t0 + Duration::from_secs(11)).is_none());
        let order: Vec<u16> =
            std::iter::from_fn(|| table.pop_expired(t0 + Duration::from_secs(16)))
                .map(|s| port(&s))
                .collect();
        assert_eq!(order, [3, 1, 4]);
        assert_eq!(table.len(), 0);
        assert_eq!(table.next_expiry(), None);
    }

    #[test]
    fn removal_from_the_middle_keeps_links() {
        let mut table = SessionTable::new(10, Duration::ZERO);
        let now = Instant::now();
        let ids: Vec<_> = (1..=5).map(|p| table.insert(session(p), now)).collect();
        assert_eq!(port(&table.remove(ids[2]).unwrap()), 3);
        assert!(table.remove(ids[2]).is_none());
        table.touch(ids[0], now);
        let order: Vec<u16> = std::iter::from_fn(|| table.pop_expired(now))
            .map(|s| port(&s))
            .collect();
        assert_eq!(order, [2, 4, 5, 1]);
    }

    #[test]
    fn dropping_a_session_closes_it_for_the_halves() {
        let s = session(1);
        let shared = s.shared.clone();
        assert!(!shared.closed.load(Ordering::Acquire));
        drop(s);
        assert!(shared.closed.load(Ordering::Acquire));
    }
}
