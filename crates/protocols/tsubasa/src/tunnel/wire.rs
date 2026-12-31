//! A path owns its socket and routing guard. The carrier changes only how
//! authenticated packets are transported, never their inner traffic keys.
use super::*;
use rivulet_core::component::Dialer;
use std::{any::Any, future::poll_fn, task::Poll};
use tokio::{io::ReadBuf, net::UdpSocket};

pub(super) struct Datagram {
    socket: UdpSocket,
    _guard: Option<Box<dyn Any + Send + Sync>>,
    _observer: Option<PeerObservation>,
}

impl Datagram {
    pub(super) async fn bind(egress: &dyn DirectUdp, addr: SocketAddr) -> io::Result<Self> {
        let direct = egress
            .bind_for_peer(addr)?
            .ok_or(io::ErrorKind::AddrNotAvailable)?;
        let socket = UdpSocket::from_std(direct.socket)?;
        #[cfg(target_os = "linux")]
        rivulet_transport::batch_udp::tune_recv_buffer(&socket);
        socket.connect(addr).await?;
        Ok(Self {
            socket,
            _guard: direct.guard,
            _observer: egress.observe_peer(&Target::Socket(addr), "tsubasa"),
        })
    }
}

// A carried session uses a bounded pipe to the first hop. It cannot outlive
// that hop, even if the inner handshake is cancelled.
pub(super) struct Relay {
    pub(super) tx: mpsc::Sender<Payload>,
    pub(super) rx: mpsc::Receiver<Vec<u8>>,
    pub(super) task: tokio::task::JoinHandle<()>,
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub(super) enum Wire {
    Datagram(Datagram),
    Look(Datagram, Box<crate::look::Look>),
    Tcp(Box<crate::tcp::Tcp>),
    Relay(Relay),
}

impl Wire {
    pub(super) async fn connect(
        link: &Link,
        addr: SocketAddr,
        psk: &Psk,
        caps: u64,
    ) -> io::Result<(Session, Self)> {
        match &link.settings.carrier {
            Carrier::Udp => {
                let mut wire = Self::Datagram(Datagram::bind(&*link.egress, addr).await?);
                let session = handshake(psk, &mut wire, link.settings.obfs, caps).await?;
                Ok((session, wire))
            }
            Carrier::Quic(name) => {
                let path = Datagram::bind(&*link.egress, addr).await?;
                let (session, look) =
                    crate::look::handshake(&path.socket, psk, name.as_str(), offered(caps)).await?;
                require(session.capabilities(), caps)?;
                Ok((session, Self::Look(path, Box::new(look))))
            }
            Carrier::Tcp(name) => {
                let dialer: &dyn Dialer =
                    link.direct.as_deref().ok_or(io::ErrorKind::Unsupported)?;
                let (session, tcp) =
                    crate::tcp::handshake(dialer, addr, psk, name.as_str(), offered(caps)).await?;
                require(session.capabilities(), caps)?;
                Ok((session, Self::Tcp(Box::new(tcp))))
            }
        }
    }

    pub(super) async fn send(&mut self, data: &[u8]) -> io::Result<()> {
        match self {
            Self::Datagram(path) => {
                path.socket.send(data).await?;
            }
            Self::Look(path, look) => {
                path.socket.send(&look.wrap(data)?).await?;
            }
            Self::Tcp(tcp) => time::timeout(Duration::from_secs(3), tcp.send(data)).await??,
            Self::Relay(relay) => relay
                .tx
                .send(Payload::Packet(data.to_vec()))
                .await
                .map_err(|_| io::ErrorKind::BrokenPipe)?,
        }
        Ok(())
    }

    pub(super) async fn send_burst(&mut self, packets: &[Vec<u8>]) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        if let Self::Datagram(path) = self {
            return rivulet_transport::batch_udp::send_connected(&path.socket, packets).await;
        }
        for packet in packets {
            self.send(packet).await?;
        }
        Ok(())
    }

    pub(super) fn try_datagram(&self, buf: &mut [u8]) -> io::Result<Option<usize>> {
        let Self::Datagram(path) = self else {
            return Ok(None);
        };
        match path.socket.try_recv(buf) {
            Ok(n) => Ok(Some(n)),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn recv(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let packet = match self {
            Self::Datagram(path) => return path.socket.recv(buf).await,
            Self::Look(path, look) => loop {
                let n = path.socket.recv(buf).await?;
                if let Ok(packet) = look.unwrap(&buf[..n]) {
                    break packet;
                }
            },
            Self::Tcp(tcp) => return tcp.recv(buf).await,
            Self::Relay(relay) => relay.rx.recv().await.ok_or(io::ErrorKind::UnexpectedEof)?,
        };
        let n = packet.len();
        buf.get_mut(..n)
            .ok_or(io::ErrorKind::InvalidData)?
            .copy_from_slice(&packet);
        Ok(n)
    }
}

pub(super) struct Path {
    pub(super) wire: Wire,
    pub(super) last: Instant,
    pub(super) stats: Stats,
    pub(super) confirmed: bool,
    pub(super) failed: bool,
}

impl Path {
    pub(super) fn unconfirmed(socket: Datagram) -> Self {
        Self {
            confirmed: false,
            ..Self::new(Wire::Datagram(socket))
        }
    }

    // A successful send only resumes polling. Wait for an authenticated
    // reply before assigning more application data to a failed socket.
    pub(super) fn fail(&mut self) {
        self.failed = true;
        self.confirmed = false;
    }

    pub(super) fn live(&self) -> bool {
        self.confirmed && !self.failed && self.last.elapsed() < DEAD
    }

    pub(super) fn new(wire: Wire) -> Self {
        let now = Instant::now();
        Self {
            wire,
            last: now,
            stats: Stats::new(now),
            confirmed: true,
            failed: false,
        }
    }
}

pub(super) async fn receive(
    paths: &mut [Path],
    start: usize,
    buf: &mut [u8],
) -> io::Result<(usize, usize)> {
    if paths.len() == 1 {
        return Ok((0, paths[0].wire.recv(buf).await?));
    }
    poll_fn(move |cx| {
        let mut read = ReadBuf::new(&mut *buf);
        for i in 0..paths.len() {
            let index = (start + i) % paths.len();
            if paths[index].failed {
                continue;
            }
            let Wire::Datagram(path) = &mut paths[index].wire else {
                return Poll::Ready(Err(io::ErrorKind::Unsupported.into()));
            };
            if let Poll::Ready(result) = path.socket.poll_recv(cx, &mut read) {
                if result.is_err() {
                    paths[index].fail();
                    continue;
                }
                return Poll::Ready(Ok((index, read.filled().len())));
            }
        }
        if !paths.iter().any(Path::live) {
            return Poll::Ready(Err(io::ErrorKind::TimedOut.into()));
        }
        Poll::Pending
    })
    .await
}

// §3.3 bit 7 advertises a reader, not a requirement on the peer.
// Older stream servers can still send truncated 32-stripe reports.
fn offered(required: u64) -> u64 {
    if required & crate::streams::CAP != 0 {
        required | (1 << 7)
    } else {
        required
    }
}

fn require(negotiated: u64, required: u64) -> io::Result<()> {
    if negotiated & required != required {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Tsubasa peer does not support a required capability",
        ));
    }
    Ok(())
}

pub(super) async fn handshake(
    psk: &Psk,
    wire: &mut Wire,
    obfs: bool,
    caps: u64,
) -> io::Result<Session> {
    let mut buf = [0u8; 2048];
    let mut outstanding = Vec::new();
    let until = Instant::now() + Duration::from_secs(5);
    for delay in [250, 500, 1000, 2000, 2000] {
        let (hello, init) = psk.initiate(obfs, offered(caps))?;
        wire.send(&init).await?;
        outstanding.push(hello);
        let deadline = until.min(Instant::now() + Duration::from_millis(delay));
        while let Ok(n) = time::timeout_at(deadline, wire.recv(&mut buf)).await {
            let n = n?;
            for attempt in outstanding.iter().rev() {
                if let Ok(mut session) = attempt.finish(&buf[..n]) {
                    require(session.capabilities(), caps)?;
                    if session.needs_kem() {
                        exchange(&mut session, wire, &mut buf).await?;
                    }
                    return Ok(session);
                }
            }
            if Instant::now() >= deadline {
                break;
            }
        }
        if Instant::now() >= until {
            break;
        }
    }
    Err(io::ErrorKind::TimedOut.into())
}

async fn exchange(session: &mut Session, wire: &mut Wire, buf: &mut [u8]) -> io::Result<()> {
    for delay in [200, 400, 800, 1600, 2000] {
        for frame in session.kem_flight()? {
            wire.send(&frame).await?;
        }
        let deadline = Instant::now() + Duration::from_millis(delay);
        while let Ok(n) = time::timeout_at(deadline, wire.recv(buf)).await {
            let n = n?;
            if matches!(session.kem_receive(&buf[..n]), Ok(true)) {
                return Ok(());
            }
            if Instant::now() >= deadline {
                break;
            }
        }
    }
    Err(io::ErrorKind::TimedOut.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::streams::CAP;

    #[test]
    fn extended_reports_are_optional_only_for_streams() {
        assert_eq!(offered(CAP), CAP | (1 << 7));
        assert!(require(CAP, CAP).is_ok());
        assert!(require(offered(CAP), CAP).is_ok());
        assert!(require(1 << 7, CAP).is_err());
        assert!(require(PQ, PQ | CAP).is_err());
        assert_eq!(offered(PQ | CAP), PQ | CAP | (1 << 7));
        assert!(require(CAP, PQ | CAP).is_err());
        assert_eq!(offered(PQ | CARRY), PQ | CARRY);
        assert!(require(PQ | CAP, PQ | CARRY).is_err());
        assert!(require(CARRY, PQ | CARRY).is_err());
        assert_eq!(offered(0), 0);
    }
}
