//! Echo requests through the system's ICMP sockets, for ICMP flows the direct
//! outbound carries (pings are really sent, so the delay shown is real).
//!
//! Each family gets one socket under the egress policy (bound to the real
//! interface while a TUN routes traffic, marked on Linux). Where the system
//! allows it this is an unprivileged datagram ICMP socket: on Linux the
//! kernel then picks the echo identifier (the socket's "port") and delivers
//! only the replies to it; on macOS the identifier is ours. Otherwise
//! (Linux outside `net.ipv4.ping_group_range`, as root) it is a raw socket,
//! which sees every ICMP message: only echo replies with our identifier are
//! kept. The identifier is registered as one of Rivulet's own, so a request
//! that loops back into a TUN interface is recognised.
//!
//! Datagrams follow [`rivulet_core::datagram`]'s convention for ICMP flows:
//! the peer is the pinged address with port 0, the payload the sequence
//! number and the echo data.
use crate::{DialOptions, EgressPolicy, OwnPort, OwnProtocol, dial::addresses};
use rivulet_core::{
    addr::Target,
    buf::{AllocHint, BufPool},
    component::{BoxFuture, ResolveStrategy, Resolver},
    datagram::{Datagram, DatagramSession, RecvDatagrams, SendDatagrams},
};
use std::{
    io,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
    time::{Duration, Instant},
};
use tokio::net::UdpSocket;

const ECHO_REQUEST_V4: u8 = 8;
const ECHO_REPLY_V4: u8 = 0;
const ECHO_REQUEST_V6: u8 = 128;
const ECHO_REPLY_V6: u8 = 129;
/// Largest message received.
const MESSAGE_SIZE: usize = 65536;

struct Family {
    socket: UdpSocket,
    ident: u16,
    /// The identifier, registered for as long as the socket lives.
    _own: OwnPort,
}

struct Sockets {
    v4: Option<Family>,
    v6: Option<Family>,
}

impl Sockets {
    fn for_ip(&self, ip: IpAddr) -> Option<&Family> {
        if ip.is_ipv4() {
            self.v4.as_ref()
        } else {
            self.v6.as_ref()
        }
    }
}

fn open(opts: &DialOptions, ipv6: bool) -> io::Result<Option<Family>> {
    let Some((socket, raw)) = opts.egress.icmp_socket(ipv6)? else {
        return Ok(None);
    };
    let mut ident = 0;
    if !raw {
        let any: SocketAddr = if ipv6 {
            ([0u16; 8], 0).into()
        } else {
            ([0u8; 4], 0).into()
        };
        // Linux: binding picks the identifier. macOS ignores the port.
        if socket.bind(&any.into()).is_ok() {
            ident = socket
                .local_addr()?
                .as_socket()
                .map_or(0, |addr| addr.port());
        }
    }
    if ident == 0 {
        ident = random_ident();
    }
    let any: IpAddr = if ipv6 {
        [0u16; 8].into()
    } else {
        [0u8; 4].into()
    };
    let own = OwnPort::register(OwnProtocol::Icmp, SocketAddr::new(any, ident));
    Ok(Some(Family {
        socket: UdpSocket::from_std(std::net::UdpSocket::from(socket))?,
        ident,
        _own: own,
    }))
}

fn random_ident() -> u16 {
    use std::hash::{BuildHasher, RandomState};
    (RandomState::new().hash_one(std::time::Instant::now()) as u16).max(1)
}

/// A session sending echo requests and receiving the replies.
pub(crate) fn session(
    opts: &DialOptions,
    pool: BufPool,
    resolver: Arc<dyn Resolver>,
) -> io::Result<DatagramSession> {
    let sockets = Arc::new(Sockets {
        v4: open(opts, false)?,
        v6: open(opts, true)?,
    });
    if sockets.v4.is_none() && sockets.v6.is_none() {
        return Err(io::ErrorKind::Unsupported.into());
    }
    Ok(DatagramSession {
        recv: Box::pin(Receiver {
            sockets: sockets.clone(),
            pool,
            hint: AllocHint::default(),
        }),
        send: Box::pin(Sender {
            sockets,
            resolver,
            strategy: opts.strategy,
            pending: None,
            closed: false,
        }),
    })
}

/// Pings `address` `count` times under `egress`, one after the other, each
/// waiting at most `timeout`: the round trip of each that was answered.
/// `scope` is the interface of an IPv6 link-local address. Fails where the
/// system does not let this process ping, or cannot reach the address.
pub async fn ping(
    egress: &EgressPolicy,
    address: IpAddr,
    scope: u32,
    count: u16,
    timeout: Duration,
) -> io::Result<Vec<Option<Duration>>> {
    let v6 = address.is_ipv6();
    let opts = DialOptions {
        egress: egress.clone(),
        ..DialOptions::default()
    };
    let family = open(&opts, v6)?.ok_or(io::ErrorKind::Unsupported)?;
    let to = match address {
        IpAddr::V4(ip) => SocketAddr::new(ip.into(), 0),
        IpAddr::V6(ip) => std::net::SocketAddrV6::new(ip, 0, 0, scope).into(),
    };
    let mut answers = Vec::with_capacity(usize::from(count));
    // A raw socket sees every ICMP message of the system.
    let mut buf = [0u8; 2048];
    for sequence in 1..=count {
        let message = request(v6, family.ident, &sequence.to_be_bytes())
            .ok_or(io::ErrorKind::InvalidInput)?;
        let sent = Instant::now();
        family.socket.send_to(&message, to).await?;
        let answered = async {
            loop {
                let (n, from) = family.socket.recv_from(&mut buf).await?;
                if from.ip().to_canonical() == address
                    && reply(v6, family.ident, &buf[..n])
                        .is_some_and(|body| body.starts_with(&sequence.to_be_bytes()))
                {
                    return io::Result::Ok(sent.elapsed());
                }
            }
        };
        answers.push(match tokio::time::timeout(timeout, answered).await {
            Ok(result) => Some(result?),
            Err(_) => None,
        });
    }
    Ok(answers)
}

/// The internet checksum of `data`.
fn checksum(data: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    for chunk in data.chunks(2) {
        let word = u16::from_be_bytes([chunk[0], *chunk.get(1).unwrap_or(&0)]);
        sum += u32::from(word);
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

/// The echo request for `payload` (sequence number and data).
pub(crate) fn request(v6: bool, ident: u16, payload: &[u8]) -> Option<Vec<u8>> {
    if payload.len() < 2 {
        return None;
    }
    let mut message = Vec::with_capacity(6 + payload.len());
    message.push(if v6 { ECHO_REQUEST_V6 } else { ECHO_REQUEST_V4 });
    message.extend_from_slice(&[0, 0, 0]);
    message.extend_from_slice(&ident.to_be_bytes());
    message.extend_from_slice(payload);
    // The kernel computes the ICMPv6 checksum (RFC 3542 section 3.1).
    if !v6 {
        let sum = checksum(&message);
        message[2..4].copy_from_slice(&sum.to_be_bytes());
    }
    Some(message)
}

/// The sequence number and data of `received`, if it is an echo reply with
/// `ident`. An IPv4 header in front (raw sockets, macOS) is skipped.
pub(crate) fn reply(v6: bool, ident: u16, received: &[u8]) -> Option<&[u8]> {
    let mut message = received;
    if !v6 && message.first().is_some_and(|b| b >> 4 == 4) && message.len() >= 20 {
        let ihl = usize::from(message[0] & 0x0f) * 4;
        if message.get(9) == Some(&1) && ihl >= 20 {
            message = message.get(ihl..)?;
        }
    }
    let kind = if v6 { ECHO_REPLY_V6 } else { ECHO_REPLY_V4 };
    if message.len() < 8 || message[0] != kind || message[1] != 0 {
        return None;
    }
    (u16::from_be_bytes([message[4], message[5]]) == ident).then(|| &message[6..])
}

struct Receiver {
    sockets: Arc<Sockets>,
    pool: BufPool,
    hint: AllocHint,
}

impl RecvDatagrams for Receiver {
    fn poll_recv(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Option<Datagram>>> {
        let this = &mut *self;
        for (v6, family) in [(false, &this.sockets.v4), (true, &this.sockets.v6)] {
            let Some(family) = family else { continue };
            loop {
                if family.socket.poll_recv_ready(cx)?.is_pending() {
                    break;
                }
                let mut buf = vec![0u8; MESSAGE_SIZE];
                match family.socket.try_recv_from(&mut buf) {
                    Ok((n, peer)) => {
                        let Some(body) = reply(v6, family.ident, &buf[..n]) else {
                            continue;
                        };
                        let AllocHint {
                            headroom, tailroom, ..
                        } = this.hint;
                        let mut payload = this.pool.allocate(headroom, body.len(), tailroom);
                        payload.append(body);
                        return Poll::Ready(Ok(Some(Datagram {
                            peer: Target::Socket(SocketAddr::new(peer.ip(), 0)),
                            payload,
                        })));
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                    Err(e) => return Poll::Ready(Err(e)),
                }
            }
        }
        Poll::Pending
    }
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.hint = hint;
    }
}

struct Sender {
    sockets: Arc<Sockets>,
    resolver: Arc<dyn Resolver>,
    strategy: ResolveStrategy,
    pending: Option<BoxFuture<'static, io::Result<()>>>,
    closed: bool,
}

impl SendDatagrams for Sender {
    fn headroom(&self) -> usize {
        0
    }
    fn tailroom(&self) -> usize {
        0
    }
    fn start_send(mut self: Pin<&mut Self>, packet: Datagram) -> io::Result<()> {
        if self.closed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if self.pending.is_some() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let (sockets, resolver, strategy) =
            (self.sockets.clone(), self.resolver.clone(), self.strategy);
        self.pending = Some(Box::pin(async move {
            let ip = match &packet.peer {
                Target::Socket(addr) => addr.ip(),
                Target::Domain(..) => addresses(resolver.as_ref(), &packet.peer, strategy)
                    .await
                    .map_err(io::Error::other)?
                    .into_iter()
                    .map(|a| a.ip())
                    .find(|ip| sockets.for_ip(*ip).is_some())
                    .ok_or(io::ErrorKind::AddrNotAvailable)?,
            };
            let family = sockets.for_ip(ip).ok_or(io::ErrorKind::AddrNotAvailable)?;
            let message = request(ip.is_ipv6(), family.ident, packet.payload.as_slice())
                .ok_or(io::ErrorKind::InvalidInput)?;
            family
                .socket
                .send_to(&message, SocketAddr::new(ip, 0))
                .await
                .map(drop)
        }));
        Ok(())
    }
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.closed {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if let Some(fut) = &mut self.pending {
            let result = ready!(fut.as_mut().poll(cx));
            self.pending = None;
            // A failed ping is a lost ping, not a broken session.
            drop(result);
        }
        Poll::Ready(Ok(()))
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_ready(cx)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if !self.closed {
            ready!(self.as_mut().poll_flush(cx))?;
            self.closed = true;
        }
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_and_replies() {
        let req = request(false, 0x1234, b"\x00\x05data").unwrap();
        assert_eq!(&req[..8], &[8, 0, req[2], req[3], 0x12, 0x34, 0, 5]);
        assert_eq!(checksum(&req), 0, "a valid checksum folds to zero");
        assert!(request(false, 1, b"x").is_none());
        let mut rep = req.clone();
        rep[0] = 0;
        assert_eq!(reply(false, 0x1234, &rep), Some(&b"\x00\x05data"[..]));
        assert_eq!(reply(false, 0x9999, &rep), None);
        // With the IPv4 header in front, as raw sockets and macOS deliver it.
        let mut with_ip = vec![
            0x45, 0, 0, 0, 0, 0, 0, 0, 64, 1, 0, 0, 1, 1, 1, 1, 10, 0, 0, 1,
        ];
        with_ip.extend_from_slice(&rep);
        assert_eq!(reply(false, 0x1234, &with_ip), Some(&b"\x00\x05data"[..]));
        // Requests are not replies.
        assert_eq!(reply(false, 0x1234, &req), None);
        let req6 = request(true, 7, b"\x00\x01").unwrap();
        assert_eq!(req6[0], 128);
        let mut rep6 = req6;
        rep6[0] = 129;
        assert_eq!(reply(true, 7, &rep6), Some(&b"\x00\x01"[..]));
    }

    #[tokio::test]
    async fn ping_measures_the_loopback() {
        let answers = match ping(
            &EgressPolicy::default(),
            IpAddr::from([127, 0, 0, 1]),
            0,
            2,
            Duration::from_secs(2),
        )
        .await
        {
            // Not every test machine lets an ordinary user ping.
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return,
            answers => answers.unwrap(),
        };
        assert_eq!(answers.len(), 2);
        assert!(answers.iter().all(Option::is_some), "{answers:?}");
    }

    struct NoResolver;
    impl Resolver for NoResolver {
        fn resolve<'a>(
            &'a self,
            _: &'a rivulet_core::addr::DomainName,
            _: ResolveStrategy,
        ) -> BoxFuture<'a, Result<Vec<IpAddr>, rivulet_core::error::FlowError>> {
            Box::pin(async { Ok(Vec::new()) })
        }
    }

    /// A real ping to loopback, where the system lets this process open an
    /// ICMP socket (macOS always; Linux within `ping_group_range` or as
    /// root).
    #[tokio::test]
    async fn pings_loopback() {
        use std::future::poll_fn;
        let opts = DialOptions::default();
        let Ok(session) = session(&opts, BufPool::new(1 << 20), Arc::new(NoResolver)) else {
            eprintln!("no ICMP socket allowed here; skipped");
            return;
        };
        let DatagramSession { mut recv, mut send } = session;
        let peer = Target::Socket("127.0.0.1:0".parse().unwrap());
        let pool = BufPool::new(1 << 20);
        for seq in 1..=3u16 {
            let mut payload = pool.allocate(0, 10, 0);
            payload.append(&seq.to_be_bytes());
            payload.append(b"loopback");
            poll_fn(|cx| send.as_mut().poll_ready(cx)).await.unwrap();
            send.as_mut()
                .start_send(Datagram {
                    peer: peer.clone(),
                    payload,
                })
                .unwrap();
            poll_fn(|cx| send.as_mut().poll_flush(cx)).await.unwrap();
            let got = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                poll_fn(|cx| recv.as_mut().poll_recv(cx)),
            )
            .await
            .expect("an echo reply")
            .unwrap()
            .unwrap();
            assert_eq!(got.peer, peer);
            let mut expected = seq.to_be_bytes().to_vec();
            expected.extend_from_slice(b"loopback");
            assert_eq!(got.payload.as_slice(), &expected[..]);
        }
    }
}
