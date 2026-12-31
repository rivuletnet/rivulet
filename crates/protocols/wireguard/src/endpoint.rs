//! The endpoint at run time: a userspace network stack with the endpoint's
//! addresses, the bridge to the WireGuard device, and the data task that
//! runs the device and carries its datagrams (see [`crate::udp`]).
//!
//! As an outbound it opens TCP connections and UDP sessions from its own
//! addresses through the stack; as an inbound it hands the engine what the
//! peers open (connections to its own addresses go to the same port on
//! loopback, see `rivulet_wireguard::inbound`).
//!
//! The data task follows the WireGuard paper: a peer is reached at its
//! configured endpoint (a host name is resolved when the endpoint starts and
//! whenever the network changes) and then wherever an authenticated datagram
//! of it last came from. After a network change or a wake it binds its
//! sockets again and starts new handshakes at once instead of waiting for the
//! timers.
use crate::{
    settings::{PeerAddress, Settings},
    udp::{Event, Transport},
};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    component::{
        BoxFuture, Capabilities, Dialer, DirectUdp, Endpoint, FlowSink, Handoff, Inbound,
        ResolveStrategy, Resolver, UdpSupport,
    },
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::FlowContext,
    stream::Duplex,
    tag::Tag,
};
use rivulet_netstack::resolve::{Resolve, ResolvingSend};
use rivulet_netstack::{
    channel::{self, ChannelQueue},
    stack::{Offer, Stack, StackConfig, StackHandle},
    udp::UdpConfig,
};
use rivulet_wireguard::{
    Device, Output, PeerConfig, PeerStats, PublicKey, SESSION_LIFETIME,
    bridge::{self, Hooks},
    inbound::{self, SinkSlot},
};
use std::{
    collections::{HashMap, VecDeque},
    fmt,
    net::{IpAddr, SocketAddr},
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime},
};
use tokio::{sync::mpsc, task::JoinHandle};

/// Packets between the bridge and the data task, each way.
const CHANNEL: usize = 1024;
/// Offers of the stack waiting for the admission task; more are refused.
const OFFERS: usize = 1024;
/// While the sockets cannot open, how often they are tried again; and at
/// most how often the data task looks whether sockets bound now would leave
/// differently (it looks only when it wakes anyway: for packets or the
/// device's timers).
const RECHECK: Duration = Duration::from_millis(250);
/// Outgoing packets taken in one go, so their datagrams can share sends.
const OUTBOUND_BATCH: usize = 64;
/// Arrivals taken in one go: looking at everything else the data task waits
/// for costs more than opening a datagram.
const INBOUND_BATCH: usize = 64;
/// At most how often the data task publishes its [`Report`].
const REPORT_EVERY: Duration = Duration::from_secs(1);

/// What the data task last published for [`Endpoint::status`].
#[derive(Clone, Debug, Default)]
pub(crate) struct Report {
    /// The port the direct sockets are bound to.
    listen_port: Option<u16>,
    /// Every configured peer's counters, by key.
    peers: Vec<(PublicKey, PeerStats)>,
}

impl Report {
    /// The endpoint's status: the bound port and each peer, with whether
    /// it shook hands within the session lifetime ([`SESSION_LIFETIME`]).
    fn to_json(&self, wall: SystemTime) -> serde_json::Value {
        let peers: Vec<serde_json::Value> = self
            .peers
            .iter()
            .map(|(key, stats)| {
                let mut item = serde_json::json!({
                    "public_key": key.to_string(),
                    "rx_bytes": stats.rx_bytes,
                    "tx_bytes": stats.tx_bytes,
                    "online": stats.last_handshake.is_some_and(|at| {
                        wall.duration_since(at).unwrap_or_default() < SESSION_LIFETIME
                    }),
                });
                if let Some(at) = stats.last_handshake {
                    item["last_handshake_ms"] = serde_json::json!(unix_ms(at));
                }
                item
            })
            .collect();
        let mut out = serde_json::json!({ "peers": peers });
        if let Some(port) = self.listen_port {
            out["listen_port"] = serde_json::json!(port);
        }
        out
    }
}

fn unix_ms(at: SystemTime) -> u64 {
    at.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// What the data task is asked to do besides moving packets.
pub(crate) enum Control {
    /// The network changed or the system woke.
    NetworkChanged,
    /// A peer's host name resolved.
    Resolved(u64, PublicKey, SocketAddr),
    /// Resolve peer names after the DNS snapshot is in effect.
    ResolveNames(ResolveStrategy),
    /// New peers (a reload that kept the endpoint).
    Peers(Vec<crate::settings::Peer>),
}

/// Answers pings to the endpoint's own addresses, which the stack does not.
struct EndpointHooks {
    locals: Vec<IpAddr>,
}

impl Hooks for EndpointHooks {
    fn inbound(&self, packet: Vec<u8>, reply: &mpsc::Sender<Vec<u8>>) -> Option<Vec<u8>> {
        let to_me = packet_destination(&packet).is_some_and(|d| self.locals.contains(&d));
        if to_me && let Some(answer) = rivulet_wireguard::echo::reply(&packet) {
            let _ = reply.try_send(answer);
            return None;
        }
        Some(packet)
    }
}

fn packet_destination(packet: &[u8]) -> Option<IpAddr> {
    match packet.first()? >> 4 {
        4 => {
            let b: [u8; 4] = packet.get(16..20)?.try_into().ok()?;
            Some(b.into())
        }
        6 => {
            let b: [u8; 16] = packet.get(24..40)?.try_into().ok()?;
            Some(b.into())
        }
        _ => None,
    }
}

/// A peer as the data task tracks it.
struct PeerState {
    observed: Option<(Target, rivulet_core::component::PeerObservation)>,
    configured: Option<(PeerAddress, u16)>,
    /// Where datagrams to it go: the configured endpoint, then wherever it
    /// was last heard from.
    addr: Option<Target>,
}

/// The data task's state.
struct Plane {
    observer: Option<Arc<dyn DirectUdp>>,
    lookup_epoch: u64,
    device: Device<PublicKey>,
    peers: HashMap<PublicKey, PeerState>,
    transport: Transport,
    events: mpsc::Sender<Event>,
    control: mpsc::Sender<Control>,
    resolver: Arc<dyn Resolver>,
    strategy: ResolveStrategy,
    inbound: mpsc::Sender<Vec<u8>>,
    /// Decrypted packets on their way to the stack, in order (see
    /// [`Plane::deliver`]).
    arrived: VecDeque<Vec<u8>>,
    /// When to try opening the sockets again, while they are closed.
    retry_at: Option<Instant>,
    /// When the sockets were last checked for being stale.
    checked_at: Instant,
    /// How often the timers ran, for tests.
    timer_runs: Arc<AtomicU64>,
    /// Where the data task publishes what [`Endpoint::status`] shows.
    report: Arc<Mutex<Report>>,
    /// When the report was last published.
    reported_at: Option<Instant>,
    /// When something the report shows may have changed since, when to
    /// publish it next.
    report_due: Option<Instant>,
}

/// The runtime's clock, which tests pause and advance.
fn now() -> Instant {
    tokio::time::Instant::now().into_std()
}

fn peer_config(peer: &crate::settings::Peer) -> PeerConfig<PublicKey> {
    PeerConfig {
        preshared_key: peer.preshared_key,
        persistent_keepalive: peer.persistent_keepalive,
        reserved: peer.reserved,
        ..PeerConfig::new(peer.public_key, peer.allowed_ips.clone())
    }
}

impl Plane {
    fn set_peers(&mut self, peers: &[crate::settings::Peer]) {
        self.device.set_peers(peers.iter().map(peer_config));
        let mut kept = HashMap::new();
        for peer in peers {
            if let Some(old) = self.peers.remove(&peer.public_key)
                && old.configured == peer.endpoint
            {
                kept.insert(peer.public_key, old);
                continue;
            }
            let addr = match &peer.endpoint {
                Some((PeerAddress::Ip(ip), port)) => {
                    Some(Target::Socket(SocketAddr::new(*ip, *port)))
                }
                Some((PeerAddress::Name(name), port))
                    if matches!(self.transport, Transport::Detour(_)) =>
                {
                    DomainName::new(name)
                        .ok()
                        .map(|name| Target::Domain(name, *port))
                }
                _ => None,
            };
            kept.insert(
                peer.public_key,
                PeerState {
                    observed: None,
                    configured: peer.endpoint.clone(),
                    addr,
                },
            );
        }
        self.peers = kept;
        self.lookup_epoch += 1;
    }

    /// Resolves the peers' host names in the background.
    fn resolve_names(&mut self) {
        self.lookup_epoch += 1;
        let epoch = self.lookup_epoch;
        let detoured = matches!(self.transport, Transport::Detour(_));
        for (key, peer) in &mut self.peers {
            let Some((PeerAddress::Name(name), port)) = &peer.configured else {
                continue;
            };
            let Ok(name) = DomainName::new(name) else {
                continue;
            };
            if detoured {
                // A new transport may reach a different address for this name.
                peer.addr = Some(Target::Domain(name, *port));
                continue;
            }
            let (key, port) = (*key, *port);
            let (resolver, strategy, control) =
                (self.resolver.clone(), self.strategy, self.control.clone());
            tokio::spawn(async move {
                match resolver.resolve(&name, strategy).await {
                    Ok(addresses) => {
                        if let Some(ip) = addresses.first() {
                            let addr = SocketAddr::new(*ip, port);
                            let _ = control.send(Control::Resolved(epoch, key, addr)).await;
                        }
                    }
                    Err(error) => {
                        tracing::warn!(%error, name = name.as_str(), "WireGuard: peer address not resolved");
                    }
                }
            });
        }
    }

    fn dispatch(&mut self, outputs: Vec<Output<PublicKey>>, from: Option<Target>) {
        for output in outputs {
            match output {
                Output::Datagram { peer, data } => {
                    match self.peers.get_mut(&peer).and_then(|p| {
                        let addr = p.addr.as_ref()?;
                        if p.observed.as_ref().is_none_or(|(old, _)| old != addr) {
                            p.observed = self
                                .observer
                                .as_ref()
                                .and_then(|o| o.observe_peer(addr, "WireGuard peer"))
                                .map(|obs| (addr.clone(), obs));
                        }
                        Some(addr.clone())
                    }) {
                        Some(addr) => self.transport.push(addr, &data),
                        None => {
                            tracing::trace!(peer = %peer, "WireGuard: no endpoint for the peer yet")
                        }
                    }
                }
                Output::Reply { data } => {
                    if let Some(from) = &from {
                        self.transport.push(from.clone(), &data);
                    }
                }
                Output::Packet { packet, .. } => self.arrived.push_back(packet),
            }
        }
    }

    fn send_packet(&mut self, packet: Vec<u8>, now: Instant) {
        match self.device.send(&packet, now) {
            Ok(outputs) => self.dispatch(outputs, None),
            Err(error) => tracing::trace!(%error, "WireGuard: outbound packet dropped"),
        }
    }

    fn on_datagram(&mut self, from: Target, data: Vec<u8>, now: Instant) {
        let source = match &from {
            Target::Domain(name, port) => [name.as_str().as_bytes(), &port.to_be_bytes()].concat(),
            Target::Socket(SocketAddr::V4(v4)) => {
                [&v4.ip().octets()[..], &v4.port().to_be_bytes()].concat()
            }
            Target::Socket(SocketAddr::V6(v6)) => {
                [&v6.ip().octets()[..], &v6.port().to_be_bytes()].concat()
            }
        };
        let (peer, outputs) = self.device.receive_authenticated(&source, data, now);
        // Roaming: the peer is where its latest authenticated datagram came
        // from.
        if let Some(peer) = peer
            && let Some(state) = self.peers.get_mut(&peer)
            && state.addr.as_ref() != Some(&from)
        {
            tracing::debug!(peer = %peer, ?from, "WireGuard: peer endpoint");
            state.addr = Some(from.clone());
        }
        self.dispatch(outputs, Some(from));
    }

    fn network_changed(&mut self, now: Instant) {
        self.transport.network_changed(&self.events);
        self.resolve_names();
        let outputs = self.device.rehandshake(now);
        self.dispatch(outputs, None);
    }

    /// When the timers next have something to do: the device's, and
    /// opening the sockets again while they are closed. `None` while idle.
    fn next_deadline(&mut self, now: Instant) -> Option<Instant> {
        let retry = if self.transport.is_closed() {
            Some(*self.retry_at.get_or_insert(now + RECHECK))
        } else {
            self.retry_at = None;
            None
        };
        [self.device.next_deadline(now), retry]
            .into_iter()
            .flatten()
            .min()
    }

    /// Runs the timers.
    fn on_timer(&mut self, now: Instant) {
        self.timer_runs.fetch_add(1, Ordering::Relaxed);
        if self.retry_at.is_some_and(|at| now >= at) {
            self.retry_at = None;
            let sender = self.events.clone();
            self.transport.retry_closed(&sender);
        }
        let outputs = self.device.tick(now);
        self.dispatch(outputs, None);
    }

    /// Binds the sockets again when ones bound now would leave differently
    /// (see `DirectUdp::generation`); looks at most every [`RECHECK`].
    fn check_stale(&mut self, now: Instant) {
        if now.duration_since(self.checked_at) < RECHECK {
            return;
        }
        self.checked_at = now;
        if self.transport.stale() {
            self.network_changed(now);
        }
    }

    /// Publishes the report now.
    fn publish(&mut self, now: Instant) {
        let mut peers: Vec<_> = self.device.stats().map(|(k, s)| (*k, *s)).collect();
        peers.sort_by_key(|(key, _)| *key);
        let report = Report {
            listen_port: self.transport.local_port(),
            peers,
        };
        *self.report.lock().unwrap_or_else(|e| e.into_inner()) = report;
        self.reported_at = Some(now);
        self.report_due = None;
    }

    /// Notes that the report may be stale: publishes it now, or once
    /// [`REPORT_EVERY`] has passed since the last time.
    fn mark(&mut self, now: Instant) {
        match self.reported_at {
            Some(at) if now.duration_since(at) < REPORT_EVERY => {
                self.report_due.get_or_insert(at + REPORT_EVERY);
            }
            _ => self.publish(now),
        }
    }

    /// Hands received packets to the bridge, which wakes once for all of
    /// them. What a full queue does not take stays and holds reading back.
    fn deliver(&mut self) {
        while let Some(packet) = self.arrived.pop_front() {
            match self.inbound.try_send(packet) {
                Ok(()) => {}
                Err(mpsc::error::TrySendError::Full(packet)) => {
                    self.arrived.push_front(packet);
                    return;
                }
                Err(mpsc::error::TrySendError::Closed(_)) => {
                    self.arrived.clear();
                    return;
                }
            }
        }
    }
}

/// Runs the device until the bridge or the runtime goes away. It sleeps
/// until the device's next deadline, not on a fixed beat: an idle endpoint
/// (no handshake under way, no keep-alive owed) does not wake at all.
async fn data_loop(
    mut plane: Plane,
    mut outbound: mpsc::Receiver<Vec<u8>>,
    mut events: mpsc::Receiver<Event>,
    mut control: mpsc::Receiver<Control>,
) {
    let timer = tokio::time::sleep(Duration::ZERO);
    tokio::pin!(timer);
    let mut armed: Option<Instant> = None;
    let mut next_error_rebind = now();
    let mut arrivals = Vec::with_capacity(INBOUND_BATCH);
    plane.publish(now());
    loop {
        // Whatever happened last may have moved the deadline.
        let deadline = plane.next_deadline(now());
        if deadline != armed {
            if let Some(at) = deadline {
                timer.as_mut().reset(tokio::time::Instant::from_std(at));
            }
            armed = deadline;
        }
        let mut wait = plane.transport.wait();
        let failed = plane.transport.failure_signal();
        let full = (!plane.arrived.is_empty()).then(|| plane.inbound.clone());
        let taking = wait.is_none();
        let report_due = plane.report_due;
        let mut changed = true;
        tokio::select! {
            () = async {
                failed.as_ref().expect("guarded").cancelled().await;
                tokio::time::sleep_until(next_error_rebind.into()).await;
            }, if failed.is_some() => {
                plane.transport.report_failure();
                next_error_rebind = now() + Duration::from_secs(5);
                plane.network_changed(now());
            }
            packet = outbound.recv(), if taking => {
                let Some(packet) = packet else { return };
                let now = now();
                plane.send_packet(packet, now);
                for _ in 1..OUTBOUND_BATCH {
                    if plane.transport.blocked() {
                        break;
                    }
                    match outbound.try_recv() {
                        Ok(packet) => plane.send_packet(packet, now),
                        Err(_) => break,
                    }
                    if plane.transport.queued() >= OUTBOUND_BATCH {
                        plane.transport.flush(true);
                    }
                }
            }
            result = async { wait.as_mut().expect("guarded").ready().await }, if wait.is_some() => {
                plane.transport.resumed(result);
            }
            room = async { full.as_ref().expect("guarded").reserve().await.map(drop) }, if full.is_some() => {
                if room.is_err() {
                    return;
                }
            }
            taken = events.recv_many(&mut arrivals, INBOUND_BATCH), if full.is_none() => {
                if taken == 0 {
                    return;
                }
                let now = now();
                for event in arrivals.drain(..) {
                    match event {
                        Event::Datagram(datagram) => {
                            plane.on_datagram(datagram.from, datagram.data, now);
                        }
                        other => {
                            let sender = plane.events.clone();
                            plane.transport.on_detour(other, &sender);
                        }
                    }
                }
            }
            message = control.recv() => {
                let Some(message) = message else { return };
                match message {
                    Control::NetworkChanged => plane.network_changed(now()),
                    Control::ResolveNames(strategy) => {
                        plane.strategy = strategy;
                        plane.resolve_names();
                    }
                    Control::Resolved(epoch, key, addr) => {
                        if epoch == plane.lookup_epoch && let Some(peer) = plane.peers.get_mut(&key) {
                            peer.addr = Some(Target::Socket(addr));
                        }
                    }
                    Control::Peers(peers) => plane.set_peers(&peers),
                }
            }
            () = &mut timer, if armed.is_some() => {
                armed = None;
                plane.check_stale(now());
                plane.on_timer(now());
            }
            () = async {
                tokio::time::sleep_until(report_due.expect("guarded").into()).await;
            }, if report_due.is_some() => {
                plane.publish(now());
                changed = false;
            }
        }
        plane.deliver();
        plane.check_stale(now());
        if plane.transport.flush(!outbound.is_empty()) {
            rivulet_transport::batch_udp::make_way().await;
        }
        if changed {
            plane.mark(now());
        }
    }
}

/// What a reload must keep for the endpoint to carry on as it is.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Identity {
    private_key: [u8; 32],
    address: Vec<ipnet::IpNet>,
    mtu: usize,
    listen_port: u16,
    udp_timeout: Duration,
    detoured: bool,
}

/// The stack, the device and the tasks between them; reloads that keep the
/// [`Identity`] keep it.
pub(crate) struct Runtime {
    identity: Identity,
    locals: Vec<IpAddr>,
    handle: StackHandle,
    control: mpsc::Sender<Control>,
    sink: Arc<SinkSlot>,
    runs: AtomicU64,
    direct: Arc<RwLock<Arc<dyn Dialer>>>,
    tasks: Vec<JoinHandle<()>>,
    stack: Mutex<Option<Stack<ChannelQueue>>>,
    report: Arc<Mutex<Report>>,
}

impl fmt::Debug for Runtime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Runtime")
            .field("locals", &self.locals)
            .finish_non_exhaustive()
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Runtime {
    fn stop(&self) {
        for task in &self.tasks {
            task.abort();
        }
        drop(self.stack.lock().unwrap_or_else(|e| e.into_inner()).take());
    }

    fn direct(&self) -> Arc<dyn Dialer> {
        self.direct
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

/// How the endpoint reaches its peers.
pub(crate) enum Way {
    /// The engine's direct UDP sockets.
    Direct(Arc<dyn DirectUdp>),
    /// A datagram session through the detour.
    Detour(Arc<dyn Dialer>),
}

/// Everything a new runtime needs from the build.
pub(crate) struct Start<'a> {
    pub(crate) settings: &'a Settings,
    pub(crate) tag: Tag,
    pub(crate) way: Way,
    pub(crate) observer: Option<Arc<dyn DirectUdp>>,
    pub(crate) direct: Arc<dyn Dialer>,
    pub(crate) peer_resolver: Arc<dyn Resolver>,
    pub(crate) resolver: Arc<dyn Resolver>,
    pub(crate) strategy: ResolveStrategy,
    pub(crate) pool: BufPool,
}

impl Runtime {
    pub(crate) fn start(start: Start<'_>) -> std::io::Result<Arc<Self>> {
        let Start {
            settings: s,
            tag,
            way,
            direct,
            peer_resolver: resolver,
            strategy,
            pool,
            ..
        } = start;
        let identity = Identity {
            private_key: s.private_key,
            address: s.address.clone(),
            mtu: s.mtu,
            listen_port: s.listen_port,
            udp_timeout: s.udp_timeout,
            detoured: matches!(way, Way::Detour(_)),
        };
        let locals = s.locals();
        let (queue, port) = channel::pair(bridge::channel_config(s.mtu))?;
        let (offers, offers_rx) = mpsc::channel(OFFERS);
        // Offers beyond the queue are dropped, which refuses them.
        let stack = Stack::spawn(
            queue,
            move |offer: Offer| drop(offers.try_send(offer)),
            StackConfig::default()
                .with_pool(pool.clone())
                .with_udp(UdpConfig::default().with_idle_timeout(s.udp_timeout)),
        )?;
        let handle = stack.handle();
        let (to_device, outbound) = mpsc::channel(CHANNEL);
        let (to_bridge, from_device) = mpsc::channel(CHANNEL);
        let (events_tx, events) = mpsc::channel(CHANNEL);
        let (control_tx, control) = mpsc::channel(64);
        let report = Arc::<Mutex<Report>>::default();
        let transport = match way {
            Way::Direct(binder) => Transport::direct(binder, s.listen_port, &events_tx),
            Way::Detour(dialer) => Transport::detour(dialer, tag.clone(), pool.clone(), &events_tx),
        };
        let mut plane = Plane {
            observer: start.observer,
            lookup_epoch: 0,
            device: Device::new(s.private_key()),
            peers: HashMap::new(),
            transport,
            events: events_tx,
            control: control_tx.clone(),
            resolver,
            strategy,
            inbound: to_bridge,
            arrived: VecDeque::new(),
            retry_at: None,
            checked_at: now(),
            timer_runs: Arc::default(),
            report: report.clone(),
            reported_at: None,
            report_due: None,
        };
        plane.set_peers(&s.peers);
        let sink = Arc::new(SinkSlot::default());
        let direct = Arc::new(RwLock::new(direct));
        let hooks = EndpointHooks {
            locals: locals.clone(),
        };
        let bridge_pool = pool.clone();
        let local_set = locals.clone();
        let tasks = vec![
            tokio::spawn(data_loop(plane, outbound, events, control)),
            tokio::spawn(async move {
                bridge::run(port, from_device, to_device, &hooks, bridge_pool).await;
            }),
            tokio::spawn(inbound::admit(
                offers_rx,
                tag,
                sink.clone(),
                Arc::new(move |ip| local_set.contains(&ip)),
                direct.clone(),
                None,
            )),
        ];
        Ok(Arc::new(Self {
            identity,
            locals,
            handle,
            control: control_tx,
            sink,
            runs: AtomicU64::new(0),
            direct,
            tasks,
            stack: Mutex::new(Some(stack)),
            report,
        }))
    }

    /// Takes the settings of a reload that kept the endpoint.
    fn apply(&self, settings: &Settings, direct: Arc<dyn Dialer>) {
        *self.direct.write().unwrap_or_else(|e| e.into_inner()) = direct;
        let _ = self
            .control
            .try_send(Control::Peers(settings.peers.clone()));
    }
}

struct PeerRoutes {
    tag: Tag,
    fields: Vec<(Vec<ipnet::IpNet>, Option<String>)>,
}
impl PeerRoutes {
    fn field(&self, target: &Target) -> Option<&str> {
        match target {
            Target::Domain(..) if self.fields.len() == 1 => self.fields[0].1.as_deref(),
            Target::Domain(..) => None,
            Target::Socket(addr) => self
                .fields
                .iter()
                .filter_map(|(nets, field)| {
                    let prefix = nets
                        .iter()
                        .filter(|net| net.contains(&addr.ip()))
                        .map(ipnet::IpNet::prefix_len)
                        .max()?;
                    Some((prefix, field))
                })
                .max_by_key(|(prefix, _)| *prefix)
                .and_then(|(_, field)| field.as_deref()),
        }
    }
    fn observe(
        &self,
        ip: IpAddr,
        observer: Option<&std::sync::Weak<dyn rivulet_core::flow::DialObserver>>,
    ) {
        if !self.fields.is_empty()
            && let Some(observer) = observer.and_then(std::sync::Weak::upgrade)
            && let Some(field) = self.field(&Target::Socket(SocketAddr::new(ip, 0)))
        {
            observer.server_address(
                rivulet_core::component::ComponentKind::Endpoint,
                &self.tag,
                field,
            );
        }
    }
}
/// One instance of the endpoint; instances built by reloads share the
/// [`Runtime`].
pub(crate) struct WireGuardEndpoint {
    runtime: Arc<Runtime>,
    names_started: tokio::sync::OnceCell<()>,
    peer_routes: Arc<PeerRoutes>,
    resolver: Arc<dyn Resolver>,
    strategy: ResolveStrategy,
    capabilities: Capabilities,
}

impl fmt::Debug for WireGuardEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WireGuardEndpoint")
            .field("runtime", &self.runtime)
            .finish_non_exhaustive()
    }
}

/// Clears the sink a `run` installed when its future is dropped, unless a
/// later `run` replaced it.
struct SinkGuard {
    runtime: Arc<Runtime>,
    run: u64,
}

impl Drop for SinkGuard {
    fn drop(&mut self) {
        let mut slot = self.runtime.sink.lock().unwrap_or_else(|e| e.into_inner());
        if slot.as_ref().is_some_and(|(run, _)| *run == self.run) {
            *slot = None;
        }
    }
}

impl WireGuardEndpoint {
    /// The endpoint for `settings`: the inherited runtime when the reload
    /// kept what matters, a new one otherwise.
    pub(crate) fn build(
        start: Start<'_>,
        inherited: Option<Handoff>,
    ) -> std::io::Result<Arc<Self>> {
        let (resolver, strategy) = (start.resolver.clone(), start.strategy);
        let wanted = Identity {
            private_key: start.settings.private_key,
            address: start.settings.address.clone(),
            mtu: start.settings.mtu,
            listen_port: start.settings.listen_port,
            udp_timeout: start.settings.udp_timeout,
            detoured: matches!(start.way, Way::Detour(_)),
        };
        let peer_fields = if start
            .settings
            .peers
            .iter()
            .any(|p| matches!(p.endpoint, Some((PeerAddress::Name(_), _))))
        {
            start
                .settings
                .peers
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let field = matches!(p.endpoint, Some((PeerAddress::Name(_), _)))
                        .then(|| format!("peers/{i}/address"));
                    (p.allowed_ips.clone(), field)
                })
                .collect()
        } else {
            Vec::new()
        };
        let peer_routes = Arc::new(PeerRoutes {
            tag: start.tag.clone(),
            fields: peer_fields,
        });
        let inherited = inherited
            .and_then(|h| h.downcast::<Runtime>().ok())
            .filter(|r| r.identity == wanted && !wanted.detoured);
        let runtime = match inherited {
            Some(runtime) => {
                runtime.apply(start.settings, start.direct.clone());
                runtime
            }
            None => Runtime::start(start)?,
        };
        Ok(Arc::new(Self {
            runtime,
            names_started: Default::default(),
            peer_routes,
            resolver,
            strategy,
            capabilities: Capabilities {
                tcp: true,
                udp: UdpSupport::Native,
                multiplexed: false,
                requires_privilege: false,
            },
        }))
    }

    // Construction precedes publication of the new DNS snapshot. Start peer
    // lookups on activation or the first dial, whichever comes first.
    async fn start_names(&self) {
        if !self.runtime.identity.detoured && !self.peer_routes.fields.is_empty() {
            self.names_started
                .get_or_init(|| async {
                    let _ = self
                        .runtime
                        .control
                        .send(Control::ResolveNames(self.strategy))
                        .await;
                })
                .await;
        }
    }

    async fn addresses(
        &self,
        ctx: &FlowContext,
        target: &Target,
    ) -> Result<(Vec<IpAddr>, u16), FlowError> {
        match target {
            Target::Socket(addr) => Ok((vec![addr.ip()], addr.port())),
            Target::Domain(name, port) => Ok((
                self.resolver
                    .resolve_traced(name, self.strategy, ctx.lookup_trace())
                    .await?,
                *port,
            )),
        }
    }

    async fn dial(&self, ctx: &FlowContext, target: &Target) -> Result<Duplex, FlowError> {
        self.start_names().await;
        if ctx.to_self {
            // From a peer to this endpoint (see `inbound`): to loopback.
            return self.runtime.direct().connect(ctx, target).await;
        }
        let locals = &self.runtime.locals;
        let (addresses, port) = self.addresses(ctx, target).await?;
        let dialer = self.runtime.handle.dialer(locals);
        // Addresses of a family the endpoint has, IPv4 first.
        let mut candidates: Vec<IpAddr> = addresses
            .into_iter()
            .filter(|ip| locals.iter().any(|l| l.is_ipv4() == ip.is_ipv4()))
            .collect();
        candidates.sort_by_key(|ip| ip.is_ipv6());
        let mut last = None;
        for ip in candidates {
            self.peer_routes.observe(ip, ctx.dial_observer.as_ref());
            match dialer
                .connect(ctx, &Target::Socket(SocketAddr::new(ip, port)))
                .await
            {
                Ok(stream) => {
                    ctx.remote(SocketAddr::new(ip, port));
                    return Ok(stream);
                }
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| {
            FlowError::new(
                FlowErrorKind::Unsupported,
                "no address of a family the endpoint has",
            )
        }))
    }

    async fn datagrams(&self, ctx: &FlowContext) -> Result<DatagramSession, FlowError> {
        self.start_names().await;
        if ctx.to_self {
            return self.runtime.direct().open_datagrams(ctx).await;
        }
        let locals = self.runtime.locals.clone();
        let session = self
            .runtime
            .handle
            .dialer(&locals)
            .open_datagrams(ctx)
            .await?;
        let (resolver, strategy) = (self.resolver.clone(), self.strategy);
        let routes = self.peer_routes.clone();
        let observer = ctx.dial_observer.clone();
        let trace = ctx.lookup_trace();
        let resolve: Resolve = Arc::new(move |name: DomainName| {
            let trace = trace.clone();
            let (resolver, locals, routes, observer) = (
                resolver.clone(),
                locals.clone(),
                routes.clone(),
                observer.clone(),
            );
            Box::pin(async move {
                let ip = resolver
                    .resolve_traced(&name, strategy, trace)
                    .await?
                    .into_iter()
                    .find(|ip| locals.iter().any(|l| l.is_ipv4() == ip.is_ipv4()))
                    .ok_or_else(|| {
                        FlowError::new(
                            FlowErrorKind::Unsupported,
                            "no address of a family the endpoint has",
                        )
                    })?;
                routes.observe(ip, observer.as_ref());
                Ok(ip)
            })
        });
        Ok(DatagramSession {
            recv: session.recv,
            send: Box::pin(ResolvingSend::new(session.send, resolve)),
        })
    }
}

impl Dialer for WireGuardEndpoint {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }
    fn connect<'a>(
        &'a self,
        ctx: &'a FlowContext,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(self.dial(ctx, target))
    }
    fn open_datagrams<'a>(
        &'a self,
        ctx: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(self.datagrams(ctx))
    }
    fn network_changed(&self) {
        let _ = self.runtime.control.try_send(Control::NetworkChanged);
    }
    /// Pings go to the peers from the endpoint's addresses.
    fn carries_icmp(&self) -> bool {
        true
    }
}

impl Inbound for WireGuardEndpoint {
    fn run(&self, sink: Arc<dyn FlowSink>) -> BoxFuture<'_, Result<(), FlowError>> {
        let runtime = self.runtime.clone();
        let run = runtime.runs.fetch_add(1, Ordering::Relaxed) + 1;
        *runtime.sink.lock().unwrap_or_else(|e| e.into_inner()) = Some((run, sink));
        let guard = SinkGuard { runtime, run };
        Box::pin(async move {
            let _guard = guard;
            self.start_names().await;
            std::future::pending().await
        })
    }
    fn handoff(&self) -> Option<Handoff> {
        Some(self.runtime.clone())
    }
    fn stop_listening(&self) {
        self.runtime.stop();
    }
}

impl Endpoint for WireGuardEndpoint {
    fn server_field(&self, target: &Target) -> Option<String> {
        self.peer_routes.field(target).map(str::to_owned)
    }
    fn status(&self) -> Option<serde_json::Value> {
        let report = self
            .runtime
            .report
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        Some(report.to_json(SystemTime::now()))
    }
    fn dns_changed(&self) {
        if self.names_started.initialized() {
            let _ = self
                .runtime
                .control
                .try_send(Control::ResolveNames(self.strategy));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{Peer, PeerAddress};
    use rivulet_core::datagram::{Datagram, RecvDatagrams, SendDatagrams};
    use rivulet_wireguard::PrivateKey;
    use std::{
        io,
        net::Ipv4Addr,
        pin::Pin,
        task::{Context, Poll},
    };

    const PEER: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)), 51820);

    struct Recv(mpsc::UnboundedReceiver<Datagram>);
    impl RecvDatagrams for Recv {
        fn poll_recv(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<io::Result<Option<Datagram>>> {
            self.get_mut().0.poll_recv(cx).map(Ok)
        }
    }

    struct Send(mpsc::UnboundedSender<(Instant, Vec<u8>)>);
    impl SendDatagrams for Send {
        fn headroom(&self) -> usize {
            0
        }
        fn tailroom(&self) -> usize {
            0
        }
        fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn start_send(self: Pin<&mut Self>, packet: Datagram) -> io::Result<()> {
            let _ = self.0.send((now(), packet.payload.as_slice().to_vec()));
            Ok(())
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    /// A detour whose one datagram session lives in memory, so paused time
    /// decides everything.
    struct Detour {
        session: Mutex<Option<DatagramSession>>,
        capabilities: Capabilities,
    }
    impl Dialer for Detour {
        fn capabilities(&self) -> &Capabilities {
            &self.capabilities
        }
        fn connect<'a>(
            &'a self,
            _: &'a FlowContext,
            _: &'a Target,
        ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
            Box::pin(async { Err(FlowError::new(FlowErrorKind::Unsupported, "no streams")) })
        }
        fn open_datagrams<'a>(
            &'a self,
            _: &'a FlowContext,
        ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
            let session = self.session.lock().unwrap().take();
            Box::pin(
                async move { session.ok_or_else(|| FlowError::new(FlowErrorKind::Io, "used up")) },
            )
        }
    }

    struct NoResolver;
    impl Resolver for NoResolver {
        fn resolve<'a>(
            &'a self,
            _: &'a DomainName,
            _: ResolveStrategy,
        ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
            Box::pin(async { Err(FlowError::new(FlowErrorKind::Dns, "no resolver")) })
        }
    }

    struct Harness {
        outbound: mpsc::Sender<Vec<u8>>,
        control: mpsc::Sender<Control>,
        /// Datagrams to the endpoint, as if from [`PEER`].
        to_endpoint: mpsc::UnboundedSender<Datagram>,
        /// Datagrams the endpoint sent, with when.
        sent: mpsc::UnboundedReceiver<(Instant, Vec<u8>)>,
        timer_runs: Arc<AtomicU64>,
        key: PrivateKey,
        report: Arc<Mutex<Report>>,
        inbound: mpsc::Receiver<Vec<u8>>,
    }

    /// Runs a data task with its initial peers and an in-memory detour.
    async fn start(initial_peers: &[Peer]) -> Harness {
        let (to_endpoint, recv) = mpsc::unbounded_channel();
        let (sent_tx, sent) = mpsc::unbounded_channel();
        let detour = Arc::new(Detour {
            session: Mutex::new(Some(DatagramSession {
                recv: Box::pin(Recv(recv)),
                send: Box::pin(Send(sent_tx)),
            })),
            capabilities: Capabilities {
                tcp: false,
                udp: UdpSupport::Native,
                multiplexed: false,
                requires_privilege: false,
            },
        });
        let (events_tx, events) = mpsc::channel(CHANNEL);
        let (control_tx, control) = mpsc::channel(64);
        let report = Arc::<Mutex<Report>>::default();
        let (outbound, outbound_rx) = mpsc::channel(CHANNEL);
        let (inbound, received) = mpsc::channel(CHANNEL);
        let key = PrivateKey::generate();
        let timer_runs = Arc::<AtomicU64>::default();
        let tag = Tag::new("wg").unwrap();
        let mut plane = Plane {
            observer: None,
            lookup_epoch: 0,
            device: Device::new(key.clone()),
            peers: HashMap::new(),
            transport: Transport::detour(detour, tag, BufPool::new(1 << 20), &events_tx),
            events: events_tx,
            control: control_tx.clone(),
            resolver: Arc::new(NoResolver),
            strategy: ResolveStrategy::PreferIpv4,
            inbound,
            arrived: VecDeque::new(),
            retry_at: None,
            checked_at: now(),
            timer_runs: timer_runs.clone(),
            report: report.clone(),
            reported_at: None,
            report_due: None,
        };
        plane.set_peers(initial_peers);
        tokio::spawn(data_loop(plane, outbound_rx, events, control));
        // Let the detour's session open.
        tokio::time::sleep(Duration::from_millis(1)).await;
        Harness {
            outbound,
            control: control_tx,
            to_endpoint,
            sent,
            timer_runs,
            key,
            report,
            inbound: received,
        }
    }

    fn peer(key: &PrivateKey, keepalive: Option<Duration>) -> Peer {
        Peer {
            endpoint: Some((PeerAddress::Ip(PEER.ip()), PEER.port())),
            public_key: PublicKey::of(key),
            preshared_key: None,
            allowed_ips: vec!["10.0.0.2/32".parse().unwrap()],
            persistent_keepalive: keepalive,
            reserved: [0; 3],
        }
    }

    /// Collects what the endpoint sends until `until`, answering it with
    /// `answer` when given.
    async fn collect(
        h: &mut Harness,
        until: Instant,
        mut answer: Option<&mut Device<PublicKey>>,
    ) -> Vec<(Instant, Vec<u8>)> {
        let pool = BufPool::new(1 << 20);
        let me = PublicKey::of(&h.key);
        let mut log = Vec::new();
        let end = tokio::time::sleep_until(tokio::time::Instant::from_std(until));
        tokio::pin!(end);
        loop {
            tokio::select! {
                Some((at, data)) = h.sent.recv() => {
                    if let Some(device) = answer.as_deref_mut() {
                        for output in device.receive(me, &data, at) {
                            if let Output::Datagram { data, .. } = output {
                                let mut payload = pool.allocate(0, data.len(), 0);
                                payload.append(&data);
                                let _ = h.to_endpoint.send(Datagram {
                                    peer: Target::Socket(PEER),
                                    payload,
                                });
                            }
                        }
                    }
                    log.push((at, data));
                }
                () = &mut end => return log,
            }
        }
    }

    fn ipv4_packet(src: [u8; 4], dst: [u8; 4]) -> Vec<u8> {
        let mut packet = vec![0x45, 0, 0, 20, 0, 0, 0, 0, 64, 17, 0, 0];
        packet.extend_from_slice(&src);
        packet.extend_from_slice(&dst);
        packet
    }

    #[tokio::test(start_paused = true)]
    async fn an_idle_endpoint_does_not_wake() {
        let mut h = start(&[]).await;
        let other = PrivateKey::generate();
        h.control
            .send(Control::Peers(vec![peer(&other, None)]))
            .await
            .unwrap();
        let log = collect(&mut h, now() + Duration::from_secs(3600), None).await;
        assert!(log.is_empty());
        assert_eq!(h.timer_runs.load(Ordering::Relaxed), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_stack_that_does_not_read_loses_nothing_and_gets_it_in_order() {
        let other = PrivateKey::generate();
        let mut h = start(&[peer(&other, None)]).await;
        let mut device = Device::new(other);
        let me = PublicKey::of(&h.key);
        device.set_peers([PeerConfig::new(me, vec!["10.0.0.1/32".parse().unwrap()])]);
        h.outbound
            .send(ipv4_packet([10, 0, 0, 1], [10, 0, 0, 2]))
            .await
            .unwrap();
        collect(&mut h, now() + Duration::from_secs(1), Some(&mut device)).await;
        // More than every queue on the way holds together.
        let pool = BufPool::new(1 << 20);
        let sent: Vec<Vec<u8>> = (0..4 * CHANNEL as u16)
            .map(|id| {
                let mut packet = ipv4_packet([10, 0, 0, 2], [10, 0, 0, 1]);
                packet[4..6].copy_from_slice(&id.to_be_bytes());
                packet
            })
            .collect();
        for packet in &sent {
            for output in device.send(packet, now()).unwrap() {
                let Output::Datagram { data, .. } = output else {
                    panic!("a session is up");
                };
                let mut payload = pool.allocate(0, data.len(), 0);
                payload.append(&data);
                let _ = h.to_endpoint.send(Datagram {
                    peer: Target::Socket(PEER),
                    payload,
                });
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(h.inbound.len(), CHANNEL, "the queue to the stack is full");
        for (id, packet) in sent.iter().enumerate() {
            let got = tokio::time::timeout(Duration::from_secs(1), h.inbound.recv()).await;
            assert_eq!(got.unwrap().as_ref(), Some(packet), "packet {id}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn unanswered_handshakes_are_retransmitted_on_time() {
        let other = PrivateKey::generate();
        // Register the peer before queuing traffic on another channel.
        let mut h = start(&[peer(&other, None)]).await;
        let start = now();
        h.outbound
            .send(ipv4_packet([10, 0, 0, 1], [10, 0, 0, 2]))
            .await
            .unwrap();
        let log = collect(&mut h, start + Duration::from_secs(300), None).await;
        let offsets: Vec<u64> = log
            .iter()
            .filter(|(_, data)| rivulet_wireguard::is_initiation(data))
            .map(|(at, _)| (*at - start).as_secs())
            .collect();
        // Every five seconds until the handshake gives up after 90.
        assert_eq!(offsets, (0..90).step_by(5).collect::<Vec<u64>>());
        let runs = h.timer_runs.load(Ordering::Relaxed);
        // One run per retransmission, one to give up.
        assert_eq!(runs, 18);
    }

    #[tokio::test(start_paused = true)]
    async fn persistent_keepalives_go_out_on_time() {
        let mut h = start(&[]).await;
        let other = PrivateKey::generate();
        let mut device = Device::new(other.clone());
        device.set_peers([PeerConfig::new(
            PublicKey::of(&h.key),
            vec!["10.0.0.1/32".parse().unwrap()],
        )]);
        let interval = Duration::from_secs(25);
        h.control
            .send(Control::Peers(vec![peer(&other, Some(interval))]))
            .await
            .unwrap();
        let start = now();
        let until = start + Duration::from_secs(110);
        let log = collect(&mut h, until, Some(&mut device)).await;
        // The handshake at once, then a keep-alive confirming it and one
        // every interval.
        assert!(rivulet_wireguard::is_initiation(&log[0].1));
        assert_eq!(log[0].0, start);
        let keepalives: Vec<Instant> = log
            .iter()
            .filter(|(_, data)| data.len() == 32)
            .map(|(at, _)| *at)
            .collect();
        assert_eq!(keepalives.len(), 5, "{log:?}");
        for pair in keepalives.windows(2) {
            assert_eq!(pair[1] - pair[0], interval);
        }
        let runs = h.timer_runs.load(Ordering::Relaxed);
        // One run for the handshake, one per later keep-alive.
        assert_eq!(runs, 5);
    }

    #[tokio::test(start_paused = true)]
    async fn the_report_follows_the_handshake() {
        let mut h = start(&[]).await;
        let other = PrivateKey::generate();
        let mut device = Device::new(other.clone());
        device.set_peers([PeerConfig::new(
            PublicKey::of(&h.key),
            vec!["10.0.0.1/32".parse().unwrap()],
        )]);
        h.control
            .send(Control::Peers(vec![peer(
                &other,
                Some(Duration::from_secs(25)),
            )]))
            .await
            .unwrap();
        // Long enough for the handshake and the report's next publication,
        // short of the first keep-alive.
        let log = collect(&mut h, now() + Duration::from_secs(3), Some(&mut device)).await;
        assert!(!log.is_empty());
        let status = h.report.lock().unwrap().to_json(SystemTime::now());
        let peers = status["peers"].as_array().unwrap();
        assert_eq!(peers.len(), 1);
        let item = &peers[0];
        assert_eq!(item["public_key"], PublicKey::of(&other).to_string());
        assert!(item["rx_bytes"].as_u64().unwrap() > 0, "{status}");
        assert!(item["tx_bytes"].as_u64().unwrap() > 0, "{status}");
        assert!(item["last_handshake_ms"].as_u64().is_some(), "{status}");
        assert_eq!(item["online"], true);
        // Through a detour, no port of its own.
        assert!(status.get("listen_port").is_none());
        // The shape `state.get` documents.
        let typed: Vec<rivulet_control::types::EndpointPeer> =
            serde_json::from_value(status["peers"].clone()).unwrap();
        assert!(typed[0].online);
    }

    #[test]
    fn peers_are_online_within_the_session_lifetime() {
        let wall = SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        let stats = |ago: Option<u64>| PeerStats {
            last_handshake: ago.map(|s| wall - Duration::from_secs(s)),
            ..PeerStats::default()
        };
        let report = Report {
            listen_port: Some(51820),
            peers: vec![
                (PublicKey([1; 32]), stats(Some(179))),
                (PublicKey([2; 32]), stats(Some(180))),
                (PublicKey([3; 32]), stats(None)),
            ],
        };
        let status = report.to_json(wall);
        assert_eq!(status["listen_port"], 51820);
        let online: Vec<bool> = status["peers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["online"].as_bool().unwrap())
            .collect();
        assert_eq!(online, [true, false, false]);
        assert_eq!(
            status["peers"][0]["last_handshake_ms"],
            1_800_000_000_000u64 - 179_000
        );
        assert!(status["peers"][2].get("last_handshake_ms").is_none());
    }
}
