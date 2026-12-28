//! Software offload between the endpoint's network stack and WireGuard, the
//! way `tailscaled` uses its TUN device's offloads:
//!
//! - Received TCP segments of one flow that follow each other are coalesced
//!   into one super-segment for the stack ([`Coalescer`]): it handles one
//!   packet instead of dozens, and whatever reads the connection gets large
//!   chunks.
//! - Super-segments the stack sends (it may, since the channel declares TCP
//!   segmentation and checksum offload) are cut into packets of the tailnet
//!   MTU here ([`segment`]), and checksums it left partial are completed.
//!
//! Segments are coalesced only when nothing but their payload and sequence
//! number tells them apart (same addresses, ports, acknowledgment, window,
//! options, TTL and class; only ACK and a final PSH set), as Linux's GRO
//! requires. The coalesced packet keeps the first segment's headers; its
//! TCP checksum is not recomputed, which the stack accepts for coalesced
//! packets (WireGuard already authenticated every byte).
use rivulet_core::packet::{Gso, GsoKind, Offload, Packet};
use rivulet_netstack::checksum::{self, Checksum};
use std::net::IpAddr;

const TCP: u8 = 6;
const FIN: u8 = 0x01;
const PSH: u8 = 0x08;
const ACK: u8 = 0x10;
const CWR: u8 = 0x80;
/// Largest coalesced packet (the IPv4 total length field).
const MAX_COALESCED: usize = 65_535;

/// The facts of a TCP segment that coalescing needs.
#[derive(Clone, Copy, Debug)]
struct Segment {
    v6: bool,
    /// IP header length.
    ip: usize,
    /// IP plus TCP header length.
    header: usize,
    seq: u32,
    flags: u8,
    payload: usize,
}

/// A TCP segment in a plain IPv4 (no options, not a fragment) or IPv6 (no
/// extension headers) packet whose length fields match its size.
fn parse(p: &[u8]) -> Option<Segment> {
    let (v6, ip) = match p.first()? >> 4 {
        4 => {
            if p.len() < 20 || p[0] & 0x0f != 5 || p[9] != TCP {
                return None;
            }
            let total = usize::from(u16::from_be_bytes([p[2], p[3]]));
            let fragment = u16::from_be_bytes([p[6], p[7]]) & 0x3fff;
            if total != p.len() || fragment != 0 {
                return None;
            }
            (false, 20)
        }
        6 => {
            if p.len() < 40 || p[6] != TCP {
                return None;
            }
            let payload = usize::from(u16::from_be_bytes([p[4], p[5]]));
            if 40 + payload != p.len() {
                return None;
            }
            (true, 40)
        }
        _ => return None,
    };
    let tcp = &p[ip..];
    if tcp.len() < 20 {
        return None;
    }
    let offset = usize::from(tcp[12] >> 4) * 4;
    if offset < 20 || offset > tcp.len() {
        return None;
    }
    Some(Segment {
        v6,
        ip,
        header: ip + offset,
        seq: u32::from_be_bytes([tcp[4], tcp[5], tcp[6], tcp[7]]),
        flags: tcp[13],
        payload: p.len() - ip - offset,
    })
}

/// Addresses and ports.
fn same_flow(a: &[u8], b: &[u8], s: &Segment) -> bool {
    let addrs = if s.v6 { 8..40 } else { 12..20 };
    a[addrs.clone()] == b[addrs] && a[s.ip..s.ip + 4] == b[s.ip..s.ip + 4]
}

/// Everything but lengths, identification, checksums, sequence number and
/// flags: what lets two segments of a flow become one.
fn same_headers(a: &[u8], b: &[u8], s: &Segment) -> bool {
    let ip = if s.v6 {
        // Version, class, flow label; hop limit.
        a[..4] == b[..4] && a[7] == b[7]
    } else {
        // Class; don't-fragment; TTL.
        a[1] == b[1] && a[6] & 0x40 == b[6] & 0x40 && a[8] == b[8]
    };
    let (ta, tb) = (&a[s.ip..s.header], &b[s.ip..]);
    ip && tb.len() >= ta.len()
        // Acknowledgment, header length.
        && ta[8..13] == tb[8..13]
        // Window, then options.
        && ta[14..16] == tb[14..16]
        && ta[20..] == tb[20..ta.len()]
}

/// Received packets on their way to the stack, coalesced where they can be.
#[derive(Debug, Default)]
pub(crate) struct Coalescer {
    slots: Vec<Slot>,
}

#[derive(Debug)]
enum Slot {
    Plain(Vec<u8>),
    Run(Run),
}

/// Segments of one flow coalesced so far: the first one's headers, then
/// all their payloads.
#[derive(Debug)]
struct Run {
    data: Vec<u8>,
    first: Segment,
    /// Payload size of every segment but possibly the last.
    segment: usize,
    next_seq: u32,
    count: usize,
    /// Nothing more may be appended (a short segment or PSH came).
    closed: bool,
    push: bool,
}

impl Coalescer {
    /// Adds a received packet.
    pub(crate) fn push(&mut self, packet: Vec<u8>) {
        let Some(s) = parse(&packet) else {
            self.slots.push(Slot::Plain(packet));
            return;
        };
        let open = self.slots.iter_mut().rev().find_map(|slot| match slot {
            Slot::Run(run)
                if !run.closed
                    && run.first.v6 == s.v6
                    && run.first.ip == s.ip
                    && same_flow(&run.data, &packet, &s) =>
            {
                Some(run)
            }
            _ => None,
        });
        let mergeable = s.flags & !PSH == ACK && s.payload > 0;
        if !mergeable {
            // Whatever else comes for the flow must not be put before this.
            if let Some(run) = open {
                run.closed = true;
            }
            self.slots.push(Slot::Plain(packet));
            return;
        }
        if let Some(run) = open {
            let fits = s.seq == run.next_seq
                && s.header == run.first.header
                && s.payload <= run.segment
                && run.data.len() + s.payload <= MAX_COALESCED
                && same_headers(&run.data, &packet, &s);
            if fits {
                run.data.extend_from_slice(&packet[s.header..]);
                run.next_seq = s.seq.wrapping_add(s.payload as u32);
                run.count += 1;
                run.push |= s.flags & PSH != 0;
                run.closed = s.payload < run.segment || run.push;
                return;
            }
            run.closed = true;
        }
        let push = s.flags & PSH != 0;
        self.slots.push(Slot::Run(Run {
            first: s,
            segment: s.payload,
            next_seq: s.seq.wrapping_add(s.payload as u32),
            count: 1,
            closed: push,
            push,
            data: packet,
        }));
    }

    /// Hands out everything added, in order within each flow: each packet
    /// with the offload metadata the stack needs for it.
    pub(crate) fn drain(&mut self) -> impl Iterator<Item = (Vec<u8>, Offload)> + '_ {
        self.slots.drain(..).map(|slot| match slot {
            Slot::Plain(packet) => (packet, Offload::none()),
            Slot::Run(run) if run.count == 1 => (run.data, Offload::none()),
            Slot::Run(mut run) => {
                let s = run.first;
                let len = run.data.len();
                let p = &mut run.data;
                if s.v6 {
                    p[4..6].copy_from_slice(&((len - 40) as u16).to_be_bytes());
                } else {
                    p[2..4].copy_from_slice(&(len as u16).to_be_bytes());
                    p[10..12].fill(0);
                    let sum = checksum::checksum(&p[..20]);
                    p[10..12].copy_from_slice(&sum.to_be_bytes());
                }
                if run.push {
                    p[s.ip + 13] |= PSH;
                }
                let gso = Gso {
                    kind: if s.v6 { GsoKind::TcpV6 } else { GsoKind::TcpV4 },
                    header_len: s.header as u16,
                    segment_size: run.segment as u16,
                };
                (run.data, Offload::none().with_gso(gso))
            }
        })
    }
}

/// The source and destination of an IP packet.
fn addresses(p: &[u8], v6: bool) -> (IpAddr, IpAddr) {
    if v6 {
        let src: [u8; 16] = p[8..24].try_into().expect("16 bytes");
        let dst: [u8; 16] = p[24..40].try_into().expect("16 bytes");
        (src.into(), dst.into())
    } else {
        let src: [u8; 4] = p[12..16].try_into().expect("4 bytes");
        let dst: [u8; 4] = p[16..20].try_into().expect("4 bytes");
        (src.into(), dst.into())
    }
}

/// Cuts a packet the stack sent into packets for the tailnet, each passed to
/// `out`: a TCP super-segment into segments of its segment size, with
/// headers and checksums of their own; a packet with a partial checksum
/// gets it completed; anything else as it is.
pub(crate) fn segment(packet: &Packet, mut out: impl FnMut(Vec<u8>)) {
    let mut bytes = Vec::with_capacity(packet.len());
    for part in packet.parts() {
        bytes.extend_from_slice(part);
    }
    let offload = packet.offload;
    let tcp_gso = offload.gso.filter(|g| {
        matches!(g.kind, GsoKind::TcpV4 | GsoKind::TcpV6)
            && g.segment_size > 0
            && usize::from(g.header_len) < bytes.len()
    });
    let Some(gso) = tcp_gso else {
        if let Some(partial) = offload.checksum {
            let start = usize::from(partial.start);
            let at = start + usize::from(partial.offset);
            if at + 2 <= bytes.len() {
                let sum = checksum::checksum(&bytes[start..]);
                bytes[at..at + 2].copy_from_slice(&sum.to_be_bytes());
            }
        }
        out(bytes);
        return;
    };
    let Some(s) = parse_super(&bytes, usize::from(gso.header_len)) else {
        out(bytes);
        return;
    };
    let header = &bytes[..s.header];
    let size = usize::from(gso.segment_size);
    let payload = &bytes[s.header..];
    let count = payload.len().div_ceil(size);
    let (src, dst) = addresses(header, s.v6);
    let id = u16::from_be_bytes([header[4], header[5]]);
    for (i, chunk) in payload.chunks(size).enumerate() {
        let mut p = Vec::with_capacity(s.header + chunk.len());
        p.extend_from_slice(header);
        p.extend_from_slice(chunk);
        let len = p.len();
        if s.v6 {
            p[4..6].copy_from_slice(&((len - 40) as u16).to_be_bytes());
        } else {
            p[2..4].copy_from_slice(&(len as u16).to_be_bytes());
            p[4..6].copy_from_slice(&id.wrapping_add(i as u16).to_be_bytes());
            p[10..12].fill(0);
            let sum = checksum::checksum(&p[..20]);
            p[10..12].copy_from_slice(&sum.to_be_bytes());
        }
        let tcp = s.ip;
        let seq = s.seq.wrapping_add((i * size) as u32);
        p[tcp + 4..tcp + 8].copy_from_slice(&seq.to_be_bytes());
        if i + 1 < count {
            p[tcp + 13] &= !(FIN | PSH);
        }
        if i > 0 {
            p[tcp + 13] &= !CWR;
        }
        p[tcp + 16..tcp + 18].fill(0);
        let mut sum: Checksum = checksum::pseudo_header(src, dst, TCP, (len - tcp) as u32);
        sum.add(&p[tcp..]);
        let sum = sum.finish();
        p[tcp + 16..tcp + 18].copy_from_slice(&sum.to_be_bytes());
        out(p);
    }
}

/// Like [`parse`] for a super-segment, whose length fields do not have to
/// match (they may not fit), with the header length the stack gave.
fn parse_super(p: &[u8], header: usize) -> Option<Segment> {
    let (v6, ip) = match p.first()? >> 4 {
        4 if p.len() >= 20 && p[0] & 0x0f == 5 && p[9] == TCP => (false, 20),
        6 if p.len() >= 40 && p[6] == TCP => (true, 40),
        _ => return None,
    };
    if header < ip + 20 || header > p.len() {
        return None;
    }
    let tcp = &p[ip..];
    Some(Segment {
        v6,
        ip,
        header,
        seq: u32::from_be_bytes([tcp[4], tcp[5], tcp[6], tcp[7]]),
        flags: tcp[13],
        payload: p.len() - header,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::{buf::BufPool, packet::ChecksumOffload};

    /// A TCP segment with valid checksums, timestamps as its options.
    fn tcp(v6: bool, src_port: u16, seq: u32, flags: u8, payload: &[u8]) -> Vec<u8> {
        let tcp_len = 32 + payload.len();
        let mut p = if v6 {
            let mut h = vec![0u8; 40];
            h[0] = 0x60;
            h[4..6].copy_from_slice(&(tcp_len as u16).to_be_bytes());
            h[6] = TCP;
            h[7] = 64;
            h[8..24].copy_from_slice(&[0xfd, 0x7a, 0x11, 0x5c, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
            h[24..40]
                .copy_from_slice(&[0xfd, 0x7a, 0x11, 0x5c, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2]);
            h
        } else {
            let mut h = vec![0u8; 20];
            h[0] = 0x45;
            h[2..4].copy_from_slice(&((20 + tcp_len) as u16).to_be_bytes());
            h[4..6].copy_from_slice(&7u16.to_be_bytes());
            h[6] = 0x40;
            h[8] = 64;
            h[9] = TCP;
            h[12..16].copy_from_slice(&[100, 64, 0, 1]);
            h[16..20].copy_from_slice(&[100, 64, 0, 2]);
            let sum = checksum::checksum(&h);
            h[10..12].copy_from_slice(&sum.to_be_bytes());
            h
        };
        let ip = p.len();
        let mut t = vec![0u8; 32];
        t[0..2].copy_from_slice(&src_port.to_be_bytes());
        t[2..4].copy_from_slice(&80u16.to_be_bytes());
        t[4..8].copy_from_slice(&seq.to_be_bytes());
        t[8..12].copy_from_slice(&1000u32.to_be_bytes());
        t[12] = 8 << 4;
        t[13] = flags;
        t[14..16].copy_from_slice(&512u16.to_be_bytes());
        // NOP, NOP, timestamps.
        t[20..24].copy_from_slice(&[1, 1, 8, 10]);
        t[24..28].copy_from_slice(&5u32.to_be_bytes());
        t[28..32].copy_from_slice(&6u32.to_be_bytes());
        p.extend_from_slice(&t);
        p.extend_from_slice(payload);
        let (src, dst) = addresses(&p, v6);
        let mut sum = checksum::pseudo_header(src, dst, TCP, tcp_len as u32);
        sum.add(&p[ip..]);
        let sum = sum.finish();
        p[ip + 16..ip + 18].copy_from_slice(&sum.to_be_bytes());
        p
    }

    fn tcp_valid(p: &[u8]) -> bool {
        let v6 = p[0] >> 4 == 6;
        let ip = if v6 { 40 } else { 20 };
        let (src, dst) = addresses(p, v6);
        let mut sum = checksum::pseudo_header(src, dst, TCP, (p.len() - ip) as u32);
        sum.add(&p[ip..]);
        sum.fold() == 0xffff && (v6 || checksum::verify(&p[..20]))
    }

    fn payload(p: &[u8]) -> &[u8] {
        &p[parse(p).unwrap().header..]
    }

    fn drained(c: &mut Coalescer) -> Vec<(Vec<u8>, Offload)> {
        c.drain().collect()
    }

    #[test]
    fn consecutive_segments_become_one() {
        for v6 in [false, true] {
            let mut c = Coalescer::default();
            let data: Vec<u8> = (0..3500).map(|i| i as u8).collect();
            for (i, chunk) in data.chunks(1000).enumerate() {
                let flags = if i == 3 { ACK | PSH } else { ACK };
                c.push(tcp(v6, 1, 100 + (i * 1000) as u32, flags, chunk));
            }
            let out = drained(&mut c);
            assert_eq!(out.len(), 1, "v6 {v6}");
            let (p, offload) = &out[0];
            assert_eq!(payload(p), &data[..]);
            let s = parse(p).expect("length fields fixed");
            assert_eq!((s.seq, s.flags), (100, ACK | PSH));
            let gso = offload.gso.unwrap();
            assert_eq!(gso.segment_size, 1000);
            assert_eq!(usize::from(gso.header_len), s.header);
            assert_eq!(gso.kind, if v6 { GsoKind::TcpV6 } else { GsoKind::TcpV4 });
            if !v6 {
                assert!(checksum::verify(&p[..20]), "IPv4 header checksum");
            }
            assert!(c.slots.is_empty());
        }
    }

    #[test]
    fn gaps_flags_and_other_flows_keep_segments_apart() {
        let mut c = Coalescer::default();
        c.push(tcp(false, 1, 0, ACK, &[1; 100]));
        // A gap: a new run.
        c.push(tcp(false, 1, 200, ACK, &[2; 100]));
        // Another flow in between.
        c.push(tcp(false, 2, 0, ACK, &[3; 100]));
        c.push(tcp(false, 1, 300, ACK, &[4; 100]));
        // FIN is never coalesced, and nothing joins the run before it.
        c.push(tcp(false, 1, 400, ACK | FIN, &[5; 100]));
        c.push(tcp(false, 1, 500, ACK, &[6; 100]));
        // A pure acknowledgment passes as it is.
        c.push(tcp(false, 2, 100, ACK, &[]));
        let out = drained(&mut c);
        let seen: Vec<(u16, u32, usize)> = out
            .iter()
            .map(|(p, _)| {
                let s = parse(p).unwrap();
                (u16::from_be_bytes([p[20], p[21]]), s.seq, s.payload)
            })
            .collect();
        assert_eq!(
            seen,
            [
                (1, 0, 100),
                (1, 200, 200),
                (2, 0, 100),
                (1, 400, 100),
                (1, 500, 100),
                (2, 100, 0)
            ]
        );
        assert!(out[1].1.gso.is_some());
        assert!(
            out.iter()
                .enumerate()
                .all(|(i, (_, o))| i == 1 || o.gso.is_none())
        );
    }

    #[test]
    fn a_short_segment_ends_the_run() {
        let mut c = Coalescer::default();
        c.push(tcp(false, 1, 0, ACK, &[1; 100]));
        c.push(tcp(false, 1, 100, ACK, &[2; 50]));
        c.push(tcp(false, 1, 150, ACK, &[3; 100]));
        let sizes: Vec<usize> = drained(&mut c)
            .iter()
            .map(|(p, _)| parse(p).unwrap().payload)
            .collect();
        assert_eq!(sizes, [150, 100]);
    }

    #[test]
    fn super_segments_are_cut_with_checksums_of_their_own() {
        for v6 in [false, true] {
            let data: Vec<u8> = (0..3500).map(|i| (i * 7) as u8).collect();
            let whole = tcp(v6, 1, 1_000_000, ACK | PSH | FIN, &data);
            let header = parse(&whole).unwrap().header;
            let mut buf = BufPool::new(1 << 16).allocate(0, whole.len(), 0);
            buf.append(&whole);
            let gso = Gso {
                kind: if v6 { GsoKind::TcpV6 } else { GsoKind::TcpV4 },
                header_len: header as u16,
                segment_size: 1000,
            };
            let packet = Packet::new(buf, Offload::none().with_gso(gso));
            let mut out = Vec::new();
            segment(&packet, |p| out.push(p));
            assert_eq!(out.len(), 4);
            let mut joined = Vec::new();
            for (i, p) in out.iter().enumerate() {
                assert!(tcp_valid(p), "segment {i} checksums (v6 {v6})");
                let s = parse(p).expect("length fields");
                assert_eq!(s.seq, 1_000_000 + 1000 * i as u32);
                let last = i == 3;
                assert_eq!(s.flags & (PSH | FIN) != 0, last, "segment {i} flags");
                joined.extend_from_slice(payload(p));
            }
            assert_eq!(joined, data);
            // And back together.
            let mut c = Coalescer::default();
            for p in out.into_iter().take(3) {
                c.push(p);
            }
            let back = drained(&mut c);
            assert_eq!(back.len(), 1);
            assert_eq!(payload(&back[0].0), &data[..3000]);
        }
    }

    #[test]
    fn partial_checksums_are_completed() {
        let mut p = tcp(false, 1, 5, ACK, b"hello");
        // What a stack leaves for the device: the pseudo-header sum.
        let (src, dst) = addresses(&p, false);
        let partial = checksum::pseudo_header(src, dst, TCP, (p.len() - 20) as u32).fold();
        p[36..38].copy_from_slice(&partial.to_be_bytes());
        let mut buf = BufPool::new(1 << 16).allocate(0, p.len(), 0);
        buf.append(&p);
        let offload = Offload::none().with_checksum(ChecksumOffload {
            start: 20,
            offset: 16,
        });
        let mut out = Vec::new();
        segment(&Packet::new(buf, offload), |p| out.push(p));
        assert_eq!(out.len(), 1);
        assert!(tcp_valid(&out[0]));
    }
}
