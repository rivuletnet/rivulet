//! Packets of other IP protocols (GRE, ESP, ...) through the system's raw
//! sockets, for flows of those protocols the direct outbound carries.
//!
//! A raw socket receives every packet of its protocol to this host, so the
//! process opens one per protocol, address family and egress binding (the
//! interface it is bound to while a TUN routes traffic, the mark on Linux)
//! and shares it among the sessions: a reader hands each packet it receives
//! to the session that most recently sent to that host, and drops the
//! packets of hosts no session sent to. Two sessions with the same host,
//! such as the halves of one GRE tunnel that a multi-queue TUN interface
//! spread over two stacks, therefore never both get a reply. The kernel
//! writes the IP header of what is sent. Opening one needs root (or
//! `CAP_NET_RAW` on Linux).
//!
//! Datagrams follow [`rivulet_core::datagram`]'s convention for these
//! flows: the peer is the other host with port 0, the payload what follows
//! the IP header.
use crate::DialOptions;
use rivulet_core::{
    addr::Target,
    buf::{AllocHint, BufPool},
    datagram::{Datagram, DatagramSession, RecvDatagrams, SendDatagrams},
};
use std::{
    collections::HashMap,
    io,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::{
        Arc, Mutex, PoisonError, Weak,
        atomic::{AtomicU64, Ordering},
    },
    task::{Context, Poll},
};
use tokio::{net::UdpSocket, sync::mpsc};

/// Largest packet received.
const PACKET_SIZE: usize = 65536;
/// Packets a session may have waiting before more are dropped.
const SESSION_QUEUE: usize = 256;

/// A received packet: the host and what followed the IP header.
type Received = (IpAddr, Vec<u8>);

/// Which session gets the packets of each host: the last to send to it.
type Routes = Mutex<HashMap<IpAddr, (u64, mpsc::Sender<Received>)>>;

/// One shared raw socket and its reader.
struct Shared {
    socket: Arc<UdpSocket>,
    routes: Arc<Routes>,
    reader: tokio::task::AbortHandle,
}

impl Drop for Shared {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

/// Protocol, IPv6, and the binding (interface, mark).
type Key = (u8, bool, Option<String>, Option<u32>);

/// The shared sockets in use.
static SOCKETS: Mutex<Option<HashMap<Key, Weak<Shared>>>> = Mutex::new(None);

/// The shared socket for `protocol` and the family, opening it if none is
/// in use; `None` when the system lacks the family.
fn shared(opts: &DialOptions, ipv6: bool, protocol: u8) -> io::Result<Option<Arc<Shared>>> {
    let (interface, mark) = opts.egress.binding();
    let key = (protocol, ipv6, interface, mark);
    let mut sockets = SOCKETS.lock().unwrap_or_else(PoisonError::into_inner);
    let sockets = sockets.get_or_insert_with(HashMap::new);
    sockets.retain(|_, shared| shared.strong_count() > 0);
    if let Some(shared) = sockets.get(&key).and_then(Weak::upgrade) {
        return Ok(Some(shared));
    }
    let Some(socket) = opts.egress.raw_socket(ipv6, protocol)? else {
        return Ok(None);
    };
    let socket = Arc::new(UdpSocket::from_std(std::net::UdpSocket::from(socket))?);
    let routes: Arc<Routes> = Arc::default();
    let reader = tokio::spawn(read(socket.clone(), routes.clone(), ipv6)).abort_handle();
    let shared = Arc::new(Shared {
        socket,
        routes,
        reader,
    });
    sockets.insert(key, Arc::downgrade(&shared));
    Ok(Some(shared))
}

/// Hands each packet `socket` receives to the session its host belongs to.
async fn read(socket: Arc<UdpSocket>, routes: Arc<Routes>, ipv6: bool) {
    let mut buf = vec![0u8; PACKET_SIZE];
    loop {
        let Ok((n, peer)) = socket.recv_from(&mut buf).await else {
            continue;
        };
        let body = if ipv6 {
            Some(&buf[..n])
        } else {
            ipv4_payload(&buf[..n])
        };
        let Some(body) = body else { continue };
        let to = routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&peer.ip())
            .map(|(_, tx)| tx.clone());
        if let Some(tx) = to {
            // A full session drops the packet, as a congested link would.
            let _ = tx.try_send((peer.ip(), body.to_vec()));
        }
    }
}

/// Session identities, so a session removes only its own routes.
static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);

/// A session exchanging packets of IP `protocol`.
pub(crate) fn session(
    opts: &DialOptions,
    protocol: u8,
    pool: BufPool,
) -> io::Result<DatagramSession> {
    // One family failing (no IPv6) leaves the other.
    let v4 = shared(opts, false, protocol);
    let v6 = shared(opts, true, protocol);
    let (v4, v6) = match (v4, v6) {
        (Err(e), Err(_)) | (Err(e), Ok(None)) | (Ok(None), Err(e)) => return Err(e),
        (v4, v6) => (v4.ok().flatten(), v6.ok().flatten()),
    };
    if v4.is_none() && v6.is_none() {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let (tx, rx) = mpsc::channel(SESSION_QUEUE);
    let id = NEXT_SESSION.fetch_add(1, Ordering::Relaxed);
    let sockets = Arc::new(Sockets { v4, v6, id });
    Ok(DatagramSession {
        recv: Box::pin(Receiver {
            rx,
            _sockets: sockets.clone(),
            pool,
            hint: AllocHint::default(),
        }),
        send: Box::pin(Sender {
            sockets,
            tx,
            closed: false,
        }),
    })
}

/// A session's sockets, which it leaves (its routes removed) when dropped.
struct Sockets {
    v4: Option<Arc<Shared>>,
    v6: Option<Arc<Shared>>,
    id: u64,
}

impl Sockets {
    fn for_ip(&self, ip: IpAddr) -> Option<&Arc<Shared>> {
        if ip.is_ipv4() {
            self.v4.as_ref()
        } else {
            self.v6.as_ref()
        }
    }
}

impl Drop for Sockets {
    fn drop(&mut self) {
        for shared in [&self.v4, &self.v6].into_iter().flatten() {
            shared
                .routes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .retain(|_, (id, _)| *id != self.id);
        }
    }
}

/// What follows the IP header in a packet received on an IPv4 raw socket
/// (which delivers the header; IPv6 ones do not).
fn ipv4_payload(packet: &[u8]) -> Option<&[u8]> {
    let first = *packet.first()?;
    if first >> 4 != 4 {
        return None;
    }
    let ihl = usize::from(first & 0x0f) * 4;
    if ihl < 20 {
        return None;
    }
    packet.get(ihl..)
}

struct Receiver {
    rx: mpsc::Receiver<Received>,
    /// Keeps the session's routes while it may still receive.
    _sockets: Arc<Sockets>,
    pool: BufPool,
    hint: AllocHint,
}

impl RecvDatagrams for Receiver {
    fn poll_recv(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Option<Datagram>>> {
        let this = &mut *self;
        // The sender half keeps the channel open, so `None` cannot happen
        // while it lives; after it, the session has ended.
        let Some((peer, body)) = std::task::ready!(this.rx.poll_recv(cx)) else {
            return Poll::Ready(Ok(None));
        };
        let AllocHint {
            headroom, tailroom, ..
        } = this.hint;
        let mut payload = this.pool.allocate(headroom, body.len(), tailroom);
        payload.append(&body);
        Poll::Ready(Ok(Some(Datagram {
            peer: Target::Socket(SocketAddr::new(peer, 0)),
            payload,
        })))
    }
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.hint = hint;
    }
}

struct Sender {
    sockets: Arc<Sockets>,
    tx: mpsc::Sender<Received>,
    closed: bool,
}

impl SendDatagrams for Sender {
    fn headroom(&self) -> usize {
        0
    }
    fn tailroom(&self) -> usize {
        0
    }
    fn start_send(self: Pin<&mut Self>, packet: Datagram) -> io::Result<()> {
        if self.closed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        // Packets of these flows are addressed: TUN gives the address.
        let Target::Socket(addr) = packet.peer else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        let ip = addr.ip();
        let shared = self
            .sockets
            .for_ip(ip)
            .ok_or(io::ErrorKind::AddrNotAvailable)?;
        // This host's packets come to this session from now on.
        shared
            .routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(ip, (self.sockets.id, self.tx.clone()));
        // A packet the socket cannot take now is lost, as on the wire.
        let _ = shared
            .socket
            .try_send_to(packet.payload.as_slice(), SocketAddr::new(ip, 0));
        Ok(())
    }
    fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.closed {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        Poll::Ready(Ok(()))
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_ready(cx)
    }
    fn poll_close(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.closed = true;
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_the_ipv4_header() {
        let mut packet = vec![
            0x45, 0, 0, 24, 0, 0, 0, 0, 64, 47, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2,
        ];
        packet.extend_from_slice(b"gre!");
        assert_eq!(ipv4_payload(&packet), Some(&b"gre!"[..]));
        // With options (IHL 6).
        let mut packet = vec![
            0x46, 0, 0, 28, 0, 0, 0, 0, 64, 47, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2,
        ];
        packet.extend_from_slice(&[1, 1, 1, 0]);
        packet.extend_from_slice(b"gre!");
        assert_eq!(ipv4_payload(&packet), Some(&b"gre!"[..]));
        assert_eq!(ipv4_payload(&[0x60; 40]), None);
        assert_eq!(ipv4_payload(&[0x44; 20]), None);
    }
}
