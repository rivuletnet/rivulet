mod connected;

use crate::{DialOptions, dial::addresses};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::{AllocHint, Buf, BufPool},
    component::{BoxFuture, ResolveStrategy, Resolver},
    datagram::{Datagram, DatagramSession, RecvDatagrams, SendDatagrams},
};
use socket2::{Domain, Protocol};
use std::{
    collections::HashMap,
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    pin::Pin,
    sync::{Arc, Mutex, OnceLock, PoisonError},
    task::{Context, Poll, Waker, ready},
    time::Duration,
};
use tokio::{net::UdpSocket, time::Instant};

struct Sockets {
    v4: Option<UdpSocket>,
    v6: Option<UdpSocket>,
    /// Registered ports, for as long as the sockets live.
    _own: Vec<crate::OwnPort>,
    /// Set when `v4` and `v6` are bound to the runtime interface, which
    /// cannot reach loopback.
    loopback: Option<Loopback>,
    connected: connected::Slot,
}

/// Sockets for loopback peers, created on the first datagram to one, when
/// the session's own sockets are bound to an interface (with a TUN inbound
/// routing the system's traffic, the physical one): a local SOCKS5
/// server's relay or a local DNS server stays reachable.
struct Loopback {
    egress: crate::EgressPolicy,
    /// IPv4 and IPv6, each with its registered port.
    sockets: [OnceLock<(UdpSocket, Option<crate::OwnPort>)>; 2],
    /// The receiver waiting for datagrams, woken when a socket appears.
    waiting: Mutex<Option<Waker>>,
}

impl Loopback {
    /// The socket for loopback peers of `ip`'s family, created now if need be.
    fn socket(&self, ip: IpAddr) -> io::Result<&UdpSocket> {
        let cell = &self.sockets[usize::from(ip.is_ipv6())];
        if let Some((socket, _)) = cell.get() {
            return Ok(socket);
        }
        let bind: SocketAddr = match ip {
            IpAddr::V4(_) => (Ipv4Addr::UNSPECIFIED, 0).into(),
            IpAddr::V6(_) => (Ipv6Addr::UNSPECIFIED, 0).into(),
        };
        let (socket, own) = self
            .egress
            .socket(Domain::for_address(bind), Protocol::UDP, Some(ip))?
            .ok_or(io::ErrorKind::AddrNotAvailable)?;
        if own.is_none() {
            if bind.is_ipv6() {
                socket.set_only_v6(true)?;
            }
            socket.bind(&bind.into())?;
        }
        // A concurrent sender may have won; its socket is used.
        let _ = cell.set((UdpSocket::from_std(socket.into())?, own));
        if let Some(waker) = self
            .waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            waker.wake();
        }
        Ok(&cell.get().expect("set above").0)
    }

    /// The loopback sockets created so far.
    fn created(&self) -> impl Iterator<Item = &UdpSocket> {
        self.sockets.iter().filter_map(|c| c.get().map(|(s, _)| s))
    }
}
pub(crate) fn session(
    opts: &DialOptions,
    pool: BufPool,
    resolver: Arc<dyn Resolver>,
) -> io::Result<DatagramSession> {
    let runtime = opts
        .egress
        .runtime
        .as_ref()
        .map(|r| r.get())
        .unwrap_or_default();
    let mut owned = Vec::new();
    let mut bind = |addr: SocketAddr| {
        let Some((socket, own)) =
            opts.egress
                .socket_in(Domain::for_address(addr), Protocol::UDP, 0, &runtime)?
        else {
            return Ok(None);
        };
        match own {
            // Already bound to an ephemeral port of the wildcard address.
            Some(own) => owned.push(own),
            None => {
                if addr.is_ipv6() {
                    socket.set_only_v6(true)?;
                }
                socket.bind(&addr.into())?;
            }
        }
        UdpSocket::from_std(socket.into()).map(Some)
    };
    let v4 = bind(([0; 4], 0).into())?;
    let v6 = bind(([0; 8], 0).into())?;
    let loopback = opts
        .egress
        .binds_runtime_interface(&runtime)
        .then(|| Loopback {
            egress: opts.egress.clone(),
            sockets: [OnceLock::new(), OnceLock::new()],
            waiting: Mutex::new(None),
        });
    let sockets = Arc::new(Sockets {
        v4,
        v6,
        _own: owned,
        loopback,
        connected: connected::Slot::new(opts.egress.clone(), runtime),
    });
    if sockets.v4.is_none() && sockets.v6.is_none() {
        return Err(io::ErrorKind::Unsupported.into());
    }
    Ok(DatagramSession {
        recv: Box::pin(Receiver {
            sockets: sockets.clone(),
            pool,
            hint: AllocHint::default(),
            v6_first: false,
            connected_first: false,
            exact: opts.compact,
        }),
        send: Box::pin(Sender {
            sockets,
            resolver,
            strategy: opts.strategy,
            reach: opts.egress.reach.clone(),
            cache: HashMap::new(),
            pending: None,
            streak: connected::Streak::default(),
            closed: false,
        }),
    })
}
impl Sockets {
    fn for_peer(&self, addr: &SocketAddr) -> Option<&UdpSocket> {
        if addr.is_ipv4() {
            self.v4.as_ref()
        } else {
            self.v6.as_ref()
        }
    }
    /// The socket that sends to `addr`.
    fn sender_for(&self, addr: &SocketAddr) -> io::Result<&UdpSocket> {
        match &self.loopback {
            Some(loopback) if addr.ip().to_canonical().is_loopback() => loopback.socket(addr.ip()),
            _ => self
                .for_peer(addr)
                .ok_or_else(|| io::ErrorKind::AddrNotAvailable.into()),
        }
    }
}
/// Payload capacity per datagram: any UDP payload fits without truncation.
const DATAGRAM_SIZE: usize = 65536;

struct Receiver {
    sockets: Arc<Sockets>,
    pool: BufPool,
    hint: AllocHint,
    v6_first: bool,
    connected_first: bool,
    /// See [`DialOptions::compact`].
    exact: bool,
}

std::thread_local! {
    /// Where a compact [`Receiver`] receives before copying out.
    static SCRATCH: std::cell::RefCell<Box<[u8]>> =
        std::cell::RefCell::new(vec![0; DATAGRAM_SIZE].into_boxed_slice());
}

/// One datagram from `socket` into a buffer of its size, through [`SCRATCH`].
fn recv_exact(
    socket: &UdpSocket,
    pool: &BufPool,
    hint: AllocHint,
) -> io::Result<(Buf, SocketAddr)> {
    SCRATCH.with_borrow_mut(|scratch| {
        let (n, peer) = socket.try_recv_from(scratch)?;
        let mut payload = pool.allocate(hint.headroom, n, hint.tailroom);
        payload.append(&scratch[..n]);
        Ok((payload, peer))
    })
}

fn recv_with_room(
    socket: &UdpSocket,
    pool: &BufPool,
    hint: AllocHint,
) -> io::Result<(Buf, SocketAddr)> {
    let mut payload = pool.allocate(hint.headroom, DATAGRAM_SIZE, hint.tailroom);
    // Receive only into the payload region; the hinted tailroom stays free.
    let room = payload.tailroom() - hint.tailroom;
    let (n, peer) = socket.try_recv_from(&mut payload.spare_mut()[..room])?;
    payload.commit(n);
    Ok((payload, peer))
}

impl RecvDatagrams for Receiver {
    fn poll_recv(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Option<Datagram>>> {
        let this = &mut *self;
        let sockets = &this.sockets;
        let order = if this.v6_first {
            [&sockets.v6, &sockets.v4]
        } else {
            [&sockets.v4, &sockets.v6]
        };
        loop {
            let connected = sockets.connected.current.load();
            let draining = connected.as_ref().is_some_and(|p| p.is_draining());
            let pinned = connected.as_ref().map(|p| &p.socket);
            let (first, last) = if this.connected_first {
                (pinned, None)
            } else {
                (None, pinned)
            };
            let polled = sockets.loopback.as_ref().map_or(0, |l| l.created().count());
            let loopback = sockets.loopback.iter().flat_map(Loopback::created);
            for socket in first
                .into_iter()
                .chain(order.into_iter().flatten())
                .chain(loopback)
                .chain(last)
            {
                let pin = connected
                    .as_ref()
                    .filter(|pin| std::ptr::eq(&pin.socket, socket));
                loop {
                    let received = match socket.poll_recv_ready(cx) {
                        Poll::Pending => {
                            if let Some(pin) = pin {
                                sockets.connected.close_if_drained(pin);
                            }
                            break;
                        }
                        Poll::Ready(Err(e)) => Err(e),
                        Poll::Ready(Ok(())) if this.exact => {
                            recv_exact(socket, &this.pool, this.hint)
                        }
                        Poll::Ready(Ok(())) => recv_with_room(socket, &this.pool, this.hint),
                    };
                    match received {
                        Ok((payload, peer)) => {
                            if let Some(pin) = pin {
                                pin.touch();
                            }
                            this.v6_first = peer.is_ipv4();
                            this.connected_first = pin.is_none();
                            return Poll::Ready(Ok(Some(Datagram {
                                peer: Target::Socket(peer),
                                payload,
                            })));
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                        Err(_) if let Some(pin) = pin => {
                            sockets.connected.retire(pin);
                            break;
                        }
                        Err(e) => return Poll::Ready(Err(e)),
                    }
                }
            }
            sockets.connected.waiting.register(cx.waker());
            // A loopback socket created after this registration wakes us;
            // one created while we looked is polled now.
            let loopback_changed = sockets.loopback.as_ref().is_some_and(|loopback| {
                let mut waiting = loopback
                    .waiting
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                if !waiting.as_ref().is_some_and(|w| w.will_wake(cx.waker())) {
                    *waiting = Some(cx.waker().clone());
                }
                loopback.created().count() != polled
            });
            let current = sockets.connected.current.load();
            let connected_changed = match (connected.as_ref(), current.as_ref()) {
                (Some(old), Some(now)) => !Arc::ptr_eq(old, now) || draining != now.is_draining(),
                (None, None) => false,
                _ => true,
            };
            if !loopback_changed && !connected_changed {
                return Poll::Pending;
            }
        }
    }
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.hint = hint;
    }
}

type CacheEntry = (DomainName, IpAddr, Instant);

struct ResolvedPacket {
    payload: Buf,
    addr: SocketAddr,
    cache: Option<CacheEntry>,
}

enum PendingPacket {
    Resolved(ResolvedPacket),
    Resolving(BoxFuture<'static, io::Result<ResolvedPacket>>),
}

struct Sender {
    sockets: Arc<Sockets>,
    resolver: Arc<dyn Resolver>,
    strategy: ResolveStrategy,
    reach: Option<crate::ReachHook>,
    cache: HashMap<DomainName, (IpAddr, Instant)>,
    pending: Option<PendingPacket>,
    streak: connected::Streak,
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
        let peer = match &packet.peer {
            Target::Socket(addr) => Some(*addr),
            Target::Domain(name, port) => self
                .cache
                .get(name)
                .filter(|(_, until)| *until > Instant::now())
                .map(|(ip, _)| SocketAddr::new(*ip, *port)),
        };
        let Datagram {
            peer: target,
            payload,
        } = packet;
        self.pending = Some(if let Some(addr) = peer {
            PendingPacket::Resolved(ResolvedPacket {
                payload,
                addr,
                cache: None,
            })
        } else {
            let sockets = self.sockets.clone();
            let resolver = self.resolver.clone();
            let strategy = self.strategy;
            PendingPacket::Resolving(Box::pin(async move {
                let addr = addresses(resolver.as_ref(), &target, strategy)
                    .await
                    .map_err(io::Error::other)?
                    .into_iter()
                    .find(|addr| sockets.for_peer(addr).is_some())
                    .ok_or(io::ErrorKind::AddrNotAvailable)?;
                let cache = if let Target::Domain(name, _) = target {
                    Some((name, addr.ip(), Instant::now() + Duration::from_secs(30)))
                } else {
                    None
                };
                Ok(ResolvedPacket {
                    payload,
                    addr,
                    cache,
                })
            }))
        });
        Ok(())
    }
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        if this.closed {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if let Some(PendingPacket::Resolving(future)) = &mut this.pending {
            let result = ready!(future.as_mut().poll(cx));
            this.pending = None;
            this.pending = Some(PendingPacket::Resolved(result?));
        }
        let Some(PendingPacket::Resolved(packet)) = &mut this.pending else {
            return Poll::Ready(Ok(()));
        };
        let result = ready!(this.streak.poll_send(
            &this.sockets,
            cx,
            packet.payload.as_slice(),
            packet.addr,
        ));
        let (cache, addr) = (packet.cache.take(), packet.addr);
        this.pending = None;
        if let Err(error) = &result
            && error.kind() == io::ErrorKind::PermissionDenied
            && let Some(reach) = &this.reach
        {
            reach(addr);
        }
        result?;
        if let Some((name, ip, until)) = cache {
            if this.cache.len() >= 256 {
                this.cache.retain(|_, (_, expiry)| *expiry > Instant::now());
                if this.cache.len() >= 256
                    && let Some(key) = this.cache.keys().next().cloned()
                {
                    this.cache.remove(&key);
                }
            }
            this.cache.insert(name, (ip, until));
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
    use crate::{EgressPolicy, RuntimeEgress, RuntimeState};
    use rivulet_core::error::FlowError;
    use std::future::poll_fn;

    struct NoResolver;
    impl Resolver for NoResolver {
        fn resolve<'a>(
            &'a self,
            _: &'a DomainName,
            _: ResolveStrategy,
        ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
            unreachable!("only addresses here")
        }
    }

    /// With the runtime interface bound (a TUN inbound routing the system's
    /// traffic), a session still reaches loopback peers, on a socket it
    /// creates for them, and still gets their answers. Only Linux keeps a
    /// socket bound to a physical interface off loopback, so only there
    /// does this fail without that socket.
    #[tokio::test]
    async fn loopback_peers_with_the_runtime_interface_bound() {
        let Some(physical) = crate::ifaddrs::interface_addresses()
            .unwrap()
            .into_iter()
            .find(|a| a.up && !a.loopback && a.ip.is_ipv4())
        else {
            eprintln!("no physical IPv4 interface: skipped");
            return;
        };
        let runtime = Arc::new(RuntimeEgress::default());
        runtime.set(RuntimeState {
            interface: Some(physical.interface),
            ..RuntimeState::default()
        });
        let opts = DialOptions {
            egress: EgressPolicy {
                runtime: Some(runtime),
                ..EgressPolicy::default()
            },
            ..DialOptions::default()
        };
        let pool = BufPool::new(1 << 20);
        let mut session = session(&opts, pool.clone(), Arc::new(NoResolver)).unwrap();
        let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = peer.local_addr().unwrap();
        // Waiting before the first send: the socket made for it wakes us.
        let echo = async {
            let mut buf = [0u8; 64];
            for _ in 0..2 {
                let (n, from) = peer.recv_from(&mut buf).await.unwrap();
                peer.send_to(&buf[..n], from).await.unwrap();
            }
        };
        let exchange = async {
            let receive = async {
                let mut got = Vec::new();
                for _ in 0..2 {
                    let d = poll_fn(|cx| session.recv.as_mut().poll_recv(cx))
                        .await
                        .unwrap()
                        .unwrap();
                    assert_eq!(d.peer, Target::Socket(addr));
                    got.push(d.payload.as_slice().to_vec());
                }
                got
            };
            let send = async {
                for message in [&b"one"[..], b"two"] {
                    let mut payload = pool.allocate(0, message.len(), 0);
                    payload.append(message);
                    poll_fn(|cx| session.send.as_mut().poll_ready(cx))
                        .await
                        .unwrap();
                    session
                        .send
                        .as_mut()
                        .start_send(Datagram {
                            peer: Target::Socket(addr),
                            payload,
                        })
                        .unwrap();
                    poll_fn(|cx| session.send.as_mut().poll_flush(cx))
                        .await
                        .unwrap();
                }
            };
            tokio::join!(receive, send).0
        };
        let (got, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(exchange, echo)
        })
        .await
        .expect("answers from the loopback peer");
        assert_eq!(got, [b"one".to_vec(), b"two".to_vec()]);
    }

    /// A compact session receives each datagram into a buffer of its size,
    /// not into one that fits any datagram.
    #[tokio::test]
    async fn compact_sessions_receive_into_buffers_of_the_datagrams_size() {
        let opts = DialOptions {
            compact: true,
            ..DialOptions::default()
        };
        let pool = BufPool::new(1 << 20);
        let mut session = session(&opts, pool.clone(), Arc::new(NoResolver)).unwrap();
        let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = peer.local_addr().unwrap();
        let mut payload = pool.allocate(0, 4, 0);
        payload.append(b"ping");
        poll_fn(|cx| session.send.as_mut().poll_ready(cx))
            .await
            .unwrap();
        session
            .send
            .as_mut()
            .start_send(Datagram {
                peer: Target::Socket(addr),
                payload,
            })
            .unwrap();
        poll_fn(|cx| session.send.as_mut().poll_flush(cx))
            .await
            .unwrap();
        let mut buf = [0u8; 64];
        let (_, from) = peer.recv_from(&mut buf).await.unwrap();
        peer.send_to(&[7; 1200], from).await.unwrap();
        let d = tokio::time::timeout(
            Duration::from_secs(5),
            poll_fn(|cx| session.recv.as_mut().poll_recv(cx)),
        )
        .await
        .expect("the answer")
        .unwrap()
        .unwrap();
        assert_eq!(d.payload.as_slice(), &[7; 1200][..]);
        assert_eq!(pool.stats().used, 2048, "one 2 KiB block, not 128 KiB");
    }
}
