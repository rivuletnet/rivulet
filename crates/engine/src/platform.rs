//! Running inside a platform's VPN service: the platform opens the TUN
//! interface and sets its routes and DNS, Rivulet's own sockets are handed to
//! the platform to keep them out of the VPN, and the platform reports network
//! changes and sleep. Nothing here reads or changes the system's network
//! configuration.
use rivulet_core::cancel::CancellationToken;
#[cfg(unix)]
use rivulet_core::fd::OwnedFd;
use rivulet_dns::SystemSource;
use rivulet_transport::ProtectSocket;
use rivulet_tun::{DefaultRoutes, Tun};
use std::{
    fmt, io,
    net::SocketAddr,
    sync::{Arc, Mutex, PoisonError, RwLock},
};

/// The network the platform reports.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PlatformNetwork {
    /// The default network: its interface per family, gateways and
    /// addresses, as the route monitor would read them. Rivulet binds
    /// nothing to the interface unless asked to
    /// ([`Platform::with_bound_sockets`]); changes are classified as usual (a new
    /// interface or gateway, new addresses). Empty when offline.
    pub routes: DefaultRoutes,
    /// Occupied subnets outside the VPN, as selected by `rivulet_tun::occupied_subnets`.
    /// Absent when the platform cannot expose its route table.
    pub prefixes: Option<Vec<ipnet::IpNet>>,
    /// The network's name servers, for the `system` DNS server.
    pub dns_servers: Vec<SocketAddr>,
    /// The kind of the default network, as the platform knows it (iOS's
    /// `NWInterface` type, Android's transport); `other` when absent.
    pub kind: Option<rivulet_control::types::NetworkKind>,
    /// The Wi-Fi name, when the platform may read it (iOS with the Access
    /// Wi-Fi Information entitlement). It identifies the network with the
    /// gateway and subnet.
    pub wifi_name: Option<String>,
    /// The subnets of the default interface's addresses (address and
    /// prefix length), which identify the network with the gateway.
    pub subnets: Vec<ipnet::IpNet>,
    /// Whether the platform found a captive portal on the default network
    /// (Android: `NET_CAPABILITY_CAPTIVE_PORTAL`); absent where it does not
    /// say. Where it says, the kernel looks for none itself.
    pub captive_portal: Option<bool>,
    /// The login page the network announced, if the platform knows it.
    pub portal_url: Option<String>,
    /// On cellular data, the carrier's MCC and MNC as the platform reads
    /// them (Android's `TelephonyManager.getNetworkOperator()`); absent
    /// elsewhere. With the address it scopes cellular conclusions
    /// ([`crate::conclusions::scope`]).
    pub carrier: Option<String>,
    /// Which connection to the network this is, where the platform tells
    /// one from the next (Android's `Network.getNetworkHandle()`): the same
    /// number until it disconnects, another for every connection after it.
    /// Absent where it does not, and then nothing is guessed. Those of
    /// a new connection are waited for ([`crate::fingerprint`]); after that,
    /// name servers that change make no other network of it.
    pub connection: Option<i64>,
    /// The platform explicitly reported an unmetered network.
    pub unmetered: bool,
}

impl PlatformNetwork {
    /// See [`crate::fingerprint::on_link`].
    fn on_link(&self) -> Vec<ipnet::IpNet> {
        let kind = self
            .kind
            .unwrap_or(rivulet_control::types::NetworkKind::Other);
        crate::fingerprint::on_link(kind, self.subnets.iter().copied())
    }
}

/// What the platform declares to the system for the configuration's `tun`
/// inbound before handing its interface to the engine ([`tun_plan`]). The
/// fields mean what they mean on the command line: `auto_route` gives the
/// routes, `system_dns` the name servers, and `strict_route` asks that
/// traffic of a family the interface does not carry be blocked rather
/// than sent around it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TunPlan {
    /// The inbound's tag.
    pub tag: String,
    /// `interface_name`, if set.
    pub interface_name: Option<String>,
    /// The interface's addresses with their prefix lengths.
    pub addresses: Vec<ipnet::IpNet>,
    /// The interface's MTU.
    pub mtu: u16,
    /// The routes into the interface: `route_address` minus
    /// `route_exclude_address` as the fewest prefixes, every address of the
    /// interface's families by default, without multicast and broadcast.
    /// Empty without `auto_route`.
    pub routes: Vec<ipnet::IpNet>,
    /// `route_address` alone, every address of the interface's families by
    /// default, and `route_exclude_address`, each as the fewest prefixes: for
    /// a platform that takes exclusions itself and must keep the default
    /// route whole (iOS: `excludedRoutes`; split into prefixes, the default
    /// route would be gone and the extension's own sockets unroutable). Empty
    /// without `auto_route`.
    pub included_routes: Vec<ipnet::IpNet>,
    /// See [`TunPlan::included_routes`].
    pub excluded_routes: Vec<ipnet::IpNet>,
    /// The configured `mtu` when the platform's limit lowered it (iOS: 4064).
    pub mtu_lowered_from: Option<u16>,
    /// The name servers to give the system, inside the interface's subnets
    /// so their queries reach the inbound's DNS. Empty without `system_dns`.
    pub dns_servers: Vec<std::net::IpAddr>,
    /// Block what the interface does not carry instead of letting it go
    /// around (on Android: no `allowFamily` for a family without routes).
    pub strict_route: bool,
    /// Android packages whose traffic alone goes into the interface.
    pub include_package: Vec<String>,
    /// Android packages whose traffic stays out of the interface.
    pub exclude_package: Vec<String>,
}

/// What the VPN service declares for an explicit or inferred TUN inbound. The configuration is checked as [`crate::Engine::start`]
/// would check it.
pub fn tun_plan(
    registry: &crate::Registry,
    config: &str,
    device: &str,
) -> Result<Option<TunPlan>, crate::EngineError> {
    tun_plan_from(registry, config, device, || {
        rivulet_tun::occupied_prefixes(None)
    })
}

/// Plans the interface using the underlying networks reported by a VPN service.
/// Its routes leave out the subnets the device is on: elsewhere the system's own
/// routes to them are more specific than the interface's, while Android's VPN
/// comes before them all, and an app would then reach a speaker or a printer from
/// the interface's address, where the other side cannot answer.
pub fn tun_plan_on_network(
    registry: &crate::Registry,
    config: &str,
    device: &str,
    network: PlatformNetwork,
) -> Result<Option<TunPlan>, crate::EngineError> {
    let on_link = network.on_link();
    let plan = tun_plan_from(registry, config, device, || Ok(network.prefixes))?;
    Ok(plan.map(|mut plan| {
        plan.routes = rivulet_tun::RouteSet::listed(plan.routes)
            .without(&on_link)
            .nets()
            .to_vec();
        plan
    }))
}

fn tun_plan_from(
    registry: &crate::Registry,
    config: &str,
    device: &str,
    inventory: impl FnOnce() -> std::io::Result<Option<Vec<ipnet::IpNet>>>,
) -> Result<Option<TunPlan>, crate::EngineError> {
    let mut registry = registry.clone();
    registry.platform_vpn = true;
    let config = rivulet_config::parse_config_with_device(config, device, &registry)
        .map_err(crate::EngineError::Invalid)?;
    if let Some(tun) = crate::tun::address::select(&config, inventory, None)? {
        let plan = crate::tun::plan(&tun.id.tag, &tun.settings);
        if cfg!(target_os = "macos") && plan.strict_route {
            return Err(crate::EngineError::Unsupported(
                "strict_route is only supported in macOS CLI and service mode".into(),
            ));
        }
        return Ok(Some(plan));
    }
    Ok(None)
}

/// The TUN interface the platform opened for the `tun` inbound. No Windows
/// app opens one for Rivulet, so there is no value there.
#[derive(Debug)]
pub enum TunSource {
    /// A descriptor of bare IP packets (Android's `VpnService`).
    #[cfg(unix)]
    Fd(OwnedFd),
    /// An existing Apple utun socket with a four-byte protocol family header.
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    Utun(OwnedFd),
    /// Packets moved with the platform's calls (iOS's
    /// `NEPacketTunnelFlow`), from [`rivulet_tun::packet_flow`].
    #[cfg(unix)]
    Flow(rivulet_tun::PacketFlow),
}

impl TunSource {
    #[cfg_attr(windows, allow(unused_variables))]
    fn open(self, name: &str, mtu: u16) -> Result<Tun, rivulet_tun::Error> {
        match self {
            #[cfg(unix)]
            Self::Fd(fd) => Tun::from_fd(fd, name, mtu),
            #[cfg(any(target_os = "macos", target_os = "ios"))]
            Self::Utun(fd) => Tun::from_utun_fd(fd, mtu),
            #[cfg(unix)]
            Self::Flow(flow) => Tun::from_flow(flow, name, mtu),
        }
    }
}

#[cfg(unix)]
impl From<OwnedFd> for TunSource {
    fn from(fd: OwnedFd) -> Self {
        Self::Fd(fd)
    }
}

/// What the platform provides when the engine runs inside its VPN service
/// ([`crate::EngineOptions::platform`]). Cloning shares it.
#[derive(Clone)]
pub struct Platform {
    pub(crate) protect: ProtectSocket,
    pub(crate) tun: Arc<PlatformTun>,
    pub(crate) startup_cancel: CancellationToken,
    pub(crate) dns: Arc<PlatformSource>,
    pub(crate) network: PlatformNetwork,
    /// The network the platform reported last, which identifies it
    /// ([`crate::fingerprint::platform_facts`]).
    pub(crate) current: Arc<RwLock<PlatformNetwork>>,
    pub(crate) prefixes: Arc<RwLock<Option<Vec<ipnet::IpNet>>>>,
    pub(crate) find_package: Option<crate::FindPackage>,
    pub(crate) reach: Option<rivulet_transport::ReachHook>,
    pub(crate) bind_sockets: bool,
}

impl fmt::Debug for Platform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Platform")
            .field("network", &self.network)
            .finish_non_exhaustive()
    }
}

impl Platform {
    /// `protect` is called with every socket the engine's components open
    /// to reach the network (proxy servers, direct connections, DNS,
    /// Tailscale), loopback ones included, after its options are set and
    /// before it binds or connects (Android's `VpnService.protect`); an
    /// error fails that connection. `tun` is the TUN interface the platform
    /// opened, taken by the configuration's `tun` inbound. `network` is the
    /// network at the start.
    pub fn new(protect: ProtectSocket, tun: Option<TunSource>, network: PlatformNetwork) -> Self {
        let dns = Arc::new(PlatformSource::default());
        dns.set(&network);
        Self {
            protect,
            startup_cancel: CancellationToken::new(),
            tun: Arc::new(PlatformTun {
                slot: Mutex::new(tun.map_or(Slot::Missing, Slot::Source)),
            }),
            dns,
            prefixes: Arc::new(RwLock::new(network.prefixes.clone())),
            current: Arc::new(RwLock::new(network.clone())),
            network,
            find_package: None,
            reach: None,
            bind_sockets: false,
        }
    }
    /// Let a platform stop interrupt the wait for a first download.
    pub fn with_startup_cancel(mut self, cancel: CancellationToken) -> Self {
        self.startup_cancel = cancel;
        self
    }
    /// Binds every socket to the interface the platform reports. Apple's
    /// systems keep an extension's sockets out of its own tunnel only where
    /// the tunnel has the default route: towards a more specific route into
    /// it, an unbound socket finds the network unreachable.
    pub fn with_bound_sockets(mut self) -> Self {
        self.bind_sockets = true;
        self
    }
    /// Supplies interface-scoped DNS lookups when the network exposes no server addresses.
    pub fn with_dns_resolver(mut self, resolver: Arc<dyn rivulet_dns::PlatformResolver>) -> Self {
        self.dns = Arc::new(PlatformSource {
            resolver: Some(resolver),
            ..Default::default()
        });
        self.dns.set(&self.network);
        self
    }
    /// Adds the callback Android uses to identify a TCP or UDP socket owner.
    pub fn with_package_lookup(mut self, find_package: crate::FindPackage) -> Self {
        self.find_package = Some(find_package);
        self
    }
    /// `local` learns each address of the reported network's own subnets the
    /// engine's dialers reach directly ([`rivulet_transport::ReachHook`]): from
    /// Android 17 the app needs a permission of its own for them, also for
    /// other apps' connections. The network's name servers are left out, which
    /// need none.
    pub fn with_local_network(mut self, local: rivulet_transport::ReachHook) -> Self {
        let current = self.current.clone();
        self.reach = Some(Arc::new(move |peer: SocketAddr| {
            let ip = peer.ip().to_canonical();
            let on_link = {
                let network = current.read().unwrap_or_else(PoisonError::into_inner);
                network.subnets.iter().any(|net| net.contains(&ip))
                    && !(matches!(peer.port(), 53 | 853)
                        && network.dns_servers.iter().any(|s| s.ip() == ip))
            };
            if on_link {
                local(SocketAddr::new(ip, peer.port()));
            }
        }));
        self
    }
}

/// The TUN interface the platform opened, shared by the instances of the
/// `tun` inbound across reloads.
pub(crate) struct PlatformTun {
    slot: Mutex<Slot>,
}

enum Slot {
    Missing,
    Source(TunSource),
    Open(crate::tun::DeviceSettings, Tun),
}

impl PlatformTun {
    /// At final stop the stacks are joined, but snapshots and old flows
    /// still own clones of the device. Android routes through it until
    /// the last descriptor closes.
    #[cfg(unix)]
    pub(crate) fn release(&self) {
        let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        if let Slot::Open(_, tun) = std::mem::replace(&mut *slot, Slot::Missing) {
            tun.release_fd();
        }
    }

    pub(crate) fn available(&self) -> bool {
        !matches!(
            *self.slot.lock().unwrap_or_else(PoisonError::into_inner),
            Slot::Missing
        )
    }
    /// The platform opened the interface anew, as before but for its routes.
    #[cfg(unix)]
    pub(crate) fn replace(&self, fd: OwnedFd) -> Result<(), String> {
        let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        match &mut *slot {
            Slot::Missing => Err("the platform provided no TUN interface".into()),
            Slot::Source(source) => {
                *source = TunSource::Fd(fd);
                Ok(())
            }
            Slot::Open(_, tun) => tun
                .replace_fd(fd)
                .map_err(|e| format!("cannot use the platform's TUN interface: {e}")),
        }
    }
    /// The interface for a `tun` inbound with `device`'s settings. The
    /// platform set up the interface from the settings of the first one
    /// ([`crate::tun_plan`]), so others cannot change them.
    pub(crate) fn open(&self, device: &crate::tun::DeviceSettings) -> Result<Tun, String> {
        let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        match std::mem::replace(&mut *slot, Slot::Missing) {
            Slot::Missing => Err("the platform provided no TUN interface".into()),
            Slot::Source(source) => {
                let name = device.name.as_deref().unwrap_or("tun");
                let tun = source
                    .open(name, device.mtu)
                    .map_err(|e| format!("cannot use the platform's TUN interface: {e}"))?;
                *slot = Slot::Open(device.clone(), tun.clone());
                Ok(tun)
            }
            Slot::Open(settings, tun) => {
                let same = settings == *device;
                *slot = Slot::Open(settings, tun.clone());
                if same {
                    Ok(tun)
                } else {
                    Err(
                        "the platform set up its TUN interface from the previous name, \
                         addresses and MTU; restart the VPN to change them"
                            .into(),
                    )
                }
            }
        }
    }
}

/// The platform's name servers, for the `system` DNS server.
#[derive(Default)]
pub(crate) struct PlatformSource {
    network: tokio::sync::watch::Sender<(u64, PlatformNetwork)>,
    resolver: Option<Arc<dyn rivulet_dns::PlatformResolver>>,
    local_answers: RwLock<LocalAnswers>,
}

#[derive(Default)]
struct LocalAnswers {
    tunnel: Vec<std::net::IpAddr>,
    fake_prefixes: Vec<ipnet::IpNet>,
    infer_fake: bool,
}

impl PlatformSource {
    pub(crate) fn rejects(
        &self,
        ip: std::net::IpAddr,
        inferred: &rivulet_dns::FakeIpStore,
    ) -> bool {
        let local = self.local_answers.read().unwrap();
        local.tunnel.contains(&ip)
            || local.fake_prefixes.iter().any(|net| net.contains(&ip))
            || (local.infer_fake && inferred.contains(ip))
    }
    pub(crate) fn set(&self, network: &PlatformNetwork) -> bool {
        self.network.send_if_modified(|(generation, current)| {
            if current == network {
                return false;
            }
            *current = network.clone();
            *generation = generation.wrapping_add(1);
            true
        })
    }

    pub(crate) fn set_local_answers(
        &self,
        config: &rivulet_config::Config,
        selected: Option<&crate::tun::address::Selected>,
    ) {
        let ips = selected
            .map(|tun| {
                let plan = crate::tun::plan(&tun.id.tag, &tun.settings);
                plan.addresses
                    .iter()
                    .map(ipnet::IpNet::addr)
                    .chain(plan.dns_servers)
                    .collect()
            })
            .unwrap_or_default();
        let fake_prefixes = config
            .components()
            .values()
            .filter_map(|component| {
                let rivulet_config::ComponentSettings::Protocol(settings) = &component.settings
                else {
                    return None;
                };
                rivulet_dns::fakeip_ranges(settings)
            })
            .flat_map(|ranges| ranges.prefixes())
            .collect();
        *self.local_answers.write().unwrap() = LocalAnswers {
            tunnel: ips,
            fake_prefixes,
            infer_fake: !config.has_dns_servers(),
        };
    }
}

impl SystemSource for PlatformSource {
    fn nameservers(&self) -> io::Result<Vec<SocketAddr>> {
        Ok(self.network.borrow().1.dns_servers.clone())
    }
    fn version(&self) -> Option<u64> {
        Some(self.network.borrow().0)
    }

    fn unavailable(&self) -> Option<rivulet_dns::ResolverUnavailable> {
        let network = self.network.borrow();
        if !network.1.dns_servers.is_empty() {
            return None;
        }
        match network.1.routes.interface() {
            None => Some(rivulet_dns::ResolverUnavailable::NoPhysicalPath),
            Some(_) if self.resolver.is_none() => {
                Some(rivulet_dns::ResolverUnavailable::Unsupported)
            }
            Some(route) if route.index == 0 => {
                Some(rivulet_dns::ResolverUnavailable::NoPhysicalPath)
            }
            Some(_) => None,
        }
    }

    fn lookup<'a>(
        &'a self,
        question: &'a rivulet_dns::Question,
    ) -> Option<
        rivulet_core::component::BoxFuture<
            'a,
            Result<rivulet_dns::PlatformAnswer, rivulet_core::error::FlowError>,
        >,
    > {
        let resolver = self.resolver.as_ref()?;
        let mut network = self.network.subscribe();
        let index = network
            .borrow_and_update()
            .1
            .routes
            .interface()
            .map(|i| i.index)
            .unwrap_or(0);
        Some(Box::pin(async move {
            if index == 0 {
                return Err(rivulet_dns::ResolverUnavailable::NoPhysicalPath.error());
            }
            let changed = || {
                rivulet_core::error::FlowError::new(
                    rivulet_core::error::FlowErrorKind::Cancelled,
                    "network changed during DNS query",
                )
            };
            tokio::select! {
                biased;
                _ = network.changed() => Err(changed()),
                result = resolver.lookup(index, question) => {
                    if network.has_changed().unwrap_or(true) { Err(changed()) } else { result }
                }
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::{
        component::BoxFuture,
        error::{FlowError, FlowErrorKind},
    };
    use rivulet_dns::{
        PlatformAnswer, PlatformResolver, Question, ResolverUnavailable,
        hickory_proto::rr::{Name, RecordType},
    };
    fn network(index: u32) -> PlatformNetwork {
        let mut network = PlatformNetwork::default();
        network.routes.ipv4 = Some(rivulet_tun::DefaultInterface {
            index,
            name: format!("if{index}"),
            gateway: None,
        });
        network
    }

    #[test]
    fn nameserver_and_capability_changes_are_observable() {
        let source = PlatformSource::default();
        assert_eq!(
            source.unavailable(),
            Some(ResolverUnavailable::NoPhysicalPath)
        );
        let mut net = network(4);
        source.set(&net);
        assert_eq!(source.unavailable(), Some(ResolverUnavailable::Unsupported));
        net.dns_servers = vec!["192.0.2.53:53".parse().unwrap()];
        let before = source.version();
        source.set(&net);
        assert_ne!(source.version(), before);
        assert!(source.unavailable().is_none());
        let after = source.version();
        source.set(&net);
        assert_eq!(source.version(), after);
        assert_eq!(source.nameservers().unwrap(), net.dns_servers);
    }

    #[test]
    fn rejects_only_own_tunnel_addresses_and_active_fake_prefixes() {
        let mut registry = crate::Registry::new();
        registry.platform_vpn = true;
        let config = rivulet_config::parse_config_with_device(
            r#"{"final":"direct"}"#,
            r#"{"tun":{"address":["10.22.0.1/29"]}}"#,
            &registry,
        )
        .unwrap();
        let tun = crate::tun::address::select(&config, || Ok(None), None)
            .unwrap()
            .unwrap();
        let plan = crate::tun::plan(&tun.id.tag, &tun.settings);
        let source = PlatformSource::default();
        let pool = rivulet_dns::FakeIpStore::destination_pool();
        source.set_local_answers(&config, Some(&tun));
        for ip in plan
            .addresses
            .iter()
            .map(ipnet::IpNet::addr)
            .chain(plan.dns_servers)
        {
            assert!(source.rejects(ip, &pool));
        }
        assert!(source.rejects("198.18.0.8".parse().unwrap(), &pool));
        assert!(!source.rejects("10.22.0.5".parse().unwrap(), &pool));
        let config = rivulet_config::parse_config(r#"{"final":"direct","dns":{"servers":[{"type":"fakeip","name":"custom","inet4_range":"192.0.2.0/24"}],"final":"custom"}}"#,&registry).unwrap();
        source.set_local_answers(&config, None);
        assert!(source.rejects("192.0.2.1".parse().unwrap(), &pool));
        assert!(!source.rejects("198.18.0.8".parse().unwrap(), &pool));
    }

    #[tokio::test]
    async fn replacing_the_physical_path_discards_inflight_answers() {
        struct Resolver;
        impl PlatformResolver for Resolver {
            fn lookup<'a>(
                &'a self,
                index: u32,
                _: &'a Question,
            ) -> BoxFuture<'a, Result<PlatformAnswer, FlowError>> {
                Box::pin(async move {
                    if index == 4 {
                        std::future::pending::<()>().await;
                    }
                    assert_eq!(index, 7);
                    Ok(PlatformAnswer::Records(Vec::new()))
                })
            }
        }
        let source = PlatformSource {
            resolver: Some(Arc::new(Resolver)),
            ..Default::default()
        };
        let q = Question::new(&Name::from_ascii("dns.test.").unwrap(), RecordType::A);
        let e = source.lookup(&q).unwrap().await.unwrap_err();
        assert_eq!(
            e.reason().unwrap().code.as_str(),
            "dns.system_resolver_unavailable"
        );
        assert_eq!(e.reason().unwrap().params["cause"], "no_physical_path");
        source.set(&network(4));
        let mut old = source.lookup(&q).unwrap();
        tokio::select! { biased; _ = &mut old => panic!("query unexpectedly finished"), _ = std::future::ready(()) => {} }
        source.set(&network(7));
        assert_eq!(old.await.unwrap_err().kind, FlowErrorKind::Cancelled);
        assert!(source.lookup(&q).unwrap().await.is_ok());
    }

    /// The hook hears only of the network's own subnets, on the network
    /// reported last, and not of its name servers' DNS ports.
    #[test]
    fn the_local_network_is_the_reported_subnets_but_its_dns() {
        let on = |subnets: &[&str], dns: &str| PlatformNetwork {
            subnets: subnets.iter().map(|s| s.parse().unwrap()).collect(),
            dns_servers: vec![dns.parse().unwrap()],
            ..PlatformNetwork::default()
        };
        let heard = Arc::new(Mutex::new(Vec::new()));
        let sink = heard.clone();
        let platform = Platform::new(
            Arc::new(|_| Ok(())),
            None,
            on(&["192.168.31.137/24", "fd31::2/64"], "192.168.31.1:53"),
        )
        .with_local_network(Arc::new(move |peer| {
            sink.lock().unwrap().push(peer.to_string())
        }));
        let reach = |peer: &str| platform.reach.as_ref().unwrap()(peer.parse().unwrap());
        for peer in [
            "192.168.31.50:49152",
            "[::ffff:192.168.31.51]:80",
            "[fd31::50]:80",
            "192.168.31.1:80",
            // Outside, or let through by the system.
            "192.168.31.1:53",
            "192.168.31.1:853",
            "192.168.1.2:80",
            "1.1.1.1:443",
        ] {
            reach(peer);
        }
        assert_eq!(
            std::mem::take(&mut *heard.lock().unwrap()),
            [
                "192.168.31.50:49152",
                "192.168.31.51:80",
                "[fd31::50]:80",
                "192.168.31.1:80"
            ]
        );
        *platform.current.write().unwrap() = on(&["192.168.1.9/24"], "192.168.1.1:53");
        reach("192.168.31.50:80");
        reach("192.168.1.2:80");
        assert_eq!(*heard.lock().unwrap(), ["192.168.1.2:80"]);
    }
}
