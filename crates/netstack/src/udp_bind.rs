//! UDP ports the stack binds for its own use (the active direction): a
//! caller binds a local port on one or more local addresses and gets a
//! [`DatagramSession`] that sends to and receives from any peer.
//!
//! Datagrams arriving for a bound address go to its session. They are
//! matched before the passive sessions that turn the application's
//! datagrams into offers, so binding an address takes it over from them.
use crate::handoff::{self, InboxReceiver, InboxSender, MailboxSender, PushError};
use futures_util::task::AtomicWaker;
use rivulet_core::{
    addr::Target,
    buf::AllocHint,
    datagram::{Datagram, DatagramSession, RecvDatagrams, SendDatagrams},
    error::{FlowError, FlowErrorKind},
};
use std::{
    collections::HashMap,
    future::Future,
    io,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering::SeqCst},
    },
    task::{Context, Poll},
};

const PENDING: u8 = 0;
const BOUND: u8 = 1;
const IN_USE: u8 = 2;
const NO_PORT: u8 = 3;
const STOPPED: u8 = 4;
const BAD_ADDRESS: u8 = 5;

/// State shared by the loop's binding and the caller's halves.
#[derive(Debug, Default)]
pub(crate) struct BindShared {
    /// One of the constants above.
    result: AtomicU8,
    waker: AtomicWaker,
    id: OnceLock<u64>,
    port: OnceLock<u16>,
    /// Halves still alive; the last one to go unbinds.
    halves: AtomicUsize,
    /// The binding ended on the loop's side (the stack stopped).
    closed: AtomicBool,
    /// The caller gave up before the binding was made.
    cancelled: AtomicBool,
}
impl BindShared {
    fn finish(&self, result: u8) {
        self.result.store(result, SeqCst);
        self.waker.wake();
    }
}

/// What the halves send the loop outside the data.
#[derive(Debug)]
pub(crate) enum BindControl {
    Bind(Box<BindRequest>),
    Unbind(u64),
}

/// A datagram a bound session sends.
#[derive(Debug)]
pub(crate) struct BoundOutgoing {
    pub(crate) id: u64,
    pub(crate) datagram: Datagram,
}

/// A request to bind, answered through its shared state.
#[derive(Debug)]
pub(crate) struct BindRequest {
    locals: Vec<IpAddr>,
    port: u16,
    inbox: Option<InboxSender<Datagram>>,
    shared: Arc<BindShared>,
}
impl Drop for BindRequest {
    /// A request the loop never handled (the stack stopped first) fails.
    fn drop(&mut self) {
        if self.shared.result.load(SeqCst) == PENDING {
            self.shared.finish(STOPPED);
        }
    }
}

/// Loop-side state of one binding.
#[derive(Debug)]
struct Binding {
    locals: Vec<IpAddr>,
    port: u16,
    inbox: InboxSender<Datagram>,
    shared: Arc<BindShared>,
    wake_queued: bool,
}
impl Drop for Binding {
    fn drop(&mut self) {
        self.shared.closed.store(true, SeqCst);
    }
}

/// The bindings of one stack thread.
#[derive(Debug, Default)]
pub(crate) struct BindingTable {
    by_addr: HashMap<SocketAddr, u64>,
    bindings: HashMap<u64, Binding>,
    next_id: u64,
    /// Where the next port search starts, as an offset into the range.
    next_port: u32,
    wakes: Vec<u64>,
}

impl BindingTable {
    pub(crate) fn len(&self) -> usize {
        self.bindings.len()
    }

    /// Binds a request's addresses, picking a port from `ports` when it
    /// asked for none.
    pub(crate) fn bind(&mut self, mut req: BindRequest, ports: (u16, u16)) {
        if req.shared.cancelled.load(SeqCst) {
            return req.shared.finish(STOPPED);
        }
        if req.locals.is_empty() || req.locals.iter().any(|ip| ip.is_unspecified()) {
            return req.shared.finish(BAD_ADDRESS);
        }
        let free = |port: u16| {
            !req.locals
                .iter()
                .any(|&ip| self.by_addr.contains_key(&SocketAddr::new(ip, port)))
        };
        let port = if req.port != 0 {
            if !free(req.port) {
                return req.shared.finish(IN_USE);
            }
            req.port
        } else {
            let (first, last) = ports;
            let span = u32::from(last - first) + 1;
            let found = (0..span)
                .map(|i| first + ((self.next_port % span + i) % span) as u16)
                .find(|&port| free(port));
            let Some(port) = found else {
                return req.shared.finish(NO_PORT);
            };
            self.next_port = u32::from(port - first) + 1;
            port
        };
        self.next_id += 1;
        let id = self.next_id;
        for &ip in &req.locals {
            self.by_addr.insert(SocketAddr::new(ip, port), id);
        }
        let _ = req.shared.id.set(id);
        let _ = req.shared.port.set(port);
        req.shared.finish(BOUND);
        let cancelled = req.shared.cancelled.load(SeqCst);
        self.bindings.insert(
            id,
            Binding {
                locals: std::mem::take(&mut req.locals),
                port,
                inbox: req.inbox.take().expect("taken once"),
                shared: req.shared.clone(),
                wake_queued: false,
            },
        );
        // The caller may have given up while the id was not yet published.
        if cancelled {
            self.unbind(id);
        }
    }

    pub(crate) fn unbind(&mut self, id: u64) {
        if let Some(binding) = self.bindings.remove(&id) {
            for &ip in &binding.locals {
                self.by_addr.remove(&SocketAddr::new(ip, binding.port));
            }
        }
    }

    /// Whether `addr` is bound.
    pub(crate) fn is_bound(&self, addr: &SocketAddr) -> bool {
        self.by_addr.contains_key(addr)
    }

    /// Queues a datagram that arrived for the bound address `local`.
    /// Returns false if the session's queue is full or its receiver gone.
    pub(crate) fn deliver(&mut self, local: &SocketAddr, datagram: Datagram) -> bool {
        let Some(&id) = self.by_addr.get(local) else {
            return false;
        };
        let binding = self.bindings.get_mut(&id).expect("indexed binding");
        if binding.inbox.push(datagram).is_err() {
            return false;
        }
        if !binding.wake_queued {
            binding.wake_queued = true;
            self.wakes.push(id);
        }
        true
    }

    /// The address a datagram from binding `id` to `peer` leaves from: the
    /// bound address of the peer's family.
    pub(crate) fn source(&self, id: u64, peer: &SocketAddr) -> Result<SocketAddr, SourceError> {
        let binding = self.bindings.get(&id).ok_or(SourceError::Stale)?;
        binding
            .locals
            .iter()
            .find(|ip| ip.is_ipv4() == peer.is_ipv4())
            .map(|&ip| SocketAddr::new(ip, binding.port))
            .ok_or(SourceError::Family)
    }

    /// Wakes the sessions that got datagrams in this pass, once each.
    pub(crate) fn wake(&mut self) {
        for id in self.wakes.drain(..) {
            if let Some(binding) = self.bindings.get_mut(&id) {
                binding.wake_queued = false;
                binding.inbox.wake();
            }
        }
    }
}

/// Why a bound session's datagram has no source address.
pub(crate) enum SourceError {
    /// The binding is gone.
    Stale,
    /// No bound address of the peer's family.
    Family,
}

/// Binds UDP ports on a running stack from other threads.
#[derive(Clone, Debug)]
pub(crate) struct UdpBinder {
    pub(crate) control: MailboxSender<BindControl>,
    pub(crate) data: MailboxSender<BoundOutgoing>,
    pub(crate) inbox_capacity: usize,
}

impl UdpBinder {
    /// Starts binding `port` (0 picks a free one) on every address in
    /// `locals`.
    pub(crate) fn bind(&self, locals: &[IpAddr], port: u16) -> UdpBind {
        let shared = Arc::new(BindShared::default());
        let (inbox_tx, inbox_rx) = handoff::inbox(self.inbox_capacity);
        let request = BindRequest {
            locals: locals.to_vec(),
            port,
            inbox: Some(inbox_tx),
            shared: shared.clone(),
        };
        let sent = self.control.try_send(BindControl::Bind(Box::new(request)));
        UdpBind {
            parts: Some(BindParts {
                shared,
                inbox: inbox_rx,
                binder: self.clone(),
            }),
            stopped: sent.is_err(),
        }
    }
}

#[derive(Debug)]
struct BindParts {
    shared: Arc<BindShared>,
    inbox: InboxReceiver<Datagram>,
    binder: UdpBinder,
}

/// A UDP port the stack is binding: resolves with the session, or fails if
/// the address is in use or no port is free (see
/// [`StackHandle::bind_udp`](crate::stack::StackHandle::bind_udp)).
#[derive(Debug)]
#[must_use = "the port is released when this is dropped"]
pub struct UdpBind {
    parts: Option<BindParts>,
    stopped: bool,
}

impl UdpBind {
    fn error(result: u8) -> FlowError {
        let (kind, message) = match result {
            IN_USE => (io::ErrorKind::AddrInUse, "the local address is in use"),
            NO_PORT => (io::ErrorKind::AddrNotAvailable, "no free local port"),
            BAD_ADDRESS => (
                io::ErrorKind::AddrNotAvailable,
                "no usable local address to bind",
            ),
            _ => (io::ErrorKind::NotConnected, "network stack stopped"),
        };
        FlowError::new(FlowErrorKind::Io, io::Error::new(kind, message))
    }
}

impl Future for UdpBind {
    type Output = Result<DatagramSession, FlowError>;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if self.stopped {
            self.parts = None;
            return Poll::Ready(Err(Self::error(STOPPED)));
        }
        let shared = self
            .parts
            .as_ref()
            .expect("polled after completion")
            .shared
            .clone();
        let mut result = shared.result.load(SeqCst);
        if result == PENDING {
            shared.waker.register(cx.waker());
            result = shared.result.load(SeqCst);
        }
        match result {
            PENDING => Poll::Pending,
            BOUND => {
                let parts = self.parts.take().expect("checked above");
                let id = *shared.id.get().expect("set when bound");
                shared.halves.store(2, SeqCst);
                Poll::Ready(Ok(DatagramSession {
                    recv: Box::pin(BoundRecv {
                        id,
                        inbox: parts.inbox,
                        shared: shared.clone(),
                        control: parts.binder.control.clone(),
                    }),
                    send: Box::pin(BoundSend {
                        id,
                        data: parts.binder.data,
                        control: parts.binder.control,
                        shared,
                        pending: None,
                        closed: false,
                    }),
                }))
            }
            other => {
                self.parts = None;
                Poll::Ready(Err(Self::error(other)))
            }
        }
    }
}

impl Drop for UdpBind {
    /// Abandoned before it resolved: release the port if it was bound.
    fn drop(&mut self) {
        let Some(parts) = self.parts.take() else {
            return;
        };
        // Either this sees the id and unbinds, or the loop sees the flag
        // after publishing the id and unbinds itself.
        parts.shared.cancelled.store(true, SeqCst);
        if let Some(&id) = parts.shared.id.get() {
            let _ = parts.binder.control.try_send(BindControl::Unbind(id));
        }
    }
}

/// Unbinds once both halves are gone.
fn release(shared: &BindShared, id: u64, control: &MailboxSender<BindControl>) {
    if shared.halves.fetch_sub(1, SeqCst) == 1 {
        let _ = control.try_send(BindControl::Unbind(id));
    }
}

/// Receive half of a bound session.
#[derive(Debug)]
struct BoundRecv {
    id: u64,
    inbox: InboxReceiver<Datagram>,
    shared: Arc<BindShared>,
    control: MailboxSender<BindControl>,
}
impl RecvDatagrams for BoundRecv {
    /// Datagrams from any peer, each with the peer's address. `None` once
    /// the stack stopped.
    fn poll_recv(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Option<Datagram>>> {
        self.inbox.poll_recv(cx).map(Ok)
    }
    fn set_alloc_hint(self: Pin<&mut Self>, hint: AllocHint) {
        // Received datagrams are the device's buffers.
        let _ = hint;
    }
}
impl Drop for BoundRecv {
    fn drop(&mut self) {
        release(&self.shared, self.id, &self.control);
    }
}

/// Send half of a bound session.
#[derive(Debug)]
struct BoundSend {
    id: u64,
    data: MailboxSender<BoundOutgoing>,
    control: MailboxSender<BindControl>,
    shared: Arc<BindShared>,
    pending: Option<BoundOutgoing>,
    closed: bool,
}
impl BoundSend {
    fn check_open(&self) -> io::Result<()> {
        if self.closed || self.shared.closed.load(SeqCst) {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "UDP session closed",
            ));
        }
        Ok(())
    }
    fn stopped() -> io::Error {
        io::Error::new(io::ErrorKind::NotConnected, "network stack stopped")
    }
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
}
impl SendDatagrams for BoundSend {
    /// Headers go in front of the payload when there is room; otherwise
    /// the payload is copied.
    fn headroom(&self) -> usize {
        40 + 8
    }
    fn tailroom(&self) -> usize {
        0
    }
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check_open()?;
        self.poll_push(cx)
    }
    /// Sends to `datagram.peer`, which must be an address: the stack does
    /// not resolve names. It leaves from the bound address of the peer's
    /// family; a peer of a family that is not bound is dropped and counted.
    fn start_send(mut self: Pin<&mut Self>, datagram: Datagram) -> io::Result<()> {
        self.check_open()?;
        if self.pending.is_some() {
            return Err(io::Error::other("start_send without a ready poll_ready"));
        }
        if let Target::Domain(..) = datagram.peer {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the network stack sends only to addresses",
            ));
        }
        let item = BoundOutgoing {
            id: self.id,
            datagram,
        };
        match self.data.try_send(item) {
            Ok(()) => Ok(()),
            Err(PushError::Full(item)) => {
                self.pending = Some(item);
                Ok(())
            }
            Err(PushError::Closed(_)) => Err(Self::stopped()),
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
impl Drop for BoundSend {
    fn drop(&mut self) {
        release(&self.shared, self.id, &self.control);
    }
}
