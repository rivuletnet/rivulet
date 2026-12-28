//! Build-then-parse round trips for every protocol, plus parser edge cases.
use rivulet_core::buf::{Buf, BufPool};
use rivulet_netstack::{
    checksum,
    wire::{
        BuildError, ChecksumMode, IcmpPacket, IcmpRepr, IpHeader, IpPacket, IpProtocol, IpRepr,
        ParseError, TcpFlags, TcpOption, TcpOptions, TcpRepr, TcpSegment, UdpDatagram, UdpRepr,
        icmpv4, icmpv6,
    },
};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

fn payload_buf(payload: &[u8]) -> Buf {
    let mut buf = BufPool::new(1 << 20).allocate(128, payload.len(), 0);
    assert!(buf.append(payload));
    buf
}
fn v4() -> (IpAddr, IpAddr) {
    (
        Ipv4Addr::new(10, 0, 0, 1).into(),
        Ipv4Addr::new(192, 0, 2, 7).into(),
    )
}
fn v6() -> (IpAddr, IpAddr) {
    (
        "fd00::1".parse::<Ipv6Addr>().unwrap().into(),
        "2001:db8::7".parse::<Ipv6Addr>().unwrap().into(),
    )
}
fn transport_verifies(ip: &IpPacket<'_>) -> bool {
    let mut sum = checksum::pseudo_header(
        ip.src(),
        ip.dst(),
        ip.protocol().0,
        ip.payload().len() as u32,
    );
    sum.add(ip.payload());
    sum.fold() == 0xffff
}

#[test]
fn udp_round_trip_both_families() {
    for (src, dst) in [v4(), v6()] {
        let mut buf = payload_buf(b"hello, odd!");
        let payload_ptr = buf.as_slice().as_ptr();
        let mut ip = IpRepr::new(src, dst);
        ip.hop_limit = 17;
        ip.ident = 0x1234;
        ip.traffic_class = 0xb8;
        ip.flow_label = 0xabcde;
        ip.dont_fragment = true;
        let offload = UdpRepr {
            src_port: 5353,
            dst_port: 53,
        }
        .emit(&ip, &mut buf, ChecksumMode::Compute)
        .unwrap();
        assert_eq!(offload.checksum, None);
        let packet = IpPacket::parse(buf.as_slice()).unwrap();
        assert_eq!(
            (packet.src(), packet.dst(), packet.hop_limit()),
            (src, dst, 17)
        );
        assert_eq!(packet.protocol(), IpProtocol::UDP);
        match packet.header() {
            IpHeader::V4(h) => {
                assert_eq!(
                    (h.ident(), h.dscp_ecn(), h.dont_fragment()),
                    (0x1234, 0xb8, true)
                );
                assert!(checksum::verify(h.as_bytes()));
            }
            IpHeader::V6(h) => {
                assert_eq!((h.traffic_class(), h.flow_label()), (0xb8, 0xabcde));
                assert_eq!(usize::from(h.payload_len()), 8 + 11);
            }
        }
        assert!(transport_verifies(&packet));
        let udp = UdpDatagram::parse(packet.payload()).unwrap();
        assert_eq!(
            (udp.src_port(), udp.dst_port(), udp.payload()),
            (5353, 53, &b"hello, odd!"[..])
        );
        // Zero-copy: the payload did not move.
        assert_eq!(udp.payload().as_ptr(), payload_ptr);
    }
}

#[test]
fn checksum_offload_leaves_the_pseudo_header_sum() {
    let (src, dst) = v6();
    let mut buf = payload_buf(&[7; 33]);
    let offload = UdpRepr {
        src_port: 1,
        dst_port: 2,
    }
    .emit(&IpRepr::new(src, dst), &mut buf, ChecksumMode::Offload)
    .unwrap();
    let csum = offload.checksum.unwrap();
    assert_eq!((csum.start, csum.offset), (40, 6));
    // Finishing it the way a device does yields a valid packet.
    let bytes = buf.as_slice();
    let start = usize::from(csum.start);
    let mut sum = checksum::Checksum::new();
    sum.add(&bytes[start..]);
    let mut finished = bytes.to_vec();
    let at = start + usize::from(csum.offset);
    finished[at..at + 2].copy_from_slice(&sum.finish().to_be_bytes());
    assert!(transport_verifies(&IpPacket::parse(&finished).unwrap()));
}

#[test]
fn tcp_round_trip_with_every_option() {
    let sack = [(1000, 2000), (3000, 4000), (5000, 6000), (7000, 8000)];
    let cases = [
        TcpOptions::default(),
        TcpOptions {
            mss: Some(1460),
            window_scale: Some(7),
            sack_permitted: true,
            timestamps: Some((0xdead_beef, 0x0102_0304)),
            sack: &[],
        },
        TcpOptions {
            timestamps: Some((1, 2)),
            sack: &sack,
            ..TcpOptions::default()
        },
        TcpOptions {
            sack: &sack,
            ..TcpOptions::default()
        },
        TcpOptions {
            sack_permitted: true,
            window_scale: Some(14),
            ..TcpOptions::default()
        },
    ];
    for (src, dst) in [v4(), v6()] {
        for options in cases {
            let repr = TcpRepr {
                src_port: 40000,
                dst_port: 443,
                seq: 0x8000_0001,
                ack: 0x7fff_fffe,
                flags: TcpFlags::SYN | TcpFlags::ACK,
                window: 65535,
                urgent: 0,
                options,
            };
            let mut buf = payload_buf(b"payload");
            repr.emit(&IpRepr::new(src, dst), &mut buf, ChecksumMode::Compute)
                .unwrap();
            let packet = IpPacket::parse(buf.as_slice()).unwrap();
            assert!(transport_verifies(&packet));
            let tcp = TcpSegment::parse(packet.payload()).unwrap();
            assert_eq!(tcp.header_len(), repr.header_len());
            assert_eq!(tcp.header_len() % 4, 0);
            assert!(tcp.header_len() <= 60);
            assert_eq!(
                (tcp.src_port(), tcp.dst_port(), tcp.seq(), tcp.ack()),
                (40000, 443, 0x8000_0001, 0x7fff_fffe)
            );
            assert!(tcp.flags().contains(TcpFlags::SYN | TcpFlags::ACK));
            assert!(!tcp.flags().contains(TcpFlags::FIN));
            assert_eq!(tcp.window(), 65535);
            assert_eq!(tcp.payload(), b"payload");
            let mut got = TcpOptions::default();
            let mut blocks = Vec::new();
            for option in tcp.options() {
                match option.unwrap() {
                    TcpOption::Mss(v) => got.mss = Some(v),
                    TcpOption::WindowScale(v) => got.window_scale = Some(v),
                    TcpOption::SackPermitted => got.sack_permitted = true,
                    TcpOption::Timestamps { value, echo } => got.timestamps = Some((value, echo)),
                    TcpOption::Sack(b) => blocks.extend(b.iter()),
                    other => panic!("unexpected {other:?}"),
                }
            }
            assert_eq!(
                (
                    got.mss,
                    got.window_scale,
                    got.sack_permitted,
                    got.timestamps
                ),
                (
                    options.mss,
                    options.window_scale,
                    options.sack_permitted,
                    options.timestamps
                )
            );
            // Blocks that do not fit are left out from the end.
            let room = if options.timestamps.is_some() { 3 } else { 4 };
            assert_eq!(blocks, options.sack[..options.sack.len().min(room)]);
        }
    }
}

#[test]
fn icmp_round_trip_both_families() {
    for (src, dst) in [v4(), v6()] {
        let kind = if src.is_ipv4() {
            icmpv4::ECHO_REQUEST
        } else {
            icmpv6::ECHO_REQUEST
        };
        let mut buf = payload_buf(b"ping data");
        IcmpRepr::echo(kind, 0x4242, 7)
            .emit(&IpRepr::new(src, dst), &mut buf)
            .unwrap();
        let packet = IpPacket::parse(buf.as_slice()).unwrap();
        let expected = if src.is_ipv4() {
            IpProtocol::ICMP
        } else {
            IpProtocol::ICMPV6
        };
        assert_eq!(packet.protocol(), expected);
        if src.is_ipv4() {
            assert!(checksum::verify(packet.payload()));
        } else {
            assert!(transport_verifies(&packet));
        }
        let icmp = IcmpPacket::parse(packet.payload()).unwrap();
        assert_eq!(
            (icmp.kind(), icmp.code(), icmp.echo_ident(), icmp.echo_seq()),
            (kind, 0, 0x4242, 7)
        );
        assert_eq!(icmp.body(), b"ping data");
    }
}

#[test]
fn emit_errors_leave_the_buffer_alone() {
    let (src, _) = v4();
    let (_, dst6) = v6();
    let mut buf = payload_buf(b"x");
    let udp = UdpRepr {
        src_port: 1,
        dst_port: 2,
    };
    assert_eq!(
        udp.emit(&IpRepr::new(src, dst6), &mut buf, ChecksumMode::Compute),
        Err(BuildError::AddressFamily)
    );
    let mut tight = BufPool::new(1024).allocate(27, 1, 0);
    tight.append(b"x");
    let (s, d) = v4();
    assert_eq!(
        udp.emit(&IpRepr::new(s, d), &mut tight, ChecksumMode::Compute),
        Err(BuildError::Headroom { needed: 28 })
    );
    assert_eq!(tight.as_slice(), b"x");
    let mut big = BufPool::new(1 << 20).allocate(64, 65_508, 0);
    big.append(&vec![0; 65_508]);
    assert_eq!(
        udp.emit(&IpRepr::new(s, d), &mut big, ChecksumMode::Compute),
        Err(BuildError::TooLong)
    );
}

#[test]
fn udp_zero_checksum_is_sent_as_ones() {
    // Find a payload whose checksum computes to zero, then check it is sent
    // as 0xffff (RFC 768), which still verifies.
    let (src, dst) = v4();
    for n in 0..=u16::MAX {
        let mut buf = payload_buf(&n.to_be_bytes());
        UdpRepr {
            src_port: 9,
            dst_port: 9,
        }
        .emit(&IpRepr::new(src, dst), &mut buf, ChecksumMode::Compute)
        .unwrap();
        let packet = IpPacket::parse(buf.as_slice()).unwrap();
        let udp = UdpDatagram::parse(packet.payload()).unwrap();
        assert_ne!(udp.checksum(), 0);
        if udp.checksum() == 0xffff {
            assert!(transport_verifies(&packet));
            return;
        }
    }
    panic!("no payload hit a zero checksum");
}

/// A hand-built IPv6 packet: hop-by-hop, destination options and routing
/// headers before UDP.
fn ipv6_with_extensions(next_after: u8) -> Vec<u8> {
    let (src, dst) = v6();
    let (IpAddr::V6(src), IpAddr::V6(dst)) = (src, dst) else {
        unreachable!()
    };
    let mut ext = Vec::new();
    // Hop-by-hop, 8 bytes: next = dest opts (60), padN.
    ext.extend_from_slice(&[60, 0, 1, 4, 0, 0, 0, 0]);
    // Destination options, 16 bytes: next = routing (43).
    ext.extend_from_slice(&[43, 1, 1, 12, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    // Routing type 4 with zero segments left, 8 bytes.
    ext.extend_from_slice(&[next_after, 0, 4, 0, 0, 0, 0, 0]);
    let udp = [0x12, 0x34, 0x00, 0x35, 0x00, 0x0a, 0x00, 0x00, b'h', b'i'];
    let mut p = vec![0x60, 0, 0, 0];
    p.extend_from_slice(&((ext.len() + udp.len()) as u16).to_be_bytes());
    p.extend_from_slice(&[0, 64]);
    p.extend_from_slice(&src.octets());
    p.extend_from_slice(&dst.octets());
    p.extend_from_slice(&ext);
    p.extend_from_slice(&udp);
    p
}

#[test]
fn ipv6_extension_headers_are_skipped() {
    let bytes = ipv6_with_extensions(17);
    let packet = IpPacket::parse(&bytes).unwrap();
    assert_eq!(packet.protocol(), IpProtocol::UDP);
    assert_eq!(packet.transport_offset(), 40 + 32);
    let udp = UdpDatagram::parse(packet.payload()).unwrap();
    assert_eq!((udp.src_port(), udp.payload()), (0x1234, &b"hi"[..]));
    // A fragment header anywhere in the chain is refused.
    assert_eq!(
        IpPacket::parse(&ipv6_with_extensions(44)).unwrap_err(),
        ParseError::Fragment
    );
}

#[test]
fn ipv4_fragments_and_bad_headers_are_refused() {
    let (src, dst) = v4();
    let mut buf = payload_buf(&[1; 20]);
    UdpRepr {
        src_port: 1,
        dst_port: 2,
    }
    .emit(&IpRepr::new(src, dst), &mut buf, ChecksumMode::Compute)
    .unwrap();
    let good = buf.as_slice().to_vec();
    let refix = |mut p: Vec<u8>| {
        p[10..12].fill(0);
        let c = checksum::checksum(&p[..20]);
        p[10..12].copy_from_slice(&c.to_be_bytes());
        p
    };
    let mut more = good.clone();
    more[6] |= 0x20;
    assert_eq!(
        IpPacket::parse(&refix(more)).unwrap_err(),
        ParseError::Fragment
    );
    let mut offset = good.clone();
    offset[7] = 1;
    assert_eq!(
        IpPacket::parse(&refix(offset)).unwrap_err(),
        ParseError::Fragment
    );
    let mut corrupt = good.clone();
    corrupt[8] ^= 1;
    assert_eq!(
        IpPacket::parse(&corrupt).unwrap_err(),
        ParseError::HeaderChecksum
    );
    assert_eq!(
        IpPacket::parse(&good[..good.len() - 1]).unwrap_err(),
        ParseError::Truncated
    );
    let mut padded = good.clone();
    padded.extend_from_slice(&[0xee; 6]);
    assert_eq!(IpPacket::parse(&padded).unwrap().len(), good.len());
    assert_eq!(IpPacket::parse(&[0x55]).unwrap_err(), ParseError::Version);
    assert_eq!(IpPacket::parse(&[]).unwrap_err(), ParseError::Truncated);
}

#[test]
fn malformed_tcp_options_stop_iteration() {
    // Header with 8 option bytes: NOP, MSS with length 3 (unknown), then a
    // kind whose length runs past the header.
    let mut seg = vec![0u8; 28];
    seg[12] = 7 << 4;
    seg[20..28].copy_from_slice(&[1, 2, 3, 0xaa, 8, 10, 0, 0]);
    let tcp = TcpSegment::parse(&seg).unwrap();
    let options: Vec<_> = tcp.options().collect();
    assert_eq!(
        options,
        vec![
            Ok(TcpOption::Unknown {
                kind: 2,
                data: &[0xaa]
            }),
            Err(ParseError::TcpOptions),
        ]
    );
    seg[20..28].copy_from_slice(&[1, 1, 0, 2, 4, 2, 2, 4]);
    assert_eq!(
        TcpSegment::parse(&seg).unwrap().options().count(),
        0,
        "end of list stops"
    );
    seg[20..22].copy_from_slice(&[9, 0]);
    assert_eq!(
        TcpSegment::parse(&seg)
            .unwrap()
            .options()
            .collect::<Vec<_>>(),
        vec![Err(ParseError::TcpOptions)]
    );
}

#[test]
fn tcp_with_a_tail_matches_the_contiguous_segment() {
    let payload: Vec<u8> = (0..1001u32).map(|i| i as u8).collect();
    let pool = BufPool::new(1 << 20);
    for (src, dst) in [v4(), v6()] {
        let repr = TcpRepr {
            src_port: 443,
            dst_port: 50000,
            seq: 0xffff_fff0,
            ack: 7,
            flags: TcpFlags::ACK | TcpFlags::PSH,
            window: 512,
            urgent: 0,
            options: TcpOptions {
                timestamps: Some((5, 6)),
                ..TcpOptions::default()
            },
        };
        let ip = IpRepr::new(src, dst);
        let mut whole = payload_buf(&payload);
        let whole_offload = repr.emit(&ip, &mut whole, ChecksumMode::Compute).unwrap();
        for mode in [ChecksumMode::Compute, ChecksumMode::Offload] {
            // Headers only in the buffer, payload as an odd-length tail
            // starting at an odd offset of its storage.
            let mut stored = pool.allocate(0, payload.len() + 1, 0);
            stored.append(&[0xaa]);
            stored.append(&payload);
            let tail = stored.freeze().slice(1..);
            let mut head = pool.allocate(128, 0, 0);
            let offload = repr
                .emit_with_tail(&ip, &mut head, &[&tail[..]], mode)
                .unwrap();
            let packet = rivulet_core::packet::Packet::with_tail(head, tail, offload);
            let mut bytes = packet.to_vec();
            if mode == ChecksumMode::Compute {
                assert_eq!(bytes, whole.as_slice());
                assert_eq!(offload, whole_offload);
            } else {
                // Finish the partial checksum the way a device would.
                let c = offload.checksum.unwrap();
                let at = usize::from(c.start) + usize::from(c.offset);
                let mut sum = checksum::Checksum::new();
                sum.add(&bytes[usize::from(c.start)..]);
                bytes[at..at + 2].copy_from_slice(&sum.finish().to_be_bytes());
                assert_eq!(bytes, whole.as_slice());
            }
            let ip = IpPacket::parse(&bytes).unwrap();
            assert!(transport_verifies(&ip));
            assert_eq!(
                TcpSegment::parse(ip.payload()).unwrap().payload(),
                &payload[..]
            );
        }
    }
}
