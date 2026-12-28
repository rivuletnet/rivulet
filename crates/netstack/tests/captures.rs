//! Parsing packets the Linux kernel generated, captured on loopback (see
//! `tests/data/capture.sh` for how the sample is made).
use rivulet_netstack::{
    checksum,
    wire::{
        IcmpPacket, IpHeader, IpPacket, IpProtocol, ParseError, TcpFlags, TcpOption, TcpSegment,
        UdpDatagram, icmpv4, icmpv6,
    },
};

/// Frames of a little-endian, microsecond pcap file with Ethernet link type,
/// with the Ethernet header removed.
fn frames() -> Vec<Vec<u8>> {
    let file = std::fs::read(
        std::path::Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo"))
            .join("tests/data/loopback.pcap"),
    )
    .unwrap();
    let u32_at = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap());
    assert_eq!(u32_at(0), 0xa1b2_c3d4, "pcap magic");
    assert_eq!(u32_at(20), 1, "Ethernet link type");
    let mut at = 24;
    let mut out = Vec::new();
    while at < file.len() {
        let captured = u32_at(at + 8) as usize;
        assert_eq!(captured, u32_at(at + 12) as usize, "not truncated");
        let frame = &file[at + 16..at + 16 + captured];
        let ethertype = u16::from_be_bytes([frame[12], frame[13]]);
        assert!(ethertype == 0x0800 || ethertype == 0x86dd);
        out.push(frame[14..].to_vec());
        at += 16 + captured;
    }
    out
}

/// Loopback leaves transport checksums partial (pseudo-header only); the
/// stack sees the same through `Offload::checksum`. Returns whether it was
/// complete.
fn transport_checksum(ip: &IpPacket<'_>, offset: usize) -> bool {
    let payload = ip.payload();
    let mut sum =
        checksum::pseudo_header(ip.src(), ip.dst(), ip.protocol().0, payload.len() as u32);
    let pseudo = sum.fold();
    sum.add(payload);
    if sum.fold() == 0xffff {
        return true;
    }
    let stored = u16::from_be_bytes([payload[offset], payload[offset + 1]]);
    assert_eq!(stored, pseudo, "neither complete nor partial");
    false
}

#[test]
fn kernel_generated_packets_parse() {
    let frames = frames();
    let (mut fragments, mut partial, mut udp, mut tcp, mut icmp) =
        (0, 0, Vec::new(), Vec::new(), Vec::new());
    let mut syn_options = Vec::new();
    let mut saw_extension_headers = false;
    for frame in &frames {
        let ip = match IpPacket::parse(frame) {
            Ok(ip) => ip,
            Err(ParseError::Fragment) => {
                fragments += 1;
                continue;
            }
            Err(e) => panic!("{e} in {frame:02x?}"),
        };
        if let IpHeader::V4(h) = ip.header() {
            assert!(checksum::verify(h.as_bytes()));
        }
        match ip.protocol() {
            IpProtocol::UDP => {
                partial += usize::from(!transport_checksum(&ip, UdpDatagram::CHECKSUM_OFFSET));
                let d = UdpDatagram::parse(ip.payload()).unwrap();
                if ip.transport_offset() > 40 && ip.src().is_ipv6() {
                    // Hop-by-hop (8 bytes) and destination options (16 bytes).
                    assert_eq!(ip.transport_offset(), 40 + 8 + 16);
                    saw_extension_headers = true;
                }
                udp.push((ip.src().is_ipv4(), d.dst_port(), d.payload().to_vec()));
            }
            IpProtocol::TCP => {
                partial += usize::from(!transport_checksum(&ip, TcpSegment::CHECKSUM_OFFSET));
                let s = TcpSegment::parse(ip.payload()).unwrap();
                tcp.push((ip.src().is_ipv4(), s.flags(), s.payload().to_vec()));
                if s.flags().contains(TcpFlags::SYN) {
                    syn_options.push(s.options().collect::<Result<Vec<_>, _>>().unwrap());
                }
            }
            IpProtocol::ICMP | IpProtocol::ICMPV6 => {
                let m = IcmpPacket::parse(ip.payload()).unwrap();
                if ip.src().is_ipv4() {
                    assert!(checksum::verify(ip.payload()));
                } else {
                    assert!(transport_checksum(&ip, IcmpPacket::CHECKSUM_OFFSET));
                }
                icmp.push((ip.src().is_ipv4(), m.kind(), m.code(), m.body().to_vec()));
            }
            other => panic!("unexpected protocol {other:?}"),
        }
    }
    // 3000-byte datagrams over MTU 1500: three fragments in each family.
    assert_eq!(fragments, 6);
    assert!(partial > 0, "loopback leaves checksums partial");
    assert!(saw_extension_headers);
    for v4 in [true, false] {
        assert!(udp.contains(&(v4, 9000, b"hello udp".to_vec())));
        assert!(udp.contains(&(v4, 9001, b"nobody home".to_vec())));
    }
    assert!(udp.iter().any(|(_, _, p)| p == b"with extension headers"));
    // Handshake, request, response and teardown in each family.
    for v4 in [true, false] {
        assert!(
            tcp.iter()
                .any(|(f, _, p)| *f == v4 && p.starts_with(b"GET / HTTP/1.0"))
        );
        assert!(
            tcp.iter()
                .any(|(f, _, p)| *f == v4 && p.starts_with(b"HTTP/1.0 200 OK"))
        );
        assert!(
            tcp.iter()
                .any(|(f, flags, _)| *f == v4 && flags.contains(TcpFlags::FIN | TcpFlags::ACK))
        );
    }
    assert_eq!(syn_options.len(), 4);
    for options in &syn_options {
        assert!(
            options
                .iter()
                .any(|o| matches!(o, TcpOption::Mss(1460 | 1440)))
        );
        assert!(options.contains(&TcpOption::SackPermitted));
        assert!(options.contains(&TcpOption::WindowScale(7)));
        assert!(
            options
                .iter()
                .any(|o| matches!(o, TcpOption::Timestamps { .. }))
        );
    }
    // Port unreachable quoting the invoking datagram, and echo in each family.
    let unreachable = icmp.iter().filter(|(v4, kind, code, _)| {
        if *v4 {
            (*kind, *code) == (icmpv4::DEST_UNREACHABLE, icmpv4::CODE_PORT_UNREACHABLE)
        } else {
            (*kind, *code) == (icmpv6::DEST_UNREACHABLE, icmpv6::CODE_PORT_UNREACHABLE)
        }
    });
    for (_, _, _, body) in unreachable.clone() {
        let quoted = IpPacket::parse(body).expect("the whole invoking packet is quoted");
        assert_eq!(
            UdpDatagram::parse(quoted.payload()).unwrap().payload(),
            b"nobody home"
        );
    }
    assert_eq!(unreachable.count(), 2);
    for (kind, v4) in [
        (icmpv4::ECHO_REQUEST, true),
        (icmpv4::ECHO_REPLY, true),
        (icmpv6::ECHO_REQUEST, false),
        (icmpv6::ECHO_REPLY, false),
    ] {
        assert!(icmp.iter().any(|(f, k, _, _)| *f == v4 && *k == kind));
    }
}
