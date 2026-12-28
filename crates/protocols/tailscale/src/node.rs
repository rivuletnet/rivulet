//! A running tailnet node: logs in, follows the network map and moves
//! WireGuard packets over direct UDP paths and DERP.
//!
//! Two tasks share the work. The control task keeps a ts2021 session open:
//! it registers (with an auth key or through a login URL), streams the
//! network map, re-registers with a new node key when the old one expires,
//! and tells the server which DERP region is home. The data task owns the
//! WireGuard device and the DERP connections: it encrypts packets the caller
//! sends, decrypts what peers send, and keeps a connection to the home region
//! plus short-lived ones to regions where peers live. Its path layer
//! ([`magicsock`](crate::magicsock)) finds direct UDP paths and says, per
//! packet, whether it goes over UDP, DERP or both. It has no fixed beat:
//! after each event it sleeps until the earliest deadline of what it keeps
//! (WireGuard's timers, heartbeats, netchecks, DERP reconnects and idle
//! closing), so an idle node does not wake.
use crate::{
    Error,
    control::{ControlClient, ControlUrl, fetch_server_key},
    derp::{self, DerpConnection, Feed, Received},
    dial::Connector,
    disco,
    key::{DiscoPublic, MachinePublic, NodePublic, PrivateKey},
    magicsock::{DerpOut, DiscoPong, Incoming, Magic, NetReport, UdpReceived},
    masq::Masq,
    netmap::Netmap,
    portmap::PortMapper,
    state::{MapStore, State, StateDir},
    tailcfg::{
        CAPABILITY_VERSION, DerpMap, Hostinfo, MapRequest, RegionId, RegisterAuth, RegisterRequest,
    },
    wireguard::{Device, Output, PeerConfig, PeerStats},
};
use ipnet::IpNet;
use rivulet_core::{
    buf::BufPool,
    cancel::CancellationToken,
    component::{Dialer, DirectUdp},
    tag::Tag,
};
use rivulet_tls::{ChromeProfile, ClientConfig};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fmt,
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
    time::{sleep, timeout},
};

/// A map session that sends nothing for this long is considered dead, as
/// in Go's client.
const MAP_WATCHDOG: Duration = Duration::from_secs(120);
/// Connections to regions other than home close after this much idle time.
const DERP_IDLE: Duration = Duration::from_secs(60);
const MAX_BACKOFF: Duration = Duration::from_secs(30);
/// What [`Status::last_error`] starts with when the home relay is the
/// trouble.
const RELAY_ERROR: &str = "relay";
/// The longest the control server may take over a request it answers at
/// once: a registration that waits for nobody, an update.
const CONTROL_ANSWER: Duration = Duration::from_secs(30);
/// The longest wait a rate-limiting server gets (Go's `maxRetryWindow`).
const MAX_RETRY_AFTER: Duration = Duration::from_secs(300);
/// The longest wait between login follow-ups that the server answers at
/// once without progress, as in Go's client.
const MAX_FOLLOWUP_BACKOFF: Duration = Duration::from_secs(30);
/// A follow-up answered faster than this did not wait for the user.
const FOLLOWUP_QUICK: Duration = Duration::from_secs(1);
const CHANNEL: usize = 1024;
/// Outgoing packets taken in one go, so their datagrams can share sends.
const OUTBOUND_BATCH: usize = 64;
/// Arrivals taken in one go: looking at everything else the data task waits
/// for costs more than opening a datagram.
const INBOUND_BATCH: usize = 64;
/// Frames kept for a DERP region while its connection is being set up, as
/// Tailscale's magicsock buffers them; more are dropped.
const DERP_CONNECTING_FRAMES: usize = 32;
/// While anything happens (packets, DERP and disco messages, netchecks),
/// at most how often the data task runs all its timers and publishes what
/// it reports: traffic statistics, latencies, direct paths, active peers.
/// When nothing happens it does not run on this beat but sleeps until the
/// next deadline of what it keeps (see `DataPlane::next_deadline`).
const TICK: Duration = Duration::from_millis(500);
/// How long the network must stay unchanged before DERP and the control
/// connection are opened again, so that a flapping network does not make
/// them reconnect over and over.
const RELINK_QUIET: Duration = Duration::from_secs(1);

/// What a node needs to join a tailnet.
#[derive(Clone)]
pub struct NodeConfig {
    /// The component's name, used for its outbound connections.
    pub tag: Tag,
    /// The control server.
    pub control_url: ControlUrl,
    /// Where the keys are kept across restarts.
    pub state_dir: PathBuf,
    /// The device name to register.
    pub hostname: String,
    /// A pre-authorized key, used when registering a new node key.
    pub auth_key: Option<String>,
    /// Register as an ephemeral node, removed once it goes offline.
    pub ephemeral: bool,
    /// Extra CA certificates (PEM) to trust for the control server and
    /// DERP, on top of the Chrome root store; for private deployments and
    /// tests.
    pub extra_ca_pem: Option<Vec<u8>>,
    /// Route to the subnets peers publish, not just to their addresses.
    pub accept_routes: bool,
    /// The peer that carries traffic outside the tailnet: its name or
    /// tailnet address (see [`crate::exit`]).
    pub exit_node: Option<String>,
    /// Prefixes this node offers to route for the tailnet (subnets, plus
    /// the default routes for an exit node).
    pub routable_ips: Vec<IpNet>,
    /// ACL tags this node asks for.
    pub request_tags: Vec<String>,
    /// The software version reported to the control server.
    pub version: String,
    /// Look for direct UDP paths to peers (`direct`); off, every packet
    /// goes through DERP and no UDP socket is opened.
    pub direct: bool,
    /// Where direct UDP sockets come from; without it there are no direct
    /// paths.
    pub direct_udp: Option<Arc<dyn DirectUdp>>,
    /// The port of the direct UDP sockets (`listen_port`); 0 for an
    /// ephemeral one.
    pub listen_port: u16,
    /// How to reach the router's UPnP service (the engine's direct
    /// outbound, which may be replaced at runtime); without it, a plain TCP
    /// connection.
    pub lan_dialer: Option<Arc<std::sync::RwLock<Arc<dyn Dialer>>>>,
}

impl fmt::Debug for NodeConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NodeConfig")
            .field("tag", &self.tag)
            .field("control_url", &self.control_url)
            .field("state_dir", &self.state_dir)
            .field("hostname", &self.hostname)
            .field("auth_key", &self.auth_key.as_ref().map(|_| ".."))
            .field("ephemeral", &self.ephemeral)
            .field("accept_routes", &self.accept_routes)
            .field("exit_node", &self.exit_node)
            .field("routable_ips", &self.routable_ips)
            .field("request_tags", &self.request_tags)
            .field("direct", &self.direct)
            .finish_non_exhaustive()
    }
}

/// Where the node stands with the control server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Login {
    /// Not logged in yet.
    Starting,
    /// A user must open this URL to approve the node.
    NeedsLogin {
        /// The login URL.
        url: String,
    },
    /// The node key is registered, but the tailnet requires an admin to
    /// approve new devices and has not yet. The node follows the network
    /// map meanwhile and logs in once its own entry says it is authorized.
    NeedsApproval,
    /// The node key is registered and authorized.
    LoggedIn,
}

/// A snapshot of the node's state.
#[derive(Clone, Debug)]
pub struct Status {
    /// Login state.
    pub login: Login,
    /// The machine key's public half.
    pub machine_key: MachinePublic,
    /// The current node key, once there is one.
    pub node_key: Option<NodePublic>,
    /// Whether the current control stream has delivered an authorized network
    /// map. Without it the last one stays in use.
    pub map_connected: bool,
    /// The latest network map.
    pub netmap: Option<Arc<Netmap>>,
    /// The home DERP region, once chosen.
    pub home_derp: Option<RegionId>,
    /// The last error, cleared when things work again. It reads
    /// `<category>: <detail>`, the category being `control`, `relay` or
    /// `state`.
    pub last_error: Option<String>,
    /// Result of checking a pre-sleep relay session.
    pub wake_relay: Option<rivulet_core::reason::Reason>,
    /// Peers with a WireGuard session that can carry data now.
    pub active_peers: Arc<BTreeSet<NodePublic>>,
    /// Peers reached over a direct UDP path now, with its address; the
    /// others go through DERP.
    pub direct_paths: Arc<BTreeMap<NodePublic, SocketAddr>>,
}

/// Settings that change without restarting the node.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Live {
    accept_routes: bool,
    auth_key: Option<String>,
    exit_node: Option<String>,
    /// What the control server learns through `Hostinfo`.
    advertised: Advertised,
    direct: bool,
    /// The port of the direct UDP sockets; 0 for an ephemeral one.
    listen_port: u16,
}

/// What this node offers the tailnet, reported in `Hostinfo`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Advertised {
    routable_ips: Vec<IpNet>,
    request_tags: Vec<String>,
    /// Services such as the peerAPI.
    services: Vec<crate::tailcfg::Service>,
}

struct Shared {
    config: NodeConfig,
    connector: Connector,
    state_dir: StateDir,
    disco_private: PrivateKey,
    disco: DiscoPublic,
    cancel: CancellationToken,
    status: watch::Sender<Status>,
    /// The node key the data plane uses.
    node_key: watch::Sender<Option<PrivateKey>>,
    netmap: watch::Sender<Option<Arc<Netmap>>>,
    home: watch::Sender<Option<RegionId>>,
    /// The latest netcheck: endpoints and network conditions.
    net: watch::Sender<NetReport>,
    live: watch::Sender<Live>,
    /// Opens the first control session once the endpoint can use its dialer.
    control_ready: tokio::sync::Notify,
    /// Ends a wait before the next control attempt.
    kick: tokio::sync::Notify,
    /// The system's network changed: the control connection opened before
    /// may be dead, so it is opened again.
    relink: tokio::sync::Notify,
    /// The engine says the network may have changed: the data task looks
    /// whether its sockets must be bound again.
    network: tokio::sync::Notify,
    wake_epoch: std::sync::atomic::AtomicU64,
    wake_probe: std::sync::atomic::AtomicBool,
    /// Traffic and handshakes per peer, refreshed within [`TICK`] of a
    /// change.
    stats: std::sync::Mutex<Arc<HashMap<NodePublic, PeerStats>>>,
    /// Round trips of the peers in use: of the direct path, else over
    /// DERP; refreshed within [`TICK`] of a change.
    latencies: std::sync::Mutex<Arc<HashMap<NodePublic, Duration>>>,
    /// How often the data task ran its timers, for tests.
    timer_runs: std::sync::atomic::AtomicU64,
    /// Disco pings for the data task to send.
    disco_pings: mpsc::Sender<(NodePublic, oneshot::Sender<DiscoPong>)>,
    /// Pings of the other kinds (TSMP, ICMP, peerAPI), which go through the
    /// endpoint's stack; for the control server's `PingRequest`.
    pinger: std::sync::OnceLock<Arc<dyn crate::ping::Pinger>>,
}

impl Shared {
    fn set_error(&self, error: Option<String>) {
        self.status.send_if_modified(|s| {
            let changed = s.last_error != error;
            s.last_error.clone_from(&error);
            changed
        });
    }

    fn hostinfo(&self) -> Hostinfo {
        let os = match std::env::consts::OS {
            "macos" => "macOS",
            "ios" => "iOS",
            other => other,
        };
        let advertised = self.live.borrow().advertised.clone();
        Hostinfo {
            ipn_version: self.config.version.clone(),
            os: os.to_owned(),
            os_version: String::new(),
            hostname: self.config.hostname.clone(),
            app: "rivulet".to_owned(),
            routable_ips: advertised.routable_ips,
            request_tags: advertised.request_tags,
            net_info: {
                let home = *self.home.borrow();
                let net = self.net.borrow();
                (home.is_some() || *net != NetReport::default())
                    .then(|| net.net_info(home.unwrap_or(0)))
            },
            services: advertised.services,
        }
    }

    /// This node's endpoints and their kinds, for a map request.
    fn endpoints(&self) -> (Vec<SocketAddr>, Vec<i32>) {
        self.net
            .borrow()
            .endpoints
            .iter()
            .map(|(addr, kind)| (*addr, *kind as i32))
            .unzip()
    }
}

/// Changes the services a node reports; see [`Node::services`].
#[derive(Clone)]
pub(crate) struct ServiceReporter(Arc<Shared>);

impl ServiceReporter {
    /// Reports `services` from now on; a change is sent to the control
    /// server at once.
    pub(crate) fn set(&self, services: Vec<crate::tailcfg::Service>) {
        self.0.live.send_if_modified(|l| {
            std::mem::replace(&mut l.advertised.services, services.clone()) != services
        });
    }
}

/// A tailnet node. Dropping it stops it.
pub struct Node {
    shared: Arc<Shared>,
    outbound: mpsc::Sender<Vec<u8>>,
    inbound: Option<mpsc::Receiver<Vec<u8>>>,
    tasks: [JoinHandle<()>; 3],
}

impl fmt::Debug for Node {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Node")
            .field("config", &self.shared.config)
            .finish_non_exhaustive()
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        self.shared.cancel.cancel();
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// The runtime's clock, which tests pause and advance; the data task keeps
/// its time by it.
pub(crate) fn clock() -> Instant {
    tokio::time::Instant::now().into_std()
}

pub(crate) fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

impl Node {
    pub(crate) fn estimated_bytes(&self) -> usize {
        let map = self.shared.netmap.borrow().clone();
        // The data task owns the path and tunnel tables. Estimate them
        // from its published peer list without waking it on a sample.
        let peers = self.peer_stats();
        let mut bytes = size_of::<Shared>()
            + size_of::<DataPlane>()
            + peers.capacity() * size_of::<(NodePublic, PeerStats)>()
            + peers.len() * (Device::peer_entry_bytes() + Magic::peer_entry_bytes())
            + self.peer_latencies().capacity() * size_of::<(NodePublic, Duration)>();
        if let Some(map) = map {
            bytes += size_of::<Netmap>();
            for peer in map.peers.values() {
                bytes += size_of_val(peer)
                    + peer.name.capacity()
                    + peer.stable_id.capacity()
                    + peer.endpoints.capacity() * size_of::<SocketAddr>()
                    + (peer.addresses.capacity()
                        + peer.primary_routes.capacity()
                        + peer.allowed_ips.as_ref().map_or(0, Vec::capacity))
                        * size_of::<IpNet>();
            }
            for region in map.derp_map.regions.values() {
                bytes += size_of_val(region) + size_of_val(region.nodes.as_slice());
            }
        }
        bytes
    }

    /// Loads (or creates) the keys and starts logging in. Returns at once;
    /// follow [`Node::status`] for progress. Every connection goes through
    /// `dialer`.
    pub fn start(
        config: NodeConfig,
        dialer: Arc<dyn Dialer>,
        pool: BufPool,
    ) -> Result<Self, Error> {
        let node = Self::prepare(config, dialer, pool)?;
        node.start_control();
        Ok(node)
    }

    /// Builds a node whose first control connection waits for activation.
    pub(crate) fn prepare(
        config: NodeConfig,
        dialer: Arc<dyn Dialer>,
        pool: BufPool,
    ) -> Result<Self, Error> {
        let mut tls = ClientConfig::builder(ChromeProfile::v154()).alpn(&[b"http/1.1"]);
        if let Some(pem) = &config.extra_ca_pem {
            tls = tls
                .add_ca_pem(pem)
                .map_err(|e| Error::Config(format!("extra CA: {e}")))?;
        }
        let tls = tls
            .build()
            .map_err(|e| Error::Config(format!("TLS: {e}")))?;
        let state_dir = StateDir::open(&config.state_dir)?;
        let state = state_dir.load()?;
        let status = Status {
            login: Login::Starting,
            machine_key: MachinePublic::of(&state.machine),
            node_key: state.node.as_ref().map(NodePublic::of),
            map_connected: false,
            netmap: None,
            home_derp: None,
            last_error: None,
            wake_relay: None,
            active_peers: Arc::default(),
            direct_paths: Arc::default(),
        };
        let disco_private = PrivateKey::generate();
        let (disco_pings, disco_pings_rx) = mpsc::channel(16);
        let shared = Arc::new(Shared {
            live: watch::channel(Live {
                accept_routes: config.accept_routes,
                auth_key: config.auth_key.clone(),
                exit_node: config.exit_node.clone(),
                advertised: Advertised {
                    routable_ips: config.routable_ips.clone(),
                    request_tags: config.request_tags.clone(),
                    services: Vec::new(),
                },
                direct: config.direct,
                listen_port: config.listen_port,
            })
            .0,
            control_ready: tokio::sync::Notify::new(),
            kick: tokio::sync::Notify::new(),
            relink: tokio::sync::Notify::new(),
            network: tokio::sync::Notify::new(),
            wake_epoch: 0.into(),
            wake_probe: true.into(),
            stats: std::sync::Mutex::default(),
            latencies: std::sync::Mutex::default(),
            timer_runs: std::sync::atomic::AtomicU64::new(0),
            disco_pings,
            pinger: std::sync::OnceLock::new(),
            connector: Connector {
                dialer: Arc::new(std::sync::RwLock::new(dialer)),
                tag: config.tag.clone(),
                pool,
                tls,
            },
            config,
            state_dir,
            disco: DiscoPublic::of(&disco_private),
            disco_private,
            cancel: CancellationToken::new(),
            status: watch::channel(status).0,
            node_key: watch::channel(None).0,
            netmap: watch::channel(None).0,
            home: watch::channel(None).0,
            net: watch::channel(NetReport::default()).0,
        });
        let (outbound, outbound_rx) = mpsc::channel(CHANNEL);
        let (inbound_tx, inbound) = mpsc::channel(CHANNEL);
        let control = tokio::spawn(control_loop(shared.clone(), state));
        let data = tokio::spawn(data_loop(
            shared.clone(),
            outbound_rx,
            inbound_tx,
            disco_pings_rx,
        ));
        Ok(Self {
            outbound,
            inbound: Some(inbound),
            tasks: [control, data, tokio::spawn(expiry_loop(shared.clone()))],
            shared,
        })
    }

    /// Releases the initial wait. Reusing an active node keeps its session.
    pub(crate) fn start_control(&self) {
        self.shared.control_ready.notify_one();
    }

    /// The network may have changed (the engine's notice, see
    /// `Dialer::network_changed`): the direct sockets are bound again at
    /// once if sockets bound now would leave differently.
    pub fn network_changed(&self) {
        self.shared.network.notify_one();
    }

    /// A relay session can silently stop working while the default interface stays up.
    pub fn system_resumed(&self) {
        use std::sync::atomic::Ordering;
        if !self.direct() && self.shared.wake_probe.load(Ordering::Relaxed) {
            self.shared.wake_epoch.fetch_add(1, Ordering::Relaxed);
        }
        self.network_changed();
    }

    pub(crate) fn set_wake_probe(&self, enabled: bool) {
        self.shared
            .wake_probe
            .store(enabled, std::sync::atomic::Ordering::Relaxed);
    }

    /// Pings `peer` with disco over its direct path and DERP at once;
    /// answers with the first pong.
    pub(crate) async fn disco_ping(&self, peer: NodePublic) -> Result<DiscoPong, String> {
        let (reply, pong) = oneshot::channel();
        self.shared
            .disco_pings
            .send((peer, reply))
            .await
            .map_err(|_| "the node stopped".to_owned())?;
        pong.await
            .map_err(|_| "no disco pong (timed out)".to_owned())
    }

    /// Answers the control server's pings of the other kinds with `pinger`.
    pub(crate) fn set_pinger(&self, pinger: Arc<dyn crate::ping::Pinger>) {
        let _ = self.shared.pinger.set(pinger);
    }

    /// The node's state, updated as it changes.
    pub fn status(&self) -> watch::Receiver<Status> {
        self.shared.status.subscribe()
    }

    /// Queues an IP packet for the peer that owns its destination. Fails
    /// when the queue is full.
    pub fn send(&self, packet: Vec<u8>) -> Result<(), Error> {
        self.outbound
            .try_send(packet)
            .map_err(|_| Error::Io(std::io::ErrorKind::WouldBlock.into()))
    }

    /// The next IP packet from a peer, or `None` once the node stopped (or
    /// the packets were taken with [`Node::take_packets`]).
    pub async fn recv(&mut self) -> Option<Vec<u8>> {
        self.inbound.as_mut()?.recv().await
    }

    /// Takes the receiver of the IP packets peers send, so a task of its
    /// own can drain it while the node is shared.
    pub fn take_packets(&mut self) -> Option<mpsc::Receiver<Vec<u8>>> {
        self.inbound.take()
    }

    /// The configuration the node runs with.
    pub fn config(&self) -> &NodeConfig {
        &self.shared.config
    }

    /// Replaces the dialer for connections opened from now on (the control
    /// server, DERP); open ones stay.
    pub fn set_dialer(&self, dialer: Arc<dyn Dialer>) {
        *self
            .shared
            .connector
            .dialer
            .write()
            .unwrap_or_else(|e| e.into_inner()) = dialer;
    }

    /// Changes whether subnets peers publish are routed, at once.
    pub fn set_accept_routes(&self, accept: bool) {
        self.shared
            .live
            .send_if_modified(|l| std::mem::replace(&mut l.accept_routes, accept) != accept);
    }

    /// Changes the auth key used for registrations from now on.
    pub fn set_auth_key(&self, key: Option<String>) {
        self.shared
            .live
            .send_if_modified(|l| std::mem::replace(&mut l.auth_key, key.clone()) != key);
    }

    /// Turns direct UDP paths on or off, at once: off closes the sockets
    /// and sends everything through DERP.
    pub fn set_direct(&self, direct: bool) {
        self.shared
            .live
            .send_if_modified(|l| std::mem::replace(&mut l.direct, direct) != direct);
    }

    /// Binds the direct UDP sockets to `port` (0 for an ephemeral one),
    /// at once.
    pub fn set_listen_port(&self, port: u16) {
        self.shared
            .live
            .send_if_modified(|l| std::mem::replace(&mut l.listen_port, port) != port);
    }

    /// Whether direct UDP paths are on.
    pub fn direct(&self) -> bool {
        self.shared.live.borrow().direct
    }

    /// Whether subnets peers publish are routed.
    pub fn accept_routes(&self) -> bool {
        self.shared.live.borrow().accept_routes
    }

    /// Changes the exit node, at once.
    pub fn set_exit_node(&self, exit_node: Option<String>) {
        self.shared.live.send_if_modified(|l| {
            std::mem::replace(&mut l.exit_node, exit_node.clone()) != exit_node
        });
    }

    /// Changes the prefixes and tags this node offers; the control server
    /// learns them at once.
    pub fn set_advertised(&self, routable_ips: Vec<IpNet>, request_tags: Vec<String>) {
        self.shared.live.send_if_modified(|l| {
            let changed = l.advertised.routable_ips != routable_ips
                || l.advertised.request_tags != request_tags;
            l.advertised.routable_ips = routable_ips;
            l.advertised.request_tags = request_tags;
            changed
        });
    }

    /// A handle that changes the services this node reports in `Hostinfo`
    /// (its peerAPI), for a task of its own.
    pub(crate) fn services(&self) -> ServiceReporter {
        ServiceReporter(self.shared.clone())
    }

    /// The round trip (disco ping to pong) of each peer reached directly,
    /// as of the last tick; changes of it alone change no [`Status`].
    pub fn peer_latencies(&self) -> Arc<HashMap<NodePublic, Duration>> {
        self.shared
            .latencies
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// What the latest netcheck found: the port mapping among it.
    pub(crate) fn net_report(&self) -> watch::Receiver<NetReport> {
        self.shared.net.subscribe()
    }

    /// Traffic and the latest handshake per peer with a WireGuard state,
    /// as of the last second.
    pub fn peer_stats(&self) -> Arc<HashMap<NodePublic, PeerStats>> {
        self.shared
            .stats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// A sender for IP packets, like [`Node::send`], for a task of its own.
    pub fn sender(&self) -> mpsc::Sender<Vec<u8>> {
        self.outbound.clone()
    }

    /// Stops the node: it disconnects from the control server and DERP.
    pub fn stop(&self) {
        self.shared.cancel.cancel();
        for task in &self.tasks {
            task.abort();
        }
    }

    /// Ends a wait after a failure, so the node tries again now.
    pub fn login_now(&self) {
        self.shared.kick.notify_one();
    }
}

struct Backoff(Duration);

impl Backoff {
    fn new() -> Self {
        Self(Duration::ZERO)
    }
    fn next(&mut self) -> Duration {
        self.0 = (self.0 * 2).clamp(Duration::from_secs(1), MAX_BACKOFF);
        self.0
    }
    fn reset(&mut self) {
        self.0 = Duration::ZERO;
    }
}

/// Starts with the network map of the last run: the tailnet works before
/// the control server answers, and without it.
fn resume(shared: &Shared, state: &State, maps: &mut MapStore) {
    let Some(node) = &state.node else { return };
    let me = NodePublic::of(node);
    let Some(map) = maps.load(&me, unix_now()) else {
        return;
    };
    tracing::info!(tag = %shared.config.tag, peers = map.peers.len(), "starting with the last network map");
    let map = Arc::new(map);
    shared.netmap.send_replace(Some(map.clone()));
    shared.node_key.send_replace(Some(node.clone()));
    shared.status.send_modify(|s| {
        s.netmap = Some(map);
        s.login = Login::LoggedIn;
    });
}

/// Keys expire by the clock, also while no control server says so: whoever
/// follows the network map looks at it again when the next one does.
async fn expiry_loop(shared: Arc<Shared>) {
    /// The clock of sleeps may stand still while the system sleeps.
    const LOOK: Duration = Duration::from_secs(3600);
    let mut netmap = shared.netmap.subscribe();
    loop {
        let next = {
            let map = netmap.borrow_and_update();
            map.as_ref().and_then(|m| m.next_expiry(unix_now()))
        };
        tokio::select! {
            changed = netmap.changed() => if changed.is_err() { return },
            () = async {
                let at = next.expect("guarded");
                loop {
                    let left = at + 1 - unix_now();
                    if left <= 0 { break; }
                    sleep(Duration::from_secs(left as u64).min(LOOK)).await;
                }
            }, if next.is_some() => {
                shared.netmap.send_modify(|_| {});
                shared.status.send_modify(|_| {});
            }
        }
    }
}

async fn control_loop(shared: Arc<Shared>, mut state: State) {
    let mut maps = MapStore::new(
        shared.state_dir.clone(),
        shared.config.control_url.to_string(),
    );
    shared.control_ready.notified().await;
    resume(&shared, &state, &mut maps);
    let mut backoff = Backoff::new();
    let mut server_key = None;
    let mut regenerate = false;
    loop {
        let began = clock();
        let session = control_session(
            &shared,
            &mut state,
            &mut maps,
            &mut server_key,
            &mut regenerate,
        );
        let result = tokio::select! {
            result = session => Some(result),
            // Whatever the session waits for, it waits on the old network.
            () = shared.relink.notified() => None,
            () = shared.cancel.cancelled() => return,
        };
        shared
            .status
            .send_if_modified(|s| std::mem::take(&mut s.map_connected));
        // The server is rate limiting (HTTP 429, or 503 with `Retry-After`):
        // wait as asked instead of backing off, as Go's client does.
        let mut asked = None;
        let Some(result) = result else {
            tracing::debug!(tag = %shared.config.tag, "opening the control connection again");
            backoff.reset();
            continue;
        };
        // One that held this long is no part of a run of failures.
        if clock().duration_since(began) > MAX_BACKOFF {
            backoff.reset();
        }
        match result {
            Ok(()) => backoff.reset(),
            Err(error) => {
                if let Error::Status {
                    retry_after: Some(wait),
                    ..
                } = &error
                {
                    asked = Some((*wait).min(MAX_RETRY_AFTER));
                }
                tracing::warn!(tag = %shared.config.tag, %error, "control session failed");
                let category = if matches!(error, Error::State(_)) {
                    "state"
                } else {
                    "control"
                };
                shared.set_error(Some(format!("{category}: {error}")));
                // A bad key or an unreachable server: fetch the key again.
                server_key = None;
            }
        }
        let wait = asked.unwrap_or_else(|| backoff.next());
        tokio::select! {
            () = sleep(wait) => {}
            () = shared.kick.notified() => backoff.reset(),
            () = shared.relink.notified() => backoff.reset(),
            () = shared.cancel.cancelled() => return,
        }
    }
}

async fn control_session(
    shared: &Arc<Shared>,
    state: &mut State,
    maps: &mut MapStore,
    server_key: &mut Option<MachinePublic>,
    regenerate: &mut bool,
) -> Result<(), Error> {
    let url = &shared.config.control_url;
    let key = match *server_key {
        Some(key) => key,
        None => *server_key.insert(fetch_server_key(&shared.connector, url).await?),
    };
    let client = ControlClient::connect(&shared.connector, url, &key, &state.machine).await?;
    // The server is reachable: an earlier attempt's error is stale, even
    // while login waits for the user to open the URL.
    shared.set_error(None);
    let authorized = login(shared, &client, state, maps, regenerate).await?;
    let node = state.node.clone().expect("login leaves a node key");
    let node_public = NodePublic::of(&node);
    shared.set_error(None);
    set_login(shared, authorized);

    let mut home = shared.home.subscribe();
    home.mark_unchanged();
    let mut live = shared.live.subscribe();
    let mut advertised = live.borrow_and_update().advertised.clone();
    let mut net = shared.net.subscribe();
    net.mark_unchanged();
    // Paces map sessions the server ends at once.
    let mut pace = Backoff::new();
    'session: loop {
        let (endpoints, endpoint_types) = shared.endpoints();
        let request = MapRequest {
            version: CAPABILITY_VERSION,
            compress: "zstd",
            keep_alive: true,
            node_key: node_public,
            disco_key: shared.disco,
            stream: true,
            hostinfo: shared.hostinfo(),
            omit_peers: false,
            endpoints,
            endpoint_types,
        };
        let opened = Instant::now();
        let mut stream = timeout(MAP_WATCHDOG, client.map(&request))
            .await
            .map_err(|_| Error::Control("no answer to the map request".into()))??;
        // Headscale passes endpoints on to peers from update requests, not
        // from the request that opens the stream: send them once more.
        if !request.endpoints.is_empty() {
            send_update(shared, &client, &request).await?;
        }
        let mut netmap = Netmap::default();
        let mut first = true;
        loop {
            tokio::select! {
                message = timeout(MAP_WATCHDOG, stream.next()) => {
                    let Some(response) = message
                        .map_err(|_| Error::Control("map session went silent".into()))??
                    else {
                        shared.status.send_if_modified(|s| std::mem::take(&mut s.map_connected));
                        if client.is_closed() {
                            return Ok(());
                        }
                        // Only the map stream ended: open another on the same
                        // connection, without registering again, as Go's
                        // client does.
                        tracing::debug!(tag = %shared.config.tag, "map session ended; opening another");
                        if opened.elapsed() < FOLLOWUP_QUICK {
                            sleep(pace.next()).await;
                        } else {
                            pace.reset();
                        }
                        continue 'session;
                    };
                    if let Some(ping) = response.ping_request.clone() {
                        tokio::spawn(answer_ping(shared.clone(), client.requester(), ping));
                    }
                    // A keep-alive carries nothing else, as Go's client assumes.
                    if response.keep_alive {
                        continue;
                    }
                    if first && response.node.is_none() {
                        return Err(Error::Control("first network map lacks this node".into()));
                    }
                    first = false;
                    if !response.pop_browser_url.is_empty() {
                        tracing::info!(url = %response.pop_browser_url, "control server asks to open a URL");
                    }
                    let changes = netmap.apply(response, unix_now());
                    if changes.any() {
                        let snapshot = Arc::new(netmap.clone());
                        shared.netmap.send_replace(Some(snapshot.clone()));
                        let authorized = snapshot.admits(&node_public, unix_now());
                        if authorized {
                            maps.changed(&snapshot, clock());
                        } else {
                            maps.forget();
                        }
                        shared.status.send_modify(|s| {
                            s.netmap = Some(snapshot);
                            s.map_connected = authorized;
                        });
                    }
                    let Some(me) = netmap.node.as_ref().filter(|me| me.key == node_public) else {
                        continue;
                    };
                    if me.expired || me.key_expiry.is_before(unix_now()) {
                        tracing::info!(tag = %shared.config.tag, "node key expired; registering a new one");
                        *regenerate = true;
                        return Ok(());
                    }
                    if changes.node {
                        // Whether an admin approved (or revoked) the device.
                        set_login(shared, me.machine_authorized);
                    }
                }
                () = async {
                    tokio::time::sleep_until(maps.due().expect("guarded").into()).await;
                }, if maps.due().is_some() => {
                    let mut map = netmap.clone();
                    // Kept with the map, as Go's client does, so that the
                    // next run starts at the relay peers know.
                    if let (Some(me), Some(home)) = (&mut map.node, *shared.home.borrow()) {
                        me.home_derp = home;
                    }
                    maps.write(&map, clock()).await;
                }
                changed = live.changed() => {
                    if changed.is_err() {
                        return Ok(());
                    }
                    let now = live.borrow_and_update().advertised.clone();
                    if now != advertised {
                        advertised = now;
                        // Tell the server the new routes and tags without
                        // restarting the stream.
                        send_update(shared, &client, &request).await?;
                    }
                }
                changed = home.changed() => {
                    if changed.is_err() {
                        return Ok(());
                    }
                    send_update(shared, &client, &request).await?;
                }
                changed = net.changed() => {
                    if changed.is_err() {
                        return Ok(());
                    }
                    net.mark_unchanged();
                    send_update(shared, &client, &request).await?;
                }
            }
            if client.is_closed() {
                return Err(Error::Control("connection closed".into()));
            }
        }
    }
}

/// Answers the control server's `PingRequest` as Go's `answerPing` does:
/// with no `Types`, a `HEAD` of its URL (over the Noise connection when it
/// says so) shows that this node is alive; `c2n` carries an HTTP request
/// to answer (over Noise only, see [`crate::ping::c2n`]); otherwise each
/// listed kind of ping (disco, TSMP, ICMP, peerAPI) of `IP` runs and its
/// `PingResponse` is posted to the URL. Failed pings post nothing.
async fn answer_ping(
    shared: Arc<Shared>,
    client: crate::control::Requester,
    ping: crate::tailcfg::PingRequest,
) {
    let connector = &shared.connector;
    if ping.log {
        tracing::info!(url = %ping.url, types = %ping.types, ip = ?ping.ip, "control server ping");
    }
    let result = match ping.types.as_str() {
        "" => crate::control::head(connector, &client, &ping.url, ping.url_is_noise).await,
        "c2n" => {
            let answer = crate::ping::c2n(&ping.payload);
            crate::control::post_bytes(connector, &client, &ping.url, true, answer).await
        }
        types => {
            let (Some(ip), Some(pinger)) = (ping.ip, shared.pinger.get().cloned()) else {
                tracing::debug!("control ping without an address or a pinger");
                return;
            };
            for name in types.split(',') {
                let Some(kind) = crate::ping::PingKind::parse(name) else {
                    tracing::debug!(name, "unsupported ping type");
                    continue;
                };
                let (shared, client, ping, pinger) =
                    (shared.clone(), client.clone(), ping.clone(), pinger.clone());
                tokio::spawn(async move {
                    let result = match pinger.ping(ip, kind).await {
                        Ok(result) => result,
                        Err(error) => {
                            tracing::debug!(%ip, kind = kind.name(), %error, "control ping failed");
                            return;
                        }
                    };
                    let code = result.derp_region.and_then(|id| {
                        let netmap = shared.netmap.borrow().clone()?;
                        let region = netmap.derp_map.regions.get(&id)?;
                        Some(region.region_code.clone()).filter(|c| !c.is_empty())
                    });
                    let response = result.response(kind, ip, code.as_deref());
                    let posted = crate::control::post_json(
                        &shared.connector,
                        &client,
                        &ping.url,
                        ping.url_is_noise,
                        &response,
                    )
                    .await;
                    if let Err(error) = posted {
                        tracing::debug!(%error, "control ping result not delivered");
                    }
                });
            }
            Ok(())
        }
    };
    if let Err(error) = result {
        tracing::debug!(%error, "control ping not answered");
    }
}

/// Tells the server the home region, endpoints and network conditions
/// without restarting the stream.
async fn send_update(
    shared: &Shared,
    client: &ControlClient,
    request: &MapRequest,
) -> Result<(), Error> {
    let (endpoints, endpoint_types) = shared.endpoints();
    let update = MapRequest {
        stream: false,
        omit_peers: true,
        hostinfo: shared.hostinfo(),
        endpoints,
        endpoint_types,
        ..request.clone()
    };
    timeout(CONTROL_ANSWER, client.update(&update))
        .await
        .map_err(|_| Error::Control("no answer to an update".into()))?
}

/// Sets the login state of a registered node key: logged in, or waiting
/// for an admin to approve the device.
fn set_login(shared: &Shared, authorized: bool) {
    let login = if authorized {
        Login::LoggedIn
    } else {
        Login::NeedsApproval
    };
    let changed = shared.status.send_if_modified(|s| {
        let changed = s.login != login;
        s.login = login.clone();
        changed
    });
    if changed {
        if authorized {
            tracing::info!(tag = %shared.config.tag, "device approved");
        } else {
            tracing::info!(tag = %shared.config.tag, "device waits for approval by a tailnet admin");
        }
    }
}

/// Registers the node key, creating or replacing it when needed, until the
/// server accepts it. Returns whether the device is authorized; one that is
/// not waits for an admin's approval, which the network map reports.
async fn login(
    shared: &Shared,
    client: &ControlClient,
    state: &mut State,
    maps: &mut MapStore,
    regenerate: &mut bool,
) -> Result<bool, Error> {
    let config = &shared.config;
    loop {
        let fresh = *regenerate || state.node.is_none();
        let (node, old) = if fresh {
            // A new key, or the one an earlier attempt registered: the user
            // may already have approved it.
            let node = match &state.pending {
                Some(pending) => pending.clone(),
                None => {
                    let generated = PrivateKey::generate();
                    state.pending = Some(generated.clone());
                    shared.state_dir.save(state)?;
                    generated
                }
            };
            (node, state.node.clone())
        } else {
            (
                state.node.clone().expect("checked above"),
                state.old_node.clone(),
            )
        };
        // An existing key re-registers without credentials, as tailscaled
        // does after a restart; a new key brings the auth key.
        let auth_key = shared.live.borrow().auth_key.clone();
        let mut auth = if fresh { auth_key.clone() } else { None };
        let mut followup = String::new();
        // Paces follow-ups that come back at once without progress.
        let mut pace = Backoff::new();
        loop {
            let started = Instant::now();
            let request = RegisterRequest {
                version: CAPABILITY_VERSION,
                node_key: NodePublic::of(&node),
                old_node_key: old.as_ref().map(NodePublic::of).unwrap_or_default(),
                auth: auth.clone().map(|auth_key| RegisterAuth { auth_key }),
                followup: followup.clone(),
                hostinfo: shared.hostinfo(),
                ephemeral: config.ephemeral,
            };
            // A follow-up is held open until the user has logged in.
            let registering = client.register(&request);
            let answer = if followup.is_empty() {
                timeout(CONTROL_ANSWER, registering)
                    .await
                    .map_err(|_| Error::Control("no answer to the registration".into()))?
            } else {
                registering.await
            };
            let response = match answer {
                Ok(response) => response,
                // A follow-up that timed out or was superseded: ask again.
                Err(Error::Status {
                    status: 401 | 409, ..
                }) if !followup.is_empty() => {
                    pace_followup(&mut pace, started).await;
                    continue;
                }
                // The login link was used or expired, for example approved
                // while the follow-up was not waiting: register the same key
                // again, which reports it authorized or gives a new link.
                Err(Error::Status { status: 410, .. }) if !followup.is_empty() => {
                    followup.clear();
                    continue;
                }
                Err(error) => return Err(error),
            };
            if !response.error.is_empty() {
                return Err(Error::Control(format!("registration: {}", response.error)));
            }
            if response.node_key_expired {
                if fresh {
                    // Start over with another key on the next attempt.
                    state.pending = None;
                    shared.state_dir.save(state)?;
                    return Err(Error::Control(
                        "server says the new node key expired".into(),
                    ));
                }
                state.pending = None;
                *regenerate = true;
                break;
            }
            if response.auth_url.is_empty() {
                // The key is registered, as Go's client takes it to be: when
                // the device still needs an admin's approval
                // (`MachineAuthorized` false), the network map says when it
                // has it.
                if fresh {
                    state.old_node = old;
                }
                state.node = Some(node.clone());
                state.pending = None;
                shared.state_dir.save(state)?;
                *regenerate = false;
                shared.node_key.send_replace(Some(node.clone()));
                shared
                    .status
                    .send_modify(|s| s.node_key = Some(NodePublic::of(&node)));
                tracing::info!(
                    tag = %config.tag,
                    node = %NodePublic::of(&node).short(),
                    authorized = response.machine_authorized,
                    "registered"
                );
                return Ok(response.machine_authorized);
            }
            if auth.is_none() && followup.is_empty() && auth_key.is_some() {
                // The server does not know the key any more: use the auth key.
                auth = auth_key.clone();
                continue;
            }
            if response.auth_url == followup {
                // The server ended the wait without news.
                pace_followup(&mut pace, started).await;
            } else {
                tracing::info!(tag = %config.tag, url = %response.auth_url, "login required");
                maps.forget();
                shared.status.send_modify(|s| {
                    s.login = Login::NeedsLogin {
                        url: response.auth_url.clone(),
                    }
                });
                pace.reset();
            }
            followup = response.auth_url;
            auth = None;
        }
    }
}

/// Waits before the next follow-up when the last one came back at once,
/// so a server that does not hold follow-ups open is not asked in a busy
/// loop; one that held it open is asked again right away.
async fn pace_followup(pace: &mut Backoff, started: Instant) {
    if started.elapsed() < FOLLOWUP_QUICK {
        sleep(pace.next().min(MAX_FOLLOWUP_BACKOFF)).await;
    } else {
        pace.reset();
    }
}

/// Whether a route sends everything (an exit route).
pub(crate) fn is_default_route(net: &ipnet::IpNet) -> bool {
    net.prefix_len() == 0
}

/// Whether a peer can be reached at all: a key and not expired.
/// WireGuard-only peers also need direct paths (see [`peer_configs`]).
pub(crate) fn usable_peer(peer: &crate::tailcfg::Node, me: &NodePublic, now: i64) -> bool {
    !peer.key.is_zero() && peer.key != *me && !peer.expired && !peer.key_expiry.is_before(now)
}

/// The destinations routed to a peer: its addresses, plus the subnets it
/// serves when they are accepted. Exit routes are never included; see
/// [`peer_configs`] for the exit node.
pub(crate) fn peer_routes(peer: &crate::tailcfg::Node, accept_routes: bool) -> Vec<ipnet::IpNet> {
    if accept_routes {
        peer.routes()
            .iter()
            .copied()
            .filter(|net| !is_default_route(net))
            .collect()
    } else {
        peer.addresses.clone()
    }
}

/// The WireGuard peers of a network map and their home regions.
/// WireGuard-only peers are left out without `direct` (they have no DERP)
/// and when they list no endpoint. The exit node `exit` names, when it can
/// carry traffic, also gets its default routes. Each new session with a
/// Tailscale peer starts with the TSMP advertisement of this node's disco
/// key `disco` (Go's `PriorityMessageForPeer`).
pub(crate) fn peer_configs(
    netmap: &Netmap,
    me: &NodePublic,
    disco: &DiscoPublic,
    accept_routes: bool,
    direct: bool,
    exit: Option<&str>,
) -> (Vec<PeerConfig>, HashMap<NodePublic, RegionId>) {
    let now = unix_now();
    let exit = exit
        .and_then(|selector| crate::exit::choose(netmap, selector, me, now).ok())
        .map(|peer| peer.key);
    let usable = netmap.peers.values().filter(|peer| {
        usable_peer(peer, me, now)
            && (!peer.is_wire_guard_only || (direct && !peer.endpoints.is_empty()))
    });
    let mut configs = Vec::new();
    let mut regions = HashMap::new();
    for peer in usable {
        let mut allowed_ips = peer_routes(peer, accept_routes);
        if exit == Some(peer.key) {
            allowed_ips.extend(peer.routes().iter().copied().filter(is_default_route));
        }
        // From this node's address of the family of the peer's first one,
        // to that one.
        let first_packet = netmap
            .node
            .as_ref()
            .zip(peer.addresses.first())
            .filter(|_| !peer.is_wire_guard_only && !disco.is_zero())
            .and_then(|(node, dst)| {
                let dst = dst.addr();
                let src = node
                    .addresses
                    .iter()
                    .find(|n| {
                        n.prefix_len() == n.max_prefix_len() && n.addr().is_ipv4() == dst.is_ipv4()
                    })?
                    .addr();
                crate::ping::disco_key_advertisement(src, dst, disco)
            });
        configs.push(PeerConfig {
            hybrid: uses_hybrid_handshake(peer),
            first_packet,
            ..PeerConfig::new(peer.key, allowed_ips)
        });
        regions.insert(peer.key, peer.derp_region());
    }
    (configs, regions)
}

/// The node capability that keeps the port mapper off UPnP, Go's
/// `nodecap.DisableUPnP`.
const CAP_DISABLE_UPNP: &str = "debug-disable-upnp";

/// The node attribute with which a control server turns the hybrid
/// handshake off for a node (Tailscale's temporary panic switch).
pub(crate) const CAP_DISABLE_HYBRID: &str = "https://tailscale.com/cap/disable-hybrid-handshakes";

/// Whether WireGuard with `peer` uses the hybrid post-quantum handshake
/// (Go's `peerUsesHybridHandshakes`): the peer supports it (capability
/// version 152) and the control server did not turn it off for the peer.
pub(crate) fn uses_hybrid_handshake(peer: &crate::tailcfg::Node) -> bool {
    peer.cap >= 152 && !peer.has_cap(CAP_DISABLE_HYBRID)
}

/// Where a WireGuard message came from, for replies to it.
#[derive(Clone, Copy, Debug)]
enum Source {
    Derp(NodePublic),
    Udp(SocketAddr),
}

struct DataPlane {
    shared: Arc<Shared>,
    device: Option<Device>,
    node: Option<PrivateKey>,
    peer_regions: HashMap<NodePublic, RegionId>,
    derp_map: DerpMap,
    home: Option<RegionId>,
    connections: HashMap<RegionId, DerpConnection>,
    traffic_epoch: u64,
    awaiting_traffic: HashSet<RegionId>,
    probes: tokio::task::JoinSet<(RegionId, u64, Instant, Option<bool>)>,
    replacing: HashMap<RegionId, (u64, Instant)>,
    /// Attempts to connect a region, by number: an attempt given up may
    /// still have a result on its way.
    connecting: HashMap<RegionId, (u64, tokio::task::AbortHandle)>,
    attempts: u64,
    /// Frames sent while their region connects, sent once it is up.
    connecting_frames: HashMap<RegionId, Vec<Vec<u8>>>,
    measuring: bool,
    /// The regions' round trips on this network, for choosing home.
    round_trips: derp::RoundTrips,
    home_retry: Option<Instant>,
    home_backoff: Backoff,
    magic: Magic,
    /// Regions last reached over WebSocket, which start with it.
    websocket_regions: HashSet<RegionId>,
    /// When to reconnect after the network changed, unless it changes again.
    relink_at: Option<Instant>,
    /// DERP frames of packets with no other way, waiting for room in their
    /// region's queue, in order; while any wait, no new packets are taken.
    held: std::collections::VecDeque<(RegionId, Vec<u8>)>,
    /// Received packets on their way to the caller, in order (see
    /// [`DataPlane::deliver`]).
    arrived: std::collections::VecDeque<Vec<u8>>,
    /// Peers that want this node to use another source address.
    masq: HashMap<NodePublic, Masq>,
    /// This node's tailnet addresses (IPv4, IPv6), for masqueraded replies.
    addresses: (Option<IpAddr>, Option<IpAddr>),
    received: mpsc::Sender<Received>,
    /// Wakes the data task when a DERP connection ends.
    derp_ended: Arc<tokio::sync::Notify>,
    connected: mpsc::Sender<(RegionId, u64, Result<DerpConnection, Error>)>,
    measured: mpsc::Sender<Option<RegionId>>,
    inbound: mpsc::Sender<Vec<u8>>,
    /// When the timers run next because something happened: [`TICK`]
    /// after they last ran.
    tick_due: Option<Instant>,
    /// When the timers last ran.
    last_tick: Instant,
    /// The timers' earliest deadline as last computed.
    deadline: Option<Instant>,
}

/// What the data plane's tasks hand back to it.
struct Arrivals {
    received: mpsc::Receiver<Received>,
    connected: mpsc::Receiver<(RegionId, u64, Result<DerpConnection, Error>)>,
    measured: mpsc::Receiver<Option<RegionId>>,
    udp: mpsc::Receiver<UdpReceived>,
    reports: mpsc::Receiver<(u64, NetReport)>,
}

impl DataPlane {
    fn new(shared: Arc<Shared>, inbound: mpsc::Sender<Vec<u8>>) -> (Self, Arrivals) {
        let (received, received_rx) = mpsc::channel(CHANNEL);
        let (connected, connected_rx) = mpsc::channel(16);
        let (measured, measured_rx) = mpsc::channel(1);
        let (udp, udp_rx) = mpsc::channel(CHANNEL);
        let (reports, reports_rx) = mpsc::channel(1);
        let live = shared.live.borrow().clone();
        let direct = live.direct;
        let mut magic = Magic::new(
            shared.disco_private.clone(),
            shared.config.direct_udp.clone(),
            direct,
            udp,
            reports,
        );
        if let Some(binder) = &shared.config.direct_udp {
            magic.set_port_mapper(PortMapper::new(
                binder.clone(),
                shared.config.lan_dialer.clone(),
                shared.config.tag.clone(),
            ));
        }
        magic.set_port(live.listen_port, clock());
        magic.set_enabled(direct, clock());
        let plane = Self {
            shared,
            device: None,
            node: None,
            peer_regions: HashMap::new(),
            derp_map: DerpMap::default(),
            home: None,
            connections: HashMap::new(),
            traffic_epoch: 0,
            awaiting_traffic: HashSet::new(),
            probes: Default::default(),
            replacing: Default::default(),
            connecting: HashMap::new(),
            attempts: 0,
            connecting_frames: HashMap::new(),
            measuring: false,
            round_trips: derp::RoundTrips::default(),
            home_retry: None,
            home_backoff: Backoff::new(),
            magic,
            websocket_regions: HashSet::new(),
            relink_at: None,
            held: std::collections::VecDeque::new(),
            arrived: std::collections::VecDeque::new(),
            masq: HashMap::new(),
            addresses: (None, None),
            received,
            derp_ended: Arc::default(),
            connected,
            measured,
            inbound,
            tick_due: None,
            last_tick: clock(),
            deadline: None,
        };
        let arrivals = Arrivals {
            received: received_rx,
            connected: connected_rx,
            measured: measured_rx,
            udp: udp_rx,
            reports: reports_rx,
        };
        (plane, arrivals)
    }

    fn dispatch(&mut self, outputs: Vec<Output>) {
        self.dispatch_from(outputs, None);
    }

    /// Like [`DataPlane::dispatch`], sending replies (cookie replies) back
    /// where the message came from.
    fn dispatch_from(&mut self, outputs: Vec<Output>, from: Option<Source>) {
        for output in outputs {
            match output {
                Output::Datagram { peer, data } => self.send_to(peer, &data),
                Output::Reply { data } => match from {
                    Some(Source::Derp(peer)) => self.send_derp(peer, &data),
                    Some(Source::Udp(addr)) => self.magic.send_udp(addr, &data),
                    None => {}
                },
                Output::Packet { peer, mut packet } => {
                    // The peer's disco key, sent first on a new session
                    // (Go's tstun takes it before the filter).
                    if let Some(key) = crate::ping::advertised_disco_key(&packet) {
                        if !key.is_zero() {
                            self.magic.set_tsmp_disco(&peer, key);
                        }
                        continue;
                    }
                    if let Some(masq) = self.masq.get(&peer) {
                        masq.incoming(&mut packet, self.addresses);
                    }
                    self.arrived.push_back(packet);
                }
            }
        }
    }

    /// Encrypts an IP packet from the caller and sends it.
    fn send_packet(&mut self, mut packet: Vec<u8>) {
        let Some(device) = &mut self.device else {
            return;
        };
        // Only real IP traffic from the stack can start the check; WireGuard
        // keepalives, disco and an offline peer's missing replies cannot.
        if !self.magic.is_enabled()
            && self
                .shared
                .wake_probe
                .load(std::sync::atomic::Ordering::Relaxed)
        {
            let epoch = self
                .shared
                .wake_epoch
                .load(std::sync::atomic::Ordering::Relaxed);
            if epoch != self.traffic_epoch {
                self.traffic_epoch = epoch;
                self.awaiting_traffic = self
                    .connections
                    .iter()
                    .filter_map(|(&region, c)| (c.checked_wake != epoch).then_some(region))
                    .collect();
            }
            if !self.awaiting_traffic.is_empty()
                && let Some(region) = device
                    .peer_for(&packet)
                    .and_then(|peer| self.peer_regions.get(&peer))
                    .copied()
                && self.awaiting_traffic.remove(&region)
                && let Some(c) = self.connections.get_mut(&region)
                && c.checked_wake != epoch
                && !c.is_closed()
            {
                c.checked_wake = epoch;
                let probe = c.probe();
                let started = clock();
                self.probes
                    .spawn(async move { (region, epoch, started, probe.await) });
            }
        }
        if !self.masq.is_empty()
            && let Some(peer) = device.peer_for(&packet)
            && let Some(masq) = self.masq.get(&peer)
        {
            masq.outgoing(&mut packet);
        }
        match device.send(&packet, clock()) {
            Ok(outputs) => self.dispatch(outputs),
            Err(error) => tracing::trace!(%error, "outbound packet dropped"),
        }
    }

    /// Sends a WireGuard datagram the way the path layer says: over UDP,
    /// DERP or both.
    fn send_to(&mut self, peer: NodePublic, data: &[u8]) {
        let mut derp = Vec::new();
        let route = self.magic.route(&peer, clock(), &mut derp);
        if let Some(addr) = route.udp {
            self.magic.send_udp(addr, data);
        }
        if route.derp && route.udp.is_none() {
            // DERP is the only way: wait for room rather than drop, which
            // TCP would take for congestion and back off from.
            self.send_derp_held(peer, data);
        } else if route.derp || (route.udp.is_some() && crate::wireguard::is_hybrid_retry(data)) {
            // A copy besides the direct path is best effort, as in
            // Tailscale's magicsock. So is a retried hybrid initiation,
            // which goes over DERP too: the direct path may not carry such
            // a large message.
            self.send_derp(peer, data);
        }
        self.flush(derp);
    }

    /// Sends over DERP, holding the frame when the region's queue is full.
    fn send_derp_held(&mut self, peer: NodePublic, data: &[u8]) {
        let region = self.peer_regions.get(&peer).copied().unwrap_or(0);
        let Some(connection) = self.connections.get(&region).filter(|c| !c.is_closed()) else {
            self.send_derp(peer, data);
            return;
        };
        let frame = DerpConnection::frame_for(&peer, data);
        if !self.held.is_empty() {
            self.held.push_back((region, frame));
            return;
        }
        if let Err(Some(frame)) = connection.try_queue(frame) {
            self.held.push_back((region, frame));
        }
    }

    /// The queue the oldest held frame waits for, if one waits.
    fn held_queue(&mut self) -> Option<mpsc::Sender<Vec<u8>>> {
        while let Some((region, _)) = self.held.front() {
            match self.connections.get(region).filter(|c| !c.is_closed()) {
                Some(connection) => return Some(connection.queue()),
                // The connection is gone: so are its frames (WireGuard and
                // TCP retransmit).
                None => {
                    self.held.pop_front();
                }
            }
        }
        None
    }

    /// Sends held frames while their queues take them; `permit` is room
    /// in the oldest one's queue.
    fn release_held(&mut self, permit: mpsc::OwnedPermit<Vec<u8>>) {
        let Some((_, frame)) = self.held.pop_front() else {
            return;
        };
        permit.send(frame);
        while let Some((region, _)) = self.held.front() {
            let Some(connection) = self.connections.get(region).filter(|c| !c.is_closed()) else {
                self.held.pop_front();
                continue;
            };
            let (region, frame) = self.held.pop_front().expect("looked at it");
            if let Err(Some(frame)) = connection.try_queue(frame) {
                self.held.push_front((region, frame));
                return;
            }
        }
    }

    /// Hands received packets to the caller, which wakes once for all of
    /// them. What a full queue does not take stays and holds reading back:
    /// a loss would be the stack's to recover from.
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

    /// Sends what the path layer wants sent over DERP.
    fn flush(&mut self, derp: DerpOut) {
        for (peer, packet) in derp {
            self.send_derp(peer, &packet);
        }
    }

    fn send_derp(&mut self, peer: NodePublic, data: &[u8]) {
        let region = self.peer_regions.get(&peer).copied().unwrap_or(0);
        if region == 0 {
            tracing::trace!(peer = %peer.short(), "peer has no home DERP region");
            return;
        }
        match self.connections.get(&region) {
            Some(connection) if !connection.is_closed() => {
                if let Err(error) = connection.send(&peer, data) {
                    tracing::debug!(region, %error, "DERP send failed");
                }
            }
            // Kept until the connection is up: the first handshake
            // initiation usually goes out before it, and WireGuard would
            // only try again five seconds later.
            _ => {
                self.connect(region);
                if self.connecting.contains_key(&region) && data.len() <= derp::MAX_PACKET {
                    let frames = self.connecting_frames.entry(region).or_default();
                    if frames.len() < DERP_CONNECTING_FRAMES {
                        frames.push(DerpConnection::frame_for(&peer, data));
                    }
                }
            }
        }
    }

    /// A packet a DERP server delivered: disco for the path layer, the rest
    /// for WireGuard.
    fn on_derp(&mut self, message: Received, now: Instant) {
        if disco::looks_like_disco(&message.packet) {
            let mut derp = Vec::new();
            self.magic.on_derp_disco(
                message.source,
                message.region,
                &message.packet,
                now,
                &mut derp,
            );
            self.flush(derp);
            return;
        }
        if let Some(device) = &mut self.device {
            let source = message.source;
            let outputs = device.receive_from(source, &source.0, message.packet, now);
            self.dispatch_from(outputs, Some(Source::Derp(source)));
        }
    }

    /// A datagram from a direct socket.
    fn on_udp(&mut self, datagram: UdpReceived, now: Instant) {
        let mut derp = Vec::new();
        let incoming = self
            .magic
            .on_udp(datagram.from, &datagram.data, now, &mut derp);
        self.flush(derp);
        if let (Incoming::WireGuard(peer), Some(device)) = (incoming, &mut self.device) {
            let source = match datagram.from {
                SocketAddr::V4(v4) => [&v4.ip().octets()[..], &v4.port().to_be_bytes()].concat(),
                SocketAddr::V6(v6) => [&v6.ip().octets()[..], &v6.port().to_be_bytes()].concat(),
            };
            let outputs =
                device.receive_from(peer.unwrap_or_default(), &source, datagram.data, now);
            self.dispatch_from(outputs, Some(Source::Udp(datagram.from)));
        }
    }

    /// Makes `choice` the home region.
    fn set_home(&mut self, choice: Option<RegionId>) {
        if choice == self.home {
            return;
        }
        tracing::info!(region = ?choice, "home DERP region");
        // The old one stays up until it is idle: peers send there until the
        // control server has told them.
        if let Some(old) = self.home.and_then(|r| self.connections.get_mut(&r)) {
            old.set_preferred(false);
        }
        self.home = choice;
        self.magic.set_home(choice);
        self.home_retry = None;
        self.home_backoff.reset();
        if let Some(region) = choice {
            match self.connections.get_mut(&region).filter(|c| !c.is_closed()) {
                Some(connection) => {
                    connection.set_preferred(true);
                    self.home_is_up();
                }
                None => self.connect(region),
            }
        }
        self.shared.home.send_replace(choice);
        self.shared.status.send_modify(|s| s.home_derp = choice);
    }

    /// What failed before no longer matters.
    fn home_is_up(&mut self) {
        self.home_backoff.reset();
        self.home_retry = None;
        self.shared.status.send_if_modified(|s| {
            s.last_error
                .take_if(|e| e.starts_with(RELAY_ERROR))
                .is_some()
        });
    }

    /// Picks the home region from a netcheck's STUN round trips, as Go's
    /// client does (the faster family of each region counts, and its best of
    /// the last few minutes). Returns false when the netcheck measured no
    /// region.
    fn home_from_stun(&mut self, latency: &BTreeMap<String, f64>) -> bool {
        let round_trips: BTreeMap<RegionId, Duration> = self
            .derp_map
            .regions
            .keys()
            .filter_map(|id| {
                let best = ["v4", "v6"]
                    .iter()
                    .filter_map(|f| latency.get(&format!("{id}-{f}")))
                    .copied()
                    .min_by(f64::total_cmp)?;
                Some((*id, Duration::from_secs_f64(best)))
            })
            .collect();
        if round_trips.is_empty() {
            return false;
        }
        // One lost answer is no reason to leave a home region that is up.
        let up = self.home.filter(|home| {
            self.connections
                .get(home)
                .is_some_and(|connection| !connection.is_closed())
        });
        let recent = self.round_trips.add(round_trips, up, clock());
        let measured: Vec<_> = self
            .derp_map
            .regions
            .values()
            .map(|region| (region, recent.get(&region.region_id).copied()))
            .collect();
        let scores = self
            .derp_map
            .home_params
            .as_ref()
            .map(|p| p.region_score.clone())
            .unwrap_or_default();
        let choice = derp::choose_home(&measured, &scores, self.home);
        self.set_home(choice);
        true
    }

    fn on_report(&mut self, report: NetReport) {
        let latency = report.latency.clone();
        let up = |home| self.connections.get(&home).is_some_and(|c| !c.is_closed());
        let up = self.home.is_some_and(up);
        if !self.home_from_stun(&latency) && !up {
            // UDP did not get through: measure over TCP and TLS instead.
            self.measure();
        }
        let mut derp = Vec::new();
        if self.magic.on_report(report, clock(), &mut derp) {
            self.shared.net.send_replace(self.magic.report().clone());
        }
        self.flush(derp);
    }

    fn finish_wake_probe(
        &mut self,
        region: RegionId,
        epoch: u64,
        started: Instant,
        result: Option<bool>,
    ) {
        use rivulet_core::reason::Reason;
        use std::sync::atomic::Ordering;
        if !self.shared.wake_probe.load(Ordering::Relaxed)
            || self.magic.is_enabled()
            || self.shared.wake_epoch.load(Ordering::Relaxed) != epoch
            || !self
                .connections
                .get(&region)
                .is_some_and(|c| c.opened <= started && !c.is_closed())
        {
            return;
        }
        let reason = match result {
            // A backpressured reader may still have the PONG behind a data frame.
            Some(false) if !self.arrived.is_empty() || self.received.capacity() == 0 => {
                Reason::tailscale_wake_unverified(region)
            }
            Some(false) => {
                // Retain the old session until the normal connector completes
                // a fresh authenticated connection to the same region.
                self.replacing.insert(region, (epoch, started));
                self.connect(region);
                return;
            }
            Some(true) => Reason::tailscale_wake_verified(
                region,
                clock().saturating_duration_since(started).as_millis() as u64,
            ),
            None => Reason::tailscale_wake_unverified(region),
        };
        self.shared
            .status
            .send_modify(|s| s.wake_relay = Some(reason));
    }

    fn connect(&mut self, region_id: RegionId) {
        let (Some(node), Some(region)) = (&self.node, self.derp_map.regions.get(&region_id)) else {
            return;
        };
        if self.connecting.contains_key(&region_id) {
            return;
        }
        self.attempts += 1;
        let attempt = self.attempts;
        let connector = self.shared.connector.clone();
        let region = region.clone();
        let node = node.clone();
        let preferred = self.home == Some(region_id);
        let received = Feed {
            packets: self.received.clone(),
            ended: self.derp_ended.clone(),
        };
        let connected = self.connected.clone();
        let websocket = self.websocket_regions.contains(&region_id);
        let task = tokio::spawn(async move {
            let result =
                DerpConnection::connect(&connector, &region, &node, preferred, websocket, received)
                    .await;
            let _ = connected.send((region.region_id, attempt, result)).await;
        });
        self.connecting
            .insert(region_id, (attempt, task.abort_handle()));
    }

    /// Opens every connection again on the network there is now.
    fn relink(&mut self) {
        tracing::info!(tag = %self.shared.config.tag, "network changed; reconnecting");
        self.reopen_relays();
        // The home region follows at once (see `tick`).
        self.home_retry = None;
        self.home_backoff.reset();
        self.shared.relink.notify_one();
    }

    /// Closes the relay connections, and starts over with those still being
    /// opened.
    fn reopen_relays(&mut self) {
        self.connections.clear();
        let given_up: Vec<RegionId> = self
            .connecting
            .drain()
            .map(|(region, (_, task))| {
                task.abort();
                region
            })
            .collect();
        for region in given_up {
            self.connect(region);
        }
    }

    fn measure(&mut self) {
        if self.measuring || self.derp_map.regions.is_empty() {
            return;
        }
        self.measuring = true;
        let connector = self.shared.connector.clone();
        let derp_map = self.derp_map.clone();
        let current = self.home;
        let measured = self.measured.clone();
        tokio::spawn(async move {
            let candidates: Vec<_> = derp_map
                .regions
                .values()
                .filter(|r| !r.no_measure_no_home)
                .collect();
            let latencies: Vec<_> = if candidates.len() == 1 {
                vec![Some(Duration::ZERO)]
            } else {
                let probes: Vec<_> = candidates
                    .iter()
                    .map(|region| {
                        let (connector, region) = (connector.clone(), (*region).clone());
                        tokio::spawn(async move { derp::measure(&connector, &region).await })
                    })
                    .collect();
                let mut latencies = Vec::with_capacity(probes.len());
                for probe in probes {
                    latencies.push(probe.await.ok().flatten());
                }
                latencies
            };
            let pairs: Vec<_> = candidates.into_iter().zip(latencies).collect();
            let scores = derp_map
                .home_params
                .map(|p| p.region_score)
                .unwrap_or_default();
            let _ = measured
                .send(derp::choose_home(&pairs, &scores, current))
                .await;
        });
    }

    fn set_netmap(&mut self, netmap: &Netmap) {
        let now = clock();
        if netmap.derp_map != self.derp_map {
            self.derp_map = netmap.derp_map.clone();
            self.connections
                .retain(|region, _| netmap.derp_map.regions.contains_key(region));
            // With direct sockets the netcheck's STUN round trips pick the
            // home region (see `on_report`); without, TCP and TLS ones.
            if !self.magic.is_open() {
                self.measure();
            }
        }
        self.magic.set_derp_map(&netmap.derp_map, now);
        let addresses = |me: &crate::tailcfg::Node| {
            let v4 = me.addresses.iter().map(|n| n.addr()).find(IpAddr::is_ipv4);
            let v6 = me.addresses.iter().map(|n| n.addr()).find(IpAddr::is_ipv6);
            (v4, v6)
        };
        self.addresses = netmap.node.as_ref().map(addresses).unwrap_or_default();
        if let Some(portmap) = self.magic.port_mapper() {
            let off = netmap
                .node
                .as_ref()
                .is_some_and(|n| n.has_cap(CAP_DISABLE_UPNP));
            portmap.set_disable_upnp(off);
        }
        if let (Some(device), Some(node)) = (&mut self.device, &self.node) {
            let live = self.shared.live.borrow().clone();
            let me = NodePublic::of(node);
            let (configs, regions) = peer_configs(
                netmap,
                &me,
                &self.magic.disco_public(),
                live.accept_routes,
                live.direct,
                live.exit_node.as_deref(),
            );
            let restarted = self.magic.set_peers(
                netmap
                    .peers
                    .values()
                    .filter(|p| regions.contains_key(&p.key)),
                now,
            );
            self.masq = netmap
                .peers
                .values()
                .filter(|p| regions.contains_key(&p.key))
                .filter(|p| p.masq_v4.is_some() || p.masq_v6.is_some())
                .map(|p| {
                    let masq = Masq {
                        v4: p.masq_v4,
                        v6: p.masq_v6,
                    };
                    (p.key, masq)
                })
                .collect();
            device.set_peers(configs);
            // A restarted peer lost its WireGuard sessions: the next packet
            // to it starts a handshake instead of waiting for the rekey
            // (Go's `MarkDevicePeerForHandshake`).
            for key in restarted {
                tracing::debug!(tag = %self.shared.config.tag, peer = %key.short(), "peer restarted");
                device.handshake_on_send(&key);
            }
            self.peer_regions = regions;
        }
        // Where the last run was at home, until this one has measured.
        if self.home.is_none()
            && let Some(home) = netmap.node.as_ref().map(crate::tailcfg::Node::derp_region)
            && self.derp_map.regions.contains_key(&home)
        {
            self.set_home(Some(home));
        }
    }

    fn set_node_key(&mut self, node: PrivateKey) {
        if self.node.as_ref() == Some(&node) {
            return;
        }
        self.device = Some(Device::new(node.clone()));
        self.magic.set_node_key(NodePublic::of(&node));
        self.node = Some(node);
        // DERP identifies us by node key: reconnect everything.
        self.connecting_frames.clear();
        self.reopen_relays();
        let netmap = self.shared.netmap.borrow().clone();
        if let Some(netmap) = netmap {
            self.set_netmap(&netmap);
        }
        if let Some(home) = self.home {
            self.connect(home);
        }
    }

    /// Applies a change of the live settings.
    fn set_live(&mut self) {
        let port = self.shared.live.borrow().listen_port;
        self.magic.set_port(port, clock());
        let direct = self.shared.live.borrow().direct;
        if direct != self.magic.is_enabled() {
            tracing::info!(tag = %self.shared.config.tag, direct, "direct paths");
            if self.magic.set_enabled(direct, clock()) {
                self.shared.net.send_replace(self.magic.report().clone());
            }
        }
        let map = self.shared.netmap.borrow().clone();
        if let Some(map) = map {
            self.set_netmap(&map);
        }
    }

    /// Something happened: the timers run, and what is reported is
    /// published, within [`TICK`] of when they last ran.
    fn touch(&mut self) {
        self.tick_due.get_or_insert(self.last_tick + TICK);
    }

    /// When the timers next have something to do, or something reported
    /// changes with time alone; `None` while nothing is pending. The
    /// earliest of: a run [`DataPlane::touch`] asked for, the WireGuard
    /// device's timers, the path layer's ([`Magic::next_deadline`]),
    /// reconnecting after a network change, connecting the home region
    /// again, and closing other regions' connections once idle. A time
    /// already past means at once.
    ///
    /// Never later than what it stands for, so running the timers at it
    /// misses nothing; ask again after anything happened. What has no time
    /// of its own wakes the task directly: a DERP connection ending, a
    /// port mapping changing, the engine's notice of a network change.
    ///
    /// While a run is due within [`TICK`] anyway, the rest is not looked
    /// for again after every event (a walk over all peers per batch of
    /// packets): what an event starts is due either at once, which that run
    /// does, or a second or more later (a handshake retransmission after
    /// 5 s, a heartbeat after 3 s, a reconnection backoff), after the run,
    /// which looks again.
    fn next_deadline(&mut self, now: Instant) -> Option<Instant> {
        if self.tick_due.is_none() {
            self.deadline = self.timers_deadline(now);
        }
        self.tick_due.into_iter().chain(self.deadline).min()
    }

    /// The earliest deadline of the timers, without a run asked for.
    fn timers_deadline(&self, now: Instant) -> Option<Instant> {
        let mut next: Option<Instant> = None;
        let mut at = |t: Instant| next = Some(next.map_or(t, |n| n.min(t)));
        if let Some(t) = self.device.as_ref().and_then(|d| d.next_deadline(now)) {
            at(t);
        }
        if let Some(t) = self.magic.next_deadline(now) {
            at(t);
        }
        if let Some(t) = self.relink_at {
            at(t);
        }
        // Connecting the home region only when `connect` would.
        if let Some(home) = self.home
            && self.node.is_some()
            && self.derp_map.regions.contains_key(&home)
            && !self.connecting.contains_key(&home)
        {
            match self.connections.get(&home) {
                None => at(self.home_retry.unwrap_or(now)),
                Some(connection) if connection.is_closed() => at(now),
                Some(_) => {}
            }
        }
        for (region, connection) in &self.connections {
            if Some(*region) != self.home {
                at(if connection.is_closed() {
                    now
                } else {
                    connection.last_send() + DERP_IDLE
                });
            }
        }
        next
    }

    /// Runs the timers and publishes what is reported. Due at
    /// [`DataPlane::next_deadline`]; running it earlier does no harm.
    fn tick(&mut self, now: Instant) {
        self.shared
            .timer_runs
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.tick_due = None;
        self.last_tick = now;
        if let Some(device) = &mut self.device {
            let outputs = device.tick(now);
            let active: BTreeSet<NodePublic> = device
                .peer_keys()
                .filter(|k| device.has_session(k, now))
                .copied()
                .collect();
            let stats: HashMap<NodePublic, PeerStats> =
                device.stats().map(|(k, s)| (*k, *s)).collect();
            *self.shared.stats.lock().unwrap_or_else(|e| e.into_inner()) = Arc::new(stats);
            self.dispatch(outputs);
            let mut derp = Vec::new();
            self.magic.probe_relays(&active, now, &mut derp);
            self.flush(derp);
            self.shared.status.send_if_modified(|s| {
                let changed = *s.active_peers != active;
                if changed {
                    s.active_peers = Arc::new(active);
                }
                changed
            });
        }
        let mut derp = Vec::new();
        if self.magic.tick(now, &mut derp) {
            // The network changed: connections opened before may be dead.
            // The sockets are bound again at once; the connections follow
            // once the network has been quiet for a moment.
            self.relink_at = Some(now + RELINK_QUIET);
            self.round_trips = derp::RoundTrips::default();
        }
        if self.relink_at.is_some_and(|at| now >= at) {
            self.relink_at = None;
            self.relink();
        }
        self.flush(derp);
        let paths = self.magic.direct_paths(now);
        let mut latencies: HashMap<NodePublic, Duration> = self.magic.relay_latencies().clone();
        latencies.extend(paths.iter().map(|(k, p)| (*k, p.1)));
        *self
            .shared
            .latencies
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Arc::new(latencies);
        let direct: BTreeMap<NodePublic, SocketAddr> =
            paths.into_iter().map(|(k, p)| (k, p.0)).collect();
        self.shared.status.send_if_modified(|s| {
            let changed = *s.direct_paths != direct;
            if changed {
                s.direct_paths = Arc::new(direct);
            }
            changed
        });
        self.connections.retain(|region, connection| {
            !connection.is_closed() && (Some(*region) == self.home || connection.idle() < DERP_IDLE)
        });
        if let Some(home) = self.home
            && !self.connections.contains_key(&home)
            && !self.connecting.contains_key(&home)
            && self.home_retry.is_none_or(|at| now >= at)
        {
            self.connect(home);
        }
    }
}

async fn data_loop(
    shared: Arc<Shared>,
    mut outbound: mpsc::Receiver<Vec<u8>>,
    inbound: mpsc::Sender<Vec<u8>>,
    mut disco_pings: mpsc::Receiver<(NodePublic, oneshot::Sender<DiscoPong>)>,
) {
    let mut node_key = shared.node_key.subscribe();
    let mut netmap = shared.netmap.subscribe();
    // The control task may have started with the last map already.
    node_key.mark_changed();
    netmap.mark_changed();
    let mut live = shared.live.subscribe();
    let (mut plane, mut arrivals) = DataPlane::new(shared.clone(), inbound);
    // No fixed beat: the task sleeps until the next deadline of what it
    // keeps, and while idle it has none (see `TICK`).
    let timer = tokio::time::sleep(Duration::ZERO);
    tokio::pin!(timer);
    let mut armed: Option<Instant> = None;
    let (mut relayed, mut datagrams) = (Vec::new(), Vec::new());
    loop {
        // Whatever happened last may have moved the deadline.
        let deadline = plane.next_deadline(clock());
        if deadline != armed {
            if let Some(at) = deadline {
                timer.as_mut().reset(tokio::time::Instant::from_std(at));
            }
            armed = deadline;
        }
        let held = plane.held_queue();
        let full = (!plane.arrived.is_empty()).then(|| plane.inbound.clone());
        let mut udp_wait = plane.magic.udp_wait();
        let taking = held.is_none() && udp_wait.is_none();
        let portmap = plane.magic.port_mapper().cloned();
        let socket_failure = plane.magic.socket_failure();
        let derp_ended = plane.derp_ended.clone();
        let mut timed = false;
        tokio::select! {
            () = shared.cancel.cancelled() => return,
            Some(packet) = outbound.recv(), if taking => {
                plane.send_packet(packet);
                // Take what else is waiting, so runs of datagrams go out
                // together, until something holds sending back.
                for _ in 1..OUTBOUND_BATCH {
                    if !plane.held.is_empty() || plane.magic.udp_blocked() {
                        break;
                    }
                    match outbound.try_recv() {
                        Ok(packet) => plane.send_packet(packet),
                        Err(_) => break,
                    }
                    if plane.magic.udp_queued() >= OUTBOUND_BATCH {
                        plane.magic.flush_udp(true);
                    }
                }
            }
            result = async { udp_wait.as_mut().expect("guarded").ready().await }, if udp_wait.is_some() => {
                plane.magic.udp_resumed(result);
            }
            permit = async { held.clone().expect("guarded").reserve_owned().await }, if held.is_some() => {
                if let Ok(permit) = permit {
                    plane.release_held(permit);
                }
            }
            _ = async { full.as_ref().expect("guarded").reserve().await.map(drop) }, if full.is_some() => {}
            1.. = arrivals.received.recv_many(&mut relayed, INBOUND_BATCH), if full.is_none() => {
                let now = clock();
                for message in relayed.drain(..) {
                    plane.on_derp(message, now);
                }
            }
            1.. = arrivals.udp.recv_many(&mut datagrams, INBOUND_BATCH), if full.is_none() => {
                let now = clock();
                for datagram in datagrams.drain(..) {
                    plane.on_udp(datagram, now);
                }
            }
            () = socket_failure => plane.magic.recover_socket(clock()),
            Some((epoch, report)) = arrivals.reports.recv() => {
                if plane.magic.socket_epoch == epoch { plane.on_report(report); }
            }
            Some((peer, reply)) = disco_pings.recv() => {
                let mut derp = Vec::new();
                if !plane.magic.ping(peer, clock(), &mut derp, reply) {
                    tracing::debug!(peer = %peer.short(), "no disco key to ping");
                }
                plane.flush(derp);
            }
            Ok(()) = node_key.changed() => {
                let key = node_key.borrow_and_update().clone();
                if let Some(key) = key {
                    plane.set_node_key(key);
                }
            }
            Ok(()) = netmap.changed() => {
                let map = netmap.borrow_and_update().clone();
                if let Some(map) = map {
                    plane.set_netmap(&map);
                }
            }
            Ok(()) = live.changed() => {
                live.mark_unchanged();
                plane.set_live();
            }
            Some(Ok((region, epoch, started, result))) = plane.probes.join_next(), if !plane.probes.is_empty() => {
                plane.finish_wake_probe(region, epoch, started, result);
            }
            Some((region, attempt, result)) = arrivals.connected.recv() => {
                if plane.connecting.get(&region).is_none_or(|(n, _)| *n != attempt) {
                    continue;
                }
                plane.connecting.remove(&region);
                let replacing = plane.replacing.remove(&region);
                match result {
                    Ok(mut connection) if plane.derp_map.regions.contains_key(&region) => {
                        connection.checked_wake = shared.wake_epoch.load(std::sync::atomic::Ordering::Relaxed);
                        if let Some((epoch, started)) = replacing
                            && epoch == connection.checked_wake
                            && shared.wake_probe.load(std::sync::atomic::Ordering::Relaxed)
                            && !plane.magic.is_enabled()
                        {
                            let elapsed = clock().saturating_duration_since(started);
                            let reason = rivulet_core::reason::Reason::tailscale_wake_reconnected(region, elapsed.as_millis() as u64);
                            shared.status.send_modify(|s| s.wake_relay = Some(reason));
                        }
                        plane.awaiting_traffic.remove(&region);
                        // Home may have moved while it connected.
                        connection.set_preferred(Some(region) == plane.home);
                        if connection.websocket {
                            plane.websocket_regions.insert(region);
                        } else {
                            plane.websocket_regions.remove(&region);
                        }
                        if Some(region) == plane.home {
                            plane.home_is_up();
                        }
                        for frame in plane.connecting_frames.remove(&region).unwrap_or_default() {
                            let _ = connection.try_queue(frame);
                        }
                        plane.connections.insert(region, connection);
                    }
                    Ok(_) => {
                        plane.connecting_frames.remove(&region);
                    }
                    Err(error) => {
                        if replacing.is_some() {
                            shared.status.send_modify(|s| s.wake_relay = Some(rivulet_core::reason::Reason::tailscale_wake_unverified(region)));
                        }
                        plane.connecting_frames.remove(&region);
                        tracing::warn!(region, %error, "DERP connection failed");
                        if Some(region) == plane.home {
                            shared.set_error(Some(format!("{RELAY_ERROR}: DERP region {region}: {error}")));
                            plane.home_retry = Some(clock() + plane.home_backoff.next());
                        }
                    }
                }
            }
            Some(choice) = arrivals.measured.recv() => {
                plane.measuring = false;
                // Reaching no region says nothing about where home is.
                let home = plane.home.filter(|h| plane.derp_map.regions.contains_key(h));
                plane.set_home(choice.or(home));
            }
            // The sockets may need binding again: look at once.
            () = shared.network.notified() => {
                timed = true;
                plane.tick(clock());
            }
            () = async { portmap.as_ref().expect("guarded").changed().await }, if portmap.is_some() => {}
            () = derp_ended.notified() => {}
            () = &mut timer, if armed.is_some() => {
                armed = None;
                timed = true;
                plane.tick(clock());
            }
        }
        if !timed {
            plane.touch();
        }
        plane.deliver();
        if plane.magic.flush_udp(!outbound.is_empty()) {
            rivulet_transport::batch_udp::make_way().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tailcfg::{GoTime, Node as TailNode};

    #[test]
    fn peers_from_the_netmap() {
        let me = NodePublic([1; 32]);
        let peer = |id: i64, key: u8| TailNode {
            id,
            key: NodePublic([key; 32]),
            addresses: vec![format!("100.64.0.{id}/32").parse().unwrap()],
            home_derp: 7,
            ..TailNode::default()
        };
        let mut netmap = Netmap::default();
        netmap.peers.insert(2, peer(2, 2));
        let mut expired = peer(3, 3);
        expired.key_expiry = GoTime(Some(1));
        netmap.peers.insert(3, expired);
        let mut wg_only = peer(4, 4);
        wg_only.is_wire_guard_only = true;
        netmap.peers.insert(4, wg_only);
        netmap.peers.insert(5, peer(5, 1));
        let mut subnet = peer(6, 6);
        subnet.allowed_ips = Some(vec![
            "100.64.0.6/32".parse().unwrap(),
            "10.0.0.0/24".parse().unwrap(),
        ]);
        netmap.peers.insert(6, subnet);
        let (configs, regions) =
            peer_configs(&netmap, &me, &DiscoPublic::default(), true, false, None);
        let keys: Vec<_> = configs.iter().map(|c| c.key.0[0]).collect();
        assert_eq!(keys, [2, 6]);
        assert_eq!(configs[1].allowed_ips.len(), 2);
        assert_eq!(regions[&NodePublic([2; 32])], 7);
        assert!(
            configs.iter().all(|c| c.first_packet.is_none()),
            "no own address"
        );

        // New sessions start with this node's disco key, from its address
        // of the peer's family; not with WireGuard-only peers.
        let disco = DiscoPublic([9; 32]);
        netmap.node = Some(TailNode {
            addresses: vec![
                "fd7a::1/128".parse().unwrap(),
                "100.64.0.1/32".parse().unwrap(),
            ],
            ..TailNode::default()
        });
        netmap.peers.get_mut(&4).unwrap().endpoints = vec!["192.0.2.4:51820".parse().unwrap()];
        let (configs, _) = peer_configs(&netmap, &me, &disco, true, true, None);
        let first = |key: u8| {
            configs
                .iter()
                .find(|c| c.key.0[0] == key)
                .unwrap()
                .first_packet
                .clone()
        };
        let src: IpAddr = "100.64.0.1".parse().unwrap();
        let dst: IpAddr = "100.64.0.2".parse().unwrap();
        assert_eq!(
            first(2)
                .as_deref()
                .and_then(crate::ping::advertised_disco_key),
            Some(disco)
        );
        assert_eq!(
            first(2).unwrap()[12..20],
            [src, dst]
                .map(|ip| match ip {
                    IpAddr::V4(v4) => v4.octets(),
                    IpAddr::V6(_) => unreachable!(),
                })
                .concat()[..]
        );
        assert_eq!(first(4), None);
        netmap.node = None;
        netmap.peers.get_mut(&4).unwrap().endpoints.clear();

        // Exit routes go only to the chosen exit node.
        let mut exit = peer(7, 7);
        exit.name = "gateway.tailnet.example.".into();
        exit.allowed_ips = Some(vec![
            "100.64.0.7/32".parse().unwrap(),
            "0.0.0.0/0".parse().unwrap(),
            "::/0".parse().unwrap(),
        ]);
        netmap.peers.insert(7, exit);
        let routes = |exit: Option<&str>| {
            let (configs, _) =
                peer_configs(&netmap, &me, &DiscoPublic::default(), false, false, exit);
            configs
                .into_iter()
                .find(|c| c.key == NodePublic([7; 32]))
                .unwrap()
                .allowed_ips
                .len()
        };
        assert_eq!(routes(None), 1);
        assert_eq!(routes(Some("gateway")), 3);
        assert_eq!(routes(Some("100.64.0.2")), 1, "not an exit node");
    }

    /// Reaches nothing: the control server stays out of reach.
    struct NoDialer(rivulet_core::component::Capabilities);
    impl Dialer for NoDialer {
        fn capabilities(&self) -> &rivulet_core::component::Capabilities {
            &self.0
        }
        fn connect<'a>(
            &'a self,
            _: &'a rivulet_core::flow::FlowContext,
            _: &'a rivulet_core::addr::Target,
        ) -> rivulet_core::component::BoxFuture<
            'a,
            Result<rivulet_core::stream::Duplex, rivulet_core::error::FlowError>,
        > {
            Box::pin(async { Err(unreachable()) })
        }
        fn open_datagrams<'a>(
            &'a self,
            _: &'a rivulet_core::flow::FlowContext,
        ) -> rivulet_core::component::BoxFuture<
            'a,
            Result<rivulet_core::datagram::DatagramSession, rivulet_core::error::FlowError>,
        > {
            Box::pin(async { Err(unreachable()) })
        }
    }

    fn unreachable() -> rivulet_core::error::FlowError {
        rivulet_core::error::FlowError::new(rivulet_core::error::FlowErrorKind::Io, "unreachable")
    }

    fn config(dir: &std::path::Path) -> NodeConfig {
        NodeConfig {
            tag: Tag::new("ts").unwrap(),
            control_url: "http://127.0.0.1:9".parse().unwrap(),
            state_dir: dir.into(),
            hostname: "idle".into(),
            auth_key: None,
            ephemeral: false,
            extra_ca_pem: None,
            accept_routes: false,
            exit_node: None,
            routable_ips: Vec::new(),
            request_tags: Vec::new(),
            version: "test".into(),
            direct: false,
            direct_udp: None,
            listen_port: 0,
            lan_dialer: None,
        }
    }

    const CAPABILITIES: rivulet_core::component::Capabilities =
        rivulet_core::component::Capabilities {
            tcp: true,
            udp: rivulet_core::component::UdpSupport::Native,
            multiplexed: false,
            requires_privilege: false,
        };

    fn prepared_node(dir: &std::path::Path) -> Node {
        let dialer = Arc::new(NoDialer(CAPABILITIES));
        Node::prepare(config(dir), dialer, BufPool::new(1 << 20)).unwrap()
    }

    fn map_for(me: &NodePublic) -> Netmap {
        let mut map = Netmap {
            node: Some(TailNode {
                key: *me,
                machine_authorized: true,
                home_derp: 7,
                addresses: vec!["100.64.0.1/32".parse().unwrap()],
                ..TailNode::default()
            }),
            ..Netmap::default()
        };
        for region_id in [7, 8] {
            let region = crate::tailcfg::DerpRegion {
                region_id,
                ..Default::default()
            };
            map.derp_map.regions.insert(region_id, region);
        }
        map
    }

    /// The control server is out of reach: a restart works with the last
    /// network map, at the last home relay.
    #[tokio::test]
    async fn a_restart_starts_with_the_last_network_map() {
        let dir = tempfile::tempdir().unwrap();
        let state_dir = StateDir::open(dir.path()).unwrap();
        let mut state = state_dir.load().unwrap();
        let key = PrivateKey::generate();
        state.node = Some(key.clone());
        state_dir.save(&state).unwrap();
        let me = NodePublic::of(&key);
        let url = config(dir.path()).control_url.to_string();
        let mut maps = MapStore::new(state_dir, url);
        maps.write(&map_for(&me), clock()).await;

        let node = prepared_node(dir.path());
        assert_eq!(node.status().borrow().login, Login::Starting);
        node.start_control();
        let mut status = node.status();
        let resumed = status.wait_for(|s| s.login == Login::LoggedIn && s.home_derp == Some(7));
        let resumed = timeout(Duration::from_secs(5), resumed)
            .await
            .expect("in use without the control server")
            .unwrap()
            .clone();
        assert!(!resumed.map_connected);
        assert!(resumed.netmap.unwrap().admits(&me, unix_now()));
        // Out of reach themselves, the relays do not change that.
        sleep(Duration::from_millis(200)).await;
        assert_eq!(status.borrow().home_derp, Some(7));
    }

    /// Whether the user logged in once is in the state directory alone: it
    /// survives a restart, and another directory knows nothing of it. A link
    /// that was only opened is no login.
    #[tokio::test]
    async fn a_completed_login_is_known_from_the_state_directory() {
        let known = |dir: &std::path::Path| prepared_node(dir).status().borrow().node_key.is_some();
        let dir = tempfile::tempdir().unwrap();
        assert!(!known(dir.path()), "never logged in");
        let state_dir = StateDir::open(dir.path()).unwrap();
        let mut state = state_dir.load().unwrap();
        state.pending = Some(PrivateKey::generate());
        state_dir.save(&state).unwrap();
        assert!(!known(dir.path()), "the link was opened");
        state.node = state.pending.take();
        state_dir.save(&state).unwrap();
        assert!(known(dir.path()), "logged in");
        assert!(known(dir.path()), "restarted");
        let other = tempfile::tempdir().unwrap();
        assert!(!known(other.path()), "another state directory");
    }

    /// No control server says that a key expired: the clock does.
    #[tokio::test]
    async fn keys_expire_without_the_control_server() {
        let dir = tempfile::tempdir().unwrap();
        let node = prepared_node(dir.path());
        let me = NodePublic([1; 32]);
        let mut map = map_for(&me);
        map.node.as_mut().unwrap().key_expiry = GoTime(Some(unix_now() + 1));
        node.shared.netmap.send_replace(Some(Arc::new(map.clone())));
        let mut status = node.status();
        assert!(map.admits(&me, unix_now()));
        let expired = status.wait_for(|_| !map.admits(&me, unix_now()));
        timeout(Duration::from_secs(5), expired)
            .await
            .expect("looked at again")
            .unwrap();
    }

    /// A network that swallows everything: connecting never ends.
    #[derive(Default)]
    struct SilentDialer(std::sync::Mutex<Vec<String>>);
    impl SilentDialer {
        fn dials(&self, host: &str) -> usize {
            let dials = self.0.lock().unwrap();
            dials.iter().filter(|d| d.contains(host)).count()
        }
    }
    impl Dialer for SilentDialer {
        fn capabilities(&self) -> &rivulet_core::component::Capabilities {
            &CAPABILITIES
        }
        fn connect<'a>(
            &'a self,
            _: &'a rivulet_core::flow::FlowContext,
            target: &'a rivulet_core::addr::Target,
        ) -> rivulet_core::component::BoxFuture<
            'a,
            Result<rivulet_core::stream::Duplex, rivulet_core::error::FlowError>,
        > {
            self.0.lock().unwrap().push(format!("{target:?}"));
            Box::pin(std::future::pending())
        }
        fn open_datagrams<'a>(
            &'a self,
            _: &'a rivulet_core::flow::FlowContext,
        ) -> rivulet_core::component::BoxFuture<
            'a,
            Result<rivulet_core::datagram::DatagramSession, rivulet_core::error::FlowError>,
        > {
            Box::pin(async { Err(unreachable()) })
        }
    }

    /// Connections being opened when the network changes are lost with the
    /// old network: neither the control server nor the relay waits for
    /// them to time out.
    #[tokio::test(start_paused = true)]
    async fn a_network_change_starts_over_with_connections_being_opened() {
        let dir = tempfile::tempdir().unwrap();
        let egress = Arc::new(rivulet_transport::RuntimeEgress::default());
        let dialer = Arc::new(SilentDialer::default());
        let config = NodeConfig {
            direct: true,
            direct_udp: Some(Arc::new(rivulet_transport::EgressPolicy {
                runtime: Some(egress.clone()),
                ..Default::default()
            })),
            ..config(dir.path())
        };
        let node = Node::prepare(config, dialer.clone(), BufPool::new(1 << 20)).unwrap();
        node.start_control();
        sleep(Duration::from_millis(1)).await;
        node.shared
            .node_key
            .send_replace(Some(PrivateKey::generate()));
        let mut netmap = Netmap::default();
        netmap.derp_map.regions.insert(
            1,
            crate::tailcfg::DerpRegion {
                region_id: 1,
                nodes: vec![crate::tailcfg::DerpNode {
                    host_name: "relay.test".into(),
                    stun_port: -1,
                    ..Default::default()
                }],
                ..Default::default()
            },
        );
        node.shared.netmap.send_replace(Some(Arc::new(netmap)));
        let mut status = node.status();
        status.wait_for(|s| s.home_derp == Some(1)).await.unwrap();
        sleep(Duration::from_millis(1)).await;
        assert_eq!(dialer.dials("relay.test"), 1);
        let control = dialer.dials("127.0.0.1");
        assert_eq!(control, 1);
        egress.note_network_change();
        node.network_changed();
        sleep(RELINK_QUIET + Duration::from_millis(10)).await;
        assert_eq!(dialer.dials("relay.test"), 2);
        assert_eq!(dialer.dials("127.0.0.1"), 2);
    }

    /// Peers send to the old home region until the control server has told
    /// them, and the new one may be connected already.
    #[tokio::test(start_paused = true)]
    async fn moving_home_keeps_the_relay_connections() {
        let dir = tempfile::tempdir().unwrap();
        let node = prepared_node(dir.path());
        let (inbound, _packets) = mpsc::channel(1);
        let (mut plane, _arrivals) = DataPlane::new(node.shared.clone(), inbound);
        plane.node = Some(PrivateKey::generate());
        let mut told = Vec::new();
        for region in [1, 2] {
            plane.derp_map.regions.insert(
                region,
                crate::tailcfg::DerpRegion {
                    region_id: region,
                    ..Default::default()
                },
            );
            let (connection, notes) = derp::testing::connection(region, region == 1).await;
            plane.connections.insert(region, connection);
            told.push(notes);
        }
        plane.home = Some(1);
        assert_eq!(told[0].recv().await, Some(true));
        sleep(Duration::from_secs(50)).await;
        let trouble = format!("{RELAY_ERROR}: DERP region 1: timed out");
        node.shared.set_error(Some(trouble));
        plane.set_home(Some(2));
        assert!(plane.connecting.is_empty(), "connected already");
        assert_eq!(node.shared.status.borrow().last_error, None);
        assert_eq!(told[0].recv().await, Some(false));
        assert_eq!(told[1].recv().await, Some(true));
        sleep(DERP_IDLE - Duration::from_secs(1)).await;
        plane.tick(clock());
        assert_eq!(plane.connections.len(), 2);
        sleep(Duration::from_secs(2)).await;
        plane.tick(clock());
        assert_eq!(plane.connections.keys().collect::<Vec<_>>(), [&2]);
    }

    /// The wait after failures on one network says nothing about the next.
    #[tokio::test(start_paused = true)]
    async fn a_network_change_ends_the_wait_after_failures() {
        let dir = tempfile::tempdir().unwrap();
        let node = prepared_node(dir.path());
        let mut status = node.status();
        node.start_control();
        // Attempts after 0, 1, 3, 7, 15 and 31 seconds: the next is far off.
        sleep(Duration::from_secs(32)).await;
        node.shared.set_error(None);
        let mut failed_within = async |wait| {
            status.borrow_and_update();
            let failed = status.wait_for(|s| s.last_error.is_some());
            let failed = timeout(Duration::from_millis(wait), failed).await.is_ok();
            node.shared.set_error(None);
            failed
        };
        assert!(!failed_within(100).await);
        node.shared.relink.notify_one();
        assert!(failed_within(100).await);
        // Failing again waits as after a first failure.
        assert!(!failed_within(800).await);
        assert!(failed_within(300).await);
    }

    #[tokio::test(start_paused = true)]
    async fn control_waits_for_activation_and_reports_real_failures() {
        let dir = tempfile::tempdir().unwrap();
        let node = prepared_node(dir.path());
        let mut status = node.status();
        sleep(Duration::from_secs(30)).await;
        assert!(status.borrow().last_error.is_none());
        node.start_control();
        let failed = tokio::time::timeout(
            Duration::from_secs(1),
            status.wait_for(|s| s.last_error.is_some()),
        )
        .await
        .expect("first control attempt")
        .expect("node is running");
        assert!(
            failed
                .last_error
                .as_deref()
                .unwrap()
                .contains("unreachable")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_idle_node_does_not_wake() {
        let dir = tempfile::tempdir().unwrap();
        let node = prepared_node(dir.path());
        node.start_control();
        // The data task subscribes to what follows.
        sleep(Duration::from_millis(1)).await;
        // A node key and a network map with peers, none of them in use.
        node.shared
            .node_key
            .send_replace(Some(PrivateKey::generate()));
        let mut netmap = Netmap::default();
        for id in 2..6u8 {
            netmap.peers.insert(
                i64::from(id),
                TailNode {
                    id: i64::from(id),
                    key: NodePublic([id; 32]),
                    addresses: vec![format!("100.64.0.{id}/32").parse().unwrap()],
                    home_derp: 7,
                    ..TailNode::default()
                },
            );
        }
        node.shared.netmap.send_replace(Some(Arc::new(netmap)));
        let runs = || {
            node.shared
                .timer_runs
                .load(std::sync::atomic::Ordering::Relaxed)
        };
        sleep(Duration::from_secs(1)).await;
        let settled = runs();
        // Taking the key and the network map runs the timers once, to
        // publish.
        assert_eq!(settled, 1);
        let device = node.shared.stats.lock().unwrap().len();
        assert_eq!(device, 4, "the peers reached the device");
        sleep(Duration::from_secs(3600)).await;
        assert_eq!(runs(), settled, "woke while idle");
        // The engine's notice of a network change is looked at at once.
        node.network_changed();
        sleep(Duration::from_millis(1)).await;
        assert_eq!(runs(), settled + 1);
    }

    #[test]
    fn backoff_grows_and_resets() {
        let mut backoff = Backoff::new();
        assert_eq!(backoff.next(), Duration::from_secs(1));
        assert_eq!(backoff.next(), Duration::from_secs(2));
        for _ in 0..10 {
            backoff.next();
        }
        assert_eq!(backoff.next(), MAX_BACKOFF);
        backoff.reset();
        assert_eq!(backoff.next(), Duration::from_secs(1));
    }
}
