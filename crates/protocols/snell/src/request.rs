//! The request layer: requests, replies and the UDP-over-TCP datagram
//! headers (`specs/snell.md`, "请求层" and "UDP over TCP").
use rivulet_core::addr::Target;
use std::{
    fmt,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
};

const REQUEST_VERSION: u8 = 0x01;
/// Command: connect, reusable (Surge uses it for every TCP request).
pub const CMD_CONNECT: u8 = 0x05;
/// Command: UDP over TCP.
pub const CMD_UDP: u8 = 0x06;
/// Command: ping.
pub const CMD_PING: u8 = 0x00;
/// Upstream datagram command byte (forward).
const UDP_FORWARD: u8 = 0x01;

/// Host text and port of a target, as a Snell request carries it.
fn host_port(target: &Target) -> (String, u16) {
    match target {
        Target::Domain(name, port) => (name.as_str().to_owned(), *port),
        Target::Socket(addr) => (addr.ip().to_string(), addr.port()),
    }
}

/// A connect request for `target`: the host is always text, IPv6 literals
/// without brackets. The client ID is empty.
pub fn connect(target: &Target) -> Vec<u8> {
    let (host, port) = host_port(target);
    let mut out = Vec::with_capacity(6 + host.len());
    out.extend([REQUEST_VERSION, CMD_CONNECT, 0, host.len() as u8]);
    out.extend(host.as_bytes());
    out.extend(port.to_be_bytes());
    out
}

/// A request without an address (UDP or ping).
pub fn bare(command: u8) -> [u8; 3] {
    [REQUEST_VERSION, command, 0]
}

/// The server's answer at the start of a logical connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// The tunnel is open; the rest of the record is downstream data.
    Tunnel,
    /// Answer to a ping.
    Pong,
    /// The server could not serve the request.
    Error(ServerError),
}

/// An error reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerError {
    /// Error code.
    pub code: u8,
    /// The server's message text.
    pub message: String,
}

impl ServerError {
    /// Error code `0x65`: the target closed before sending anything.
    pub const REMOTE_EOF: u8 = 0x65;
}

impl fmt::Display for ServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "server error {:#04x}: {}", self.code, self.message)
    }
}

impl std::error::Error for ServerError {}

/// Parses the reply at the start of the first record; returns it and the
/// number of bytes it took. `None` for a malformed reply.
pub fn reply(record: &[u8]) -> Option<(Reply, usize)> {
    match *record.first()? {
        0x00 => Some((Reply::Tunnel, 1)),
        0x01 => Some((Reply::Pong, 1)),
        0x02 => {
            let (&code, rest) = record[1..].split_first()?;
            let (&len, rest) = rest.split_first()?;
            // Nothing may follow the message.
            if rest.len() != usize::from(len) {
                return None;
            }
            let message = String::from_utf8_lossy(rest).into_owned();
            Some((Reply::Error(ServerError { code, message }), record.len()))
        }
        _ => None,
    }
}

/// Length of the upstream datagram header for `peer`.
pub fn datagram_header_len(peer: &Target) -> usize {
    1 + match peer {
        Target::Domain(name, _) => 1 + name.as_str().len(),
        Target::Socket(SocketAddr::V4(_)) => 2 + 4,
        Target::Socket(SocketAddr::V6(_)) => 2 + 16,
    } + 2
}

/// Writes the upstream datagram header for `peer` into `out`, which must be
/// [`datagram_header_len`] bytes.
pub fn datagram_header(peer: &Target, out: &mut [u8]) {
    let (address, port_bytes) = out.split_at_mut(out.len() - 2);
    address[0] = UDP_FORWARD;
    let port = match peer {
        Target::Domain(name, port) => {
            address[1] = name.as_str().len() as u8;
            address[2..].copy_from_slice(name.as_str().as_bytes());
            *port
        }
        Target::Socket(SocketAddr::V4(a)) => {
            address[1..3].copy_from_slice(&[0, 0x04]);
            address[3..].copy_from_slice(&a.ip().octets());
            a.port()
        }
        Target::Socket(SocketAddr::V6(a)) => {
            address[1..3].copy_from_slice(&[0, 0x06]);
            address[3..].copy_from_slice(&a.ip().octets());
            a.port()
        }
    };
    port_bytes.copy_from_slice(&port.to_be_bytes());
}

/// Outcome of parsing a downstream datagram record.
#[derive(Debug, PartialEq, Eq)]
pub enum Downstream {
    /// A datagram from `peer`; the payload starts at `offset`.
    Datagram {
        /// Source address.
        peer: SocketAddr,
        /// Start of the payload in the record.
        offset: usize,
    },
    /// A record that is not a datagram; skip it.
    Ignored,
}

/// Parses a downstream datagram record. An IPv4-mapped IPv6 source is
/// reported as the IPv4 address. `None` for a malformed record.
pub fn downstream(record: &[u8]) -> Option<Downstream> {
    if record.len() < 8 {
        return None;
    }
    let (ip, rest): (IpAddr, usize) = match record[0] {
        0x04 => {
            let octets: [u8; 4] = record[1..5].try_into().ok()?;
            (Ipv4Addr::from(octets).into(), 5)
        }
        0x06 => {
            let octets: [u8; 16] = record.get(1..17)?.try_into().ok()?;
            (Ipv6Addr::from(octets).into(), 17)
        }
        _ => return Some(Downstream::Ignored),
    };
    let port = u16::from_be_bytes(record.get(rest..rest + 2)?.try_into().ok()?);
    // The official servers report IPv4 sources as IPv4-mapped IPv6
    // addresses; the application sent to the IPv4 address.
    Some(Downstream::Datagram {
        peer: SocketAddr::new(ip.to_canonical(), port),
        offset: rest + 2,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::addr::DomainName;

    #[test]
    fn connect_requests() {
        let domain = Target::Domain(DomainName::new("Example.com").unwrap(), 443);
        let mut want = vec![1, 5, 0, 11];
        want.extend(b"example.com");
        want.extend([1, 0xbb]);
        assert_eq!(connect(&domain), want);
        let v6 = Target::Socket("[::1]:80".parse().unwrap());
        assert_eq!(connect(&v6), [1, 5, 0, 3, b':', b':', b'1', 0, 80]);
        let v4 = Target::Socket("10.0.0.1:53".parse().unwrap());
        assert_eq!(&connect(&v4)[4..12], b"10.0.0.1");
        assert_eq!(bare(CMD_UDP), [1, 6, 0]);
    }

    #[test]
    fn replies() {
        assert_eq!(reply(&[0, 9, 9]), Some((Reply::Tunnel, 1)));
        assert_eq!(reply(&[1]), Some((Reply::Pong, 1)));
        let mut err = vec![2, 6, 18];
        err.extend(b"connection refused");
        let (r, n) = reply(&err).unwrap();
        assert_eq!(n, err.len());
        assert_eq!(
            r,
            Reply::Error(ServerError {
                code: 6,
                message: "connection refused".into()
            })
        );
        err.push(0);
        assert_eq!(reply(&err), None);
        assert_eq!(reply(&[2, 1]), None);
        assert_eq!(reply(&[9]), None);
        assert_eq!(reply(&[]), None);
    }

    #[test]
    fn datagram_headers() {
        for (peer, want) in [
            (
                Target::Socket("1.2.3.4:53".parse().unwrap()),
                vec![1, 0, 4, 1, 2, 3, 4, 0, 53],
            ),
            (
                Target::Domain(DomainName::new("a.io").unwrap(), 443),
                vec![1, 4, b'a', b'.', b'i', b'o', 1, 0xbb],
            ),
        ] {
            let mut out = vec![0; datagram_header_len(&peer)];
            datagram_header(&peer, &mut out);
            assert_eq!(out, want);
        }
        let v6 = Target::Socket("[::1]:1".parse().unwrap());
        let mut out = vec![0; datagram_header_len(&v6)];
        datagram_header(&v6, &mut out);
        assert_eq!(out.len(), 1 + 2 + 16 + 2);
        assert_eq!(&out[..3], &[1, 0, 6]);
    }

    #[test]
    fn downstream_records() {
        let rec = [4, 127, 0, 0, 1, 0, 53, b'x'];
        assert_eq!(
            downstream(&rec),
            Some(Downstream::Datagram {
                peer: "127.0.0.1:53".parse().unwrap(),
                offset: 7
            })
        );
        let mut v6 = vec![6];
        v6.extend(Ipv6Addr::LOCALHOST.octets());
        v6.extend([0, 1]);
        assert!(matches!(
            downstream(&v6),
            Some(Downstream::Datagram { offset: 19, .. })
        ));
        let mut mapped = vec![6];
        mapped.extend("::ffff:10.1.2.3".parse::<Ipv6Addr>().unwrap().octets());
        mapped.extend([0, 53]);
        assert_eq!(
            downstream(&mapped),
            Some(Downstream::Datagram {
                peer: "10.1.2.3:53".parse().unwrap(),
                offset: 19
            })
        );
        assert_eq!(downstream(&[9; 8]), Some(Downstream::Ignored));
        assert_eq!(downstream(&[4, 1, 2]), None);
        assert_eq!(downstream(&[6, 0, 0, 0, 0, 0, 0, 0]), None);
    }
}
