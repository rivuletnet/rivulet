//! Answers to pings: ICMP and ICMPv6 echo requests to a node's own
//! addresses are answered in front of the userspace stack, which does not
//! handle ICMP.

const ICMP: u8 = 1;
const ICMPV6: u8 = 58;
const TTL: u8 = 64;

/// The echo reply to `packet` if it is an unfragmented ICMP or ICMPv6 echo
/// request: addresses swapped, type changed, checksums updated.
pub fn reply(packet: &[u8]) -> Option<Vec<u8>> {
    let mut out = packet.to_vec();
    match *packet.first()? >> 4 {
        4 => {
            let ihl = usize::from(packet[0] & 0x0f) * 4;
            let total = usize::from(u16::from_be_bytes([*packet.get(2)?, *packet.get(3)?]));
            // More fragments or a fragment offset: not a whole request.
            let fragment = u16::from_be_bytes([*packet.get(6)?, *packet.get(7)?]) & 0x3fff;
            if ihl < 20 || total < ihl + 8 || total > packet.len() || fragment != 0 {
                return None;
            }
            if packet[9] != ICMP || packet[ihl] != 8 || packet[ihl + 1] != 0 {
                return None;
            }
            out.truncate(total);
            let (src, dst) = (packet[12..16].to_vec(), packet[16..20].to_vec());
            out[12..16].copy_from_slice(&dst);
            out[16..20].copy_from_slice(&src);
            out[8] = TTL;
            out[10..12].copy_from_slice(&[0, 0]);
            let header = rivulet_netstack::checksum::checksum(&out[..ihl]);
            out[10..12].copy_from_slice(&header.to_be_bytes());
            out[ihl] = 0;
            update(&mut out[ihl..], 0x0800, 0x0000);
            Some(out)
        }
        6 => {
            let total = 40 + usize::from(u16::from_be_bytes([*packet.get(4)?, *packet.get(5)?]));
            if total < 48 || total > packet.len() || packet[6] != ICMPV6 {
                return None;
            }
            if packet[40] != 128 || packet[41] != 0 {
                return None;
            }
            out.truncate(total);
            let (src, dst) = (packet[8..24].to_vec(), packet[24..40].to_vec());
            out[8..24].copy_from_slice(&dst);
            out[24..40].copy_from_slice(&src);
            out[7] = TTL;
            // The pseudo-header sum does not change with the addresses
            // swapped; only the type does.
            out[40] = 129;
            update(&mut out[40..], 0x8000, 0x8100);
            Some(out)
        }
        _ => None,
    }
}

/// Updates the checksum at bytes 2..4 of an ICMP message after its first
/// word changed from `old` to `new`.
fn update(icmp: &mut [u8], old: u16, new: u16) {
    let stored = u16::from_be_bytes([icmp[2], icmp[3]]);
    let checksum = rivulet_netstack::checksum::update_u16(stored, old, new);
    icmp[2..4].copy_from_slice(&checksum.to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_netstack::checksum::{checksum, pseudo_header, verify};
    use std::net::IpAddr;

    fn v4_request() -> Vec<u8> {
        let mut icmp = vec![8, 0, 0, 0, 0x12, 0x34, 0, 1];
        icmp.extend_from_slice(b"ping payload");
        let sum = checksum(&icmp);
        icmp[2..4].copy_from_slice(&sum.to_be_bytes());
        let total = (20 + icmp.len()) as u16;
        let mut p = vec![0x45, 0, 0, 0, 0, 1, 0x40, 0, 7, ICMP, 0, 0];
        p[2..4].copy_from_slice(&total.to_be_bytes());
        p.extend_from_slice(&[100, 64, 0, 2, 100, 64, 0, 1]);
        let sum = checksum(&p);
        p[10..12].copy_from_slice(&sum.to_be_bytes());
        p.extend_from_slice(&icmp);
        p
    }

    #[test]
    fn answers_ipv4_echo() {
        let request = v4_request();
        let reply = reply(&request).unwrap();
        assert_eq!(&reply[12..16], &[100, 64, 0, 1]);
        assert_eq!(&reply[16..20], &[100, 64, 0, 2]);
        assert_eq!(reply[20], 0, "echo reply");
        assert!(verify(&reply[..20]), "IP header checksum");
        assert!(verify(&reply[20..]), "ICMP checksum");
        assert_eq!(
            &reply[24..],
            &request[24..],
            "identifier, sequence and data kept"
        );
        let mut reply_to_reply = reply.clone();
        reply_to_reply[20] = 0;
        assert!(super::reply(&reply_to_reply).is_none());
        let mut fragment = request.clone();
        fragment[6] = 0x20; // more fragments
        assert!(super::reply(&fragment).is_none());
    }

    #[test]
    fn answers_ipv6_echo() {
        let src: IpAddr = "fd7a:115c:a1e0::2".parse().unwrap();
        let dst: IpAddr = "fd7a:115c:a1e0::1".parse().unwrap();
        let mut icmp = vec![128, 0, 0, 0, 0, 9, 0, 1, 1, 2, 3];
        let mut sum = pseudo_header(src, dst, ICMPV6, icmp.len() as u32);
        sum.add(&icmp);
        icmp[2..4].copy_from_slice(&sum.finish().to_be_bytes());
        let mut p = vec![0x60, 0, 0, 0, 0, icmp.len() as u8, ICMPV6, 3];
        for ip in [src, dst] {
            let IpAddr::V6(v6) = ip else { unreachable!() };
            p.extend_from_slice(&v6.octets());
        }
        p.extend_from_slice(&icmp);
        let reply = reply(&p).unwrap();
        assert_eq!(reply[40], 129);
        let mut check = pseudo_header(dst, src, ICMPV6, icmp.len() as u32);
        check.add(&reply[40..]);
        assert_eq!(check.fold(), 0xffff, "ICMPv6 checksum");
        assert_eq!(&reply[8..24], &p[24..40]);
    }
}
