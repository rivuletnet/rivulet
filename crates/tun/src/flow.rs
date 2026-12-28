//! A TUN interface the platform moves packets for with calls instead of a
//! descriptor (iOS: `NEPacketTunnelFlow`): the platform hands in the packets
//! it reads with a [`PacketFeeder`], and the stack's packets go out through
//! the platform's [`PacketWriter`]. One queue of bare IP packets, no offload.
//! The platform owns the interface, its addresses, routes and DNS; nothing
//! here changes the system.
//!
//! The stack waits on a Unix socket pair, as for any device: a token in it
//! means packets are waiting. The direction into the stack holds a bounded
//! number of packets; when it is full, [`PacketFeeder::feed`] waits for room,
//! so the platform reads no more than the stack takes (queues wait, they do
//! not drop). The direction out never waits: the platform's write takes every
//! packet at once.
use crate::{Error, Tun, TunConfig, device};
use rivulet_core::{
    buf::BufPool,
    packet::{Offload, OffloadCaps, Packet, Readiness},
};
use std::{
    collections::VecDeque,
    fmt,
    io::{self, Read, Write},
    os::{
        fd::{AsFd, BorrowedFd},
        unix::net::UnixStream,
    },
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

/// Packets the direction into the stack holds before
/// [`PacketFeeder::feed`] waits: about 750 KB at an MTU of 1500, little
/// next to a network extension's memory limit.
pub const FLOW_CAPACITY: usize = 512;
/// Bytes the direction into the stack holds before [`PacketFeeder::feed`]
/// waits, whichever of this and [`FLOW_CAPACITY`] comes first: at the MTU
/// of 9000 iOS interfaces often have, 512 packets would be 4.6 MB.
pub const FLOW_BYTES: usize = 1 << 20;

/// Where the stack's packets go (iOS: `NEPacketTunnelFlow.writePackets`).
pub trait PacketWriter: Send + Sync + 'static {
    /// Writes `packets`, whole IP packets without offload, each in the parts
    /// of [`Packet::buf`] and [`Packet::tail`]. Called on the stack's
    /// thread; it must not wait for long. A packet it cannot write is lost,
    /// as on a full device.
    fn write_packets(&self, packets: &[Packet]);
}

/// Creates the two ends of a packet flow: the interface, to open with
/// [`crate::Tun::from_flow`], and the platform's feeder. The flow closes
/// when the interface is gone or [`PacketFeeder::close`] is called.
pub fn packet_flow(writer: Arc<dyn PacketWriter>) -> io::Result<(PacketFlow, PacketFeeder)> {
    let (poll, ctl) = UnixStream::pair()?;
    poll.set_nonblocking(true)?;
    ctl.set_nonblocking(true)?;
    let shared = Arc::new(Shared {
        state: Mutex::default(),
        room: Condvar::new(),
        poll,
        ctl,
        writer,
    });
    Ok((
        PacketFlow {
            shared: shared.clone(),
        },
        PacketFeeder { shared },
    ))
}

struct Shared {
    state: Mutex<State>,
    /// Signalled when packets are taken or the flow closes.
    room: Condvar,
    /// The stack's readiness: readable while a token is in it.
    poll: UnixStream,
    /// Where the token is written.
    ctl: UnixStream,
    writer: Arc<dyn PacketWriter>,
}

#[derive(Default)]
struct State {
    /// Read by the platform, waiting for the stack.
    waiting: VecDeque<Vec<u8>>,
    /// The bytes of `waiting`.
    bytes: usize,
    /// Whether the token is in `poll`.
    readable: bool,
    closed: bool,
}

impl State {
    /// Whether the direction into the stack takes no more for now; an
    /// empty one takes any packet.
    fn full(&self) -> bool {
        !self.waiting.is_empty()
            && (self.waiting.len() >= FLOW_CAPACITY || self.bytes >= FLOW_BYTES)
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn close(&self) {
        let mut state = self.lock();
        state.closed = true;
        state.waiting.clear();
        state.bytes = 0;
        drop(state);
        self.room.notify_all();
    }
}

/// The interface's end of a packet flow, until [`crate::Tun::from_flow`]
/// takes it. Dropping it closes the flow.
pub struct PacketFlow {
    shared: Arc<Shared>,
}

impl fmt::Debug for PacketFlow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PacketFlow").finish_non_exhaustive()
    }
}

impl Drop for PacketFlow {
    fn drop(&mut self) {
        self.shared.close();
    }
}

/// The platform's end of a packet flow: hands the stack the packets the
/// platform reads (iOS: what `NEPacketTunnelFlow.readPackets` delivers).
pub struct PacketFeeder {
    shared: Arc<Shared>,
}

impl fmt::Debug for PacketFeeder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PacketFeeder").finish_non_exhaustive()
    }
}

impl PacketFeeder {
    /// Hands `packets` to the stack, waiting while the direction is full
    /// ([`FLOW_CAPACITY`], [`FLOW_BYTES`]). Returns `false`, dropping what is left, once the
    /// flow is closed: the platform stops reading then. Packets larger than
    /// the interface's MTU are dropped when the stack reads them.
    pub fn feed(&self, packets: impl IntoIterator<Item = Vec<u8>>) -> bool {
        let shared = &*self.shared;
        let mut state = shared.lock();
        for packet in packets {
            while state.full() && !state.closed {
                state = shared
                    .room
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            if state.closed {
                return false;
            }
            state.bytes += packet.len();
            state.waiting.push_back(packet);
            if !state.readable {
                // One byte fits in the empty socket buffer.
                let _ = (&shared.ctl).write(&[1]);
                state.readable = true;
            }
        }
        !state.closed
    }

    /// Closes the flow: a waiting [`PacketFeeder::feed`] returns `false`,
    /// and so does every later one. The stack sees no more packets.
    pub fn close(&self) {
        self.shared.close();
    }

    /// Whether the flow is closed.
    pub fn is_closed(&self) -> bool {
        self.shared.lock().closed
    }
}

impl Tun {
    /// Takes over an interface whose packets the platform moves with
    /// calls instead of a descriptor (iOS: `NEPacketTunnelFlow`), from
    /// [`packet_flow`]: bare IP packets, one queue, no offload. As with
    /// [`Tun::from_fd`], nothing here changes the system; `name` is what
    /// messages call the interface and `mtu` the MTU the platform set.
    pub fn from_flow(flow: PacketFlow, name: &str, mtu: u16) -> Result<Self, Error> {
        if mtu < 576 {
            return Err(Error::InvalidConfig(format!("MTU {mtu} is below 576")));
        }
        let device = Device::new(
            flow,
            name.to_owned(),
            usize::from(mtu),
            TunConfig::default().headroom,
        );
        Ok(Self {
            device: device::Device::Flow(Arc::new(device)),
        })
    }
}

/// A [`PacketFlow`] opened as an interface.
#[derive(Debug)]
pub(crate) struct Device {
    flow: PacketFlow,
    name: String,
    mtu: usize,
    headroom: usize,
}

impl Device {
    pub(crate) fn new(flow: PacketFlow, name: String, mtu: usize, headroom: usize) -> Self {
        Self {
            flow,
            name,
            mtu,
            headroom,
        }
    }
    pub(crate) fn name(&self) -> &str {
        &self.name
    }
    /// It has none that is known here.
    pub(crate) fn index(&self) -> u32 {
        0
    }
    pub(crate) fn mtu(&self) -> usize {
        self.mtu
    }
    pub(crate) fn offload(&self) -> OffloadCaps {
        OffloadCaps::default()
    }
    pub(crate) fn queue_count(&self) -> usize {
        1
    }
    pub(crate) fn headroom(&self) -> usize {
        self.headroom
    }
    fn shared(&self) -> &Shared {
        &self.flow.shared
    }
}

/// The single queue of a [`Device`].
#[derive(Debug)]
pub(crate) struct Queue {
    device: Arc<Device>,
    pool: BufPool,
    /// Taken from the flow, reused for the next read.
    taken: Vec<Vec<u8>>,
    dropped: u64,
}

impl Queue {
    pub(crate) fn new(device: Arc<Device>, _: usize, pool: BufPool) -> Self {
        Self {
            device,
            pool,
            taken: Vec::new(),
            dropped: 0,
        }
    }
    pub(crate) fn index(&self) -> usize {
        0
    }
    pub(crate) fn dropped(&self) -> u64 {
        self.dropped
    }
    pub(crate) fn send_retry_after(&self) -> Option<Duration> {
        None
    }
    pub(crate) fn offload(&self) -> OffloadCaps {
        OffloadCaps::default()
    }
    pub(crate) fn mtu(&self) -> usize {
        self.device.mtu
    }
    pub(crate) fn readiness(&self) -> Readiness<'_> {
        Readiness::Fd(self.poll())
    }
    fn poll(&self) -> BorrowedFd<'_> {
        self.device.shared().poll.as_fd()
    }

    pub(crate) fn try_recv(&mut self, out: &mut Vec<Packet>, max: usize) -> io::Result<usize> {
        let shared = self.device.shared();
        {
            let mut state = shared.lock();
            let n = max.min(state.waiting.len());
            let was_full = state.full();
            self.taken.extend(state.waiting.drain(..n));
            state.bytes -= self.taken.iter().map(Vec::len).sum::<usize>();
            if state.waiting.is_empty() && state.readable {
                // Under the lock, so a token written for packets still
                // waiting is never drained.
                let mut sink = [0u8; 64];
                while matches!((&shared.poll).read(&mut sink), Ok(n) if n > 0) {}
                state.readable = false;
            }
            if was_full && n > 0 {
                shared.room.notify_all();
            }
        }
        let mut delivered = 0;
        for bytes in self.taken.drain(..) {
            if bytes.is_empty() || bytes.len() > self.device.mtu {
                self.dropped += 1;
                continue;
            }
            let mut buf = self.pool.allocate(self.device.headroom, bytes.len(), 0);
            if !buf.append(&bytes) {
                self.dropped += 1;
                continue;
            }
            out.push(Packet::new(buf, Offload::none()));
            delivered += 1;
        }
        if delivered == 0 && max > 0 {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        Ok(delivered)
    }

    pub(crate) fn try_send(&mut self, packets: &mut Vec<Packet>) -> io::Result<usize> {
        let n = packets.len();
        if n == 0 {
            return Ok(0);
        }
        // Offload the queue does not advertise: malformed, dropped.
        let before = packets.len();
        packets.retain(|p| p.offload == Offload::none());
        self.dropped += (before - packets.len()) as u64;
        if !packets.is_empty() && !self.device.shared().lock().closed {
            self.device.shared().writer.write_packets(packets);
        }
        packets.clear();
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::packet::PacketQueue;
    use std::{sync::mpsc, thread};

    /// Keeps what the stack writes.
    struct Sink(Mutex<mpsc::Sender<Vec<u8>>>);
    impl PacketWriter for Sink {
        fn write_packets(&self, packets: &[Packet]) {
            let tx = self.0.lock().unwrap();
            for packet in packets {
                let mut bytes = packet.buf.as_slice().to_vec();
                for part in &packet.tail {
                    bytes.extend_from_slice(part.as_slice());
                }
                tx.send(bytes).unwrap();
            }
        }
    }

    fn flow() -> (crate::Tun, PacketFeeder, mpsc::Receiver<Vec<u8>>) {
        let (tx, rx) = mpsc::channel();
        let (flow, feeder) = packet_flow(Arc::new(Sink(Mutex::new(tx)))).unwrap();
        let tun = crate::Tun::from_flow(flow, "flow", 1500).unwrap();
        (tun, feeder, rx)
    }

    fn readable(queue: &crate::TunQueue) -> bool {
        let Readiness::Fd(fd) = queue.readiness();
        let mut fds = [rustix::event::PollFd::new(
            &fd,
            rustix::event::PollFlags::IN,
        )];
        rustix::event::poll(&mut fds, Some(&rustix::event::Timespec::default())).unwrap() > 0
    }

    #[test]
    fn moves_packets_both_ways() {
        let (tun, feeder, written) = flow();
        assert_eq!(tun.name(), "flow");
        assert!(tun.is_platform());
        assert_eq!(tun.queue_count(), 1);
        assert_eq!(tun.offload(), OffloadCaps::default());
        assert!(tun.hand_over().is_err(), "nothing to hand over");
        let pool = BufPool::new(1 << 20);
        let mut queue = tun.queue(0, &pool).unwrap();
        let mut out = Vec::new();
        assert_eq!(
            queue.try_recv(&mut out, 8).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert!(!readable(&queue));
        // Larger than the MTU: dropped.
        assert!(feeder.feed([vec![0x45; 40], vec![0x60; 1500], vec![0x45; 1501]]));
        assert!(feeder.feed([vec![0x45; 20]]));
        assert!(readable(&queue));
        assert_eq!(queue.try_recv(&mut out, 2).unwrap(), 2);
        assert!(readable(&queue), "packets are still waiting");
        assert_eq!(queue.try_recv(&mut out, 8).unwrap(), 1);
        assert!(!readable(&queue));
        assert_eq!(
            out.iter().map(Packet::len).collect::<Vec<_>>(),
            [40, 1500, 20]
        );
        assert!(out[0].buf.headroom() >= crate::TunConfig::default().headroom);
        assert_eq!(queue.dropped(), 1);

        let mut packet = pool.allocate(0, 60, 0);
        assert!(packet.append(&[0x45; 60]));
        let mut sent = vec![Packet::new(packet, Offload::none())];
        assert_eq!(queue.try_send(&mut sent).unwrap(), 1);
        assert!(sent.is_empty());
        assert_eq!(written.try_recv().unwrap(), vec![0x45; 60]);
    }

    #[test]
    fn a_full_flow_waits_and_closing_releases_it() {
        let (tun, feeder, _written) = flow();
        let pool = BufPool::new(1 << 22);
        let mut queue = tun.queue(0, &pool).unwrap();
        let feeder = Arc::new(feeder);
        let (done_tx, done) = mpsc::channel();
        let feeding = {
            let feeder = feeder.clone();
            thread::spawn(move || {
                let ok = feeder.feed((0..FLOW_CAPACITY + 10).map(|_| vec![0x45; 20]));
                done_tx.send(ok).unwrap();
            })
        };
        // The feeder waits once the flow is full.
        assert!(done.recv_timeout(Duration::from_millis(200)).is_err());
        let mut out = Vec::new();
        assert_eq!(queue.try_recv(&mut out, 64).unwrap(), 64);
        assert!(done.recv_timeout(Duration::from_secs(5)).unwrap());
        feeding.join().unwrap();

        // Closing wakes a feeder waiting for room.
        let feeding = {
            let feeder = feeder.clone();
            thread::spawn(move || feeder.feed((0..FLOW_CAPACITY + 10).map(|_| vec![0x45; 20])))
        };
        thread::sleep(Duration::from_millis(50));
        feeder.close();
        assert!(!feeding.join().unwrap());
        assert!(feeder.is_closed());
        out.clear();
        assert_eq!(
            queue.try_recv(&mut out, 8).unwrap_err().kind(),
            io::ErrorKind::WouldBlock,
            "nothing is left once closed"
        );
    }

    #[test]
    fn large_packets_fill_the_flow_by_bytes() {
        let (tun, feeder, _written) = flow();
        let pool = BufPool::new(1 << 22);
        let mut queue = tun.queue(0, &pool).unwrap();
        let feeder = Arc::new(feeder);
        let (done_tx, done) = mpsc::channel();
        let feeding = {
            let feeder = feeder.clone();
            thread::spawn(move || {
                done_tx
                    .send(feeder.feed((0..200).map(|_| vec![0x45; 9000])))
                    .unwrap()
            })
        };
        // 1 MiB of 9000-byte packets is 117 of them, far below 512.
        assert!(done.recv_timeout(Duration::from_millis(200)).is_err());
        let mut out = Vec::new();
        let taken = queue.try_recv(&mut out, 512).unwrap_or(0);
        assert_eq!(taken, 0, "larger than the MTU of 1500: all dropped");
        assert_eq!(queue.dropped(), FLOW_BYTES.div_ceil(9000) as u64);
        assert!(done.recv_timeout(Duration::from_secs(5)).unwrap());
        feeding.join().unwrap();
    }

    #[test]
    fn the_flow_closes_with_the_interface() {
        let (tun, feeder, _written) = flow();
        let pool = BufPool::new(1 << 20);
        let queue = tun.queue(0, &pool).unwrap();
        drop(tun);
        assert!(!feeder.is_closed(), "a queue keeps the interface");
        drop(queue);
        assert!(feeder.is_closed());
        assert!(!feeder.feed([vec![0x45; 20]]));
    }
}
