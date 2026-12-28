//! TrustTunnel Protocol Specification 1.0, sections 6, 7 and 11.
//! The UDP length excludes itself. Replies omit the request's app field.
//! ICMP records are fixed size and carry no echo data in either direction.
use rivulet_core::buf::{Buf, BufPool};
use rivulet_transport::framer::Measure;
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
};

const UDP_REPLY: usize = 4 + 2 * (16 + 2);
const UDP_REQUEST: usize = UDP_REPLY + 1;
const ECHO_REPLY: usize = 22;
const ECHO_REQUEST: usize = 23;
const MAX_PAYLOAD: usize = 65535 - 8;

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Udp,
    Icmp,
}

impl Kind {
    pub(crate) fn authority(self) -> &'static str {
        match self {
            Self::Udp => "_udp2",
            Self::Icmp => "_icmp",
        }
    }

    pub(crate) fn headroom(self) -> usize {
        match self {
            Self::Udp => UDP_REQUEST,
            Self::Icmp => 0,
        }
    }

    pub(crate) fn measure(self, bytes: &[u8]) -> io::Result<Measure<Option<Reply>>> {
        match self {
            Self::Udp => udp_reply(bytes),
            Self::Icmp => Ok(echo_reply(bytes)),
        }
    }
}

pub(crate) struct Reply {
    pub(crate) id: u16,
    pub(crate) peer: SocketAddr,
    pub(crate) sequence: Option<u16>,
}

fn encode(ip: IpAddr) -> [u8; 16] {
    match ip {
        IpAddr::V4(ip) => ip.to_ipv6_compatible().octets(),
        IpAddr::V6(ip) => ip.octets(),
    }
}

// Endpoint 1.3.1 treats every zero-prefixed 16-byte address as IPv4,
// even ::1 (contrary to the exception in section 11.2). A TCP authority
// is unambiguous, but an affected packet would reach the wrong host.
fn destination(ip: IpAddr) -> io::Result<[u8; 16]> {
    let raw = encode(ip);
    if ip.is_ipv6() && raw[..12] == [0; 12] {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "TrustTunnel cannot unambiguously address IPv6 ::/96 in a packet stream",
        ));
    }
    Ok(raw)
}

fn decode(bytes: &[u8]) -> IpAddr {
    let raw: [u8; 16] = bytes.try_into().expect("16-byte IP");
    let ip = Ipv6Addr::from(raw);
    if !ip.is_loopback() && raw[..12] == [0; 12] {
        IpAddr::V4(Ipv4Addr::new(raw[12], raw[13], raw[14], raw[15]))
    } else {
        IpAddr::V6(ip)
    }
}

// A stable, synthetic source per address family. The source port identifies
// the association even if two clients contact the same endpoint.
fn local(peer: IpAddr) -> [u8; 16] {
    if peer.is_ipv4() {
        encode(Ipv4Addr::new(192, 0, 2, 1).into())
    } else {
        Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1).octets()
    }
}

pub(crate) fn udp(pool: &BufPool, id: u16, peer: SocketAddr, mut payload: Buf) -> io::Result<Buf> {
    let len = payload.as_slice().len();
    if len > MAX_PAYLOAD {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "oversized TrustTunnel datagram",
        ));
    }
    if payload.headroom() < UDP_REQUEST {
        let mut copy = pool.allocate(UDP_REQUEST, len, 0);
        copy.append(payload.as_slice());
        payload = copy;
    }
    let header = payload
        .prepend_zeroed(UDP_REQUEST)
        .expect("reserved headroom");
    header[..4].copy_from_slice(&((len + UDP_REQUEST - 4) as u32).to_be_bytes());
    header[4..20].copy_from_slice(&local(peer.ip()));
    header[20..22].copy_from_slice(&id.to_be_bytes());
    header[22..38].copy_from_slice(&destination(peer.ip())?);
    header[38..40].copy_from_slice(&peer.port().to_be_bytes());
    // No application name. Neither the client's identity nor its address
    // needs to be disclosed to match replies.
    Ok(payload)
}

fn udp_reply(bytes: &[u8]) -> io::Result<Measure<Option<Reply>>> {
    if bytes.len() < 4 {
        return Ok(Measure::Need(4));
    }
    let len = u32::from_be_bytes(bytes[..4].try_into().unwrap()) as usize;
    if !(UDP_REPLY - 4..=UDP_REPLY - 4 + MAX_PAYLOAD).contains(&len) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid TrustTunnel UDP length",
        ));
    }
    if bytes.len() < UDP_REPLY {
        return Ok(Measure::Need(UDP_REPLY));
    }
    let peer = SocketAddr::new(
        decode(&bytes[4..20]),
        u16::from_be_bytes([bytes[20], bytes[21]]),
    );
    let id = u16::from_be_bytes([bytes[38], bytes[39]]);
    let header = (bytes[22..38] == local(peer.ip())).then_some(Reply {
        id,
        peer,
        sequence: None,
    });
    Ok(Measure::Frame {
        header,
        header_len: UDP_REPLY,
        total: 4 + len,
    })
}

pub(crate) fn echo(pool: &BufPool, id: u16, ip: IpAddr, data: &[u8]) -> io::Result<(u16, Buf)> {
    if !(2..=MAX_PAYLOAD + 2).contains(&data.len()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid ICMP echo size",
        ));
    }
    let mut frame = pool.allocate(0, ECHO_REQUEST, 0);
    frame.append(&id.to_be_bytes());
    frame.append(&destination(ip)?);
    frame.append(&data[..2]);
    frame.append(&[64]);
    frame.append(&((data.len() - 2) as u16).to_be_bytes());
    Ok((u16::from_be_bytes([data[0], data[1]]), frame))
}

fn echo_reply(bytes: &[u8]) -> Measure<Option<Reply>> {
    if bytes.len() < ECHO_REPLY {
        return Measure::Need(ECHO_REPLY);
    }
    let ip = decode(&bytes[2..18]);
    let success = bytes[19] == 0 && (bytes[18] == 0 || (ip.is_ipv6() && bytes[18] == 129));
    let header = success.then_some(Reply {
        id: u16::from_be_bytes([bytes[0], bytes[1]]),
        peer: SocketAddr::new(ip, 0),
        sequence: Some(u16::from_be_bytes([bytes[20], bytes[21]])),
    });
    Measure::Frame {
        header,
        header_len: ECHO_REPLY,
        total: ECHO_REPLY,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn udp_bounds_and_address_families() {
        let pool = BufPool::new(1024);
        for ip in ["::1", "::ffff"] {
            assert_eq!(
                destination(ip.parse().unwrap()).unwrap_err().kind(),
                io::ErrorKind::Unsupported
            );
        }
        for addr in ["127.0.0.1:53", "[2001:db8::8]:80"] {
            let peer: SocketAddr = addr.parse().unwrap();
            let request = udp(&pool, 0x1234, peer, pool.allocate(0, 0, 0)).unwrap();
            let bytes = request.as_slice();
            assert_eq!(&bytes[..4], &37u32.to_be_bytes());
            assert_eq!(bytes.len(), UDP_REQUEST);
            assert_eq!(bytes[40], 0);
            let reply = [&36u32.to_be_bytes()[..], &bytes[22..40], &bytes[4..22]].concat();
            let Measure::Frame {
                header: Some(reply),
                total,
                ..
            } = udp_reply(&reply).unwrap()
            else {
                panic!()
            };
            assert_eq!((reply.peer, reply.id, total), (peer, 0x1234, 40));
        }
        for len in [35, u32::MAX] {
            assert!(udp_reply(&len.to_be_bytes()).is_err());
        }
    }
}
