//! CONNECT-IP control capsules (RFC 9484 §4.7) and HTTP Datagrams (RFC 9297).
use ipnet::IpNet;
use quinn_proto::{VarInt, coding::Codec};
use rivulet_core::buf::Buf;
use rivulet_transport::framer::{Framer, Measure};
use std::{
    future::poll_fn,
    io::{self, ErrorKind},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    sync::Arc,
};

const DATAGRAM: u64 = 0;
const ADDRESS_ASSIGN: u64 = 1;
const ADDRESS_REQUEST: u64 = 2;
const ROUTE_ADVERTISEMENT: u64 = 3;
const MAX_CONTROL: u64 = 65535;
const MAX_DATAGRAM: u64 = 65535 + 40 + 8; // IPv6 payload, header and context.

/// Request one IPv4 and one IPv6 host address with distinct nonzero IDs.
pub(crate) const REQUEST: &[u8] = &[
    2, 26, 1, 4, 0, 0, 0, 0, 32, 2, 6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 128,
];

pub(crate) enum Capsule {
    Packet(Buf),
    Assigned(Vec<IpAddr>),
    Routes(Routes),
    Reply(Vec<u8>),
}

pub(crate) struct Reader {
    frames: Framer,
    skip: u64,
}

enum Part {
    Capsule(u64),
    Skip(u64),
}

fn measure(bytes: &[u8], skip: u64) -> io::Result<Measure<Part>> {
    if skip > 0 {
        let take = skip.min(bytes.len() as u64);
        return Ok(Measure::Frame {
            header: Part::Skip(skip - take),
            header_len: take as usize,
            total: take as usize,
        });
    }
    let mut input = bytes;
    let (Ok(kind), Ok(length)) = (VarInt::decode(&mut input), VarInt::decode(&mut input)) else {
        return Ok(Measure::Need(bytes.len() + 1));
    };
    let (kind, length) = (kind.into_inner(), length.into_inner());
    let header_len = bytes.len() - input.len();
    // Never buffer unknown extensions, even when their length is 2^62 - 1.
    if kind > ROUTE_ADVERTISEMENT || (kind == DATAGRAM && length > MAX_DATAGRAM) {
        return Ok(Measure::Frame {
            header: Part::Skip(length),
            header_len,
            total: header_len,
        });
    }
    if kind != DATAGRAM && length > MAX_CONTROL {
        return Err(invalid());
    }
    Ok(Measure::Frame {
        header: Part::Capsule(kind),
        header_len,
        total: header_len + length as usize,
    })
}

impl Reader {
    pub(crate) fn new(frames: Framer) -> Self {
        Self { frames, skip: 0 }
    }

    pub(crate) async fn next(&mut self) -> io::Result<Capsule> {
        loop {
            tokio::task::consume_budget().await;
            let (part, payload) =
                poll_fn(|cx| self.frames.poll_frame(cx, |b| measure(b, self.skip)))
                    .await?
                    .ok_or(ErrorKind::UnexpectedEof)?;
            let bytes = payload.as_slice();
            match part {
                Part::Skip(n) => self.skip = n,
                Part::Capsule(DATAGRAM) => return Ok(Capsule::Packet(payload)),
                Part::Capsule(ADDRESS_ASSIGN) => return assignments(bytes).map(Capsule::Assigned),
                Part::Capsule(ADDRESS_REQUEST) => return deny_requests(bytes).map(Capsule::Reply),
                Part::Capsule(ROUTE_ADVERTISEMENT) => {
                    return Routes::parse(bytes).map(Capsule::Routes);
                }
                Part::Capsule(_) => unreachable!("extensions are skipped"),
            }
        }
    }
}

fn invalid() -> io::Error {
    io::Error::new(ErrorKind::InvalidData, "malformed CONNECT-IP capsule")
}

fn take<const N: usize>(input: &mut &[u8]) -> io::Result<[u8; N]> {
    let (head, rest) = input.split_first_chunk::<N>().ok_or_else(invalid)?;
    *input = rest;
    Ok(*head)
}

fn address(input: &mut &[u8], version: u8) -> io::Result<IpAddr> {
    match version {
        4 => Ok(Ipv4Addr::from(take::<4>(input)?).into()),
        6 => Ok(Ipv6Addr::from(take::<16>(input)?).into()),
        _ => Err(invalid()),
    }
}

fn prefix(input: &mut &[u8]) -> io::Result<(VarInt, IpNet)> {
    let id = VarInt::decode(input).map_err(|_| invalid())?;
    let [version] = take(input)?;
    let ip = address(input, version)?;
    let [length] = take(input)?;
    let net = IpNet::new(ip, length).map_err(|_| invalid())?;
    if net.network() != ip {
        return Err(invalid());
    }
    Ok((id, net))
}

fn assignments(mut bytes: &[u8]) -> io::Result<Vec<IpAddr>> {
    let mut locals = Vec::with_capacity(2);
    while !bytes.is_empty() {
        let (_, net) = prefix(&mut bytes)?;
        // A rejection is encoded as the all-zero host. The stack uses a
        // single source per family, even if a whole prefix was delegated.
        if let Some(ip) = net
            .hosts()
            .take(2)
            .find(|ip| !ip.is_unspecified() && !ip.is_multicast())
            && !locals.iter().any(|a: &IpAddr| a.is_ipv4() == ip.is_ipv4())
        {
            locals.push(ip);
        }
    }
    locals.sort_unstable();
    Ok(locals)
}

// This client has no addresses to delegate. Reject each request explicitly,
// echoing its identifier with the all-zero host of the right family.
fn deny_requests(mut bytes: &[u8]) -> io::Result<Vec<u8>> {
    if bytes.is_empty() {
        return Err(invalid());
    }
    let mut refusals = Vec::with_capacity(bytes.len());
    while !bytes.is_empty() {
        let (id, net) = prefix(&mut bytes)?;
        if id.into_inner() == 0 {
            return Err(invalid());
        }
        id.encode(&mut refusals);
        let (version, size) = if net.addr().is_ipv4() {
            (4, 4)
        } else {
            (6, 16)
        };
        refusals.push(version);
        refusals.resize(refusals.len() + size, 0);
        refusals.push((size * 8) as u8);
    }
    let mut reply = vec![ADDRESS_ASSIGN as u8];
    VarInt::from_u32(refusals.len() as u32).encode(&mut reply);
    reply.extend_from_slice(&refusals);
    Ok(reply)
}

struct Route {
    start: IpAddr,
    end: IpAddr,
    protocol: u8,
}

/// No advertisement leaves a full tunnel unrestricted. An empty
/// advertisement withdraws every previously available route.
#[derive(Default, Clone)]
pub(crate) struct Routes(Option<Arc<[Route]>>);

impl Routes {
    fn parse(mut bytes: &[u8]) -> io::Result<Self> {
        let mut routes = Vec::new();
        while !bytes.is_empty() {
            let [version] = take(&mut bytes)?;
            let start = address(&mut bytes, version)?;
            let end = address(&mut bytes, version)?;
            let [protocol] = take(&mut bytes)?;
            if start > end
                || routes.last().is_some_and(|prev: &Route| {
                    (prev.end.is_ipv6(), prev.protocol, prev.end)
                        >= (start.is_ipv6(), protocol, start)
                })
            {
                return Err(invalid());
            }
            routes.push(Route {
                start,
                end,
                protocol,
            });
        }
        Ok(Self(Some(routes.into())))
    }

    pub(crate) fn allows(&self, ip: IpAddr, protocol: u8) -> bool {
        let Some(routes) = self.0.as_ref() else {
            return true;
        };
        if matches!((ip, protocol), (IpAddr::V4(_), 1) | (IpAddr::V6(_), 58)) {
            return routes.iter().any(|r| r.start <= ip && ip <= r.end);
        }
        [0, protocol].into_iter().any(|p| {
            let i = routes.partition_point(|r| {
                (r.start.is_ipv6(), r.protocol, r.start) <= (ip.is_ipv6(), p, ip)
            });
            i > 0 && routes[i - 1].protocol == p && ip <= routes[i - 1].end
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::{buf::BufPool, compat};

    #[tokio::test]
    async fn skips_extensions_and_reassembles_split_assignments_and_datagrams() {
        use tokio::io::AsyncWriteExt;
        let pool = BufPool::new(1 << 16);
        let (a, mut b) = tokio::io::duplex(2);
        let mut reader = Reader::new(Framer::new(compat::from_tokio(a, pool.clone()).recv, pool));
        let writer = tokio::spawn(async move {
            let mut bytes = vec![0x40, 42, 3, 0, 0, 0, 1, 7, 1, 4, 192, 0, 2, 5, 32, 0];
            VarInt::from_u32(1281).encode(&mut bytes);
            bytes.extend([0; 1281]);
            b.write_all(&bytes).await.unwrap();
        });
        let Capsule::Assigned(v) = reader.next().await.unwrap() else {
            panic!()
        };
        assert_eq!(v, [IpAddr::from([192, 0, 2, 5])]);
        let Capsule::Packet(packet) = reader.next().await.unwrap() else {
            panic!()
        };
        assert_eq!(packet.as_slice().len(), 1281);
        writer.await.unwrap();
        assert!(reader.next().await.is_err());
    }

    #[test]
    fn validates_address_requests_and_protocol_specific_ranges() {
        let reply = deny_requests(&REQUEST[2..]).unwrap();
        assert_eq!(&reply[1..], &REQUEST[1..]);
        assert!(assignments(&reply[2..]).unwrap().is_empty());
        assert!(assignments(&[0, 4, 10, 0, 0, 3, 24]).is_err());
        assert!(deny_requests(&[]).is_err());
        let route = [4, 192, 0, 2, 0, 192, 0, 2, 255, 6];
        let routes = Routes::parse(&route).unwrap();
        let ip = IpAddr::from([192, 0, 2, 42]);
        assert!(routes.allows(ip, 6));
        assert!(routes.allows(ip, 1));
        assert!(!routes.allows(ip, 17));
        assert!(!routes.allows(IpAddr::from([192, 0, 3, 0]), 6));
        assert!(Routes::parse(&[route, route].concat()).is_err());
        assert!(!Routes::parse(&[]).unwrap().allows(ip, 6));
    }
}
