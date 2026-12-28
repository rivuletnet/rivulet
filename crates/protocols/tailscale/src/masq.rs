//! Address rewriting for WireGuard-only peers that give this node an
//! address of their own (`SelfNodeV4MasqAddrForThisPeer`), such as a VPN
//! provider's exit nodes: packets to such a peer leave with that address as
//! their source, and packets from it come back addressed to this node's
//! tailnet address. Checksums are updated incrementally (RFC 1624): the IPv4
//! header's and the TCP, UDP and ICMPv6 ones, which cover the addresses
//! through the pseudo-header. IPv6 packets with extension headers keep
//! their transport checksum.
use std::net::IpAddr;

const TCP: u8 = 6;
const UDP: u8 = 17;
const ICMPV6: u8 = 58;

/// `checksum` updated for `old` bytes replaced with `new` (same length).
fn adjust(checksum: u16, old: &[u8], new: &[u8]) -> u16 {
    let word = |c: &[u8]| u32::from(u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)]));
    let mut sum = u32::from(!checksum);
    for chunk in old.chunks(2) {
        sum += 0xffff - word(chunk);
    }
    for chunk in new.chunks(2) {
        sum += word(chunk);
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

fn fix(packet: &mut [u8], at: usize, old: &[u8], new: &[u8], udp: bool) {
    let Some(field) = packet.get_mut(at..at + 2) else {
        return;
    };
    let checksum = u16::from_be_bytes([field[0], field[1]]);
    if udp && checksum == 0 {
        // No UDP checksum (IPv4 only); nothing to keep right.
        return;
    }
    let mut updated = adjust(checksum, old, new);
    if udp && updated == 0 {
        updated = 0xffff;
    }
    field.copy_from_slice(&updated.to_be_bytes());
}

/// Replaces the source (`source` set) or destination address of an IP
/// packet with `to`. Returns false, leaving the packet alone, when the
/// families differ or the packet is malformed.
fn rewrite(packet: &mut [u8], to: IpAddr, source: bool) -> bool {
    match (packet.first().map(|b| b >> 4), to) {
        (Some(4), IpAddr::V4(to)) if packet.len() >= 20 => {
            let header = usize::from(packet[0] & 0x0f) * 4;
            if header < 20 || packet.len() < header {
                return false;
            }
            let at = if source { 12 } else { 16 };
            let old: [u8; 4] = packet[at..at + 4].try_into().expect("4 bytes");
            let new = to.octets();
            packet[at..at + 4].copy_from_slice(&new);
            fix(packet, 10, &old, &new, false);
            // Only the first fragment carries the transport header.
            let offset = u16::from_be_bytes([packet[6], packet[7]]) & 0x1fff;
            if offset == 0 {
                match packet[9] {
                    TCP => fix(packet, header + 16, &old, &new, false),
                    UDP => fix(packet, header + 6, &old, &new, true),
                    _ => {}
                }
            }
            true
        }
        (Some(6), IpAddr::V6(to)) if packet.len() >= 40 => {
            let at = if source { 8 } else { 24 };
            let old: [u8; 16] = packet[at..at + 16].try_into().expect("16 bytes");
            let new = to.octets();
            packet[at..at + 16].copy_from_slice(&new);
            match packet[6] {
                TCP => fix(packet, 40 + 16, &old, &new, false),
                UDP => fix(packet, 40 + 6, &old, &new, false),
                ICMPV6 => fix(packet, 40 + 2, &old, &new, false),
                _ => {}
            }
            true
        }
        _ => false,
    }
}

/// Sets the source address of an outgoing packet.
fn set_source(packet: &mut [u8], to: IpAddr) -> bool {
    rewrite(packet, to, true)
}

/// Sets the destination address of an incoming packet.
fn set_destination(packet: &mut [u8], to: IpAddr) -> bool {
    rewrite(packet, to, false)
}

/// The address family of an IP packet: `Some(true)` for IPv6.
fn is_ipv6(packet: &[u8]) -> Option<bool> {
    match packet.first()? >> 4 {
        4 => Some(false),
        6 => Some(true),
        _ => None,
    }
}

/// The addresses a peer gives this node instead of its own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Masq {
    pub(crate) v4: Option<IpAddr>,
    pub(crate) v6: Option<IpAddr>,
}

impl Masq {
    /// Gives a packet to the peer the peer's address for this node as its
    /// source.
    pub(crate) fn outgoing(&self, packet: &mut [u8]) {
        let theirs = match is_ipv6(packet) {
            Some(true) => self.v6,
            Some(false) => self.v4,
            None => None,
        };
        if let Some(theirs) = theirs {
            set_source(packet, theirs);
        }
    }

    /// Addresses a packet from the peer to this node's own address of the
    /// family, `ours` being (IPv4, IPv6).
    pub(crate) fn incoming(&self, packet: &mut [u8], ours: (Option<IpAddr>, Option<IpAddr>)) {
        let ours = match is_ipv6(packet) {
            Some(true) => self.v6.and(ours.1),
            Some(false) => self.v4.and(ours.0),
            None => None,
        };
        if let Some(ours) = ours {
            set_destination(packet, ours);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sum(data: &[u8]) -> u32 {
        data.chunks(2)
            .map(|c| u32::from(u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)])))
            .sum()
    }

    fn finish(mut s: u32) -> u16 {
        while s >> 16 != 0 {
            s = (s & 0xffff) + (s >> 16);
        }
        !(s as u16)
    }

    /// An IPv4 packet with a TCP or UDP segment and correct checksums.
    fn ipv4(protocol: u8, src: [u8; 4], dst: [u8; 4]) -> Vec<u8> {
        let payload_len = if protocol == TCP { 20 + 5 } else { 8 + 5 };
        let mut p = vec![
            0x45,
            0,
            0,
            (20 + payload_len) as u8,
            0,
            0,
            0x40,
            0,
            64,
            protocol,
            0,
            0,
        ];
        p.extend_from_slice(&src);
        p.extend_from_slice(&dst);
        let mut segment = vec![0; payload_len - 5];
        segment[0..4].copy_from_slice(&[0x12, 0x34, 0x00, 0x50]);
        if protocol == TCP {
            segment[12] = 0x50;
        } else {
            segment[4..6].copy_from_slice(&(payload_len as u16).to_be_bytes());
        }
        segment.extend_from_slice(b"hello");
        let pseudo = sum(&src) + sum(&dst) + u32::from(protocol) + payload_len as u32;
        let checksum = finish(pseudo + sum(&segment));
        let at = if protocol == TCP { 16 } else { 6 };
        segment[at..at + 2].copy_from_slice(&checksum.to_be_bytes());
        let header = finish(sum(&p[..20]));
        p[10..12].copy_from_slice(&header.to_be_bytes());
        p.extend_from_slice(&segment);
        p
    }

    fn valid(p: &[u8]) -> bool {
        let protocol = p[9];
        let len = p.len() as u32 - 20;
        let pseudo = sum(&p[12..16]) + sum(&p[16..20]) + u32::from(protocol) + len;
        finish(sum(&p[..20])) == 0 && finish(pseudo + sum(&p[20..])) == 0
    }

    #[test]
    fn ipv4_rewrites_keep_checksums_right() {
        for protocol in [TCP, UDP] {
            let mut p = ipv4(protocol, [100, 64, 0, 1], [10, 0, 0, 9]);
            assert!(valid(&p));
            assert!(set_source(&mut p, "10.64.12.34".parse().unwrap()));
            assert_eq!(&p[12..16], &[10, 64, 12, 34]);
            assert!(valid(&p), "protocol {protocol}");
            assert!(set_destination(&mut p, "192.0.2.200".parse().unwrap()));
            assert!(valid(&p));
        }
        let mut p = ipv4(UDP, [1, 2, 3, 4], [5, 6, 7, 8]);
        assert!(
            !set_source(&mut p, "2001:db8::1".parse().unwrap()),
            "family"
        );
        assert!(!set_source(&mut [0x45, 0], "1.2.3.4".parse().unwrap()));
        assert_eq!(is_ipv6(&p), Some(false));
        // Through a peer's masquerade and back.
        let masq = Masq {
            v4: Some("10.64.0.2".parse().unwrap()),
            v6: None,
        };
        let mut p = ipv4(TCP, [100, 64, 0, 1], [10, 0, 0, 9]);
        masq.outgoing(&mut p);
        assert_eq!(&p[12..16], &[10, 64, 0, 2]);
        let mut reply = ipv4(TCP, [10, 0, 0, 9], [10, 64, 0, 2]);
        masq.incoming(&mut reply, (Some("100.64.0.1".parse().unwrap()), None));
        assert_eq!(&reply[16..20], &[100, 64, 0, 1]);
        assert!(valid(&reply));
    }

    #[test]
    fn ipv6_udp_rewrite() {
        let src: [u8; 16] = "fd7a:115c:a1e0::1"
            .parse::<std::net::Ipv6Addr>()
            .unwrap()
            .octets();
        let dst: [u8; 16] = "2001:db8::9"
            .parse::<std::net::Ipv6Addr>()
            .unwrap()
            .octets();
        let mut segment = vec![0x12, 0x34, 0x00, 0x35, 0x00, 13, 0, 0];
        segment.extend_from_slice(b"hello");
        let pseudo = sum(&src) + sum(&dst) + 13 + u32::from(UDP);
        let checksum = finish(pseudo + sum(&segment));
        segment[6..8].copy_from_slice(&checksum.to_be_bytes());
        let mut p = vec![0x60, 0, 0, 0, 0, 13, UDP, 64];
        p.extend_from_slice(&src);
        p.extend_from_slice(&dst);
        p.extend_from_slice(&segment);
        let new: IpAddr = "fc00:bbbb:bbbb:bb01::1:2".parse().unwrap();
        assert!(set_source(&mut p, new));
        let IpAddr::V6(new) = new else { unreachable!() };
        let pseudo = sum(&new.octets()) + sum(&dst) + 13 + u32::from(UDP);
        assert_eq!(finish(pseudo + sum(&p[40..])), 0);
    }
}
