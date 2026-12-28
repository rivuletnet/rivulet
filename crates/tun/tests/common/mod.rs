//! Packet construction and parsing for the device tests.
#![allow(dead_code)]

use rivulet_core::{
    buf::BufPool,
    packet::{ChecksumOffload, Offload, Packet, PacketQueue},
};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::{Duration, Instant},
};

pub const TCP_FIN: u8 = 0x01;
pub const TCP_SYN: u8 = 0x02;
pub const TCP_RST: u8 = 0x04;
pub const TCP_ACK: u8 = 0x10;

pub fn pool() -> BufPool {
    BufPool::new(64 << 20)
}

fn fold(mut sum: u32) -> u16 {
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

fn add(sum: &mut u32, bytes: &[u8]) {
    let (pairs, rest) = bytes.as_chunks::<2>();
    for c in pairs {
        *sum += u32::from(u16::from_be_bytes(*c));
    }
    if let [last] = rest {
        *sum += u32::from(*last) << 8;
    }
}

fn pseudo_sum(src: IpAddr, dst: IpAddr, proto: u8, len: usize) -> u32 {
    let mut sum = 0;
    match (src, dst) {
        (IpAddr::V4(s), IpAddr::V4(d)) => {
            add(&mut sum, &s.octets());
            add(&mut sum, &d.octets());
            sum += u32::from(proto) + len as u32;
        }
        (IpAddr::V6(s), IpAddr::V6(d)) => {
            add(&mut sum, &s.octets());
            add(&mut sum, &d.octets());
            sum += (len as u32 >> 16) + (len as u32 & 0xffff) + u32::from(proto);
        }
        _ => panic!("mixed address families"),
    }
    sum
}

/// Builds an IP packet around `transport` (whose checksum field is at
/// `csum_at`), filling in every checksum.
fn ip_packet(
    src: IpAddr,
    dst: IpAddr,
    proto: u8,
    mut transport: Vec<u8>,
    csum_at: usize,
) -> Vec<u8> {
    let mut sum = pseudo_sum(src, dst, proto, transport.len());
    add(&mut sum, &transport);
    let mut csum = fold(sum);
    if proto == 17 && csum == 0 {
        csum = 0xffff;
    }
    transport[csum_at..csum_at + 2].copy_from_slice(&csum.to_be_bytes());
    match (src, dst) {
        (IpAddr::V4(s), IpAddr::V4(d)) => {
            let total = 20 + transport.len();
            let mut p = vec![0x45, 0];
            p.extend_from_slice(&(total as u16).to_be_bytes());
            p.extend_from_slice(&[0, 0, 0x40, 0, 64, proto, 0, 0]);
            p.extend_from_slice(&s.octets());
            p.extend_from_slice(&d.octets());
            let mut hsum = 0;
            add(&mut hsum, &p);
            let h = fold(hsum);
            p[10..12].copy_from_slice(&h.to_be_bytes());
            p.extend_from_slice(&transport);
            p
        }
        (IpAddr::V6(s), IpAddr::V6(d)) => {
            let mut p = vec![0x60, 0, 0, 0];
            p.extend_from_slice(&(transport.len() as u16).to_be_bytes());
            p.extend_from_slice(&[proto, 64]);
            p.extend_from_slice(&s.octets());
            p.extend_from_slice(&d.octets());
            p.extend_from_slice(&transport);
            p
        }
        _ => panic!("mixed address families"),
    }
}

/// A UDP datagram with valid checksums.
pub fn udp(src: SocketAddr, dst: SocketAddr, payload: &[u8]) -> Vec<u8> {
    let mut t = Vec::new();
    t.extend_from_slice(&src.port().to_be_bytes());
    t.extend_from_slice(&dst.port().to_be_bytes());
    t.extend_from_slice(&((8 + payload.len()) as u16).to_be_bytes());
    t.extend_from_slice(&[0, 0]);
    t.extend_from_slice(payload);
    ip_packet(src.ip(), dst.ip(), 17, t, 6)
}

/// A TCP segment with valid checksums.
#[allow(clippy::too_many_arguments)]
pub fn tcp(
    src: SocketAddr,
    dst: SocketAddr,
    seq: u32,
    ack: u32,
    flags: u8,
    window: u16,
    options: &[u8],
    payload: &[u8],
) -> Vec<u8> {
    assert_eq!(options.len() % 4, 0);
    let mut t = Vec::new();
    t.extend_from_slice(&src.port().to_be_bytes());
    t.extend_from_slice(&dst.port().to_be_bytes());
    t.extend_from_slice(&seq.to_be_bytes());
    t.extend_from_slice(&ack.to_be_bytes());
    t.push((((20 + options.len()) / 4) as u8) << 4);
    t.push(flags);
    t.extend_from_slice(&window.to_be_bytes());
    t.extend_from_slice(&[0, 0, 0, 0]);
    t.extend_from_slice(options);
    t.extend_from_slice(payload);
    ip_packet(src.ip(), dst.ip(), 6, t, 16)
}

/// Replaces the transport checksum of `packet` with the pseudo-header sum
/// alone (length included, not complemented), as a stack using checksum
/// offload leaves it, and returns the matching offload request.
pub fn leave_checksum_partial(packet: &mut [u8], csum_offset: u16) -> ChecksumOffload {
    let ip = parse(packet).expect("IP packet");
    let (src, dst, proto, l4) = (ip.src, ip.dst, ip.proto, ip.l4);
    let len = packet.len() - l4;
    let partial = !fold(pseudo_sum(src, dst, proto, len));
    let at = l4 + usize::from(csum_offset);
    packet[at..at + 2].copy_from_slice(&partial.to_be_bytes());
    ChecksumOffload {
        start: l4 as u16,
        offset: csum_offset,
    }
}

/// The parsed headers of a received IP packet.
#[derive(Debug)]
pub struct Parsed<'a> {
    pub src: IpAddr,
    pub dst: IpAddr,
    pub proto: u8,
    /// Offset of the transport header.
    pub l4: usize,
    pub transport: &'a [u8],
}

impl Parsed<'_> {
    pub fn src_port(&self) -> u16 {
        u16::from_be_bytes([self.transport[0], self.transport[1]])
    }
    pub fn dst_port(&self) -> u16 {
        u16::from_be_bytes([self.transport[2], self.transport[3]])
    }
    pub fn udp_payload(&self) -> &[u8] {
        &self.transport[8..]
    }
    pub fn tcp_seq(&self) -> u32 {
        u32::from_be_bytes(self.transport[4..8].try_into().unwrap())
    }
    pub fn tcp_flags(&self) -> u8 {
        self.transport[13]
    }
    pub fn tcp_header_len(&self) -> usize {
        usize::from(self.transport[12] >> 4) * 4
    }
}

pub fn parse(packet: &[u8]) -> Option<Parsed<'_>> {
    match packet.first()? >> 4 {
        4 => {
            let ihl = usize::from(packet[0] & 0xf) * 4;
            let total = usize::from(u16::from_be_bytes([packet[2], packet[3]]));
            let src = Ipv4Addr::from(<[u8; 4]>::try_from(&packet[12..16]).ok()?);
            let dst = Ipv4Addr::from(<[u8; 4]>::try_from(&packet[16..20]).ok()?);
            Some(Parsed {
                src: src.into(),
                dst: dst.into(),
                proto: packet[9],
                l4: ihl,
                transport: packet.get(ihl..total.max(ihl))?,
            })
        }
        6 => {
            let len = usize::from(u16::from_be_bytes([packet[4], packet[5]]));
            let src = Ipv6Addr::from(<[u8; 16]>::try_from(&packet[8..24]).ok()?);
            let dst = Ipv6Addr::from(<[u8; 16]>::try_from(&packet[24..40]).ok()?);
            Some(Parsed {
                src: src.into(),
                dst: dst.into(),
                proto: packet[6],
                l4: 40,
                transport: packet.get(40..40 + len)?,
            })
        }
        _ => None,
    }
}

/// Wraps bytes in a packet buffer.
pub fn packet(pool: &BufPool, bytes: &[u8], offload: Offload) -> Packet {
    let mut buf = pool.allocate(0, bytes.len(), 0);
    assert!(buf.append(bytes));
    Packet::new(buf, offload)
}

/// Wraps bytes in a packet whose buffer holds the first `at` bytes and
/// whose tail holds the rest, the way a stack sends retained payload.
pub fn split_packet(pool: &BufPool, bytes: &[u8], at: usize, offload: Offload) -> Packet {
    let mut head = pool.allocate(0, at, 0);
    assert!(head.append(&bytes[..at]));
    let mut rest = pool.allocate(0, bytes.len() - at, 0);
    assert!(rest.append(&bytes[at..]));
    Packet::with_tail(head, rest.freeze(), offload)
}

/// Waits until the queue's descriptor polls with `flags`, or the timeout.
pub fn wait(queue: &impl PacketQueue, flags: PollFlags, timeout: Duration) -> bool {
    let rivulet_core::packet::Readiness::Fd(fd) = queue.readiness();
    let mut fds = [PollFd::new(&fd, flags)];
    let ts = Timespec {
        tv_sec: timeout.as_secs() as _,
        tv_nsec: timeout.subsec_nanos() as _,
    };
    matches!(poll(&mut fds, Some(&ts)), Ok(n) if n > 0)
}

/// Receives packets until `pred` matches one or `timeout` passes.
pub fn recv_until(
    queue: &mut impl PacketQueue,
    timeout: Duration,
    mut pred: impl FnMut(&Packet) -> bool,
) -> Option<Packet> {
    let deadline = Instant::now() + timeout;
    let mut out = Vec::new();
    while Instant::now() < deadline {
        match queue.try_recv(&mut out, 64) {
            Ok(_) => {
                if let Some(i) = out.iter().position(&mut pred) {
                    return Some(out.swap_remove(i));
                }
                out.clear();
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                wait(queue, PollFlags::IN, Duration::from_millis(50));
            }
            Err(e) => panic!("try_recv: {e}"),
        }
    }
    None
}

/// Sends every packet, waiting for writability as needed.
pub fn send_all(queue: &mut impl PacketQueue, mut packets: Vec<Packet>) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !packets.is_empty() {
        assert!(Instant::now() < deadline, "send timed out");
        match queue.try_send(&mut packets) {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                wait(queue, PollFlags::OUT, Duration::from_millis(50));
            }
            Err(e) => panic!("try_send: {e}"),
        }
    }
}

/// Whether an interface with this name exists.
pub fn interface_exists(name: &str) -> bool {
    if cfg!(target_os = "linux") {
        std::path::Path::new("/sys/class/net").join(name).exists()
    } else {
        std::process::Command::new("ifconfig")
            .arg(name)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
}

/// Waits up to five seconds for an interface to disappear; the kernel tears
/// devices down asynchronously.
pub fn gone(name: &str) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if !interface_exists(name) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}
