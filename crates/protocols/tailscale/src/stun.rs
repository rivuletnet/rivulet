//! STUN binding requests and responses (RFC 5389), the part a node needs to
//! learn the address its NAT maps its UDP socket to.
//!
//! Requests carry the same attributes as Tailscale's (`SOFTWARE` with the
//! value `tailnode`, then `FINGERPRINT`), so DERP servers accept them.
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// A transaction identifier.
pub(crate) type TxId = [u8; 12];

const HEADER_LEN: usize = 20;
const MAGIC_COOKIE: [u8; 4] = [0x21, 0x12, 0xa4, 0x42];
const BINDING_REQUEST: [u8; 2] = [0x00, 0x01];
const BINDING_SUCCESS: [u8; 2] = [0x01, 0x01];
const ATTR_MAPPED_ADDRESS: u16 = 0x0001;
const ATTR_XOR_MAPPED_ADDRESS: u16 = 0x0020;
/// The pre-standard number some servers still use.
const ATTR_XOR_MAPPED_ADDRESS_ALT: u16 = 0x8020;
const ATTR_SOFTWARE: u16 = 0x8022;
const ATTR_FINGERPRINT: u16 = 0x8028;
const SOFTWARE: &[u8; 8] = b"tailnode";
const FINGERPRINT_XOR: u32 = 0x5354_554e;

/// CRC-32 (IEEE 802.3), as STUN's fingerprint uses it.
pub(crate) fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// A binding request with transaction `tx`.
pub(crate) fn request(tx: &TxId) -> Vec<u8> {
    let mut b = Vec::with_capacity(HEADER_LEN + 12 + 8);
    b.extend_from_slice(&BINDING_REQUEST);
    // Attributes: SOFTWARE (4 + 8) and FINGERPRINT (4 + 4).
    b.extend_from_slice(&20u16.to_be_bytes());
    b.extend_from_slice(&MAGIC_COOKIE);
    b.extend_from_slice(tx);
    b.extend_from_slice(&ATTR_SOFTWARE.to_be_bytes());
    b.extend_from_slice(&(SOFTWARE.len() as u16).to_be_bytes());
    b.extend_from_slice(SOFTWARE);
    let fingerprint = crc32(&b) ^ FINGERPRINT_XOR;
    b.extend_from_slice(&ATTR_FINGERPRINT.to_be_bytes());
    b.extend_from_slice(&4u16.to_be_bytes());
    b.extend_from_slice(&fingerprint.to_be_bytes());
    b
}

/// Whether `b` looks like a STUN message: the two top bits clear and the
/// magic cookie in place.
pub(crate) fn is_stun(b: &[u8]) -> bool {
    b.len() >= HEADER_LEN && b[0] & 0xc0 == 0 && b[4..8] == MAGIC_COOKIE
}

/// Calls `f` with each attribute's type and value; `None` if they are
/// malformed.
fn attributes(mut b: &[u8], mut f: impl FnMut(u16, &[u8])) -> Option<()> {
    while !b.is_empty() {
        if b.len() < 4 {
            return None;
        }
        let kind = u16::from_be_bytes([b[0], b[1]]);
        let len = usize::from(u16::from_be_bytes([b[2], b[3]]));
        let padded = (len + 3) & !3;
        b = &b[4..];
        if padded > b.len() {
            return None;
        }
        f(kind, &b[..len]);
        b = &b[padded..];
    }
    Some(())
}

fn address(family: u8, bytes: &[u8]) -> Option<IpAddr> {
    match family {
        1 => Some(IpAddr::V4(Ipv4Addr::from(
            <[u8; 4]>::try_from(bytes.get(..4)?).ok()?,
        ))),
        2 => Some(IpAddr::V6(Ipv6Addr::from(
            <[u8; 16]>::try_from(bytes.get(..16)?).ok()?,
        ))),
        _ => None,
    }
}

fn unmap(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        v4 => v4,
    }
}

/// Reads a binding success response: its transaction and the mapped
/// address, preferring `XOR-MAPPED-ADDRESS` over `MAPPED-ADDRESS`.
pub(crate) fn parse_response(b: &[u8]) -> Option<(TxId, SocketAddr)> {
    if !is_stun(b) || b[..2] != BINDING_SUCCESS {
        return None;
    }
    let tx: TxId = b[8..20].try_into().expect("12 bytes");
    let len = usize::from(u16::from_be_bytes([b[2], b[3]]));
    let body = b.get(HEADER_LEN..HEADER_LEN + len)?;
    let mut xor = None;
    let mut plain = None;
    attributes(body, |kind, value| {
        if value.len() < 4 {
            return;
        }
        let family = value[1];
        let port = u16::from_be_bytes([value[2], value[3]]);
        match kind {
            ATTR_XOR_MAPPED_ADDRESS | ATTR_XOR_MAPPED_ADDRESS_ALT => {
                let mut key = [0; 16];
                key[..4].copy_from_slice(&MAGIC_COOKIE);
                key[4..].copy_from_slice(&tx);
                let bytes: Vec<u8> = value[4..].iter().zip(key).map(|(b, k)| b ^ k).collect();
                if let Some(ip) = address(family, &bytes) {
                    xor = Some(SocketAddr::new(unmap(ip), port ^ 0x2112));
                }
            }
            ATTR_MAPPED_ADDRESS => {
                if let Some(ip) = address(family, &value[4..]) {
                    plain = Some(SocketAddr::new(unmap(ip), port));
                }
            }
            _ => {}
        }
    })?;
    Some((tx, xor.or(plain)?))
}

/// A binding success response, as a STUN server sends it; for tests.
#[cfg(test)]
pub(crate) fn response(tx: &TxId, mapped: SocketAddr) -> Vec<u8> {
    let ip: Vec<u8> = match mapped.ip() {
        IpAddr::V4(v4) => v4.octets().to_vec(),
        IpAddr::V6(v6) => v6.octets().to_vec(),
    };
    let mut key = [0; 16];
    key[..4].copy_from_slice(&MAGIC_COOKIE);
    key[4..].copy_from_slice(tx);
    let mut b = Vec::new();
    b.extend_from_slice(&BINDING_SUCCESS);
    b.extend_from_slice(&((8 + ip.len()) as u16).to_be_bytes());
    b.extend_from_slice(&MAGIC_COOKIE);
    b.extend_from_slice(tx);
    b.extend_from_slice(&ATTR_XOR_MAPPED_ADDRESS.to_be_bytes());
    b.extend_from_slice(&((4 + ip.len()) as u16).to_be_bytes());
    b.push(0);
    b.push(if mapped.is_ipv4() { 1 } else { 2 });
    b.extend_from_slice(&(mapped.port() ^ 0x2112).to_be_bytes());
    b.extend(ip.iter().zip(key).map(|(b, k)| b ^ k));
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 5769 section 2.2: an IPv4 response, with MESSAGE-INTEGRITY and
    /// FINGERPRINT.
    const RFC5769_IPV4: &[u8] = &[
        0x01, 0x01, 0x00, 0x3c, 0x21, 0x12, 0xa4, 0x42, 0xb7, 0xe7, 0xa7, 0x01, 0xbc, 0x34, 0xd6,
        0x86, 0xfa, 0x87, 0xdf, 0xae, 0x80, 0x22, 0x00, 0x0b, 0x74, 0x65, 0x73, 0x74, 0x20, 0x76,
        0x65, 0x63, 0x74, 0x6f, 0x72, 0x20, 0x00, 0x20, 0x00, 0x08, 0x00, 0x01, 0xa1, 0x47, 0xe1,
        0x12, 0xa6, 0x43, 0x00, 0x08, 0x00, 0x14, 0x2b, 0x91, 0xf5, 0x99, 0xfd, 0x9e, 0x90, 0xc3,
        0x8c, 0x74, 0x89, 0xf9, 0x2a, 0xf9, 0xba, 0x53, 0xf0, 0x6b, 0xe7, 0xd7, 0x80, 0x28, 0x00,
        0x04, 0xc0, 0x7d, 0x4c, 0x96,
    ];

    #[test]
    fn rfc5769_response_and_fingerprint() {
        let (tx, mapped) = parse_response(RFC5769_IPV4).unwrap();
        assert_eq!(tx[..4], [0xb7, 0xe7, 0xa7, 0x01]);
        assert_eq!(mapped, "192.0.2.1:32853".parse().unwrap());
        let n = RFC5769_IPV4.len();
        let fingerprint = crc32(&RFC5769_IPV4[..n - 8]) ^ FINGERPRINT_XOR;
        assert_eq!(fingerprint.to_be_bytes(), RFC5769_IPV4[n - 4..]);
    }

    #[test]
    fn requests_match_tailscale() {
        let tx = [7; 12];
        let b = request(&tx);
        assert_eq!(b.len(), 40);
        assert!(is_stun(&b));
        assert_eq!(&b[..4], &[0x00, 0x01, 0x00, 0x14]);
        assert_eq!(&b[20..32], b"\x80\x22\x00\x08tailnode");
        assert_eq!(&b[32..36], &[0x80, 0x28, 0x00, 0x04]);
        let fingerprint = crc32(&b[..32]) ^ FINGERPRINT_XOR;
        assert_eq!(b[36..], fingerprint.to_be_bytes());
        // A request is not a response.
        assert!(parse_response(&b).is_none());
    }

    #[test]
    fn responses_round_trip() {
        let tx = [3; 12];
        for mapped in ["203.0.113.9:41641", "[2001:db8::1]:3478"] {
            let mapped: SocketAddr = mapped.parse().unwrap();
            assert_eq!(parse_response(&response(&tx, mapped)), Some((tx, mapped)));
        }
        let mut truncated = response(&tx, "203.0.113.9:1".parse().unwrap());
        truncated.truncate(26);
        assert!(parse_response(&truncated).is_none());
        assert!(!is_stun(b"TS\xf0\x9f\x92\xac and more bytes"));
    }
}
