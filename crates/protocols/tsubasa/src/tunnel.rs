//! One session carries all packets for an outbound. UDP sockets and their
//! routing guards live and die together, including on an interface change.
use crate::{
    control::{Control, Packet, Stats},
    crypto::{Psk, Session},
    frame::Frames,
    settings::Settings,
};
use rivulet_core::{
    addr::Target,
    cancel::CancellationToken,
    component::{DirectUdp, PeerObservation, ResolveStrategy, Resolver},
};
use rivulet_transport::carrier::Host;
use std::{any::Any, future::poll_fn, io, net::SocketAddr, sync::Arc, task::Poll, time::Duration};
use tokio::{
    io::ReadBuf,
    net::UdpSocket,
    sync::{Semaphore, mpsc},
    time::{self, Instant},
};

const KEEP: Duration = Duration::from_secs(15);
const DEAD: Duration = Duration::from_secs(45);
const FLUSH: Duration = Duration::from_millis(15);

// Each derivation takes 64 MiB. A group probe can dial many nodes together.
// Keep the permit *inside* the blocking job even if the dial is cancelled.
static DERIVING: Semaphore = Semaphore::const_new(1);

pub(crate) async fn run(
    settings: Arc<Settings>,
    egress: Arc<dyn DirectUdp>,
    resolver: Arc<dyn Resolver>,
    strategy: ResolveStrategy,
    outgoing: mpsc::Receiver<Vec<u8>>,
    incoming: mpsc::Sender<Vec<u8>>,
    cancel: CancellationToken,
) {
    let mut link = Link {
        settings,
        egress,
        resolver,
        strategy,
        outgoing,
        incoming,
    };
    tokio::select! {
        _=cancel.cancelled()=>(),
        _=link.serve()=>(),
    }
}

struct Link {
    settings: Arc<Settings>,
    egress: Arc<dyn DirectUdp>,
    resolver: Arc<dyn Resolver>,
    strategy: ResolveStrategy,
    outgoing: mpsc::Receiver<Vec<u8>>,
    incoming: mpsc::Sender<Vec<u8>>,
}

impl Link {
    async fn serve(&mut self) {
        let Some(first) = self.outgoing.recv().await else {
            return;
        };
        let settings = self.settings.clone();
        let Ok(permit) = DERIVING.acquire().await else {
            return;
        };
        let Ok(Ok(psk)) = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            Psk::derive(&settings.password)
        })
        .await
        else {
            tracing::warn!("Tsubasa key setup failed");
            return;
        };
        let mut first = Some(first);
        let mut attempt = 0;
        loop {
            let generation = self.egress.generation();
            let connected =
                time::timeout(Duration::from_secs(6), self.connect(&psk, attempt)).await;
            if let Ok(Ok(mut peer)) = connected
                && self.egress.generation() == generation
            {
                attempt = 0;
                match peer.transfer(self, generation, &mut first).await {
                    Ok(()) => return,
                    Err(e) => tracing::debug!(%e, "Tsubasa session ended"),
                }
            } else if self.egress.generation() == generation {
                first = None;
                tracing::debug!("Tsubasa handshake failed");
                attempt = attempt.wrapping_add(1);
                time::sleep(Duration::from_millis(250)).await;
            }
            // Don't retry in the background when no connection needs the tunnel.
            if first.is_none() {
                first = self.outgoing.recv().await;
                if first.is_none() {
                    return;
                }
            }
        }
    }

    async fn connect(&self, psk: &Psk, attempt: usize) -> io::Result<Peer> {
        let server = &self.settings.server;
        let ip = match &server.host {
            Host::Ip(ip) => *ip,
            Host::Domain(name) => {
                let addrs = self
                    .resolver
                    .resolve(name, self.strategy)
                    .await
                    .map_err(|_| io::Error::other("Tsubasa server lookup failed"))?;
                *addrs
                    .get(attempt % addrs.len().max(1))
                    .ok_or_else(|| io::Error::other("no Tsubasa server address"))?
            }
        };
        let addr = SocketAddr::new(ip, server.port);
        let primary = Path::bind(&*self.egress, addr).await?;
        let session = handshake(psk, &primary.socket, self.settings.obfs).await?;
        let mut paths = vec![primary];
        for _ in 1..self.settings.paths {
            if let Ok(path) = Path::bind(&*self.egress, addr).await {
                paths.push(path);
            }
        }
        Ok(Peer {
            session,
            paths,
            next: 0,
            frames: Frames::new(self.settings.fec),
            control: Control::new(self.settings.address, self.settings.fec),
        })
    }
}

async fn handshake(psk: &Psk, socket: &UdpSocket, obfs: bool) -> io::Result<Session> {
    let mut buf = [0u8; 2048];
    let mut outstanding = Vec::new();
    let until = Instant::now() + Duration::from_secs(5);
    for delay in [250, 500, 1000, 2000, 2000] {
        let (handshake, init) = psk.initiate(obfs)?;
        socket.send(&init).await?;
        outstanding.push(handshake);
        let deadline = until.min(Instant::now() + Duration::from_millis(delay));
        while let Ok(n) = time::timeout_at(deadline, socket.recv(&mut buf)).await {
            let n = n?;
            for attempt in outstanding.iter().rev() {
                if let Ok(s) = attempt.finish(&buf[..n]) {
                    return Ok(s);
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

struct Path {
    socket: UdpSocket,
    _guard: Option<Box<dyn Any + Send + Sync>>,
    _observer: Option<PeerObservation>,
    last: Instant,
    stats: Stats,
}

impl Path {
    async fn bind(egress: &dyn DirectUdp, addr: SocketAddr) -> io::Result<Self> {
        let direct = egress
            .bind_for_peer(addr)?
            .ok_or(io::ErrorKind::AddrNotAvailable)?;
        let socket = UdpSocket::from_std(direct.socket)?;
        socket.connect(addr).await?;
        let now = Instant::now();
        Ok(Self {
            socket,
            _guard: direct.guard,
            _observer: egress.observe_peer(&Target::Socket(addr), "tsubasa"),
            last: now,
            stats: Stats::new(now),
        })
    }
}

// Poll the small, bounded set of connected sockets without one task and
// another channel per path. Rotate the first poll to avoid starving a path.
async fn receive(paths: &[Path], start: usize, buf: &mut [u8]) -> io::Result<(usize, usize)> {
    poll_fn(|cx| {
        let mut read = ReadBuf::new(buf);
        for i in 0..paths.len() {
            let index = (start + i) % paths.len();
            if let Poll::Ready(result) = paths[index].socket.poll_recv(cx, &mut read) {
                result?;
                return Poll::Ready(Ok((index, read.filled().len())));
            }
        }
        Poll::Pending
    })
    .await
}

struct Peer {
    session: Session,
    paths: Vec<Path>,
    next: usize,
    frames: Frames,
    control: Control,
}

impl Peer {
    async fn write(&mut self, index: usize, frame: &[u8]) -> io::Result<()> {
        let bytes = self.session.seal(index as u8, frame)?;
        self.paths[index].socket.send(&bytes).await?;
        Ok(())
    }

    async fn send(&mut self, frames: Vec<Vec<u8>>) -> io::Result<()> {
        for frame in frames {
            for _ in 0..self.paths.len() {
                let index = self.next;
                self.next = (index + 1) % self.paths.len();
                if self.paths[index].last.elapsed() < DEAD {
                    self.write(index, &frame).await?;
                    break;
                }
            }
        }
        Ok(())
    }

    async fn input(&mut self, link: &Link, index: usize, data: &[u8]) -> io::Result<()> {
        let Ok((path, number, mut plain)) = self.session.open(data) else {
            return Ok(());
        };
        if usize::from(path) != index {
            return Ok(());
        }
        let now = Instant::now();
        self.paths[index].last = now;
        let meta = Packet {
            counter: (u64::from(path) << 56) | number,
            bytes: data.len() - if link.settings.obfs { 17 } else { 0 },
            now,
        };
        let Some((body, reply)) =
            self.control
                .accept(&mut plain, &mut self.paths[index].stats, meta)
        else {
            return Ok(());
        };
        if body.starts_with(&[3, 2]) {
            return Err(io::ErrorKind::ConnectionReset.into());
        }
        if let Some(reply) = reply {
            self.write(index, &reply).await?;
        }
        for ip in self.frames.receive(body) {
            if ip.len() >= 20 && ip[0] >> 4 == 4 && ip[16..20] == link.settings.address.octets() {
                let _ = link.incoming.try_send(ip);
            }
        }
        Ok(())
    }

    async fn transfer(
        &mut self,
        link: &mut Link,
        generation: u64,
        first: &mut Option<Vec<u8>>,
    ) -> io::Result<()> {
        let mut buf = vec![0; 65536];
        let mut start = 0;
        let announcement = self.control.announce(Instant::now());
        self.write(0, &announcement).await?;
        for i in 1..self.paths.len() {
            self.write(i, &[0x43]).await?;
        }
        let mut keep = Instant::now() + KEEP;
        let mut flush = None;
        loop {
            if link.egress.generation() != generation {
                return Err(io::ErrorKind::NetworkUnreachable.into());
            }
            if self.paths.iter().all(|path| path.last.elapsed() >= DEAD) {
                return Err(io::ErrorKind::TimedOut.into());
            }
            // Carry the packet that woke us across an interface change, even when
            // it is a one-shot UDP datagram with no TCP retransmit to follow.
            if let Some(packet) = first.take() {
                let frames = self.frames.send(&packet);
                self.send(frames).await?;
            }
            if self.frames.pending() {
                flush.get_or_insert_with(|| Instant::now() + FLUSH);
            } else {
                flush = None;
            }
            let deadline = keep
                .min(self.control.next.unwrap_or(keep))
                .min(flush.unwrap_or(keep));
            tokio::select! {
                _ = time::sleep_until(deadline) => {
                    let now = Instant::now();
                    if flush.is_some_and(|t| now >= t) {
                        let frames = self.frames.flush();
                        self.send(frames).await?;
                        flush = None;
                    }
                    if self.control.next.is_some_and(|t| now >= t) {
                        let announcement = self.control.announce(now);
                        self.write(0, &announcement).await?;
                    }
                    if now >= keep {
                        for index in 0..self.paths.len() {
                            self.write(index, &[0x43]).await?;
                        }
                        keep = now + KEEP;
                    }
                }
                packet = link.outgoing.recv() => {
                    let Some(packet) = packet else { return Ok(()) };
                    *first = Some(packet);
                }
                read = receive(&self.paths, start, &mut buf) => {
                    let (index, n) = read?;
                    start = (index + 1) % self.paths.len();
                    self.input(link, index, &buf[..n]).await?;
                }
            }
        }
    }
}
