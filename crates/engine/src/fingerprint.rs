//! Recognising the network the device is on: each network gets an identifier
//! that is the same on every visit and differs between networks, from the
//! most stable facts the platform gives, without asking for location
//! permission.
//!
//! - macOS and Linux: the default gateway's link-layer address from the
//!   neighbor table (a mesh network's access points share their router);
//! - iOS: the Wi-Fi name with the gateway and subnet (not the BSSID, which
//!   differs between a mesh network's access points);
//! - otherwise, and on Android: the gateway, subnet and name servers;
//! - every cellular network is one network.
//!
//! The identifier is a keyed hash of the network's kind and those facts,
//! with a random key per device kept in the state directory. The display
//! name stays on the device ([`crate::network_names`]); a Wi-Fi name read
//! for it and for rules (Linux) is not hashed. The facts are read when the network
//! changes, never on the connection path.
use rivulet_config::rules::NetworkType;
use rivulet_control::types::{NetworkIdentity, NetworkKind, NetworkNameSource};
use rivulet_route::CurrentNetwork;
use rivulet_tun::{DefaultInterface, DefaultRoutes};
use std::{
    io,
    net::{IpAddr, SocketAddr},
    path::Path,
    sync::Arc,
    time::Duration,
};

/// The file in the state directory that holds the device's key.
pub(crate) const SALT_FILE: &str = "network-salt";
const SALT_LEN: usize = 32;
/// Hexadecimal digits of an identifier (64 bits).
const ID_BYTES: usize = 8;

/// The facts that tell one network from another.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Facts {
    pub kind: Option<NetworkKind>,
    /// The Wi-Fi name, when the platform gives it to identify the network
    /// (iOS).
    pub wifi_name: Option<String>,
    /// The Wi-Fi name, read for the display name and rules (Linux): not
    /// hashed.
    pub display_wifi_name: Option<String>,
    /// The default gateway: IPv4's, or IPv6's on an IPv6-only network.
    pub gateway: Option<IpAddr>,
    /// The gateway's link-layer address, from the neighbor table.
    pub gateway_link: Option<Vec<u8>>,
    /// The IPv4 subnets of the default interface. IPv6 prefixes are left
    /// out: providers rotate them.
    pub subnets: Vec<ipnet::Ipv4Net>,
    /// The IPv6 prefixes of the default interface: not hashed, only to
    /// scope cellular conclusions.
    pub ipv6: Vec<ipnet::Ipv6Net>,
    /// On cellular data, the carrier the platform reads: not hashed.
    pub carrier: Option<String>,
    /// The network's name servers.
    pub dns: Vec<IpAddr>,
    /// The default interface's name, only for the display name.
    pub interface: String,
    /// The default interface's index, to ask the gateway on it; 0 when
    /// unknown.
    pub index: u32,
    /// The gateway's link-layer address can be read (macOS, Linux): when it
    /// is missing, the system is asked to resolve it and the network is
    /// identified once it is there, or after [`RESOLVE_RETRY`].
    pub link_readable: bool,
    /// The connection to the network, when the platform tells one from the
    /// next (Android): not hashed.
    pub connection: Option<i64>,
}

/// A connection to a network that only its route, subnets and name servers
/// identify, as last read. While it lasts, name servers and addresses that
/// come late or change make no other network of it.
#[derive(Debug)]
struct Connected {
    connection: i64,
    kind: NetworkKind,
    interface: String,
    gateway: Option<IpAddr>,
    subnets: Vec<ipnet::Ipv4Net>,
    /// Name servers of both families were there.
    whole: bool,
    /// The identifier it was given.
    id: String,
}

impl Connected {
    /// `None` when the platform does not tell connections apart, and for a
    /// network identified by something steadier.
    fn of(facts: &Facts, id: &str) -> Option<Self> {
        Some(Self {
            connection: facts.connection.filter(|_| facts.by_route())?,
            kind: facts.kind(),
            interface: facts.interface.clone(),
            gateway: facts.gateway,
            subnets: facts.subnets.clone(),
            whole: facts.has_both_dns(),
            id: id.to_owned(),
        })
    }

    /// Whether `now` is still this connection, on the same route.
    fn lasts(&self, now: &Self) -> bool {
        self.connection == now.connection
            && self.kind == now.kind
            && self.interface == now.interface
            && self.gateway == now.gateway
            && self.subnets == now.subnets
    }
}

impl Facts {
    fn awaits_link(&self) -> bool {
        self.link_readable
            && self.gateway.is_some()
            && self.gateway_link.is_none()
            && self.kind() != NetworkKind::Cellular
    }

    /// Nothing steadier than the route, the subnets and the name servers
    /// identifies the network.
    fn by_route(&self) -> bool {
        self.gateway_link.is_none()
            && self.wifi_name.is_none()
            && self.kind() != NetworkKind::Cellular
    }

    fn has_both_dns(&self) -> bool {
        self.dns.iter().any(IpAddr::is_ipv4) && self.dns.iter().any(IpAddr::is_ipv6)
    }

    fn wifi_name(&self) -> Option<&String> {
        self.wifi_name.as_ref().or(self.display_wifi_name.as_ref())
    }

    fn kind(&self) -> NetworkKind {
        self.kind.unwrap_or(NetworkKind::Other)
    }

    /// What rules see of the network.
    fn joined(&self) -> CurrentNetwork {
        let v4 = self.subnets.iter().copied().map(ipnet::IpNet::V4);
        let v6 = self.ipv6.iter().copied().map(ipnet::IpNet::V6);
        CurrentNetwork {
            network_type: match self.kind() {
                NetworkKind::Wifi => NetworkType::Wifi,
                NetworkKind::Wired => NetworkType::Wired,
                NetworkKind::Cellular => NetworkType::Cellular,
                NetworkKind::Other => NetworkType::Other,
            },
            wifi_ssid: self.wifi_name().cloned(),
            on_link: on_link(self.kind(), v4.chain(v6)),
        }
    }
}

/// The subnets among an interface's whose hosts the device reaches without a
/// gateway. A cellular address has no neighbours, whatever its prefix says.
pub(crate) fn on_link(
    kind: NetworkKind,
    nets: impl IntoIterator<Item = ipnet::IpNet>,
) -> Vec<ipnet::IpNet> {
    if kind == NetworkKind::Cellular {
        return Vec::new();
    }
    let mut nets: Vec<_> = nets
        .into_iter()
        .filter(|net| net.prefix_len() > 0 && net.prefix_len() < net.max_prefix_len())
        .map(|net| net.trunc())
        .collect();
    nets.sort_unstable();
    nets.dedup();
    nets
}

/// The default interface and its gateway: IPv4's, or IPv6's when there is
/// no IPv4 default route. `None` when offline.
pub(crate) fn default_interface(routes: &DefaultRoutes) -> Option<&DefaultInterface> {
    routes.ipv4.as_ref().or(routes.ipv6.as_ref())
}

/// Reads the facts of the system's network on `routes` (macOS, Linux).
/// `dns` gives the name servers; it is only asked when the gateway's
/// link-layer address is not in the neighbor table.
pub(crate) fn system_facts(
    routes: &DefaultRoutes,
    dns: impl FnOnce() -> Vec<SocketAddr>,
) -> Option<Facts> {
    let interface = default_interface(routes)?;
    let kind = match rivulet_tun::link_kind(&interface.name) {
        rivulet_tun::LinkKind::Wifi => NetworkKind::Wifi,
        rivulet_tun::LinkKind::Wired => NetworkKind::Wired,
        rivulet_tun::LinkKind::Cellular => NetworkKind::Cellular,
        rivulet_tun::LinkKind::Other => NetworkKind::Other,
    };
    let gateway_link = interface.gateway.and_then(|gateway| {
        rivulet_tun::neighbor(interface.index, gateway)
            .ok()
            .flatten()
    });
    let nets = rivulet_tun::interface_subnets(&interface.name);
    let mut facts = Facts {
        kind: Some(kind),
        gateway: interface.gateway,
        ipv6: ipv6_prefixes(nets.iter().copied()),
        subnets: ipv4_subnets(nets),
        interface: interface.name.clone(),
        index: interface.index,
        link_readable: cfg!(any(target_os = "linux", target_os = "macos", windows)),
        ..Facts::default()
    };
    if gateway_link.is_none() && kind != NetworkKind::Cellular {
        facts.dns = servers(dns());
    }
    if kind == NetworkKind::Wifi {
        facts.display_wifi_name = rivulet_tun::wifi_name(interface.index)
            .ok()
            .flatten()
            .filter(|n| !n.is_empty());
    }
    facts.gateway_link = gateway_link;
    Some(facts)
}

/// The facts of the network a platform reports (iOS, Android).
pub(crate) fn platform_facts(network: &crate::platform::PlatformNetwork) -> Option<Facts> {
    let interface = default_interface(&network.routes)?;
    Some(Facts {
        kind: network.kind,
        wifi_name: network.wifi_name.clone().filter(|n| !n.is_empty()),
        display_wifi_name: None,
        gateway: interface.gateway,
        gateway_link: None,
        subnets: ipv4_subnets(network.subnets.iter().copied()),
        ipv6: ipv6_prefixes(network.subnets.iter().copied()),
        carrier: network.carrier.clone().filter(|c| !c.is_empty()),
        dns: servers(network.dns_servers.clone()),
        interface: interface.name.clone(),
        index: interface.index,
        link_readable: false,
        connection: network.connection,
    })
}

fn ipv4_subnets(nets: impl IntoIterator<Item = ipnet::IpNet>) -> Vec<ipnet::Ipv4Net> {
    let mut v4: Vec<_> = nets
        .into_iter()
        .filter_map(|net| match net.trunc() {
            ipnet::IpNet::V4(net) if !net.addr().is_link_local() => Some(net),
            _ => None,
        })
        .collect();
    v4.sort_unstable();
    v4.dedup();
    v4
}

fn ipv6_prefixes(nets: impl IntoIterator<Item = ipnet::IpNet>) -> Vec<ipnet::Ipv6Net> {
    nets.into_iter()
        .filter_map(|net| match net {
            ipnet::IpNet::V6(net) => Some(net),
            ipnet::IpNet::V4(_) => None,
        })
        .collect()
}

fn servers(servers: Vec<SocketAddr>) -> Vec<IpAddr> {
    let mut ips: Vec<IpAddr> = servers.into_iter().map(|s| s.ip()).collect();
    ips.sort_unstable();
    ips.dedup();
    ips
}

/// The network `facts` describe, identified with the device's `salt`.
pub(crate) fn identify(salt: &[u8], facts: &Facts) -> NetworkIdentity {
    let kind = facts.kind();
    let mut input = Input::default();
    input.field(b"rivulet network 1");
    input.field(kind_label(kind).as_bytes());
    if kind == NetworkKind::Cellular {
        // Every cellular network is one network.
    } else if let Some(link) = &facts.gateway_link {
        input.field(b"gateway link");
        input.field(link);
    } else if let Some(name) = &facts.wifi_name {
        input.field(b"wifi name");
        input.field(name.as_bytes());
        input.gateway_and_subnets(facts);
    } else {
        input.field(b"route");
        input.gateway_and_subnets(facts);
        input.field(&(facts.dns.len() as u32).to_be_bytes());
        for server in &facts.dns {
            input.field(server.to_string().as_bytes());
        }
    }
    let digest = rivulet_tls::crypto::hmac_sha256(salt, &input.0);
    let id = digest[..ID_BYTES]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let wifi_name = facts.wifi_name().cloned();
    let (name, name_source) = match &wifi_name {
        Some(name) => (name.clone(), NetworkNameSource::Wifi),
        None => (derived_name(facts), NetworkNameSource::Derived),
    };
    NetworkIdentity {
        id,
        kind,
        name,
        name_source,
        wifi_name,
        gateway: facts.gateway.map(|g| g.to_string()),
    }
}

/// Length-prefixed fields, so no two sets of facts encode alike.
#[derive(Default)]
struct Input(Vec<u8>);

impl Input {
    fn field(&mut self, bytes: &[u8]) {
        self.0
            .extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        self.0.extend_from_slice(bytes);
    }
    fn gateway_and_subnets(&mut self, facts: &Facts) {
        let gateway = facts.gateway.map(|g| g.to_string()).unwrap_or_default();
        self.field(gateway.as_bytes());
        self.field(&(facts.subnets.len() as u32).to_be_bytes());
        for net in &facts.subnets {
            self.field(net.to_string().as_bytes());
        }
    }
}

/// The discard service's port: nothing is meant to answer there.
const DISCARD_PORT: u16 = 9;

fn is_link_local_v6(ip: &std::net::Ipv6Addr) -> bool {
    ip.segments()[0] & 0xffc0 == 0xfe80
}

fn kind_label(kind: NetworkKind) -> &'static str {
    match kind {
        NetworkKind::Wifi => "Wi-Fi",
        NetworkKind::Wired => "Ethernet",
        NetworkKind::Cellular => "Cellular",
        NetworkKind::Other => "Other",
    }
}

/// The kind and the gateway, such as `Wi-Fi · 192.168.1.1`; `Cellular`
/// alone. Another kind of interface is named by the interface.
pub(crate) fn derived_name(facts: &Facts) -> String {
    let kind = facts.kind();
    let label = match kind {
        NetworkKind::Cellular => return kind_label(kind).into(),
        NetworkKind::Other if !facts.interface.is_empty() => facts.interface.as_str(),
        _ => kind_label(kind),
    };
    match facts.gateway {
        Some(gateway) => format!("{label} · {gateway}"),
        None => label.into(),
    }
}

/// The device's key, from [`SALT_FILE`] in `dir`, or a new random one if it
/// is missing or unreadable (every identifier changes then). Also returns a
/// warning when a new key could not be saved.
pub(crate) fn load_salt(dir: &Path) -> (Vec<u8>, Option<rivulet_control::StateProblem>) {
    let path = dir.join(SALT_FILE);
    if let Ok(salt) = std::fs::read(&path)
        && salt.len() == SALT_LEN
    {
        return (salt, None);
    }
    let mut salt = vec![0u8; SALT_LEN];
    rivulet_tls::crypto::random(&mut salt);
    // Networks get new identifiers on the next start.
    let warning = save_salt(&path, &salt).err().map(|e| {
        rivulet_control::StateProblem::save_failed(rivulet_control::StateStore::NetworkKey, e)
    });
    (salt, warning)
}

fn save_salt(path: &Path, salt: &[u8]) -> io::Result<()> {
    crate::device::write_private(path, salt)
}

/// How long after a network change the gateway's missing entry is waited
/// for before the other facts identify the network.
pub(crate) const RESOLVE_RETRY: Duration = Duration::from_secs(5);
/// How often the neighbor table is read again while the entry is missing.
/// The system usually resolves the gateway within milliseconds.
const RESOLVE_POLL: Duration = Duration::from_millis(250);
/// Reads between two requests to resolve the gateway (one a second), in
/// case a request or its answer was lost.
const SOLICIT_EVERY: u32 = 4;
/// How long after connecting to a network that its name servers identify
/// those of the other family are waited for. IPv4's come over DHCP, IPv6's
/// in a router advertisement and once the address is verified: whichever is
/// first, the network is the one it was the last time.
const GATHER: Duration = Duration::from_secs(3);

/// Reads the facts of the network now.
pub(crate) type ReadFacts = Arc<dyn Fn() -> Option<Facts> + Send + Sync>;
/// Asks the system to resolve the gateway of these facts, so its entry
/// appears in the neighbor table.
pub(crate) type Solicit = Arc<dyn Fn(&Facts) + Send + Sync>;
/// Told when the network is being identified or is known.
pub(crate) type OnSettled = Arc<dyn Fn(Settlement) + Send + Sync>;

/// What [`Networks::identify`] arrived at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Settlement {
    /// The gateway's entry is missing: waiting for it.
    Resolving,
    /// The network is known (`None`: offline).
    Known {
        /// The identifier announced before.
        previous: Option<String>,
        network: Option<NetworkIdentity>,
        /// What changed; `None` at the start.
        change: Option<crate::network::NetworkChange>,
        /// Whether it waited for the gateway's entry or name servers.
        waited: bool,
        /// The scope of the direct path's conclusions on it.
        scope: Option<Box<crate::conclusions::Scope>>,
    },
}

/// One identification and how it reads and reports.
struct Attempt {
    generation: u64,
    change: Option<crate::network::NetworkChange>,
    read: ReadFacts,
    solicit: Solicit,
    settled: OnSettled,
}

/// The device's key, the names of networks and the network it is on.
pub(crate) struct Networks {
    salt: Vec<u8>,
    pub(crate) names: Arc<crate::network_names::NetworkNames>,
    retry: Duration,
    runtime: Option<tokio::runtime::Handle>,
    /// What rules see of the current network.
    joined: Arc<arc_swap::ArcSwapOption<CurrentNetwork>>,
    /// `joined` changed since [`Networks::take_moved`] last asked.
    moved: std::sync::atomic::AtomicBool,
    state: std::sync::Mutex<State>,
}

#[derive(Default)]
struct State {
    /// Counts identifications, so a retry for an older one is dropped.
    generation: u64,
    current: Option<NetworkIdentity>,
    resolving: bool,
    /// The identifier of the last known network.
    announced: Option<String>,
    /// The connection it was identified on, if its identifier is kept for
    /// as long as that lasts.
    connected: Option<Connected>,
    /// The connection last seen, and until when its name servers may still
    /// be on their way.
    gathering: Option<(i64, tokio::time::Instant)>,
}

impl State {
    fn gathers(&self) -> bool {
        self.gathering
            .is_some_and(|(_, until)| tokio::time::Instant::now() < until)
    }

    /// Follows which connection `facts` are read on. One that was there
    /// when the engine started (not `live`) has its name servers.
    fn follow(&mut self, facts: Option<&Facts>, live: bool) {
        let connection = facts.and_then(|f| f.connection);
        if connection != self.gathering.map(|(connection, _)| connection) {
            let wait = if live { GATHER } else { Duration::ZERO };
            self.gathering = connection.map(|c| (c, tokio::time::Instant::now() + wait));
        }
        if facts.is_none() {
            self.connected = None;
        }
    }

    /// The identifier of a network with `facts`, `id` by themselves: the
    /// one it already has on the same connection, unless that was given
    /// before its name servers were all there.
    fn keep(&mut self, facts: &Facts, id: String) -> String {
        let now = Connected::of(facts, &id);
        match (&self.connected, &now) {
            (Some(before), Some(now)) if before.lasts(now) && (before.whole || !self.gathers()) => {
                before.id.clone()
            }
            _ => {
                self.connected = now;
                id
            }
        }
    }
}

impl Networks {
    pub(crate) fn new(
        salt: Vec<u8>,
        names: Arc<crate::network_names::NetworkNames>,
        joined: Arc<arc_swap::ArcSwapOption<CurrentNetwork>>,
    ) -> Self {
        Self {
            joined,
            ..Self::with_retry(salt, names, RESOLVE_RETRY)
        }
    }

    fn with_retry(
        salt: Vec<u8>,
        names: Arc<crate::network_names::NetworkNames>,
        retry: Duration,
    ) -> Self {
        Self {
            salt,
            names,
            retry,
            runtime: tokio::runtime::Handle::try_current().ok(),
            joined: Arc::default(),
            moved: Default::default(),
            state: std::sync::Mutex::default(),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn join(&self, network: Option<CurrentNetwork>) {
        if self.joined.load().as_deref() != network.as_ref() {
            self.joined.store(network.map(Arc::new));
            self.moved.store(true, std::sync::atomic::Ordering::Release);
        }
    }

    /// Whether what rules see of the network changed since the last call.
    fn take_moved(&self) -> bool {
        self.moved.swap(false, std::sync::atomic::Ordering::AcqRel)
    }

    /// Whether name servers that come now may tell another network: the
    /// one identified was known without them.
    pub(crate) fn awaits_dns(&self) -> bool {
        let state = self.lock();
        state.gathers() && state.connected.as_ref().is_some_and(|c| !c.whole)
    }

    /// Whether to wait for more name servers: `facts` were just connected
    /// to, have those of one family only, and are of no network known to
    /// have no others.
    fn awaits_more(&self, state: &State, facts: &Facts) -> bool {
        state.gathers()
            && facts.by_route()
            && !facts.has_both_dns()
            && !Connected::of(facts, "").is_some_and(|now| {
                let before = state.connected.as_ref();
                before.is_some_and(|before| before.whole && before.lasts(&now))
            })
            && !self.names.is_whole(&identify(&self.salt, facts).id)
    }

    /// The network the device is on, and whether it is being identified.
    pub(crate) fn current(&self) -> (Option<NetworkIdentity>, bool) {
        let state = self.lock();
        (state.current.clone(), state.resolving)
    }

    /// Takes `network` as given now, if it is the current one.
    pub(crate) fn renamed(&self, network: &NetworkIdentity) {
        let mut state = self.lock();
        if let Some(current) = &mut state.current
            && current.id == network.id
        {
            *current = network.clone();
            let joined = self.joined.load_full();
            self.join(joined.map(|joined| CurrentNetwork {
                wifi_ssid: network.wifi_name.clone(),
                ..(*joined).clone()
            }));
        }
    }

    /// Identifies the network with the facts `read` gives. When the
    /// gateway's link-layer address is expected but missing, the network
    /// stays unresolved: `solicit` asks the system to resolve the gateway
    /// (again every second) and `read` is asked again every
    /// [`RESOLVE_POLL`] until the address is there. Without it after the
    /// retry delay, the other facts identify the network. A newer
    /// identification cancels the wait. Whether the entry happened to be
    /// in the table at the change thus does not decide the identifier. Name
    /// servers that come after the connection ([`GATHER`]) are waited for
    /// the same way.
    /// `settled` hears the outcome.
    pub(crate) fn identify(
        self: &Arc<Self>,
        change: Option<crate::network::NetworkChange>,
        read: ReadFacts,
        solicit: Solicit,
        settled: OnSettled,
    ) {
        let generation = {
            let mut state = self.lock();
            state.generation += 1;
            state.generation
        };
        let attempt = Attempt {
            generation,
            change,
            read,
            solicit,
            settled,
        };
        self.attempt(attempt, 0);
    }

    /// Reads the facts for the `reads`-th time of one identification.
    fn attempt(self: &Arc<Self>, attempt: Attempt, reads: u32) {
        let facts = (attempt.read)();
        let mut state = self.lock();
        if state.generation != attempt.generation {
            return;
        }
        let polls = self.retry.div_duration_f64(RESOLVE_POLL).ceil() as u32;
        state.follow(facts.as_ref(), attempt.change.is_some());
        if let Some(waiting) = facts.as_ref()
            && (waiting.awaits_link() && reads < polls || self.awaits_more(&state, waiting))
            && let Some(runtime) = &self.runtime
        {
            if reads == 0 {
                state.current = None;
                state.resolving = true;
                // Rules need not wait for the identifier.
                self.join(Some(waiting.joined()));
            }
            drop(state);
            if reads == 0 {
                (attempt.settled)(Settlement::Resolving);
            }
            if waiting.awaits_link() && reads.is_multiple_of(SOLICIT_EVERY) {
                (attempt.solicit)(waiting);
            }
            let this = self.clone();
            let delay = RESOLVE_POLL.min(self.retry);
            runtime.spawn(async move {
                tokio::time::sleep(delay).await;
                this.attempt(attempt, reads + 1);
            });
            return;
        }
        let mut scope = None;
        let joined = facts.as_ref().map(Facts::joined);
        let network = facts.map(|facts| {
            let mut network = identify(&self.salt, &facts);
            network.id = state.keep(&facts, network.id);
            scope = Some(Box::new(crate::conclusions::scope::of(
                &network.id,
                facts.kind(),
                facts.carrier.as_deref(),
                &facts.ipv6,
            )));
            // Waited for in vain: it has no others.
            let whole = reads > 0
                && facts.connection.is_some()
                && facts.by_route()
                && !facts.has_both_dns();
            self.names.visit(
                &network,
                derived_name(&facts),
                crate::layers::now_ms(),
                whole,
            )
        });
        state.current = network.clone();
        state.resolving = false;
        self.join(
            joined
                .zip(network.as_ref())
                .map(|(joined, network)| CurrentNetwork {
                    wifi_ssid: network.wifi_name.clone(),
                    ..joined
                }),
        );
        let previous =
            std::mem::replace(&mut state.announced, network.as_ref().map(|n| n.id.clone()));
        drop(state);
        (attempt.settled)(Settlement::Known {
            previous,
            network,
            change: attempt.change,
            waited: reads > 0,
            scope,
        });
    }
}

impl crate::engine::Inner {
    /// The network the device is on, if known, and whether it is being
    /// identified.
    pub(crate) fn current_network(&self) -> (Option<NetworkIdentity>, bool) {
        self.networks.current()
    }

    /// Reads the facts of the network now and identifies it: once at the
    /// start, then on every change the engine handles. Once it is known,
    /// flows admitted from then on carry its identifier and, after a
    /// change (or at the start, if it had to wait), a `network_changed`
    /// event announces it.
    pub(crate) fn identify_network(&self, change: Option<crate::network::NetworkChange>) {
        let weak = self.weak.clone();
        let read: ReadFacts = Arc::new(move || {
            let inner = weak.upgrade()?;
            match &inner.env.options.platform {
                Some(platform) => platform_facts(
                    &platform
                        .current
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner),
                ),
                None => system_facts(&inner.env.network.current_routes(), || {
                    use rivulet_dns::SystemSource;
                    crate::network::SYSTEM_SOURCE
                        .nameservers()
                        .unwrap_or_default()
                }),
            }
        });
        let weak = self.weak.clone();
        let solicit: Solicit = Arc::new(move |facts| {
            if let Some(inner) = weak.upgrade() {
                inner.solicit_gateway(facts);
            }
        });
        let weak = self.weak.clone();
        let settled: OnSettled = Arc::new(move |settlement| {
            if let Some(inner) = weak.upgrade() {
                inner.network_settled(settlement);
            }
        });
        self.networks.identify(change, read, solicit, settled);
    }

    /// The networks remembered, the current one first (`network.list`).
    pub(crate) fn network_list(&self) -> Vec<NetworkIdentity> {
        let (current, _) = self.networks.current();
        let mut list = self.networks.names.list();
        if let Some(current) = current {
            list.retain(|n| n.id != current.id);
            list.insert(0, current);
        }
        list
    }

    /// Names a network or drops its name (`network.set_name`); `current`
    /// stands for the current network.
    pub(crate) fn name_network(
        &self,
        network: &str,
        name: Option<&str>,
    ) -> Result<NetworkIdentity, crate::EngineError> {
        let id = match network {
            "current" => self
                .networks
                .current()
                .0
                .map(|n| n.id)
                .ok_or_else(|| crate::EngineError::NotFound("no current network".into()))?,
            id => id.to_owned(),
        };
        let named = self.networks.names.set_name(&id, name);
        self.network_renamed(named, &id)
    }

    /// Takes the Wi-Fi name an app read for the current network
    /// (`network.report_wifi_name`).
    pub(crate) fn report_wifi_name(
        &self,
        network: &str,
        wifi_name: Option<String>,
    ) -> Result<NetworkIdentity, crate::EngineError> {
        match self.networks.current().0 {
            Some(current) if current.id == network && current.kind == NetworkKind::Wifi => {}
            Some(current) if current.id == network => {
                return Err(crate::EngineError::InvalidRequest(format!(
                    "network {network} is not a Wi-Fi network"
                )));
            }
            _ => {
                return Err(crate::EngineError::InvalidRequest(format!(
                    "network {network} is not the current network"
                )));
            }
        }
        let reported = self.networks.names.set_wifi_name(network, wifi_name);
        self.network_renamed(reported, network)
    }

    fn network_renamed(
        &self,
        result: Result<(NetworkIdentity, bool), crate::network_names::NameError>,
        id: &str,
    ) -> Result<NetworkIdentity, crate::EngineError> {
        use crate::network_names::NameError;
        let (network, changed) = result.map_err(|e| match e {
            NameError::Unknown => crate::EngineError::NotFound(format!("no network {id}")),
            NameError::Invalid(why) => crate::EngineError::InvalidRequest(why),
        })?;
        if changed {
            self.networks.renamed(&network);
            self.network_rules_changed();
            self.publish(rivulet_control::Event::NetworkNamed(network.clone()));
        }
        Ok(network)
    }

    /// Makes the system resolve the gateway: an empty datagram to its
    /// discard port needs the next hop's link-layer address first, so the
    /// system sends an ARP request or IPv6 neighbor solicitation, and the
    /// gateway's answer fills the neighbor table. The datagram itself is
    /// dropped or answered with port unreachable; either is fine. It goes
    /// through the engine's socket policy, so with a TUN inbound it leaves
    /// on the real default interface.
    fn solicit_gateway(&self, facts: &Facts) {
        let Some(gateway) = facts.gateway else {
            return;
        };
        let to: SocketAddr = match gateway {
            IpAddr::V4(v4) => (v4, DISCARD_PORT).into(),
            IpAddr::V6(v6) => {
                let scope = if is_link_local_v6(&v6) {
                    facts.index
                } else {
                    0
                };
                std::net::SocketAddrV6::new(v6, DISCARD_PORT, 0, scope).into()
            }
        };
        let sent = self
            .env
            .egress()
            .udp_socket(to.is_ipv6(), 0)
            .and_then(|socket| match socket {
                Some((socket, _own)) => socket.send_to(&[], to).map(drop),
                None => Ok(()),
            });
        if let Err(e) = sent {
            self.log(rivulet_control::types::LogLevel::Debug, || {
                format!("cannot ask the gateway {gateway} to resolve its address: {e}")
            });
        }
    }

    /// Rules may choose otherwise on the network joined: what DNS kept of
    /// their choices goes, as when the mode changes.
    fn network_rules_changed(&self) {
        if !self.networks.take_moved() {
            return;
        }
        let snapshot = self.snapshot.load();
        if snapshot.route_table.has_current_network() || snapshot.dns_table.has_current_network() {
            snapshot.dns.reset_confirmations();
            snapshot.reset_routed_dns();
        }
    }

    pub(crate) fn network_settled(&self, settlement: Settlement) {
        self.network_rules_changed();
        let Settlement::Known {
            previous,
            network,
            change,
            waited,
            scope,
        } = settlement
        else {
            self.flows.set_network(None);
            self.latency.path_changed();
            self.insight.on_network(None);
            return;
        };
        self.flows
            .set_network(network.as_ref().map(|n| Arc::new(n.id.clone())));
        self.latency.path_changed();
        self.insight
            .on_network(network.as_ref().map(|n| n.id.as_str()));
        let path = self.env.network.direct_path();
        match (&network, scope) {
            (Some(_), Some(scope)) => {
                let routes = self.env.network.current_routes();
                path.bind(
                    *scope,
                    crate::conclusions::Ipv6Facts {
                        route: routes.ipv6.is_some(),
                        global_address: routes.global_ipv6,
                    },
                    self.conclusions.clone(),
                );
            }
            // Offline: the conclusions of the networks before end.
            _ => path.leave_previous(&self.conclusions),
        }
        use crate::network::NetworkChange;
        use rivulet_control::types::NetworkChangeKind;
        let change = match change {
            Some(NetworkChange::Interface) => NetworkChangeKind::Interface,
            Some(NetworkChange::Address) => NetworkChangeKind::Address,
            // Waking on the same network is no change: `system_resumed`
            // already says the system woke.
            Some(NetworkChange::Resumed)
                if previous.as_deref() == network.as_ref().map(|n| n.id.as_str()) =>
            {
                return;
            }
            Some(NetworkChange::Resumed) => NetworkChangeKind::Resumed,
            None if waited => NetworkChangeKind::Started,
            None => return,
        };
        self.publish(rivulet_control::Event::NetworkChanged(
            rivulet_control::types::NetworkChanged {
                previous,
                network,
                change,
            },
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> Facts {
        Facts {
            kind: Some(NetworkKind::Wifi),
            wifi_name: None,
            display_wifi_name: None,
            gateway: Some("192.168.1.1".parse().unwrap()),
            gateway_link: Some(vec![0x02, 0x11, 0x22, 0x33, 0x44, 0x55]),
            subnets: vec!["192.168.1.0/24".parse().unwrap()],
            dns: vec!["192.168.1.1".parse().unwrap()],
            interface: "en0".into(),
            index: 0,
            link_readable: true,
            connection: None,
            ipv6: Vec::new(),
            carrier: None,
        }
    }

    const SALT: &[u8] = &[7; SALT_LEN];

    #[test]
    fn same_facts_same_identifier() {
        let a = identify(SALT, &home());
        assert_eq!(a, identify(SALT, &home()));
        assert_eq!(a.id.len(), 16);
        assert!(a.id.bytes().all(|b| b.is_ascii_hexdigit()));
        // With the gateway's address known, the rest does not matter: the
        // interface's address, name servers and interface name may change.
        let mut moved = home();
        moved.subnets = vec!["10.0.0.0/8".parse().unwrap()];
        moved.dns = vec!["1.1.1.1".parse().unwrap()];
        moved.interface = "en7".into();
        moved.gateway = Some("192.168.1.254".parse().unwrap());
        assert_eq!(identify(SALT, &moved).id, a.id);
    }

    #[test]
    fn other_facts_other_identifiers() {
        let a = identify(SALT, &home()).id;
        assert_ne!(identify(&[8; SALT_LEN], &home()).id, a, "another key");
        let mut router = home();
        router.gateway_link = Some(vec![0x02, 0x11, 0x22, 0x33, 0x44, 0x56]);
        assert_ne!(identify(SALT, &router).id, a, "another router");
        let mut wired = home();
        wired.kind = Some(NetworkKind::Wired);
        assert_ne!(identify(SALT, &wired).id, a, "another kind");
        // Without the gateway's link-layer address: the gateway, subnets
        // and name servers.
        let mut fallback = home();
        fallback.gateway_link = None;
        let route = identify(SALT, &fallback).id;
        assert_ne!(route, a);
        let mut dns = fallback.clone();
        dns.dns.push("192.168.1.2".parse().unwrap());
        assert_ne!(identify(SALT, &dns).id, route);
        let mut subnet = fallback.clone();
        subnet.subnets = vec!["192.168.2.0/24".parse().unwrap()];
        assert_ne!(identify(SALT, &subnet).id, route);
        // The Wi-Fi name with the gateway and subnets (iOS).
        let mut named = fallback.clone();
        named.wifi_name = Some("Home".into());
        let home_name = identify(SALT, &named).id;
        assert_ne!(home_name, route);
        named.wifi_name = Some("Home 5G".into());
        assert_ne!(identify(SALT, &named).id, home_name, "another Wi-Fi name");
        // The name servers do not count with a Wi-Fi name.
        let mut renamed_dns = named.clone();
        renamed_dns.dns.clear();
        assert_eq!(identify(SALT, &renamed_dns).id, identify(SALT, &named).id);
    }

    /// A Wi-Fi name read only for display (Linux) names the network and
    /// leaves its identifier alone.
    #[test]
    fn a_wifi_name_for_display_is_not_hashed() {
        let plain = identify(SALT, &home());
        let mut read = home();
        read.display_wifi_name = Some("home-5g".into());
        let named = identify(SALT, &read);
        assert_eq!(named.id, plain.id);
        assert_eq!(named.name, "home-5g");
        assert_eq!(named.name_source, NetworkNameSource::Wifi);
        assert_eq!(named.wifi_name.as_deref(), Some("home-5g"));
        assert_eq!(plain.name_source, NetworkNameSource::Derived);
        let mut fallback = read.clone();
        fallback.gateway_link = None;
        let mut bare = home();
        bare.gateway_link = None;
        assert_eq!(identify(SALT, &fallback).id, identify(SALT, &bare).id);
    }

    #[test]
    fn every_cellular_network_is_one() {
        let cellular = |gateway: &str, subnet: &str| Facts {
            kind: Some(NetworkKind::Cellular),
            gateway: Some(gateway.parse().unwrap()),
            subnets: vec![subnet.parse().unwrap()],
            dns: vec![gateway.parse().unwrap()],
            interface: "pdp_ip0".into(),
            ..Facts::default()
        };
        let a = identify(SALT, &cellular("10.64.0.1", "10.64.0.0/16"));
        let b = identify(SALT, &cellular("100.70.3.1", "100.70.0.0/16"));
        assert_eq!(a.id, b.id);
        assert_eq!(a.kind, NetworkKind::Cellular);
        assert_eq!(a.name, "Cellular");
        assert_ne!(
            identify(&[8; SALT_LEN], &cellular("10.64.0.1", "10.64.0.0/16")).id,
            a.id
        );
    }

    #[test]
    fn display_names() {
        let mut facts = home();
        assert_eq!(identify(SALT, &facts).name, "Wi-Fi · 192.168.1.1");
        facts.wifi_name = Some("Home".into());
        let named = identify(SALT, &facts);
        assert_eq!(named.name, "Home");
        assert_eq!(named.wifi_name.as_deref(), Some("Home"));
        assert_eq!(named.gateway.as_deref(), Some("192.168.1.1"));
        facts.wifi_name = None;
        facts.kind = Some(NetworkKind::Wired);
        facts.gateway = Some("fe80::1".parse().unwrap());
        assert_eq!(identify(SALT, &facts).name, "Ethernet · fe80::1");
        facts.gateway = None;
        assert_eq!(identify(SALT, &facts).name, "Ethernet");
        facts.kind = Some(NetworkKind::Other);
        facts.interface = "utun4".into();
        assert_eq!(identify(SALT, &facts).name, "utun4");
        facts.kind = None;
        facts.gateway = Some("10.0.0.1".parse().unwrap());
        assert_eq!(identify(SALT, &facts).name, "utun4 · 10.0.0.1");
    }

    #[test]
    fn the_key_is_kept_and_made_anew_when_lost() {
        let dir = tempfile::tempdir().unwrap();
        let (first, warning) = load_salt(dir.path());
        assert_eq!(warning, None);
        assert_eq!(first.len(), SALT_LEN);
        assert_eq!(std::fs::read(dir.path().join(SALT_FILE)).unwrap(), first);
        assert_eq!(load_salt(dir.path()).0, first, "kept across starts");
        std::fs::remove_file(dir.path().join(SALT_FILE)).unwrap();
        let (second, _) = load_salt(dir.path());
        assert_ne!(second, first, "a new key when the file is gone");
        assert_ne!(identify(&second, &home()).id, identify(&first, &home()).id);
        // A damaged file is replaced too.
        std::fs::write(dir.path().join(SALT_FILE), b"short").unwrap();
        let (third, _) = load_salt(dir.path());
        assert_eq!(third.len(), SALT_LEN);
        assert_ne!(third, second);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join(SALT_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o077, 0, "only the owner reads the key");
        }
    }

    /// Identifications with facts from a cell the test changes, and what
    /// they settle on. When the gateway answers, a request to resolve it
    /// fills its entry.
    struct Rig {
        networks: Arc<Networks>,
        facts: Arc<std::sync::Mutex<Option<Facts>>>,
        answers: Arc<std::sync::atomic::AtomicBool>,
        solicited: Arc<std::sync::atomic::AtomicU32>,
        seen: Arc<std::sync::Mutex<Vec<Settlement>>>,
    }

    impl Rig {
        fn new() -> Self {
            Self {
                networks: Arc::new(Networks::with_retry(
                    SALT.to_vec(),
                    Arc::new(crate::network_names::NetworkNames::in_memory()),
                    Duration::from_secs(5),
                )),
                facts: Arc::default(),
                answers: Arc::default(),
                solicited: Arc::default(),
                seen: Arc::default(),
            }
        }
        fn set(&self, facts: Option<Facts>) {
            *self.facts.lock().unwrap() = facts;
        }
        fn answers(&self, on: bool) {
            self.answers.store(on, Ordering::Relaxed);
        }
        fn identify(&self, change: Option<crate::network::NetworkChange>) {
            let facts = self.facts.clone();
            let cell = self.facts.clone();
            let answers = self.answers.clone();
            let solicited = self.solicited.clone();
            let seen = self.seen.clone();
            self.networks.identify(
                change,
                Arc::new(move || facts.lock().unwrap().clone()),
                Arc::new(move |asked: &Facts| {
                    assert!(asked.gateway_link.is_none());
                    solicited.fetch_add(1, Ordering::Relaxed);
                    if answers.load(Ordering::Relaxed) {
                        let mut facts = cell.lock().unwrap();
                        if let Some(facts) = facts.as_mut() {
                            facts.gateway_link = home().gateway_link;
                        }
                    }
                }),
                Arc::new(move |s| seen.lock().unwrap().push(s)),
            );
        }
        fn take(&self) -> Vec<Settlement> {
            std::mem::take(&mut self.seen.lock().unwrap())
        }
        fn solicited(&self) -> u32 {
            self.solicited.swap(0, Ordering::Relaxed)
        }
    }

    use std::sync::atomic::Ordering;

    fn unresolved() -> Facts {
        Facts {
            gateway_link: None,
            ..home()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_missing_gateway_entry_is_asked_for() {
        use crate::network::NetworkChange::Interface;
        let rig = Rig::new();
        let by_link = identify(SALT, &home());
        assert_ne!(by_link.id, identify(SALT, &unresolved()).id);

        // Missing at the change: the gateway is asked to resolve, its
        // entry appears, and the next read identifies the network as if
        // the entry had been there all along.
        rig.answers(true);
        rig.set(Some(unresolved()));
        rig.identify(Some(Interface));
        assert_eq!(rig.take(), [Settlement::Resolving]);
        assert_eq!(rig.networks.current(), (None, true));
        assert_eq!(rig.solicited(), 1);
        tokio::time::sleep(RESOLVE_POLL + Duration::from_millis(1)).await;
        assert_eq!(
            rig.take(),
            [Settlement::Known {
                previous: None,
                network: Some(by_link.clone()),
                change: Some(Interface),
                waited: true,
                scope: Some(Box::new(crate::conclusions::Scope::Local {
                    network: by_link.id.clone(),
                })),
            }]
        );
        assert_eq!(rig.networks.current(), (Some(by_link.clone()), false));
        assert_eq!(rig.solicited(), 0, "asked once");
    }

    #[tokio::test(start_paused = true)]
    async fn a_gateway_that_never_answers_is_identified_by_the_rest() {
        use crate::network::NetworkChange::{Address, Interface};
        let rig = Rig::new();
        let fallback = identify(SALT, &unresolved());

        // Asked again every second; still missing after the retry delay,
        // the other facts identify the network.
        rig.set(Some(unresolved()));
        rig.identify(Some(Address));
        tokio::time::sleep(Duration::from_millis(4900)).await;
        assert_eq!(rig.take(), [Settlement::Resolving]);
        assert_eq!(rig.solicited(), 5);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            rig.take(),
            [Settlement::Known {
                previous: None,
                network: Some(fallback.clone()),
                change: Some(Address),
                waited: true,
                scope: Some(Box::new(crate::conclusions::Scope::Local {
                    network: fallback.id.clone(),
                })),
            }]
        );
        assert_eq!(rig.solicited(), 0);

        // A newer change cancels the wait of the older one.
        rig.identify(Some(Interface));
        rig.set(Some(home()));
        rig.identify(None);
        tokio::time::sleep(Duration::from_secs(10)).await;
        assert_eq!(
            rig.take(),
            [
                Settlement::Resolving,
                Settlement::Known {
                    previous: Some(fallback.id.clone()),
                    network: Some(identify(SALT, &home())),
                    change: None,
                    waited: false,
                    scope: Some(Box::new(crate::conclusions::Scope::Local {
                        network: identify(SALT, &home()).id,
                    })),
                }
            ]
        );
        assert_eq!(rig.solicited(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn the_subnets_joined_are_known_before_the_network_is_identified() {
        let rig = Rig::new();
        let on_link = || {
            let joined = rig.networks.joined.load_full();
            joined.map(|n| {
                n.on_link
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
            })
        };
        let at_home = Some(vec!["192.168.1.0/24".to_owned()]);
        rig.answers(true);
        rig.set(Some(unresolved()));
        rig.identify(None);
        assert_eq!(rig.networks.current(), (None, true));
        assert_eq!(on_link(), at_home);
        tokio::time::sleep(RESOLVE_POLL + Duration::from_millis(1)).await;
        assert_eq!(on_link(), at_home);

        // A new name is no new network.
        let mut named = rig.networks.current().0.unwrap();
        named.wifi_name = Some("renamed".into());
        rig.networks.renamed(&named);
        assert_eq!(on_link(), at_home);
        let joined = rig.networks.joined.load_full().unwrap();
        assert_eq!(joined.wifi_ssid.as_deref(), Some("renamed"));

        rig.set(Some(Facts {
            subnets: vec!["10.9.0.0/16".parse().unwrap()],
            ..home()
        }));
        rig.identify(None);
        assert_eq!(on_link(), Some(vec!["10.9.0.0/16".to_owned()]));
        rig.set(None);
        rig.identify(None);
        assert_eq!(on_link(), None);
    }

    #[tokio::test(start_paused = true)]
    async fn known_at_once_asks_nothing() {
        use crate::network::NetworkChange::Interface;
        // The entry is there; offline; a platform's network, whose gateway
        // entry cannot be read; a cellular one.
        let rig = Rig::new();
        rig.set(Some(home()));
        rig.identify(Some(Interface));
        rig.set(None);
        rig.identify(Some(Interface));
        let mut platform = unresolved();
        platform.link_readable = false;
        rig.set(Some(platform.clone()));
        rig.identify(Some(Interface));
        let mut cellular = unresolved();
        cellular.kind = Some(NetworkKind::Cellular);
        rig.set(Some(cellular.clone()));
        rig.identify(Some(Interface));
        let settled = rig.take();
        assert_eq!(settled.len(), 4, "{settled:?}");
        assert!(
            settled
                .iter()
                .all(|s| matches!(s, Settlement::Known { waited: false, .. })),
            "{settled:?}"
        );
        let Settlement::Known { network, .. } = &settled[2] else {
            unreachable!()
        };
        assert_eq!(network, &Some(identify(SALT, &platform)));
        assert_eq!(rig.solicited(), 0);
    }

    /// A network of a platform that tells connections apart, with the
    /// name servers `dns`.
    fn connected(connection: i64, dns: &[&str]) -> Facts {
        Facts {
            link_readable: false,
            connection: Some(connection),
            dns: dns.iter().map(|s| s.parse().unwrap()).collect(),
            ..unresolved()
        }
    }

    const EARLY: &[&str] = &["192.168.1.1"];
    const ALL: &[&str] = &["192.168.1.1", "fd00::1"];

    impl Rig {
        /// On `facts` after a change: the identifier, if known at once.
        fn joined(&self, facts: &Facts) -> Option<String> {
            self.set(Some(facts.clone()));
            self.identify(Some(crate::network::NetworkChange::Address));
            self.networks.current().0.map(|n| n.id)
        }
        /// The networks announced since the last call.
        fn announced(&self) -> Vec<String> {
            let known = self.take().into_iter().filter_map(|s| match s {
                Settlement::Known { network, .. } => network.map(|n| n.id),
                Settlement::Resolving => None,
            });
            known.collect()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn name_servers_that_come_late_are_waited_for() {
        let rig = Rig::new();
        let own = |facts: &Facts| identify(SALT, facts).id;
        let whole = own(&connected(1, ALL));
        assert_ne!(own(&connected(1, EARLY)), whole);

        // There at the start: nothing more is waited for.
        rig.set(Some(connected(1, ALL)));
        rig.identify(None);
        assert_eq!(rig.announced(), std::slice::from_ref(&whole));

        // Connected again, whichever family's come first, and however much
        // else is read meanwhile: the same network, announced once.
        for (connection, first) in [(2, EARLY), (3, &["fd00::1"][..])] {
            assert_eq!(rig.joined(&connected(connection, first)), None);
            tokio::time::sleep(Duration::from_millis(700)).await;
            assert_eq!(rig.joined(&connected(connection, first)), None);
            rig.set(Some(connected(connection, ALL)));
            tokio::time::sleep(RESOLVE_POLL + Duration::from_millis(1)).await;
            assert_eq!(rig.announced(), std::slice::from_ref(&whole));
        }
        assert_eq!(rig.networks.names.list().len(), 1);

        // Going or changing later, they make no other network.
        for dns in [EARLY, &["192.168.1.1", "fd00::2"], ALL] {
            assert_eq!(rig.joined(&connected(3, dns)), Some(whole.clone()));
        }
        assert_eq!(rig.networks.names.list().len(), 1);
        assert_eq!(rig.solicited(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_network_without_more_name_servers_is_waited_for_once() {
        let rig = Rig::new();
        let own = |facts: &Facts| identify(SALT, facts).id;
        let home = own(&connected(1, EARLY));
        let office = own(&connected(1, ALL));
        assert_eq!(rig.joined(&connected(1, EARLY)), None);
        tokio::time::sleep(GATHER + RESOLVE_POLL).await;
        assert_eq!(rig.announced(), std::slice::from_ref(&home));
        // One that comes only now is this network's.
        assert_eq!(rig.joined(&connected(1, ALL)), Some(home.clone()));
        // The next time it is known at once.
        assert_eq!(rig.joined(&connected(2, EARLY)), Some(home.clone()));
        rig.take();

        // Another network that looks like it at first is told from it when
        // its name servers come, also straight from one to the other.
        assert_eq!(rig.joined(&connected(3, EARLY)), Some(home.clone()));
        assert!(rig.networks.awaits_dns());
        assert_eq!(rig.joined(&connected(3, ALL)), Some(office.clone()));
        assert!(!rig.networks.awaits_dns());
        assert_eq!(rig.joined(&connected(4, EARLY)), Some(home.clone()));
        tokio::time::sleep(GATHER).await;
        assert!(!rig.networks.awaits_dns());
        assert_eq!(rig.networks.names.list().len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn an_identifier_is_kept_on_the_same_route_only() {
        let rig = Rig::new();
        let own = |facts: &Facts| identify(SALT, facts).id;
        let there = connected(1, ALL);
        for other in [
            Facts {
                gateway: Some("192.168.1.2".parse().unwrap()),
                ..there.clone()
            },
            Facts {
                subnets: vec!["192.168.0.0/16".parse().unwrap()],
                ..there.clone()
            },
            Facts {
                interface: "wlan1".into(),
                dns: vec!["192.168.1.2".parse().unwrap(), "fd00::1".parse().unwrap()],
                ..there.clone()
            },
            // What identifies a network better is taken when it comes.
            Facts {
                wifi_name: Some("Home".into()),
                ..there.clone()
            },
            Facts {
                gateway_link: home().gateway_link,
                ..there.clone()
            },
        ] {
            assert_eq!(rig.joined(&there), Some(own(&there)));
            assert_eq!(rig.joined(&other), Some(own(&other)));
        }
        // A platform that does not tell connections apart: nothing is
        // waited for or kept.
        for dns in [EARLY, ALL, EARLY] {
            let facts = Facts {
                connection: None,
                ..connected(1, dns)
            };
            assert_eq!(rig.joined(&facts), Some(own(&facts)));
        }
    }

    #[test]
    fn facts_from_a_platform() {
        let network = crate::platform::PlatformNetwork {
            routes: DefaultRoutes {
                ipv4: Some(DefaultInterface {
                    index: 0,
                    name: "wlan0".into(),
                    gateway: Some("192.168.1.1".parse().unwrap()),
                }),
                ..DefaultRoutes::default()
            },
            prefixes: None,
            dns_servers: vec![
                "192.168.1.1:53".parse().unwrap(),
                "192.168.1.1:53".parse().unwrap(),
            ],
            kind: Some(NetworkKind::Wifi),
            wifi_name: Some(String::new()),
            subnets: vec![
                "192.168.1.20/24".parse().unwrap(),
                "fe80::1/64".parse().unwrap(),
                "2001:db8::20/64".parse().unwrap(),
                "169.254.3.4/16".parse().unwrap(),
            ],
            ..Default::default()
        };
        let facts = platform_facts(&network).unwrap();
        assert_eq!(facts.subnets, ["192.168.1.0/24".parse().unwrap()]);
        assert_eq!(facts.dns, ["192.168.1.1".parse::<IpAddr>().unwrap()]);
        assert_eq!(facts.wifi_name, None, "an empty name is no name");
        assert_eq!(facts.gateway_link, None);
        // The link-local range of IPv4 is on every network.
        let on_link = facts.joined().on_link;
        for net in ["192.168.1.0/24", "2001:db8::/64", "fe80::/64"] {
            assert!(on_link.contains(&net.parse().unwrap()), "{on_link:?}");
        }
        assert_eq!(on_link.len(), 3);
        let cellular = Facts {
            kind: Some(NetworkKind::Cellular),
            ..facts
        };
        assert!(cellular.joined().on_link.is_empty());
        assert!(platform_facts(&crate::platform::PlatformNetwork::default()).is_none());
    }
}
