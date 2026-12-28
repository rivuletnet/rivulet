//! The built-in `tun` inbound: a TUN device and the userspace stack on it,
//! the routes, system DNS and `strict_route` that send the system's traffic
//! there, and the DNS caught on port 53.
//!
//! The device and its stack live in a [`TunResource`] that a reload hands to
//! the replacing instance ([`Inbound::handoff`]), so the interface and the
//! connections on it survive any reload that keeps the interface's own
//! settings (name, addresses, MTU). Routes, system DNS and `strict_route`
//! are changed by difference when the replacement starts running. The
//! system changes are made in [`Inbound::run`], not when the instance is
//! built, because a build may be abandoned.
pub(crate) mod address;
pub(crate) mod redemption;
use crate::network::{BYPASS_MARK, Lease, LoopWatch, Network};
use crate::tun_path::{OldFlows, Peer, TunPath};
use rivulet_core::fd::OwnedFd;
use rivulet_core::reason::Reason;
use rivulet_core::{
    addr::Target,
    buf::{Buf, BufPool},
    component::{
        BoxFuture, BuildContext, BuildError, Capabilities, ComponentRef, FlowSink, Handoff,
        Inbound, SettingsError, SettingsFactory, UdpSupport, ValidatedSettings,
    },
    datagram::{Datagram, DatagramSession, SendDatagrams},
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, Network as FlowNetwork},
    generation::Generation,
    ios_shape,
    offer::{AcceptReply, DatagramOffer, StreamOffer},
    stream::{Duplex, SendStream},
    tag::Tag,
};
use rivulet_dns::{ClientInfo, QueryHandler, answer_bytes};
use rivulet_netstack::stack::FlowTuple;
use rivulet_netstack::{
    stack::{Offer, Stack, StackConfig},
    tcp::TcpOffer,
    udp::UdpOffer,
};
use rivulet_transport::{OwnProtocol, is_own};
use rivulet_tun::{
    AutoRoute, DnsHold, DnsTicket, Families, RouteSet, RoutesTicket, StrictRoute,
    StrictRouteConfig, StrictTicket, SystemDns, Tun, TunConfig, TunTicket,
};
use std::{
    fmt,
    future::poll_fn,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    pin::Pin,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};
use tokio::{runtime::Handle, task::JoinSet, time::timeout};

/// Configuration `type` of the TUN inbound.
pub(crate) const TUN_TYPE: &str = "tun";
/// Default MTU, as in sing-box. With segmentation offload on Linux the MTU
/// barely matters for throughput.
const DEFAULT_MTU: u16 = 9000;
/// The largest MTU the platform takes for the interface: iOS's
/// `NEPacketTunnelFlow` rejects or clips larger ones, and the interface's
/// throughput drops above it (sing-box uses the same). A larger `mtu` is
/// lowered to it, and it is the default there.
const PLATFORM_MAX_MTU: Option<u16> = if cfg!(target_os = "ios") {
    Some(ios_shape::MTU)
} else {
    None
};

/// The interface's MTU from the configured one and the platform's limit,
/// and the configured value when the limit lowered it.
fn effective_mtu(configured: Option<u16>, max: Option<u16>) -> (u16, Option<u16>) {
    let wanted = configured.unwrap_or(DEFAULT_MTU);
    match max {
        Some(max) if wanted > max => (max, configured.filter(|&m| m > max)),
        _ => (wanted, None),
    }
}
/// A hijacked DNS connection with nothing to answer for this long ends.
const DNS_IDLE: Duration = Duration::from_secs(30);
/// The same over UDP. Most clients take a new port for every query, so what
/// is kept adds up; one that goes on just starts another conversation.
const UDP_DNS_IDLE: Duration = Duration::from_secs(1);
/// Queries of one such conversation answered at once.
const UDP_DNS_QUERIES: usize = 64;
/// Loop warnings are published at most this often.
const LOOP_WARNING_INTERVAL: Duration = Duration::from_secs(5);

/// The interface's own settings: changing any of them needs a new device.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct DeviceSettings {
    pub name: Option<String>,
    pub addresses: Vec<ipnet::IpNet>,
    pub mtu: u16,
}

/// Validated settings of a `tun` inbound.
#[derive(Clone, Debug)]
pub(crate) struct TunSettings {
    device: DeviceSettings,
    auto_route: bool,
    routes: RouteSet,
    dns_hijack: bool,
    system_dns: bool,
    strict_route: bool,
    /// With `block_when_down`, what may leave through this interface only.
    block: Option<RouteSet>,
    /// Where the system resolver is pointed: the address after the
    /// interface's own in each family's subnet.
    dns_servers: Vec<IpAddr>,
    /// Android apps whose traffic alone the platform sends into the
    /// interface, or whose traffic it keeps out ([`crate::tun_plan`]).
    include_package: Vec<String>,
    exclude_package: Vec<String>,
    /// `route_address` alone (every address of the families when empty) and
    /// `route_exclude_address`, merged: a platform that takes exclusions of
    /// its own (iOS's `excludedRoutes`) keeps the default route whole.
    route_include: RouteSet,
    route_exclude: RouteSet,
    /// The configured `mtu` when [`PLATFORM_MAX_MTU`] lowered it.
    mtu_lowered_from: Option<u16>,
}

impl TunSettings {
    fn families(&self) -> Families {
        Families::of(&self.device.addresses)
    }

    pub(crate) fn blocks_when_down(&self) -> bool {
        self.block.is_some()
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    #[serde(default)]
    interface_name: Option<String>,
    #[serde(default = "address::first_pair")]
    address: Vec<String>,
    #[serde(default)]
    mtu: Option<u16>,
    #[serde(default = "on")]
    auto_route: bool,
    #[serde(default)]
    route_address: Vec<String>,
    #[serde(default)]
    route_exclude_address: Vec<String>,
    #[serde(default)]
    dns_hijack: Option<bool>,
    #[serde(default)]
    system_dns: Option<bool>,
    #[serde(default)]
    strict_route: bool,
    #[serde(default)]
    block_when_down: bool,
    #[serde(default)]
    include_package: Vec<String>,
    #[serde(default)]
    exclude_package: Vec<String>,
}

/// An interface no route leads into captures nothing, so routes come unasked.
fn on() -> bool {
    true
}

fn error(path: impl Into<String>, message: impl Into<String>) -> SettingsError {
    SettingsError {
        path: path.into(),
        message: message.into(),
    }
}

/// The address after `net`'s own one, if it is still inside the subnet and
/// not its broadcast address.
fn next_in_subnet(net: &ipnet::IpNet) -> Option<IpAddr> {
    match net {
        ipnet::IpNet::V4(v4) => {
            let next = Ipv4Addr::from(u32::from(v4.addr()).checked_add(1)?);
            (v4.contains(&next) && next != v4.broadcast() && v4.prefix_len() < 31)
                .then_some(next.into())
        }
        ipnet::IpNet::V6(v6) => {
            let next = Ipv6Addr::from(u128::from(v6.addr()).checked_add(1)?);
            v6.contains(&next).then_some(next.into())
        }
    }
}

/// `routes` with every address of the families the interface has none of:
/// asked to capture everything, it leaves nothing of them to go directly.
fn with_missing_families(routes: &RouteSet, families: Families) -> RouteSet {
    let whole = [
        (families.ipv4, ipnet::IpNet::from(ipnet::Ipv4Net::default())),
        (families.ipv6, ipnet::IpNet::from(ipnet::Ipv6Net::default())),
    ];
    let missing = whole.iter().filter(|(has, _)| !has).map(|(_, net)| *net);
    RouteSet::from_nets(
        &routes
            .nets()
            .iter()
            .copied()
            .chain(missing)
            .collect::<Vec<_>>(),
    )
}

/// Parses and checks the settings of a `tun` inbound.
pub(crate) fn parse(value: &serde_json::Value) -> Result<TunSettings, Vec<SettingsError>> {
    use serde::Deserialize;
    let raw = Raw::deserialize(value).map_err(|e| vec![error("", e.to_string())])?;
    let mut errors = Vec::new();
    let mut nets = |list: &[String], field: &str| -> Vec<ipnet::IpNet> {
        list.iter()
            .enumerate()
            .filter_map(|(i, s)| match s.parse::<ipnet::IpNet>() {
                Ok(net) => Some(net),
                Err(_) => {
                    errors.push(error(
                        format!("/{field}/{i}"),
                        "expected an address with a prefix length, such as 172.19.0.1/30",
                    ));
                    None
                }
            })
            .collect()
    };
    let addresses = nets(&raw.address, "address");
    let include = nets(&raw.route_address, "route_address");
    let exclude = nets(&raw.route_exclude_address, "route_exclude_address");
    if raw.address.is_empty() {
        errors.push(error("/address", "at least one address is needed"));
    }
    let mut config = TunConfig::default();
    config.name = raw.interface_name.clone();
    let (mtu, mtu_lowered_from) = effective_mtu(raw.mtu, PLATFORM_MAX_MTU);
    config.mtu = mtu;
    config.addresses = addresses.clone();
    if !addresses.is_empty()
        && let Err(e) = config.validate()
    {
        errors.push(error("", e.to_string()));
    }
    let families = Families::of(&addresses);
    // A prefix of a family the interface has no address of
    // would never work, so it is an error rather than ignored.
    for (field, list) in [
        ("route_address", &raw.route_address),
        ("route_exclude_address", &raw.route_exclude_address),
    ] {
        for (i, text) in list.iter().enumerate() {
            let Ok(net) = text.parse::<ipnet::IpNet>() else {
                continue;
            };
            let routed = match net {
                ipnet::IpNet::V4(_) => families.ipv4,
                ipnet::IpNet::V6(_) => families.ipv6,
            };
            if !routed && !addresses.is_empty() {
                errors.push(error(
                    format!("/{field}/{i}"),
                    "the TUN interface has no address of this family",
                ));
            }
        }
    }
    let dns_hijack = raw.dns_hijack.unwrap_or(true);
    let system_dns = raw.system_dns.unwrap_or(raw.auto_route);
    if raw.strict_route && !raw.auto_route {
        errors.push(error("/strict_route", "needs auto_route"));
    }
    if raw.block_when_down && !raw.auto_route {
        errors.push(error("/block_when_down", "needs auto_route"));
    }
    if !raw.include_package.is_empty() && !raw.exclude_package.is_empty() {
        // Android takes either list, not both.
        errors.push(error(
            "/exclude_package",
            "cannot be used together with include_package",
        ));
    }
    for (field, list) in [
        ("include_package", &raw.include_package),
        ("exclude_package", &raw.exclude_package),
    ] {
        for (i, name) in list.iter().enumerate() {
            if name.is_empty() || name.contains(char::is_whitespace) {
                errors.push(error(format!("/{field}/{i}"), "expected a package name"));
            }
        }
    }
    if system_dns && !dns_hijack {
        errors.push(error(
            "/system_dns",
            "needs dns_hijack: the system resolver is pointed into the TUN subnet",
        ));
    }
    let mut dns_servers = Vec::new();
    if system_dns {
        for (i, net) in addresses.iter().enumerate() {
            match next_in_subnet(net) {
                Some(ip) => dns_servers.push(ip),
                None => errors.push(error(
                    format!("/address/{i}"),
                    "system_dns needs a free address after this one in its subnet (use a prefix such as /30)",
                )),
            }
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let routes = RouteSet::compute(&include, &exclude, families);
    Ok(TunSettings {
        block: raw.block_when_down.then(|| {
            if include.is_empty() {
                with_missing_families(&routes, families)
            } else {
                routes.clone()
            }
        }),
        device: DeviceSettings {
            name: raw.interface_name,
            addresses,
            mtu: config.mtu,
        },
        auto_route: raw.auto_route,
        // Routes to the same prefixes refuse them while nothing runs.
        routes: if raw.block_when_down && cfg!(target_os = "macos") {
            routes.halved()
        } else {
            routes
        },
        route_include: RouteSet::compute(&include, &[], families),
        // Merged within the interface's families (an empty list would mean
        // every address to `compute`).
        route_exclude: if exclude.is_empty() {
            RouteSet::empty()
        } else {
            RouteSet::compute(&exclude, &[], families)
        },
        mtu_lowered_from,
        dns_hijack,
        system_dns,
        strict_route: raw.strict_route,
        dns_servers,
        include_package: raw.include_package,
        exclude_package: raw.exclude_package,
    })
}

/// Multicast and broadcast. A platform whose VPN routes come before those of
/// the local network (Android) must not route them into the interface: the
/// stack drops them there, and hosts of the local network never hear them.
const LOCAL_ONLY: [&str; 3] = ["224.0.0.0/4", "255.255.255.255/32", "ff00::/8"];

/// What the platform declares to the system for a `tun` inbound when the
/// engine runs inside its VPN service.
pub(crate) fn plan(tag: &Tag, settings: &TunSettings) -> crate::platform::TunPlan {
    crate::platform::TunPlan {
        tag: tag.to_string(),
        interface_name: settings.device.name.clone(),
        addresses: settings.device.addresses.clone(),
        mtu: settings.device.mtu,
        routes: if settings.auto_route {
            let local = LOCAL_ONLY.map(|net| net.parse().expect("a prefix"));
            settings.routes.without(&local).nets().to_vec()
        } else {
            Vec::new()
        },
        included_routes: if settings.auto_route {
            settings.route_include.nets().to_vec()
        } else {
            Vec::new()
        },
        excluded_routes: if settings.auto_route {
            settings.route_exclude.nets().to_vec()
        } else {
            Vec::new()
        },
        mtu_lowered_from: settings.mtu_lowered_from,
        dns_servers: if settings.system_dns {
            settings.dns_servers.clone()
        } else {
            Vec::new()
        },
        strict_route: settings.strict_route,
        include_package: settings.include_package.clone(),
        exclude_package: settings.exclude_package.clone(),
    }
}

/// Validates `tun` settings. Building needs the engine's network state and
/// DNS, so the engine builds instances itself ([`build`]).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct TunInboundFactory;

impl SettingsFactory for TunInboundFactory {
    fn type_name(&self) -> &'static str {
        TUN_TYPE
    }
    fn validate(
        &self,
        settings: &serde_json::Value,
    ) -> Result<ValidatedSettings, Vec<SettingsError>> {
        Ok(Box::new(parse(settings)?))
    }
    fn capabilities(&self, _: &ValidatedSettings) -> Capabilities {
        Capabilities {
            tcp: true,
            udp: UdpSupport::Native,
            multiplexed: false,
            requires_privilege: true,
        }
    }
    fn references(&self, _: &ValidatedSettings) -> Vec<ComponentRef> {
        Vec::new()
    }
    /// Whether the service is there is for the command to find out.
    fn notes(&self, settings: &ValidatedSettings) -> Vec<SettingsError> {
        let settings: &TunSettings = settings.downcast_ref().expect("own settings");
        let note = if cfg!(any(target_os = "linux", target_os = "macos")) {
            "only takes effect in the system service, installed (again) with \
             `sudo rivulet service install`"
        } else {
            "has no effect on this system: it needs the system service on Linux or macOS"
        };
        settings
            .blocks_when_down()
            .then(|| error("/block_when_down", note))
            .into_iter()
            .collect()
    }
}

/// What a TUN inbound needs from the engine.
#[derive(Clone)]
pub(crate) struct TunEnv {
    pub network: Arc<Network>,
    pub handler: Arc<dyn QueryHandler>,
    pub pool: BufPool,
    /// Publishes an event.
    pub warn: Arc<dyn Fn(rivulet_control::Event) + Send + Sync>,
    /// Publishes the interface's giving up batched I/O.
    #[cfg_attr(not(any(target_os = "macos", target_os = "ios")), allow(dead_code))]
    pub batch: rivulet_transport::SocketWarning,
    /// Inside a platform's VPN service: the platform's TUN interface.
    pub platform: Option<Arc<crate::platform::PlatformTun>>,
    /// The stacks use the compact memory profile
    /// ([`crate::EngineOptions::memory_limit`]).
    pub compact: bool,
    pub ios_shape: bool,
}

pub(crate) fn restart_message(name: &str) -> String {
    format!(
        "changing the addresses or MTU of TUN interface '{name}' needs a restart, or leave interface_name unset so a new interface can be created"
    )
}

/// Builds a `tun` inbound, taking over the replaced instance's device when
/// its own settings are unchanged.
pub(crate) fn build(
    settings: &TunSettings,
    ctx: &BuildContext,
    env: TunEnv,
) -> Result<Arc<TunInbound>, BuildError> {
    let mut settings = settings.clone();
    if cfg!(target_os = "macos") && env.platform.is_some() && settings.strict_route {
        return Err("strict_route is only supported in macOS CLI and service mode".into());
    }
    if env.ios_shape && settings.device.mtu > ios_shape::MTU {
        settings.mtu_lowered_from = Some(settings.device.mtu);
        settings.device.mtu = ios_shape::MTU;
    }
    let tag = ctx
        .tag
        .clone()
        .unwrap_or_else(|| Tag::new(TUN_TYPE).expect("valid tag"));
    // An interface another process handed over (an upgrade) is taken
    // over; its routes and system DNS point at it, so another one cannot
    // replace it now.
    if let Some(from) = ctx
        .inherited
        .clone()
        .and_then(|r| r.downcast::<InheritedTun>().ok())
    {
        if from.device != settings.device {
            return Err(format!(
                "the settings of TUN interface '{}' (name, addresses or MTU) changed; \
                 an upgrade keeps the interface, so change them with a restart",
                from.tun.name()
            )
            .into());
        }
        let resource =
            TunResource::adopt(&from, &env).ok_or("the TUN interface handed over has no queue")?;
        return Ok(Arc::new(TunInbound {
            tag,
            settings,
            resource: arc_swap::ArcSwapOption::from(Some(resource)),
            env,
        }));
    }
    let inherited = ctx
        .inherited
        .clone()
        .and_then(|r| r.downcast::<TunResource>().ok())
        .filter(|r| !r.is_stopped());
    let resource = match inherited {
        Some(r) if r.device == settings.device => r,
        Some(r) if r.device.name.is_some() && r.device.name == settings.device.name => {
            return Err(restart_message(r.tun.name()).into());
        }
        _ => TunResource::open(&settings.device, &env)?,
    };
    Ok(Arc::new(TunInbound {
        tag,
        settings,
        resource: arc_swap::ArcSwapOption::from(Some(resource)),
        env,
    }))
}

/// A running `tun` inbound.
pub(crate) struct TunInbound {
    tag: Tag,
    settings: TunSettings,
    // A flow can keep its snapshot, and therefore this inbound, alive
    // after admission stops. It must not keep the system adapter alive.
    resource: arc_swap::ArcSwapOption<TunResource>,
    env: TunEnv,
}

impl fmt::Debug for TunInbound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TunInbound")
            .field("tag", &self.tag)
            .field("resource", &self.resource.load().as_deref())
            .finish()
    }
}

impl Inbound for TunInbound {
    fn run(&self, sink: Arc<dyn FlowSink>) -> BoxFuture<'_, Result<(), FlowError>> {
        Box::pin(async move {
            let Some(resource) = self.resource.load_full() else {
                return Ok(());
            };
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            resource
                .tun
                .set_batch_fallback_warning(self.env.batch.clone());
            resource.watch_loops(&self.env.network);
            let router = Arc::new(Router {
                tag: self.tag.clone(),
                sink,
                dns_hijack: self.settings.dns_hijack,
                subnets: self.settings.device.addresses.clone(),
                dns_servers: self.settings.dns_servers.clone(),
                network: self.env.network.clone(),
                handler: self.env.handler.clone(),
                pool: self.env.pool.clone(),
                warn: self.env.warn.clone(),
                last_loop_warning: Mutex::new(None),
            });
            {
                let mut admission = resource
                    .router
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                match admission.as_mut() {
                    Some(Admission::Redeem(_, normal)) => *normal = Some(router),
                    _ => *admission = Some(Admission::Normal(router)),
                }
            }
            // An already-live interface starts reading only after this router is installed.
            if let Err(message) = resource.start_stack() {
                return Err(FlowError::new(FlowErrorKind::Io, message));
            }
            let (install, settings, network) = (
                resource.clone(),
                self.settings.clone(),
                self.env.network.clone(),
            );
            let applied =
                tokio::task::spawn_blocking(move || install.apply(&settings, &network)).await;
            let applied = applied.unwrap_or_else(|e| Err(format!("system changes panicked: {e}")));
            #[cfg(windows)]
            if let Err(message) = &applied
                && resource.takeover.lock().unwrap().is_some()
            {
                // The previous service still owns the changes and will resume.
                resource.system.lock().unwrap().takeover_error = Some(message.clone());
                resource
                    .applied
                    .store(true, std::sync::atomic::Ordering::Release);
                return Err(FlowError::new(FlowErrorKind::Io, message.clone()));
            }
            resource
                .applied
                .store(true, std::sync::atomic::Ordering::SeqCst);
            if let Err(message) = applied {
                // Leave nothing half done: the TUN stays, without routes.
                let _ = tokio::task::spawn_blocking(move || resource.clear_system()).await;
                return Err(FlowError::new(FlowErrorKind::Io, message));
            }
            drop(resource);
            // Admission continues on the stack's thread; this future only
            // marks the instance as running. Dropping it leaves the router in
            // place for the replacement, which installs its own at once.
            std::future::pending::<()>().await;
            Ok(())
        })
    }

    fn handoff(&self) -> Option<Handoff> {
        Some(self.resource.load_full()?)
    }

    fn stop_listening(&self) {
        if let Some(resource) = self.resource.swap(None) {
            resource.shutdown();
        }
    }
}

/// The device, its stack and the system changes made for it, shared across
/// reloads.
pub(crate) struct TunResource {
    device: DeviceSettings,
    tun: Tun,
    /// One stack per queue of the device, all admitting through `router`.
    stacks: Mutex<Vec<Stack<TunPath>>>,
    router: Arc<Mutex<Option<Admission>>>,
    system: Mutex<SystemState>,
    pool: BufPool,
    /// The stacks use the compact memory profile.
    compact: bool,
    ios_shape: bool,
    /// Taking over from another process: how to start the stack, and the
    /// system changes to adopt.
    takeover: Mutex<Option<Takeover>>,
    /// Handing over to another process: where its packets for the flows
    /// still here arrive.
    draining: Mutex<Option<Arc<Peer>>>,
    /// While draining with several stacks: forwards those packets to the
    /// stack whose flow each is.
    dispatch: Mutex<Option<crate::tun_path::Dispatch>>,
    /// Set once the instance running on it brought the system changes to
    /// its settings (or failed to).
    applied: std::sync::atomic::AtomicBool,
}

/// A TUN interface another process handed over, offered to the first
/// instance of its `tun` inbound.
pub(crate) struct InheritedTun {
    pub device: DeviceSettings,
    pub tun: Tun,
    /// Where packets of the old process's flows go.
    pub peer: Arc<Peer>,
    pub old: Arc<OldFlows>,
}

struct Takeover {
    peer: Arc<Peer>,
    old: Arc<OldFlows>,
    /// Set once the old process has stopped and described its changes.
    system: Option<(SystemTickets, Option<OwnedFd>)>,
}

/// The system changes a TUN inbound holds, for another process to adopt.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct SystemTickets {
    /// Rivulet's own sockets avoid the interface.
    pub lease: bool,
    pub routes: Option<RoutesTicket>,
    pub strict: Option<StrictTicket>,
    pub dns: Option<DnsTicket>,
    /// The servers the system resolver points at.
    #[serde(default)]
    pub dns_servers: Vec<IpAddr>,
}

/// What a TUN inbound hands over first: the device and the socket the new
/// process passes the old flows' packets on.
pub(crate) struct TunOffer {
    pub device: DeviceSettings,
    pub ticket: TunTicket,
    pub fds: Vec<OwnedFd>,
    pub peer: Peer,
}

#[derive(Default)]
struct SystemState {
    wake_dns: Option<Reason>,
    /// From before the first packet is admitted until the interface goes.
    loops: Option<LoopWatch>,
    lease: Option<Lease>,
    routes: Option<AutoRoute>,
    strict: Option<StrictRoute>,
    dns: Option<SystemDns>,
    /// The servers `dns` points at.
    dns_servers: Vec<IpAddr>,
    stopped: bool,
    /// A device capture transaction is removing the system changes.
    suspended: bool,
    /// Handing over: nothing changes.
    frozen: bool,
    #[cfg(windows)]
    guard: Option<rivulet_windows::wfp::Filters>,
    #[cfg(windows)]
    takeover_error: Option<String>,
}

/// The system resolver must be usable before ordinary capture routes go away;
/// no redemption route is installed if either restoration step failed.
fn suspend_system<S>(
    state: &mut S,
    restore_dns: impl FnOnce(&mut S) -> Result<(), String>,
    remove_routes: impl FnOnce(&mut S) -> Result<(), String>,
    redeem: impl FnOnce(&mut S) -> Result<(), String>,
) -> Result<(), String> {
    restore_dns(state)?;
    remove_routes(state)?;
    redeem(state)
}

impl SystemState {
    /// Undoes everything, the routes last but before Rivulet's own sockets
    /// stop avoiding the interface.
    fn clear(&mut self) {
        self.frozen = false;
        if self.dns.take().is_some() {
            crate::network::SYSTEM_SOURCE.restored();
        }
        self.wake_dns = None;
        self.strict = None;
        self.routes = None;
        self.lease = None;
    }
}

impl fmt::Debug for TunResource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TunResource")
            .field("interface", &self.tun.name())
            .finish()
    }
}

impl TunResource {
    fn open(device: &DeviceSettings, env: &TunEnv) -> Result<Arc<Self>, BuildError> {
        let (pool, compact, ios_shape) = (&env.pool, env.compact, env.ios_shape);
        let tun = match env.platform.as_deref() {
            Some(platform) => platform.open(device)?,
            None => {
                let mut config = TunConfig::default();
                config.name = device.name.clone();
                config.mtu = device.mtu;
                config.addresses = device.addresses.clone();
                config.queues = if ios_shape {
                    ios_shape::QUEUES
                } else {
                    stack_count()
                };
                if ios_shape {
                    config.vnet_hdr = false;
                }
                #[cfg(windows)]
                let opened = match env.network.journal() {
                    Ok(journal) => Tun::open_with_journal(&config, journal),
                    Err(_) => Tun::open(&config),
                };
                #[cfg(not(windows))]
                let opened = Tun::open(&config);
                opened.map_err(|e| format!("cannot open the TUN interface: {e}"))?
            }
        };
        let router: Arc<Mutex<Option<Admission>>> = Arc::default();
        if tun.queue_count() == 0 {
            return Err("the TUN interface has no queue".into());
        }
        // A platform descriptor may already contain packets before the engine starts.
        // Leave them in the device until run installs the admitting router.
        let stacks = if tun.is_platform() {
            Vec::new()
        } else {
            tun.queues(pool)
                .into_iter()
                .map(|queue| {
                    spawn_stack(
                        TunPath::device(queue),
                        &router,
                        device,
                        pool,
                        compact,
                        ios_shape,
                    )
                })
                .collect::<Result<Vec<_>, _>>()?
        };
        Ok(Arc::new(Self {
            device: device.clone(),
            tun,
            stacks: Mutex::new(stacks),
            router,
            system: Mutex::default(),
            pool: pool.clone(),
            compact,
            ios_shape,
            takeover: Mutex::default(),
            draining: Mutex::default(),
            dispatch: Mutex::default(),
            applied: Default::default(),
        }))
    }

    /// Takes over an interface another process handed over. The stack
    /// starts when the instance runs, after the old process stopped reading
    /// the device. `None` if the interface has no queue.
    fn adopt(from: &InheritedTun, env: &TunEnv) -> Option<Arc<Self>> {
        from.tun.queue(0, &env.pool)?;
        Some(Arc::new(Self {
            device: from.device.clone(),
            tun: from.tun.clone(),
            stacks: Mutex::new(Vec::new()),
            router: Arc::default(),
            system: Mutex::default(),
            pool: env.pool.clone(),
            compact: env.compact,
            ios_shape: env.ios_shape,
            takeover: Mutex::new(Some(Takeover {
                peer: from.peer.clone(),
                old: from.old.clone(),
                system: None,
            })),
            draining: Mutex::default(),
            dispatch: Mutex::default(),
            applied: Default::default(),
        }))
    }

    /// Recognises Rivulet's own connections on the interface, unless a
    /// platform keeps them off it.
    fn watch_loops(&self, network: &Arc<Network>) {
        if self.tun.is_platform() {
            return;
        }
        let mut state = self.system.lock().unwrap_or_else(PoisonError::into_inner);
        if !state.stopped {
            state.loops.get_or_insert_with(|| network.watch_loops());
        }
    }

    /// Starts a platform or inherited interface once its router is ready.
    fn start_stack(&self) -> Result<(), String> {
        let mut stacks = self.stacks.lock().unwrap_or_else(PoisonError::into_inner);
        if !stacks.is_empty() || self.is_stopped() {
            return Ok(());
        }
        let avoided = self
            .system
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .lease
            .is_some();
        let takeover = self.takeover.lock().unwrap_or_else(PoisonError::into_inner);
        // Otherwise the first connections it admits would come back through it.
        debug_assert!(
            avoided
                || takeover
                    .as_ref()
                    .and_then(|t| t.system.as_ref())
                    .is_none_or(|(tickets, _)| !tickets.lease),
            "Rivulet's own sockets do not avoid the interface handed over yet"
        );
        for queue in self.tun.queues(&self.pool) {
            let path = match takeover.as_ref() {
                Some(old) => TunPath::split(queue, old.peer.clone(), old.old.clone()),
                None => TunPath::device(queue),
            };
            stacks.push(
                spawn_stack(
                    path,
                    &self.router,
                    &self.device,
                    &self.pool,
                    self.compact,
                    self.ios_shape,
                )
                .map_err(|e| e.to_string())?,
            );
        }
        if stacks.is_empty() {
            return Err("the TUN interface has no queue".into());
        }
        Ok(())
    }

    /// Reads and writes the descriptor the platform's interface has now, with
    /// every connection of the stack kept.
    #[cfg(unix)]
    pub(crate) fn follow_platform(&self) -> Result<(), String> {
        let stacks = self.stacks.lock().unwrap_or_else(PoisonError::into_inner);
        for (stack, queue) in stacks.iter().zip(self.tun.queues(&self.pool)) {
            stack
                .replace_queue(TunPath::device(queue))
                .map_err(|e| format!("switch the TUN stack: {e}"))?;
        }
        Ok(())
    }

    /// Hands the interface over: its descriptors, and a socket pair for
    /// the packets of the flows that stay here. The interface keeps working
    /// here until [`TunResource::begin_drain`].
    pub(crate) fn hand_over(&self) -> std::io::Result<TunOffer> {
        let (ticket, fds) = self.tun.hand_over()?;
        let (here, there) = Peer::pair()?;
        *self.draining.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(here));
        Ok(TunOffer {
            device: self.device.clone(),
            ticket,
            fds,
            peer: there,
        })
    }

    /// The new process is ready: stops reading the device (the new process
    /// reads it and passes on the packets of the flows here), freezes the
    /// system changes and describes them. Returns them, with the flows the
    /// new process must pass on: every flow of the stack but the DNS it
    /// answers itself.
    pub(crate) fn begin_drain(
        &self,
    ) -> Result<(SystemTickets, Option<OwnedFd>, Vec<FlowTuple>), String> {
        let tickets = {
            let mut state = self.system.lock().unwrap_or_else(PoisonError::into_inner);
            if state.stopped {
                return Err("the TUN interface was stopped".into());
            }
            state.frozen = true;
            let (strict, table) = match &state.strict {
                Some(strict) => {
                    let (ticket, fd) = strict
                        .ticket()
                        .map_err(|e| format!("describe strict_route: {e}"))?;
                    (Some(ticket), fd)
                }
                None => (None, None),
            };
            let tickets = SystemTickets {
                lease: state.lease.is_some(),
                routes: state.routes.as_ref().map(AutoRoute::ticket),
                strict,
                dns: state.dns.as_ref().map(SystemDns::ticket),
                dns_servers: state.dns_servers.clone(),
            };
            (tickets, table)
        };
        let peer = self
            .draining
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .ok_or("the TUN interface was not handed over")?;
        let flows = {
            let stacks = self.stacks.lock().unwrap_or_else(PoisonError::into_inner);
            if stacks.is_empty() {
                return Err("the TUN stack is not running".into());
            }
            let headroom = self.tun.headroom();
            // With one stack it reads the socket itself; with several, a
            // dispatcher reads it and forwards to each stack's own socket.
            let mut inner = Vec::new();
            for (i, stack) in stacks.iter().enumerate() {
                let queue = self
                    .tun
                    .queue(i, &self.pool)
                    .ok_or("the TUN interface has no queue")?;
                let from = if stacks.len() == 1 {
                    peer.clone()
                } else {
                    let (here, there) =
                        Peer::pair().map_err(|e| format!("pass packets to the TUN stacks: {e}"))?;
                    inner.push(there);
                    Arc::new(here)
                };
                stack
                    .replace_queue(TunPath::drain(queue, from, self.pool.clone(), headroom))
                    .map_err(|e| format!("switch the TUN stack: {e}"))?;
            }
            let mut flows = Vec::new();
            let mut owners = std::collections::HashMap::new();
            for (i, stack) in stacks.iter().enumerate() {
                for flow in stack
                    .flows()
                    .map_err(|e| format!("list the TUN flows: {e}"))?
                {
                    owners.insert(flow, i);
                    flows.push(flow);
                }
            }
            if stacks.len() > 1 {
                let dispatch = crate::tun_path::Dispatch::start(peer, owners, inner)
                    .map_err(|e| format!("pass packets to the TUN stacks: {e}"))?;
                *self.dispatch.lock().unwrap_or_else(PoisonError::into_inner) = Some(dispatch);
            }
            flows
        };
        let (tickets, table) = tickets;
        Ok((tickets, table, self.answered_elsewhere(flows)))
    }

    /// The flows of the stack the new process must pass on, while draining.
    pub(crate) fn drained_flows(&self) -> Vec<FlowTuple> {
        let flows = self
            .stacks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .flat_map(|s| s.flows().unwrap_or_default())
            .collect();
        self.answered_elsewhere(flows)
    }

    /// Without the DNS conversations: the new process answers those itself,
    /// so the old one allocates no FakeIP address after it handed over.
    fn answered_elsewhere(&self, flows: Vec<FlowTuple>) -> Vec<FlowTuple> {
        let hijack = self
            .router
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|r| matches!(r,Admission::Normal(router) if router.dns_hijack));
        flows
            .into_iter()
            .filter(|f| !(hijack && f.destination.port() == 53))
            .collect()
    }

    #[cfg(windows)]
    pub(crate) fn switch_out(&self) -> Result<(), String> {
        use rivulet_windows::{
            adapter,
            wfp::{Filters, Match, Rule},
        };
        let mut state = self.system.lock().unwrap();
        let own = std::env::current_exe().map_err(|e| e.to_string())?;
        let luid = adapter::luid(self.tun.index()).map_err(|e| e.to_string())?;
        // The ALE layer can distinguish the service's own sockets. Recheck
        // existing flows as well as connects during the media disconnect.
        let mut rules = Vec::new();
        for v6 in [false, true] {
            for exception in [
                Match::Program(own.clone()),
                Match::Loopback,
                Match::Interface(luid),
            ] {
                rules.push(Rule {
                    allow: true,
                    v6,
                    of: vec![exception],
                });
            }
        }
        let mut nets = state
            .routes
            .as_ref()
            .map(AutoRoute::routes)
            .unwrap_or_default();
        nets.extend(self.device.addresses.iter().map(ipnet::IpNet::trunc));
        for net in nets {
            rules.push(Rule {
                allow: false,
                v6: net.addr().is_ipv6(),
                of: vec![Match::Remote(net.network(), net.prefix_len())],
            });
        }
        let mut guard = Filters::new("Rivulet Wintun handover").map_err(|e| e.to_string())?;
        guard.set(&rules).map_err(|e| e.to_string())?;
        state.guard = Some(guard);
        self.tun.pause_session().map_err(|e| e.to_string())
    }

    #[cfg(windows)]
    pub(crate) fn switch_in(&self) -> Result<(), String> {
        let takeover = self.takeover.lock().unwrap();
        let Some(old) = takeover.as_ref() else {
            return Ok(());
        };
        self.tun.start_session().map_err(|e| e.to_string())?;
        let queue = self.tun.queue(0, &self.pool).ok_or("no Wintun queue")?;
        let path = TunPath::split(queue, old.peer.clone(), old.old.clone());
        self.stacks
            .lock()
            .unwrap()
            .first()
            .ok_or("no Wintun stack")?
            .replace_queue(path)
            .map_err(|e| e.to_string())?;
        let writer = self.tun.queue(0, &self.pool).ok_or("no Wintun writer")?;
        self.dispatch
            .lock()
            .unwrap()
            .as_mut()
            .ok_or("no reply thread")?
            .activate(writer)?;
        drop(takeover);
        self.wait_for_routes()
    }

    #[cfg(windows)]
    fn wait_for_routes(&self) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(3);
        let routes = self
            .system
            .lock()
            .unwrap()
            .routes
            .as_ref()
            .map(AutoRoute::routes)
            .unwrap_or_default();
        loop {
            if self
                .device
                .addresses
                .iter()
                .all(|a| rivulet_windows::adapter::preferred(self.tun.index(), a.addr()))
                && rivulet_tun::present_routes(&self.tun, &routes)
                    .is_ok_and(|r| r.len() == routes.len())
            {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err("the Wintun addresses or routes did not recover".into());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[cfg(windows)]
    pub(crate) fn prepare_session(&self) -> Result<(), String> {
        if let Some(e) = self.system.lock().unwrap().takeover_error.clone() {
            return Err(e);
        }
        let takeover = self.takeover.lock().unwrap();
        let old = takeover.as_ref().ok_or("no inherited Wintun adapter")?;
        // Allocate the thread and wait handles while the old session is
        // still active. Its packets queue on the peer until switch_in.
        *self.dispatch.lock().unwrap() = Some(
            crate::tun_path::Dispatch::replies(
                old.peer.clone(),
                self.tun.headroom(),
                self.pool.clone(),
            )
            .map_err(|e| e.to_string())?,
        );
        Ok(())
    }

    #[cfg(windows)]
    pub(crate) fn end_replies(&self) {
        self.dispatch.lock().unwrap().take();
    }

    /// The handover failed after [`TunResource::begin_drain`]: reads the
    /// device again, and the system changes may change again.
    pub(crate) fn resume(&self) {
        drop(
            self.dispatch
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
        );
        #[cfg(windows)]
        {
            let deadline = Instant::now() + Duration::from_secs(5);
            while let Err(e) = self.tun.start_session() {
                if Instant::now() >= deadline {
                    eprintln!("cannot recover Wintun session: {e}");
                    std::process::exit(1);
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        let stacks = self.stacks.lock().unwrap_or_else(PoisonError::into_inner);
        for (i, stack) in stacks.iter().enumerate() {
            if let Some(queue) = self.tun.queue(i, &self.pool) {
                let _ = stack.replace_queue(TunPath::device(queue));
            }
        }
        #[cfg(windows)]
        {
            drop(stacks);
            if let Some(routes) = self.system.lock().unwrap().routes.as_mut() {
                let _ = routes.reinstate();
            }
            if let Err(e) = self.wait_for_routes() {
                eprintln!("cannot recover Wintun routes: {e}");
                std::process::exit(1);
            }
            self.system.lock().unwrap().guard = None;
        }
        self.system
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .frozen = false;
    }

    /// Ends the quiet periods of flows the engine refused, in every stack:
    /// after a reload a changed rule applies to their next packet.
    pub(crate) fn forget_refused(&self) {
        for stack in self
            .stacks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
        {
            stack.forget_refused();
        }
    }

    /// The new process adopted the system changes: lets go of them without
    /// undoing them. Rivulet's own sockets keep avoiding the interface. The
    /// returned hold keeps the old DNS setting until dropped (macOS).
    pub(crate) fn disarm(&self) -> Option<DnsHold> {
        let mut state = self.system.lock().unwrap_or_else(PoisonError::into_inner);
        #[cfg(windows)]
        {
            state.guard = None;
            self.tun.release_adapter();
        }
        if let Some(routes) = state.routes.take() {
            routes.disarm();
        }
        if let Some(strict) = state.strict.take() {
            strict.disarm();
        }
        state.wake_dns = None;
        state.dns.take().map(SystemDns::disarm)
    }

    /// Whether an instance brought the system changes to its settings since
    /// it started running on this interface.
    pub(crate) fn is_applied(&self) -> bool {
        self.applied.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The old process stopped: these are the system changes to adopt when
    /// the instance runs, with the descriptor that owns the strict routing settings.
    /// Rivulet's own sockets avoid the interface from here on, before any
    /// inbound admits a connection: its routes are there already.
    pub(crate) fn take_over(
        &self,
        tickets: SystemTickets,
        table: Option<OwnedFd>,
        network: &Arc<Network>,
    ) -> Result<(), String> {
        if tickets.lease {
            let mut state = self.system.lock().unwrap_or_else(PoisonError::into_inner);
            state.lease = Some(network.acquire(self.tun.index())?);
        }
        if let Some(takeover) = self
            .takeover
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
        {
            takeover.system = Some((tickets, table));
        }
        Ok(())
    }

    /// Adopts the system changes handed over, if any are waiting.
    fn adopt_system(&self, state: &mut SystemState, network: &Arc<Network>) -> Result<(), String> {
        let Some((tickets, table)) = self
            .takeover
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_mut()
            .and_then(|t| t.system.take())
        else {
            return Ok(());
        };
        let name = self.tun.name();
        if let Some(ticket) = &tickets.routes {
            state.routes = Some(
                AutoRoute::adopt(&self.tun, ticket)
                    .map_err(|e| format!("routes through {name}: {e}"))?,
            );
        }
        if let Some(ticket) = &tickets.strict {
            state.strict = Some(
                StrictRoute::adopt(&self.tun, ticket, table, network.journal()?)
                    .map_err(|e| format!("strict_route: {e}"))?,
            );
        }
        if let Some(ticket) = &tickets.dns {
            state.dns = Some(
                SystemDns::adopt(&self.tun, &tickets.dns_servers, network.journal()?, ticket)
                    .map_err(|e| format!("system DNS: {e}"))?,
            );
            state.dns_servers = tickets.dns_servers.clone();
        }
        Ok(())
    }

    /// Whether traffic is routed into the interface.
    pub(crate) fn routes_installed(&self) -> bool {
        self.system
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .routes
            .is_some()
    }

    fn is_stopped(&self) -> bool {
        self.system
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .stopped
    }

    /// Brings routes, `strict_route` and system DNS to `settings`, changing
    /// only what differs. The platform's interface needs nothing: the
    /// platform declared them to the system ([`crate::tun_plan`]).
    fn apply(&self, settings: &TunSettings, network: &Arc<Network>) -> Result<(), String> {
        let mut state = self.system.lock().unwrap_or_else(PoisonError::into_inner);
        if state.stopped {
            return Err("the TUN interface was stopped".into());
        }
        if state.suspended || self.tun.is_platform() {
            return Ok(());
        }
        if state.frozen {
            return Err("the TUN interface is being handed over to a new process".into());
        }
        self.adopt_system(&mut state, network)?;
        let name = self.tun.name();
        match &settings.block {
            // Before the routes, so that there is no moment without either.
            Some(captured) => network
                .blocker
                .hold(name, captured)
                .map_err(|e| format!("block_when_down: {e}"))?,
            None => {
                // The status says what went wrong.
                let _ = network.blocker.release();
            }
        }
        // There the rules are routes: those into the interface win by being
        // more specific, and the rules cover the families it lacks.
        let refused_by_routes = cfg!(target_os = "macos") && settings.block.is_some();
        if settings.auto_route {
            // Rivulet's own sockets avoid the interface before routes lead
            // everything into it.
            if state.lease.is_none() {
                state.lease = Some(network.acquire(self.tun.index())?);
            }
            match &mut state.routes {
                Some(routes) => routes
                    .update(&settings.routes)
                    .map_err(|e| format!("routes through {name}: {e}"))?,
                None => {
                    state.routes = Some(
                        AutoRoute::install(&self.tun, &settings.routes)
                            .map_err(|e| format!("routes through {name}: {e}"))?,
                    )
                }
            }
        }
        if settings.strict_route {
            let mut config = StrictRouteConfig::new(if refused_by_routes {
                Families::BOTH
            } else {
                settings.families()
            });
            config.bypass_mark = Some(BYPASS_MARK);
            let journal = network.journal()?;
            match &mut state.strict {
                Some(strict) => strict
                    .update(&self.tun, &config)
                    .map_err(|e| format!("strict_route: {e}"))?,
                None => {
                    state.strict = Some(
                        StrictRoute::install(&self.tun, &config, journal)
                            .map_err(|e| format!("strict_route: {e}"))?,
                    )
                }
            }
        } else if let Some(strict) = state.strict.take() {
            strict
                .remove()
                .map_err(|e| format!("remove strict_route: {e}"))?;
        }
        if refused_by_routes {
            // What the routes and `strict_route` before had in the way.
            network
                .blocker
                .refresh()
                .map_err(|e| format!("block_when_down: {e}"))?;
        }
        if settings.system_dns {
            let unchanged = state.dns_servers == settings.dns_servers;
            match &mut state.dns {
                // An adopted macOS setting is a new key already.
                Some(_) if unchanged => {}
                Some(dns) => {
                    dns.update(&settings.dns_servers)
                        .map_err(|e| format!("system DNS: {e}"))?;
                    state.wake_dns = None;
                    state.dns_servers = settings.dns_servers.clone();
                }
                None => {
                    let journal = network.journal()?;
                    crate::network::SYSTEM_SOURCE.replacing(settings.dns_servers.clone());
                    match SystemDns::set(&self.tun, &settings.dns_servers, journal) {
                        Ok(dns) => {
                            state.dns = Some(dns);
                            state.wake_dns = None;
                            state.dns_servers = settings.dns_servers.clone();
                        }
                        Err(e) => {
                            crate::network::SYSTEM_SOURCE.restored();
                            return Err(format!("system DNS: {e}"));
                        }
                    }
                }
            }
        } else {
            state.wake_dns = None;
            state.dns = None;
            crate::network::SYSTEM_SOURCE.restored();
        }
        if !settings.auto_route {
            state.routes = None;
            state.lease = None;
        }
        Ok(())
    }

    pub(crate) fn capture_apply(
        &self,
        settings: &TunSettings,
        network: &Arc<Network>,
    ) -> Result<(), String> {
        self.system
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .suspended = false;
        self.apply(settings, network)?;
        // Turning capture on again also puts back routes removed from outside.
        if let Some(routes) = &mut self
            .system
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .routes
            && !self.tun.is_platform()
        {
            routes
                .reinstate()
                .map_err(|e| format!("routes through {}: {e}", self.tun.name()))?;
        }
        let mut router = self.router.lock().unwrap();
        if let Some(Admission::Redeem(_, normal)) = router.as_ref() {
            *router = normal.clone().map(Admission::Normal);
        }
        Ok(())
    }

    pub(crate) fn capture_suspend(
        &self,
        restore: &mut Option<TunSettings>,
        prefixes: &[ipnet::IpNet],
    ) -> Result<(), String> {
        let mut state = self.system.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(before) = restore {
            // Restore the live route state if the rest of capture.set fails.
            // A route already removed externally must stay gone.
            if let Some(routes) = &state.routes {
                let present = rivulet_tun::present_routes(&self.tun, &routes.routes())
                    .map_err(|e| format!("read current TUN routes: {e}"))?;
                before.routes = RouteSet::listed(present);
            }
            before.auto_route = state.routes.is_some();
            before.system_dns = state.dns.is_some();
            before.strict_route = state.strict.is_some();
        }
        state.suspended = true;
        suspend_system(
            &mut *state,
            |state| {
                if let Some(dns) = state.dns.take() {
                    state.wake_dns = None;
                    let reverted = dns.revert();
                    crate::network::SYSTEM_SOURCE.restored();
                    reverted.map_err(|e| format!("restore system DNS: {e}"))?;
                }
                Ok(())
            },
            |state| {
                if let Some(strict) = state.strict.take() {
                    strict
                        .remove()
                        .map_err(|e| format!("remove strict_route: {e}"))?;
                }
                if let Some(routes) = &mut state.routes {
                    routes
                        .update(&RouteSet::empty())
                        .map_err(|e| format!("remove TUN routes: {e}"))?;
                }
                state.clear();
                Ok(())
            },
            |state| self.update_redemption_routes(state, prefixes),
        )
    }

    pub(crate) fn redemption_routes(&self, prefixes: &[ipnet::IpNet]) -> Result<(), String> {
        self.update_redemption_routes(&mut self.system.lock().unwrap(), prefixes)
    }

    fn update_redemption_routes(
        &self,
        state: &mut SystemState,
        prefixes: &[ipnet::IpNet],
    ) -> Result<(), String> {
        let families = Families::of(&self.device.addresses);
        let allowed: Vec<_> = prefixes
            .iter()
            .copied()
            .filter(|n| match n {
                ipnet::IpNet::V4(_) => families.ipv4,
                ipnet::IpNet::V6(_) => families.ipv6,
            })
            .collect();
        if let Some(routes) = &mut state.routes {
            return routes
                .update(&RouteSet::from_nets(&allowed))
                .map_err(|e| format!("update FakeIP redemption routes: {e}"));
        }
        if !allowed.is_empty() {
            state.routes = Some(
                AutoRoute::install(&self.tun, &RouteSet::from_nets(&allowed))
                    .map_err(|e| format!("install FakeIP redemption routes: {e}"))?,
            );
        }
        Ok(())
    }

    pub(crate) fn redeem(&self, window: Arc<redemption::Redemption>) {
        let mut router = self.router.lock().unwrap();
        let normal = match router.take() {
            Some(Admission::Normal(normal)) => Some(normal),
            Some(Admission::Redeem(_, normal)) => normal,
            None => None,
        };
        *router = Some(Admission::Redeem(window, normal));
        drop(router);
        self.forget_refused();
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn verify_dns_after_wake(&self) -> Option<Reason> {
        let mut state = self.system.lock().unwrap_or_else(PoisonError::into_inner);
        if state.stopped || state.frozen || state.suspended {
            return None;
        }
        let servers = state.dns_servers.clone();
        let result = state
            .dns
            .as_mut()?
            .after_wake(&servers)
            .unwrap_or_else(|e| Reason::capture_dns_wake_unverified(e.to_string()));
        state.wake_dns = Some(result.clone());
        Some(result)
    }

    pub(crate) fn capture_status(
        &self,
        settings: &TunSettings,
    ) -> rivulet_control::types::CaptureTunStatus {
        use rivulet_control::types::CaptureTunStatus;

        let mut status = CaptureTunStatus {
            wake_dns: {
                let state = self.system.lock().unwrap_or_else(PoisonError::into_inner);
                state.dns.as_ref().and(state.wake_dns.clone())
            },
            interface: self.tun.name().into(),
            interface_present: None,
            routes_present: None,
            routes_missing: None,
            reason: None,
            details: None,
        };
        if self.tun.is_platform() {
            status.reason =
                Some("the platform owns the VPN routes and does not report them".into());
            status.details = Some(Reason::capture_routes_unreported());
            return status;
        }
        status.interface_present =
            Some(rivulet_tun::interface_index(self.tun.name()) == Some(self.tun.index()));
        let wanted = if settings.auto_route {
            settings.routes.nets()
        } else {
            &[]
        };
        match rivulet_tun::present_routes(&self.tun, wanted) {
            Ok(present) => {
                status.routes_missing = Some(
                    wanted
                        .iter()
                        .filter(|net| !present.contains(net))
                        .map(ToString::to_string)
                        .collect(),
                );
                status.routes_present = Some(present.iter().map(ToString::to_string).collect());
            }
            Err(error) => {
                status.reason = Some(format!("cannot read TUN routes: {error}"));
                status.details = Some(Reason::capture_routes_read_failed(status.interface.clone()));
            }
        }
        status
    }

    fn clear_system(&self) {
        self.system
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    pub(crate) fn shutdown(&self) {
        {
            let mut state = self.system.lock().unwrap_or_else(PoisonError::into_inner);
            state.stopped = true;
            state.clear();
        }
        *self.router.lock().unwrap_or_else(PoisonError::into_inner) = None;
        drop(
            self.dispatch
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
        );
        let stacks =
            std::mem::take(&mut *self.stacks.lock().unwrap_or_else(PoisonError::into_inner));
        drop(stacks);
        self.system
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .loops = None;
    }
}

/// Stacks, and queues, of a TUN interface Rivulet opens: on Linux with at
/// least 16 CPUs this process may use, one per 4 of them, at most 4 (the
/// kernel keeps each flow on one queue, so the stacks share nothing). Below
/// that one: on 8 CPUs a second stack gained no throughput and cost 42-62%
/// more CPU per byte for many busy connections; 16 itself is unmeasured.
/// Elsewhere the interface has one descriptor, so one stack.
fn stack_count() -> usize {
    let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
    if cfg!(target_os = "linux") {
        stacks_for(cpus)
    } else {
        1
    }
}

/// [`stack_count`] for `cpus` CPUs on Linux.
fn stacks_for(cpus: usize) -> usize {
    if cpus < 16 { 1 } else { (cpus / 4).min(4) }
}

/// The broadcast addresses of the subnets of `addresses`. Subnets of one or
/// two addresses have none (RFC 3021).
fn broadcasts(addresses: &[ipnet::IpNet]) -> Vec<Ipv4Addr> {
    addresses
        .iter()
        .filter_map(|net| match net {
            ipnet::IpNet::V4(net) if net.prefix_len() < 31 => Some(net.broadcast()),
            _ => None,
        })
        .collect()
}

/// Starts a stack on `path`, admitting through whatever router `router`
/// holds at the time; `compact` selects the compact memory profile.
fn spawn_stack(
    path: TunPath,
    router: &Arc<Mutex<Option<Admission>>>,
    device: &DeviceSettings,
    pool: &BufPool,
    compact: bool,
    ios_shape: bool,
) -> Result<Stack<TunPath>, BuildError> {
    let handle = Handle::try_current().map_err(|_| "the TUN inbound needs a Tokio runtime")?;
    let slot = router.clone();
    Stack::spawn(
        path,
        move |offer: Offer| {
            let router = slot.lock().unwrap_or_else(PoisonError::into_inner).clone();
            // Without a router the offer is dropped, which refuses it.
            match router {
                Some(Admission::Normal(router)) => {
                    handle.spawn(router.admit(offer));
                }
                Some(Admission::Redeem(window, _)) => {
                    handle.spawn(window.admit(offer));
                }
                None => {}
            }
        },
        {
            let config = StackConfig::default()
                .with_pool(pool.clone())
                .with_broadcasts(broadcasts(&device.addresses));
            let config = if ios_shape {
                config.with_idle_spin(ios_shape::IDLE_SPIN)
            } else {
                config
            };
            if compact {
                config.with_compact_memory()
            } else {
                config
            }
        },
    )
    .map_err(|e| format!("cannot start the network stack: {e}").into())
}

impl Drop for TunResource {
    fn drop(&mut self) {
        self.system
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

/// Where the stack's offers go: the running instance's sink, or the DNS.
#[derive(Clone)]
enum Admission {
    Normal(Arc<Router>),
    Redeem(Arc<redemption::Redemption>, Option<Arc<Router>>),
}

struct Router {
    tag: Tag,
    sink: Arc<dyn FlowSink>,
    dns_hijack: bool,
    /// The interface's own addresses with their subnets.
    subnets: Vec<ipnet::IpNet>,
    /// The addresses the system resolver is pointed at (`system_dns`).
    dns_servers: Vec<IpAddr>,
    network: Arc<Network>,
    handler: Arc<dyn QueryHandler>,
    pool: BufPool,
    warn: Arc<dyn Fn(rivulet_control::Event) + Send + Sync>,
    last_loop_warning: Mutex<Option<Instant>>,
}

/// Whether a flow from `source` is a connection of Rivulet's own: the port of
/// one of its sockets, and an address of this machine. Another device behind
/// this one may use the same port.
fn came_back(protocol: OwnProtocol, source: SocketAddr) -> bool {
    is_own(protocol, source) && rivulet_transport::is_local_address(source.ip())
}

impl Router {
    async fn admit(self: Arc<Self>, offer: Offer) {
        match offer {
            Offer::Tcp(offer) => {
                let (source, destination) = (offer.source(), offer.destination());
                if came_back(OwnProtocol::Tcp, source) {
                    self.loop_detected("TCP", source, destination);
                    let reason = FlowError::new(FlowErrorKind::Dropped, "routing loop");
                    return Box::new(offer).reject(reason).await;
                }
                if self.dns_hijack && destination.port() == 53 {
                    return self.serve_tcp_dns(offer).await;
                }
                if self.nobody_at(destination.ip()) {
                    // Also DNS over TLS to the interface's DNS address: a
                    // reset makes the system (Android's Private DNS) fall
                    // back to plain DNS at once instead of after its timeout.
                    return Box::new(offer).reject(no_such_host()).await;
                }
                let ctx = FlowContext::new(
                    FlowNetwork::Tcp,
                    self.tag.clone(),
                    source,
                    Target::Socket(destination),
                    Generation::default(),
                );
                self.sink.accept_stream(ctx, Box::new(offer));
            }
            Offer::Echo(offer) => {
                // The identifier stands in for the port.
                let source = SocketAddr::new(offer.source(), offer.ident());
                let destination = SocketAddr::new(offer.destination(), 0);
                if came_back(OwnProtocol::Icmp, source) {
                    self.loop_detected("ICMP", source, destination);
                    let reason = FlowError::new(FlowErrorKind::Dropped, "routing loop");
                    return Box::new(offer).reject(reason).await;
                }
                if self.nobody_at(destination.ip()) {
                    return Box::new(offer).reject(no_such_host()).await;
                }
                let ctx = FlowContext::new(
                    FlowNetwork::Icmp,
                    self.tag.clone(),
                    source,
                    Target::Socket(destination),
                    Generation::default(),
                );
                self.sink.accept_datagrams(ctx, Box::new(offer));
            }
            Offer::Ip(offer) => {
                if self.nobody_at(offer.destination()) {
                    return Box::new(offer).reject(no_such_host()).await;
                }
                // No ports: the protocol is in the network.
                let ctx = FlowContext::new(
                    FlowNetwork::Ip(offer.protocol()),
                    self.tag.clone(),
                    SocketAddr::new(offer.source(), 0),
                    Target::Socket(SocketAddr::new(offer.destination(), 0)),
                    Generation::default(),
                );
                self.sink.accept_datagrams(ctx, Box::new(offer));
            }
            Offer::Udp(offer) => {
                let (source, destination) = (offer.source(), offer.destination());
                if came_back(OwnProtocol::Udp, source) {
                    self.loop_detected("UDP", source, destination);
                    let reason = FlowError::new(FlowErrorKind::Dropped, "routing loop");
                    return Box::new(offer).reject(reason).await;
                }
                if self.dns_hijack && destination.port() == 53 {
                    return self.serve_udp_dns(offer).await;
                }
                if self.nobody_at(destination.ip()) {
                    return Box::new(offer).reject(no_such_host()).await;
                }
                let ctx = FlowContext::new(
                    FlowNetwork::Udp,
                    self.tag.clone(),
                    source,
                    Target::Socket(destination),
                    Generation::default(),
                );
                self.sink.accept_datagrams(ctx, Box::new(offer));
            }
        }
    }

    /// See [`nobody_at`].
    fn nobody_at(&self, ip: IpAddr) -> bool {
        let fake =
            |ip| self.network.fakeip.contains(ip) || self.network.destination_pool.contains(ip);
        nobody_at(&self.subnets, &self.dns_servers, fake, ip)
    }

    /// One of Rivulet's own connections came back through the interface:
    /// routes and socket binding disagree. Dropped, and reported now and
    /// then.
    fn loop_detected(&self, network: &str, source: SocketAddr, destination: SocketAddr) {
        let mut last = self
            .last_loop_warning
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if last.is_some_and(|t| t.elapsed() < LOOP_WARNING_INTERVAL) {
            return;
        }
        *last = Some(Instant::now());
        (self.warn)(rivulet_control::Event::SystemProblem(
            rivulet_control::SystemProblem::RoutingLoop {
                inbound: self.tag.to_string(),
                network: network.into(),
                source: source.to_string(),
                destination: destination.to_string(),
            },
        ));
    }

    fn client(&self, source: SocketAddr, network: FlowNetwork) -> ClientInfo {
        ClientInfo {
            inbound: Some(self.tag.clone()),
            source,
            network,
            mode: None,
        }
    }

    async fn serve_udp_dns(&self, offer: UdpOffer) {
        let client = self.client(offer.source(), FlowNetwork::Udp);
        if let Ok(session) = Box::new(offer).accept(AcceptReply::new()).await {
            answer_udp_dns(session, self.handler.clone(), client, &self.pool).await;
        }
    }

    /// Answers the queries of one TCP connection to port 53, in order.
    async fn serve_tcp_dns(&self, offer: TcpOffer) {
        let client = self.client(offer.source(), FlowNetwork::Tcp);
        let Ok(Duplex { mut recv, mut send }) = Box::new(offer).accept(AcceptReply::new()).await
        else {
            return;
        };
        let mut pending: Vec<u8> = Vec::new();
        loop {
            while pending.len() >= 2 {
                let len = usize::from(u16::from_be_bytes([pending[0], pending[1]]));
                if pending.len() < 2 + len {
                    break;
                }
                let request: Vec<u8> = pending.drain(..2 + len).skip(2).collect();
                let Some(bytes) = answer_bytes(&*self.handler, &request, &client, false).await
                else {
                    continue;
                };
                let Ok(len) = u16::try_from(bytes.len()) else {
                    continue;
                };
                let mut frame =
                    self.pool
                        .allocate(send.headroom(), 2 + bytes.len(), send.tailroom());
                frame.append(&len.to_be_bytes());
                frame.append(&bytes);
                if send_stream(send.as_mut(), frame).await.is_err() {
                    return;
                }
            }
            match timeout(DNS_IDLE, poll_fn(|cx| recv.as_mut().poll_recv(cx))).await {
                Ok(Ok(Some(buf))) => pending.extend_from_slice(buf.as_slice()),
                _ => break,
            }
        }
        let _ = poll_fn(|cx| send.as_mut().poll_close(cx)).await;
    }
}

/// Answers the queries of one UDP conversation with port 53, concurrently and
/// in completion order, until all are answered and no more come.
async fn answer_udp_dns(
    session: DatagramSession,
    handler: Arc<dyn QueryHandler>,
    client: ClientInfo,
    pool: &BufPool,
) {
    let DatagramSession { mut recv, mut send } = session;
    let client = Arc::new(client);
    let mut answers = JoinSet::new();
    loop {
        tokio::select! {
            Some(answer) = answers.join_next() => {
                let Ok(Some((peer, bytes))) = answer else { continue };
                let bytes: Vec<u8> = bytes;
                let mut payload = pool.allocate(send.headroom(), bytes.len(), send.tailroom());
                payload.append(&bytes);
                if send_datagram(send.as_mut(), Datagram { peer, payload }).await.is_err() {
                    return;
                }
            }
            received = poll_fn(|cx| recv.as_mut().poll_recv(cx)), if answers.len() < UDP_DNS_QUERIES => {
                let Ok(Some(Datagram { peer, payload })) = received else { return };
                let (handler, client) = (handler.clone(), client.clone());
                answers.spawn(async move {
                    let bytes = answer_bytes(&*handler, payload.as_slice(), &client, true).await?;
                    Some((peer, bytes))
                });
            }
            () = tokio::time::sleep(UDP_DNS_IDLE), if answers.is_empty() => return,
        }
    }
}

/// Whether what `event` announces may route a flow differently than before.
/// The TUN stacks answer what was refused without asking again for a while,
/// which must not outlast the reason for it.
pub(crate) fn reroutes(event: &rivulet_control::Event) -> bool {
    use rivulet_control::Event;
    matches!(
        event,
        Event::ConfigApplied(_)
            | Event::RuleSetUpdated(_)
            | Event::ModeChanged(_)
            | Event::SelectorChanged(_)
            | Event::GroupSwitched(_)
            | Event::ObservationAdded(_)
            | Event::ObservationCleared(_)
            | Event::RoutesChanged(_)
            | Event::NetworkChanged(_)
            | Event::SystemResumed(_)
    )
}

/// Whether `ip` is an address of the interface's own subnets, where nobody is
/// but Rivulet's DNS (and names, if it was handed out as a `fake` address): a
/// dial would lead back into the interface, or out of a network that does not
/// have it. What is sent to the interface's own address reaches it on macOS
/// only; elsewhere the system answers itself. The DNS address (`dns_servers`)
/// answers nothing else even among fake ones.
fn nobody_at(
    subnets: &[ipnet::IpNet],
    dns_servers: &[IpAddr],
    fake: impl Fn(IpAddr) -> bool,
    ip: IpAddr,
) -> bool {
    let ip = ip.to_canonical();
    dns_servers.contains(&ip) || (subnets.iter().any(|net| net.contains(&ip)) && !fake(ip))
}

fn no_such_host() -> FlowError {
    FlowError::new(
        FlowErrorKind::Refused,
        "nobody at this address of the TUN interface's subnet",
    )
}

async fn send_datagram(
    mut send: Pin<&mut (dyn SendDatagrams + 'static)>,
    datagram: Datagram,
) -> std::io::Result<()> {
    poll_fn(|cx| send.as_mut().poll_ready(cx)).await?;
    send.as_mut().start_send(datagram)?;
    poll_fn(|cx| send.as_mut().poll_flush(cx)).await
}

/// Sends one chunk on a stream and flushes it.
pub(crate) async fn send_stream(
    mut send: Pin<&mut (dyn SendStream + 'static)>,
    buf: Buf,
) -> std::io::Result<()> {
    poll_fn(|cx| send.as_mut().poll_ready(cx)).await?;
    send.as_mut().start_send(buf)?;
    poll_fn(|cx| send.as_mut().poll_flush(cx)).await
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_subnets_with_room_have_a_broadcast_address() {
        let nets = ["172.19.0.1/30", "10.0.0.1/31", "10.0.0.9/32", "fd00::1/126"];
        assert_eq!(
            super::broadcasts(&nets.map(|n| n.parse().unwrap())),
            [std::net::Ipv4Addr::new(172, 19, 0, 3)]
        );
    }

    #[test]
    fn desktop_restores_dns_and_routes_before_redemption() {
        for failed in [None, Some("dns"), Some("routes")] {
            let mut calls = Vec::new();
            let step = |calls: &mut Vec<&'static str>, name: &'static str| {
                calls.push(name);
                if Some(name) == failed {
                    Err(name.into())
                } else {
                    Ok(())
                }
            };
            let result = super::suspend_system(
                &mut calls,
                |s| step(s, "dns"),
                |s| step(s, "routes"),
                |s| step(s, "redeem"),
            );
            assert_eq!(result.is_ok(), failed.is_none());
            assert_eq!(
                calls,
                match failed {
                    Some("dns") => vec!["dns"],
                    Some(_) => vec!["dns", "routes"],
                    None => vec!["dns", "routes", "redeem"],
                }
            );
        }
    }

    #[test]
    fn stacks_follow_the_cpus() {
        let counts: Vec<_> = [1, 4, 8, 12, 15, 16, 20, 64].map(super::stacks_for).into();
        assert_eq!(counts, [1, 1, 1, 1, 1, 4, 4, 4]);
    }

    use super::*;
    use serde_json::json;
    use tokio::sync::mpsc;

    fn messages(value: serde_json::Value) -> Vec<String> {
        match parse(&value) {
            Ok(_) => Vec::new(),
            Err(errors) => errors
                .into_iter()
                .map(|e| format!("{}: {}", e.path, e.message))
                .collect(),
        }
    }

    #[test]
    fn defaults() {
        let s = parse(&json!({ "address": ["172.19.0.1/30", "fdfe:dcba:9876::1/126"] })).unwrap();
        assert_eq!(s.device.mtu, DEFAULT_MTU);
        assert!(s.auto_route && s.dns_hijack && s.system_dns && !s.strict_route);
        assert_eq!(
            s.dns_servers,
            [
                IpAddr::from([172, 19, 0, 2]),
                "fdfe:dcba:9876::2".parse::<IpAddr>().unwrap()
            ]
        );
        assert_eq!(s.routes.nets().len(), 4);
    }

    #[test]
    fn route_families_must_match_the_addresses() {
        let errors = messages(json!({
            "address": ["172.19.0.1/30"],
            "auto_route": true,
            "route_address": ["10.0.0.0/8", "2001:db8::/32"],
            "route_exclude_address": ["fd00::/8"],
        }));
        assert_eq!(
            errors,
            [
                "/route_address/1: the TUN interface has no address of this family",
                "/route_exclude_address/0: the TUN interface has no address of this family",
            ]
        );
        let s = parse(&json!({
            "address": ["172.19.0.1/30"],
            "auto_route": true,
            "route_address": ["10.0.0.0/8"],
            "route_exclude_address": ["10.1.0.0/16"],
        }))
        .unwrap();
        assert!(
            s.routes
                .nets()
                .iter()
                .all(|n| n.to_string().starts_with("10."))
        );
    }

    #[test]
    fn a_block_covers_what_would_go_into_the_interface() {
        let block = |extra: serde_json::Value| {
            let mut value = json!({
                "address": ["172.19.0.1/30"],
                "auto_route": true,
                "block_when_down": true,
            });
            value
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            let nets = parse(&value).unwrap().block.unwrap();
            nets.nets().iter().map(ToString::to_string).collect()
        };
        let both: Vec<String> = block(json!({}));
        assert_eq!(both, ["0.0.0.0/1", "128.0.0.0/1", "::/1", "8000::/1"]);
        // Part of it only: the rest goes out directly by choice.
        let part: Vec<String> = block(json!({"route_address": ["198.51.100.0/24"]}));
        assert_eq!(part, ["198.51.100.0/24"]);
        let without: Vec<String> = block(json!({"route_exclude_address": ["0.0.0.0/1"]}));
        assert_eq!(without, ["128.0.0.0/1", "::/1", "8000::/1"]);
        assert!(
            !parse(&json!({"auto_route": true}))
                .unwrap()
                .blocks_when_down()
        );
        let errors = messages(json!({"auto_route": false, "block_when_down": true}));
        assert_eq!(errors, ["/block_when_down: needs auto_route"]);
    }

    #[test]
    fn invalid_combinations() {
        let errors = messages(json!({ "address": [], "auto_route": false, "strict_route": true }));
        assert!(
            errors.iter().any(|e| e.starts_with("/address")),
            "{errors:?}"
        );
        assert!(
            errors.iter().any(|e| e.contains("needs auto_route")),
            "{errors:?}"
        );
        let errors = messages(json!({
            "address": ["172.19.0.1/32"],
            "auto_route": true,
        }));
        assert!(
            errors[0].starts_with("/address/0: system_dns"),
            "{errors:?}"
        );
        let errors = messages(json!({
            "address": ["172.19.0.1/30"],
            "system_dns": true,
            "dns_hijack": false,
        }));
        assert!(errors[0].starts_with("/system_dns"), "{errors:?}");
        let errors = messages(json!({ "address": ["172.19.0.1"], "bogus": 1 }));
        assert!(!errors.is_empty());
        // Android takes one list of apps or the other.
        let errors = messages(json!({
            "address": ["172.19.0.1/30"],
            "include_package": ["com.example.a"],
            "exclude_package": ["com.example.b", ""],
        }));
        assert_eq!(
            errors,
            [
                "/exclude_package: cannot be used together with include_package",
                "/exclude_package/1: expected a package name"
            ]
        );
    }

    #[test]
    fn plans_follow_the_settings() {
        let tag = Tag::new("tun-in").unwrap();
        let settings = parse(&json!({
            "address": ["172.19.0.1/30", "fdfe:dcba:9876::1/126"],
            "mtu": 1500,
            "auto_route": true,
            "route_exclude_address": ["10.0.0.0/8"],
            "strict_route": true,
            "include_package": ["com.example.a"],
        }))
        .unwrap();
        let plan = plan(&tag, &settings);
        assert_eq!(plan.tag, "tun-in");
        assert_eq!(plan.mtu, 1500);
        assert_eq!(plan.addresses.len(), 2);
        assert!(plan.routes.iter().any(|r| r.to_string() == "::/1"));
        assert!(!plan.routes.iter().any(|r| r.to_string() == "0.0.0.0/1"));
        assert_eq!(
            plan.dns_servers,
            [
                "172.19.0.2".parse::<IpAddr>().unwrap(),
                "fdfe:dcba:9876::2".parse().unwrap()
            ]
        );
        assert_eq!(plan.include_package, ["com.example.a"]);
        // Without auto_route nothing is routed and system DNS defaults off.
        let settings =
            parse(&json!({ "address": ["172.19.0.1/30"], "auto_route": false })).unwrap();
        let plan = crate::tun::plan(&tag, &settings);
        assert!(plan.routes.is_empty() && plan.dns_servers.is_empty());
    }

    /// With `route_exclude_address`, the plan still names every address of
    /// each family as included and the exclusions apart: iOS keeps its
    /// default route (the extension's own sockets need it) and takes the
    /// exclusions as `excludedRoutes`.
    #[test]
    fn exclusions_keep_the_default_route_whole() {
        let tag = Tag::new("tun-in").unwrap();
        let settings = parse(&json!({
            "address": ["172.19.0.1/30", "fdfe:dcba:9876::1/126"],
            "auto_route": true,
            "route_exclude_address": ["17.0.0.0/8", "10.0.0.0/8", "10.1.0.0/16", "fd00::/8"],
        }))
        .unwrap();
        let plan = plan(&tag, &settings);
        let text = |nets: &[ipnet::IpNet]| nets.iter().map(ToString::to_string).collect::<Vec<_>>();
        // Every address, as the two halves of each family (iOS turns them into
        // its default route).
        assert_eq!(
            text(&plan.included_routes),
            ["0.0.0.0/1", "128.0.0.0/1", "::/1", "8000::/1"]
        );
        assert_eq!(
            text(&plan.excluded_routes),
            ["10.0.0.0/8", "17.0.0.0/8", "fd00::/8"]
        );
        // The routes for a platform without exclusions (Android) are split.
        assert!(!plan.routes.iter().any(|r| r.prefix_len() == 0));
        // Given include ranges stay as they are; no exclusions without auto_route.
        let settings = parse(&json!({
            "address": ["172.19.0.1/30"],
            "auto_route": true,
            "route_address": ["10.0.0.0/8"],
        }))
        .unwrap();
        let plan = crate::tun::plan(&tag, &settings);
        assert_eq!(text(&plan.included_routes), ["10.0.0.0/8"]);
        assert!(plan.excluded_routes.is_empty());
        let settings = parse(&json!({
            "address": ["172.19.0.1/30"],
            "auto_route": false,
            "route_exclude_address": ["10.0.0.0/8"],
        }))
        .unwrap();
        let plan = crate::tun::plan(&tag, &settings);
        assert!(plan.included_routes.is_empty() && plan.excluded_routes.is_empty());
    }

    /// A platform limit lowers a larger MTU and is the default there.
    #[test]
    fn the_platform_limits_the_mtu() {
        assert_eq!(effective_mtu(None, None), (DEFAULT_MTU, None));
        assert_eq!(effective_mtu(Some(1500), None), (1500, None));
        assert_eq!(effective_mtu(None, Some(4064)), (4064, None));
        assert_eq!(effective_mtu(Some(9000), Some(4064)), (4064, Some(9000)));
        assert_eq!(effective_mtu(Some(1500), Some(4064)), (1500, None));
    }

    #[test]
    fn nobody_answers_in_the_interfaces_subnets() {
        let s = parse(&json!({
            "address": ["172.19.0.1/29", "fdfe:dcba:9876::1/126"],
            "auto_route": true,
        }))
        .unwrap();
        let nobody = |ip: &str, fake: bool| {
            nobody_at(
                &s.device.addresses,
                &s.dns_servers,
                |_| fake,
                ip.parse().unwrap(),
            )
        };
        for ip in [
            "172.19.0.1",
            "172.19.0.5",
            "fdfe:dcba:9876::3",
            "::ffff:172.19.0.5",
        ] {
            assert!(nobody(ip, false), "{ip}");
            assert!(!nobody(ip, true), "{ip} is a fake address");
        }
        for dns in ["172.19.0.2", "fdfe:dcba:9876::2"] {
            assert!(nobody(dns, true), "{dns}");
        }
        for ip in ["172.19.0.8", "fdfe:dcba:9876::4", "1.1.1.1"] {
            assert!(!nobody(ip, false), "{ip}");
        }
    }

    #[test]
    fn next_address() {
        let net = |s: &str| s.parse::<ipnet::IpNet>().unwrap();
        assert_eq!(
            next_in_subnet(&net("172.19.0.1/30")),
            Some([172, 19, 0, 2].into())
        );
        assert_eq!(next_in_subnet(&net("172.19.0.2/30")), None);
        assert_eq!(next_in_subnet(&net("172.19.0.1/32")), None);
        assert_eq!(
            next_in_subnet(&net("fdfe::1/126")),
            Some("fdfe::2".parse().unwrap())
        );
    }

    /// Queries that come in, and answers that go out.
    struct Queries(mpsc::UnboundedReceiver<Datagram>);
    impl rivulet_core::datagram::RecvDatagrams for Queries {
        fn poll_recv(
            mut self: Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<Option<Datagram>>> {
            self.0.poll_recv(cx).map(Ok)
        }
    }
    struct Answers(mpsc::UnboundedSender<Datagram>);
    impl SendDatagrams for Answers {
        fn headroom(&self) -> usize {
            0
        }
        fn tailroom(&self) -> usize {
            0
        }
        fn poll_ready(
            self: Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
        fn start_send(self: Pin<&mut Self>, answer: Datagram) -> std::io::Result<()> {
            self.0.send(answer).map_err(std::io::Error::other)
        }
        fn poll_flush(
            self: Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
        fn poll_close(
            self: Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }

    /// Takes ten seconds to repeat a question.
    struct Slow;
    impl QueryHandler for Slow {
        fn handle<'a>(
            &'a self,
            request: &'a rivulet_dns::hickory_proto::op::Message,
            _: &'a ClientInfo,
        ) -> BoxFuture<'a, Option<rivulet_dns::hickory_proto::op::Message>> {
            Box::pin(async {
                tokio::time::sleep(Duration::from_secs(10)).await;
                Some(request.clone())
            })
        }
    }

    /// Every query from a new port is a conversation of its own: a program
    /// that asks a lot must not leave them behind. A slow answer still
    /// arrives.
    #[tokio::test(start_paused = true)]
    async fn a_dns_conversation_ends_once_it_is_answered() {
        let pool = BufPool::new(2048);
        let (ask, queries) = mpsc::unbounded_channel();
        let (answers, mut answered) = mpsc::unbounded_channel();
        let peer = Target::Socket("172.19.0.2:53".parse().unwrap());
        let client = ClientInfo {
            inbound: None,
            source: "172.19.0.1:4000".parse().unwrap(),
            network: FlowNetwork::Udp,
            mode: None,
        };
        let mut payload = pool.allocate(0, 512, 0);
        // example.org, A.
        payload.append(b"\x12\x34\x01\0\0\x01\0\0\0\0\0\0\x07example\x03org\0\0\x01\0\x01");
        ask.send(Datagram { peer, payload }).unwrap();
        let session = DatagramSession {
            recv: Box::pin(Queries(queries)),
            send: Box::pin(Answers(answers)),
        };
        let began = tokio::time::Instant::now();
        answer_udp_dns(session, Arc::new(Slow), client, &pool).await;
        assert!(answered.recv().await.is_some());
        assert_eq!(began.elapsed().as_secs(), 11);
    }

    #[tokio::test(start_paused = true)]
    async fn a_dns_conversation_takes_so_many_queries_at_once() {
        let pool = BufPool::new(2048);
        let (ask, queries) = mpsc::unbounded_channel();
        let (answers, mut answered) = mpsc::unbounded_channel();
        let client = ClientInfo {
            inbound: None,
            source: "172.19.0.1:4000".parse().unwrap(),
            network: FlowNetwork::Udp,
            mode: None,
        };
        for _ in 0..3 * UDP_DNS_QUERIES {
            let mut payload = pool.allocate(0, 512, 0);
            payload.append(b"\x12\x34\x01\0\0\x01\0\0\0\0\0\0\x07example\x03org\0\0\x01\0\x01");
            let peer = Target::Socket("172.19.0.2:53".parse().unwrap());
            ask.send(Datagram { peer, payload }).unwrap();
        }
        let session = DatagramSession {
            recv: Box::pin(Queries(queries)),
            send: Box::pin(Answers(answers)),
        };
        let began = tokio::time::Instant::now();
        answer_udp_dns(session, Arc::new(Slow), client, &pool).await;
        // Three rounds of ten seconds, and the idle second.
        assert_eq!(began.elapsed().as_secs(), 31);
        assert_eq!(answered.len(), 3 * UDP_DNS_QUERIES);
        assert!(answered.recv().await.is_some());
    }
}
