//! A path owns its socket and routing guard. The carrier changes only how
//! authenticated packets are transported, never their inner traffic keys.
use super::*;
use rivulet_core::component::Dialer;
use std::{any::Any, future::poll_fn, task::Poll};
use tokio::{io::ReadBuf, net::UdpSocket};

pub(super) struct Datagram {
    pub(super) socket: UdpSocket,
    pub(super) addr: SocketAddr,
    pub(super) payload: u16,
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
            payload: crate::mtu::connected(&socket, addr.is_ipv6())?,
            socket,
            addr,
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
    // Keep path numbers stable when a network loses an address family.
    Offline(SocketAddr),
    Look(Datagram, Box<crate::look::Look>),
    Tcp(Box<crate::tcp::Tcp>),
    Relay(Relay),
}

impl Wire {
    pub(super) fn udp_payload(&self) -> Option<u16> {
        match self {
            Self::Datagram(path) => Some(path.payload),
            Self::Look(path, _) => Some(path.payload.min(crate::look::SIZE as u16)),
            _ => None,
        }
    }

    pub(super) async fn connect(
        link: &Link,
        addr: SocketAddr,
        psk: &Psk,
        caps: Caps,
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
                    crate::look::handshake(&path.socket, psk, name.as_str(), caps.offered).await?;
                caps.check(session.capabilities())?;
                Ok((session, Self::Look(path, Box::new(look))))
            }
            Carrier::Tcp(name) => {
                let dialer: &dyn Dialer =
                    link.direct.as_deref().ok_or(io::ErrorKind::Unsupported)?;
                let (session, tcp) =
                    crate::tcp::handshake(dialer, addr, psk, name.as_str(), caps.offered).await?;
                caps.check(session.capabilities())?;
                Ok((session, Self::Tcp(Box::new(tcp))))
            }
        }
    }

    pub(super) async fn send(&mut self, data: &[u8]) -> io::Result<()> {
        match self {
            Self::Offline(_) => return Err(io::ErrorKind::NetworkUnreachable.into()),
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

    pub(super) async fn recv(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let packet = match self {
            Self::Offline(_) => return Err(io::ErrorKind::NetworkUnreachable.into()),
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
            let (path, look) = match &paths[index].wire {
                Wire::Datagram(p) => (p, None),
                Wire::Look(p, look) => (p, Some(look)),
                _ => return Poll::Ready(Err(io::ErrorKind::Unsupported.into())),
            };
            if let Poll::Ready(result) = path.socket.poll_recv(cx, &mut read) {
                if result.is_err() {
                    paths[index].fail();
                    continue;
                }
                if let Some(look) = look {
                    let Ok(packet) = look.unwrap(read.filled()) else {
                        read.clear();
                        cx.waker().wake_by_ref();
                        continue;
                    };
                    read.clear();
                    read.put_slice(&packet);
                }
                return Poll::Ready(Ok((index, read.filled().len())));
            }
        }
        // During revalidation none is confirmed until the first reply.
        if paths.iter().all(|path| path.failed) {
            return Poll::Ready(Err(io::ErrorKind::TimedOut.into()));
        }
        Poll::Pending
    })
    .await
}

#[derive(Clone, Copy)]
pub(super) struct Caps {
    offered: u64,
    required: u64,
}

impl Caps {
    pub(super) fn new(required: u64, streams: Option<bool>) -> Self {
        use crate::streams::CAP;
        // §3.3 bit 7 advertises a reader. Even forced Streams accepts
        // older servers that only send truncated 32-stripe reports.
        // Bits 7 and 8 also let pre-312 peers use striped reports.
        // Short headers and short path reports negotiate independently.
        Self {
            offered: required
                | if streams == Some(false) {
                    0
                } else {
                    CAP | (1 << 7) | (1 << 8) | crate::crypto::SHORT | crate::control::SHORT_REPORTS
                },
            required: required | if streams == Some(true) { CAP } else { 0 },
        }
    }

    pub(super) fn with_knocks(mut self) -> Self {
        self.offered |= crate::control::knock::CAP;
        self
    }

    pub(super) fn retain_streams(mut self) -> Self {
        if self.offered & crate::streams::CAP != 0 {
            self.offered |= resume::SLEEP;
        }
        self
    }

    fn check(self, negotiated: u64) -> io::Result<()> {
        if negotiated & self.required != self.required {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Tsubasa peer does not support a required capability",
            ));
        }
        Ok(())
    }
}

pub(super) async fn handshake(
    psk: &Psk,
    wire: &mut Wire,
    obfs: bool,
    caps: Caps,
) -> io::Result<Session> {
    let mut buf = [0u8; 2048];
    let mut outstanding = Vec::new();
    let until = Instant::now() + Duration::from_secs(5);
    for delay in [250, 500, 1000, 2000, 2000] {
        let (hello, init) = psk.initiate(obfs, caps.offered)?;
        wire.send(&init).await?;
        outstanding.push(hello);
        let deadline = until.min(Instant::now() + Duration::from_millis(delay));
        while let Ok(n) = time::timeout_at(deadline, wire.recv(&mut buf)).await {
            let n = n?;
            for attempt in outstanding.iter().rev() {
                if let Ok(mut session) = attempt.finish(&buf[..n]) {
                    caps.check(session.capabilities())?;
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
    fn optional_streams_never_make_security_or_relay_capabilities_optional() {
        let auto = Caps::new(PQ, None);
        let forced = Caps::new(PQ, Some(true));
        let packets = Caps::new(PQ, Some(false));
        let relay = Caps::new(PQ | CARRY, Some(false));
        assert_eq!(
            auto.offered,
            PQ | CAP | (1 << 7) | (1 << 8) | crate::crypto::SHORT | crate::control::SHORT_REPORTS
        );
        assert_eq!(forced.offered, auto.offered);
        assert_eq!(packets.offered, PQ);
        assert_eq!(relay.offered, PQ | CARRY);
        for caps in [auto, forced, packets, relay] {
            assert!(caps.check(CAP | CARRY).is_err());
        }
        assert!(relay.check(PQ | CAP).is_err());
        assert!(auto.check(PQ).is_ok());
        assert!(forced.check(PQ | (1 << 7)).is_err());
        assert!(forced.check(PQ | CAP).is_ok());
    }

    #[tokio::test]
    async fn negotiated_reports_share_the_stream_ack_with_both_header_widths() {
        use crate::{control::SHORT_REPORTS, settings::Addresses, streams};
        let psk = Psk(zeroize::Zeroizing::new([18; 32]));
        let caps = Caps::new(0, Some(true));
        let forms_312 = 1 << 15;
        let forms_314 = CAP | (1 << 7) | forms_312 | SHORT_REPORTS;
        for (peer, negotiated, tag, size) in [
            (CAP, CAP, 1, 83),
            (CAP | forms_312, CAP | forms_312, 1, 79),
            (CAP | SHORT_REPORTS, CAP | SHORT_REPORTS, 5, 63),
            (forms_314, forms_314, 5, 59),
            (
                forms_314 | (1 << 29) | (1 << 31) | (1 << 32),
                forms_314,
                5,
                59,
            ),
        ] {
            let (hello, init) = psk.initiate(false, caps.offered).unwrap();
            let mut session = hello.finish(&psk.test_reply(&init, peer)).unwrap();
            caps.check(session.capabilities()).unwrap();
            assert_eq!(session.capabilities(), negotiated);
            let mut control = Control::new(
                Addresses::parse("10.9.0.2/24").unwrap(),
                false,
                session.capabilities(),
            );
            let (handle, mut driver) = streams::channel(BufPool::new(1 << 20));
            let (connection, open) = tokio::join!(
                handle.connect("192.0.2.1:80".parse().unwrap()),
                driver.next()
            );
            let _connection = connection.unwrap();
            let mut frame = open.unwrap();
            assert_eq!(frame[0], 15);
            frame.truncate(7);
            frame[1..3].copy_from_slice(&3u16.to_be_bytes());
            frame.extend([1, 0, 6]);
            let now = Instant::now();
            let mut stats = Stats::new(now);
            let packet = Packet {
                counter: 0,
                bytes: frame.len() + crate::crypto::OVERHEAD,
                now,
            };
            let (body, reply) = control.accept(&mut frame, &mut stats, packet).unwrap();
            assert!(reply.is_none());
            driver.input(body);
            let ack = driver.take_report().unwrap();
            let buffer = ack.as_ptr();
            assert_eq!(ack.len(), 14);
            let mut receipt = control.stream_receipt(&mut stats, Some(ack)).unwrap();
            assert_eq!(receipt.as_ptr(), buffer);
            assert_eq!(receipt[0], 0x8f);
            assert_eq!(receipt[14], tag);
            assert_eq!(session.seal(0, &receipt).unwrap().len(), size);

            let meta = Packet {
                counter: 1,
                bytes: size,
                now,
            };
            let (body, _) = control.accept(&mut receipt, &mut stats, meta).unwrap();
            assert_eq!(body.len(), 14);
            assert_eq!(&body[3..7], &frame[3..7]);
            assert_eq!(control.reports[0].counts(1, None), Some((0, 1)));
        }
    }
}
