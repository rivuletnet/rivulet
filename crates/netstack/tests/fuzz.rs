//! Robustness: no input may make a parser panic or read out of bounds.
//!
//! Two strategies: arbitrary bytes, and valid packets with random bytes
//! overwritten, truncated or extended, which reach deeper into the parsers.
//! Raise `PROPTEST_CASES` for long runs, for example
//! `PROPTEST_CASES=2000000 cargo test --release -p rivulet-netstack --test fuzz`.
//!
//! The TCP state machine has its own sequence fuzzing next to its unit tests
//! (`src/tcp/tests.rs`, module `fuzz`): arbitrary segment sequences and
//! engine actions must not panic, and every connection must end once the
//! engine is gone.
use proptest::prelude::*;
use rivulet_core::buf::BufPool;
use rivulet_netstack::wire::{
    ChecksumMode, IcmpPacket, IpHeader, IpPacket, IpProtocol, IpRepr, TcpFlags, TcpOption,
    TcpOptions, TcpRepr, TcpSegment, UdpDatagram, UdpRepr,
};
use std::hint::black_box;

/// Runs every parser and touches every accessor.
fn exercise(bytes: &[u8]) {
    if let Ok(ip) = IpPacket::parse(bytes) {
        black_box((
            ip.src(),
            ip.dst(),
            ip.hop_limit(),
            ip.len(),
            ip.as_bytes().len(),
        ));
        match ip.header() {
            IpHeader::V4(h) => {
                black_box((
                    h.header_len(),
                    h.total_len(),
                    h.ident(),
                    h.dont_fragment(),
                    h.more_fragments(),
                    h.fragment_offset(),
                    h.ttl(),
                    h.protocol(),
                    h.checksum(),
                    h.options().len(),
                    h.dscp_ecn(),
                ))
                .0
            }
            IpHeader::V6(h) => {
                black_box((
                    h.traffic_class(),
                    h.flow_label(),
                    h.payload_len(),
                    h.next_header(),
                    h.hop_limit(),
                ))
                .0 as usize
            }
        };
        transport(ip.protocol(), ip.payload());
    }
    // Also parse the raw bytes as each transport directly.
    for protocol in [IpProtocol::TCP, IpProtocol::UDP, IpProtocol::ICMP] {
        transport(protocol, bytes);
    }
}
fn transport(protocol: IpProtocol, bytes: &[u8]) {
    match protocol {
        IpProtocol::TCP => {
            if let Ok(tcp) = TcpSegment::parse(bytes) {
                black_box((
                    tcp.src_port(),
                    tcp.dst_port(),
                    tcp.seq(),
                    tcp.ack(),
                    tcp.flags(),
                    tcp.window(),
                    tcp.checksum(),
                    tcp.urgent(),
                    tcp.payload().len(),
                ));
                for option in tcp.options().take(64) {
                    if let Ok(TcpOption::Sack(blocks)) = option {
                        black_box(blocks.iter().count());
                    }
                    black_box(option.ok());
                }
            }
        }
        IpProtocol::UDP => {
            if let Ok(udp) = UdpDatagram::parse(bytes) {
                black_box((
                    udp.src_port(),
                    udp.dst_port(),
                    udp.checksum(),
                    udp.payload().len(),
                ));
            }
        }
        _ => {
            if let Ok(icmp) = IcmpPacket::parse(bytes) {
                black_box((
                    icmp.kind(),
                    icmp.code(),
                    icmp.checksum(),
                    icmp.rest_of_header(),
                    icmp.echo_ident(),
                    icmp.echo_seq(),
                    icmp.body().len(),
                ));
            }
        }
    }
}

thread_local! {
    static SEEDS: Vec<Vec<u8>> = seeds();
}

/// Valid seed packets of every kind.
fn seeds() -> Vec<Vec<u8>> {
    let pool = BufPool::new(1 << 20);
    let v4 = ("10.0.0.1".parse().unwrap(), "10.0.0.2".parse().unwrap());
    let v6 = ("fd00::1".parse().unwrap(), "fd00::2".parse().unwrap());
    let mut out = Vec::new();
    for (src, dst) in [v4, v6] {
        let ip = IpRepr::new(src, dst);
        let mut b = pool.allocate(100, 16, 0);
        b.append(&[0x5a; 16]);
        UdpRepr {
            src_port: 1,
            dst_port: 2,
        }
        .emit(&ip, &mut b, ChecksumMode::Compute)
        .unwrap();
        out.push(b.as_slice().to_vec());
        let sack = [(1, 2), (3, 4)];
        let mut b = pool.allocate(100, 4, 0);
        b.append(b"data");
        TcpRepr {
            src_port: 3,
            dst_port: 4,
            seq: 5,
            ack: 6,
            flags: TcpFlags::ACK,
            window: 7,
            urgent: 0,
            options: TcpOptions {
                mss: Some(1400),
                window_scale: Some(3),
                sack_permitted: true,
                timestamps: Some((8, 9)),
                sack: &sack,
            },
        }
        .emit(&ip, &mut b, ChecksumMode::Compute)
        .unwrap();
        out.push(b.as_slice().to_vec());
    }
    out
}

/// 20 000 cases per strategy by default; `PROPTEST_CASES` overrides.
fn cases() -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20_000)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]
    #[test]
    fn arbitrary_bytes(bytes in prop::collection::vec(any::<u8>(), 0..200)) {
        exercise(&bytes);
    }
    #[test]
    fn arbitrary_ip_headers(first in prop::sample::select(vec![0x45u8, 0x46, 0x4f, 0x60, 0x40]), rest in prop::collection::vec(any::<u8>(), 0..120)) {
        let mut bytes = vec![first];
        bytes.extend(rest);
        exercise(&bytes);
    }
    #[test]
    fn mutated_valid_packets(
        seed in 0usize..4,
        edits in prop::collection::vec((any::<usize>(), any::<u8>()), 1..8),
        cut in any::<usize>(),
        extend in prop::collection::vec(any::<u8>(), 0..8),
    ) {
        let mut bytes = SEEDS.with(|s| s[seed].clone());
        for (at, value) in edits {
            let at = at % bytes.len();
            bytes[at] = value;
        }
        bytes.truncate(cut % (bytes.len() + 1) + bytes.len() / 2);
        bytes.extend(extend);
        exercise(&bytes);
    }
}
