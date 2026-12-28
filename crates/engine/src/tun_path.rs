//! The packet queue a TUN stack runs on, which an upgrade splits between two
//! processes.
//!
//! Normally it is the TUN device itself. During an upgrade both processes
//! hold the device: the new one reads every packet from it and handles the
//! new flows, and passes the packets of the flows the old process still
//! carries ([`OldFlows`], by their five-tuple) to the old one over a
//! datagram socket. The old process reads them from that socket instead of
//! the device. On Windows its replies take the reverse path. ICMP and
//! fragments are never passed on.
//!
//! Each datagram is one packet behind a small header with its offload
//! metadata, so a coalesced super-packet arrives as the device delivered it.
use rivulet_core::{
    buf::BufPool,
    packet::{ChecksumOffload, Gso, GsoKind, Offload, OffloadCaps, Packet, PacketQueue, Readiness},
};
use rivulet_netstack::stack::{FlowProtocol, FlowTuple};
use rivulet_tun::TunQueue;
use std::{
    collections::HashSet,
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{
        Arc, PoisonError, RwLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

mod peer;
pub(crate) use peer::Peer;

/// Header in front of each passed packet.
const HEADER_LEN: usize = 12;
/// Format of the header.
const HEADER_VERSION: u8 = 1;
/// Largest packet passed on.
const MAX_PACKET: usize = 65_535 + HEADER_LEN;

/// The flows the old process still carries, by the addresses of the
/// packets they receive.
#[derive(Debug, Default)]
pub(crate) struct OldFlows {
    /// Set while the set may be non-empty, so the common case costs one load.
    active: AtomicBool,
    flows: RwLock<HashSet<FlowTuple>>,
    /// Packets passed on so far.
    pub passed: AtomicU64,
}

impl OldFlows {
    /// Replaces the set.
    pub fn set(&self, flows: impl IntoIterator<Item = FlowTuple>) {
        let mut set = self.flows.write().unwrap_or_else(PoisonError::into_inner);
        set.clear();
        set.extend(flows);
        self.active.store(!set.is_empty(), Ordering::Release);
    }
    /// Empties the set: the old process is gone.
    pub fn clear(&self) {
        self.set([]);
    }
    /// Number of flows in the set.
    pub fn len(&self) -> usize {
        self.flows
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
    fn active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }
}

/// Where a TUN stack's packets come from and go.
#[derive(Debug)]
pub(crate) struct TunPath {
    device: TunQueue,
    mode: Mode,
}

#[derive(Debug)]
enum Mode {
    /// Everything from and to the device.
    Device,
    /// The new process: packets of `old`'s flows go to `peer`.
    Split { peer: Arc<Peer>, old: Arc<OldFlows> },
    /// The old process: packets come from `peer`, answers go to the device.
    Drain {
        peer: Arc<Peer>,
        pool: BufPool,
        headroom: usize,
    },
}

impl TunPath {
    /// The device alone.
    pub fn device(device: TunQueue) -> Self {
        Self {
            device,
            mode: Mode::Device,
        }
    }
    /// Reads the device, passing the packets of `old`'s flows to `peer`.
    pub fn split(device: TunQueue, peer: Arc<Peer>, old: Arc<OldFlows>) -> Self {
        Self {
            device,
            mode: Mode::Split { peer, old },
        }
    }
    /// Reads the packets the new process passes on `peer`, allocated from
    /// `pool` with `headroom`, and writes to the device.
    pub fn drain(device: TunQueue, peer: Arc<Peer>, pool: BufPool, headroom: usize) -> Self {
        #[cfg(windows)]
        let device = {
            let mut device = device;
            device.detach();
            device
        };
        Self {
            device,
            mode: Mode::Drain {
                peer,
                pool,
                headroom,
            },
        }
    }
}

impl PacketQueue for TunPath {
    fn offload(&self) -> OffloadCaps {
        self.device.offload()
    }

    fn mtu(&self) -> usize {
        self.device.mtu()
    }

    fn try_recv(&mut self, out: &mut Vec<Packet>, max: usize) -> io::Result<usize> {
        match &self.mode {
            Mode::Device => self.device.try_recv(out, max),
            Mode::Split { peer, old } => {
                let start = out.len();
                let n = self.device.try_recv(out, max)?;
                if !old.active() {
                    return Ok(n);
                }
                let flows = old.flows.read().unwrap_or_else(PoisonError::into_inner);
                let mut kept = start;
                for i in start..out.len() {
                    let tuple = tuple_of(out[i].buf.as_slice());
                    if tuple.is_some_and(|t| flows.contains(&t)) {
                        // A full socket drops the packet; the flow retransmits.
                        let _ = send(peer, &out[i]);
                        old.passed.fetch_add(1, Ordering::Relaxed);
                    } else {
                        out.swap(kept, i);
                        kept += 1;
                    }
                }
                out.truncate(kept);
                Ok(kept - start)
            }
            Mode::Drain {
                peer,
                pool,
                headroom,
            } => {
                let mut n = 0;
                while n < max {
                    match receive(peer, pool, *headroom) {
                        Ok(Some(packet)) => {
                            out.push(packet);
                            n += 1;
                        }
                        // Malformed: skipped.
                        Ok(None) => {}
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock && n > 0 => break,
                        Err(e) => return Err(e),
                    }
                }
                Ok(n)
            }
        }
    }

    fn try_send(&mut self, packets: &mut Vec<Packet>) -> io::Result<usize> {
        #[cfg(windows)]
        if let Mode::Drain { peer, .. } = &self.mode {
            let mut sent = 0;
            for packet in packets.iter() {
                if let Err(e) = send(peer, packet) {
                    if sent == 0 {
                        return Err(e);
                    }
                    break;
                }
                sent += 1;
            }
            packets.drain(..sent);
            return Ok(sent);
        }
        self.device.try_send(packets)
    }

    fn readiness(&self) -> Readiness<'_> {
        match &self.mode {
            Mode::Device | Mode::Split { .. } => self.device.readiness(),
            Mode::Drain { peer, .. } => peer.readiness(),
        }
    }

    fn send_retry_after(&self) -> Option<Duration> {
        match self.mode {
            Mode::Device | Mode::Split { .. } => self.device.send_retry_after(),
            // Writability of the socket says nothing about the device.
            Mode::Drain { .. } => self
                .device
                .send_retry_after()
                .or(Some(Duration::from_millis(1))),
        }
    }
}

/// The five-tuple of a TCP or UDP packet, unless it is a fragment.
pub(crate) fn tuple_of(packet: &[u8]) -> Option<FlowTuple> {
    let (protocol, src, dst, transport) = match packet.first()? >> 4 {
        4 => {
            let ihl = usize::from(packet.first()? & 0x0f) * 4;
            // More fragments, or a fragment offset: no ports to look at.
            let fragment = u16::from_be_bytes([*packet.get(6)?, *packet.get(7)?]);
            if fragment & 0x3fff != 0 || ihl < 20 {
                return None;
            }
            let src: [u8; 4] = packet.get(12..16)?.try_into().ok()?;
            let dst: [u8; 4] = packet.get(16..20)?.try_into().ok()?;
            (
                *packet.get(9)?,
                IpAddr::V4(Ipv4Addr::from(src)),
                IpAddr::V4(Ipv4Addr::from(dst)),
                packet.get(ihl..)?,
            )
        }
        6 => {
            let src: [u8; 16] = packet.get(8..24)?.try_into().ok()?;
            let dst: [u8; 16] = packet.get(24..40)?.try_into().ok()?;
            // Extension headers (fragments among them) are not followed.
            (
                *packet.get(6)?,
                IpAddr::V6(Ipv6Addr::from(src)),
                IpAddr::V6(Ipv6Addr::from(dst)),
                packet.get(40..)?,
            )
        }
        _ => return None,
    };
    let protocol = match protocol {
        6 => FlowProtocol::Tcp,
        17 => FlowProtocol::Udp,
        _ => return None,
    };
    let sport = u16::from_be_bytes([*transport.first()?, *transport.get(1)?]);
    let dport = u16::from_be_bytes([*transport.get(2)?, *transport.get(3)?]);
    Some(FlowTuple {
        protocol,
        source: SocketAddr::new(src, sport),
        destination: SocketAddr::new(dst, dport),
    })
}

fn encode_header(offload: &Offload) -> Option<[u8; HEADER_LEN]> {
    let mut header = [0u8; HEADER_LEN];
    header[0] = HEADER_VERSION;
    if let Some(gso) = offload.gso {
        header[1] |= 1;
        header[2] = match gso.kind {
            GsoKind::TcpV4 => 1,
            GsoKind::TcpV6 => 2,
            GsoKind::Udp => 3,
            _ => return None,
        };
        header[4..6].copy_from_slice(&gso.header_len.to_be_bytes());
        header[6..8].copy_from_slice(&gso.segment_size.to_be_bytes());
    }
    if let Some(checksum) = offload.checksum {
        header[1] |= 2;
        header[8..10].copy_from_slice(&checksum.start.to_be_bytes());
        header[10..12].copy_from_slice(&checksum.offset.to_be_bytes());
    }
    Some(header)
}

fn decode_header(header: &[u8]) -> Option<Offload> {
    if header.len() < HEADER_LEN || header[0] != HEADER_VERSION {
        return None;
    }
    let word = |at: usize| u16::from_be_bytes([header[at], header[at + 1]]);
    let mut offload = Offload::none();
    if header[1] & 1 != 0 {
        let kind = match header[2] {
            1 => GsoKind::TcpV4,
            2 => GsoKind::TcpV6,
            3 => GsoKind::Udp,
            _ => return None,
        };
        offload = offload.with_gso(Gso {
            kind,
            header_len: word(4),
            segment_size: word(6),
        });
    }
    if header[1] & 2 != 0 {
        offload = offload.with_checksum(ChecksumOffload {
            start: word(8),
            offset: word(10),
        });
    }
    Some(offload)
}

/// In an old process with several stacks: forwards what the new process
/// passes on one socket to the stack whose flow each packet is, over a
/// socket of that stack's own (the other end of its [`TunPath::drain`]).
/// The new process passes all packets on one socket whatever the number of
/// stacks on either side; the packets of a flow no stack lists are dropped.
/// Stops when dropped.
#[derive(Debug)]
pub(crate) struct Dispatch {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    #[cfg(windows)]
    writer: Option<std::sync::mpsc::Sender<TunQueue>>,
}

impl Dispatch {
    /// Write old stacks' replies to the only active Wintun session.
    #[cfg(windows)]
    pub fn replies(peer: Arc<Peer>, headroom: usize, pool: BufPool) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let waiter = rivulet_windows::event::Waiter::new()?;
        let (writer, queue) = std::sync::mpsc::channel::<TunQueue>();
        let thread = std::thread::Builder::new()
            .name("rivulet-tun-replies".into())
            .spawn(move || {
                let mut packets = Vec::with_capacity(1);
                let Ok(mut queue) = queue.recv() else { return };
                while !flag.load(Ordering::Acquire) {
                    match receive(&peer, &pool, headroom) {
                        Ok(Some(packet)) => {
                            packets.push(packet);
                            let _ = queue.try_send(&mut packets);
                            packets.clear();
                        }
                        Ok(None) => {}
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            if peer.wait(&waiter).is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
            writer: Some(writer),
        })
    }

    #[cfg(windows)]
    pub fn activate(&mut self, queue: TunQueue) -> Result<(), String> {
        self.writer
            .take()
            .ok_or("missing Wintun writer")?
            .send(queue)
            .map_err(|_| "Wintun writer exited".to_owned())
    }
    /// Starts forwarding from `peer`: to `stacks[owners[flow]]`.
    pub fn start(
        peer: Arc<Peer>,
        owners: std::collections::HashMap<FlowTuple, usize>,
        stacks: Vec<Peer>,
    ) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        // The dispatcher alone reads `peer`: it blocks, waking now and then
        // to see whether it should stop.
        peer.set_blocking(Duration::from_millis(100))?;
        let thread = std::thread::Builder::new()
            .name("rivulet-tun-drain".into())
            .spawn(move || {
                let mut buf = vec![0u8; MAX_PACKET];
                while !flag.load(Ordering::Acquire) {
                    let n = match peer.recv_blocking(&mut buf) {
                        Ok(n) => n,
                        Err(e)
                            if matches!(
                                e.kind(),
                                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                            ) =>
                        {
                            continue;
                        }
                        Err(_) => return,
                    };
                    let owner = buf
                        .get(HEADER_LEN..n)
                        .and_then(tuple_of)
                        .and_then(|t| owners.get(&t));
                    if let Some(&i) = owner {
                        // A full socket drops the packet; the flow retransmits.
                        let _ = stacks[i].send(&[io::IoSlice::new(&buf[..n])]);
                    }
                }
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
            #[cfg(windows)]
            writer: None,
        })
    }
}

impl Drop for Dispatch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        #[cfg(windows)]
        self.writer.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Passes one packet on.
fn send(peer: &Peer, packet: &Packet) -> io::Result<()> {
    let Some(header) = encode_header(&packet.offload) else {
        return Ok(());
    };
    let mut parts = vec![
        #[cfg(windows)]
        io::IoSlice::new(&peer.token),
        io::IoSlice::new(&header),
    ];
    parts.extend(packet.parts().map(io::IoSlice::new));
    peer.send(&parts)
}

/// Receives one passed packet; `None` for a malformed one.
fn receive(peer: &Peer, pool: &BufPool, headroom: usize) -> io::Result<Option<Packet>> {
    let mut buf = pool.allocate(headroom, MAX_PACKET, 0);
    peer.recv(&mut buf)?;
    let Some(offload) = decode_header(buf.as_slice()) else {
        return Ok(None);
    };
    buf.advance(HEADER_LEN);
    Ok(Some(Packet::new(buf, offload)))
}

/// Encodes a packet as it is passed on, for tests.
#[cfg(all(test, unix))]
fn encode(packet: &Packet) -> Vec<u8> {
    let mut out = encode_header(&packet.offload).unwrap().to_vec();
    out.extend(packet.to_vec());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ipv4_tcp(src: [u8; 4], sport: u16, dst: [u8; 4], dport: u16) -> Vec<u8> {
        let mut p = vec![0u8; 40];
        p[0] = 0x45;
        p[9] = 6;
        p[12..16].copy_from_slice(&src);
        p[16..20].copy_from_slice(&dst);
        p[20..22].copy_from_slice(&sport.to_be_bytes());
        p[22..24].copy_from_slice(&dport.to_be_bytes());
        p
    }

    #[cfg(unix)]
    #[test]
    fn the_dispatcher_forwards_each_flow_to_its_stack() {
        let (new_side, old_side) = Peer::pair().unwrap();
        let (a_here, a_there) = Peer::pair().unwrap();
        let (b_here, b_there) = Peer::pair().unwrap();
        let flow = |port| tuple_of(&ipv4_tcp([10, 0, 0, 1], port, [1, 1, 1, 1], 443)).unwrap();
        let owners = std::collections::HashMap::from([(flow(1000), 0), (flow(2000), 1)]);
        let dispatch = Dispatch::start(Arc::new(old_side), owners, vec![a_there, b_there]).unwrap();
        for port in [2000, 3000, 1000] {
            let mut datagram = encode_header(&Offload::none()).unwrap().to_vec();
            datagram.extend(ipv4_tcp([10, 0, 0, 1], port, [1, 1, 1, 1], 443));
            new_side.send(&[io::IoSlice::new(&datagram)]).unwrap();
        }
        let got = |socket: &Peer| {
            socket.set_blocking(Duration::from_secs(2)).unwrap();
            let mut buf = [0u8; 128];
            let n = socket.recv_blocking(&mut buf).unwrap();
            tuple_of(&buf[HEADER_LEN..n]).unwrap().source.port()
        };
        assert_eq!(got(&a_here), 1000);
        assert_eq!(got(&b_here), 2000);
        // Port 3000 belongs to no stack: dropped.
        a_here.set_blocking(Duration::from_millis(200)).unwrap();
        assert!(a_here.recv_blocking(&mut [0u8; 128]).is_err());
        drop(dispatch);
    }

    #[test]
    fn tuples_of_packets() {
        let p = ipv4_tcp([10, 0, 0, 1], 5000, [1, 1, 1, 1], 443);
        assert_eq!(
            tuple_of(&p),
            Some(FlowTuple {
                protocol: FlowProtocol::Tcp,
                source: "10.0.0.1:5000".parse().unwrap(),
                destination: "1.1.1.1:443".parse().unwrap(),
            })
        );
        let mut fragment = p.clone();
        fragment[7] = 1;
        assert_eq!(tuple_of(&fragment), None);
        let mut icmp = p.clone();
        icmp[9] = 1;
        assert_eq!(tuple_of(&icmp), None);
        let mut v6 = vec![0u8; 48];
        v6[0] = 0x60;
        v6[6] = 17;
        v6[23] = 1;
        v6[39] = 2;
        v6[40..42].copy_from_slice(&53u16.to_be_bytes());
        v6[42..44].copy_from_slice(&5353u16.to_be_bytes());
        let t = tuple_of(&v6).unwrap();
        assert_eq!(t.protocol, FlowProtocol::Udp);
        assert_eq!(t.source, "[::1]:53".parse().unwrap());
        assert_eq!(t.destination, "[::2]:5353".parse().unwrap());
        assert_eq!(tuple_of(&[]), None);
        assert_eq!(tuple_of(&p[..22]), None);
    }

    #[cfg(unix)]
    #[test]
    fn packets_pass_with_their_offload() {
        let (a, b) = Peer::pair().unwrap();
        let pool = BufPool::new(1 << 20);
        let mut buf = pool.allocate(0, 40, 0);
        buf.append(&ipv4_tcp([10, 0, 0, 1], 5000, [1, 1, 1, 1], 443));
        let offload = Offload::none()
            .with_gso(Gso {
                kind: GsoKind::TcpV4,
                header_len: 40,
                segment_size: 1400,
            })
            .with_checksum(ChecksumOffload {
                start: 20,
                offset: 16,
            });
        let packet = Packet::new(buf, offload);
        send(&a, &packet).unwrap();
        let got = receive(&b, &pool, 32).unwrap().unwrap();
        assert_eq!(got.offload, offload);
        assert_eq!(got.to_vec(), packet.to_vec());
        assert!(got.buf.headroom() >= 32);
        assert_eq!(encode(&got).len(), HEADER_LEN + 40);
        let err = receive(&b, &pool, 0).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
        // A large one, as a coalesced super-packet is.
        let mut big = pool.allocate(0, 60_000, 0);
        big.append(&vec![0x45; 60_000]);
        send(&a, &Packet::new(big, Offload::none())).unwrap();
        assert_eq!(receive(&b, &pool, 0).unwrap().unwrap().len(), 60_000);
    }

    #[test]
    fn old_flows_set() {
        let flows = OldFlows::default();
        assert!(!flows.active());
        let t = tuple_of(&ipv4_tcp([10, 0, 0, 1], 5000, [1, 1, 1, 1], 443)).unwrap();
        flows.set([t]);
        assert!(flows.active() && flows.len() == 1);
        flows.clear();
        assert!(!flows.active());
    }
}
