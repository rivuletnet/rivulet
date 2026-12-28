//! Batched IP packet I/O between a packet device (a TUN queue, an in-memory
//! test device) and a userspace network stack.
//!
//! The interface is non-blocking and readiness-based rather than `Future`-based:
//! the stack runs its own event loop on dedicated threads (epoll on Linux,
//! kqueue on Apple platforms, event objects on Windows) and registers each queue's [`Readiness`] there.
//! Every call moves a whole batch so that one system call can carry many
//! packets.
//!
//! Devices and stacks depend only on this module, never on each other.
use crate::buf::{Buf, SharedBuf};
#[cfg(unix)]
use std::os::fd::{BorrowedFd, RawFd};
#[cfg(windows)]
use std::os::windows::io::BorrowedHandle;
use std::{io, time::Duration};

/// Segmentation requested of or performed by the device for one packet,
/// matching the Linux `virtio_net_hdr` GSO types.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum GsoKind {
    /// A TCP over IPv4 super-segment.
    TcpV4,
    /// A TCP over IPv6 super-segment.
    TcpV6,
    /// A UDP super-datagram split by payload size (USO).
    Udp,
}

/// Generic segmentation metadata for a packet larger than the device MTU.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Gso {
    /// Segment type.
    pub kind: GsoKind,
    /// Length of the IP plus transport headers at the start of the packet.
    pub header_len: u16,
    /// Payload bytes per resulting segment.
    pub segment_size: u16,
}

/// A transport checksum left for the device to compute, matching the Linux
/// `VIRTIO_NET_HDR_F_NEEDS_CSUM` semantics.
///
/// When sending with this set, the checksum field at `start + offset` must
/// hold the folded pseudo-header checksum, not complemented (Linux
/// `CHECKSUM_PARTIAL`); the device adds the sum over `start..` and stores the
/// complement. On receive the field holds the same partial value.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ChecksumOffload {
    /// Offset from the start of the packet where checksumming starts.
    pub start: u16,
    /// Offset from `start` where the 16-bit checksum is stored.
    pub offset: u16,
}

/// Offload metadata carried with a packet in either direction.
///
/// The metadata describes the whole packet: [`Packet::buf`] followed by
/// [`Packet::tail`]. Offsets ([`ChecksumOffload::start`],
/// [`Gso::header_len`]) count from the start of `buf`, and the checksum and
/// segmentation cover the tail's bytes too. The headers they point at must
/// lie within `buf`.
///
/// On receive, `gso` describes a coalesced super-packet the device delivered
/// (GRO), and a present `checksum` means the transport checksum was not
/// verified and is partial. On send, they request segmentation and checksum
/// computation from the device. Both are `None` when the device lacks the
/// capability (see [`OffloadCaps`]).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub struct Offload {
    /// Segmentation, if the packet exceeds the MTU.
    pub gso: Option<Gso>,
    /// Checksum left to compute or verify.
    pub checksum: Option<ChecksumOffload>,
}

impl Offload {
    /// No offload: a single MTU-sized packet with complete checksums.
    pub const fn none() -> Self {
        Self {
            gso: None,
            checksum: None,
        }
    }
    /// Sets segmentation metadata.
    pub const fn with_gso(mut self, gso: Gso) -> Self {
        self.gso = Some(gso);
        self
    }
    /// Sets checksum metadata.
    pub const fn with_checksum(mut self, checksum: ChecksumOffload) -> Self {
        self.checksum = Some(checksum);
        self
    }
}

/// Most parts a packet's tail has, so a device can pass a packet in a
/// scatter list of fixed size.
pub const TAIL_PARTS: usize = 8;

/// One IP packet: the bytes start at the IP header.
///
/// The packet is [`Packet::buf`] followed by the parts of [`Packet::tail`].
/// A stack that keeps payload for retransmission sends it as a tail, views
/// shared with its send buffer (several when the payload spans several of
/// its chunks, at most [`TAIL_PARTS`]), and builds only the headers in
/// `buf`; the device writes all parts in order (for example with one
/// `writev`), so the payload is never copied into a packet buffer. Every
/// device supports a tail. Received packets never have one.
#[derive(Debug)]
pub struct Packet {
    /// The packet, or its first part when there is a tail. Headroom in front
    /// of it lets a stack prepend headers in place; a device may also use it
    /// for its own framing. Holds at least the IP and transport headers when
    /// there is a tail.
    pub buf: Buf,
    /// Bytes that follow `buf` on the wire, typically the payload, in
    /// order; never more than [`TAIL_PARTS`] parts, none of them empty.
    pub tail: Vec<SharedBuf>,
    /// Offload metadata, covering `buf` and `tail` together.
    pub offload: Offload,
}

impl Packet {
    /// A packet held entirely in `buf`.
    pub fn new(buf: Buf, offload: Offload) -> Self {
        Self {
            buf,
            tail: Vec::new(),
            offload,
        }
    }
    /// A packet made of `buf` followed by `tail`. An empty tail is dropped.
    pub fn with_tail(buf: Buf, tail: SharedBuf, offload: Offload) -> Self {
        Self::with_tails(buf, vec![tail], offload)
    }
    /// A packet made of `buf` followed by the parts of `tail`, in order.
    /// Empty parts are dropped.
    ///
    /// # Panics
    ///
    /// With more than [`TAIL_PARTS`] non-empty parts.
    pub fn with_tails(buf: Buf, mut tail: Vec<SharedBuf>, offload: Offload) -> Self {
        tail.retain(|part| !part.is_empty());
        assert!(tail.len() <= TAIL_PARTS, "a tail of {} parts", tail.len());
        Self { buf, tail, offload }
    }
    /// The tail's length.
    pub fn tail_len(&self) -> usize {
        self.tail.iter().map(SharedBuf::len).sum()
    }
    /// Total length on the wire: `buf` plus the tail.
    pub fn len(&self) -> usize {
        self.buf.as_slice().len() + self.tail_len()
    }
    /// Whether the packet has no bytes at all.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// The parts in wire order: `buf`, then the tail's.
    pub fn parts(&self) -> impl Iterator<Item = &[u8]> {
        std::iter::once(self.buf.as_slice()).chain(self.tail.iter().map(SharedBuf::as_slice))
    }
    /// Copies the whole packet into one vector, for tests and diagnostics.
    pub fn to_vec(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.len());
        for part in self.parts() {
            out.extend_from_slice(part);
        }
        out
    }
}

/// What a queue's device can offload.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub struct OffloadCaps {
    /// Accepts and delivers TCP super-segments.
    pub tcp_gso: bool,
    /// Accepts and delivers UDP super-datagrams.
    pub udp_gso: bool,
    /// Computes and verifies transport checksums.
    pub checksum: bool,
    /// Largest packet, including GSO super-packets, the queue handles.
    pub max_packet: usize,
}

/// How a stack learns that a queue may make progress.
#[derive(Debug)]
pub enum Readiness<'a> {
    /// A descriptor to register with the stack's poller; readable means
    /// [`PacketQueue::try_recv`] may succeed, writable means
    /// [`PacketQueue::try_send`] may.
    #[cfg(unix)]
    Fd(BorrowedFd<'a>),
    /// An auto-reset event object, signalled when [`PacketQueue::try_recv`]
    /// or [`PacketQueue::try_send`] may succeed again. It does not say which.
    #[cfg(windows)]
    Event(BorrowedHandle<'a>),
}

/// One queue of a packet device. Linux multi-queue TUN devices expose one per
/// stack thread; other devices expose a single queue.
///
/// Both operations are non-blocking: when nothing can be done they return an
/// error of kind [`io::ErrorKind::WouldBlock`], and the stack waits on
/// [`PacketQueue::readiness`].
pub trait PacketQueue: Send + 'static {
    /// Offload capabilities negotiated when the queue was opened.
    fn offload(&self) -> OffloadCaps;
    /// Device MTU in bytes, excluding GSO super-packets.
    fn mtu(&self) -> usize;
    /// Appends up to `max` received packets to `out` and returns how many.
    /// Packet buffers come from the queue's own pool with the headroom it was
    /// configured with.
    fn try_recv(&mut self, out: &mut Vec<Packet>, max: usize) -> io::Result<usize>;
    /// Sends packets from the front of `packets`, removing the ones written,
    /// and returns how many were written. A packet the device rejects as
    /// malformed is dropped and counted as written; when the device is full
    /// the call stops early, returning the count so far, or
    /// [`io::ErrorKind::WouldBlock`] if it wrote none.
    fn try_send(&mut self, packets: &mut Vec<Packet>) -> io::Result<usize>;
    /// The readiness source to wait on.
    fn readiness(&self) -> Readiness<'_>;
    /// When the last [`PacketQueue::try_send`] stopped because the device is
    /// pacing writes rather than because it is full, how long to wait before
    /// sending again. Writability of the readiness source does not signal the
    /// end of pacing, so the stack must also wake on this timer. Devices that
    /// never pace return `None`, the default.
    fn send_retry_after(&self) -> Option<Duration> {
        None
    }
}

/// Raw descriptor of a [`Readiness::Fd`], for pollers that take raw fds.
#[cfg(unix)]
impl Readiness<'_> {
    /// Returns the raw descriptor.
    pub fn raw_fd(&self) -> RawFd {
        use std::os::fd::AsRawFd;
        match self {
            Readiness::Fd(fd) => fd.as_raw_fd(),
        }
    }
}
