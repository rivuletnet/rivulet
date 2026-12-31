//! The `tailscale` endpoint: a tailnet node in the engine.
//!
//! A [`Runtime`] holds the [`Node`], a userspace TCP/IP stack on a channel
//! device, and a bridge task that moves IP packets between the two through
//! the [`Filter`]. Connections routed to the endpoint are opened by the
//! stack from this node's tailnet address: to peers and the subnets they
//! serve, and to everything else through the exit node when one is set.
//! Connections the tailnet opens to this node, to the subnets it routes or
//! through it as an exit node become flows of the endpoint's inbound (see
//! [`crate::inbound`]). The runtime survives reloads that keep the node's
//! identity: a replacement instance takes it over through
//! [`Inbound::handoff`] and only changes the rest (the dialer, the auth key,
//! routes, the exit node), so the node neither logs in again nor drops
//! connections.
use crate::{
    Node, NodeConfig,
    filter::{Acl, Filter, Served},
    key::NodePublic,
    magicdns::{Claimed, MagicDns, Tailnet, View},
    node::{Login, Status, is_default_route, peer_routes, unix_now, usable_peer},
    peerapi::PeerApi,
    send::Outgoing,
    settings::Settings,
    state::ExitChoice,
    taildrop::{Place, Taildrop},
    wireguard::PeerStats,
};
use ipnet::IpNet;
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    component::{
        BoxFuture, BuildContext, BuildError, Capabilities, Claims, ComponentRef, Dialer, Endpoint,
        EndpointFactory, FileRef, FlowSink, Handoff, Inbound, NameLookup, NameService,
        ResolveStrategy, Resolver, SettingsError, SettingsFactory, StatusChanges, UdpSupport,
        ValidatedSettings,
    },
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::FlowContext,
    reason::Reason,
    share::{FileShare, ShareError, ShareErrorKind, ShareEvent, ShareEvents, WaitingFile},
    stream::Duplex,
};
use rivulet_netstack::resolve::{Resolve, ResolvingSend};
use rivulet_netstack::{
    channel::{self, ChannelQueue},
    stack::{Offer, Stack, StackConfig, StackHandle},
};
use rivulet_wireguard::{
    bridge::{self, Hooks},
    inbound::{self, SinkSlot},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fmt,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{sync::watch, task::JoinHandle};

/// The configuration `type` of the endpoint.
pub const TYPE: &str = "tailscale";
/// The MTU of the tunnel, as Tailscale's own.
const MTU: usize = 1280;
/// How long `login` waits for a login URL or a login.
const LOGIN_WAIT: Duration = Duration::from_secs(10);
/// A peer heard from this recently is not offline: one that gets packets it
/// has no answer to still sends WireGuard keepalives, 10 seconds apart.
const HEARD: Duration = Duration::from_secs(30);
/// How long `set_exit_node` waits for the views to show the choice.
const VIEW_WAIT: Duration = Duration::from_secs(2);
/// How often stale partial files of Taildrop are looked for.
const SWEEP_EVERY: Duration = Duration::from_secs(600);
/// The inbox of received files, in the state directory (as Tailscale's
/// `files` directory).
const INBOX: &str = "files";
/// Connections from the tailnet waiting for the engine, at most.
const OFFERS: usize = 1024;
/// Tailscale's address ranges, which an exit node does not forward to.
const TAILNET_RANGES: [&str; 2] = ["100.64.0.0/10", "fd7a:115c:a1e0::/48"];

/// What decides a node's identity: when one of these changes, a new node
/// starts; everything else changes on the running one.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Identity {
    state_dir: PathBuf,
    control_url: String,
    hostname: String,
    ephemeral: bool,
    extra_ca_pem: Option<Vec<u8>>,
    /// The stack's UDP sessions are set up with it.
    udp_timeout: Duration,
    compact: bool,
}

/// Settings that change on a running node.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Live {
    accept_routes: bool,
    /// The exit node in use: the one chosen, else `configured_exit_node`;
    /// none when the choice is to use none.
    exit_node: Option<String>,
    /// The `exit_node` setting.
    configured_exit_node: Option<String>,
    /// What `tailscale.set_exit_node` chose.
    exit_choice: ExitChoice,
    exit_node_allow_lan_access: bool,
    advertise_routes: Vec<IpNet>,
    advertise_exit_node: bool,
}

impl Live {
    /// The settings, with the exit node chosen at runtime.
    fn of(s: &Settings, choice: &ExitChoice) -> Self {
        Self {
            accept_routes: s.accept_routes,
            exit_node: effective_exit(choice, s.exit_node.as_ref()),
            configured_exit_node: s.exit_node.clone(),
            exit_choice: choice.clone(),
            exit_node_allow_lan_access: s.exit_node_allow_lan_access,
            advertise_routes: s.advertise_routes.clone(),
            advertise_exit_node: s.advertise_exit_node,
        }
    }
}

/// The exit node in use for a choice and the `exit_node` setting.
fn effective_exit(choice: &ExitChoice, configured: Option<&String>) -> Option<String> {
    match choice {
        ExitChoice::Setting => configured.cloned(),
        ExitChoice::Off => None,
        ExitChoice::Node(node) => Some(node.clone()),
    }
}

/// A running node with its stack, shared by the instances that took it
/// over.
pub struct Runtime {
    identity: Identity,
    node: Node,
    tailnet: Arc<Tailnet>,
    handle: StackHandle,
    stack: Mutex<Option<Stack<ChannelQueue>>>,
    live: watch::Sender<Live>,
    /// The engine's direct outbound, whatever the `detour`: for local
    /// networks the exit node does not carry and for connections from the
    /// tailnet to this node's own address.
    direct: Arc<RwLock<Arc<dyn Dialer>>>,
    sink: Arc<SinkSlot>,
    runs: AtomicU64,
    /// The exit node chosen at runtime, kept in the state directory's
    /// `prefs.json`; it overrides the `exit_node` setting.
    chosen_exit: Mutex<ExitChoice>,
    /// The replies pings wait for.
    replies: Arc<crate::ping::Replies>,
    /// The ACL and the connections this node opened.
    filter: Arc<Mutex<Filter>>,
    taildrop: Arc<Taildrop>,
    peerapi: Arc<PeerApi>,
    outgoing: Arc<Outgoing>,
    tag: rivulet_core::tag::Tag,
    pool: BufPool,
    tasks: [JoinHandle<()>; 4],
}

impl fmt::Debug for Runtime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Runtime")
            .field("identity", &self.identity.state_dir)
            .finish_non_exhaustive()
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Runtime {
    #[allow(clippy::too_many_arguments)]
    fn start(
        identity: Identity,
        mut config: NodeConfig,
        live: Live,
        dialer: Arc<dyn Dialer>,
        direct: Arc<dyn Dialer>,
        resolver: Arc<dyn Resolver>,
        place: Place,
        pool: BufPool,
    ) -> Result<Arc<Self>, BuildError> {
        let direct = Arc::new(RwLock::new(direct));
        config.lan_dialer = Some(direct.clone());
        let tag = config.tag.clone();
        let chosen_exit = live.exit_choice.clone();
        let mut node = Node::prepare(config, dialer.clone(), pool.clone())?;
        let taildrop = Taildrop::new(place);
        let packets = node.take_packets().expect("a new node has its packets");
        let (queue, port) = channel::pair(bridge::channel_config(MTU))?;
        let (offers, offers_rx) = tokio::sync::mpsc::channel(OFFERS);
        let mut stack_config = StackConfig::default().with_pool(pool.clone());
        if identity.compact {
            stack_config = stack_config.with_compact_memory();
        }
        stack_config.udp = stack_config.udp.with_idle_timeout(identity.udp_timeout);
        // Offers beyond the queue are dropped, which refuses them.
        let stack = Stack::spawn(
            queue,
            move |offer: Offer| drop(offers.try_send(offer)),
            stack_config,
        )?;
        let handle = stack.handle();
        let tailnet = Arc::new(Tailnet::default());
        let filter = Arc::new(Mutex::new(Filter::default()));
        let (live, live_rx) = watch::channel(live);
        let sink = Arc::new(SinkSlot::default());
        let peerapi = PeerApi::new(
            node.status(),
            filter.clone(),
            taildrop.clone(),
            resolver,
            pool.clone(),
        );
        let replies = Arc::new(crate::ping::Replies::default());
        let views = tokio::spawn(follow(
            node.status(),
            live_rx,
            tailnet.clone(),
            filter.clone(),
            peerapi.clone(),
            replies.clone(),
            node.services(),
        ));
        let bridge = {
            let hooks = TailnetHooks {
                filter: filter.clone(),
                replies: replies.clone(),
            };
            let (to_node, pool) = (node.sender(), pool.clone());
            tokio::spawn(async move { bridge::run(port, packets, to_node, &hooks, pool).await })
        };
        let local = filter.clone();
        let admission = tokio::spawn(inbound::admit(
            offers_rx,
            tag.clone(),
            sink.clone(),
            Arc::new(move |ip| local.lock().unwrap_or_else(|e| e.into_inner()).is_local(ip)),
            direct.clone(),
            Some({
                // The peerAPI's connections, to this node's own addresses.
                let (peerapi, local) = (peerapi.clone(), filter.clone());
                Arc::new(move |offer: rivulet_netstack::tcp::TcpOffer| {
                    let destination = offer.destination();
                    let mine = local
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .is_local(destination.ip());
                    if mine && peerapi.serves(destination) {
                        let source = offer.source();
                        tokio::spawn(peerapi.clone().serve(Box::new(offer), source, destination));
                        return None;
                    }
                    Some(offer)
                }) as inbound::InterceptTcp
            }),
        ));
        let sweeper = {
            let taildrop = taildrop.clone();
            tokio::spawn(async move {
                loop {
                    taildrop.sweep(SystemTime::now());
                    tokio::time::sleep(SWEEP_EVERY).await;
                }
            })
        };
        let runtime = Arc::new(Self {
            identity,
            node,
            tailnet,
            handle,
            stack: Mutex::new(Some(stack)),
            live,
            direct,
            sink,
            runs: AtomicU64::new(0),
            chosen_exit: Mutex::new(chosen_exit),
            replies,
            filter,
            taildrop,
            peerapi,
            outgoing: Arc::default(),
            tag,
            pool,
            tasks: [views, bridge, admission, sweeper],
        });
        runtime
            .node
            .set_pinger(Arc::new(RuntimePinger(Arc::downgrade(&runtime))));
        Ok(runtime)
    }

    fn stop(&self) {
        self.outgoing.cancel_all();
        self.node.stop();
        for task in &self.tasks {
            task.abort();
        }
        self.sink.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(stack) = self.stack.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = stack.stop();
        }
    }

    /// Changes what changes without a new node.
    fn apply(
        &self,
        settings: &Settings,
        dialer: Arc<dyn Dialer>,
        direct: Arc<dyn Dialer>,
        resolver: Arc<dyn Resolver>,
        place: Place,
    ) {
        self.taildrop.set_place(place);
        self.peerapi.set_resolver(resolver);
        self.node.set_dialer(dialer.clone());
        *self.direct.write().unwrap_or_else(|e| e.into_inner()) = direct;
        self.node.set_auth_key(settings.auth_key.clone());
        self.node.set_accept_routes(settings.accept_routes);
        self.node.set_direct(settings.direct);
        self.node.set_listen_port(settings.listen_port);
        self.node
            .set_advertised(settings.routable_ips(), settings.advertise_tags.clone());
        let chosen = self
            .chosen_exit
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        self.set_live(Live::of(settings, &chosen));
    }

    fn set_live(&self, live: Live) {
        self.node.set_exit_node(live.exit_node.clone());
        self.live.send_if_modified(|l| {
            let changed = *l != live;
            *l = live.clone();
            changed
        });
    }

    /// Chooses the exit node (or none) over the `exit_node` setting, or
    /// drops the choice; kept in the state directory.
    fn choose_exit_node(&self, choice: ExitChoice) -> Result<(), String> {
        let choice = match choice {
            ExitChoice::Node(node) if node.trim().is_empty() => {
                return Err("an exit node needs a name or tailnet address".into());
            }
            ExitChoice::Node(node) => ExitChoice::Node(node.trim().to_owned()),
            other => other,
        };
        let dir =
            crate::state::StateDir::open(&self.identity.state_dir).map_err(|e| e.to_string())?;
        let mut prefs = dir.load_prefs();
        prefs.set_exit_choice(&choice);
        dir.save_prefs(&prefs).map_err(|e| e.to_string())?;
        let mut live = self.live.borrow().clone();
        live.exit_node = effective_exit(&choice, live.configured_exit_node.as_ref());
        live.exit_choice = choice.clone();
        *self.chosen_exit.lock().unwrap_or_else(|e| e.into_inner()) = choice;
        self.set_live(live);
        Ok(())
    }

    /// The tailnet address of the peer `peer` names: its MagicDNS name,
    /// device name or one of its addresses (or an address of a subnet it
    /// routes).
    fn peer_ip(&self, peer: &str) -> Result<IpAddr, String> {
        let status = self.node.status();
        let netmap = status.borrow().netmap.clone().ok_or("not logged in yet")?;
        if let Ok(ip) = peer.trim().parse::<IpAddr>() {
            return Ok(ip);
        }
        let node = crate::exit::find(&netmap, peer).ok_or_else(|| format!("no peer '{peer}'"))?;
        node.addresses
            .iter()
            .map(IpNet::addr)
            .min_by_key(IpAddr::is_ipv6)
            .ok_or_else(|| format!("peer '{peer}' has no address"))
    }

    /// Pings the peer that owns `ip`.
    async fn ping(
        &self,
        ip: IpAddr,
        kind: crate::ping::PingKind,
        timeout: Duration,
    ) -> Result<crate::ping::PingResult, String> {
        use crate::ping::{PingKind, PingResult};
        let status = self.node.status();
        let netmap = status.borrow().netmap.clone().ok_or("not logged in yet")?;
        let peer = netmap
            .peers
            .values()
            .find(|p| p.addresses.iter().any(|a| a.addr() == ip))
            .or_else(|| {
                netmap
                    .peers
                    .values()
                    .filter(|p| p.routes().iter().any(|n| n.contains(&ip)))
                    .max_by_key(|p| {
                        p.routes()
                            .iter()
                            .filter(|n| n.contains(&ip))
                            .map(IpNet::prefix_len)
                            .max()
                    })
            })
            .ok_or_else(|| format!("{ip} is not a peer's address or in a subnet one routes"))?;
        let node_ip = peer
            .addresses
            .iter()
            .map(IpNet::addr)
            .find(|a| a.is_ipv4() == ip.is_ipv4());
        let node_name = peer.name.trim_end_matches('.').to_owned();
        let src = netmap
            .node
            .as_ref()
            .and_then(|me| {
                me.addresses
                    .iter()
                    .map(IpNet::addr)
                    .find(|a| a.is_ipv4() == ip.is_ipv4())
            })
            .ok_or("this node has no tailnet address of that family")?;
        let started = Instant::now();
        let mut result = PingResult {
            node_ip,
            node_name,
            ..PingResult::default()
        };
        let timed_out = || format!("no answer from {ip} within {}s", timeout.as_secs());
        match kind {
            PingKind::Disco => {
                let pong = tokio::time::timeout(timeout, self.node.disco_ping(peer.key))
                    .await
                    .map_err(|_| timed_out())??;
                result.latency = pong.latency;
                result.endpoint = pong.from;
                if pong.from.is_none() {
                    result.derp_region = Some(peer.derp_region()).filter(|r| *r != 0);
                }
                return Ok(result);
            }
            PingKind::Tsmp | PingKind::Icmp => {
                let made = if kind == PingKind::Tsmp {
                    self.replies.tsmp(src, ip)
                } else {
                    self.replies.echo(src, ip)
                };
                let (packet, answer) = made.ok_or("cannot build the ping")?;
                self.node.send(packet).map_err(|e| e.to_string())?;
                let answer = tokio::time::timeout(timeout, answer).await;
                self.replies.forget_closed();
                let port = answer.map_err(|_| timed_out())?.map_err(|_| timed_out())?;
                result.peerapi_port = port;
            }
            PingKind::PeerApi => {
                let (v4, v6) = peer.peerapi_ports();
                let port = if ip.is_ipv4() { v4 } else { v6 };
                if port == 0 {
                    return Err(format!("{} runs no peerAPI", result.node_name));
                }
                let target = SocketAddr::new(node_ip.unwrap_or(ip), port);
                let ctx = FlowContext::new(
                    rivulet_core::flow::Network::Tcp,
                    self.tag.clone(),
                    SocketAddr::new(src, 0),
                    Target::Socket(target),
                    rivulet_core::generation::Generation::default(),
                );
                let fetch = async {
                    let stream = self
                        .handle
                        .dialer(&[src])
                        .connect(&ctx, &Target::Socket(target))
                        .await
                        .map_err(|e| e.to_string())?;
                    let io = hyper_util::rt::TokioIo::new(rivulet_core::compat::into_tokio(
                        stream,
                        self.pool.clone(),
                    ));
                    let (mut sender, connection) = hyper::client::conn::http1::handshake(io)
                        .await
                        .map_err(|e| e.to_string())?;
                    tokio::spawn(async move {
                        let _ = connection.await;
                    });
                    let request = http::Request::get("/")
                        .header(http::header::HOST, "peer")
                        .body(http_body_util::Empty::<bytes::Bytes>::new())
                        .map_err(|e| e.to_string())?;
                    sender
                        .send_request(request)
                        .await
                        .map_err(|e| e.to_string())
                };
                tokio::time::timeout(timeout, fetch)
                    .await
                    .map_err(|_| timed_out())??;
                result.peerapi_port = Some(port);
            }
        }
        result.latency = started.elapsed();
        Ok(result)
    }

    fn direct(&self) -> Arc<dyn Dialer> {
        self.direct
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

/// Pings for the control server's `PingRequest`, through a runtime the
/// node does not keep alive.
struct RuntimePinger(std::sync::Weak<Runtime>);

impl crate::ping::Pinger for RuntimePinger {
    fn ping(
        &self,
        ip: IpAddr,
        kind: crate::ping::PingKind,
    ) -> BoxFuture<'_, Result<crate::ping::PingResult, String>> {
        Box::pin(async move {
            let runtime = self.0.upgrade().ok_or("the endpoint stopped")?;
            runtime.ping(ip, kind, crate::ping::PING_TIMEOUT).await
        })
    }
}

/// Marks what `view` of `map` is good for: the map stays in use without a
/// control connection, but not without a login (`previous` then says what is
/// refused).
fn settle(view: &mut View, status: &Status, map: &crate::netmap::Netmap, previous: &View) {
    let admitted = status
        .node_key
        .is_some_and(|me| map.admits(&me, unix_now()));
    if status.login != Login::LoggedIn || !admitted {
        view.retain_last_scope(previous);
    } else if !status.map_connected {
        view.disconnected();
    }
}

/// Keeps the names, claims, filter and peerAPI in step with the network
/// map and the settings.
async fn follow(
    mut status: watch::Receiver<Status>,
    mut live: watch::Receiver<Live>,
    tailnet: Arc<Tailnet>,
    filter: Arc<Mutex<Filter>>,
    peerapi: Arc<PeerApi>,
    replies: Arc<crate::ping::Replies>,
    services: crate::node::ServiceReporter,
) {
    loop {
        let state = status.borrow_and_update().clone();
        let settings = live.borrow_and_update().clone();
        if let Some(map) = &state.netmap {
            let mut view = View::new(
                map,
                state.node_key.as_ref(),
                settings.accept_routes,
                settings.exit_node.as_deref(),
            );
            let locals: Vec<IpAddr> = map
                .node
                .as_ref()
                .map(|n| n.addresses.iter().map(IpNet::addr).collect())
                .unwrap_or_default();
            let ports = crate::peerapi::ports(&locals);
            peerapi.set_ports(ports);
            replies.set_peerapi_ports(ports);
            peerapi.set_offering_exit(settings.advertise_exit_node);
            services.set(crate::peerapi::services(ports));
            let mut tailnet_ranges: Vec<IpNet> = TAILNET_RANGES
                .iter()
                .map(|r| r.parse().expect("valid prefix"))
                .collect();
            tailnet_ranges.extend(view.prefixes.iter().copied());
            let served = Served {
                routes: settings.advertise_routes.clone(),
                exit: settings.advertise_exit_node,
                tailnet: tailnet_ranges,
            };
            {
                let mut filter = filter.lock().unwrap_or_else(|e| e.into_inner());
                filter.update(Acl::from_netmap(map), locals);
                filter.serve(served);
                filter.set_peerapi(ports);
            }
            settle(&mut view, &state, map, &tailnet.load());
            tailnet.set(view);
        }
        tokio::select! {
            changed = status.changed() => if changed.is_err() { return },
            changed = live.changed() => if changed.is_err() { return },
        }
    }
}

/// What the Tailscale endpoint does to packets crossing the bridge between
/// its stack and the node: what the stack sends is recorded by the filter;
/// what peers send goes to the stack if the filter lets it in. Pings to this
/// node are answered here.
struct TailnetHooks {
    filter: Arc<Mutex<Filter>>,
    replies: Arc<crate::ping::Replies>,
}

impl Hooks for TailnetHooks {
    fn outbound(&self, packet: &[u8], now: Instant) {
        self.filter
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .outbound(packet, now);
    }
    /// Replies a ping waits for and TSMP are taken (before the filter, as
    /// in Go's tstun), the filter may drop the packet, an echo request to
    /// this node is answered.
    fn inbound(
        &self,
        packet: Vec<u8>,
        reply: &tokio::sync::mpsc::Sender<Vec<u8>>,
    ) -> Option<Vec<u8>> {
        let filter = &self.filter;
        let is_local = |ip| {
            filter
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_local(ip)
        };
        match self.replies.inbound(&packet, is_local) {
            crate::ping::Inbound::Pass => {}
            crate::ping::Inbound::Taken => return None,
            crate::ping::Inbound::Answer(pong) => {
                // Not worth waiting for: a ping can be lost.
                let _ = reply.try_send(pong);
                return None;
            }
        }
        let (verdict, local) = {
            let mut filter = filter.lock().unwrap_or_else(|e| e.into_inner());
            let verdict = filter.inbound(&packet, Instant::now());
            let local = crate::filter::Header::parse(&packet)
                .is_some_and(|h| filter.is_local(h.destination));
            (verdict, local)
        };
        if !verdict.passes() {
            tracing::trace!(?verdict, "packet from the tailnet dropped");
            return None;
        }
        if local && let Some(answer) = rivulet_wireguard::echo::reply(&packet) {
            let _ = reply.try_send(answer);
            return None;
        }
        Some(packet)
    }
}

fn not_ready() -> FlowError {
    FlowError::new(
        FlowErrorKind::Io,
        "the tailscale endpoint is not logged in yet",
    )
}

/// Whether `ip` is in a local network: private and link-local ranges, which
/// `exit_node_allow_lan_access` keeps off the exit node.
fn is_lan(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_unique_local() || v6.is_unicast_link_local(),
    }
}

/// The reason when the peer that carries `ip` (its own address, a subnet it
/// serves, else the exit node) is offline: the control server says so now,
/// and nothing `heard` from the peer (see [`HEARD`]) says otherwise. The
/// flag tells whether a peer talks to the control server, so it explains a
/// failure and never prevents an attempt.
fn offline_peer(
    status: &Status,
    view: &View,
    accept_routes: bool,
    ip: IpAddr,
    heard: impl Fn(&NodePublic) -> bool,
) -> Option<Reason> {
    let map = status.netmap.as_deref().filter(|_| status.map_connected)?;
    let me = status.node_key?;
    let now = unix_now();
    let peer = map
        .peers
        .values()
        .filter(|peer| usable_peer(peer, &me, now))
        .filter_map(|peer| {
            let net = peer_routes(peer, accept_routes)
                .iter()
                .filter(|net| net.contains(&ip))
                .map(IpNet::prefix_len)
                .max()?;
            Some((net, peer))
        })
        .max_by_key(|(net, _)| *net)
        .map(|(_, peer)| peer)
        .or_else(|| map.peers.get(&view.exit.as_ref()?.peer?))?;
    if peer.online != Some(false) || heard(&peer.key) {
        return None;
    }
    // As people call it: without the tailnet's domain.
    let name = peer.display_name();
    let device = name.split('.').next().unwrap_or_default();
    Some(Reason::tailscale_peer_offline(
        device.to_owned(),
        ms(peer.last_seen.0),
    ))
}

/// How a connection to an address leaves the endpoint.
#[derive(Debug, PartialEq, Eq)]
enum Way {
    /// Through the tailnet: to a peer or a subnet it serves, or to the exit
    /// node.
    Tailnet,
    /// Directly, through the endpoint's own dialer: a local network the exit
    /// node does not carry (`exit_node_allow_lan_access`).
    Local,
}

/// Opens connections through the tailnet, from this node's addresses. The
/// endpoint dials with it, and so does MagicDNS for servers in the tailnet.
struct TailnetDialer {
    runtime: Arc<Runtime>,
    resolver: Arc<dyn Resolver>,
    strategy: ResolveStrategy,
    capabilities: Capabilities,
}

impl TailnetDialer {
    /// This node's tailnet addresses, once known.
    fn locals(&self) -> Result<Vec<IpAddr>, FlowError> {
        let status = self.runtime.node.status();
        let status = status.borrow();
        let node = status.netmap.as_ref().and_then(|m| m.node.as_ref());
        let locals: Vec<IpAddr> = node
            .map(|n| n.addresses.iter().map(IpNet::addr).collect())
            .unwrap_or_default();
        if status.login != Login::LoggedIn || locals.is_empty() {
            return Err(not_ready());
        }
        Ok(locals)
    }

    /// Which way `ip` goes, or why it cannot be reached.
    fn way(&self, ip: IpAddr) -> Result<Way, FlowError> {
        let view = self.runtime.tailnet.load();
        if view.prefixes.iter().any(|net| net.contains(&ip)) {
            return Ok(Way::Tailnet);
        }
        let Some(exit) = &view.exit else {
            return Err(FlowError::new(
                FlowErrorKind::Unsupported,
                format!(
                    "{ip} is not in the tailnet (no peer or accepted subnet has it) and no exit node is set"
                ),
            ));
        };
        if self.runtime.live.borrow().exit_node_allow_lan_access && is_lan(ip) {
            return Ok(Way::Local);
        }
        match &exit.problem {
            None => Ok(Way::Tailnet),
            Some(problem) => {
                let error = FlowError::new(
                    FlowErrorKind::Io,
                    format!("exit node '{}': {problem}", exit.selector),
                );
                Err(match self.offline(&view, ip) {
                    Some(reason) => error.with_reason(reason),
                    None => error,
                })
            }
        }
    }

    /// See [`offline_peer`].
    fn offline(&self, view: &View, ip: IpAddr) -> Option<Reason> {
        let accept_routes = self.runtime.live.borrow().accept_routes;
        let stats = self.runtime.node.peer_stats();
        let now = Instant::now();
        let heard = |peer: &NodePublic| {
            stats
                .get(peer)
                .and_then(|s| s.last_received)
                .is_some_and(|at| now.saturating_duration_since(at) < HEARD)
        };
        offline_peer(
            &self.runtime.node.status().borrow(),
            view,
            accept_routes,
            ip,
            heard,
        )
    }

    fn unanswered(&self, target: &Target) -> Option<Reason> {
        let ip = match target {
            Target::Socket(addr) => addr.ip().to_canonical(),
            Target::Domain(name, _) => {
                match MagicDns::names(self.runtime.tailnet.clone()).lookup(name, false) {
                    NameLookup::Found { addresses, .. } => *addresses.first()?,
                    _ => return None,
                }
            }
        };
        match self.way(ip) {
            Ok(Way::Tailnet) => self.offline(&self.runtime.tailnet.load(), ip),
            _ => None,
        }
    }

    async fn dial(&self, ctx: &FlowContext, target: &Target) -> Result<Duplex, FlowError> {
        if ctx.to_self {
            // From the tailnet to this node (see `inbound`): to loopback.
            return self.runtime.direct().connect(ctx, target).await;
        }
        let locals = self.locals()?;
        let (addresses, port) = match target {
            Target::Socket(addr) => (vec![addr.ip()], addr.port()),
            Target::Domain(name, port) => (
                resolve(
                    &self.runtime.tailnet,
                    &*self.resolver,
                    self.strategy,
                    name,
                    ctx.lookup_trace(),
                )
                .await?,
                *port,
            ),
        };
        let dialer = self.runtime.handle.dialer(&locals);
        let mut last = None;
        // Addresses of a family this node has, IPv4 first.
        let mut candidates: Vec<IpAddr> = addresses
            .into_iter()
            .filter(|ip| locals.iter().any(|l| l.is_ipv4() == ip.is_ipv4()))
            .collect();
        candidates.sort_by_key(|ip| ip.is_ipv6());
        for ip in candidates {
            let destination = Target::Socket(SocketAddr::new(ip, port));
            let result = match self.way(ip) {
                Ok(Way::Tailnet) => dialer.connect(ctx, &destination).await,
                Ok(Way::Local) => self.runtime.direct().connect(ctx, &destination).await,
                Err(e) => Err(e),
            };
            match result {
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
                "no address of a family this node has in the tailnet",
            )
        }))
    }

    async fn datagrams(&self, ctx: &FlowContext) -> Result<DatagramSession, FlowError> {
        if ctx.to_self {
            return self.runtime.direct().open_datagrams(ctx).await;
        }
        let locals = self.locals()?;
        let mut session = self
            .runtime
            .handle
            .dialer(&locals)
            .open_datagrams(ctx)
            .await?;
        // With an exit node that leaves local networks alone, datagrams to
        // them leave through the engine's direct outbound instead.
        let lan_access = self.runtime.live.borrow().exit_node_allow_lan_access;
        if lan_access && self.runtime.tailnet.load().exit.is_some() {
            let direct = self.runtime.direct().open_datagrams(ctx).await?;
            let runtime = self.runtime.clone();
            let bypass: rivulet_wireguard::local::Bypass = Arc::new(move |ip| {
                let view = runtime.tailnet.load();
                is_lan(ip) && !view.prefixes.iter().any(|net| net.contains(&ip))
            });
            session = rivulet_wireguard::local::split(session, direct, bypass);
        }
        let (tailnet, resolver, strategy) = (
            self.runtime.tailnet.clone(),
            self.resolver.clone(),
            self.strategy,
        );
        let trace = ctx.lookup_trace();
        let resolve: Resolve = Arc::new(move |name: DomainName| {
            let trace = trace.clone();
            let (tailnet, resolver, locals) = (tailnet.clone(), resolver.clone(), locals.clone());
            Box::pin(async move {
                resolve(&tailnet, &*resolver, strategy, &name, trace)
                    .await?
                    .into_iter()
                    .find(|ip| locals.iter().any(|l| l.is_ipv4() == ip.is_ipv4()))
                    .ok_or_else(|| {
                        FlowError::new(
                            FlowErrorKind::Unsupported,
                            "no address of a family this node has in the tailnet",
                        )
                    })
            })
        });
        Ok(DatagramSession {
            recv: session.recv,
            send: Box::pin(ResolvingSend::new(session.send, resolve)),
        })
    }
}

/// Resolves a name: MagicDNS names from the network map, others through the
/// engine's resolver.
async fn resolve(
    tailnet: &Arc<Tailnet>,
    resolver: &dyn Resolver,
    strategy: ResolveStrategy,
    name: &DomainName,
    trace: Option<rivulet_core::flow::LookupTrace>,
) -> Result<Vec<IpAddr>, FlowError> {
    match MagicDns::names(tailnet.clone()).lookup(name, false) {
        NameLookup::Found { addresses, .. } => Ok(addresses),
        NameLookup::NotFound => Err(FlowError::new(
            FlowErrorKind::Dns,
            format!("no MagicDNS name '{}'", name.as_str()),
        )),
        NameLookup::NotOwned => resolver.resolve_traced(name, strategy, trace).await,
    }
}

impl Dialer for TailnetDialer {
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
    /// Pings go through the tailnet from this node's addresses (and to
    /// local networks through the direct outbound when the exit node
    /// leaves them alone).
    fn carries_icmp(&self) -> bool {
        true
    }
}

/// One instance of the endpoint; instances built by reloads share the
/// [`Runtime`].
pub struct TailscaleEndpoint {
    dialer: Arc<TailnetDialer>,
}

impl fmt::Debug for TailscaleEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TailscaleEndpoint")
            .field("runtime", &self.dialer.runtime)
            .finish_non_exhaustive()
    }
}

impl TailscaleEndpoint {
    fn runtime(&self) -> &Arc<Runtime> {
        &self.dialer.runtime
    }

    /// The state in the shape of an item of `tailscale.status`, without the
    /// tag.
    fn status_value(&self) -> Value {
        let runtime = self.runtime();
        let status = runtime.node.status().borrow().clone();
        let live = runtime.live.borrow().clone();
        let files = FilesView {
            acl: runtime
                .filter
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .acl()
                .clone(),
            waiting: *runtime.taildrop.waiting_count().borrow(),
            to_directory: runtime.taildrop.is_direct(),
        };
        let measured = Measured {
            latencies: runtime.node.peer_latencies(),
            net: runtime.node.net_report().borrow().clone(),
        };
        status_json(
            &status,
            &live,
            &runtime.tailnet.load(),
            &runtime.node.peer_stats(),
            &files,
            &measured,
        )
    }
}

/// What `tailscale.status` shows of the path layer's measurements.
#[derive(Default)]
struct Measured {
    /// Round trips of the direct paths.
    latencies: Arc<HashMap<NodePublic, Duration>>,
    /// The latest netcheck: the port mapping.
    net: crate::magicsock::NetReport,
}

/// What `tailscale.status` shows about Taildrop.
#[derive(Default)]
struct FilesView {
    /// Who may send to whom.
    acl: Acl,
    /// Files waiting in the inbox.
    waiting: usize,
    /// Files go straight into `taildrop_directory`.
    to_directory: bool,
}

fn ms(seconds: Option<i64>) -> Option<u64> {
    seconds
        .and_then(|s| u64::try_from(s).ok())
        .map(|s| s * 1000)
}

fn unix_ms(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn strings(nets: impl IntoIterator<Item = IpNet>) -> Vec<String> {
    nets.into_iter().map(|n| n.to_string()).collect()
}

/// [`status_json`] with only `accept_routes` set and no traffic yet.
#[cfg(test)]
pub(crate) fn status_for_test(status: &Status, accept_routes: bool, view: &View) -> Value {
    let live = Live {
        accept_routes,
        ..Live::default()
    };
    status_json(
        status,
        &live,
        view,
        &HashMap::new(),
        &FilesView::default(),
        &Measured::default(),
    )
}

/// Builds the JSON of `tailscale.status` for one endpoint (without `tag`).
fn status_json(
    status: &Status,
    live: &Live,
    view: &View,
    stats: &HashMap<NodePublic, PeerStats>,
    files: &FilesView,
    measured: &Measured,
) -> Value {
    let accept_routes = live.accept_routes;
    let netmap = status.netmap.as_deref();
    let me = netmap.and_then(|m| m.node.as_ref());
    let running = status.login == Login::LoggedIn && me.is_some();
    let state = match &status.login {
        Login::NeedsLogin { .. } => "needs_login",
        Login::NeedsApproval => "needs_approval",
        Login::LoggedIn if running => "running",
        Login::LoggedIn | Login::Starting => "starting",
    };
    let region = |id: i32| netmap.and_then(|m| m.derp_map.regions.get(&id));
    let region_code = |id: i32| {
        region(id).map(|r| {
            if r.region_code.is_empty() {
                id.to_string()
            } else {
                r.region_code.clone()
            }
        })
    };
    let region_name = |id: i32| {
        region(id)
            .map(|r| r.region_name.clone())
            .filter(|n| !n.is_empty())
    };
    let name = crate::tailcfg::Node::display_name;
    let id = crate::tailcfg::Node::stable_key;
    let addresses = |node: &crate::tailcfg::Node| -> Vec<String> {
        node.addresses
            .iter()
            .map(|n| n.addr().to_string())
            .collect()
    };
    let exit_peer = view
        .exit
        .as_ref()
        .filter(|e| e.usable())
        .and_then(|e| e.peer);
    let mut out = json!({ "state": state, "peers": [] });
    if let Login::NeedsLogin { url } = &status.login {
        out["login_url"] = json!(url);
        // The state directory has a node key once a login was completed.
        if status.node_key.is_some() {
            out["login_lapsed"] = json!(true);
        }
    }
    if let Some(result) = &status.wake_relay {
        out["wake_relay"] = json!(result);
    }
    if let Some(error) = &status.last_error {
        out["error"] = json!(error);
    }
    if let (Some(me), true) = (me, running) {
        let mut node = json!({
            "name": name(me),
            "hostname": me.hostinfo.hostname,
            "addresses": addresses(me),
        });
        if let Some(user) = netmap
            .and_then(|m| m.user_profiles.get(&me.user))
            .map(|p| p.login_name.clone())
            .filter(|u| !u.is_empty())
        {
            node["user"] = json!(user);
        }
        if let Some(expiry) = ms(me.key_expiry.0) {
            node["key_expiry_ms"] = json!(expiry);
        }
        if !live.advertise_routes.is_empty() {
            node["advertised_routes"] = json!(strings(live.advertise_routes.iter().copied()));
        }
        if live.advertise_exit_node {
            node["advertises_exit_node"] = json!(true);
        }
        // What the control server approved: subnets it made this node
        // primary for, and the exit routes it lets this node serve.
        let mut approved: Vec<IpNet> = me
            .primary_routes
            .iter()
            .chain(me.routes().iter().filter(|n| is_default_route(n)))
            .copied()
            .collect();
        approved.sort();
        approved.dedup();
        if !approved.is_empty() {
            node["approved_routes"] = json!(strings(approved));
        }
        out["node"] = node;
        out["taildrop"] = json!({
            "enabled": me.has_cap(crate::taildrop::CAP_FILE_SHARING),
            "waiting": files.waiting,
            "to_directory": files.to_directory,
        });
    }
    if let Some(suffix) = &view.suffix {
        out["magic_dns_suffix"] = json!(suffix);
    }
    if let Some(home) = status.home_derp {
        if let Some(code) = region_code(home) {
            out["home_relay"] = json!(code);
        }
        if let Some(name) = region_name(home) {
            out["home_relay_name"] = json!(name);
        }
    }
    if let Some(exit) = &view.exit {
        let mut item = json!({
            "selector": exit.selector,
            "usable": exit.usable(),
            "allow_lan_access": live.exit_node_allow_lan_access,
        });
        if let Some(peer) = exit.peer.and_then(|p| netmap.and_then(|m| m.peers.get(&p))) {
            item["peer"] = json!(name(peer));
        }
        if let Some(problem) = &exit.problem {
            item["problem"] = json!(problem.to_string());
        }
        if matches!(live.exit_choice, ExitChoice::Node(_)) {
            item["chosen"] = json!(true);
        }
        out["exit_node"] = item;
    }
    if live.exit_choice == ExitChoice::Off {
        out["exit_node_off"] = json!(true);
    }
    if let Some(configured) = &live.configured_exit_node {
        out["configured_exit_node"] = json!(configured);
    }
    let net = &measured.net;
    if let (Some(upnp), Some(pmp), Some(pcp)) = (net.upnp, net.pmp, net.pcp) {
        let mut mapping = json!({"upnp": upnp, "nat_pmp": pmp, "pcp": pcp});
        if let Some((protocol, external)) = net.port_map {
            mapping["protocol"] = json!(protocol);
            mapping["external_address"] = json!(external.to_string());
        }
        out["port_mapping"] = mapping;
    }
    let mut peers: Vec<Value> = netmap
        .into_iter()
        .flat_map(|m| m.peers.values())
        .map(|peer| {
            let active = status.active_peers.contains(&peer.key);
            let direct = status.direct_paths.get(&peer.key).filter(|_| active);
            let path = match (active, direct) {
                (false, _) => "idle",
                (true, Some(_)) => "direct",
                (true, None) => "relay",
            };
            let mut item = json!({
                "id": id(peer),
                "name": name(peer),
                "hostname": peer.hostinfo.hostname,
                "os": peer.hostinfo.os,
                "addresses": addresses(peer),
                "path": path,
                "subnets": peer
                    .primary_routes
                    .iter()
                    .filter(|n| !is_default_route(n))
                    .map(ToString::to_string)
                    .collect::<Vec<_>>(),
                "subnets_accepted": accept_routes,
                "exit_node": crate::exit::offers_exit(peer),
                "tags": peer.tags,
            });
            if exit_peer == Some(peer.id) {
                item["exit_node_in_use"] = json!(true);
            }
            if let (Some(me), true) = (me, running)
                && crate::taildrop::is_target(me, peer, &files.acl)
            {
                item["taildrop_target"] = json!(true);
            }
            if !peer.hostinfo.os_version.is_empty() {
                item["os_version"] = json!(peer.hostinfo.os_version);
            }
            if !peer.hostinfo.ipn_version.is_empty() {
                item["version"] = json!(peer.hostinfo.ipn_version);
            }
            // The last map still routes packets during a control outage.
            // Its presence bits no longer describe the current tailnet.
            if status.map_connected
                && let Some(online) = peer.online
            {
                item["online"] = json!(online);
            }
            if let Some(seen) = ms(peer.last_seen.0) {
                item["last_seen_ms"] = json!(seen);
            }
            if let Some(expiry) = ms(peer.key_expiry.0) {
                item["key_expiry_ms"] = json!(expiry);
            }
            if let Some(code) = region_code(peer.derp_region()) {
                item["relay"] = json!(code);
            }
            if let Some(name) = region_name(peer.derp_region()) {
                item["relay_name"] = json!(name);
            }
            if let Some(s) = stats.get(&peer.key) {
                item["rx_bytes"] = json!(s.rx_bytes);
                item["tx_bytes"] = json!(s.tx_bytes);
                if let Some(at) = s.last_handshake {
                    item["last_handshake_ms"] = json!(unix_ms(at));
                    if s.post_quantum {
                        item["post_quantum"] = json!(true);
                    }
                }
            }
            if let Some(addr) = direct {
                item["direct_address"] = json!(addr.to_string());
            }
            if active && let Some(latency) = measured.latencies.get(&peer.key) {
                // Microsecond precision is enough.
                let ms = (latency.as_secs_f64() * 1e6).round() / 1e3;
                item["latency_ms"] = json!(ms);
            }
            item
        })
        .collect();
    peers.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    out["peers"] = Value::Array(peers);
    out
}

impl Dialer for TailscaleEndpoint {
    fn capabilities(&self) -> &Capabilities {
        &self.dialer.capabilities
    }
    fn connect<'a>(
        &'a self,
        ctx: &'a FlowContext,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(self.dialer.dial(ctx, target))
    }
    fn open_datagrams<'a>(
        &'a self,
        ctx: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(self.dialer.datagrams(ctx))
    }
    fn unanswered(&self, target: &Target) -> Option<Reason> {
        self.dialer.unanswered(target)
    }
    /// The node binds its direct sockets again if they would now leave
    /// differently; its data task does not look on a timer.
    fn network_changed(&self) {
        self.runtime().node.network_changed();
    }
    /// Pings go through the tailnet from this node's addresses (and to
    /// local networks through the direct outbound when the exit node
    /// leaves them alone).
    fn carries_icmp(&self) -> bool {
        true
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

impl Inbound for TailscaleEndpoint {
    fn run(&self, sink: Arc<dyn FlowSink>) -> BoxFuture<'_, Result<(), FlowError>> {
        let runtime = self.runtime().clone();
        let run = runtime.runs.fetch_add(1, Ordering::Relaxed) + 1;
        *runtime.sink.lock().unwrap_or_else(|e| e.into_inner()) = Some((run, sink));
        // The engine has published DNS and routing before it runs this endpoint.
        runtime.node.start_control();
        let guard = SinkGuard { runtime, run };
        Box::pin(async move {
            let _guard = guard;
            std::future::pending().await
        })
    }
    fn handoff(&self) -> Option<Handoff> {
        Some(self.runtime().clone())
    }
    fn stop_listening(&self) {
        self.runtime().stop();
    }
}

impl Endpoint for TailscaleEndpoint {
    fn estimated_bytes(&self) -> usize {
        let runtime = self.runtime();
        let tracked = runtime
            .filter
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .estimated_bytes();
        size_of::<Runtime>()
            + runtime.node.estimated_bytes()
            + runtime.tailnet.load().estimated_bytes()
            + tracked
    }

    fn system_resumed(&self) {
        self.runtime().node.system_resumed();
    }
    fn claims(&self) -> Option<Arc<dyn Claims>> {
        Some(Arc::new(Claimed(self.runtime().tailnet.clone())))
    }
    fn names(&self) -> Option<Arc<dyn NameService>> {
        Some(Arc::new(MagicDns {
            view: self.runtime().tailnet.clone(),
            tailnet: Some(self.dialer.clone()),
        }))
    }
    fn status(&self) -> Option<Value> {
        Some(self.status_value())
    }
    fn status_changes(&self) -> Option<StatusChanges> {
        let runtime = self.runtime();
        let status = runtime.node.status();
        let live = runtime.live.subscribe();
        let waiting = runtime.taildrop.waiting_count();
        // Netchecks report only what matters (the port mapping among it).
        let net = runtime.node.net_report();
        Some(Box::pin(futures_util::stream::unfold(
            (status, live, waiting, net),
            |(mut status, mut live, mut waiting, mut net)| async move {
                tokio::select! {
                    changed = status.changed() => changed.ok()?,
                    changed = live.changed() => changed.ok()?,
                    changed = waiting.changed() => changed.ok()?,
                    changed = net.changed() => changed.ok()?,
                }
                Some(((), (status, live, waiting, net)))
            },
        )))
    }
    fn files(&self) -> Option<Arc<dyn FileShare>> {
        Some(Arc::new(Files(self.dialer.clone())))
    }
    fn command<'a>(
        &'a self,
        name: &'a str,
        args: &'a Value,
    ) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            if name == "ping" {
                let peer = args["peer"].as_str().ok_or("ping needs a peer")?;
                let kind = match args["type"].as_str() {
                    None => crate::ping::PingKind::Disco,
                    Some(name) => crate::ping::PingKind::parse(name)
                        .ok_or_else(|| format!("unknown ping type '{name}'"))?,
                };
                let runtime = self.runtime();
                let ip = runtime.peer_ip(peer)?;
                // Interactive discovery is retried by the caller. Keep the
                // coordination server's probes on their original deadline.
                let timeout = match kind {
                    crate::ping::PingKind::Disco => Duration::from_secs(5),
                    _ => crate::ping::PING_TIMEOUT,
                };
                let result = runtime.ping(ip, kind, timeout).await?;
                let status = runtime.node.status();
                let netmap = status.borrow().netmap.clone();
                let region = |id: crate::tailcfg::RegionId| {
                    netmap
                        .as_ref()
                        .and_then(|m| m.derp_map.regions.get(&id))
                        .map(|r| {
                            if r.region_code.is_empty() {
                                id.to_string()
                            } else {
                                r.region_code.clone()
                            }
                        })
                };
                let mut out = json!({
                    "peer": result.node_name,
                    "ip": ip.to_string(),
                    "latency_ms": (result.latency.as_secs_f64() * 1e6).round() / 1e3,
                });
                if let Some(node_ip) = result.node_ip {
                    out["node_ip"] = json!(node_ip.to_string());
                }
                if let Some(endpoint) = result.endpoint {
                    out["direct_address"] = json!(endpoint.to_string());
                }
                if let Some(code) = result.derp_region.and_then(region) {
                    out["relay"] = json!(code);
                }
                if let Some(port) = result.peerapi_port {
                    out["peerapi_port"] = json!(port);
                }
                return Ok(out);
            }
            if name == "set_exit_node" {
                let off = args["off"].as_bool().unwrap_or(false);
                let choice = match (&args["node"], off) {
                    (Value::Null, false) => ExitChoice::Setting,
                    (Value::Null, true) => ExitChoice::Off,
                    (Value::String(node), false) => ExitChoice::Node(node.clone()),
                    (Value::String(_), true) => {
                        return Err("off and node do not go together".into());
                    }
                    _ => return Err("node is a name, a tailnet address or null".into()),
                };
                let runtime = self.runtime();
                runtime.choose_exit_node(choice)?;
                // The views follow the settings in a task of their own;
                // answer once they show the choice (with a network map).
                let want = runtime.live.borrow().exit_node.clone();
                let shown = || {
                    runtime
                        .tailnet
                        .load()
                        .exit
                        .as_ref()
                        .map(|e| e.selector.clone())
                        == want
                };
                let deadline = tokio::time::Instant::now() + VIEW_WAIT;
                while !shown()
                    && runtime.node.status().borrow().netmap.is_some()
                    && tokio::time::Instant::now() < deadline
                {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                return Ok(Value::Null);
            }
            if name != "login" {
                return Err(format!("unsupported tailscale command '{name}'"));
            }
            let node = &self.runtime().node;
            node.login_now();
            let mut status = node.status();
            let settled = |s: &Status| !matches!(s.login, Login::Starting);
            let _ = tokio::time::timeout(LOGIN_WAIT, status.wait_for(settled)).await;
            Ok(Value::Null)
        })
    }
}

/// Taildrop through the endpoint: the waiting files, and sending to the
/// peers that can receive.
struct Files(Arc<TailnetDialer>);

fn share_error(kind: ShareErrorKind, message: impl Into<String>) -> ShareError {
    ShareError::new(kind, message)
}

/// Whether `id` may name a transfer: 1 to 64 letters, digits, `-`, `_`.
fn valid_transfer_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl FileShare for Files {
    fn waiting(&self) -> Result<Vec<WaitingFile>, ShareError> {
        self.0
            .runtime
            .taildrop
            .waiting()
            .map_err(|e| share_error(ShareErrorKind::Io, format!("listing the inbox: {e}")))
    }
    fn take<'a>(
        &'a self,
        name: &'a str,
        into: std::fs::File,
    ) -> BoxFuture<'a, Result<u64, ShareError>> {
        Box::pin(self.0.runtime.taildrop.take(name, into))
    }
    fn delete(&self, name: &str) -> Result<(), ShareError> {
        self.0.runtime.taildrop.delete(name)
    }
    fn send(
        &self,
        target: &str,
        name: &str,
        file: std::fs::File,
        id: Option<String>,
    ) -> Result<String, ShareError> {
        let runtime = &self.0.runtime;
        let locals = self
            .0
            .locals()
            .map_err(|e| share_error(ShareErrorKind::Unavailable, e.to_string()))?;
        let map = runtime
            .node
            .status()
            .borrow()
            .netmap
            .clone()
            .ok_or_else(|| share_error(ShareErrorKind::Unavailable, not_ready().to_string()))?;
        let me = map
            .node
            .as_ref()
            .ok_or_else(|| share_error(ShareErrorKind::Unavailable, not_ready().to_string()))?;
        if !me.has_cap(crate::taildrop::CAP_FILE_SHARING) {
            return Err(share_error(
                ShareErrorKind::Unavailable,
                "the tailnet does not enable file sharing for this device",
            ));
        }
        if !crate::taildrop::valid_name(name) {
            return Err(share_error(
                ShareErrorKind::Invalid,
                format!("invalid file name '{name}'"),
            ));
        }
        let wanted = target.trim().trim_end_matches('.');
        let peer = map
            .peers
            .values()
            .find(|p| p.stable_id == wanted)
            .or_else(|| crate::exit::find(&map, wanted))
            .ok_or_else(|| {
                share_error(
                    ShareErrorKind::NotFound,
                    format!("no device named '{target}'"),
                )
            })?;
        let acl = runtime
            .filter
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .acl()
            .clone();
        let peer_name = {
            let n = peer.name.trim_end_matches('.');
            if n.is_empty() {
                peer.hostinfo.hostname.clone()
            } else {
                n.to_owned()
            }
        };
        let address = crate::taildrop::peerapi_address(me, peer)
            .filter(|_| crate::taildrop::is_target(me, peer, &acl))
            .ok_or_else(|| {
                share_error(
                    ShareErrorKind::Invalid,
                    format!("'{peer_name}' cannot receive files from this device"),
                )
            })?;
        let size = crate::taildrop::check_readable(&file)?;
        let id = match id {
            Some(id) if valid_transfer_id(&id) => id,
            Some(id) => {
                return Err(share_error(
                    ShareErrorKind::Invalid,
                    format!("invalid transfer id '{id}': use 1 to 64 letters, digits, - or _"),
                ));
            }
            None => {
                let mut bytes = [0; 8];
                rivulet_tls::crypto::random(&mut bytes);
                bytes.iter().map(|b| format!("{b:02x}")).collect()
            }
        };
        let taildrop = runtime.taildrop.clone();
        let link = crate::send::Link {
            dialer: Arc::new(runtime.handle.dialer(&locals)),
            tag: runtime.tag.clone(),
            pool: runtime.pool.clone(),
            emit: Arc::new(move |p| taildrop.emit(ShareEvent::Sending(p))),
        };
        let transfer = crate::send::Transfer {
            id: id.clone(),
            target: peer_name,
            name: name.to_owned(),
            size,
            address,
        };
        runtime.outgoing.start(transfer, file, link)?;
        Ok(id)
    }
    fn cancel(&self, id: &str) -> Result<(), ShareError> {
        let progress = self.0.runtime.outgoing.cancel(id)?;
        self.0.runtime.taildrop.emit(ShareEvent::Sending(progress));
        Ok(())
    }
    fn events(&self) -> ShareEvents {
        let rx = self.0.runtime.taildrop.subscribe();
        Box::pin(futures_util::stream::unfold(rx, |mut rx| async move {
            loop {
                match rx.recv().await {
                    Ok(event) => return Some((event, rx)),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
                }
            }
        }))
    }
}

/// The factory of the `tailscale` endpoint.
#[derive(Clone, Debug)]
pub struct TailscaleFactory {
    version: String,
    device_name: Option<String>,
}

impl TailscaleFactory {
    /// Reports `version` as the client version to the control server.
    pub fn new(version: impl Into<String>) -> Self {
        Self {
            version: version.into(),
            device_name: None,
        }
    }

    /// Calls this device `name` where no `hostname` is set, for a system
    /// whose host name says nothing about it (phones answer `localhost`).
    /// What a DNS label cannot have becomes a hyphen; a name with nothing
    /// else is passed over.
    pub fn with_device_name(mut self, name: &str) -> Self {
        let words: Vec<&str> = name
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|word| !word.is_empty())
            .collect();
        let mut name = words.join("-");
        name.truncate(63);
        name.truncate(name.trim_end_matches('-').len());
        self.device_name = Some(name).filter(|name| !name.is_empty());
        self
    }

    /// What the device is called when the settings do not say.
    fn default_hostname(&self) -> String {
        self.device_name.clone().unwrap_or_else(system_hostname)
    }
}

/// The engine's direct outbound; builders other than the engine get plain
/// system sockets.
fn direct_dialer(ctx: &BuildContext) -> Arc<dyn Dialer> {
    ctx.direct_dialer.clone().unwrap_or_else(|| {
        Arc::new(rivulet_transport::SystemDialer::new(
            ctx.resolver.clone(),
            ctx.pool.clone(),
            ctx.cancel.clone(),
            rivulet_transport::DialOptions {
                strategy: ctx.strategy,
                ..rivulet_transport::DialOptions::default()
            },
        ))
    })
}

fn settings(validated: &ValidatedSettings) -> Result<&Settings, BuildError> {
    validated
        .downcast_ref::<Settings>()
        .ok_or_else(|| "settings were not validated by this factory".into())
}

/// The system's host name, the default device name.
fn system_hostname() -> String {
    #[cfg(unix)]
    let name = rustix::system::uname()
        .nodename()
        .to_string_lossy()
        .into_owned();
    #[cfg(windows)]
    let name = rivulet_windows::system::host_name().unwrap_or_default();
    name.split('.')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("rivulet")
        .to_owned()
}

impl SettingsFactory for TailscaleFactory {
    fn type_name(&self) -> &'static str {
        TYPE
    }
    fn validate(&self, value: &Value) -> Result<ValidatedSettings, Vec<SettingsError>> {
        Settings::from_json(value).map(|s| Box::new(s) as ValidatedSettings)
    }
    fn capabilities(&self, _: &ValidatedSettings) -> Capabilities {
        Capabilities {
            tcp: true,
            udp: UdpSupport::Native,
            multiplexed: false,
            requires_privilege: false,
        }
    }
    fn references(&self, _: &ValidatedSettings) -> Vec<ComponentRef> {
        Vec::new()
    }
    fn effective_fields(
        &self,
        settings: &ValidatedSettings,
    ) -> Vec<(&'static str, rivulet_core::component::FactValue)> {
        use rivulet_core::component::FactValue;
        let Some(s) = settings.downcast_ref::<Settings>() else {
            return Vec::new();
        };
        let mut fields = vec![
            (
                "hostname",
                FactValue::Text(
                    s.hostname
                        .clone()
                        .unwrap_or_else(|| self.default_hostname()),
                ),
            ),
            ("listen_port", FactValue::Number(s.listen_port.into())),
            ("ephemeral", FactValue::Flag(s.ephemeral)),
            ("auth_key", FactValue::Flag(s.auth_key.is_some())),
            ("direct", FactValue::Flag(s.direct)),
            ("wake_relay_probe", FactValue::Flag(s.wake_relay_probe)),
            ("accept_routes", FactValue::Flag(s.accept_routes)),
            (
                "advertise_exit_node",
                FactValue::Flag(s.advertise_exit_node),
            ),
            (
                "advertise_routes",
                FactValue::List(s.advertise_routes.iter().map(ToString::to_string).collect()),
            ),
            ("advertise_tags", FactValue::List(s.advertise_tags.clone())),
            (
                "udp_timeout",
                FactValue::Text(format!("{}ms", s.udp_timeout.as_millis())),
            ),
        ];
        // Which one it gets otherwise depends on the others.
        if let Some(dir) = &s.state_directory {
            fields.push((
                "state_directory",
                FactValue::Text(dir.display().to_string()),
            ));
        }
        fields
    }
    fn server_name(&self, validated: &ValidatedSettings) -> Option<DomainName> {
        let host = settings(validated).ok()?.control_url.host();
        DomainName::new(host).ok()
    }
    fn request_target(&self, validated: &ValidatedSettings) -> Option<Target> {
        settings(validated).ok()?.control_url.target()
    }
    fn files(&self, validated: &ValidatedSettings) -> Vec<FileRef> {
        settings(validated)
            .ok()
            .and_then(|s| s.certificate_path.clone())
            .map(|file| FileRef {
                file,
                path: "/tls/certificate_path".into(),
            })
            .into_iter()
            .collect()
    }
    fn check_file(&self, _: &ValidatedSettings, _: &FileRef, content: &[u8]) -> Result<(), String> {
        if crate::settings::valid_pem(content) {
            Ok(())
        } else {
            Err("invalid PEM certificate".into())
        }
    }
}

impl EndpointFactory for TailscaleFactory {
    fn build(
        &self,
        validated: &ValidatedSettings,
        ctx: BuildContext,
    ) -> Result<Arc<dyn Endpoint>, BuildError> {
        let s = settings(validated)?;
        let resolve = |p: &Path| ctx.resolve_path(p);
        let state_dir = match &s.state_directory {
            Some(dir) => resolve(dir),
            None => {
                let tag = ctx.tag.as_ref().ok_or("the endpoint needs its tag")?;
                let dir = crate::state::directory(tag, &ctx.siblings, resolve);
                // Whose it is decides which one the endpoint gets next time.
                if let Err(error) =
                    crate::state::StateDir::open(&dir).and_then(|d| d.set_owner(tag.as_str()))
                {
                    tracing::warn!(%tag, %error, "cannot mark the state directory");
                }
                dir
            }
        };
        let identity = Identity {
            state_dir,
            control_url: s.control_url.to_string(),
            hostname: s
                .hostname
                .clone()
                .unwrap_or_else(|| self.default_hostname()),
            ephemeral: s.ephemeral,
            extra_ca_pem: s.certificates(resolve)?,
            udp_timeout: s.udp_timeout,
            compact: ctx.compact,
        };
        let place = match &s.taildrop_directory {
            Some(dir) => Place::Directory(resolve(dir)),
            None => Place::Inbox(identity.state_dir.join(INBOX)),
        };
        let inherited = ctx
            .inherited
            .clone()
            .and_then(|h| h.downcast::<Runtime>().ok())
            .filter(|r| r.identity == identity);
        let runtime = match inherited {
            Some(runtime) => {
                // The same node: keep it logged in, change what changed.
                runtime.apply(
                    s,
                    ctx.dialer.clone(),
                    direct_dialer(&ctx),
                    ctx.resolver.clone(),
                    place,
                );
                runtime
            }
            None => {
                let tag = ctx.tag.clone().ok_or("the endpoint needs its tag")?;
                let chosen = crate::state::StateDir::open(&identity.state_dir)
                    .map(|dir| dir.load_prefs().exit_choice())
                    .unwrap_or_default();
                let live = Live::of(s, &chosen);
                let config =
                    NodeConfig {
                        tag,
                        control_url: s.control_url.clone(),
                        state_dir: identity.state_dir.clone(),
                        hostname: identity.hostname.clone(),
                        auth_key: s.auth_key.clone(),
                        ephemeral: s.ephemeral,
                        extra_ca_pem: identity.extra_ca_pem.clone(),
                        accept_routes: s.accept_routes,
                        exit_node: live.exit_node.clone(),
                        routable_ips: s.routable_ips(),
                        request_tags: s.advertise_tags.clone(),
                        version: self.version.clone(),
                        direct: s.direct,
                        listen_port: s.listen_port,
                        // Builders other than the engine get plain sockets.
                        direct_udp: Some(ctx.direct_udp.clone().unwrap_or_else(|| {
                            Arc::new(rivulet_transport::EgressPolicy::default())
                        })),
                        // Set by `Runtime::start`.
                        lan_dialer: None,
                    };
                Runtime::start(
                    identity,
                    config,
                    live,
                    ctx.dialer.clone(),
                    direct_dialer(&ctx),
                    ctx.resolver.clone(),
                    place,
                    ctx.pool.clone(),
                )?
            }
        };
        runtime.node.set_wake_probe(s.wake_relay_probe);
        Ok(Arc::new(TailscaleEndpoint {
            dialer: Arc::new(TailnetDialer {
                runtime,
                resolver: ctx.destination_resolver.clone(),
                strategy: ctx.strategy,
                capabilities: self.capabilities(validated),
            }),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        key::NodePublic,
        netmap::Netmap,
        tailcfg::{DerpMap, DerpRegion, GoTime, Node as TailNode},
    };
    use std::collections::BTreeSet;

    #[test]
    fn a_device_is_called_what_the_app_says_unless_configured() {
        let name = |device: &str, settings: Value| {
            let factory = TailscaleFactory::new("test").with_device_name(device);
            let fields = factory.effective_fields(&factory.validate(&settings).unwrap());
            fields.into_iter().find(|(key, _)| *key == "hostname")
        };
        let text = |text: &str| {
            let text = rivulet_core::component::FactValue::Text(text.into());
            Some(("hostname", text))
        };
        assert_eq!(name("Pixel 10 Pro", json!({})), text("Pixel-10-Pro"));
        assert_eq!(name("小明的 K90", json!({})), text("K90"));
        assert_eq!(name("小米手机", json!({})), text(&system_hostname()));
        assert_eq!(name("Pixel 10", json!({"hostname": "nas"})), text("nas"));
    }

    #[test]
    fn local_networks() {
        for lan in [
            "10.1.2.3",
            "192.168.1.1",
            "172.20.0.1",
            "169.254.1.1",
            "fd00::1",
            "fe80::1",
        ] {
            assert!(is_lan(lan.parse().unwrap()), "{lan}");
        }
        for far in ["8.8.8.8", "100.64.0.1", "2001:db8::1", "127.0.0.1"] {
            assert!(!is_lan(far.parse().unwrap()), "{far}");
        }
    }

    #[test]
    fn status_matches_the_control_schema() {
        let me = TailNode {
            id: 1,
            name: "me.tailnet.example.".into(),
            key: NodePublic([1; 32]),
            addresses: vec!["100.64.0.1/32".parse().unwrap()],
            allowed_ips: Some(vec![
                "100.64.0.1/32".parse().unwrap(),
                "192.168.9.0/24".parse().unwrap(),
                "0.0.0.0/0".parse().unwrap(),
            ]),
            primary_routes: vec!["192.168.9.0/24".parse().unwrap()],
            key_expiry: GoTime(Some(2_000_000_000)),
            cap_map: [(crate::taildrop::CAP_FILE_SHARING.to_owned(), json!(null))]
                .into_iter()
                .collect(),
            ..TailNode::default()
        };
        let mut peer = TailNode {
            id: 2,
            stable_id: "nStable2".into(),
            name: "peer.tailnet.example.".into(),
            key: NodePublic([2; 32]),
            addresses: vec!["100.64.0.2/32".parse().unwrap()],
            allowed_ips: Some(vec![
                "100.64.0.2/32".parse().unwrap(),
                "10.0.0.0/24".parse().unwrap(),
                "0.0.0.0/0".parse().unwrap(),
            ]),
            primary_routes: vec!["10.0.0.0/24".parse().unwrap()],
            home_derp: 999,
            online: Some(true),
            last_seen: GoTime(Some(1_700_000_000)),
            key_expiry: GoTime(Some(1_900_000_000)),
            ..TailNode::default()
        };
        peer.hostinfo.hostname = "peer".into();
        peer.hostinfo.os = "linux".into();
        peer.hostinfo.os_version = "6.8.0".into();
        peer.hostinfo.ipn_version = "1.78.1".into();
        peer.hostinfo.services = crate::peerapi::services((41000, 0));
        let mut map = Netmap {
            node: Some(me),
            derp_map: DerpMap {
                regions: [(
                    999,
                    DerpRegion {
                        region_id: 999,
                        region_code: "hs".into(),
                        region_name: "Headscale".into(),
                        ..DerpRegion::default()
                    },
                )]
                .into_iter()
                .collect(),
                ..DerpMap::default()
            },
            ..Netmap::default()
        };
        map.node.as_mut().unwrap().name = "me.tailnet.example.".into();
        map.peers.insert(2, peer);
        let status = Status {
            map_connected: true,
            login: Login::LoggedIn,
            machine_key: Default::default(),
            node_key: Some(NodePublic([1; 32])),
            netmap: Some(Arc::new(map.clone())),
            home_derp: Some(999),
            wake_relay: None,
            last_error: None,
            active_peers: Arc::new(BTreeSet::from([NodePublic([2; 32])])),
            direct_paths: Arc::default(),
        };
        let live = Live {
            accept_routes: true,
            exit_node: Some("peer".into()),
            configured_exit_node: Some("peer".into()),
            advertise_routes: vec!["192.168.9.0/24".parse().unwrap()],
            advertise_exit_node: true,
            ..Live::default()
        };
        let view = View::new(&map, Some(&NodePublic([1; 32])), true, Some("peer"));
        let stats = HashMap::from([(
            NodePublic([2; 32]),
            PeerStats {
                rx_bytes: 300,
                last_received: None,
                tx_bytes: 200,
                last_handshake: Some(UNIX_EPOCH + Duration::from_secs(1_800_000_000)),
                post_quantum: true,
            },
        )]);
        let files = FilesView {
            waiting: 2,
            ..FilesView::default()
        };
        let measured = Measured {
            net: crate::magicsock::NetReport {
                upnp: Some(false),
                pmp: Some(true),
                pcp: Some(true),
                port_map: Some(("nat-pmp", "198.51.100.7:41641".parse().unwrap())),
                ..Default::default()
            },
            ..Measured::default()
        };
        let value = status_json(&status, &live, &view, &stats, &files, &measured);
        let mut tagged = value.clone();
        tagged["name"] = json!("ts");
        serde_json::from_value::<rivulet_control::types::TailscaleStatus>(tagged)
            .expect("the shape of tailscale.status");
        assert_eq!(
            value,
            json!({
                "state": "running",
                "node": {"name": "me.tailnet.example", "hostname": "", "addresses": ["100.64.0.1"],
                         "key_expiry_ms": 2_000_000_000_000u64,
                         "advertised_routes": ["192.168.9.0/24"], "advertises_exit_node": true,
                         "approved_routes": ["0.0.0.0/0", "192.168.9.0/24"]},
                "magic_dns_suffix": "tailnet.example",
                "home_relay": "hs",
                "home_relay_name": "Headscale",
                "exit_node": {"selector": "peer", "peer": "peer.tailnet.example", "usable": true,
                              "allow_lan_access": false},
                "configured_exit_node": "peer",
                "port_mapping": {"upnp": false, "nat_pmp": true, "pcp": true, "protocol": "nat-pmp",
                                 "external_address": "198.51.100.7:41641"},
                "taildrop": {"enabled": true, "waiting": 2, "to_directory": false},
                "peers": [{
                    "id": "nStable2",
                    "name": "peer.tailnet.example", "hostname": "peer", "os": "linux",
                    "os_version": "6.8.0", "version": "1.78.1",
                    "addresses": ["100.64.0.2"], "online": true, "last_seen_ms": 1_700_000_000_000u64,
                    "key_expiry_ms": 1_900_000_000_000u64,
                    "path": "relay", "relay": "hs", "relay_name": "Headscale",
                    "subnets": ["10.0.0.0/24"],
                    "subnets_accepted": true, "exit_node": true, "exit_node_in_use": true, "tags": [],
                    "taildrop_target": true,
                    "rx_bytes": 300, "tx_bytes": 200, "last_handshake_ms": 1_800_000_000_000u64,
                    "post_quantum": true
                }]
            })
        );
        let disconnected = Status {
            map_connected: false,
            ..status.clone()
        };
        let cached = status_json(&disconnected, &live, &view, &stats, &files, &measured);
        assert_eq!(cached["state"], "running");
        assert_eq!(cached["peers"][0]["name"], value["peers"][0]["name"]);
        assert!(cached["peers"][0].get("online").is_none());
        assert_eq!(cached["peers"][0]["rx_bytes"], 300);

        let waiting = Status {
            login: Login::NeedsLogin {
                url: "https://hs.example/register/x".into(),
            },
            netmap: None,
            last_error: Some("control: refused".into()),
            ..status
        };
        let empty = View::default();
        let value = status_json(
            &waiting,
            &Live::default(),
            &empty,
            &HashMap::new(),
            &FilesView::default(),
            &Measured::default(),
        );
        assert_eq!(
            value,
            json!({"state": "needs_login", "login_url": "https://hs.example/register/x",
                   "login_lapsed": true, "error": "control: refused", "peers": []})
        );
        let never = Status {
            node_key: None,
            ..waiting.clone()
        };
        let value = status_json(
            &never,
            &Live::default(),
            &empty,
            &HashMap::new(),
            &FilesView::default(),
            &Measured::default(),
        );
        assert_eq!(value["state"], "needs_login");
        assert!(value.get("login_lapsed").is_none(), "{value}");
        let approval = Status {
            login: Login::NeedsApproval,
            last_error: None,
            ..waiting
        };
        assert_eq!(
            status_json(
                &approval,
                &Live::default(),
                &empty,
                &HashMap::new(),
                &FilesView::default(),
                &Measured::default()
            ),
            json!({"state": "needs_approval", "peers": []})
        );
        // A real failure while waiting still shows.
        let lost = Status {
            last_error: Some("control: connection closed".into()),
            ..approval.clone()
        };
        assert_eq!(
            status_json(
                &lost,
                &Live::default(),
                &empty,
                &HashMap::new(),
                &FilesView::default(),
                &Measured::default()
            ),
            json!({"state": "needs_approval", "peers": [], "error": "control: connection closed"})
        );
        // An exit node that is gone says why.
        let view = View::new(&Netmap::default(), None, false, Some("gateway"));
        let value = status_json(
            &approval,
            &Live::default(),
            &view,
            &HashMap::new(),
            &FilesView::default(),
            &Measured::default(),
        );
        assert_eq!(
            value["exit_node"],
            json!({"selector": "gateway", "usable": false, "allow_lan_access": false,
                   "problem": "no peer has this name or address"})
        );
    }

    #[test]
    fn a_silent_peer_is_offline_only_when_the_control_server_says_so() {
        let me = NodePublic([1; 32]);
        let peer = |id: i64, online: Option<bool>, routes: &[&str]| crate::tailcfg::Node {
            id,
            name: format!("peer{id}.tailnet.example."),
            key: NodePublic([id as u8; 32]),
            addresses: vec![format!("100.64.0.{id}/32").parse().unwrap()],
            allowed_ips: Some(
                std::iter::once(format!("100.64.0.{id}/32"))
                    .chain(routes.iter().map(ToString::to_string))
                    .map(|net| net.parse().unwrap())
                    .collect(),
            ),
            online,
            last_seen: GoTime(Some(1_700_000_000)),
            ..Default::default()
        };
        let mut map = Netmap::default();
        for peer in [
            peer(2, Some(false), &["10.0.0.0/8"]),
            peer(3, Some(true), &["10.1.0.0/16"]),
            peer(4, None, &[]),
            peer(5, Some(false), &["0.0.0.0/0", "::/0"]),
        ] {
            map.peers.insert(peer.id, peer);
        }
        let mut status = Status {
            map_connected: true,
            login: Login::LoggedIn,
            machine_key: Default::default(),
            node_key: Some(me),
            netmap: Some(Arc::new(map.clone())),
            home_derp: None,
            wake_relay: None,
            last_error: None,
            active_peers: Arc::default(),
            direct_paths: Arc::default(),
        };
        let view = View::new(&map, Some(&me), true, None);
        let ask = |status: &Status, view: &View, accept: bool, ip: &str, heard: bool| {
            offline_peer(status, view, accept, ip.parse().unwrap(), |_| heard)
                .map(|reason| (reason.code.as_str().to_owned(), reason.params))
        };
        let (code, params) = ask(&status, &view, true, "100.64.0.2", false).unwrap();
        assert_eq!(code, "tailscale.peer_offline");
        assert_eq!(params["device"], "peer2");
        assert_eq!(params["last_seen_ms"], 1_700_000_000_000u64);
        // Online, or unknown, and out of reach: something else is wrong.
        assert_eq!(ask(&status, &view, true, "100.64.0.3", false), None);
        assert_eq!(ask(&status, &view, true, "100.64.0.4", false), None);
        // It answers over WireGuard: only its control connection is down.
        assert_eq!(ask(&status, &view, true, "100.64.0.2", true), None);
        // The router of a subnet, the most specific one.
        assert!(ask(&status, &view, true, "10.2.0.1", false).is_some());
        assert_eq!(ask(&status, &view, true, "10.1.0.1", false), None);
        assert_eq!(ask(&status, &view, false, "10.2.0.1", false), None);
        // The exit node, only when one is set.
        assert_eq!(ask(&status, &view, true, "192.0.2.1", false), None);
        let exit = View::new(&map, Some(&me), true, Some("peer5"));
        let (_, params) = ask(&status, &exit, true, "192.0.2.1", false).unwrap();
        assert_eq!(params["device"], "peer5");
        // Without the control server nobody knows who is online.
        status.map_connected = false;
        assert_eq!(ask(&status, &view, true, "100.64.0.2", false), None);
    }

    /// Losing the control server changes nothing for connections; losing
    /// the login refuses what the tailnet had.
    #[tokio::test]
    async fn the_last_map_stays_in_use_until_the_login_ends() {
        let me = NodePublic([1; 32]);
        let mut map = Netmap {
            node: Some(crate::tailcfg::Node {
                key: me,
                machine_authorized: true,
                addresses: vec!["100.64.0.1/32".parse().unwrap()],
                ..Default::default()
            }),
            ..Netmap::default()
        };
        map.peers.insert(
            2,
            crate::tailcfg::Node {
                id: 2,
                name: "peer.tailnet.example.".into(),
                key: NodePublic([2; 32]),
                addresses: vec!["100.64.0.2/32".parse().unwrap()],
                ..Default::default()
            },
        );
        let (status, following) = watch::channel(Status {
            map_connected: true,
            login: Login::LoggedIn,
            machine_key: Default::default(),
            node_key: Some(me),
            netmap: Some(Arc::new(map.clone())),
            home_derp: None,
            wake_relay: None,
            last_error: None,
            active_peers: Arc::default(),
            direct_paths: Arc::default(),
        });
        let view = |status: &Status| {
            let map = status.netmap.clone().unwrap();
            let mut view = View::new(&map, status.node_key.as_ref(), false, None);
            settle(
                &mut view,
                status,
                &map,
                &View::new(&map, Some(&me), false, None),
            );
            let scope = view.scope().unwrap();
            assert_eq!(scope.networks.len(), 1, "the peer stays claimed");
            (scope.live, scope.usable)
        };
        assert_eq!(view(&following.borrow()), (true, true));
        status.send_modify(|s| s.map_connected = false);
        assert_eq!(view(&following.borrow()), (false, true));
        let logged_in = following.borrow().clone();
        for end in [
            |s: &mut Status| s.login = Login::NeedsLogin { url: String::new() },
            |s: &mut Status| s.login = Login::NeedsApproval,
            |s: &mut Status| s.node_key = Some(NodePublic([9; 32])),
            |s: &mut Status| {
                let mut map = (**s.netmap.as_ref().unwrap()).clone();
                map.node.as_mut().unwrap().key_expiry = GoTime(Some(1));
                s.netmap = Some(Arc::new(map));
            },
        ] {
            let mut ended = logged_in.clone();
            end(&mut ended);
            assert_eq!(view(&ended), (false, false));
        }
    }
}
