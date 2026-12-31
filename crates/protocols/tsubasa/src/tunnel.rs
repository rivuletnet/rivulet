//! One session carries all packets for an outbound. UDP sockets and their
//! routing guards live and die together, including on an interface change.
use crate::{
    control::{Control, Packet, Stats},
    crypto::{Psk, Session},
    frame::Frames,
    settings::{Carrier, Settings},
};
use rivulet_core::{
    addr::Target,
    component::{Dialer, DirectUdp, PeerObservation, ResolveStrategy, Resolver},
};
use rivulet_transport::carrier::Host;
use std::{io, net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    sync::mpsc,
    time::{self, Instant},
};
mod wire;
use wire::{Datagram, Path, Relay, Wire, handshake, receive};
const PQ: u64 = 1;
const CARRY: u64 = 1 << 5;
const CHANNEL: [u8; 2] = 1u16.to_be_bytes();

const KEEP: Duration = Duration::from_secs(15);
const DEAD: Duration = Duration::from_secs(45);
const FLUSH: Duration = Duration::from_millis(15);

#[derive(Debug)]
pub(super) struct Keys {
    exit: Psk,
    relay: Option<Psk>,
}
impl Keys {
    pub(super) fn new(
        settings: &Settings,
        derive: impl Fn(&str) -> io::Result<Psk>,
    ) -> io::Result<Self> {
        Ok(Self {
            exit: derive(&settings.password)?,
            relay: settings
                .relay_password
                .as_ref()
                .map(|s| derive(s))
                .transpose()?,
        })
    }
}

pub(super) struct Link {
    pub(super) settings: Arc<Settings>,
    pub(super) egress: Arc<dyn DirectUdp>,
    pub(super) direct: Option<Arc<dyn Dialer>>,
    pub(super) resolver: Arc<dyn Resolver>,
    pub(super) strategy: ResolveStrategy,
    pub(super) outgoing: mpsc::Receiver<Vec<u8>>,
    pub(super) incoming: mpsc::Sender<Vec<u8>>,
}

impl Link {
    pub(super) async fn serve(mut self, keys: Arc<Keys>) {
        let Some(first) = self.outgoing.recv().await else {
            return;
        };
        let mut first = Some(first);
        let mut attempt = 0;
        loop {
            let generation = self.egress.generation();
            let timeout = if keys.relay.is_some() { 21 } else { 11 };
            let connected =
                time::timeout(Duration::from_secs(timeout), self.connect(&keys, attempt)).await;
            if let Ok(Ok(mut peer)) = connected
                && self.egress.generation() == generation
            {
                attempt = 0;
                match peer.transfer(&mut self, generation, &mut first).await {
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

    async fn connect(&self, keys: &Keys, attempt: usize) -> io::Result<Peer> {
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
        let required = if self.settings.pq { PQ } else { 0 };
        let relay = keys.relay.is_some();
        let caps = required | if relay { CARRY } else { 0 };
        let (session, primary) =
            Wire::connect(self, addr, keys.relay.as_ref().unwrap_or(&keys.exit), caps).await?;
        let mut paths = vec![Path::new(primary)];
        for _ in 1..self.settings.paths {
            if let Ok(socket) = Datagram::bind(&*self.egress, addr).await {
                paths.push(Path::new(Wire::Datagram(socket)));
            }
        }
        let mut peer = Peer::new(
            session,
            paths,
            &self.settings,
            relay,
            self.settings.fec,
            self.settings.obfs,
        );
        if !relay {
            return Ok(peer);
        }

        // Each hop protects its own datagrams. The first relay only sees
        // a channel number and the authenticated bytes of the exit session.
        let (tx, outgoing) = mpsc::channel(64);
        let (incoming, rx) = mpsc::channel(64);
        let mut hop = Link {
            settings: self.settings.clone(),
            egress: self.egress.clone(),
            direct: None,
            resolver: self.resolver.clone(),
            strategy: self.strategy,
            outgoing,
            incoming,
        };
        let generation = self.egress.generation();
        let task = tokio::spawn(async move {
            let mut first = None;
            if let Err(e) = peer.transfer(&mut hop, generation, &mut first).await {
                tracing::debug!(%e,"Tsubasa relay ended");
            }
        });
        let mut pipe = Wire::Relay(Relay { tx, rx, task });
        let inner = handshake(&keys.exit, &mut pipe, false, required).await?;
        Ok(Peer::new(
            inner,
            vec![Path::new(pipe)],
            &self.settings,
            false,
            false,
            false,
        ))
    }
}

struct Peer {
    carry: bool,
    obfs: bool,
    session: Session,
    paths: Vec<Path>,
    next: usize,
    frames: Frames,
    control: Control,
}

impl Peer {
    fn new(
        session: Session,
        paths: Vec<Path>,
        settings: &Settings,
        carry: bool,
        fec: bool,
        obfs: bool,
    ) -> Self {
        let mut control = Control::new(settings.address, fec);
        if carry {
            control.omit_address();
        }
        Self {
            session,
            paths,
            carry,
            obfs,
            next: 0,
            frames: Frames::new(fec),
            control,
        }
    }

    async fn write(&mut self, index: usize, frame: &[u8]) -> io::Result<()> {
        let bytes = self.session.seal(index as u8, frame)?;
        self.paths[index].wire.send(&bytes).await?;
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
            counter: ((self.session.capabilities() & PQ) << 63) | (u64::from(path) << 56) | number,
            bytes: data.len() - if self.obfs { 17 } else { 0 },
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
            if self.carry {
                if let Some(payload) = ip.strip_prefix(&CHANNEL) {
                    let _ = link.incoming.try_send(payload.to_vec());
                }
            } else if ip.len() >= 20
                && ip[0] >> 4 == 4
                && ip[16..20] == link.settings.address.octets()
            {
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
                let frames = if self.carry {
                    self.frames.send(&[&CHANNEL[..], &packet].concat())
                } else {
                    self.frames.send(&packet)
                };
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
                read = receive(&mut self.paths, start, &mut buf) => {
                    let (index, n) = read?;
                    start = (index + 1) % self.paths.len();
                    self.input(link, index, &buf[..n]).await?;
                }
            }
        }
    }
}
