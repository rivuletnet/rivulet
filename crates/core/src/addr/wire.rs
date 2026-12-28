//! Destinations on the wire in the SOCKS5 shape (RFC 1928 section 5): a
//! one-byte address type, the address (four or sixteen bytes, or a length
//! byte and a domain name) and a big-endian port.
//!
//! Protocols reuse the shape with their own type codes and, in Mux.Cool, with
//! the port in front of the address; a [`Layout`] names both. Shared here so
//! every protocol crate encodes destinations the same way.
use super::{DomainName, Target};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// Type codes and field order of one address encoding.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Layout {
    /// Type code of an IPv4 address.
    pub ipv4: u8,
    /// Type code of a domain name.
    pub domain: u8,
    /// Type code of an IPv6 address.
    pub ipv6: u8,
    /// Whether the port comes before the address type instead of after the
    /// address.
    pub port_first: bool,
}

/// SOCKS5 (RFC 1928): IPv4 1, domain 3, IPv6 4, port last. Also the
/// request headers of Shadowsocks, Trojan and sing-box's UDP over TCP and
/// multiplexing.
pub const SOCKS: Layout = Layout {
    ipv4: 1,
    domain: 3,
    ipv6: 4,
    port_first: false,
};

/// The datagram addresses of sing-box's UDP over TCP: IPv4 0, IPv6 1,
/// domain 2, port last.
pub const UOT: Layout = Layout {
    ipv4: 0,
    domain: 2,
    ipv6: 1,
    port_first: false,
};

/// Xray's Mux.Cool and XUDP (also VMess and VLESS): the port first, then
/// IPv4 1, domain 2, IPv6 3.
pub const MUX_COOL: Layout = Layout {
    ipv4: 1,
    domain: 2,
    ipv6: 3,
    port_first: true,
};

/// Longest encoding: type, length, a 255-byte name and the port.
pub const MAX_LEN: usize = 1 + 1 + 255 + 2;

/// Why an encoded address was refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DecodeError {
    /// More bytes are needed. The value is a lower bound on the encoded
    /// length (the exact length once the bytes seen so far determine it),
    /// always larger than the input.
    Incomplete(usize),
    /// The type code is none of the layout's three.
    UnknownType,
    /// The domain is empty, not UTF-8 or not a valid host name.
    InvalidDomain,
}

/// Encoded length of `target` (the same in every layout).
pub fn encoded_len(target: &Target) -> usize {
    match target {
        Target::Socket(addr) => match addr.ip().to_canonical() {
            IpAddr::V4(_) => 1 + 4 + 2,
            IpAddr::V6(_) => 1 + 16 + 2,
        },
        Target::Domain(name, _) => 1 + 1 + name.as_str().len() + 2,
    }
}

/// Encodes `target` at the start of `out`, which must hold at least
/// [`encoded_len`] bytes, and returns that length. IPv4-mapped IPv6
/// addresses are written as IPv4; IPv6 scope IDs are not carried.
pub fn encode(layout: Layout, target: &Target, out: &mut [u8]) -> usize {
    let port = match target {
        Target::Socket(addr) => addr.port(),
        Target::Domain(_, port) => *port,
    };
    let mut n = 0;
    if layout.port_first {
        out[..2].copy_from_slice(&port.to_be_bytes());
        n = 2;
    }
    match target {
        Target::Socket(addr) => match addr.ip().to_canonical() {
            IpAddr::V4(ip) => {
                out[n] = layout.ipv4;
                out[n + 1..n + 5].copy_from_slice(&ip.octets());
                n += 5;
            }
            IpAddr::V6(ip) => {
                out[n] = layout.ipv6;
                out[n + 1..n + 17].copy_from_slice(&ip.octets());
                n += 17;
            }
        },
        Target::Domain(name, _) => {
            // A validated name has at most 253 bytes, so its length fits.
            let host = name.as_str().as_bytes();
            out[n] = layout.domain;
            out[n + 1] = host.len() as u8;
            out[n + 2..n + 2 + host.len()].copy_from_slice(host);
            n += 2 + host.len();
        }
    }
    if !layout.port_first {
        out[n..n + 2].copy_from_slice(&port.to_be_bytes());
        n += 2;
    }
    n
}

/// Appends `target` to `out`.
pub fn encode_to_vec(layout: Layout, target: &Target, out: &mut Vec<u8>) {
    let start = out.len();
    out.resize(start + encoded_len(target), 0);
    encode(layout, target, &mut out[start..]);
}

/// Decodes the address at the start of `input`, returning it and the
/// number of bytes it occupies.
///
/// A domain that spells an IP address (some clients send IP literals that
/// way) becomes a numeric destination.
pub fn decode(layout: Layout, input: &[u8]) -> Result<(Target, usize), DecodeError> {
    let at = if layout.port_first { 2 } else { 0 };
    let Some(&kind) = input.get(at) else {
        return Err(DecodeError::Incomplete(at + 2));
    };
    let (start, len) = if kind == layout.ipv4 {
        (at + 1, 4)
    } else if kind == layout.ipv6 {
        (at + 1, 16)
    } else if kind == layout.domain {
        let Some(&len) = input.get(at + 1) else {
            return Err(DecodeError::Incomplete(at + 2));
        };
        if len == 0 {
            return Err(DecodeError::InvalidDomain);
        }
        (at + 2, usize::from(len))
    } else {
        return Err(DecodeError::UnknownType);
    };
    let total = start + len + if layout.port_first { 0 } else { 2 };
    if input.len() < total {
        return Err(DecodeError::Incomplete(total));
    }
    let host = &input[start..start + len];
    let port_at = if layout.port_first { 0 } else { total - 2 };
    let port = u16::from_be_bytes([input[port_at], input[port_at + 1]]);
    let target = if kind == layout.ipv4 {
        let octets: [u8; 4] = host.try_into().expect("checked length");
        Target::Socket(SocketAddr::new(Ipv4Addr::from(octets).into(), port))
    } else if kind == layout.ipv6 {
        let octets: [u8; 16] = host.try_into().expect("checked length");
        Target::Socket(SocketAddr::new(Ipv6Addr::from(octets).into(), port))
    } else {
        let host = std::str::from_utf8(host).map_err(|_| DecodeError::InvalidDomain)?;
        host_target(host, port).ok_or(DecodeError::InvalidDomain)?
    };
    Ok((target, total))
}

/// A host name that may carry an IP literal.
fn host_target(host: &str, port: u16) -> Option<Target> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Some(Target::Socket(SocketAddr::new(ip, port)));
    }
    DomainName::new(host)
        .ok()
        .map(|name| Target::Domain(name, port))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn domain(name: &str, port: u16) -> Target {
        Target::Domain(DomainName::new(name).unwrap(), port)
    }

    fn targets() -> [Target; 4] {
        [
            Target::Socket("127.0.0.1:53".parse().unwrap()),
            Target::Socket("[2001:db8::1]:65535".parse().unwrap()),
            domain("example.org", 80),
            domain(&format!("{}.{}", "a".repeat(63), "b".repeat(63)), 1),
        ]
    }

    #[test]
    fn roundtrip_in_every_layout() {
        for layout in [SOCKS, UOT, MUX_COOL] {
            for target in targets() {
                let mut out = [0; MAX_LEN];
                let n = encode(layout, &target, &mut out);
                assert_eq!(n, encoded_len(&target));
                assert_eq!(decode(layout, &out[..n]), Ok((target.clone(), n)));
                let mut longer = out[..n].to_vec();
                longer.extend_from_slice(b"rest");
                assert_eq!(decode(layout, &longer), Ok((target.clone(), n)));
                for end in 0..n {
                    match decode(layout, &out[..end]) {
                        Err(DecodeError::Incomplete(at_least)) => {
                            assert!(at_least > end && at_least <= n, "{layout:?} {end}");
                        }
                        other => panic!("{layout:?} {target:?} {end}: {other:?}"),
                    }
                }
            }
        }
    }

    #[test]
    fn known_encodings() {
        let mut out = [0; MAX_LEN];
        let v4 = Target::Socket("1.2.3.4:80".parse().unwrap());
        let n = encode(SOCKS, &v4, &mut out);
        assert_eq!(&out[..n], &[1, 1, 2, 3, 4, 0, 80]);
        let n = encode(UOT, &v4, &mut out);
        assert_eq!(&out[..n], &[0, 1, 2, 3, 4, 0, 80]);
        let n = encode(MUX_COOL, &v4, &mut out);
        assert_eq!(&out[..n], &[0, 80, 1, 1, 2, 3, 4]);
        let n = encode(MUX_COOL, &domain("a.b", 443), &mut out);
        assert_eq!(&out[..n], &[1, 187, 2, 3, b'a', b'.', b'b']);
        let n = encode(UOT, &Target::Socket("[::1]:1".parse().unwrap()), &mut out);
        assert_eq!(out[0], 1);
        assert_eq!(n, 19);
        // IPv4-mapped addresses go out as IPv4.
        let mapped = Target::Socket("[::ffff:1.2.3.4]:80".parse().unwrap());
        assert_eq!(encoded_len(&mapped), 7);
        let n = encode(SOCKS, &mapped, &mut out);
        assert_eq!(&out[..n], &[1, 1, 2, 3, 4, 0, 80]);
    }

    #[test]
    fn rejects_bad_addresses() {
        assert_eq!(decode(SOCKS, &[9, 0, 0]), Err(DecodeError::UnknownType));
        assert_eq!(decode(UOT, &[3, 0, 0]), Err(DecodeError::UnknownType));
        assert_eq!(
            decode(SOCKS, &[3, 0, 0, 0]),
            Err(DecodeError::InvalidDomain)
        );
        assert_eq!(
            decode(SOCKS, &[3, 1, b'.', 0, 80]),
            Err(DecodeError::InvalidDomain)
        );
        assert_eq!(
            decode(MUX_COOL, &[0, 80, 2, 2, 0xff, 0xfe]),
            Err(DecodeError::InvalidDomain)
        );
    }

    #[test]
    fn domain_carrying_ip_literal_is_numeric() {
        let mut input = vec![3, 8];
        input.extend_from_slice(b"10.0.0.1");
        input.extend_from_slice(&[0, 80]);
        assert_eq!(
            decode(SOCKS, &input).unwrap().0,
            Target::Socket("10.0.0.1:80".parse().unwrap())
        );
    }
}
