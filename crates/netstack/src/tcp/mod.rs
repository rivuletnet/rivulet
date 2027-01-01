//! TCP in the passive direction: connections the application opens through
//! the device become [`TcpOffer`]s, and accepted ones carry data both ways.
//!
//! A SYN is not answered at once. The stack hands the engine a [`TcpOffer`];
//! accepting it sends the SYN-ACK and resolves once the handshake completes,
//! rejecting (or dropping) it answers the SYN with a reset. Repeated SYNs
//! while the offer is pending produce no new offer.
//!
//! Data from the application is handed to the engine in the device's receive
//! buffers: the IP and TCP headers are cut off in place and the space they
//! occupied becomes headroom, so the payload is never copied (very small
//! payloads in large buffers are the exception, see below). Data from the
//! engine is frozen into a [`SharedBuf`] and kept until acknowledged; each
//! segment's headers are built in a small buffer of their own and the payload
//! is attached as the packet's tail. With TCP segmentation offload the stack
//! sends super-segments up to 64 KiB and the device cuts them; otherwise it
//! cuts segments of one MSS itself. Super-segments received from the device
//! are handled as one large segment.
//!
//! Window and memory: each connection's receive window shrinks while the
//! engine reads slowly and opens again (with a window update) once it reads.
//! The bytes buffered towards the engine across all connections have a limit
//! ([`TcpConfig::recv_buffer_total`]); above half of it, the connections
//! holding buffered bytes get only a fair share of it as their window. The
//! bytes from the engine waiting for the application's acknowledgment are
//! shared the same way ([`TcpConfig::send_buffer_total`]). A payload that uses less than an
//! eighth of its receive buffer is copied into a buffer of its own size so
//! that a stream of tiny segments cannot pin large device buffers.
//!
//! Loss recovery: retransmission timeout (RFC 6298), fast retransmit on three
//! duplicate acknowledgments, SACK-based recovery (RFC 6675's loss rule and
//! "pipe"), NewReno partial acknowledgments for peers without SACK, and a
//! packet the device refuses is marked lost at once instead of waiting for a
//! timeout. Congestion control sits behind [`congestion::CongestionControl`].
//!
//! Not implemented: actively opened connections, urgent data, ECN, TCP Fast
//! Open, IP fragmentation.
//!
//! [`SharedBuf`]: rivulet_core::buf::SharedBuf
pub mod congestion;
pub(crate) mod conn;
pub(crate) mod core;
pub(crate) mod halves;
mod ranges;
mod seq;
#[cfg(test)]
mod tests;

pub use halves::{TcpConnect, TcpOffer};

use congestion::CongestionFactory;
use rivulet_core::{buf::SharedBuf, error::FlowErrorKind};
use std::{net::SocketAddr, time::Duration};

/// TCP settings.
///
/// The defaults are provisional; the memory-related ones will be settled
/// together with the full and compact memory profiles.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct TcpConfig {
    /// Optional IP packet size for TCP MSS negotiation on encapsulated
    /// links. Does not lower the device MTU for other protocols.
    pub segment_mtu: Option<usize>,
    /// Most connections at once, including pending offers and connections
    /// in `TIME-WAIT`. A SYN beyond it is answered with a reset.
    pub max_connections: usize,
    /// Initial receive buffer of a connection: the window it starts with.
    pub recv_buffer_initial: usize,
    /// Largest receive buffer of a connection. The buffer doubles from the
    /// initial size while the peer fills the window and the engine keeps up.
    pub recv_buffer_max: usize,
    /// Bytes buffered towards the engine across all connections. Above
    /// half of it, every connection with buffered bytes gets at most an
    /// equal share of it as its window. Besides bounding memory, this keeps
    /// the data in flight small enough to stay in the CPU's caches: with
    /// many busy connections, data copied in from the device and out to the
    /// engine's sockets otherwise comes from memory each time.
    pub recv_buffer_total: usize,
    /// Most received chunks queued towards the engine per connection.
    pub recv_chunks_max: usize,
    /// Caps the storage requested when gathering small receive chunks,
    /// including room reserved for framing. `None` uses the default size class.
    pub recv_gather_buffer: Option<usize>,
    /// Bytes per connection accepted from the engine and not yet
    /// acknowledged by the application, beyond which sending waits.
    pub send_buffer: usize,
    /// The same across all connections: above half of it, every
    /// connection with queued bytes may queue at most an equal share of it,
    /// for the same reasons as [`TcpConfig::recv_buffer_total`].
    pub send_buffer_total: usize,
    /// The least a connection may queue while the stack's send buffer is
    /// more than half full, whatever its share; with many connections their
    /// floors add up past [`TcpConfig::send_buffer_total`].
    pub send_share_floor: usize,
    /// Out-of-order segments kept per connection; more are dropped.
    pub ooo_segments_max: usize,
    /// How long an offer may wait for the engine's answer. After it the SYN
    /// is reset and the connection forgotten. Longer than the engine's own
    /// connect and resolve timeouts, so it only catches an engine that lost
    /// the offer.
    pub offer_timeout: Duration,
    /// How long a connection the engine rejected with
    /// [`FlowErrorKind::Dropped`] is remembered: the application's SYN
    /// retries for it are swallowed instead of becoming new offers. It takes
    /// a table entry meanwhile.
    pub drop_hold: Duration,
    /// Local ports, inclusive, the stack picks from for connections it opens
    /// itself without a port. A port is free for a peer when no connection
    /// (in either direction, `TIME-WAIT` included) uses the same pair of
    /// addresses.
    pub local_ports: (u16, u16),
    /// Retransmission timeout before any round trip was measured, also used
    /// for the SYN-ACK.
    pub initial_rto: Duration,
    /// Lower bound of the retransmission timeout.
    pub min_rto: Duration,
    /// Upper bound of the retransmission timeout, also after backoff.
    pub max_rto: Duration,
    /// Consecutive retransmission timeouts (or unanswered window probes)
    /// after which a connection is reset.
    pub max_retransmits: u32,
    /// SYN-ACK retransmissions after which a handshake is abandoned.
    pub max_syn_retransmits: u32,
    /// How long an acknowledgment for a single segment may be delayed. Zero
    /// acknowledges after every batch.
    pub delayed_ack: Duration,
    /// How long a connection stays in `TIME-WAIT`. The peer is a local
    /// application, so this is much shorter than the 2 MSL of RFC 9293.
    pub time_wait: Duration,
    /// How long a connection waits in `FIN-WAIT-2` for the peer's FIN after
    /// the engine stopped reading.
    pub fin_timeout: Duration,
    /// Keepalive probing of idle connections; `None` disables it.
    pub keepalive: Option<Keepalive>,
    /// Negotiate timestamps (RFC 7323) when the peer offers them.
    pub timestamps: bool,
    /// Negotiate selective acknowledgments (RFC 2018) when the peer offers
    /// them.
    pub sack: bool,
    /// Negotiate window scaling (RFC 7323) when the peer offers it.
    pub window_scale: bool,
    /// Congestion control of new connections.
    pub congestion: CongestionFactory,
}

impl Default for TcpConfig {
    fn default() -> Self {
        Self {
            segment_mtu: None,
            max_connections: 16384,
            recv_buffer_initial: 64 << 10,
            recv_buffer_max: 4 << 20,
            recv_buffer_total: 8 << 20,
            recv_chunks_max: 4096,
            recv_gather_buffer: None,
            send_buffer: 2 << 20,
            send_buffer_total: 4 << 20,
            send_share_floor: 64 << 10,
            ooo_segments_max: 256,
            offer_timeout: Duration::from_secs(60),
            drop_hold: Duration::from_secs(60),
            local_ports: (49152, 65535),
            initial_rto: Duration::from_secs(1),
            min_rto: Duration::from_millis(200),
            max_rto: Duration::from_secs(60),
            max_retransmits: 15,
            max_syn_retransmits: 5,
            delayed_ack: Duration::from_millis(10),
            time_wait: Duration::from_secs(2),
            fin_timeout: Duration::from_secs(60),
            keepalive: Some(Keepalive::default()),
            timestamps: true,
            sack: true,
            window_scale: true,
            congestion: CongestionFactory::default(),
        }
    }
}

impl TcpConfig {
    /// Sets the connection limit (at least 1).
    pub fn with_max_connections(mut self, max: usize) -> Self {
        self.max_connections = max.max(1);
        self
    }
    /// Sets the initial and largest receive buffer of a connection.
    pub fn with_recv_buffer(mut self, initial: usize, max: usize) -> Self {
        self.recv_buffer_max = max.max(1);
        self.recv_buffer_initial = initial.clamp(1, self.recv_buffer_max);
        self
    }
    /// Sets the receive buffer limit across connections.
    pub fn with_recv_buffer_total(mut self, total: usize) -> Self {
        self.recv_buffer_total = total.max(1);
        self
    }
    /// Sets the receive gathering storage limit.
    pub fn with_recv_gather_buffer(mut self, bytes: usize) -> Self {
        self.recv_gather_buffer = Some(bytes);
        self
    }
    /// Sets the send buffer of a connection.
    pub fn with_send_buffer(mut self, bytes: usize) -> Self {
        self.send_buffer = bytes.max(1);
        self
    }
    /// Sets the send buffer limit across connections.
    pub fn with_send_buffer_total(mut self, total: usize) -> Self {
        self.send_buffer_total = total.max(1);
        self
    }
    /// Sets [`TcpConfig::send_share_floor`].
    pub fn with_send_share_floor(mut self, floor: usize) -> Self {
        self.send_share_floor = floor;
        self
    }
    /// Sets the out-of-order queue limit (at least 1).
    pub fn with_ooo_segments_max(mut self, max: usize) -> Self {
        self.ooo_segments_max = max.max(1);
        self
    }
    /// Sets how long an offer may wait for the engine's answer.
    pub fn with_offer_timeout(mut self, timeout: Duration) -> Self {
        self.offer_timeout = timeout;
        self
    }
    /// Sets how long a dropped connection's SYN retries are swallowed.
    pub fn with_drop_hold(mut self, hold: Duration) -> Self {
        self.drop_hold = hold;
        self
    }
    /// Sets the local port range for connections the stack opens (the
    /// bounds in either order).
    pub fn with_local_ports(mut self, first: u16, last: u16) -> Self {
        self.local_ports = (first.min(last).max(1), first.max(last).max(1));
        self
    }
    /// Sets the retransmission timeout bounds and initial value.
    pub fn with_rto(mut self, initial: Duration, min: Duration, max: Duration) -> Self {
        self.min_rto = min;
        self.max_rto = max.max(min);
        self.initial_rto = initial.clamp(self.min_rto, self.max_rto);
        self
    }
    /// Sets the retransmission limits.
    pub fn with_max_retransmits(mut self, data: u32, syn: u32) -> Self {
        self.max_retransmits = data;
        self.max_syn_retransmits = syn;
        self
    }
    /// Sets the delayed acknowledgment timeout.
    pub fn with_delayed_ack(mut self, delay: Duration) -> Self {
        self.delayed_ack = delay;
        self
    }
    /// Sets the `TIME-WAIT` duration.
    pub fn with_time_wait(mut self, duration: Duration) -> Self {
        self.time_wait = duration;
        self
    }
    /// Sets the `FIN-WAIT-2` timeout.
    pub fn with_fin_timeout(mut self, duration: Duration) -> Self {
        self.fin_timeout = duration;
        self
    }
    /// Sets keepalive probing.
    pub fn with_keepalive(mut self, keepalive: Option<Keepalive>) -> Self {
        self.keepalive = keepalive;
        self
    }
    /// Sets which options are negotiated.
    pub fn with_options(mut self, timestamps: bool, sack: bool, window_scale: bool) -> Self {
        self.timestamps = timestamps;
        self.sack = sack;
        self.window_scale = window_scale;
        self
    }
    /// Sets the congestion control.
    pub fn with_congestion(mut self, factory: CongestionFactory) -> Self {
        self.congestion = factory;
        self
    }
}

/// Keepalive probing of a connection that received nothing for a while.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct Keepalive {
    /// Silence before the first probe.
    pub idle: Duration,
    /// Time between unanswered probes.
    pub interval: Duration,
    /// Unanswered probes after which the connection is reset.
    pub probes: u32,
}
impl Default for Keepalive {
    fn default() -> Self {
        Self {
            idle: Duration::from_secs(600),
            interval: Duration::from_secs(75),
            probes: 9,
        }
    }
}
impl Keepalive {
    /// Probing after `idle`, every `interval`, giving up after `probes`.
    pub fn new(idle: Duration, interval: Duration, probes: u32) -> Self {
        Self {
            idle,
            interval,
            probes: probes.max(1),
        }
    }
}

/// A connection's slot index and generation, valid across threads.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) struct ConnId {
    pub(crate) slot: u32,
    pub(crate) generation: u32,
}

/// A connection's two ends, as seen from the stack. Received segments
/// travel from `remote` to `local`; sent ones the other way. For a
/// connection the application opened through the device, `local` is the
/// address it connected to, which the stack answers as.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) struct FlowKey {
    /// The peer: the application, or the host the stack connected to.
    pub(crate) remote: SocketAddr,
    /// The stack's side.
    pub(crate) local: SocketAddr,
}

/// What the engine's side sends to the loop, outside the data stream.
#[derive(Debug)]
pub(crate) enum Control {
    /// The offer was accepted; receive buffers should honor `headroom`.
    Accept(ConnId, usize),
    /// The offer was rejected (or dropped unanswered, as `Io`).
    Reject(ConnId, FlowErrorKind),
    /// The engine read enough to make a window update worthwhile.
    WindowUpdate(ConnId),
    /// Buffered bytes across connections fell below the pressure mark.
    PressureRelieved,
    /// The receive half is gone.
    ReceiverGone(ConnId),
    /// The sender has local room but needs a larger share of the stack.
    WaitForShare(ConnId),
    /// The send half is gone without closing: the connection is aborted.
    SendDropped(ConnId),
    /// Open a connection.
    Connect(Box<halves::DialRequest>),
}

/// Data the engine sends to the application, in order.
#[derive(Debug)]
pub(crate) struct Outgoing {
    pub(crate) id: ConnId,
    pub(crate) item: SendItem,
}
#[derive(Debug)]
pub(crate) enum SendItem {
    Data(SharedBuf),
    Fin,
}
