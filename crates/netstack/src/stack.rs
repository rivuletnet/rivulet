//! The stack's event loop. Device queues use one thread each. An in-process
//! outbound tunnel can drive the same packet and timer logic in its own
//! async task with [`ChannelStack`].
//!
//! The thread waits on the queue's readiness and on a waker with epoll
//! (Linux), kqueue (Apple platforms) or event objects (Windows), then reads a
//! batch of packets, dispatches them, drains what async tasks handed it, and
//! writes the resulting packets back in a batch. UDP and TCP are handled;
//! ICMP packets are counted and dropped.
//!
//! TCP packets the device refuses (it is full, or the backlog kept for it
//! overflows) are not kept: their connections mark them lost and send them
//! again once the device takes packets, which also slows those connections
//! down. Other packets wait in a bounded backlog.
use crate::{
    channel::{self, ChannelConfig, ChannelPort, ChannelQueue},
    checksum,
    handoff::{self, InboxSender, MailboxReceiver, MailboxSender, PushError},
    poller::{Poller, Waker},
    tcp::{
        ConnId, TcpConfig, TcpConnect, TcpOffer,
        core::{Emitter, TcpCore, TcpDrop},
        halves::TcpDialer,
    },
    udp::{
        Control, FlowKey, Outgoing, Session, SessionId, SessionTable, UdpConfig, UdpOffer, peer_of,
    },
    udp_bind::{BindControl, BindingTable, BoundOutgoing, SourceError, UdpBinder},
    wire::{
        ChecksumMode, IcmpRepr, IpPacket, IpProtocol, IpRepr, ParseError, UdpDatagram, UdpRepr,
        icmpv4, icmpv6, unicast,
    },
};
use rivulet_core::{
    addr::Target,
    buf::{Buf, BufPool},
    component::{BoxFuture, Capabilities, Dialer, UdpSupport},
    datagram::{Datagram, DatagramSession},
    error::{FlowError, FlowErrorKind},
    flow::FlowContext,
    packet::{GsoKind, Offload, OffloadCaps, Packet, PacketQueue},
    stream::Duplex,
};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// Largest IPv4 header plus UDP header the stack prepends.
const IPV4_UDP: usize = 20 + UdpDatagram::HEADER_LEN;
/// IPv6 header plus UDP header.
const IPV6_UDP: usize = 40 + UdpDatagram::HEADER_LEN;

pub use crate::frag::FragmentConfig;

/// Stack settings.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct StackConfig {
    /// UDP sessions.
    pub udp: UdpConfig,
    /// TCP connections.
    pub tcp: TcpConfig,
    /// Verify transport checksums the device did not vouch for.
    pub verify_checksums: bool,
    /// Packets read from or written to the device per call.
    pub batch_size: usize,
    /// Datagrams queued from async tasks towards the loop.
    pub mailbox_capacity: usize,
    /// Packets kept for the device while it is full; older ones are dropped
    /// beyond this.
    pub tx_backlog: usize,
    /// Headroom left in front of the IP header of packets the stack builds,
    /// for the device's own framing.
    pub device_headroom: usize,
    /// ICMP errors the stack sends per second, at most.
    pub icmp_rate: u32,
    /// Broadcast addresses of the device's own subnets. Packets to them are
    /// dropped like other broadcasts.
    pub broadcasts: Vec<Ipv4Addr>,
    /// Limits of IP fragment reassembly.
    pub fragments: crate::frag::FragmentConfig,
    /// How long the loop keeps polling after it last moved packets, before
    /// it sleeps: a reply the engine sends within it is written at once,
    /// without waking the thread (a wakeup costs several microseconds, more
    /// in a virtual machine). Polling that catches nothing backs off (see
    /// `IdleSpin`). Zero never polls. The default is 50 microseconds on
    /// Linux and zero elsewhere (macOS, iOS and Android are battery
    /// devices; Android is not `target_os = "linux"`).
    pub idle_spin: Duration,
    /// Pool for buffers the stack allocates itself (ICMP errors, datagrams
    /// whose headroom was too small).
    pub pool: BufPool,
}
impl Default for StackConfig {
    fn default() -> Self {
        Self {
            udp: UdpConfig::default(),
            tcp: TcpConfig::default(),
            verify_checksums: true,
            batch_size: 64,
            mailbox_capacity: 4096,
            tx_backlog: 4096,
            device_headroom: 0,
            icmp_rate: 1000,
            broadcasts: Vec::new(),
            fragments: crate::frag::FragmentConfig::default(),
            // Battery devices sleep at once (decision of stage 5, round one).
            idle_spin: if cfg!(target_os = "linux") {
                Duration::from_micros(50)
            } else {
                Duration::ZERO
            },
            pool: BufPool::new(16 << 20),
        }
    }
}
impl StackConfig {
    /// Bounds the TCP and UDP queues for a process with a small memory limit.
    pub fn with_compact_memory(mut self) -> Self {
        self.tcp = self
            .tcp
            .with_max_connections(1024)
            .with_send_share_floor(16 << 10)
            .with_recv_buffer(32 << 10, 256 << 10)
            .with_recv_buffer_total(2 << 20)
            .with_recv_gather_buffer(rivulet_core::ios_shape::TCP_GATHER_BUFFER)
            .with_send_buffer(512 << 10)
            .with_send_buffer_total(2 << 20);
        self.udp = self.udp.with_inbox_capacity(64);
        self
    }

    /// A tunnel dialer has a remote TCP peer. Let an active flow borrow
    /// idle capacity for a full flight, keeping the shared budgets,
    /// fair sharing and initial receive window unchanged.
    pub fn with_compact_tunnel_memory(self) -> Self {
        let mut config = self.with_compact_memory();
        config.tcp.recv_buffer_max = config.tcp.recv_buffer_total / 2;
        config.tcp.send_buffer = config.tcp.send_buffer_total * 3 / 4;
        config
    }

    /// Sets the UDP settings.
    pub fn with_udp(mut self, udp: UdpConfig) -> Self {
        self.udp = udp;
        self
    }
    /// Sets the TCP settings.
    pub fn with_tcp(mut self, tcp: TcpConfig) -> Self {
        self.tcp = tcp;
        self
    }
    /// Sets the headroom left in front of built packets for the device.
    pub fn with_device_headroom(mut self, bytes: usize) -> Self {
        self.device_headroom = bytes;
        self
    }
    /// Sets the pool for buffers the stack allocates itself.
    pub fn with_pool(mut self, pool: BufPool) -> Self {
        self.pool = pool;
        self
    }
    /// Sets whether transport checksums are verified.
    pub fn with_verify_checksums(mut self, on: bool) -> Self {
        self.verify_checksums = on;
        self
    }
    /// Sets the device batch size (at least 1).
    pub fn with_batch_size(mut self, n: usize) -> Self {
        self.batch_size = n.max(1);
        self
    }
    /// Sets the broadcast addresses of the device's own subnets.
    pub fn with_broadcasts(mut self, broadcasts: Vec<Ipv4Addr>) -> Self {
        self.broadcasts = broadcasts;
        self
    }
    /// Sets the limits of IP fragment reassembly.
    pub fn with_fragments(mut self, fragments: crate::frag::FragmentConfig) -> Self {
        self.fragments = fragments;
        self
    }
    /// Sets the ICMP error rate limit.
    pub fn with_icmp_rate(mut self, per_second: u32) -> Self {
        self.icmp_rate = per_second;
        self
    }
    /// Sets how long the loop polls after its last packets (see
    /// [`StackConfig::idle_spin`]).
    pub fn with_idle_spin(mut self, spin: Duration) -> Self {
        self.idle_spin = spin;
        self
    }
}

/// Bytes the loop may write to the device in an iteration and still poll
/// afterwards (see [`IdleSpin`]).
const SMALL_WRITE: usize = 2048;

/// Polling after the loop delivered data to the engine, or wrote only a
/// little to the device, so the reply that typically follows needs no
/// wakeup. Only then: a stream the loop only sends in bulk (a download)
/// would keep it polling between the engine's chunks for nothing.
/// Polling that ends without packets makes the next idle periods sleep at once:
/// after `n` misses in a row, the next `2^n` (at most 64) do not poll. A
/// poll that catches packets starts over.
#[derive(Debug)]
pub(crate) struct IdleSpin {
    spin: Duration,
    /// Packets moved so far, to notice new ones.
    seen: u64,
    last_work: Instant,
    /// Whether the latest packets delivered data to the engine.
    armed: bool,
    /// Whether this idle period polled.
    polled: bool,
    misses: u32,
    /// Idle periods left that sleep at once.
    skip: u32,
}
impl IdleSpin {
    pub(crate) fn new(spin: Duration) -> Self {
        Self {
            spin,
            seen: 0,
            last_work: Instant::now(),
            armed: false,
            polled: false,
            misses: 0,
            skip: 0,
        }
    }
    /// With nothing to do: whether to poll again rather than sleep.
    pub(crate) fn keep_polling(&mut self, now: Instant) -> bool {
        if self.spin.is_zero() {
            return false;
        }
        if self.armed && self.skip == 0 && now.saturating_duration_since(self.last_work) < self.spin
        {
            self.polled = true;
            return true;
        }
        // Going to sleep.
        if std::mem::take(&mut self.polled) {
            self.misses = (self.misses + 1).min(6);
            self.skip = 1 << self.misses;
        } else {
            self.skip = self.skip.saturating_sub(1);
        }
        false
    }
    /// After an iteration: `total` packets moved so far, and whether the
    /// iteration delivered data to the engine.
    pub(crate) fn saw(&mut self, total: u64, delivered: bool, now: Instant) {
        if total == self.seen {
            return;
        }
        self.seen = total;
        self.last_work = now;
        self.armed = delivered;
        if std::mem::take(&mut self.polled) {
            self.misses = 0;
        }
    }
}

/// A flow the stack admits.
#[derive(Debug)]
pub enum Offer {
    /// A new UDP session.
    Udp(UdpOffer),
    /// A new TCP connection.
    Tcp(TcpOffer),
    /// A new ICMP echo conversation.
    Echo(crate::udp::EchoOffer),
    /// A new conversation of another IP protocol.
    Ip(crate::udp::IpOffer),
}

/// Receives the flows the stack admits. Called on the stack's thread, so it
/// must not block; typically it hands the offer to an async runtime.
///
/// Closures taking an [`Offer`] implement it.
pub trait OfferSink: Send + 'static {
    /// A new UDP session.
    fn udp(&mut self, offer: UdpOffer);
    /// A new TCP connection.
    fn tcp(&mut self, offer: TcpOffer);
    /// A new ICMP echo conversation. Dropping it refuses it; the default
    /// does.
    fn echo(&mut self, offer: crate::udp::EchoOffer) {
        drop(offer);
    }
    /// A new conversation of another IP protocol. Dropping it refuses it;
    /// the default does.
    fn ip(&mut self, offer: crate::udp::IpOffer) {
        drop(offer);
    }
}
impl<F: FnMut(Offer) + Send + 'static> OfferSink for F {
    fn udp(&mut self, offer: UdpOffer) {
        self(Offer::Udp(offer))
    }
    fn tcp(&mut self, offer: TcpOffer) {
        self(Offer::Tcp(offer))
    }
    fn echo(&mut self, offer: crate::udp::EchoOffer) {
        self(Offer::Echo(offer))
    }
    fn ip(&mut self, offer: crate::udp::IpOffer) {
        self(Offer::Ip(offer))
    }
}

macro_rules! counters {
    ($($(#[$doc:meta])* $name:ident),* $(,)?) => {
        /// A snapshot of the stack's counters.
        #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
        #[non_exhaustive]
        pub struct StackStats {
            $($(#[$doc])* pub $name: u64,)*
        }
        #[derive(Debug, Default)]
        pub(crate) struct Counters {
            $(pub(crate) $name: AtomicU64,)*
        }
        impl Counters {
            pub(crate) fn snapshot(&self) -> StackStats {
                StackStats { $($name: self.$name.load(Ordering::Relaxed),)* }
            }
        }
    };
}
counters! {
    /// Packets read from the device.
    rx_packets,
    /// Packets that failed to parse.
    rx_invalid,
    /// IP fragments received.
    rx_fragments,
    /// Datagrams reassembled from fragments.
    rx_reassembled,
    /// Fragments dropped: malformed, overlapping, over a limit.
    rx_fragments_dropped,
    /// Datagrams whose fragments did not all arrive in time.
    rx_reassembly_timeouts,
    /// Packets dropped because their destination is not a single host:
    /// multicast, broadcast or unspecified.
    rx_not_unicast,
    /// Transport checksums that did not verify.
    rx_bad_checksum,
    /// TCP packets received.
    rx_tcp,
    /// ICMP packets received.
    rx_icmp,
    /// Packets of other IP protocols.
    rx_other,
    /// Conversations of other IP protocols offered to the engine.
    ip_sessions,
    /// Of those, ones the engine refused; their packets are dropped.
    ip_rejected,
    /// Packets of refused conversations (UDP, echo and other IP protocols)
    /// answered without a new offer while the refusal is remembered.
    refused_quiet,
    /// Received datagrams dropped because their session's inbox was full.
    udp_inbox_full,
    /// Received datagrams dropped because their session was being closed by
    /// the engine.
    udp_closing,
    /// UDP sessions created.
    udp_sessions,
    /// Sessions evicted to make room.
    udp_evicted,
    /// Sessions ended by the idle timeout.
    udp_expired,
    /// Sessions the engine rejected, silently dropped ones included.
    udp_rejected,
    /// Of those, rejections with `FlowErrorKind::Dropped`: no ICMP error.
    udp_dropped,
    /// Datagrams sent for a session that no longer exists.
    tx_stale,
    /// Datagrams whose peer cannot be expressed in the session's family.
    tx_unroutable,
    /// Packets larger than the MTU that could not be fragmented.
    tx_too_big,
    /// Packets larger than the MTU sent as fragments.
    tx_fragmented,
    /// Packets written to the device.
    tx_packets,
    /// Packets dropped because the device stayed full.
    tx_dropped,
    /// Device errors other than "would block".
    device_errors,
    /// ICMP errors sent.
    icmp_sent,
    /// ICMP errors suppressed by the rate limit or the destination.
    icmp_suppressed,
    /// TCP connections offered to the engine.
    tcp_connections,
    /// TCP handshakes completed.
    tcp_established,
    /// TCP offers the engine rejected or dropped, silently dropped ones
    /// included.
    tcp_rejected,
    /// Of those, rejections with `FlowErrorKind::Dropped`: no reset, and the
    /// connection's later segments are swallowed for a while.
    tcp_dropped,
    /// Segments swallowed for connections the engine dropped silently.
    tcp_dropped_segments,
    /// Offers the engine did not answer in time, reset by the stack.
    tcp_offer_timeouts,
    /// Connections the stack opened itself (`StackHandle::connect_tcp`).
    tcp_active_opens,
    /// Of those, ones that failed before the handshake completed: refused,
    /// unreachable, timed out, or no free local port.
    tcp_connect_failures,
    /// Handshakes where both sides sent a SYN at once.
    tcp_simultaneous_opens,
    /// ICMP errors that ended a connection the stack was opening.
    tcp_icmp_errors,
    /// SYNs refused because the connection table was full.
    tcp_table_full,
    /// Repeated SYNs for a connection already offered or being opened.
    tcp_dup_syn,
    /// SYNs that reopened a connection in `TIME-WAIT`.
    tcp_time_wait_reuse,
    /// Segments for no connection, answered with a reset.
    tcp_no_connection,
    /// Resets sent.
    tcp_rst_sent,
    /// Resets received that ended a connection.
    tcp_rst_received,
    /// Acknowledgments sent instead of acting on an in-window reset or a
    /// SYN in a synchronized state (RFC 5961).
    tcp_challenge_acks,
    /// Segments with data outside the receive window.
    tcp_out_of_window,
    /// Segments whose data was entirely received before.
    tcp_dup_segments,
    /// Segments dropped by timestamp checks (PAWS).
    tcp_paws_dropped,
    /// Segments acknowledging data never sent, or far too old.
    tcp_bad_ack,
    /// Segments that make no sense in their connection's state.
    tcp_unexpected,
    /// Segments whose data reached past the advertised window and was cut.
    tcp_window_trimmed,
    /// Segments queued out of order.
    tcp_ooo_segments,
    /// Out-of-order segments dropped because the queue was full.
    tcp_ooo_dropped,
    /// Received data discarded because the engine stopped reading.
    tcp_rx_discarded,
    /// Segments retransmitted.
    tcp_retransmits,
    /// Loss recoveries started (duplicate acknowledgments, SACK or a
    /// refused packet).
    tcp_fast_recoveries,
    /// Retransmission timeouts.
    tcp_rto_timeouts,
    /// Packets the device refused, marked lost.
    tcp_local_losses,
    /// Window updates sent after the engine read.
    tcp_window_updates,
    /// Zero-window probes sent.
    tcp_window_probes,
    /// Keepalive probes sent.
    tcp_keepalive_probes,
    /// Connections ended because the application stopped answering.
    tcp_timeouts,
    /// Connections aborted by the engine.
    tcp_aborted,
    /// Data from the engine for connections that no longer exist.
    tcp_stale,
    /// ICMP echo conversations offered to the engine.
    echo_sessions,
    /// Echo conversations the engine refused.
    echo_rejected,
    /// Echo requests dropped because their conversation's inbox was full.
    echo_inbox_full,
    /// Echo conversations ended by the idle timeout.
    echo_expired,
    /// Echo replies sent to applications.
    echo_replies,
    /// UDP ports bound with `StackHandle::bind_udp`.
    udp_bindings,
    /// Datagrams for a bound port dropped because its session's queue was
    /// full or its receiver gone.
    udp_bound_dropped,
}
impl Counters {
    pub(crate) fn bump(counter: &AtomicU64) {
        counter.fetch_add(1, Ordering::Relaxed);
    }
}

/// A running stack. Dropping it stops the thread.
#[derive(Debug)]
pub struct Stack<Q: PacketQueue> {
    thread: Option<JoinHandle<Q>>,
    stop: Arc<AtomicBool>,
    waker: Arc<Waker>,
    counters: Arc<Counters>,
    handle: StackHandle,
    requests: Arc<Requests<Q>>,
}

/// The transport protocol of a [`FlowTuple`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Ord, PartialOrd)]
pub enum FlowProtocol {
    /// A TCP connection.
    Tcp,
    /// A UDP session.
    Udp,
}

/// One connection or UDP session of a running stack, by the addresses of
/// the packets it receives: `source` sends them to `destination`. For a
/// flow an application opened through the device, `source` is the
/// application's address.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Ord, PartialOrd)]
pub struct FlowTuple {
    /// TCP or UDP.
    pub protocol: FlowProtocol,
    /// Where the flow's incoming packets come from.
    pub source: SocketAddr,
    /// Where they go.
    pub destination: SocketAddr,
}

/// Requests from the owner of a [`Stack`] that the loop answers.
enum Request<Q> {
    Replace(Q, mpsc::SyncSender<Q>),
    Flows(mpsc::SyncSender<Vec<FlowTuple>>),
    ForgetRefused,
}

/// Pending [`Request`]s, with a flag the loop checks without locking.
struct Requests<Q> {
    pending: AtomicBool,
    list: Mutex<Vec<Request<Q>>>,
}
impl<Q> Default for Requests<Q> {
    fn default() -> Self {
        Self {
            pending: AtomicBool::new(false),
            list: Mutex::new(Vec::new()),
        }
    }
}
impl<Q> Requests<Q> {
    fn push(&self, request: Request<Q>) {
        self.list
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(request);
        self.pending.store(true, Ordering::Release);
    }
    fn take(&self) -> Vec<Request<Q>> {
        if !self.pending.swap(false, Ordering::AcqRel) {
            return Vec::new();
        }
        std::mem::take(&mut *self.list.lock().unwrap_or_else(PoisonError::into_inner))
    }
}
impl<Q> std::fmt::Debug for Requests<Q> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Requests")
            .field("pending", &self.pending.load(Ordering::Relaxed))
            .finish()
    }
}

/// Longest the owner of a stack waits for its loop to answer a request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

impl<Q: PacketQueue> Stack<Q> {
    /// Starts a stack thread on `queue`, handing new flows to `sink`.
    pub fn spawn<S: OfferSink>(queue: Q, sink: S, config: StackConfig) -> io::Result<Self> {
        let (poller, waker) = Poller::new()?;
        let counters = Arc::new(Counters::default());
        let stop = Arc::new(AtomicBool::new(false));
        let requests: Arc<Requests<Q>> = Arc::default();
        let worker = Worker::new(queue, sink, config, waker.clone(), counters.clone());
        let handle = worker.handle();
        let thread_stop = stop.clone();
        let thread_requests = requests.clone();
        let thread = thread::Builder::new()
            .name("rivulet-netstack".into())
            .spawn(move || worker.run(poller, &thread_stop, &thread_requests))?;
        Ok(Self {
            thread: Some(thread),
            stop,
            waker,
            counters,
            handle,
            requests,
        })
    }
    /// Moves the running stack onto another queue of the same device and
    /// returns the one it used, while every connection and session goes
    /// on. The new queue must have the same MTU and offload capabilities.
    /// For a takeover by another process, a queue can, for example, pass
    /// some packets on instead of handling them, or take packets from
    /// somewhere other than the device. Blocks until the loop has switched.
    pub fn replace_queue(&self, queue: Q) -> io::Result<Q> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.requests.push(Request::Replace(queue, tx));
        self.ask(rx)
    }
    /// The connections and UDP sessions in the stack's tables, in no
    /// particular order. Blocks until the loop answers.
    pub fn flows(&self) -> io::Result<Vec<FlowTuple>> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.requests.push(Request::Flows(tx));
        self.ask(rx)
    }
    /// Ends the quiet periods of what the engine refused: connections it
    /// dropped silently (their SYN retries were swallowed for
    /// [`TcpConfig::drop_hold`](crate::tcp::TcpConfig::drop_hold)) and
    /// refused UDP, echo and other IP protocol conversations. Their next packet
    /// is offered again, so a changed rule takes effect at once. Does not
    /// wait for the loop.
    pub fn forget_refused(&self) {
        self.requests.push(Request::ForgetRefused);
        let _ = self.waker.wake();
    }
    fn ask<T>(&self, rx: mpsc::Receiver<T>) -> io::Result<T> {
        self.waker.wake()?;
        rx.recv_timeout(REQUEST_TIMEOUT).map_err(|e| match e {
            mpsc::RecvTimeoutError::Timeout => {
                io::Error::new(io::ErrorKind::TimedOut, "the network stack did not answer")
            }
            mpsc::RecvTimeoutError::Disconnected => io::Error::other("the network stack stopped"),
        })
    }
    /// A handle for opening TCP connections and binding UDP ports on this
    /// stack. It can be cloned and used from any thread; once the stack
    /// stops, what it starts fails.
    pub fn handle(&self) -> StackHandle {
        self.handle.clone()
    }
    /// Current counters.
    pub fn stats(&self) -> StackStats {
        self.counters.snapshot()
    }
    /// Stops the thread and returns the queue, so it can be handed to a new
    /// stack without closing the device. Sessions end.
    pub fn stop(mut self) -> io::Result<Q> {
        self.signal_stop();
        let thread = self.thread.take().expect("joined once");
        thread
            .join()
            .map_err(|_| io::Error::other("network stack thread panicked"))
    }
    fn signal_stop(&self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.waker.wake();
    }
}
impl<Q: PacketQueue> Drop for Stack<Q> {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            self.signal_stop();
            let _ = thread.join();
        }
    }
}

/// What a TCP packet in the transmit queue carries, so a packet the device
/// refuses can be marked lost.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TxTag {
    pub(crate) conn: ConnId,
    pub(crate) start: u64,
    pub(crate) end: u64,
}

/// Packets waiting for the device, with their tags.
#[derive(Debug, Default)]
pub(crate) struct TxQueue {
    packets: Vec<Packet>,
    tags: Vec<Option<TxTag>>,
}
impl TxQueue {
    fn with_capacity(n: usize) -> Self {
        Self {
            packets: Vec::with_capacity(n),
            tags: Vec::with_capacity(n),
        }
    }
    pub(crate) fn push(&mut self, packet: Packet, tag: Option<TxTag>) {
        self.packets.push(packet);
        self.tags.push(tag);
    }
    pub(crate) fn len(&self) -> usize {
        self.packets.len()
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.packets.is_empty()
    }
    /// Takes the packets out, for tests that play the device.
    #[cfg(test)]
    pub(crate) fn take(&mut self) -> Vec<Packet> {
        self.tags.clear();
        std::mem::take(&mut self.packets)
    }
}

/// A simple token bucket for ICMP errors.
#[derive(Debug)]
struct RateLimit {
    rate: u32,
    tokens: f64,
    last: Instant,
}
impl RateLimit {
    fn new(rate: u32) -> Self {
        Self {
            rate,
            tokens: f64::from(rate),
            last: Instant::now(),
        }
    }
    fn take(&mut self, now: Instant) -> bool {
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        self.last = now;
        let rate = f64::from(self.rate);
        self.tokens = (self.tokens + elapsed * rate).min(rate);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

/// Which destination unreachable an ICMP error reports.
#[derive(Clone, Copy, Debug)]
enum Unreachable {
    /// Nothing listens: a refused UDP session.
    Port,
    /// Not allowed: a refused echo conversation.
    Prohibited,
}

/// The facts about a received UDP packet, taken before its buffer is reused
/// for the payload.
struct UdpFacts {
    key: FlowKey,
    payload_start: usize,
    payload_len: usize,
}

/// Why a UDP packet was dropped before dispatch.
enum UdpDrop {
    Invalid,
    BadChecksum,
}

/// An outbound stack for an in-process IP tunnel. The tunnel and the
/// stack can share a task, without a device poller or a thread per session.
pub struct ChannelStack {
    worker: Box<Worker<ChannelQueue, fn(Offer)>>,
    wake: Arc<futures_util::task::AtomicWaker>,
}

impl std::fmt::Debug for ChannelStack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChannelStack")
            .field("mtu", &self.worker.mtu)
            .finish_non_exhaustive()
    }
}

impl ChannelStack {
    /// Creates a dial-only stack and the tunnel end of its bounded queue.
    pub fn new(channel: ChannelConfig, config: StackConfig) -> (Self, ChannelPort) {
        let wake = Arc::new(futures_util::task::AtomicWaker::new());
        let (queue, port) = channel::for_task(channel, wake.clone());
        let worker = Worker::new(
            queue,
            drop::<Offer> as fn(Offer),
            config,
            wake.clone(),
            Arc::default(),
        );
        (
            Self {
                worker: Box::new(worker),
                wake,
            },
            port,
        )
    }

    /// Opens flows through this stack.
    pub fn handle(&self) -> StackHandle {
        self.worker.handle()
    }

    /// Drives packets, flow mailboxes and retransmission timers until dropped.
    /// The caller provides the runtime's monotonic sleep-until operation.
    pub async fn run<F: Future<Output = ()>>(mut self, sleep_until: impl Fn(Instant) -> F) {
        use std::{future::poll_fn, pin::pin, task::Poll};
        let mut deadline = None;
        let mut timer = pin!(None::<F>);
        poll_fn(|cx| {
            // Register first. A concurrent arrival either participates in this
            // turn or schedules another one, even if it races the last drain.
            self.wake.register(cx.waker());
            let w = &mut self.worker;
            let now = Instant::now();
            if w.tx_full && !w.queue.blocked() {
                w.tx_full = false;
            }
            let pending = w.receive(now);
            let (mail, _, _) = w.step(now);
            if pending || mail || (w.tcp.has_ready() && !w.tx_full) {
                cx.waker().wake_by_ref();
            } else {
                let next = w.deadline(None);
                if deadline != next {
                    deadline = next;
                    timer.set(next.map(&sleep_until));
                }
                if let Some(sleep) = timer.as_mut().as_pin_mut()
                    && sleep.poll(cx).is_ready()
                {
                    timer.set(None);
                    deadline = None;
                    cx.waker().wake_by_ref();
                }
            }
            Poll::<()>::Pending
        })
        .await;
    }
}

struct Worker<Q, S> {
    queue: Q,
    sink: S,
    config: StackConfig,
    caps: OffloadCaps,
    mtu: usize,
    counters: Arc<Counters>,
    table: SessionTable,
    data_tx: MailboxSender<Outgoing>,
    data_rx: MailboxReceiver<Outgoing>,
    control_tx: MailboxSender<Control>,
    control_rx: MailboxReceiver<Control>,
    rx: Vec<Packet>,
    tx: TxQueue,
    tcp: TcpCore,
    bindings: BindingTable,
    /// Echo identifiers the stack's own callers ping from
    /// ([`StackHandle::bind_echo`]), keyed like UDP bindings with the
    /// identifier as the port.
    echo_bindings: BindingTable,
    echo_bind_control_tx: MailboxSender<BindControl>,
    echo_bind_control_rx: MailboxReceiver<BindControl>,
    echo_bind_data_tx: MailboxSender<BoundOutgoing>,
    echo_bind_data_rx: MailboxReceiver<BoundOutgoing>,
    bind_control_tx: MailboxSender<BindControl>,
    bind_control_rx: MailboxReceiver<BindControl>,
    bind_data_tx: MailboxSender<BoundOutgoing>,
    bind_data_rx: MailboxReceiver<BoundOutgoing>,
    /// The device refused packets; data waits until it is writable again.
    tx_full: bool,
    /// Bytes the latest flush wrote to the device.
    tx_sent: usize,
    wakes: Vec<SessionId>,
    ident: u16,
    icmp: RateLimit,
    frags: crate::frag::Reassembler,
    /// UDP conversations the engine's routing refused, answered alike for a
    /// while.
    udp_refused: crate::udp::Refused,
    /// Echo conversations, keyed like UDP sessions with the identifier as
    /// the source port and port 0 at the destination.
    echo: SessionTable,
    echo_data_tx: MailboxSender<Outgoing>,
    echo_data_rx: MailboxReceiver<Outgoing>,
    echo_control_tx: MailboxSender<Control>,
    echo_control_rx: MailboxReceiver<Control>,
    /// Echo conversations the engine refused, answered alike for a while.
    echo_refused: crate::udp::Refused,
    /// Conversations of other IP protocols, keyed with the protocol number
    /// as both ports.
    raw: SessionTable,
    /// Conversations of other IP protocols the engine refused, dropped
    /// quietly for a while.
    raw_refused: crate::udp::Refused,
    raw_data_tx: MailboxSender<Outgoing>,
    raw_data_rx: MailboxReceiver<Outgoing>,
    raw_control_tx: MailboxSender<Control>,
    raw_control_rx: MailboxReceiver<Control>,
    /// Identification of the next IPv6 datagram the stack fragments.
    frag_ident: u32,
}

impl<Q: PacketQueue, S: OfferSink> Worker<Q, S> {
    fn new(
        queue: Q,
        sink: S,
        config: StackConfig,
        waker: Arc<dyn handoff::LoopWake>,
        counters: Arc<Counters>,
    ) -> Self {
        let (data_tx, data_rx) = handoff::mailbox(config.mailbox_capacity, waker.clone());
        let (control_tx, control_rx) = handoff::mailbox_unbounded(waker.clone());
        let (bind_control_tx, bind_control_rx) = handoff::mailbox_unbounded(waker.clone());
        let (echo_bind_control_tx, echo_bind_control_rx) =
            handoff::mailbox_unbounded(waker.clone());
        let (echo_bind_data_tx, echo_bind_data_rx) =
            handoff::mailbox(config.mailbox_capacity, waker.clone());
        let (bind_data_tx, bind_data_rx) = handoff::mailbox(config.mailbox_capacity, waker.clone());
        let (echo_data_tx, echo_data_rx) = handoff::mailbox(config.mailbox_capacity, waker.clone());
        let (echo_control_tx, echo_control_rx) = handoff::mailbox_unbounded(waker.clone());
        let (raw_data_tx, raw_data_rx) = handoff::mailbox(config.mailbox_capacity, waker.clone());
        let (raw_control_tx, raw_control_rx) = handoff::mailbox_unbounded(waker.clone());
        let emitter = Emitter::new(
            config.pool.clone(),
            config.device_headroom,
            queue.offload(),
            queue.mtu(),
        );
        let tcp = TcpCore::new(
            config.tcp.clone(),
            emitter,
            counters.clone(),
            waker,
            config.mailbox_capacity,
        );
        Self {
            caps: queue.offload(),
            mtu: queue.mtu(),
            table: SessionTable::new(config.udp.max_sessions, config.udp.idle_timeout),
            rx: Vec::with_capacity(config.batch_size),
            tx: TxQueue::with_capacity(config.batch_size),
            tcp,
            bindings: BindingTable::default(),
            echo_bindings: BindingTable::default(),
            echo_bind_control_tx,
            echo_bind_control_rx,
            echo_bind_data_tx,
            echo_bind_data_rx,
            bind_control_tx,
            bind_control_rx,
            bind_data_tx,
            bind_data_rx,
            tx_full: false,
            tx_sent: 0,
            icmp: RateLimit::new(config.icmp_rate),
            frags: crate::frag::Reassembler::new(config.fragments),
            echo: SessionTable::new(config.udp.max_sessions, config.udp.idle_timeout),
            echo_data_tx,
            echo_data_rx,
            echo_control_tx,
            echo_control_rx,
            udp_refused: crate::udp::Refused::new(config.tcp.drop_hold, config.udp.max_sessions),
            echo_refused: crate::udp::Refused::new(config.tcp.drop_hold, config.udp.max_sessions),
            raw: SessionTable::new(config.udp.max_sessions, config.udp.idle_timeout),
            raw_refused: crate::udp::Refused::new(config.tcp.drop_hold, config.udp.max_sessions),
            raw_data_tx,
            raw_data_rx,
            raw_control_tx,
            raw_control_rx,
            frag_ident: 0,
            queue,
            sink,
            config,
            counters,
            data_tx,
            data_rx,
            control_tx,
            control_rx,
            wakes: Vec::new(),
            ident: 0,
        }
    }

    fn handle(&self) -> StackHandle {
        StackHandle {
            tcp: self.tcp.dialer(),
            udp: UdpBinder {
                control: self.bind_control_tx.clone(),
                data: self.bind_data_tx.clone(),
                inbox_capacity: self.config.udp.inbox_capacity,
            },
            echo: UdpBinder {
                control: self.echo_bind_control_tx.clone(),
                data: self.echo_bind_data_tx.clone(),
                inbox_capacity: self.config.udp.inbox_capacity,
            },
        }
    }

    fn run(mut self, mut poller: Poller, stop: &AtomicBool, requests: &Requests<Q>) -> Q {
        if poller.watch(self.queue.readiness()).is_err() {
            Counters::bump(&self.counters.device_errors);
            return self.queue;
        }
        // Edge-triggered readiness: try once, then rely on events.
        let mut rx_ready = true;
        let mut more_mail = false;
        // Set while the device paces writes: its writability will not signal
        // when sending can resume, so the loop wakes on this deadline too.
        let mut tx_retry: Option<Instant> = None;
        let mut spin = IdleSpin::new(self.config.idle_spin);
        while !stop.load(Ordering::Acquire) {
            let busy = rx_ready || more_mail || (self.tcp.has_ready() && !self.tx_full);
            let timeout = if busy || spin.keep_polling(Instant::now()) {
                Some(Duration::ZERO)
            } else {
                self.deadline(tx_retry)
                    .map(|at| at.saturating_duration_since(Instant::now()))
            };
            let ready = match poller.wait(timeout) {
                Ok(ready) => ready,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    Counters::bump(&self.counters.device_errors);
                    break;
                }
            };
            rx_ready |= ready.readable;
            if ready.writable {
                tx_retry = None;
                self.tx_full = false;
            }
            for request in requests.take() {
                match request {
                    Request::Replace(queue, back) => {
                        poller.unwatch();
                        let old = std::mem::replace(&mut self.queue, queue);
                        if poller.watch(self.queue.readiness()).is_err() {
                            Counters::bump(&self.counters.device_errors);
                        }
                        // Edge-triggered: the new queue may hold packets already.
                        rx_ready = true;
                        tx_retry = None;
                        self.tx_full = false;
                        let _ = back.send(old);
                    }
                    Request::Flows(back) => {
                        let _ = back.send(self.flow_tuples());
                    }
                    Request::ForgetRefused => self.forget_refused(),
                }
            }
            let now = Instant::now();
            if tx_retry.is_some_and(|at| at <= now) {
                tx_retry = None;
                self.tx_full = false;
            }
            if rx_ready {
                rx_ready = self.receive(now);
            }
            let (more, delivered, retry) = self.step(now);
            more_mail = more;
            tx_retry = retry.or(tx_retry);
            spin.saw(
                self.counters.rx_packets.load(Ordering::Relaxed)
                    + self.counters.tx_packets.load(Ordering::Relaxed),
                delivered,
                now,
            );
        }
        poller.unwatch();
        self.queue
    }

    fn deadline(&mut self, tx_retry: Option<Instant>) -> Option<Instant> {
        [
            self.table.next_expiry(),
            self.echo.next_expiry(),
            self.raw.next_expiry(),
            self.udp_refused.next_expiry(),
            self.echo_refused.next_expiry(),
            self.raw_refused.next_expiry(),
            tx_retry,
            self.tcp.next_deadline(),
            self.frags.next_expiry(),
        ]
        .into_iter()
        .flatten()
        .min()
    }

    // One bounded turn shared by the device thread and in-memory tunnels.
    fn step(&mut self, now: Instant) -> (bool, bool, Option<Instant>) {
        self.drain_control(now);
        let mut more_mail = self.drain_data(now);
        more_mail |= self.drain_echo(now);
        more_mail |= self.drain_raw(now);
        more_mail |= self.drain_bindings();
        more_mail |= self.drain_echo_bindings();
        let budget = self.config.batch_size * 4;
        more_mail |= self.tcp.drain(now, &mut self.tx, budget);
        self.tcp.on_timers(now, &mut self.tx);
        self.tcp.output(now, &mut self.tx, budget, self.tx_full);
        let retry = self.flush(now);
        // Data for the engine, or a little for the application (a
        // reply, in an exchange of small messages): more may follow soon.
        let delivered =
            self.wake_inboxes() | self.tcp.wake() | (1..=SMALL_WRITE).contains(&self.tx_sent);
        while let Some(session) = self.table.pop_expired(now) {
            Counters::bump(&self.counters.udp_expired);
            drop(session);
        }
        while let Some(session) = self.echo.pop_expired(now) {
            Counters::bump(&self.counters.echo_expired);
            drop(session);
        }
        while let Some(session) = self.raw.pop_expired(now) {
            drop(session);
        }
        self.udp_refused.expire(now);
        self.echo_refused.expire(now);
        self.raw_refused.expire(now);
        let expired = self.frags.expire(now) as u64;
        if expired > 0 {
            self.counters
                .rx_reassembly_timeouts
                .fetch_add(expired, Ordering::Relaxed);
        }
        (more_mail, delivered, retry)
    }

    fn forget_refused(&mut self) {
        self.tcp.forget_dropped();
        self.udp_refused.clear();
        self.echo_refused.clear();
        self.raw_refused.clear();
    }

    fn flow_tuples(&self) -> Vec<FlowTuple> {
        let tcp = self.tcp.keys().map(|key| FlowTuple {
            protocol: FlowProtocol::Tcp,
            source: key.remote,
            destination: key.local,
        });
        let udp = self.table.keys().map(|key| FlowTuple {
            protocol: FlowProtocol::Udp,
            source: key.src,
            destination: key.dst,
        });
        tcp.chain(udp).collect()
    }

    /// Reads up to a fixed number of batches. Returns whether the device may
    /// still have packets.
    fn receive(&mut self, now: Instant) -> bool {
        const ROUNDS: usize = 4;
        for _ in 0..ROUNDS {
            let mut batch = std::mem::take(&mut self.rx);
            let result = self.queue.try_recv(&mut batch, self.config.batch_size);
            if let Err(e) = result {
                if e.kind() != io::ErrorKind::WouldBlock {
                    Counters::bump(&self.counters.device_errors);
                }
                self.rx = batch;
                return false;
            }
            self.counters
                .rx_packets
                .fetch_add(batch.len() as u64, Ordering::Relaxed);
            for packet in batch.drain(..) {
                self.on_packet(packet, now);
            }
            // A short batch usually means the queue is empty, but only
            // "would block" confirms it under edge-triggered readiness, so
            // the next round reads again.
            self.rx = batch;
        }
        true
    }

    fn on_packet(&mut self, mut packet: Packet, now: Instant) {
        let mut reassembled = false;
        let protocol = loop {
            match IpPacket::parse(packet.buf.as_slice()) {
                // Multicast and broadcast mean the local network. A session has
                // one peer, so answers from the hosts there could not come back
                // even if it went out directly, and a proxy must not get it.
                Ok(ip)
                    if !unicast(ip.dst())
                        || matches!(ip.dst(), IpAddr::V4(a) if self.config.broadcasts.contains(&a)) =>
                {
                    Counters::bump(&self.counters.rx_not_unicast);
                    return;
                }
                Ok(ip) => break ip.protocol(),
                // Nobody fragments a fragment, and one could hold thousands,
                // each within the one before.
                Err(ParseError::Fragment) if reassembled => {
                    Counters::bump(&self.counters.rx_fragments_dropped);
                    return;
                }
                Err(ParseError::Fragment) => {
                    Counters::bump(&self.counters.rx_fragments);
                    let headroom = packet.buf.headroom();
                    match self
                        .frags
                        .push(packet.buf.as_slice(), now, &self.config.pool, headroom)
                    {
                        crate::frag::Pushed::Kept => return,
                        crate::frag::Pushed::Dropped => {
                            Counters::bump(&self.counters.rx_fragments_dropped);
                            return;
                        }
                        crate::frag::Pushed::Complete(buf) => {
                            Counters::bump(&self.counters.rx_reassembled);
                            packet = Packet::new(buf, Offload::none());
                            reassembled = true;
                        }
                    }
                }
                Err(_) => {
                    Counters::bump(&self.counters.rx_invalid);
                    return;
                }
            }
        };
        match protocol {
            IpProtocol::UDP => self.on_udp(packet, now),
            IpProtocol::TCP => self.on_tcp(packet, now),
            IpProtocol::ICMP | IpProtocol::ICMPV6 => {
                Counters::bump(&self.counters.rx_icmp);
                if !self.on_echo_request(&packet, now) {
                    // Errors about connections the stack is opening end them.
                    self.tcp.on_icmp(&packet);
                }
            }
            other => {
                Counters::bump(&self.counters.rx_other);
                self.on_other(&packet, other, now);
            }
        }
    }

    /// A packet of another IP protocol: offered to the engine as a
    /// conversation per source, destination and protocol.
    fn on_other(&mut self, packet: &Packet, protocol: IpProtocol, now: Instant) {
        let Ok(ip) = IpPacket::parse(packet.buf.as_slice()) else {
            return;
        };
        let key = FlowKey {
            src: SocketAddr::new(ip.src(), u16::from(protocol.0)),
            dst: SocketAddr::new(ip.dst(), u16::from(protocol.0)),
        };
        if self.raw.find(&key).is_none() && self.raw_refused.get(&key, now).is_some() {
            Counters::bump(&self.counters.refused_quiet);
            return;
        }
        let existing = match self.raw.find(&key) {
            Some(id) => {
                let session = self.raw.get_mut(id).expect("just found");
                if !session.receiver_gone() {
                    Some(id)
                } else if !session.accepted() {
                    return;
                } else {
                    self.raw.remove(id);
                    None
                }
            }
            None => None,
        };
        let (id, offer) = match existing {
            Some(id) => (id, None),
            None => {
                if let Some(evicted) = self.raw.make_room() {
                    drop(evicted);
                }
                let id = self.raw.next_id();
                let (inbox_tx, inbox_rx): (InboxSender<Datagram>, _) =
                    handoff::inbox(self.config.udp.inbox_capacity);
                let (session, shared) = Session::new(key, inbox_tx, Box::new([]));
                let headroom = 40 + self.config.device_headroom;
                let offer = UdpOffer::new(
                    key,
                    id,
                    inbox_rx,
                    self.raw_data_tx.clone(),
                    self.raw_control_tx.clone(),
                    shared,
                    headroom,
                );
                let inserted = self.raw.insert(session, now);
                debug_assert_eq!(inserted, id);
                Counters::bump(&self.counters.ip_sessions);
                (id, Some(crate::udp::IpOffer::new(offer)))
            }
        };
        let body = ip.payload();
        let mut payload = self.config.pool.allocate(0, body.len(), 0);
        payload.append(body);
        let session = self.raw.get_mut(id).expect("just found or created");
        let _ = session.inbox.push(Datagram {
            peer: Target::Socket(SocketAddr::new(key.dst.ip(), 0)),
            payload,
        });
        session.inbox.wake();
        self.raw.touch(id, now);
        if let Some(offer) = offer {
            self.sink.ip(offer);
        }
    }

    /// Answers conversations of other IP protocols and writes what the
    /// engine sends. Returns whether the budget ran out with more queued.
    fn drain_raw(&mut self, now: Instant) -> bool {
        if !self.raw_control_rx.pending() && !self.raw_data_rx.pending() {
            return false;
        }
        self.raw_control_rx.begin_drain();
        while let Some(control) = self.raw_control_rx.try_recv() {
            match control {
                Control::Accepted(_) => {}
                Control::Ended(id) => self.raw.end(id),
                Control::Rejected(id, kind) | Control::Refused(id, kind) => {
                    if let Some(session) = self.raw.remove(id) {
                        Counters::bump(&self.counters.ip_rejected);
                        self.raw_refused.insert(session.key, kind, now);
                    }
                }
            }
        }
        let budget = self.config.batch_size * 4;
        self.raw_data_rx.begin_drain();
        let mut n = 0;
        while n < budget {
            let Some(Outgoing { id, datagram }) = self.raw_data_rx.try_recv() else {
                break;
            };
            n += 1;
            let Some(session) = self.raw.get_mut(id) else {
                Counters::bump(&self.counters.tx_stale);
                continue;
            };
            let key = session.key;
            self.raw.touch(id, now);
            let protocol = IpProtocol(key.dst.port() as u8);
            let (client, server) = (key.src.ip(), key.dst.ip());
            let header = if client.is_ipv4() { 20 } else { 40 };
            let too_big = header + datagram.payload.as_slice().len() > self.mtu;
            let mut buf = self.with_headroom(datagram.payload, header);
            let mut ip = IpRepr::new(server, client);
            ip.ident = self.next_ident();
            match ip.emit_raw(protocol, &mut buf) {
                Ok(()) if too_big => self.push_fragmented(&buf),
                Ok(()) => self.tx.push(Packet::new(buf, Offload::none()), None),
                Err(_) => Counters::bump(&self.counters.tx_unroutable),
            }
        }
        self.raw_data_rx.release_blocked();
        if n < budget {
            self.raw.remove_ended();
        }
        n == budget
    }

    /// Handles an echo request, returning `false` for any other ICMP message.
    fn on_echo_request(&mut self, packet: &Packet, now: Instant) -> bool {
        let Ok(ip) = IpPacket::parse(packet.buf.as_slice()) else {
            return false;
        };
        let Ok(icmp) = crate::wire::IcmpPacket::parse(ip.payload()) else {
            return false;
        };
        let v6 = ip.src().is_ipv6();
        let request = if v6 {
            icmpv6::ECHO_REQUEST
        } else {
            icmpv4::ECHO_REQUEST
        };
        let reply = if v6 {
            icmpv6::ECHO_REPLY
        } else {
            icmpv4::ECHO_REPLY
        };
        if icmp.kind() == reply && icmp.code() == 0 {
            // A reply to one of the stack's own pings.
            let local = SocketAddr::new(ip.dst(), icmp.echo_ident());
            if !self.echo_bindings.is_bound(&local) {
                return false;
            }
            let start = ip.transport_offset() + 6;
            let mut payload = self.config.pool.allocate(0, ip.len() - start, 0);
            payload.append(&packet.buf.as_slice()[start..ip.len()]);
            let datagram = Datagram {
                peer: Target::Socket(SocketAddr::new(ip.src(), 0)),
                payload,
            };
            if !self.echo_bindings.deliver(&local, datagram) {
                Counters::bump(&self.counters.udp_bound_dropped);
            }
            return true;
        }
        if icmp.kind() != request || icmp.code() != 0 {
            return false;
        }
        if self.config.verify_checksums {
            let mut sum = if v6 {
                checksum::pseudo_header(ip.src(), ip.dst(), 58, ip.payload().len() as u32)
            } else {
                checksum::Checksum::new()
            };
            sum.add(ip.payload());
            if sum.fold() != 0xffff {
                Counters::bump(&self.counters.rx_bad_checksum);
                return true;
            }
        }
        let key = FlowKey {
            src: SocketAddr::new(ip.src(), icmp.echo_ident()),
            dst: SocketAddr::new(ip.dst(), 0),
        };
        let data_start = ip.transport_offset() + 6;
        let data_end = ip.len();
        let invoking_len = if v6 { 1280 - 48 } else { 576 - 28 };
        if self.echo.find(&key).is_none()
            && let Some(kind) = self.echo_refused.get(&key, now)
        {
            Counters::bump(&self.counters.refused_quiet);
            if kind != FlowErrorKind::Dropped {
                let bytes = packet.buf.as_slice();
                let invoking = bytes[..bytes.len().min(invoking_len)].to_vec();
                self.icmp_error(ip.src(), ip.dst(), Unreachable::Prohibited, &invoking);
            }
            return true;
        }
        let existing = match self.echo.find(&key) {
            Some(id) => {
                let session = self.echo.get_mut(id).expect("just found");
                if !session.receiver_gone() {
                    Some(id)
                } else if !session.accepted() {
                    return true;
                } else {
                    self.echo.remove(id);
                    None
                }
            }
            None => None,
        };
        let (id, offer) = match existing {
            Some(id) => (id, None),
            None => {
                let bytes = packet.buf.as_slice();
                let invoking: Box<[u8]> = bytes[..bytes.len().min(invoking_len)].into();
                if let Some(evicted) = self.echo.make_room() {
                    drop(evicted);
                }
                let id = self.echo.next_id();
                let (inbox_tx, inbox_rx): (InboxSender<Datagram>, _) =
                    handoff::inbox(self.config.udp.inbox_capacity);
                let (session, shared) = Session::new(key, inbox_tx, invoking);
                let headroom = 48 + self.config.device_headroom;
                let offer = UdpOffer::new(
                    key,
                    id,
                    inbox_rx,
                    self.echo_data_tx.clone(),
                    self.echo_control_tx.clone(),
                    shared,
                    headroom,
                );
                let inserted = self.echo.insert(session, now);
                debug_assert_eq!(inserted, id);
                Counters::bump(&self.counters.echo_sessions);
                (id, Some(crate::udp::EchoOffer::new(offer)))
            }
        };
        // The datagram: sequence number and data.
        let mut payload = self.config.pool.allocate(0, data_end - data_start, 0);
        payload.append(&packet.buf.as_slice()[data_start..data_end]);
        let session = self.echo.get_mut(id).expect("just found or created");
        let datagram = Datagram {
            peer: Target::Socket(key.dst),
            payload,
        };
        match session.inbox.push(datagram) {
            Ok(()) => {}
            Err(PushError::Full(_)) => Counters::bump(&self.counters.echo_inbox_full),
            Err(PushError::Closed(_)) => {}
        }
        session.inbox.wake();
        self.echo.touch(id, now);
        if let Some(offer) = offer {
            self.sink.echo(offer);
        }
        true
    }

    /// Answers and closes echo conversations, and writes the engine's
    /// replies. Returns whether the budget ran out with more queued.
    fn drain_echo(&mut self, now: Instant) -> bool {
        if !self.echo_control_rx.pending() && !self.echo_data_rx.pending() {
            return false;
        }
        self.echo_control_rx.begin_drain();
        while let Some(control) = self.echo_control_rx.try_recv() {
            match control {
                Control::Ended(id) => self.echo.end(id),
                Control::Accepted(id) => {
                    if let Some(session) = self.echo.get_mut(id) {
                        session.invoking = None;
                    }
                }
                Control::Rejected(id, kind) | Control::Refused(id, kind) => {
                    let Some(session) = self.echo.remove(id) else {
                        continue;
                    };
                    Counters::bump(&self.counters.echo_rejected);
                    self.echo_refused.insert(session.key, kind, now);
                    if kind != FlowErrorKind::Dropped
                        && let Some(invoking) = &session.invoking
                    {
                        let (client, server) = (session.key.src.ip(), session.key.dst.ip());
                        self.icmp_error(client, server, Unreachable::Prohibited, invoking);
                    }
                }
            }
        }
        let budget = self.config.batch_size * 4;
        self.echo_data_rx.begin_drain();
        let mut n = 0;
        while n < budget {
            let Some(Outgoing { id, datagram }) = self.echo_data_rx.try_recv() else {
                break;
            };
            n += 1;
            let Some(session) = self.echo.get_mut(id) else {
                Counters::bump(&self.counters.tx_stale);
                continue;
            };
            let key = session.key;
            self.echo.touch(id, now);
            self.emit_echo_reply(key, datagram.payload);
        }
        self.echo_data_rx.release_blocked();
        if n < budget {
            self.echo.remove_ended();
        }
        n == budget
    }

    /// Writes an echo reply from the conversation's destination to the
    /// application: `payload` is the sequence number and the data.
    fn emit_echo_reply(&mut self, key: FlowKey, payload: Buf) {
        self.emit_echo(
            SocketAddr::new(key.dst.ip(), key.src.port()),
            key.src.ip(),
            payload,
            false,
        );
    }

    /// Writes an echo message from `src` (its address, and the identifier
    /// as the port) to `dst`: a request, or a reply. `payload` is the
    /// sequence number and the data.
    fn emit_echo(&mut self, src: SocketAddr, dst: IpAddr, mut payload: Buf, request: bool) {
        let bytes = payload.as_slice();
        if bytes.len() < 2 || src.is_ipv4() != dst.is_ipv4() {
            Counters::bump(&self.counters.tx_unroutable);
            return;
        }
        let seq = u16::from_be_bytes([bytes[0], bytes[1]]);
        payload.advance(2);
        let v6 = dst.is_ipv6();
        let kind = match (v6, request) {
            (false, false) => icmpv4::ECHO_REPLY,
            (false, true) => icmpv4::ECHO_REQUEST,
            (true, false) => icmpv6::ECHO_REPLY,
            (true, true) => icmpv6::ECHO_REQUEST,
        };
        let header = if v6 { 48 } else { 28 };
        let too_big = header + payload.as_slice().len() > self.mtu;
        let mut buf = self.with_headroom(payload, header);
        let mut ip = IpRepr::new(src.ip(), dst);
        ip.ident = self.next_ident();
        match IcmpRepr::echo(kind, src.port(), seq).emit(&ip, &mut buf) {
            Ok(_) if too_big => self.push_fragmented(&buf),
            Ok(offload) => {
                if !request {
                    Counters::bump(&self.counters.echo_replies);
                }
                self.tx.push(Packet::new(buf, offload), None);
            }
            Err(_) => Counters::bump(&self.counters.tx_unroutable),
        }
    }

    fn on_tcp(&mut self, packet: Packet, now: Instant) {
        Counters::bump(&self.counters.rx_tcp);
        let sink = &mut self.sink;
        let result = self.tcp.on_packet(
            packet,
            self.config.verify_checksums,
            now,
            &mut self.tx,
            &mut |offer| sink.tcp(offer),
        );
        match result {
            Ok(()) => {}
            Err(TcpDrop::Invalid) => Counters::bump(&self.counters.rx_invalid),
            Err(TcpDrop::BadChecksum) => Counters::bump(&self.counters.rx_bad_checksum),
        }
    }

    /// Validates a UDP packet and extracts its facts.
    fn udp_facts(&self, packet: &Packet) -> Result<UdpFacts, UdpDrop> {
        let ip = IpPacket::parse(packet.buf.as_slice()).map_err(|_| UdpDrop::Invalid)?;
        let udp = UdpDatagram::parse(ip.payload()).map_err(|_| UdpDrop::Invalid)?;
        let gso = packet.offload.gso.is_some();
        // The device vouches for partial checksums of locally generated
        // packets; anything else is verified unless disabled.
        if self.config.verify_checksums && packet.offload.checksum.is_none() && !gso {
            if udp.checksum() == 0 {
                if ip.src().is_ipv6() {
                    return Err(UdpDrop::BadChecksum);
                }
            } else {
                let mut sum = checksum::pseudo_header(
                    ip.src(),
                    ip.dst(),
                    IpProtocol::UDP.0,
                    udp.len() as u32,
                );
                sum.add(udp.as_bytes());
                if sum.fold() != 0xffff {
                    return Err(UdpDrop::BadChecksum);
                }
            }
        }
        Ok(UdpFacts {
            key: FlowKey {
                src: SocketAddr::new(ip.src(), udp.src_port()),
                dst: SocketAddr::new(ip.dst(), udp.dst_port()),
            },
            payload_start: ip.transport_offset() + UdpDatagram::HEADER_LEN,
            payload_len: udp.payload().len(),
        })
    }

    fn on_udp(&mut self, packet: Packet, now: Instant) {
        let facts = match self.udp_facts(&packet) {
            Ok(facts) => facts,
            Err(UdpDrop::Invalid) => return Counters::bump(&self.counters.rx_invalid),
            Err(UdpDrop::BadChecksum) => return Counters::bump(&self.counters.rx_bad_checksum),
        };
        let segment = match packet.offload.gso {
            Some(gso) if gso.kind == GsoKind::Udp && gso.segment_size > 0 => {
                usize::from(gso.segment_size)
            }
            _ => usize::MAX,
        };
        let invoking_len = match facts.key.src {
            SocketAddr::V4(_) => 576 - IPV4_UDP,
            SocketAddr::V6(_) => 1280 - IPV6_UDP,
        };
        let Packet { mut buf, .. } = packet;
        if self.bindings.is_bound(&facts.key.dst) {
            buf.advance(facts.payload_start);
            buf.truncate(facts.payload_len);
            return self.deliver_bound(&facts.key, buf, segment);
        }
        let existing = match self.table.find(&facts.key) {
            Some(id) => {
                let session = self.table.get_mut(id).expect("just found");
                if !session.receiver_gone() {
                    Some(id)
                } else if !session.accepted() {
                    // Rejected (or dropped) but not processed yet: the
                    // pending answer removes the session and sends ICMP.
                    return Counters::bump(&self.counters.udp_closing);
                } else {
                    // The engine stopped reading an accepted session; this
                    // datagram starts a new one.
                    self.table.remove(id);
                    None
                }
            }
            None => None,
        };
        let (id, offer) = match existing {
            Some(id) => (id, None),
            None => {
                let bytes = buf.as_slice();
                let invoking: Box<[u8]> = bytes[..bytes.len().min(invoking_len)].into();
                if let Some(kind) = self.udp_refused.get(&facts.key, now) {
                    Counters::bump(&self.counters.refused_quiet);
                    if kind != FlowErrorKind::Dropped && self.config.udp.reject_with_icmp {
                        self.port_unreachable(&facts.key, &invoking);
                    }
                    return;
                }
                let (id, offer) = self.new_session(facts.key, invoking);
                (id, Some(offer))
            }
        };
        buf.advance(facts.payload_start);
        buf.truncate(facts.payload_len);
        let peer = peer_of(&facts.key);
        let session = self
            .table
            .get_mut(id)
            .expect("session just found or created");
        loop {
            let len = buf.as_slice().len();
            let (payload, rest) = if len > segment {
                let head = buf.split_to(segment);
                (head, Some(buf))
            } else {
                (buf, None)
            };
            let datagram = Datagram {
                peer: peer.clone(),
                payload,
            };
            match session.inbox.push(datagram) {
                Ok(()) => {}
                Err(PushError::Full(_)) => Counters::bump(&self.counters.udp_inbox_full),
                // The receiver went away during this batch; the next
                // datagram handles it.
                Err(PushError::Closed(_)) => {
                    Counters::bump(&self.counters.udp_closing);
                    break;
                }
            }
            match rest {
                Some(rest) => buf = rest,
                None => break,
            }
        }
        if !session.wake_queued {
            session.wake_queued = true;
            self.wakes.push(id);
        }
        self.table.touch(id, now);
        // Hand the offer over only now, with its first datagrams queued: a
        // sink may answer, or drop it, before returning.
        if let Some(offer) = offer {
            self.sink.udp(offer);
        }
    }

    /// Delivers a datagram (or a super-datagram cut at `segment`) to the
    /// session bound to its destination.
    fn deliver_bound(&mut self, key: &FlowKey, mut buf: Buf, segment: usize) {
        loop {
            let len = buf.as_slice().len();
            let (payload, rest) = if len > segment {
                let head = buf.split_to(segment);
                (head, Some(buf))
            } else {
                (buf, None)
            };
            let datagram = Datagram {
                peer: Target::Socket(key.src),
                payload,
            };
            if !self.bindings.deliver(&key.dst, datagram) {
                Counters::bump(&self.counters.udp_bound_dropped);
            }
            match rest {
                Some(rest) => buf = rest,
                None => break,
            }
        }
    }

    /// Binds and unbinds, and sends what bound sessions sent. Returns
    /// whether the data budget ran out with more queued.
    fn drain_bindings(&mut self) -> bool {
        if !self.bind_control_rx.pending() && !self.bind_data_rx.pending() {
            return false;
        }
        self.bind_control_rx.begin_drain();
        while let Some(control) = self.bind_control_rx.try_recv() {
            match control {
                BindControl::Bind(req) => {
                    let before = self.bindings.len();
                    self.bindings.bind(*req, self.config.udp.local_ports);
                    if self.bindings.len() > before {
                        Counters::bump(&self.counters.udp_bindings);
                    }
                }
                BindControl::Unbind(id) => self.bindings.unbind(id),
            }
        }
        let budget = self.config.batch_size * 4;
        self.bind_data_rx.begin_drain();
        let mut n = 0;
        while n < budget {
            let Some(BoundOutgoing { id, datagram }) = self.bind_data_rx.try_recv() else {
                break;
            };
            n += 1;
            let Target::Socket(peer) = datagram.peer else {
                Counters::bump(&self.counters.tx_unroutable);
                continue;
            };
            match self.bindings.source(id, &peer) {
                Ok(src) => self.emit_udp(src, peer, datagram.payload),
                Err(SourceError::Stale) => Counters::bump(&self.counters.tx_stale),
                Err(SourceError::Family) => Counters::bump(&self.counters.tx_unroutable),
            }
        }
        self.bind_data_rx.release_blocked();
        n == budget
    }

    /// Like [`Worker::drain_bindings`], for echo bindings: what they send
    /// leaves as echo requests.
    fn drain_echo_bindings(&mut self) -> bool {
        if !self.echo_bind_control_rx.pending() && !self.echo_bind_data_rx.pending() {
            return false;
        }
        self.echo_bind_control_rx.begin_drain();
        while let Some(control) = self.echo_bind_control_rx.try_recv() {
            match control {
                BindControl::Bind(req) => {
                    self.echo_bindings.bind(*req, self.config.udp.local_ports)
                }
                BindControl::Unbind(id) => self.echo_bindings.unbind(id),
            }
        }
        let budget = self.config.batch_size * 4;
        self.echo_bind_data_rx.begin_drain();
        let mut n = 0;
        while n < budget {
            let Some(BoundOutgoing { id, datagram }) = self.echo_bind_data_rx.try_recv() else {
                break;
            };
            n += 1;
            let Target::Socket(peer) = datagram.peer else {
                Counters::bump(&self.counters.tx_unroutable);
                continue;
            };
            match self.echo_bindings.source(id, &peer) {
                Ok(src) => self.emit_echo(src, peer.ip(), datagram.payload, true),
                Err(SourceError::Stale) => Counters::bump(&self.counters.tx_stale),
                Err(SourceError::Family) => Counters::bump(&self.counters.tx_unroutable),
            }
        }
        self.echo_bind_data_rx.release_blocked();
        n == budget
    }

    fn new_session(&mut self, key: FlowKey, invoking: Box<[u8]>) -> (SessionId, UdpOffer) {
        if let Some(evicted) = self.table.make_room() {
            Counters::bump(&self.counters.udp_evicted);
            drop(evicted);
        }
        let id = self.table.next_id();
        let (inbox_tx, inbox_rx): (InboxSender<Datagram>, _) =
            handoff::inbox(self.config.udp.inbox_capacity);
        let (session, shared) = Session::new(key, inbox_tx, invoking);
        let headroom = IPV6_UDP + self.config.device_headroom;
        let offer = UdpOffer::new(
            key,
            id,
            inbox_rx,
            self.data_tx.clone(),
            self.control_tx.clone(),
            shared,
            headroom,
        );
        let inserted = self.table.insert(session, Instant::now());
        debug_assert_eq!(inserted, id);
        Counters::bump(&self.counters.udp_sessions);
        (id, offer)
    }

    fn drain_control(&mut self, now: Instant) {
        if !self.control_rx.pending() {
            return;
        }
        self.control_rx.begin_drain();
        while let Some(control) = self.control_rx.try_recv() {
            match control {
                Control::Ended(id) => self.table.end(id),
                Control::Accepted(id) => {
                    if let Some(session) = self.table.get_mut(id) {
                        session.invoking = None;
                    }
                }
                Control::Rejected(id, kind) | Control::Refused(id, kind) => {
                    let Some(session) = self.table.remove(id) else {
                        continue;
                    };
                    Counters::bump(&self.counters.udp_rejected);
                    if matches!(control, Control::Refused(..)) {
                        self.udp_refused.insert(session.key, kind, now);
                    }
                    // A dropped session gets no answer at all.
                    let silent = kind == FlowErrorKind::Dropped;
                    if silent {
                        Counters::bump(&self.counters.udp_dropped);
                    }
                    if !silent
                        && self.config.udp.reject_with_icmp
                        && let Some(invoking) = &session.invoking
                    {
                        self.port_unreachable(&session.key, invoking);
                    }
                }
            }
        }
    }

    /// Drains datagrams from async tasks into packets. Returns whether the
    /// budget ran out with more queued.
    fn drain_data(&mut self, now: Instant) -> bool {
        let budget = self.config.batch_size * 4;
        if !self.data_rx.pending() {
            return false;
        }
        self.data_rx.begin_drain();
        let mut n = 0;
        while n < budget {
            let Some(Outgoing { id, datagram }) = self.data_rx.try_recv() else {
                break;
            };
            n += 1;
            self.send_datagram(id, datagram, now);
        }
        self.data_rx.release_blocked();
        if n < budget {
            self.table.remove_ended();
        }
        n == budget
    }

    fn send_datagram(&mut self, id: SessionId, datagram: Datagram, now: Instant) {
        let Some(session) = self.table.get_mut(id) else {
            Counters::bump(&self.counters.tx_stale);
            return;
        };
        let client = session.key.src;
        let src = match datagram.peer {
            Target::Socket(peer) => peer,
            // The engine resolved a name the application never saw; replies
            // appear to come from where the application sent its datagrams.
            Target::Domain(_, port) => SocketAddr::new(session.key.dst.ip(), port),
        };
        self.table.touch(id, now);
        let Some(src_ip) = same_family(src.ip(), client.ip()) else {
            Counters::bump(&self.counters.tx_unroutable);
            return;
        };
        self.emit_udp(
            SocketAddr::new(src_ip, src.port()),
            client,
            datagram.payload,
        );
    }

    /// Builds and queues a UDP packet from `src` to `dst` (same family).
    fn emit_udp(&mut self, src: SocketAddr, dst: SocketAddr, payload: Buf) {
        let header = if dst.is_ipv4() { IPV4_UDP } else { IPV6_UDP };
        let too_big = header + payload.as_slice().len() > self.mtu;
        let mut buf = self.with_headroom(payload, header);
        let mut ip = IpRepr::new(src.ip(), dst.ip());
        ip.ident = self.next_ident();
        // Fragments need the whole checksum in the first one.
        let mode = if self.caps.checksum && !too_big {
            ChecksumMode::Offload
        } else {
            ChecksumMode::Compute
        };
        let udp = UdpRepr {
            src_port: src.port(),
            dst_port: dst.port(),
        };
        match udp.emit(&ip, &mut buf, mode) {
            Ok(_) if too_big => self.push_fragmented(&buf),
            Ok(offload) => self.tx.push(Packet::new(buf, offload), None),
            Err(_) => Counters::bump(&self.counters.tx_unroutable),
        }
    }

    /// Queues a whole packet larger than the MTU as fragments.
    fn push_fragmented(&mut self, packet: &Buf) {
        self.frag_ident = self.frag_ident.wrapping_add(1);
        let headroom = self.config.device_headroom;
        match crate::frag::fragment(
            packet.as_slice(),
            self.mtu,
            self.frag_ident,
            &self.config.pool,
            headroom,
        ) {
            Some(parts) => {
                Counters::bump(&self.counters.tx_fragmented);
                for part in parts {
                    self.tx.push(Packet::new(part, Offload::none()), None);
                }
            }
            None => Counters::bump(&self.counters.tx_too_big),
        }
    }

    /// Returns `buf`, or a copy of it, with at least `header` plus the
    /// device's bytes of headroom.
    fn with_headroom(&self, buf: Buf, header: usize) -> Buf {
        let needed = header + self.config.device_headroom;
        if buf.headroom() >= needed {
            return buf;
        }
        let bytes = buf.as_slice();
        let mut copy = self.config.pool.allocate(needed, bytes.len(), 0);
        copy.append(bytes);
        copy
    }

    fn next_ident(&mut self) -> u16 {
        self.ident = self.ident.wrapping_add(1);
        self.ident
    }

    /// Answers the invoking packet of `key` with ICMP port unreachable, from
    /// the address it was sent to.
    fn port_unreachable(&mut self, key: &FlowKey, invoking: &[u8]) {
        self.icmp_error(key.src.ip(), key.dst.ip(), Unreachable::Port, invoking);
    }

    /// Answers `invoking`, a packet `client` sent to `server`, with an ICMP
    /// destination unreachable from `server`.
    fn icmp_error(&mut self, client: IpAddr, server: IpAddr, why: Unreachable, invoking: &[u8]) {
        // RFC 1122 3.2.2 and RFC 4443 2.4(e): no errors about multicast or
        // broadcast destinations, or to sources that are not a single host.
        if !unicast(client) || !unicast(server) || !self.icmp.take(Instant::now()) {
            Counters::bump(&self.counters.icmp_suppressed);
            return;
        }
        let repr = match (client, why) {
            (IpAddr::V4(_), Unreachable::Port) => IcmpRepr {
                kind: icmpv4::DEST_UNREACHABLE,
                code: icmpv4::CODE_PORT_UNREACHABLE,
                rest: [0; 4],
            },
            (IpAddr::V4(_), Unreachable::Prohibited) => IcmpRepr {
                kind: icmpv4::DEST_UNREACHABLE,
                code: icmpv4::CODE_ADMIN_PROHIBITED,
                rest: [0; 4],
            },
            (IpAddr::V6(_), Unreachable::Port) => IcmpRepr {
                kind: icmpv6::DEST_UNREACHABLE,
                code: icmpv6::CODE_PORT_UNREACHABLE,
                rest: [0; 4],
            },
            (IpAddr::V6(_), Unreachable::Prohibited) => IcmpRepr {
                kind: icmpv6::DEST_UNREACHABLE,
                code: icmpv6::CODE_ADMIN_PROHIBITED,
                rest: [0; 4],
            },
        };
        let header = if client.is_ipv4() { IPV4_UDP } else { IPV6_UDP };
        let body = &invoking[..invoking.len().min(self.mtu.saturating_sub(header))];
        let mut buf =
            self.config
                .pool
                .allocate(header + self.config.device_headroom, body.len(), 0);
        buf.append(body);
        let mut ip = IpRepr::new(server, client);
        ip.ident = self.next_ident();
        if let Ok(offload) = repr.emit(&ip, &mut buf) {
            Counters::bump(&self.counters.icmp_sent);
            self.tx.push(Packet::new(buf, offload), None);
        }
    }

    /// Sends queued packets. Returns when to retry if the device is pacing
    /// writes and packets remain.
    fn flush(&mut self, now: Instant) -> Option<Instant> {
        if self.tx_full {
            // Only untagged packets can be added while TCP data is parked.
            // Wait for writability or the original pacing deadline.
            self.tx_sent = 0;
            self.trim_backlog();
            return None;
        }
        let mut full = false;
        let queued: usize = self.tx.packets.iter().map(Packet::len).sum();
        while !self.tx.is_empty() {
            match self.queue.try_send(&mut self.tx.packets) {
                Ok(n) => {
                    self.tx.tags.drain(..n);
                    self.counters
                        .tx_packets
                        .fetch_add(n as u64, Ordering::Relaxed);
                    if !self.tx.is_empty() && self.queue.send_retry_after().is_some() {
                        full = true;
                        break;
                    }
                }
                Err(e) => {
                    if e.kind() != io::ErrorKind::WouldBlock {
                        Counters::bump(&self.counters.device_errors);
                        self.counters
                            .tx_dropped
                            .fetch_add(self.tx.len() as u64, Ordering::Relaxed);
                        self.drop_tx(false);
                    } else {
                        full = true;
                    }
                    break;
                }
            }
        }
        self.tx_sent = queued - self.tx.packets.iter().map(Packet::len).sum::<usize>();
        if !self.tx.is_empty() {
            full = true;
            // TCP data is marked lost rather than kept: it is regenerated
            // when the device takes packets again.
            self.drop_tx(true);
        }
        self.trim_backlog();
        if full {
            self.tx_full = true;
            // TCP can regenerate all remaining packets. Keep the retry
            // even if discarding their copies left the queue empty.
            return self.queue.send_retry_after().map(|wait| now + wait);
        }
        None
    }

    fn trim_backlog(&mut self) {
        let excess = self.tx.len().saturating_sub(self.config.tx_backlog);
        if excess > 0 {
            self.tx.packets.drain(..excess);
            self.tx.tags.drain(..excess);
            self.counters
                .tx_dropped
                .fetch_add(excess as u64, Ordering::Relaxed);
        }
    }

    /// On backpressure keep untagged packets. On hard errors discard all.
    fn drop_tx(&mut self, full: bool) {
        let mut kept = TxQueue::with_capacity(self.tx.len());
        let packets = std::mem::take(&mut self.tx.packets);
        let tags = std::mem::take(&mut self.tx.tags);
        for (packet, tag) in packets.into_iter().zip(tags) {
            if let Some(tag) = tag {
                self.tcp.on_tx_dropped(tag.conn, tag.start, tag.end, full);
            } else if full {
                kept.push(packet, None);
            }
        }
        self.tx = kept;
    }

    /// Wakes the UDP receivers with news; returns whether there were any.
    fn wake_inboxes(&mut self) -> bool {
        let delivered = !self.wakes.is_empty();
        self.bindings.wake();
        self.echo_bindings.wake();
        for id in self.wakes.drain(..) {
            if let Some(session) = self.table.get_mut(id) {
                session.wake_queued = false;
                session.inbox.wake();
            }
        }
        delivered
    }
}

/// Opens TCP connections and binds UDP ports on a running [`Stack`]: the
/// active direction, for endpoints that run the stack over a tunnel (see
/// [`channel`](crate::channel)). Cheap to clone and usable from any thread.
///
/// Connections the stack opens and ones the application opens through the
/// device share one table, keyed by the pair of addresses. A local port the
/// stack picks is never one an existing connection with the same peer uses,
/// in either direction; a SYN that arrives for a connection the stack is
/// opening is a simultaneous open.
#[derive(Clone, Debug)]
pub struct StackHandle {
    tcp: TcpDialer,
    udp: UdpBinder,
    echo: UdpBinder,
}

pub use crate::udp_bind::UdpBind;

impl StackHandle {
    /// Opens a TCP connection from `local` to `remote` (both addresses, of
    /// the same family). Port 0 in `local` picks a free port from
    /// [`TcpConfig::local_ports`].
    ///
    /// Resolves with the stream once the handshake completes. The stream
    /// follows the [`core::stream`](rivulet_core::stream) contract like an
    /// accepted one. Failures are reported as [`FlowErrorKind`]:
    /// [`Refused`](FlowErrorKind::Refused) for a reset or ICMP port
    /// unreachable, [`Timeout`](FlowErrorKind::Timeout) when the SYN goes
    /// unanswered ([`TcpConfig::max_syn_retransmits`]),
    /// [`Io`](FlowErrorKind::Io) when the peer is unreachable, no port is
    /// free, the given port is in use with this peer, or the stack stopped.
    pub fn connect_tcp(&self, local: SocketAddr, remote: SocketAddr) -> TcpConnect {
        self.tcp.connect(local, remote)
    }
    /// Binds UDP `port` (0 picks a free one from
    /// [`UdpConfig::local_ports`]) on every address in `locals`, with the
    /// same port on all of them.
    ///
    /// The session receives datagrams for those addresses from any peer and
    /// sends to any peer, from the bound address of the peer's family. The
    /// port is released when both halves are dropped.
    pub fn bind_udp(&self, locals: &[IpAddr], port: u16) -> UdpBind {
        self.udp.bind(locals, port)
    }
    /// Binds an echo identifier on `locals` for pinging from them: the
    /// session sends echo requests and receives the replies, with the
    /// datagrams of an ICMP flow (see [`rivulet_core::datagram`]). The
    /// identifier is picked from [`UdpConfig::local_ports`].
    pub fn bind_echo(&self, locals: &[IpAddr]) -> UdpBind {
        self.echo.bind(locals, 0)
    }
    /// A [`Dialer`] that connects from the given local addresses: the first
    /// IPv4 and the first IPv6 address in `locals` serve destinations of
    /// their family.
    pub fn dialer(&self, locals: &[IpAddr]) -> StackDialer {
        StackDialer {
            handle: self.clone(),
            v4: locals.iter().copied().find(IpAddr::is_ipv4),
            v6: locals.iter().copied().find(IpAddr::is_ipv6),
            capabilities: Capabilities {
                tcp: true,
                udp: UdpSupport::Native,
                multiplexed: false,
                requires_privilege: false,
            },
        }
    }
}

/// The stack as a [`Dialer`]: TCP connections and UDP sessions from fixed
/// local addresses (see [`StackHandle::dialer`]).
///
/// The stack does not resolve names: a destination given as a domain fails
/// with [`FlowErrorKind::Unsupported`], and so does one of a family with no
/// local address. Datagrams to a domain are refused by the send half.
#[derive(Clone, Debug)]
pub struct StackDialer {
    handle: StackHandle,
    v4: Option<IpAddr>,
    v6: Option<IpAddr>,
    capabilities: Capabilities,
}

impl Dialer for StackDialer {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }
    fn connect<'a>(
        &'a self,
        _ctx: &'a FlowContext,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        let remote = match target {
            Target::Socket(remote) => *remote,
            Target::Domain(..) => {
                return Box::pin(std::future::ready(Err(FlowError::new(
                    FlowErrorKind::Unsupported,
                    "the network stack connects only to addresses",
                ))));
            }
        };
        let local = if remote.is_ipv4() { self.v4 } else { self.v6 };
        let Some(local) = local else {
            return Box::pin(std::future::ready(Err(FlowError::new(
                FlowErrorKind::Unsupported,
                "no local address of the destination's family",
            ))));
        };
        Box::pin(self.handle.connect_tcp(SocketAddr::new(local, 0), remote))
    }
    fn open_datagrams<'a>(
        &'a self,
        ctx: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        let locals: Vec<IpAddr> = self.v4.into_iter().chain(self.v6).collect();
        if ctx.network == rivulet_core::flow::Network::Icmp {
            return Box::pin(self.handle.bind_echo(&locals));
        }
        Box::pin(self.handle.bind_udp(&locals, 0))
    }
    fn carries_icmp(&self) -> bool {
        true
    }
}

/// Expresses `ip` in the family of `like`: IPv4 becomes IPv4-mapped IPv6,
/// and IPv4-mapped IPv6 becomes IPv4. `None` if that is impossible.
fn same_family(ip: IpAddr, like: IpAddr) -> Option<IpAddr> {
    match (ip, like) {
        (IpAddr::V4(_), IpAddr::V4(_)) | (IpAddr::V6(_), IpAddr::V6(_)) => Some(ip),
        (IpAddr::V4(a), IpAddr::V6(_)) => Some(IpAddr::V6(a.to_ipv6_mapped())),
        (IpAddr::V6(a), IpAddr::V4(_)) => a.to_ipv4_mapped().map(IpAddr::V4),
    }
}

#[cfg(test)]
mod pacing_tests {
    use super::*;

    struct PacedQueue(usize);

    impl PacketQueue for PacedQueue {
        fn offload(&self) -> OffloadCaps {
            OffloadCaps::default()
        }

        fn mtu(&self) -> usize {
            1500
        }

        fn try_recv(&mut self, _: &mut Vec<Packet>, _: usize) -> io::Result<usize> {
            unreachable!()
        }

        fn try_send(&mut self, _: &mut Vec<Packet>) -> io::Result<usize> {
            self.0 += 1;
            Err(io::ErrorKind::WouldBlock.into())
        }

        fn readiness(&self) -> rivulet_core::packet::Readiness<'_> {
            unreachable!()
        }

        fn send_retry_after(&self) -> Option<Duration> {
            Some(Duration::from_millis(1))
        }
    }

    #[test]
    fn paced_tcp_writes_keep_their_retry_when_the_queue_is_emptied() {
        let (_poller, waker) = Poller::new().unwrap();
        let config = StackConfig::default();
        let packet = Packet::new(config.pool.allocate(0, 1, 0), Offload::none());
        let mut worker = Worker::new(PacedQueue(0), drop::<Offer>, config, waker, Arc::default());
        let conn = ConnId {
            slot: 0,
            generation: 0,
        };
        worker.tx.push(
            packet,
            Some(TxTag {
                conn,
                start: 0,
                end: 1,
            }),
        );

        let now = Instant::now();
        assert_eq!(worker.flush(now), Some(now + Duration::from_millis(1)));
        assert!(worker.tx.is_empty());
        assert!(worker.tx_full);

        // Control traffic must not probe the device or postpone the retry.
        worker.config.tx_backlog = 2;
        for _ in 0..10 {
            let packet = Packet::new(worker.config.pool.allocate(0, 1, 0), Offload::none());
            worker.tx.push(packet, None);
            assert_eq!(worker.flush(now), None);
        }
        assert_eq!(worker.queue.0, 1);
        assert_eq!(worker.tx.len(), 2);
        worker.tx_full = false;
        worker.flush(now + Duration::from_millis(1));
        assert_eq!(worker.queue.0, 2);
    }
}

#[cfg(test)]
mod spin_tests {
    use super::IdleSpin;
    use std::time::{Duration, Instant};

    #[test]
    fn polling_backs_off_when_it_catches_nothing() {
        let t0 = Instant::now();
        let us = |n| t0 + Duration::from_micros(n);
        let mut spin = IdleSpin::new(Duration::from_micros(50));
        spin.saw(1, true, us(0));
        // Polls for 50 us after the packets, then sleeps.
        assert!(spin.keep_polling(us(10)));
        assert!(spin.keep_polling(us(49)));
        assert!(!spin.keep_polling(us(50)));
        // That poll caught nothing: the next two idle periods sleep at once.
        for at in [100, 200] {
            spin.saw(at, true, us(at));
            assert!(!spin.keep_polling(us(at + 1)));
        }
        spin.saw(300, true, us(300));
        assert!(spin.keep_polling(us(301)));
        // Packets during the poll: polling paid off, the misses start over.
        spin.saw(400, true, us(320));
        assert!(spin.keep_polling(us(330)));
        assert!(!spin.keep_polling(us(400)));
        spin.saw(500, true, us(500));
        assert!(
            !spin.keep_polling(us(501)),
            "one miss: two idle periods sleep"
        );
        // Nor after packets that delivered nothing to the engine.
        let mut quiet = IdleSpin::new(Duration::from_micros(50));
        quiet.saw(1, false, us(0));
        assert!(!quiet.keep_polling(us(1)));
        // Never polls when off.
        let mut off = IdleSpin::new(Duration::ZERO);
        off.saw(1, true, us(0));
        assert!(!off.keep_polling(us(1)));
    }
}
