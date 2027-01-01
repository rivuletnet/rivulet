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
    buf::BufPool,
    component::{Dialer, DirectUdp, PeerObservation, ResolveStrategy, Resolver},
};
use std::{io, net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    sync::{Notify, mpsc},
    time::{self, Instant},
};
mod entry;
mod feedback;
mod knock;
mod probe;
mod resume;
mod rotation;
mod wire;
use feedback::Feedback;
use wire::{Caps, Datagram, Path, Relay, Wire, handshake, receive};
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

pub(super) enum Source {
    Stack(mpsc::Receiver<Vec<u8>>),
    Relay(mpsc::Receiver<Payload>),
}

pub(super) enum Payload {
    Packet(Vec<u8>),
    Stream(Vec<u8>),
}
pub(super) struct Link {
    pub(super) streams: Option<crate::streams::Streams>,
    pub(super) settings: Arc<Settings>,
    pub(super) egress: Arc<dyn DirectUdp>,
    pub(super) direct: Option<Arc<dyn Dialer>>,
    pub(super) resolver: Arc<dyn Resolver>,
    pub(super) strategy: ResolveStrategy,
    pub(super) outgoing: Source,
    pub(super) incoming: mpsc::Sender<Vec<u8>>,
}

impl Link {
    async fn next(&mut self) -> Option<Payload> {
        let outgoing = match &mut self.outgoing {
            Source::Relay(packets) => return packets.recv().await,
            Source::Stack(packets) => packets,
        };
        let Some(driver) = &mut self.streams else {
            return outgoing.recv().await.map(Payload::Packet);
        };
        tokio::select! {
            packet=outgoing.recv()=>packet.map(Payload::Packet),
            frame=driver.next()=>frame.map(Payload::Stream),
        }
    }
    async fn establish(&self, keys: &Keys, attempt: usize) -> io::Result<Peer> {
        let timeout = if keys.relay.is_some() { 21 } else { 11 };
        time::timeout(Duration::from_secs(timeout), self.connect(keys, attempt)).await?
    }

    // Streams have no positive OPEN response. Confirm the authenticated
    // tunnel capability before handing even the first flow to the caller.
    pub(super) async fn prepare(
        mut self,
        keys: Arc<Keys>,
        pool: BufPool,
        network: Arc<Notify>,
    ) -> io::Result<(
        Option<crate::streams::Handle>,
        impl Future<Output = ()> + Send + 'static,
    )> {
        let generation = self.egress.generation();
        let initial = if self.settings.streams == Some(false) {
            None
        } else {
            Some(self.establish(&keys, 0).await?)
        };
        let (handle, driver) = initial
            .as_ref()
            .is_some_and(Peer::streams)
            .then(|| crate::streams::channel(pool))
            .unzip();
        self.streams = driver;
        Ok((handle, self.serve(keys, initial, generation, network)))
    }

    async fn serve(
        mut self,
        keys: Arc<Keys>,
        mut initial: Option<Peer>,
        mut generation: u64,
        network: Arc<Notify>,
    ) {
        let mut first = None;
        if initial.is_none() {
            first = self.next().await;
            if first.is_none() {
                return;
            }
        }
        let mut attempt = 0;
        let mut refreshed = false;
        loop {
            let connected = if let Some(peer) = initial.take() {
                Ok(peer)
            } else {
                generation = self.egress.generation();
                self.establish(&keys, attempt).await
            };
            match connected {
                Ok(mut peer) if self.egress.generation() == generation => {
                    // All paths and open flows share the first negotiated mode.
                    // On a change retire the tunnel, including queued payloads.
                    if peer.streams() != self.streams.is_some() {
                        return;
                    }
                    attempt = if self.settings.also.is_empty() {
                        0
                    } else {
                        attempt.wrapping_add(1)
                    };
                    match peer.run(&mut self, generation, &mut first, &network).await {
                        Ok(()) => return,
                        Err(e) => {
                            tracing::debug!(%e, "Tsubasa session ended");
                            // Give a stalled download one fresh session before
                            // another application write, without replaying bytes.
                            if !refreshed
                                && (matches!(self.settings.carrier, Carrier::Tcp(_))
                                    || !self.settings.also.is_empty())
                                && e.kind() == io::ErrorKind::TimedOut
                            {
                                refreshed = true;
                                continue;
                            }
                        }
                    }
                }
                Err(e) if self.egress.generation() == generation => {
                    tracing::debug!(%e,"Tsubasa handshake failed");
                    // A failed rebind must not leave an already negotiated
                    // tunnel accepting new OPENs or replaying queued data.
                    if self.settings.streams != Some(false)
                        || e.kind() == io::ErrorKind::Unsupported
                    {
                        return;
                    }
                    first = None;
                    attempt = attempt.wrapping_add(1);
                    time::sleep(Duration::from_millis(250)).await;
                }
                _ => (),
            }
            refreshed = false;
            // Don't retry in the background when no connection needs the tunnel.
            if first.is_none() {
                first = self.next().await;
                if first.is_none() {
                    return;
                }
            }
        }
    }

    async fn connect(&self, keys: &Keys, attempt: usize) -> io::Result<Peer> {
        let required = if self.settings.pq { PQ } else { 0 };
        let relay = keys.relay.is_some();
        let end = Caps::new(required, self.settings.streams);
        let caps = if relay {
            Caps::new(required | CARRY, Some(false))
        } else if matches!(self.settings.carrier, Carrier::Udp) {
            end.retain_streams()
        } else if matches!(self.settings.carrier, Carrier::Quic(_)) {
            end.with_knocks()
        } else {
            end
        };
        let started = Instant::now();
        let (session, paths) = self
            .open_paths(keys.relay.as_ref().unwrap_or(&keys.exit), caps, attempt)
            .await?;
        let mut peer = Peer::new(
            session,
            paths,
            &self.settings,
            relay,
            self.settings.fec,
            self.settings.obfs,
        );
        if !relay {
            if peer.session.capabilities() & crate::control::knock::CAP != 0 {
                peer.prepare_knock(self, &keys.exit, started.elapsed())
                    .await;
            }
            return Ok(peer);
        }

        // Each hop protects its own datagrams. The first relay only sees
        // a channel number and the authenticated bytes of the exit session.
        let (tx, outgoing) = mpsc::channel(64);
        let (incoming, rx) = mpsc::channel(64);
        let mut hop = Link {
            streams: None,
            settings: self.settings.clone(),
            egress: self.egress.clone(),
            direct: None,
            resolver: self.resolver.clone(),
            strategy: self.strategy,
            outgoing: Source::Relay(outgoing),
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
        let inner = handshake(&keys.exit, &mut pipe, false, end).await?;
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
    envelope: crate::streams::Envelope,
    probes: Vec<probe::Probe>,
    session: Session,
    retention: Option<resume::Retention>,
    knock: Option<knock::Opening>,
    paths: Vec<Path>,
    feedback: Feedback,
    rotation: rotation::Rotation,
    frames: Frames,
    control: Control,
}

impl Peer {
    fn streams(&self) -> bool {
        self.session.capabilities() & crate::streams::CAP != 0
    }

    fn new(
        session: Session,
        paths: Vec<Path>,
        settings: &Settings,
        carry: bool,
        fec: bool,
        obfs: bool,
    ) -> Self {
        let mut control = Control::new(settings.address, fec, session.capabilities());
        if paths.len() > 1 || fec {
            control.measure();
        }

        if let Some(payload) = paths
            .iter()
            .filter_map(|path| path.wire.udp_payload())
            .min()
        {
            let wrapper = if obfs && !session.short() {
                17
            } else if matches!(paths[0].wire, Wire::Look(..)) {
                9
            } else {
                0
            };
            control.mtu = crate::mtu::Sizes::new(payload, wrapper);
        }
        let mut frames = Frames::new(fec);
        if session.short() {
            control.mtu.short();
            control.measure();
            frames.compact = true;
        }
        if carry {
            control.omit_address();
        } else if !settings.also.is_empty() {
            control.multiple_addresses(paths.len() as u8);
        }
        let probes = if session.short() {
            (0..paths.len()).map(|_| probe::Probe::new()).collect()
        } else {
            Vec::new()
        };
        Self {
            knock: None,
            retention: resume::Retention::new(&session, &paths[0].wire),
            probes,
            session,
            feedback: Feedback::new(paths.len()),
            rotation: rotation::Rotation::new(if matches!(paths[0].wire, Wire::Datagram(_)) {
                paths.len()
            } else {
                0
            }),
            paths,
            carry,
            envelope: Default::default(),
            frames,
            control,
        }
    }

    fn reset_path_estimates(&mut self, index: usize) {
        let first = self.session.sent(index);
        self.feedback.replaced(index, first);
        if let Some(probe) = self.probes.get_mut(index) {
            probe.replaced(first);
        }
    }

    fn apply_sizes(&mut self, link: &mut Link) {
        let limit = self.control.mtu.frame_limit();
        self.frames.set_limit(limit);
        if let Some(driver) = &mut link.streams {
            driver.set_frame_limit(limit);
        }
    }

    fn prepare<'a>(&mut self, frame: &'a mut [u8]) -> &'a [u8] {
        if self.session.short() && !self.carry {
            self.envelope.prepare(frame, &self.control.mtu)
        } else {
            frame
        }
    }

    fn seal(&mut self, path: u8, frame: &[u8]) -> io::Result<Vec<u8>> {
        let bytes = self.session.seal(path, &self.control.mtu.pad(frame))?;
        if let Some(probe) = self.probes.get_mut(usize::from(path)) {
            probe.sent(self.session.sent(usize::from(path)) - 1, bytes.len());
        }
        Ok(bytes)
    }

    async fn write(&mut self, index: usize, frame: &[u8]) -> io::Result<()> {
        let bytes = self.seal(index as u8, frame)?;
        self.feedback
            .sent(index, self.session.sent(index) - 1, frame[0] & 0x7f != 0);
        if matches!(frame[0] & 0x3f, 15 | 0x13)
            && let Wire::Relay(pipe) = &self.paths[index].wire
        {
            // Section 10: the inner reliable layer repairs its own traffic.
            // Put it on the relay channel without another IP/FEC envelope.
            let mut carried = vec![15];
            carried.extend((bytes.len() as u16).to_be_bytes());
            carried.extend(u32::from(u16::from_be_bytes(CHANNEL)).to_be_bytes());
            carried.extend(bytes);
            pipe.tx
                .send(Payload::Stream(carried))
                .await
                .map_err(|_| io::ErrorKind::BrokenPipe)?;
        } else if let Err(error) = self.paths[index].wire.send(&bytes).await {
            if self.paths.len() == 1 {
                if self.restore().await {
                    return Ok(());
                }
                return Err(error);
            }
            self.paths[index].fail();
        } else {
            self.paths[index].failed = false;
        }
        Ok(())
    }

    fn send_path(&mut self, now: Instant) -> Option<usize> {
        if self.paths.len() == 2 && matches!(self.paths[1].wire, Wire::Look(..)) {
            // §5.15: keep a single sending path. A response to the extra
            // handshake alone does not prove the traffic keys work there.
            if self.paths[1].live() && self.feedback.answered(1, now) {
                return Some(1);
            }
            if self.paths[0].live() {
                return Some(0);
            }
        }
        self.feedback.choose(|i| self.paths[i].live(), now)
    }

    async fn send(&mut self, frames: Vec<Vec<u8>>) -> io::Result<()> {
        for mut frame in frames {
            let frame = self.prepare(&mut frame);
            let now = Instant::now();
            while let Some(index) = self.send_path(now) {
                self.write(index, frame).await?;
                if !self.paths[index].failed {
                    break;
                }
            }
        }
        Ok(())
    }

    async fn input(
        &mut self,
        link: &mut Link,
        index: usize,
        data: &[u8],
        candidate: Option<Wire>,
    ) -> io::Result<()> {
        let Ok((path, number, mut plain)) = self.session.open(data) else {
            return Ok(());
        };
        if usize::from(path) != index
            || (!self.session.short() && matches!(plain[0] & 0x3f, 0x13..=0x16))
        {
            return Ok(());
        }
        let now = Instant::now();
        let meta = Packet {
            counter: ((self.session.capabilities() & PQ) << 63) | (u64::from(path) << 56) | number,
            bytes: self.session.header_len() + 16 + plain.len(),
            now,
        };
        let limit = self.control.mtu.frame_limit();
        let Some((body, reply)) =
            self.control
                .accept(&mut plain, &mut self.paths[index].stats, meta)
        else {
            return Ok(());
        };
        if let Some(retention) = &mut self.retention {
            retention.heard(now)?;
        }
        if let Some(wire) = candidate {
            self.promote(index, wire).await;
        }
        self.rotation.record(index, number, body, now);
        let mut signal = None;
        for report in &self.control.reports {
            if report.path < self.paths.len()
                && (report.short || report.counter >> 63 == self.session.capabilities() & PQ)
            {
                let sent = self.session.sent(report.path);
                self.feedback.observe(*report, sent, index, now);
                if let Some(probe) = self.probes.get_mut(report.path)
                    && let Some(size) = probe.observe(*report, sent)
                {
                    let wrapper = self.control.mtu.overhead() - 24;
                    signal = Some((report.path, probe::signal(size + wrapper as u16)));
                }
            }
        }
        if index == 1
            && !self.paths[index].confirmed
            && matches!(self.paths[index].wire, Wire::Look(..))
            && self.feedback.answered(index, now)
        {
            tracing::debug!("Tsubasa additional QUIC path verified");
        }
        self.paths[index].last = now;
        self.paths[index].confirmed = true;
        if self.control.mtu.frame_limit() != limit {
            self.apply_sizes(link);
        }
        if let Some((path, frame)) = signal {
            self.write(path, &frame).await?;
        }
        if self.session.short() && body[0] == 4 {
            for frame in probe::answer(body, &self.control.mtu) {
                self.write(index, &frame).await?;
            }
        }
        if body.starts_with(&[3, 2]) {
            // An authenticated release is final. A local UDP socket can
            // independently return ConnectionReset while the peer lives.
            if let Some(retention) = &mut self.retention {
                retention.release();
            }
            return Err(io::ErrorKind::ConnectionReset.into());
        }
        // Piggyback the path report on the inner acknowledgment. Keep
        // the outer path number even when several paths are in use.
        if matches!(body[0], 15 | 0x13)
            && let Some(driver) = &mut link.streams
        {
            self.envelope
                .input(driver, body, self.session.capabilities());
            if let Some(fields) = &reply
                && let Some(mut ack) = driver.take_report()
            {
                if ack.len() + fields.len() - 1 <= self.control.mtu.frame_limit() {
                    ack[0] |= 0x80;
                    ack.extend_from_slice(&fields[1..]);
                    let ack = self.prepare(&mut ack);
                    return self.write(index, ack).await;
                }
                let ack = self.prepare(&mut ack);
                self.write(index, ack).await?;
            }
        }
        if let Some(reply) = reply {
            self.write(index, &reply).await?;
        }
        if matches!(body[0], 15 | 0x13) {
            if self.carry
                && body[0] == 15
                && let Some((&[_, a, b, 0, 0, c, d], bytes)) = body.split_first_chunk::<7>()
                && [c, d] == CHANNEL
                && let Some(payload) = bytes.get(..u16::from_be_bytes([a, b]) as usize)
            {
                let _ = link.incoming.try_send(payload.to_vec());
            }
            return Ok(());
        }
        for ip in self.frames.receive(body) {
            if self.carry {
                if let Some(payload) = ip.strip_prefix(&CHANNEL) {
                    let _ = link.incoming.try_send(payload.to_vec());
                }
            } else if link.settings.address.accepts(&ip) {
                let _ = link.incoming.try_send(ip);
            }
        }
        Ok(())
    }

    async fn receipt(&mut self, link: &mut Link, index: usize) -> io::Result<()> {
        let ack = link.streams.as_mut().and_then(|s| s.take_report());
        if let Some(mut reply) = self
            .control
            .stream_receipt(&mut self.paths[index].stats, ack)
        {
            let reply = self.prepare(&mut reply);
            self.write(index, reply).await?;
        }
        Ok(())
    }

    async fn transfer(
        &mut self,
        link: &mut Link,
        generation: u64,
        first: &mut Option<Payload>,
    ) -> io::Result<()> {
        let mut buf = vec![0; 65536];
        let mut start = 0;
        self.apply_sizes(link);
        let announcement = self.control.announce(Instant::now());
        let index = self
            .paths
            .iter()
            .position(Path::live)
            .ok_or(io::ErrorKind::TimedOut)?;
        self.write(index, &announcement).await?;
        for i in 0..self.paths.len() {
            if i != index {
                self.write(i, &[0x43]).await?;
            }
        }
        let mut keep = Instant::now() + KEEP;
        let mut flush = None;
        let tcp = matches!(self.paths[0].wire, Wire::Tcp(_));
        let mut check = None;
        let mut probe = None;
        let mut candidate: Option<rotation::Probe> = None;
        let mut opening = self.knock.take();
        const FEEDBACK: Duration = Duration::from_secs(2);
        loop {
            if link.egress.generation() != generation {
                return Err(io::ErrorKind::NetworkUnreachable.into());
            }
            if !self.paths.iter().any(Path::live) && !self.restore().await {
                return Err(io::ErrorKind::TimedOut.into());
            }
            // Carry the packet that woke us across an interface change, even when
            // it is a one-shot UDP datagram with no TCP retransmit to follow.
            if let Some(packet) = first.take() {
                match (packet, &mut link.streams) {
                    (Payload::Stream(mut frame), Some(driver))
                        if self.paths.len() == 1
                            && matches!(self.paths[0].wire, Wire::Datagram(_)) =>
                    {
                        let mut packets = Vec::with_capacity(8);
                        let frame = self.prepare(&mut frame);
                        packets.push(self.seal(0, frame)?);
                        for _ in 1..8 {
                            let Some(mut frame) = driver.try_data() else {
                                break;
                            };
                            let frame = self.prepare(&mut frame);
                            packets.push(self.seal(0, frame)?);
                        }
                        // A failed burst can have sent a prefix. Never replay it.
                        if let Err(e) = self.paths[0].wire.send_burst(&packets).await
                            && !self.restore().await
                        {
                            return Err(e);
                        }
                    }
                    (Payload::Stream(frame), _) => self.send(vec![frame]).await?,
                    (Payload::Packet(ip), _) => {
                        if link.settings.fec {
                            self.frames.set_loss(self.feedback.loss(Instant::now()));
                        }
                        let frames = if self.carry {
                            self.frames.send(&[&CHANNEL[..], &ip].concat())
                        } else {
                            self.frames.send(&ip)
                        };
                        self.send(frames).await?;
                    }
                }
                if tcp {
                    check.get_or_insert_with(|| Instant::now() + FEEDBACK);
                }
            }
            if self.frames.pending() {
                flush.get_or_insert_with(|| Instant::now() + FLUSH);
            } else {
                flush = None;
            }
            let deadline = keep
                .min(check.unwrap_or(keep))
                .min(self.control.next.unwrap_or(keep))
                .min(flush.unwrap_or(keep))
                .min(self.rotation.next.unwrap_or(keep));
            tokio::select! {
                _ = time::sleep_until(deadline) => {
                    let now = Instant::now();
                    if link.egress.generation() != generation || !self.paths.iter().any(Path::live) {
                        return Err(io::ErrorKind::TimedOut.into());
                    }
                    // A system TCP connection can remain open at a missing
                    // segment indefinitely. Probe once after a burst and
                    // rebind if even an authenticated keepalive goes unanswered.
                    if check.is_some_and(|at|now>=at){
                        if let Some(sent)=probe.take(){
                            if self.paths[0].last<=sent{return Err(io::ErrorKind::TimedOut.into())}
                            check=None;
                        }else if now.duration_since(self.paths[0].last)>=FEEDBACK{
                            probe=Some(now);
                            self.write(0,&[0x43]).await?;
                            check=Some(now+FEEDBACK);
                        }else{check=None;}
                    }
                    if candidate.is_none() && self.rotation.next.is_some_and(|t| now >= t) {
                        candidate = self.rotate(link, now).await;
                    }
                    if flush.is_some_and(|t| now >= t) {
                        let frames = self.frames.flush();
                        self.send(frames).await?;
                        flush = None;
                    }
                    if self.control.next.is_some_and(|t| now >= t) {
                        let announcement = self.control.announce(now);
                        let live = self.paths.iter().position(Path::live);
                        if let Some(index) = live {
                            self.write(index, &announcement).await?;
                        }
                    }
                    if now >= keep {
                        if let Some(streams) = &link.streams {
                            streams.trim_idle_inputs();
                        }
                        for index in 0..self.paths.len() {
                            self.write(index, &[0x43]).await?;
                        }
                        keep = now + KEEP;
                    }
                }
                result = async { opening.as_mut().unwrap().await }, if opening.is_some() => {
                    opening = None;
                    self.control.knock = None;
                    if link.egress.generation() != generation {
                        return Err(io::ErrorKind::NetworkUnreachable.into());
                    }
                    match result {
                        Ok(Some(wire)) => self.join_knocked(wire).await?,
                        Ok(None) => tracing::debug!("Tsubasa knock refused"),
                        Err(e) => tracing::debug!(%e, "Tsubasa additional flow unavailable"),
                    }
                }
                read = async { candidate.as_mut().unwrap().read().await }, if candidate.is_some() => {
                    self.probed(link, candidate.take().unwrap(), read).await?;
                }
                packet = link.next() => {
                    let Some(packet) = packet else { return Ok(()) };
                    *first = Some(packet);
                }
                read = receive(&mut self.paths, start, &mut buf) => {
                    if link.egress.generation() != generation {
                        return Err(io::ErrorKind::NetworkUnreachable.into());
                    }
                    let (index, n) = match read {
                        Ok(packet) => packet,
                        Err(_) if self.restore().await => continue,
                        Err(e) => return Err(e),
                    };
                    start = (index + 1) % self.paths.len();
                    self.input(link, index, &buf[..n], None).await?;
                    // Only drain datagrams already queued on this path. Never
                    // wait for another packet or starve timers and other paths.
                    if link.streams.is_some() {
                        for _ in 1..8 {
                            let len = match self.paths[index].wire.try_datagram(&mut buf) {
                                Ok(Some(len)) => len,
                                Ok(None) => break,
                                Err(_) if self.paths.len() > 1 => {
                                    self.paths[index].fail();
                                    break;
                                }
                                Err(_) if self.restore().await => break,
                                Err(e) => return Err(e),
                            };
                            self.input(link, index, &buf[..len], None).await?;
                        }
                    }
                    self.receipt(link, index).await?;
                }
            }
        }
    }
}
