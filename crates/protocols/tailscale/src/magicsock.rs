//! The path layer: direct UDP sockets, STUN, disco and the choice between
//! direct UDP and DERP for each peer, after Go's `magicsock`.
//!
//! The sockets (one per address family) never go through the endpoint's
//! detour: they come from the engine's [`DirectUdp`], which binds them to the
//! real interface while a TUN inbound routes traffic and registers them
//! against loops. WireGuard, disco and STUN share them. A reader task per
//! socket hands STUN responses to the waiting probe and everything else to
//! the data task.
//!
//! [`Magic`] is the data task's state for all of this; it never touches
//! DERP itself but returns what to send there. Every 20 to 26 seconds while
//! any peer is active (and whenever the sockets are rebound) a netcheck
//! sends STUN requests to the DERP map's STUN servers; the mapped addresses
//! and the local address become this node's endpoints, which go to the
//! control server and, in call-me-maybe messages, to peers. Alongside, the
//! port mapper ([`crate::portmap`]) asks the router for a mapping of the
//! IPv4 socket; its external address comes first among the endpoints.
use crate::{
    disco::{self, Message, derp_magic},
    key::{DiscoPublic, NodePublic, PrivateKey},
    path::{Action, PeerPath, Route},
    portmap::PortMapper,
    stun,
    tailcfg::{self, DerpMap, EndpointType, RegionId},
};
use futures_util::{StreamExt as _, stream::FuturesUnordered};
use rivulet_core::{cancel::CancellationToken, component::DirectUdp};
use rivulet_tls::crypto::{NaclBox, random, random_u64};
use rivulet_transport::batch_udp::{self, BatchUdp};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};
use tokio::{
    sync::mpsc,
    sync::oneshot,
    task::JoinHandle,
    time::{sleep, timeout},
};

/// STUN's port when a DERP server does not name one.
const STUN_PORT: u16 = 3478;
/// Netchecks repeat after a random time in this range, as Go's
/// `periodicReSTUN` does.
const RESTUN: (Duration, Duration) = (Duration::from_secs(20), Duration::from_secs(26));
/// Endpoints older than this are refreshed before a call-me-maybe carries
/// them; Go's `endpointsFreshEnoughDuration`.
const ENDPOINTS_FRESH: Duration = Duration::from_secs(27);
/// How long one STUN probe waits in all.
const STUN_TIMEOUT: Duration = Duration::from_secs(3);
/// When the requests of one STUN probe are sent, until one is answered.
const STUN_ATTEMPTS: [Duration; 3] = [
    Duration::ZERO,
    Duration::from_millis(500),
    Duration::from_millis(1500),
];
/// A full netcheck probes every region; the others only the fastest few.
const FULL_NETCHECK: Duration = Duration::from_secs(300);
const FASTEST_REGIONS: usize = 3;
/// How long a mapped address counts after STUN last found it, as in Go's
/// `endpointTracker`: which one the nearest server sees may alternate.
const MAPPED_AGE: Duration = Duration::from_secs(5 * 60);
/// How soon to try again when the sockets did not open.
const OPEN_RETRY: Duration = Duration::from_secs(1);
/// Minimum interval between attempts to replace defunct sockets.
const ERROR_REBIND_INTERVAL: Duration = Duration::from_secs(5);
/// How often a peer in use without a direct path is pinged over DERP, for
/// its latency.
const RELAY_PROBE_EVERY: Duration = Duration::from_secs(5);
/// How long a disco ping of [`Magic::ping`] waits for its pong.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
/// While a netcheck that is due runs, how often to look whether it ended
/// without a report (its report normally wakes the data task).
const NETCHECK_RECHECK: Duration = Duration::from_secs(1);

/// The answer to a disco ping of [`Magic::ping`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DiscoPong {
    pub(crate) latency: Duration,
    /// The direct address the pong came from; `None` over DERP.
    pub(crate) from: Option<SocketAddr>,
}

// Several candidate probes race to answer one CLI request.
type PingReply = Arc<Mutex<Option<oneshot::Sender<DiscoPong>>>>;

/// One CLI or relay-latency probe.
struct DiscoProbe {
    peer: NodePublic,
    at: Instant,
    /// Who waits for the pong; `None` for a latency probe over DERP.
    reply: Option<PingReply>,
}

/// A datagram from a direct socket.
#[derive(Debug)]
pub(crate) struct UdpReceived {
    pub(crate) from: SocketAddr,
    pub(crate) data: Vec<u8>,
}

/// What a netcheck found.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct NetReport {
    /// This node's endpoints.
    pub(crate) endpoints: Vec<(SocketAddr, EndpointType)>,
    /// Whether different STUN servers saw different IPv4 mappings.
    pub(crate) mapping_varies: Option<bool>,
    pub(crate) working_udp: Option<bool>,
    pub(crate) working_ipv6: Option<bool>,
    /// STUN round trips in seconds, keyed `<region>-v4` and `<region>-v6`.
    pub(crate) latency: BTreeMap<String, f64>,
    /// Which port mapping services the router answered with; unknown
    /// without a router to ask.
    pub(crate) upnp: Option<bool>,
    pub(crate) pmp: Option<bool>,
    pub(crate) pcp: Option<bool>,
    /// The port mapping held, by protocol (`nat-pmp`, `pcp`, `upnp`), with
    /// its external address (among the endpoints too).
    pub(crate) port_map: Option<(&'static str, SocketAddr)>,
}

impl NetReport {
    /// The report's part of `NetInfo`.
    pub(crate) fn net_info(&self, preferred_derp: RegionId) -> tailcfg::NetInfo {
        tailcfg::NetInfo {
            mapping_varies_by_dest_ip: self.mapping_varies,
            working_ipv6: self.working_ipv6,
            working_udp: self.working_udp,
            preferred_derp,
            derp_latency: self.latency.clone(),
            have_port_map: self.port_map.is_some(),
            upnp: self.upnp,
            pmp: self.pmp,
            pcp: self.pcp,
        }
    }
}

type Waiters = Arc<Mutex<HashMap<stun::TxId, oneshot::Sender<SocketAddr>>>>;

fn unmap(addr: SocketAddr) -> SocketAddr {
    match addr {
        SocketAddr::V6(v6) => match v6.ip().to_ipv4_mapped() {
            Some(v4) => SocketAddr::new(IpAddr::V4(v4), v6.port()),
            None => addr,
        },
        v4 => v4,
    }
}

/// Socket buffer size asked for each way, as Tailscale's magicsock does.
const SOCKET_BUFFER: usize = 7 << 20;
/// Receive buffers per read; each holds the datagrams the system coalesced.
const READ_BUFFERS: usize = 4;

/// The direct sockets and their reader tasks. Sending goes straight to the
/// system without waiting (see [`Magic::flush_udp`]).
struct Sockets {
    failed: CancellationToken,
    /// Datagrams to send, and the sockets they leave through.
    out: batch_udp::Outbox,
    _guards: Vec<Box<dyn std::any::Any + Send + Sync>>,
    readers: Vec<JoinHandle<()>>,
}

impl Drop for Sockets {
    fn drop(&mut self) {
        for reader in &self.readers {
            reader.abort();
        }
    }
}

impl Sockets {
    fn open(
        binder: &dyn DirectUdp,
        port: u16,
        waiters: &Waiters,
        received: &mpsc::Sender<UdpReceived>,
    ) -> io::Result<Self> {
        let mut sockets = Self {
            failed: CancellationToken::new(),
            out: batch_udp::Outbox::default(),
            _guards: Vec::new(),
            readers: Vec::new(),
        };
        let mut pair = batch_udp::Sockets::default();
        for ipv6 in [false, true] {
            let bound = match binder.bind(ipv6, port) {
                Ok(Some(bound)) => bound,
                Ok(None) => continue,
                // No IPv6 is common; IPv4 alone is enough.
                Err(error) if ipv6 => {
                    tracing::debug!(%error, "no IPv6 socket for direct paths");
                    continue;
                }
                Err(error) => return Err(error),
            };
            let socket = Arc::new(BatchUdp::with_failure_signal(
                bound.socket,
                sockets.failed.clone(),
            )?);
            socket.allow_fragmentation();
            socket.set_buffer_sizes(SOCKET_BUFFER);
            if let Some(guard) = bound.guard {
                sockets._guards.push(guard);
            }
            sockets.readers.push(tokio::spawn(read(
                socket.clone(),
                waiters.clone(),
                received.clone(),
            )));
            if ipv6 {
                pair.v6 = Some(socket);
            } else {
                pair.v4 = Some(socket);
            }
        }
        if pair.v4.is_none() && pair.v6.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "no UDP socket could be opened",
            ));
        }
        sockets.out = batch_udp::Outbox::new(pair);
        Ok(sockets)
    }

    fn port(&self, ipv6: bool) -> Option<u16> {
        let pair = self.out.sockets();
        let socket = if ipv6 { &pair.v6 } else { &pair.v4 };
        socket.as_ref()?.local_addr().ok().map(|a| a.port())
    }
}

/// Reads one socket: STUN responses go to their probe, everything else to
/// the data task.
async fn read(socket: Arc<BatchUdp>, waiters: Waiters, received: mpsc::Sender<UdpReceived>) {
    // With receive offload each buffer may hold up to 64 coalesced
    // datagrams; without, one datagram per buffer.
    let size = if socket.gro_segments() > 1 {
        65_536
    } else {
        2048
    };
    let mut storage = vec![vec![0; size]; READ_BUFFERS.min(batch_udp::BATCH_SIZE)];
    let mut meta = [batch_udp::Received::default(); READ_BUFFERS];
    loop {
        let mut bufs: Vec<io::IoSliceMut<'_>> =
            storage.iter_mut().map(|b| io::IoSliceMut::new(b)).collect();
        let n = match socket.recv(&mut bufs, &mut meta).await {
            Ok(n) => n,
            Err(error) => {
                if batch_udp::socket_is_dead(&error) {
                    return;
                }
                // ICMP errors of earlier sends surface here on some systems.
                tracing::trace!(%error, "direct socket read failed");
                sleep(Duration::from_millis(10)).await;
                continue;
            }
        };
        drop(bufs);
        for (got, buf) in meta[..n].iter().zip(&storage) {
            for data in got.datagrams(buf) {
                if stun::is_stun(data) {
                    if let Some((tx, mapped)) = stun::parse_response(data) {
                        let waiter = waiters
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .remove(&tx);
                        if let Some(waiter) = waiter {
                            let _ = waiter.send(unmap(mapped));
                        }
                    }
                    continue;
                }
                let datagram = UdpReceived {
                    from: unmap(got.from),
                    data: data.to_vec(),
                };
                if received.send(datagram).await.is_err() {
                    return;
                }
            }
        }
    }
}

/// The STUN servers of a region: the first server with an address of each
/// family and STUN enabled.
fn stun_servers(region: &tailcfg::DerpRegion) -> (Option<SocketAddr>, Option<SocketAddr>) {
    let mut v4 = None;
    let mut v6 = None;
    for server in &region.nodes {
        let port = match server.stun_port {
            0 => STUN_PORT,
            p if p < 0 => continue,
            p => u16::try_from(p).unwrap_or(STUN_PORT),
        };
        if v4.is_none()
            && let Ok(IpAddr::V4(ip)) = server.ipv4.parse::<IpAddr>()
        {
            v4 = Some(SocketAddr::new(IpAddr::V4(ip), port));
        }
        if v6.is_none()
            && let Ok(IpAddr::V6(ip)) = server.ipv6.parse::<IpAddr>()
        {
            v6 = Some(SocketAddr::new(IpAddr::V6(ip), port));
        }
    }
    (v4, v6)
}

/// Asks `server` for the mapped address and the round trip, resending until
/// an answer comes. Every request is a transaction of its own: an answer that
/// takes longer than the first resend must not count from the resend, which
/// made far regions look like the closest.
async fn probe(
    socket: Arc<BatchUdp>,
    server: SocketAddr,
    waiters: Waiters,
) -> Option<(SocketAddr, Duration)> {
    let attempts = STUN_ATTEMPTS.map(|delay| {
        let mut tx: stun::TxId = [0; 12];
        random(&mut tx);
        (tx, delay)
    });
    let mut answers: FuturesUnordered<_> = attempts
        .iter()
        .map(|(tx, delay)| {
            let (socket, waiters) = (&socket, &waiters);
            async move {
                sleep(*delay).await;
                let (sender, answer) = oneshot::channel();
                waiters
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(*tx, sender);
                let request = stun::request(tx);
                let sent = Instant::now();
                if let Err(error) = socket.send(server, &request, request.len()).await {
                    tracing::trace!(%server, %error, "STUN request not sent");
                }
                answer.await.ok().map(|mapped| (mapped, sent.elapsed()))
            }
        })
        .collect();
    let first = async {
        while let Some(answer) = answers.next().await {
            if answer.is_some() {
                return answer;
            }
        }
        None
    };
    let result = timeout(STUN_TIMEOUT, first).await.ok().flatten();
    let mut waiters = waiters.lock().unwrap_or_else(PoisonError::into_inner);
    for (tx, _) in &attempts {
        waiters.remove(tx);
    }
    result
}

/// The local address a socket of `binder` uses towards `server`, from a
/// connected throwaway socket (the system picks the source address).
fn local_ip(binder: &dyn DirectUdp, server: SocketAddr) -> Option<IpAddr> {
    let bound = binder.bind(server.is_ipv6(), 0).ok()??;
    bound.socket.connect(server).ok()?;
    let ip = bound.socket.local_addr().ok()?.ip();
    (!ip.is_unspecified()).then_some(ip)
}

/// What a netcheck works with.
struct Probe {
    v4: Option<Arc<BatchUdp>>,
    v6: Option<Arc<BatchUdp>>,
    ports: (Option<u16>, Option<u16>),
    /// The machine's interface addresses, from the binder.
    locals: Vec<IpAddr>,
    binder: Arc<dyn DirectUdp>,
    waiters: Waiters,
    /// Regions to probe, with their STUN servers.
    regions: Vec<(RegionId, Option<SocketAddr>, Option<SocketAddr>)>,
    portmap: Option<Arc<PortMapper>>,
}

async fn netcheck(probe: Probe) -> NetReport {
    let portmap = probe.portmap.clone();
    let probed = async move {
        let mapper = portmap?;
        let result = mapper.probe().await;
        let mapped = mapper.mapped();
        Some((result, mapped.zip(mapper.kind())))
    };
    let (mut report, probed) = tokio::join!(stun_netcheck(&probe), probed);
    let Some((result, mapped)) = probed else {
        return report;
    };
    if let Some(result) = result {
        report.upnp = Some(result.upnp);
        report.pmp = Some(result.pmp);
        report.pcp = Some(result.pcp);
    }
    if let Some((mapped, kind)) = mapped {
        report.port_map = Some((kind, mapped));
        report.endpoints.retain(|(a, _)| *a != mapped);
        report
            .endpoints
            .insert(0, (mapped, EndpointType::Portmapped));
    }
    report
}

async fn stun_netcheck(probe: &Probe) -> NetReport {
    let mut tasks = Vec::new();
    for (region, v4, v6) in &probe.regions {
        for (server, socket, family) in [(v4, &probe.v4, "v4"), (v6, &probe.v6, "v6")] {
            if let (Some(server), Some(socket)) = (server, socket) {
                let observation = probe
                    .binder
                    .observe_peer(&rivulet_core::addr::Target::Socket(*server), "STUN");
                let request = self::probe(socket.clone(), *server, probe.waiters.clone());
                let task = tokio::spawn(async move {
                    let _observation = observation;
                    request.await
                });
                tasks.push((*region, family, *server, task));
            }
        }
    }
    let mut report = NetReport::default();
    let mut mapped_v4 = Vec::new();
    let mut mapped_v6 = Vec::new();
    for (region, family, _, task) in tasks {
        let Ok(Some((mapped, rtt))) = task.await else {
            continue;
        };
        let mapped = (mapped, rtt);
        report
            .latency
            .insert(format!("{region}-{family}"), rtt.as_secs_f64());
        if mapped.0.is_ipv4() {
            mapped_v4.push(mapped);
        } else {
            mapped_v6.push(mapped);
        }
    }
    let tried_v6 = probe.v6.is_some() && probe.regions.iter().any(|r| r.2.is_some());
    report.working_udp = Some(!mapped_v4.is_empty() || !mapped_v6.is_empty());
    report.working_ipv6 = tried_v6.then_some(!mapped_v6.is_empty());
    if mapped_v4.len() >= 2 {
        report.mapping_varies = Some(mapped_v4.iter().any(|m| m.0 != mapped_v4[0].0));
    }
    let mut endpoints: Vec<(SocketAddr, EndpointType)> = Vec::new();
    let mut push = |addr: SocketAddr, kind| {
        if !endpoints.iter().any(|(a, _)| *a == addr) {
            endpoints.push((addr, kind));
        }
    };
    for mapped in [mapped_v4, mapped_v6] {
        for addr in global_addresses(mapped) {
            push(addr, EndpointType::Stun);
        }
    }
    // Every interface address, so peers on the same network come straight
    // across it; when the system lists none, the address towards the first
    // STUN server of each family.
    for (ipv6, port) in [(false, probe.ports.0), (true, probe.ports.1)] {
        let Some(port) = port else { continue };
        let mut listed = false;
        for ip in probe.locals.iter().filter(|ip| ip.is_ipv6() == ipv6) {
            push(SocketAddr::new(*ip, port), EndpointType::Local);
            listed = true;
        }
        if listed {
            continue;
        }
        let server = probe
            .regions
            .iter()
            .find_map(|r| if ipv6 { r.2 } else { r.1 });
        if let Some(server) = server
            && let Some(ip) = local_ip(probe.binder.as_ref(), server)
        {
            push(SocketAddr::new(ip, port), EndpointType::Local);
        }
    }
    report.endpoints = endpoints;
    report
}

/// The mapped addresses worth telling peers, as Go's `GetGlobalAddrs`: the
/// nearest server's, and those several servers saw. Behind a NAT with a
/// mapping per destination every server sees another one, which leads
/// nobody else here.
fn global_addresses(mut mapped: Vec<(SocketAddr, Duration)>) -> Vec<SocketAddr> {
    mapped.sort_by_key(|(_, rtt)| *rtt);
    let mut addresses: Vec<SocketAddr> = Vec::new();
    for (i, (addr, _)) in mapped.iter().enumerate() {
        let shared = mapped[i + 1..].iter().any(|(a, _)| a == addr);
        if (i == 0 || shared) && !addresses.contains(addr) {
            addresses.push(*addr);
        }
    }
    addresses
}

/// What the path layer wants sent over DERP: (peer, packet).
pub(crate) type DerpOut = Vec<(NodePublic, Vec<u8>)>;

/// What to do with a datagram from a direct socket.
pub(crate) enum Incoming {
    /// A WireGuard message, from this peer when known.
    WireGuard(Option<NodePublic>),
    /// Handled (disco) or dropped.
    Done,
}

struct Peer {
    observed: Option<(SocketAddr, rivulet_core::component::PeerObservation)>,
    path: PeerPath,
    /// The disco key in use, and the box sealed with it.
    disco: DiscoPublic,
    boxed: Option<NaclBox>,
    /// The disco keys the network map gives and the peer last advertised
    /// over TSMP (zero for none), and whether the TSMP one is in use (Go's
    /// `endpointDisco`). Messages under either key are the peer's; one
    /// under the key not in use switches to it.
    control_disco: DiscoPublic,
    tsmp_disco: DiscoPublic,
    tsmp_active: bool,
    wireguard_only: bool,
}

impl Peer {
    /// Puts the key `tsmp_active` picks in use; whether it changed.
    fn activate(&mut self, private: &PrivateKey) -> bool {
        let key = if self.tsmp_active && !self.tsmp_disco.is_zero() {
            self.tsmp_disco
        } else {
            self.control_disco
        };
        if key == self.disco {
            return false;
        }
        self.disco = key;
        self.boxed = if key.is_zero() {
            None
        } else {
            disco::shared_box(private, &key)
        };
        true
    }
}

/// The data task's path layer state.
pub(crate) struct Magic {
    disco_private: PrivateKey,
    disco_public: DiscoPublic,
    node: Option<NodePublic>,
    binder: Option<Arc<dyn DirectUdp>>,
    /// Whether direct paths are wanted (`direct`).
    enabled: bool,
    sockets: Option<Sockets>,
    /// The port to bind (`listen_port`); 0 for an ephemeral one.
    port: u16,
    generation: u64,
    pub(crate) socket_epoch: u64,
    next_error_rebind: Option<Instant>,
    recovering: bool,
    /// The sockets were bound again, or the DERP map changed: probe now
    /// even while idle.
    rebound: bool,
    /// When to try opening the sockets again after a failure (the port of
    /// sockets just closed may still be held for a moment).
    retry_open: Option<Instant>,
    waiters: Waiters,
    received: mpsc::Sender<UdpReceived>,
    reports: mpsc::Sender<(u64, NetReport)>,
    netcheck: Option<JoinHandle<()>>,
    next_netcheck: Option<Instant>,
    last_full_netcheck: Option<Instant>,
    derp_map: DerpMap,
    report: NetReport,
    /// When STUN last found each mapped address on these sockets.
    mapped_at: HashMap<SocketAddr, Instant>,
    /// The home region, which every netcheck probes.
    home: Option<RegionId>,
    endpoints_at: Option<Instant>,
    /// Peers waiting for fresh endpoints to send a call-me-maybe.
    pending_call_me_maybe: HashSet<NodePublic>,
    peers: HashMap<NodePublic, Peer>,
    by_disco: HashMap<DiscoPublic, NodePublic>,
    /// WireGuard-only peers by endpoint.
    by_addr: HashMap<SocketAddr, NodePublic>,
    portmap: Option<Arc<PortMapper>>,
    /// Disco pings outside path discovery, by transaction.
    probes: HashMap<disco::TxId, DiscoProbe>,
    /// Round trips over DERP of peers in use without a direct path.
    relay_latency: HashMap<NodePublic, Duration>,
    next_relay_probe: HashMap<NodePublic, Instant>,
}

impl Drop for Magic {
    fn drop(&mut self) {
        if let Some(task) = self.netcheck.take() {
            task.abort();
        }
        if let Some(portmap) = &self.portmap {
            portmap.close();
        }
    }
}

impl Magic {
    pub(crate) const fn peer_entry_bytes() -> usize {
        size_of::<(NodePublic, Peer)>()
    }

    pub(crate) fn new(
        disco_private: PrivateKey,
        binder: Option<Arc<dyn DirectUdp>>,
        enabled: bool,
        received: mpsc::Sender<UdpReceived>,
        reports: mpsc::Sender<(u64, NetReport)>,
    ) -> Self {
        Self {
            disco_public: DiscoPublic::of(&disco_private),
            disco_private,
            node: None,
            binder,
            enabled,
            sockets: None,
            port: 0,
            generation: 0,
            socket_epoch: 0,
            next_error_rebind: None,
            recovering: false,
            rebound: false,
            retry_open: None,
            waiters: Arc::default(),
            received,
            reports,
            netcheck: None,
            next_netcheck: None,
            last_full_netcheck: None,
            derp_map: DerpMap::default(),
            report: NetReport::default(),
            mapped_at: HashMap::new(),
            home: None,
            endpoints_at: None,
            pending_call_me_maybe: HashSet::new(),
            peers: HashMap::new(),
            by_disco: HashMap::new(),
            by_addr: HashMap::new(),
            portmap: None,
            probes: HashMap::new(),
            relay_latency: HashMap::new(),
            next_relay_probe: HashMap::new(),
        }
    }

    pub(crate) fn port_mapper(&self) -> Option<&Arc<PortMapper>> {
        self.portmap.as_ref()
    }

    /// Maps the IPv4 socket's port on the router from now on.
    pub(crate) fn set_port_mapper(&mut self, portmap: Arc<PortMapper>) {
        if let Some(sockets) = &self.sockets {
            portmap.set_local_port(sockets.port(false).unwrap_or(0));
        }
        self.portmap = Some(portmap);
    }

    /// Whether the direct sockets are open.
    pub(crate) fn is_open(&self) -> bool {
        self.sockets.is_some()
    }

    /// Whether direct paths are wanted.
    pub(crate) fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// The current netcheck report.
    pub(crate) fn report(&self) -> &NetReport {
        &self.report
    }

    pub(crate) fn set_node_key(&mut self, node: NodePublic) {
        self.node = Some(node);
    }

    /// Sets the port the sockets bind (`listen_port`), binding them again
    /// when it changed.
    pub(crate) fn set_port(&mut self, port: u16, now: Instant) {
        if port != self.port {
            self.port = port;
            if self.sockets.is_some() {
                self.rebind(now);
            }
        }
    }

    /// Binds the sockets again: what was learned about direct paths no
    /// longer holds, and a netcheck runs at once.
    fn rebind(&mut self, now: Instant) {
        self.sockets = None;
        self.mapped_at.clear();
        if let Some(task) = self.netcheck.take() {
            task.abort();
        }
        for peer in self.peers.values_mut() {
            peer.path.on_network_change();
        }
        self.open(now);
    }

    /// Only the currently open pair wakes the owner. Tasks left over from a
    /// rebind hold the old token and cannot invalidate the new sockets.
    pub(crate) fn socket_failure(&self) -> impl Future<Output = ()> + use<> {
        let signal = self.sockets.as_ref().map(|s| s.failed.clone());
        let allowed_at = self.next_error_rebind;
        async move {
            if let Some(signal) = signal {
                signal.cancelled().await;
                if let Some(at) = allowed_at {
                    tokio::time::sleep_until(at.into()).await;
                }
            } else {
                std::future::pending().await
            }
        }
    }

    pub(crate) fn recover_socket(&mut self, now: Instant) {
        if let Some(binder) = &self.binder {
            binder.socket_failed("tailscale.udp");
        }
        self.recovering = true;
        self.report.endpoints.clear();
        self.endpoints_at = None;
        self.rebind(now);
    }

    /// Turns direct paths on or off (`direct`). Returns whether the report
    /// changed (it empties when they go off).
    pub(crate) fn set_enabled(&mut self, enabled: bool, now: Instant) -> bool {
        self.enabled = enabled;
        if enabled {
            self.open(now);
            false
        } else {
            self.close()
        }
    }

    /// Closes the sockets and forgets the endpoints. Returns whether the
    /// report changed.
    fn close(&mut self) -> bool {
        self.sockets = None;
        if let Some(portmap) = &self.portmap {
            portmap.set_local_port(0);
        }
        self.retry_open = None;
        self.recovering = false;
        if let Some(task) = self.netcheck.take() {
            task.abort();
        }
        self.next_netcheck = None;
        self.endpoints_at = None;
        self.mapped_at.clear();
        for peer in self.peers.values_mut() {
            peer.path.on_network_change();
        }
        let changed = self.report != NetReport::default();
        self.report = NetReport::default();
        changed
    }

    fn open(&mut self, now: Instant) {
        if self.sockets.is_some() || !self.enabled {
            return;
        }
        let Some(binder) = &self.binder else {
            return;
        };
        self.generation = binder.generation();
        if self.recovering {
            self.next_error_rebind = Some(now + ERROR_REBIND_INTERVAL);
        }
        match Sockets::open(binder.as_ref(), self.port, &self.waiters, &self.received) {
            Ok(sockets) => {
                tracing::debug!(
                    v4 = ?sockets.port(false),
                    v6 = ?sockets.port(true),
                    "direct UDP sockets open"
                );
                if let Some(portmap) = &self.portmap {
                    portmap.set_local_port(sockets.port(false).unwrap_or(0));
                }
                self.socket_epoch = self.socket_epoch.wrapping_add(1);
                self.sockets = Some(sockets);
                self.last_full_netcheck = None;
                self.next_netcheck = Some(now);
                self.rebound = true;
            }
            Err(error) => {
                tracing::warn!(%error, "cannot open direct UDP sockets; using DERP until they open");
                self.next_netcheck = None;
                self.retry_open = Some(self.next_error_rebind.unwrap_or(now).max(now + OPEN_RETRY));
            }
        }
    }

    /// Takes a new DERP map: its STUN servers are probed next.
    pub(crate) fn set_derp_map(&mut self, map: &DerpMap, now: Instant) {
        if *map != self.derp_map {
            self.derp_map = map.clone();
            self.last_full_netcheck = None;
            if self.sockets.is_some() {
                self.next_netcheck = Some(now);
                // New STUN servers (the first map, say): their round trips
                // choose the home region, so probe even while idle.
                self.rebound = true;
            }
        }
    }

    /// Takes the peers of a new network map. Returns the peers that
    /// restarted: known before, with another disco key now (Go's
    /// `DiscoChanged`).
    pub(crate) fn set_peers<'a>(
        &mut self,
        peers: impl IntoIterator<Item = &'a tailcfg::Node>,
        now: Instant,
    ) -> Vec<NodePublic> {
        let mut kept = HashMap::new();
        let mut restarted = Vec::new();
        for node in peers {
            let mut peer = self.peers.remove(&node.key).unwrap_or_else(|| Peer {
                observed: None,
                path: PeerPath::new(node.is_wire_guard_only),
                disco: DiscoPublic::default(),
                boxed: None,
                control_disco: DiscoPublic::default(),
                tsmp_disco: DiscoPublic::default(),
                tsmp_active: false,
                wireguard_only: node.is_wire_guard_only,
            });
            // Go's `updateDiscoKey`: a key learned over TSMP stays in use;
            // without a key from control, the TSMP one is.
            let changed = peer.control_disco != node.disco_key;
            if changed {
                if !peer.control_disco.is_zero() {
                    restarted.push(node.key);
                }
                peer.control_disco = node.disco_key;
                peer.tsmp_active |= node.disco_key.is_zero();
                peer.activate(&self.disco_private);
            }
            peer.path.update(
                node.derp_region() != 0,
                peer.boxed.is_some(),
                changed,
                &node.endpoints,
                now,
            );
            kept.insert(node.key, peer);
        }
        self.peers = kept;
        self.relay_latency.retain(|k, _| self.peers.contains_key(k));
        self.next_relay_probe
            .retain(|k, _| self.peers.contains_key(k));
        self.index_disco();
        self.by_addr.clear();
        for (key, peer) in &self.peers {
            if peer.wireguard_only {
                // Endpoints of the network map; the path knows them too.
                for addr in peer.path.candidate_addrs() {
                    self.by_addr.insert(addr, *key);
                }
            }
        }
        restarted
    }

    /// Which peer each known disco key belongs to.
    fn index_disco(&mut self) {
        self.by_disco = self
            .peers
            .iter()
            .flat_map(|(key, p)| [(p.control_disco, *key), (p.tsmp_disco, *key)])
            .filter(|(disco, _)| !disco.is_zero())
            .collect();
    }

    /// The disco key `peer` advertised over TSMP at the start of a
    /// WireGuard session (Go's `HandleDiscoKeyAdvertisement`): it goes in
    /// use, and what was learned about the peer's paths under the old key
    /// is forgotten, as when the network map changes it.
    pub(crate) fn set_tsmp_disco(&mut self, peer: &NodePublic, key: DiscoPublic) {
        let Some(state) = self.peers.get_mut(peer) else {
            return;
        };
        if state.wireguard_only || state.tsmp_disco == key {
            return;
        }
        tracing::debug!(peer = %peer.short(), disco = %key.short(), "disco key over TSMP");
        state.tsmp_disco = key;
        state.tsmp_active = true;
        if state.activate(&self.disco_private) {
            state.path.disco_changed(state.boxed.is_some());
        }
        self.index_disco();
    }

    /// This node's disco key.
    pub(crate) fn disco_public(&self) -> DiscoPublic {
        self.disco_public
    }

    /// Where a WireGuard packet for `peer` goes. Peers unknown here (or with
    /// direct paths off) go over DERP.
    pub(crate) fn route(&mut self, peer: &NodePublic, now: Instant, derp: &mut DerpOut) -> Route {
        let derp_only = Route {
            udp: None,
            derp: true,
        };
        if self.sockets.is_none() {
            let wireguard_only = self.peers.get(peer).is_some_and(|p| p.wireguard_only);
            return Route {
                udp: None,
                derp: !wireguard_only,
            };
        }
        let Some(state) = self.peers.get_mut(peer) else {
            return derp_only;
        };
        let mut actions = Vec::new();
        let route = state.path.on_send(now, &mut actions);
        if state.observed.as_ref().map(|(addr, _)| *addr) != route.udp {
            state.observed = route.udp.and_then(|addr| {
                Some((
                    addr,
                    self.binder
                        .as_ref()?
                        .observe_peer(&rivulet_core::addr::Target::Socket(addr), "direct peer")?,
                ))
            });
        }
        if !actions.is_empty() {
            tracing::debug!(peer = %peer.short(), ?actions, ?route, "path discovery");
        }
        self.act(*peer, actions, now, derp);
        route
    }

    /// Queues a datagram for a direct socket; [`Magic::flush_udp`] sends
    /// it. A datagram the size of the one before it, to the same address,
    /// joins its run.
    pub(crate) fn send_udp(&mut self, addr: SocketAddr, data: &[u8]) {
        if let Some(sockets) = &mut self.sockets {
            sockets.out.push(addr, data);
        }
    }

    /// Sends the queued datagrams until there is no more room; what is left
    /// waits for [`Magic::udp_wait`]. For `more` and the result see
    /// [`batch_udp::Outbox::flush`].
    pub(crate) fn flush_udp(&mut self, more: bool) -> bool {
        self.sockets.as_mut().is_some_and(|s| s.out.flush(more))
    }

    /// Whether queued datagrams wait for room.
    pub(crate) fn udp_blocked(&self) -> bool {
        self.sockets.as_ref().is_some_and(|s| s.out.is_blocked())
    }

    /// Datagram runs queued and not yet sent.
    pub(crate) fn udp_queued(&self) -> usize {
        self.sockets.as_ref().map_or(0, |s| s.out.len())
    }

    /// What to wait for while there is no room. While it waits, no more
    /// packets should be taken in.
    pub(crate) fn udp_wait(&self) -> Option<batch_udp::Wait> {
        self.sockets.as_ref()?.out.wait()
    }

    /// The wait ended with `result`: sends the rest.
    pub(crate) fn udp_resumed(&mut self, result: io::Result<()>) {
        if let Some(sockets) = &mut self.sockets {
            sockets.out.resumed(result);
        }
    }

    fn act(&mut self, peer: NodePublic, actions: Vec<Action>, now: Instant, derp: &mut DerpOut) {
        for action in actions {
            match action {
                Action::Ping { to, tx } => {
                    let message = Message::Ping {
                        tx,
                        node_key: self.node,
                    };
                    if let Some(packet) = self.seal(&peer, &message) {
                        self.send_udp(to, &packet);
                    }
                }
                Action::CallMeMaybe => {
                    let fresh = self
                        .endpoints_at
                        .is_some_and(|at| now.duration_since(at) < ENDPOINTS_FRESH);
                    if fresh {
                        self.call_me_maybe(peer, derp);
                    } else {
                        // Refresh the endpoints first, as Go does.
                        self.pending_call_me_maybe.insert(peer);
                        if self.netcheck.is_none() {
                            self.next_netcheck = Some(now);
                        }
                    }
                }
            }
        }
    }

    fn call_me_maybe(&self, peer: NodePublic, derp: &mut DerpOut) {
        let endpoints = self.report.endpoints.iter().map(|(a, _)| *a).collect();
        if let Some(packet) = self.seal(&peer, &Message::CallMeMaybe { endpoints }) {
            derp.push((peer, packet));
        }
    }

    fn seal(&self, peer: &NodePublic, message: &Message) -> Option<Vec<u8>> {
        let boxed = self.peers.get(peer)?.boxed.as_ref()?;
        Some(disco::seal(boxed, &self.disco_public, message))
    }

    /// A datagram from a direct socket.
    pub(crate) fn on_udp(
        &mut self,
        from: SocketAddr,
        data: &[u8],
        now: Instant,
        derp: &mut DerpOut,
    ) -> Incoming {
        if disco::looks_like_disco(data) {
            self.on_disco(data, Via::Udp(from), now, derp);
            return Incoming::Done;
        }
        let peer = self.by_addr.get(&from).copied();
        if let Some(peer) = peer
            && let Some(state) = self.peers.get_mut(&peer)
        {
            state.path.on_receive(from, now);
        }
        Incoming::WireGuard(peer)
    }

    /// A disco packet `source` sent over DERP region `region`.
    pub(crate) fn on_derp_disco(
        &mut self,
        source: NodePublic,
        region: RegionId,
        packet: &[u8],
        now: Instant,
        derp: &mut DerpOut,
    ) {
        self.on_disco(packet, Via::Derp(source, region), now, derp);
    }

    fn on_disco(&mut self, packet: &[u8], via: Via, now: Instant, derp: &mut DerpOut) {
        let Some(sender) = disco::sender(packet) else {
            return;
        };
        let Some(&peer) = self.by_disco.get(&sender) else {
            tracing::trace!(disco = %sender.short(), "disco message from an unknown key");
            return;
        };
        if let Via::Derp(source, _) = via
            && source != peer
        {
            tracing::debug!(peer = %peer.short(), source = %source.short(), "disco key relayed by another node");
            return;
        }
        let state = self.peers.get_mut(&peer).expect("by_disco points at peers");
        let message = if sender == state.disco {
            disco::open(state.boxed.as_ref().expect("has disco"), packet)
        } else {
            // The peer's other key (Go's `checkAndUpdateDiscoKey`): once a
            // message opens with it, it is the one in use.
            let message = disco::shared_box(&self.disco_private, &sender)
                .and_then(|boxed| disco::open(&boxed, packet));
            if message.is_some() {
                tracing::debug!(peer = %peer.short(), disco = %sender.short(), "disco key seen in use");
                state.tsmp_active = sender == state.tsmp_disco;
                if state.activate(&self.disco_private) {
                    state.path.disco_changed(state.boxed.is_some());
                }
            }
            message
        };
        let Some(message) = message else {
            tracing::trace!(peer = %peer.short(), "disco message did not open");
            return;
        };
        tracing::trace!(peer = %peer.short(), ?via, ?message, "disco");
        match (message, via) {
            (Message::Ping { tx, .. }, Via::Udp(from)) => {
                if self.sockets.is_none() || !state.path.on_ping(from, tx, now) {
                    return;
                }
                let pong = Message::Pong { tx, source: from };
                if let Some(packet) = self.seal(&peer, &pong) {
                    self.send_udp(from, &packet);
                }
            }
            (Message::Ping { tx, .. }, Via::Derp(_, region)) => {
                let source = derp_magic(u16::try_from(region).unwrap_or(0));
                if let Some(packet) = self.seal(&peer, &Message::Pong { tx, source }) {
                    derp.push((peer, packet));
                }
            }
            (Message::Pong { tx, .. }, via)
                if self.probes.get(&tx).is_some_and(|p| {
                    p.peer == peer && now.duration_since(p.at) < PROBE_TIMEOUT
                }) =>
            {
                let probe = self.probes.remove(&tx).expect("looked up above");
                let latency = now.duration_since(probe.at);
                let from = match via {
                    Via::Udp(from) => Some(from),
                    Via::Derp(..) => None,
                };
                match probe.reply {
                    Some(reply) => {
                        if let Some(from) = from {
                            state.path.on_pong(&tx, from, now);
                        }
                        if let Some(reply) =
                            reply.lock().unwrap_or_else(PoisonError::into_inner).take()
                        {
                            let _ = reply.send(DiscoPong { latency, from });
                        }
                    }
                    None => {
                        self.relay_latency.insert(peer, latency);
                    }
                }
            }
            (Message::Pong { tx, .. }, Via::Udp(from)) => {
                state.path.on_pong(&tx, from, now);
            }
            (Message::CallMeMaybe { endpoints }, Via::Derp(..)) => {
                if self.sockets.is_none() {
                    return;
                }
                let mut actions = Vec::new();
                state.path.on_call_me_maybe(&endpoints, now, &mut actions);
                self.act(peer, actions, now, derp);
            }
            // Pongs over DERP answer pings this node does not send, and
            // call-me-maybe only comes over DERP.
            _ => {}
        }
    }

    /// When [`Magic::tick`] (or [`Magic::probe_relays`]) next has
    /// something to do, or something reported changes with time alone: a
    /// peer's heartbeat or the trust in its direct path lapsing, the next
    /// netcheck (while idle it only decides again that none is needed, as
    /// Go's periodic re-STUN does), a relay probe, opening the sockets again
    /// after a failure. `None` when nothing is pending.
    ///
    /// A changed socket policy or network is not on it: the data task
    /// learns of it from the engine's notice (`Dialer::network_changed`)
    /// and looks whenever it wakes anyway. Nor is a new port mapping:
    /// [`PortMapper::changed`] wakes it.
    pub(crate) fn next_deadline(&self, now: Instant) -> Option<Instant> {
        if self.sockets.is_none() {
            return self.retry_open.filter(|_| self.enabled);
        }
        let paths = self
            .peers
            .values()
            .filter_map(|p| p.path.next_deadline(now));
        let netcheck = self.next_netcheck.map(|at| {
            if self.netcheck.is_some() {
                at.max(now + NETCHECK_RECHECK)
            } else {
                at
            }
        });
        paths
            .chain(netcheck)
            .chain(self.next_relay_probe.values().copied())
            .min()
    }

    /// Runs the timers: heartbeats and ping timeouts of every peer, the
    /// periodic netcheck, and rebinding when the engine's socket policy or
    /// the system's network changed (also while idle). Returns whether that
    /// happened. Due at [`Magic::next_deadline`], and whenever the network
    /// may have changed.
    pub(crate) fn tick(&mut self, now: Instant, derp: &mut DerpOut) -> bool {
        let mut changed = false;
        if let Some(binder) = &self.binder
            && self.sockets.is_some()
            && binder.generation() != self.generation
        {
            tracing::info!("network or socket policy changed; binding direct sockets again");
            if let Some(portmap) = &self.portmap {
                portmap.network_changed();
            }
            self.rebind(now);
            changed = true;
        }
        if self.sockets.is_none() {
            if self.enabled && self.retry_open.is_some_and(|at| now >= at) {
                self.retry_open = None;
                self.open(now);
            }
            if self.sockets.is_none() {
                return changed;
            }
        }
        let keys: Vec<NodePublic> = self.peers.keys().copied().collect();
        for key in keys {
            let mut actions = Vec::new();
            self.peers
                .get_mut(&key)
                .expect("listed above")
                .path
                .tick(now, &mut actions);
            self.act(key, actions, now, derp);
        }
        if self.netcheck.as_ref().is_some_and(JoinHandle::is_finished) {
            self.netcheck = None;
        }
        if self.portmap.as_ref().is_some_and(|p| p.take_changed()) {
            // A mapping was made or lost: report the endpoints now, as
            // Go's `onPortMapChanged` does.
            self.next_netcheck = Some(now);
            self.rebound = true;
        }
        if self.netcheck.is_none() && self.next_netcheck.is_some_and(|at| now >= at) {
            // Idle, with endpoints known: no need to keep NAT mappings
            // fresh, as Go's `shouldDoPeriodicReSTUNLocked` decides.
            let idle = self.peers.values().all(|p| !p.path.active(now));
            if idle
                && !self.rebound
                && !self.report.endpoints.is_empty()
                && self.pending_call_me_maybe.is_empty()
            {
                self.next_netcheck = Some(now + RESTUN.0);
            } else {
                self.start_netcheck(now);
            }
        }
        changed
    }

    fn start_netcheck(&mut self, now: Instant) {
        let (Some(sockets), Some(binder)) = (&self.sockets, &self.binder) else {
            return;
        };
        self.rebound = false;
        let span = RESTUN.1 - RESTUN.0;
        let jitter = Duration::from_millis(random_u64() % span.as_millis().max(1) as u64);
        self.next_netcheck = Some(now + RESTUN.0 + jitter);
        let full = self
            .last_full_netcheck
            .is_none_or(|at| now.duration_since(at) >= FULL_NETCHECK);
        let mut regions: Vec<_> = self
            .derp_map
            .regions
            .values()
            .map(|r| {
                let (v4, v6) = stun_servers(r);
                (r.region_id, v4, v6)
            })
            .filter(|(_, v4, v6)| v4.is_some() || v6.is_some())
            .collect();
        if full {
            self.last_full_netcheck = Some(now);
        } else {
            let fastest = |region: RegionId| {
                ["v4", "v6"]
                    .iter()
                    .filter_map(|f| self.report.latency.get(&format!("{region}-{f}")))
                    .copied()
                    .fold(f64::INFINITY, f64::min)
            };
            regions.sort_by(|a, b| fastest(a.0).total_cmp(&fastest(b.0)));
            let mut place = 0;
            regions.retain(|(region, ..)| {
                place += 1;
                place <= FASTEST_REGIONS || Some(*region) == self.home
            });
        }
        let probe = Probe {
            v4: sockets.out.sockets().v4.clone(),
            v6: sockets.out.sockets().v6.clone(),
            ports: (sockets.port(false), sockets.port(true)),
            locals: binder.local_addresses(),
            binder: binder.clone(),
            waiters: self.waiters.clone(),
            regions,
            portmap: self.portmap.clone(),
        };
        let reports = self.reports.clone();
        let epoch = self.socket_epoch;
        self.netcheck = Some(tokio::spawn(async move {
            let report = netcheck(probe).await;
            let _ = reports.send((epoch, report)).await;
        }));
    }

    /// Takes the home region.
    pub(crate) fn set_home(&mut self, home: Option<RegionId>) {
        self.home = home;
    }

    /// Takes a finished netcheck. Returns whether the report changed. Other
    /// endpoints say nothing about the direct paths in use, which are
    /// checked by their heartbeats; peers without one learn them at once.
    pub(crate) fn on_report(
        &mut self,
        mut report: NetReport,
        now: Instant,
        derp: &mut DerpOut,
    ) -> bool {
        if self.sockets.is_none() {
            return false;
        }
        for (addr, kind) in &report.endpoints {
            if *kind == EndpointType::Stun {
                self.mapped_at.insert(*addr, now);
            }
        }
        self.mapped_at
            .retain(|_, at| now.saturating_duration_since(*at) < MAPPED_AGE);
        let before = &self.report.endpoints;
        for endpoint in before {
            if self.mapped_at.contains_key(&endpoint.0)
                && !report.endpoints.iter().any(|(a, _)| *a == endpoint.0)
            {
                report.endpoints.push((endpoint.0, EndpointType::Stun));
            }
        }
        // Nothing found this time, or the same in another order: keep what
        // was known.
        if report.endpoints.is_empty()
            || (report.endpoints.len() == before.len()
                && report.endpoints.iter().all(|e| before.contains(e)))
        {
            report.endpoints.clone_from(before);
        }
        let moved = !before.is_empty() && report.endpoints != *before;
        if moved {
            tracing::info!(endpoints = ?report.endpoints, "endpoints changed");
            for peer in self.peers.values_mut() {
                peer.path.on_endpoints_change();
            }
        } else if self.report.endpoints.is_empty() && !report.endpoints.is_empty() {
            tracing::debug!(endpoints = ?report.endpoints, "endpoints");
        }
        if !report.endpoints.is_empty() {
            self.endpoints_at = Some(now);
        }
        let changed = report != self.report;
        // Latencies vary every time; only report them along with something
        // that matters, so the control server is not updated each netcheck.
        let significant = std::mem::take(&mut self.recovering)
            || report.endpoints != self.report.endpoints
            || report.mapping_varies != self.report.mapping_varies
            || report.working_udp != self.report.working_udp
            || report.working_ipv6 != self.report.working_ipv6
            || report.port_map != self.report.port_map
            || (report.upnp, report.pmp, report.pcp)
                != (self.report.upnp, self.report.pmp, self.report.pcp);
        if changed {
            self.report = report;
        }
        for peer in std::mem::take(&mut self.pending_call_me_maybe) {
            self.call_me_maybe(peer, derp);
        }
        significant
    }

    /// Pings DERP and either the trusted path or all candidates at once.
    /// The first pong answers `reply`, which is dropped after
    /// [`PROBE_TIMEOUT`] without one. Returns false when the peer has no
    /// disco key (it cannot be pinged so).
    pub(crate) fn ping(
        &mut self,
        peer: NodePublic,
        now: Instant,
        derp: &mut DerpOut,
        reply: oneshot::Sender<DiscoPong>,
    ) -> bool {
        let Some(state) = self.peers.get_mut(&peer).filter(|p| p.boxed.is_some()) else {
            return false;
        };
        state.path.forget_old_pings(now);
        let destinations = if self.sockets.is_none() {
            Vec::new()
        } else {
            match state.path.direct(now) {
                Some(addr) => vec![addr],
                None => state.path.candidate_addrs(),
            }
        };
        let reply = Arc::new(Mutex::new(Some(reply)));
        for destination in destinations.into_iter().map(Some).chain([None]) {
            let tx = self.probe(peer, now, Some(reply.clone()));
            let message = Message::Ping {
                tx,
                node_key: self.node,
            };
            let Some(packet) = self.seal(&peer, &message) else {
                return false;
            };
            if let Some(addr) = destination {
                self.peers
                    .get_mut(&peer)
                    .expect("peer exists")
                    .path
                    .track_cli_ping(addr, tx, now);
                self.send_udp(addr, &packet);
            } else {
                derp.push((peer, packet));
            }
        }
        true
    }

    fn probe(&mut self, peer: NodePublic, now: Instant, reply: Option<PingReply>) -> disco::TxId {
        let mut tx = [0; 12];
        random(&mut tx);
        self.probes.insert(
            tx,
            DiscoProbe {
                peer,
                at: now,
                reply,
            },
        );
        tx
    }

    /// Pings the peers in use (`active`, with a WireGuard session) that have
    /// no direct path over DERP every [`RELAY_PROBE_EVERY`], for their
    /// latency; drops pings left unanswered. Only those peers keep a time
    /// for their next probe, which [`Magic::next_deadline`] brings.
    pub(crate) fn probe_relays<'a>(
        &mut self,
        active: impl IntoIterator<Item = &'a NodePublic>,
        now: Instant,
        derp: &mut DerpOut,
    ) {
        self.probes
            .retain(|_, p| now.duration_since(p.at) < PROBE_TIMEOUT);
        let mut due = Vec::new();
        let mut probed = HashSet::new();
        for peer in active {
            let Some(state) = self.peers.get(peer) else {
                continue;
            };
            if state.boxed.is_none() || state.wireguard_only || state.path.direct(now).is_some() {
                self.relay_latency.remove(peer);
                continue;
            }
            probed.insert(*peer);
            if self.next_relay_probe.get(peer).is_none_or(|at| now >= *at) {
                due.push(*peer);
            }
        }
        self.next_relay_probe
            .retain(|peer, _| probed.contains(peer));
        for peer in due {
            self.next_relay_probe.insert(peer, now + RELAY_PROBE_EVERY);
            let tx = self.probe(peer, now, None);
            let message = Message::Ping {
                tx,
                node_key: self.node,
            };
            if let Some(packet) = self.seal(&peer, &message) {
                derp.push((peer, packet));
            }
        }
    }

    /// Round trips over DERP of the peers in use without a direct path.
    pub(crate) fn relay_latencies(&self) -> &HashMap<NodePublic, Duration> {
        &self.relay_latency
    }

    /// Peers reached directly now, with the address and the round trip of
    /// its latest disco ping.
    pub(crate) fn direct_paths(
        &self,
        now: Instant,
    ) -> BTreeMap<NodePublic, (SocketAddr, Duration)> {
        self.peers
            .iter()
            .filter_map(|(key, peer)| {
                let addr = peer.path.direct(now)?;
                Some((*key, (addr, peer.path.best()?.1)))
            })
            .collect()
    }
}

/// How a disco packet arrived.
#[derive(Clone, Copy, Debug)]
enum Via {
    Udp(SocketAddr),
    /// From this node over this region.
    Derp(NodePublic, RegionId),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tailcfg::{DerpNode, DerpRegion, Node as TailNode};
    use rivulet_core::component::DirectSocket;
    use tokio::net::UdpSocket;

    /// Plain sockets on loopback.
    struct Loopback;
    impl DirectUdp for Loopback {
        fn bind(&self, ipv6: bool, _port: u16) -> io::Result<Option<DirectSocket>> {
            if ipv6 {
                return Ok(None);
            }
            Ok(Some(DirectSocket {
                socket: std::net::UdpSocket::bind("127.0.0.1:0")?,
                guard: None,
            }))
        }
    }

    struct Side {
        magic: Magic,
        received: mpsc::Receiver<UdpReceived>,
        reports: mpsc::Receiver<(u64, NetReport)>,
        node: NodePublic,
    }

    fn side(node: u8) -> Side {
        let (udp, received) = mpsc::channel(64);
        let (report, reports) = mpsc::channel(4);
        let mut magic = Magic::new(
            PrivateKey::generate(),
            Some(Arc::new(Loopback)),
            true,
            udp,
            report,
        );
        let node = NodePublic([node; 32]);
        magic.set_node_key(node);
        magic.set_enabled(true, Instant::now());
        Side {
            magic,
            received,
            reports,
            node,
        }
    }

    fn peer_of(side: &Side, endpoints: Vec<SocketAddr>) -> TailNode {
        TailNode {
            key: side.node,
            disco_key: side.magic.disco_public,
            home_derp: 1,
            endpoints,
            ..TailNode::default()
        }
    }

    fn port(side: &Side) -> SocketAddr {
        SocketAddr::new(
            [127, 0, 0, 1].into(),
            side.magic.sockets.as_ref().unwrap().port(false).unwrap(),
        )
    }

    /// Delivers what `from` sent over DERP to `to`, and whatever arrives on
    /// `to`'s socket, until nothing moves.
    async fn pump(a: &mut Side, b: &mut Side, derp_a: DerpOut, derp_b: DerpOut) {
        let mut queue: Vec<(bool, NodePublic, Vec<u8>)> = derp_a
            .into_iter()
            .map(|(_, p)| (true, a.node, p))
            .chain(derp_b.into_iter().map(|(_, p)| (false, b.node, p)))
            .collect();
        loop {
            let now = Instant::now();
            for (from_a, source, packet) in std::mem::take(&mut queue) {
                let (to, mut out) = if from_a {
                    (&mut *b, Vec::new())
                } else {
                    (&mut *a, Vec::new())
                };
                to.magic.on_derp_disco(source, 1, &packet, now, &mut out);
                let to_is_b = from_a;
                let node = to.node;
                queue.extend(out.into_iter().map(|(_, p)| (to_is_b, node, p)));
            }
            let mut moved = !queue.is_empty();
            for (is_a, side) in [(true, &mut *a), (false, &mut *b)] {
                side.magic.flush_udp(false);
                while let Ok(Some(datagram)) =
                    tokio::time::timeout(Duration::from_millis(50), side.received.recv()).await
                {
                    moved = true;
                    let mut out = Vec::new();
                    side.magic
                        .on_udp(datagram.from, &datagram.data, Instant::now(), &mut out);
                    side.magic.flush_udp(false);
                    let node = side.node;
                    queue.extend(out.into_iter().map(|(_, p)| (is_a, node, p)));
                }
            }
            if !moved {
                return;
            }
        }
    }

    #[tokio::test]
    async fn queued_datagrams_go_out_in_order_with_equal_ones_together() {
        let mut a = side(1);
        let mut b = side(2);
        let to = port(&b);
        let max = a
            .magic
            .sockets
            .as_ref()
            .unwrap()
            .out
            .sockets()
            .v4
            .as_ref()
            .unwrap()
            .max_segments();
        // Five of one size, a shorter one ending the run, then another size.
        let sent: Vec<Vec<u8>> = (0..5u8)
            .map(|i| vec![i; 1200])
            .chain([vec![5; 700], vec![6; 900], vec![7; 900]])
            .collect();
        for datagram in &sent {
            a.magic.send_udp(to, datagram);
        }
        let runs = if max > 1 { 2 } else { sent.len() };
        assert_eq!(a.magic.udp_queued(), runs);
        a.magic.flush_udp(false);
        assert_eq!(a.magic.udp_queued(), 0);
        let mut got = Vec::new();
        while got.len() < sent.len() {
            let datagram = tokio::time::timeout(Duration::from_secs(5), b.received.recv())
                .await
                .unwrap()
                .unwrap();
            got.push(datagram.data);
        }
        assert_eq!(got, sent);
    }

    #[tokio::test]
    async fn two_nodes_find_the_direct_path() {
        let mut a = side(1);
        let mut b = side(2);
        let (pa, pb) = (port(&a), port(&b));
        // Neither knows the other's endpoints from the map: only the
        // call-me-maybe tells B where A is.
        let a_seen_by_b = peer_of(&a, Vec::new());
        let b_seen_by_a = peer_of(&b, Vec::new());
        a.magic.set_peers([&b_seen_by_a], Instant::now());
        b.magic.set_peers([&a_seen_by_b], Instant::now());
        a.magic.report.endpoints = vec![(pa, EndpointType::Local)];
        a.magic.endpoints_at = Some(Instant::now());
        b.magic.report.endpoints = vec![(pb, EndpointType::Local)];
        b.magic.endpoints_at = Some(Instant::now());

        // A sends: no candidates yet, so DERP only, and a call-me-maybe.
        let mut derp_a = Vec::new();
        let route = a.magic.route(&b.node, Instant::now(), &mut derp_a);
        assert_eq!(
            route,
            Route {
                udp: None,
                derp: true
            }
        );
        assert_eq!(
            derp_a.len(),
            0,
            "no candidates, so no pings and no call-me-maybe"
        );

        // B sends too: same. Now give A the map endpoints of B.
        let b_seen_by_a = peer_of(&b, vec![pb]);
        a.magic.set_peers([&b_seen_by_a], Instant::now());
        let mut derp_a = Vec::new();
        a.magic.route(&b.node, Instant::now(), &mut derp_a);
        assert_eq!(derp_a.len(), 1, "a call-me-maybe");
        // B learns A's endpoints from it and pings them; A pongs; A's ping
        // to B reaches B, which pongs.
        pump(&mut a, &mut b, derp_a, Vec::new()).await;
        let now = Instant::now();
        assert_eq!(
            a.magic.direct_paths(now).get(&b.node).map(|p| p.0),
            Some(pb)
        );
        assert_eq!(
            b.magic.direct_paths(now).get(&a.node).map(|p| p.0),
            Some(pa)
        );
        let mut derp = Vec::new();
        assert_eq!(
            a.magic.route(&b.node, now, &mut derp),
            Route {
                udp: Some(pb),
                derp: false
            }
        );
        // A WireGuard datagram from B's address is passed on.
        assert!(matches!(
            a.magic.on_udp(pb, &[4, 0, 0, 0], now, &mut derp),
            Incoming::WireGuard(None)
        ));
        // Direct paths off: DERP again, the report empties.
        assert!(a.magic.set_enabled(false, now));
        assert_eq!(
            a.magic.route(&b.node, now, &mut derp),
            Route {
                udp: None,
                derp: true
            }
        );
        let _ = (&mut a.reports, &mut b.reports);
    }

    #[tokio::test]
    async fn disco_over_derp_is_answered_and_checked() {
        let mut a = side(1);
        let mut b = side(2);
        a.magic
            .set_peers([&peer_of(&b, Vec::new())], Instant::now());
        b.magic
            .set_peers([&peer_of(&a, Vec::new())], Instant::now());
        let ping = b
            .magic
            .seal(
                &a.node,
                &Message::Ping {
                    tx: [5; 12],
                    node_key: Some(b.node),
                },
            )
            .unwrap();
        let mut out = Vec::new();
        a.magic
            .on_derp_disco(b.node, 7, &ping, Instant::now(), &mut out);
        assert_eq!(out.len(), 1);
        let reply = disco::open(b.magic.peers[&a.node].boxed.as_ref().unwrap(), &out[0].1);
        assert_eq!(
            reply,
            Some(Message::Pong {
                tx: [5; 12],
                source: derp_magic(7)
            })
        );
        // The same packet relayed as if from another node is dropped.
        out.clear();
        a.magic
            .on_derp_disco(NodePublic([9; 32]), 7, &ping, Instant::now(), &mut out);
        assert!(out.is_empty());
    }

    #[tokio::test]
    async fn a_disco_key_over_tsmp_stands_in_for_the_map() {
        let mut a = side(1);
        let b = side(2);
        a.magic
            .set_peers([&peer_of(&b, Vec::new())], Instant::now());
        // B restarts with a new disco key; A's map still has the old one.
        let mut b = side(2);
        b.magic
            .set_peers([&peer_of(&a, Vec::new())], Instant::now());
        let a_node = a.node;
        let ping = |b: &Side, tx| {
            let message = Message::Ping {
                tx,
                node_key: Some(b.node),
            };
            b.magic.seal(&a_node, &message).unwrap()
        };
        let mut out = Vec::new();
        a.magic
            .on_derp_disco(b.node, 7, &ping(&b, [1; 12]), Instant::now(), &mut out);
        assert!(out.is_empty(), "an unknown key");
        // The key advertised at the start of a session is taken; its
        // repetition changes nothing.
        a.magic.set_tsmp_disco(&b.node, b.magic.disco_public);
        a.magic.set_tsmp_disco(&b.node, b.magic.disco_public);
        a.magic
            .on_derp_disco(b.node, 7, &ping(&b, [2; 12]), Instant::now(), &mut out);
        assert_eq!(out.len(), 1, "answered");
        let reply = disco::open(b.magic.peers[&a.node].boxed.as_ref().unwrap(), &out[0].1);
        assert!(matches!(reply, Some(Message::Pong { tx, .. }) if tx == [2; 12]));
        // The map catching up keeps the key in use.
        let restarted = a
            .magic
            .set_peers([&peer_of(&b, Vec::new())], Instant::now());
        assert_eq!(restarted, vec![b.node]);
        assert_eq!(a.magic.peers[&b.node].disco, b.magic.disco_public);
        // B restarts again and only the map says so: the TSMP key stays in
        // use until a message under the map's key arrives.
        let mut b = side(2);
        b.magic
            .set_peers([&peer_of(&a, Vec::new())], Instant::now());
        a.magic
            .set_peers([&peer_of(&b, Vec::new())], Instant::now());
        assert_ne!(a.magic.peers[&b.node].disco, b.magic.disco_public);
        out.clear();
        a.magic
            .on_derp_disco(b.node, 7, &ping(&b, [3; 12]), Instant::now(), &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(a.magic.peers[&b.node].disco, b.magic.disco_public);
        assert!(!a.magic.peers[&b.node].tsmp_active);
    }

    #[tokio::test]
    async fn cli_ping_probes_cold_candidates_and_learns_the_direct_path() {
        for derp_first in [false, true] {
            let mut a = side(1);
            let mut b = side(2);
            let alternative = side(3);
            let now = Instant::now();
            a.magic
                .set_peers([&peer_of(&b, vec![port(&alternative), port(&b)])], now);
            b.magic.set_peers([&peer_of(&a, vec![port(&a)])], now);
            let (reply, result) = oneshot::channel();
            let mut derp = Vec::new();
            assert!(a.magic.ping(b.node, now, &mut derp, reply));
            assert_eq!(derp.len(), 1);
            assert_eq!(a.magic.udp_queued(), 2);
            if derp_first {
                let mut relayed = Vec::new();
                b.magic
                    .on_derp_disco(a.node, 1, &derp[0].1, now, &mut relayed);
                a.magic
                    .on_derp_disco(b.node, 1, &relayed[0].1, now, &mut Vec::new());
            }
            // Only one of the two advertised UDP sockets answers.
            pump(&mut a, &mut b, Vec::new(), Vec::new()).await;
            assert_eq!(result.await.unwrap().from, (!derp_first).then(|| port(&b)));
            assert_eq!(
                a.magic.peers[&b.node].path.direct(Instant::now()),
                Some(port(&b))
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn socket_failures_are_throttled_and_force_an_endpoint_update() {
        let mut a = side(1);
        let now = tokio::time::Instant::now().into_std();
        let old_epoch = a.magic.socket_epoch;
        a.magic.sockets.as_ref().unwrap().failed.cancel();
        a.magic.socket_failure().await;
        a.magic.recover_socket(now);
        assert_ne!(a.magic.socket_epoch, old_epoch);
        assert_eq!(a.magic.next_netcheck, Some(now));
        assert!(
            a.magic
                .on_report(NetReport::default(), now, &mut Vec::new())
        );
        // A second defunct pair must wait even when both readers signal at once.
        a.magic.sockets.as_ref().unwrap().failed.cancel();
        let failure = a.magic.socket_failure();
        tokio::pin!(failure);
        assert!(
            tokio::time::timeout(Duration::from_secs(4), &mut failure)
                .await
                .is_err()
        );
        tokio::time::timeout(Duration::from_secs(2), failure)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn failed_recovery_binds_keep_the_same_backoff() {
        struct Busy;
        impl DirectUdp for Busy {
            fn bind(&self, _: bool, _: u16) -> io::Result<Option<DirectSocket>> {
                Err(io::ErrorKind::AddrInUse.into())
            }
        }
        let mut a = side(1);
        a.magic.binder = Some(Arc::new(Busy));
        let now = Instant::now();
        a.magic.recover_socket(now);
        let retry = now + ERROR_REBIND_INTERVAL;
        assert_eq!(a.magic.next_deadline(now), Some(retry));
        a.magic.tick(retry, &mut Vec::new());
        assert_eq!(
            a.magic.next_deadline(retry),
            Some(retry + ERROR_REBIND_INTERVAL)
        );
    }

    #[cfg(target_os = "macos")]
    #[allow(unsafe_code)]
    #[tokio::test]
    async fn defunct_udp_recovers_direct_on_loopback() {
        const CHILD: &str = "RIVULET_DEFUNCT_TEST_CHILD";
        const NAME: &str = "magicsock::tests::defunct_udp_recovers_direct_on_loopback";
        if std::env::var_os(CHILD).is_none() {
            // The operation affects every socket in the calling process.
            // Isolate it from the test harness's other concurrently running tests.
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", NAME])
                .env(CHILD, "1")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        assert!(std::env::args().any(|arg| arg == "--exact"));
        assert!(std::env::args().any(|arg| arg == NAME));
        let mut a = side(1);
        let old = a
            .magic
            .sockets
            .as_ref()
            .unwrap()
            .out
            .sockets()
            .v4
            .as_ref()
            .unwrap()
            .clone();
        unsafe extern "C" {
            fn pid_shutdown_sockets(pid: i32, level: i32) -> i32;
        }
        // SAFETY: the PID belongs to this isolated test process; the two scalar
        // arguments request SHUTDOWN_SOCKET_LEVEL_DISCONNECT_ALL on its sockets.
        let result = unsafe { pid_shutdown_sockets(std::process::id() as i32, 2) };
        assert_eq!(result, 0);
        // The reader wakes the data plane even if nobody sends any packets.
        tokio::time::timeout(Duration::from_secs(2), a.magic.socket_failure())
            .await
            .unwrap();
        a.magic.recover_socket(Instant::now());
        let mut b = side(2);
        let now = Instant::now();
        a.magic.set_peers([&peer_of(&b, vec![port(&b)])], now);
        b.magic.set_peers([&peer_of(&a, vec![port(&a)])], now);
        assert!(old.try_send(port(&b), b"old", 3).is_err());
        let mut derp = Vec::new();
        a.magic.route(&b.node, now, &mut derp);
        pump(&mut a, &mut b, derp, Vec::new()).await;
        assert_eq!(
            a.magic.peers[&b.node].path.direct(Instant::now()),
            Some(port(&b))
        );
        // A late error on the old socket cannot report the new one as dead.
        assert!(!a.magic.sockets.as_ref().unwrap().failed.is_cancelled());
    }

    #[tokio::test]
    async fn idle_peers_wake_the_path_layer_only_for_the_restun_decision() {
        let mut a = side(1);
        let b = side(2);
        let start = Instant::now();
        a.magic.set_peers([&peer_of(&b, vec![port(&b)])], start);
        // The endpoints are known and nothing new needs probing.
        a.magic.report.endpoints = vec![(port(&a), EndpointType::Local)];
        a.magic.rebound = false;
        let mut derp = Vec::new();
        let mut now = start;
        let mut wakes = 0;
        let end = start + Duration::from_secs(600);
        while let Some(at) = a.magic.next_deadline(now) {
            if at > end {
                break;
            }
            now = now.max(at);
            a.magic.tick(now, &mut derp);
            wakes += 1;
            assert!(a.magic.netcheck.is_none(), "a netcheck while idle");
            assert!(
                a.magic.next_deadline(now) > Some(now),
                "the deadline did not move"
            );
        }
        // Once at the start, then every 20 s (Go's periodic re-STUN).
        assert_eq!(wakes, 1 + 600 / RESTUN.0.as_secs());
        assert!(derp.is_empty());
        // A packet to the peer starts discovery and the heartbeat, which
        // the deadline brings in time.
        a.magic.route(&b.node, now, &mut derp);
        assert!(a.magic.next_deadline(now) <= Some(now + crate::path::HEARTBEAT));
    }

    /// A region slower than the first resend (Johannesburg from a phone in
    /// China) is measured from the request its answer belongs to.
    #[tokio::test]
    async fn a_slow_stun_answer_counts_from_its_own_request() {
        const ROUND_TRIP: Duration = Duration::from_millis(600);
        let server = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let addr = server.local_addr().unwrap();
        tokio::spawn(async move {
            let mut buf = [0; 1500];
            loop {
                let (_, from) = server.recv_from(&mut buf).await.unwrap();
                let tx: stun::TxId = buf[8..20].try_into().unwrap();
                let server = server.clone();
                tokio::spawn(async move {
                    sleep(ROUND_TRIP).await;
                    let answer = stun::response(&tx, from);
                    server.send_to(&answer, from).await.unwrap();
                });
            }
        });
        let a = side(1);
        let socket = a
            .magic
            .sockets
            .as_ref()
            .unwrap()
            .out
            .sockets()
            .get(addr)
            .unwrap();
        let (_, rtt) = probe(socket.clone(), addr, a.magic.waiters.clone())
            .await
            .unwrap();
        assert!(rtt >= ROUND_TRIP, "{rtt:?}");
        assert!(a.magic.waiters.lock().unwrap().is_empty());
    }

    #[test]
    fn only_mappings_that_lead_here_are_endpoints() {
        let addr = |port: u16| SocketAddr::from(([203, 0, 113, 5], port));
        let seen = |ports: &[(u16, u64)]| {
            let mapped = ports
                .iter()
                .map(|(port, rtt)| (addr(*port), Duration::from_millis(*rtt)))
                .collect();
            global_addresses(mapped)
        };
        assert_eq!(seen(&[]), []);
        assert_eq!(seen(&[(1, 90), (1, 20), (1, 50)]), [addr(1)]);
        // A mapping per destination: the nearest server's stands for all.
        assert_eq!(seen(&[(1, 90), (2, 20), (3, 50)]), [addr(2)]);
        assert_eq!(
            seen(&[(1, 90), (2, 20), (3, 50), (3, 60)]),
            [addr(2), addr(3)]
        );
    }

    /// Behind a NAT with a mapping per destination every netcheck finds the
    /// endpoints a little different. The direct path in use works or not
    /// regardless, and the control server hears of each address once.
    #[tokio::test]
    async fn other_endpoints_leave_the_direct_path_alone() {
        let (mut a, mut b) = (side(1), side(2));
        let now = Instant::now();
        a.magic.set_peers([&peer_of(&b, vec![port(&b)])], now);
        b.magic.set_peers([&peer_of(&a, vec![port(&a)])], now);
        let mut derp = Vec::new();
        a.magic.route(&b.node, now, &mut derp);
        pump(&mut a, &mut b, std::mem::take(&mut derp), Vec::new()).await;
        let now = Instant::now();
        assert!(a.magic.direct_paths(now).contains_key(&b.node));
        let local = (port(&a), EndpointType::Local);
        let mapped = |p: u16| (SocketAddr::from(([203, 0, 113, 5], p)), EndpointType::Stun);
        let report = |endpoints: &[(SocketAddr, EndpointType)]| NetReport {
            endpoints: endpoints.to_vec(),
            ..NetReport::default()
        };
        assert!(
            a.magic
                .on_report(report(&[mapped(1), local]), now, &mut derp)
        );
        // The same in another order is no news.
        assert!(
            !a.magic
                .on_report(report(&[local, mapped(1)]), now, &mut derp)
        );
        // Another mapping joins the first, which may be back next time.
        assert!(
            a.magic
                .on_report(report(&[mapped(2), local]), now, &mut derp)
        );
        for p in [1, 2, 1] {
            assert!(
                !a.magic
                    .on_report(report(&[mapped(p), local]), now, &mut derp)
            );
        }
        assert_eq!(a.magic.report.endpoints.len(), 3);
        assert!(a.magic.direct_paths(now).contains_key(&b.node));
        // Not found for long, it is gone.
        let later = now + MAPPED_AGE;
        assert!(
            a.magic
                .on_report(report(&[mapped(3), local]), later, &mut derp)
        );
        assert_eq!(a.magic.report.endpoints, [mapped(3), local]);
    }

    /// The netchecks between full ones time the home region too, however
    /// many are faster.
    #[tokio::test]
    async fn every_netcheck_times_the_home_region() {
        let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let stun_port = i32::from(server.local_addr().unwrap().port());
        tokio::spawn(async move {
            let mut buf = [0; 1500];
            loop {
                let (_, from) = server.recv_from(&mut buf).await.unwrap();
                let tx: stun::TxId = buf[8..20].try_into().unwrap();
                let answer = stun::response(&tx, from);
                server.send_to(&answer, from).await.unwrap();
            }
        });
        let mut a = side(1);
        let now = Instant::now();
        for region_id in 1..=6 {
            let node = DerpNode {
                ipv4: "127.0.0.1".into(),
                stun_port,
                ..DerpNode::default()
            };
            a.magic.derp_map.regions.insert(
                region_id,
                DerpRegion {
                    region_id,
                    nodes: vec![node],
                    ..DerpRegion::default()
                },
            );
            let latency = f64::from(region_id) / 100.0;
            let latencies = &mut a.magic.report.latency;
            latencies.insert(format!("{region_id}-v4"), latency);
        }
        a.magic.last_full_netcheck = Some(now);
        a.magic.set_home(Some(5));
        a.magic.start_netcheck(now);
        let (_, report) = tokio::time::timeout(Duration::from_secs(5), a.reports.recv())
            .await
            .unwrap()
            .unwrap();
        let timed: Vec<_> = report.latency.keys().map(String::as_str).collect();
        assert_eq!(timed, ["1-v4", "2-v4", "3-v4", "5-v4"]);
    }

    #[tokio::test]
    async fn netcheck_against_a_stun_server() {
        // A STUN server on loopback that answers with a fixed mapping.
        let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let server_addr = server.local_addr().unwrap();
        tokio::spawn(async move {
            let mut buf = [0; 1500];
            loop {
                let (n, from) = server.recv_from(&mut buf).await.unwrap();
                let tx: stun::TxId = buf[8..20].try_into().unwrap();
                assert!(n >= 20);
                let mapped: SocketAddr = format!("203.0.113.5:{}", from.port()).parse().unwrap();
                server
                    .send_to(&stun::response(&tx, mapped), from)
                    .await
                    .unwrap();
            }
        });
        let mut a = side(1);
        let map = DerpMap {
            home_params: None,
            regions: [(
                1,
                DerpRegion {
                    region_id: 1,
                    nodes: vec![DerpNode {
                        ipv4: "127.0.0.1".into(),
                        stun_port: i32::from(server_addr.port()),
                        ..DerpNode::default()
                    }],
                    ..DerpRegion::default()
                },
            )]
            .into_iter()
            .collect(),
        };
        // A first netcheck before any DERP map found only a local address,
        // and no peer is active: the new map still gets probed at once.
        let now = Instant::now();
        let mut derp = Vec::new();
        a.magic.tick(now, &mut derp);
        let (_, early) = tokio::time::timeout(Duration::from_secs(5), a.reports.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(early.latency.is_empty());
        a.magic.on_report(early, now, &mut derp);
        a.magic.report.endpoints = vec![(port(&a), EndpointType::Local)];
        let now = Instant::now();
        a.magic.set_derp_map(&map, now);
        a.magic.tick(now, &mut derp);
        let (_, report) = tokio::time::timeout(Duration::from_secs(5), a.reports.recv())
            .await
            .unwrap()
            .unwrap();
        let local = port(&a);
        assert_eq!(
            report.endpoints,
            [
                (
                    SocketAddr::new([203, 0, 113, 5].into(), local.port()),
                    EndpointType::Stun
                ),
                (local, EndpointType::Local)
            ]
        );
        assert_eq!(report.working_udp, Some(true));
        assert!(report.latency.contains_key("1-v4"));
        assert!(a.magic.on_report(report.clone(), now, &mut derp));
        // The same again is not news.
        assert!(!a.magic.on_report(report, now, &mut derp));
        let _ = &mut a.received;
    }

    /// Runs `ip` (or another command) and fails the test if it fails.
    #[cfg(target_os = "linux")]
    fn run(program: &str, args: &[&str]) -> String {
        let output = std::process::Command::new(program)
            .args(args)
            .output()
            .expect("command runs");
        assert!(
            output.status.success(),
            "{program} {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    #[cfg(target_os = "linux")]
    fn echo_request(src: [u8; 4], dst: [u8; 4], seq: u16) -> Vec<u8> {
        fn checksum(data: &[u8]) -> u16 {
            let mut sum: u32 = data
                .chunks(2)
                .map(|c| u32::from(u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)])))
                .sum();
            while sum > 0xffff {
                sum = (sum & 0xffff) + (sum >> 16);
            }
            !(sum as u16)
        }
        let mut icmp = vec![8, 0, 0, 0, 0x12, 0x34];
        icmp.extend_from_slice(&seq.to_be_bytes());
        icmp.extend_from_slice(b"wireguard-only");
        let sum = checksum(&icmp);
        icmp[2..4].copy_from_slice(&sum.to_be_bytes());
        let mut packet = vec![0x45, 0];
        packet.extend_from_slice(&((20 + icmp.len()) as u16).to_be_bytes());
        packet.extend_from_slice(&[0, 0, 0x40, 0, 64, 1, 0, 0]);
        packet.extend_from_slice(&src);
        packet.extend_from_slice(&dst);
        let sum = checksum(&packet);
        packet[10..12].copy_from_slice(&sum.to_be_bytes());
        packet.extend_from_slice(&icmp);
        packet
    }

    /// A WireGuard-only peer (as a VPN provider's exit node is) played by
    /// kernel WireGuard in a network namespace of its own: the path layer
    /// sends straight to its endpoint without disco or DERP, and the
    /// masquerade address it assigns is used as the source.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "needs root and kernel WireGuard (wireguard-tools); run in the sandbox-bench VM"]
    fn wireguard_only_peer_against_kernel_wireguard() {
        use crate::{
            masq::Masq,
            wireguard::{Device, Output, PeerConfig},
        };
        use base64ct::{Base64, Encoding};
        const NS: &str = "tsn-wgonly";
        struct Namespace;
        impl Drop for Namespace {
            fn drop(&mut self) {
                let _ = std::process::Command::new("ip")
                    .args(["netns", "del", NS])
                    .status();
            }
        }
        let _ = std::process::Command::new("ip")
            .args(["netns", "del", NS])
            .output();
        run("ip", &["netns", "add", NS]);
        let _namespace = Namespace;
        let kernel = PrivateKey::generate();
        let ours = PrivateKey::generate();
        let dir = tempfile::tempdir().unwrap();
        let key_file = dir.path().join("wg.key");
        std::fs::write(&key_file, Base64::encode_string(kernel.as_bytes())).unwrap();
        let in_ns = |args: &[&str]| {
            let mut all = vec!["netns", "exec", NS];
            all.extend_from_slice(args);
            run("ip", &all);
        };
        in_ns(&["ip", "link", "set", "lo", "up"]);
        in_ns(&["ip", "link", "add", "wg0", "type", "wireguard"]);
        in_ns(&[
            "wg",
            "set",
            "wg0",
            "listen-port",
            "51820",
            "private-key",
            key_file.to_str().unwrap(),
            "peer",
            &Base64::encode_string(&ours.public()),
            "allowed-ips",
            "10.64.0.2/32",
        ]);
        in_ns(&["ip", "addr", "add", "100.100.0.1/32", "dev", "wg0"]);
        in_ns(&["ip", "link", "set", "wg0", "up"]);
        in_ns(&["ip", "route", "add", "10.64.0.2/32", "dev", "wg0"]);

        let kernel_key = NodePublic(kernel.public());
        std::thread::spawn(move || {
            let netns = std::fs::File::open(format!("/run/netns/{NS}")).unwrap();
            rustix::thread::move_into_link_name_space(
                std::os::fd::AsFd::as_fd(&netns),
                Some(rustix::thread::LinkNameSpaceType::Network),
            )
            .unwrap();
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async move {
                let (udp, mut received) = mpsc::channel(64);
                let (report, _reports) = mpsc::channel(1);
                let binder: Arc<dyn DirectUdp> =
                    Arc::new(rivulet_transport::EgressPolicy::default());
                let mut magic = Magic::new(PrivateKey::generate(), Some(binder), true, udp, report);
                magic.set_node_key(NodePublic::of(&ours));
                let now = Instant::now();
                magic.set_enabled(true, now);
                let endpoint: SocketAddr = "127.0.0.1:51820".parse().unwrap();
                let peer = TailNode {
                    key: kernel_key,
                    is_wire_guard_only: true,
                    endpoints: vec![endpoint],
                    addresses: vec!["100.100.0.1/32".parse().unwrap()],
                    masq_v4: Some("10.64.0.2".parse().unwrap()),
                    ..TailNode::default()
                };
                magic.set_peers([&peer], now);
                let mut device = Device::new(ours);
                device.set_peers([PeerConfig::new(
                    kernel_key,
                    vec!["100.100.0.1/32".parse().unwrap()],
                )]);
                let masq = Masq {
                    v4: peer.masq_v4,
                    v6: None,
                };
                let me = (Some("100.64.0.1".parse().unwrap()), None);
                let mut derp = Vec::new();
                let deadline = Instant::now() + Duration::from_secs(15);
                for seq in 0.. {
                    assert!(
                        Instant::now() < deadline,
                        "no echo reply through kernel WireGuard"
                    );
                    let mut packet = echo_request([100, 64, 0, 1], [100, 100, 0, 1], seq);
                    masq.outgoing(&mut packet);
                    let mut outputs = device.send(&packet, Instant::now()).unwrap();
                    let wait = Instant::now() + Duration::from_secs(1);
                    while Instant::now() < wait {
                        for output in std::mem::take(&mut outputs) {
                            match output {
                                Output::Datagram { peer, data } => {
                                    let route = magic.route(&peer, Instant::now(), &mut derp);
                                    assert_eq!(
                                        route,
                                        Route {
                                            udp: Some(endpoint),
                                            derp: false
                                        }
                                    );
                                    magic.send_udp(endpoint, &data);
                                    magic.flush_udp(false);
                                }
                                Output::Packet { peer, mut packet } => {
                                    assert_eq!(peer, kernel_key);
                                    masq.incoming(&mut packet, me);
                                    if packet[9] == 1 && packet[20] == 0 {
                                        assert_eq!(&packet[12..16], &[100, 100, 0, 1]);
                                        assert_eq!(&packet[16..20], &[100, 64, 0, 1]);
                                        assert!(derp.is_empty(), "nothing over DERP");
                                        eprintln!(
                                            "echo reply through kernel WireGuard (seq {seq})"
                                        );
                                        return;
                                    }
                                }
                                Output::Reply { .. } => {}
                            }
                        }
                        let Ok(Some(datagram)) =
                            tokio::time::timeout(Duration::from_millis(200), received.recv()).await
                        else {
                            continue;
                        };
                        let Incoming::WireGuard(from) =
                            magic.on_udp(datagram.from, &datagram.data, Instant::now(), &mut derp)
                        else {
                            panic!("not WireGuard");
                        };
                        magic.flush_udp(false);
                        assert_eq!(from, Some(kernel_key));
                        outputs = device.receive(kernel_key, &datagram.data, Instant::now());
                    }
                }
            });
        })
        .join()
        .unwrap();
    }
}
