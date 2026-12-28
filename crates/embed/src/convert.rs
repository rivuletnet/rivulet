//! The records the bindings pass, and their engine counterparts. Addresses
//! cross the boundary as text, which Kotlin and Swift parse readily.
use rivulet_engine::PlatformNetwork;
use rivulet_tun::{DefaultInterface, DefaultRoutes};
use std::net::{IpAddr, SocketAddr};

/// The platform's default network (Android: the `LinkProperties` of
/// `ConnectivityManager.getActiveNetwork()`, which is the underlying
/// network, not the VPN).
#[derive(Clone, Debug, Default, PartialEq, uniffi::Record)]
pub struct NetworkSnapshot {
    /// The interface, such as `wlan0` or `rmnet_data0`; absent when offline.
    pub interface: Option<String>,
    /// Whether it has an IPv4 default route.
    pub ipv4_route: bool,
    /// Its gateway, if the route has one.
    pub ipv4_gateway: Option<String>,
    /// Whether it has an IPv6 default route.
    pub ipv6_route: bool,
    /// Its gateway, if the route has one.
    pub ipv6_gateway: Option<String>,
    /// The interface's addresses, each alone or with its prefix length
    /// (`192.168.1.20/24`). The prefix lengths give the subnets that
    /// identify the network ([`NetworkSnapshot::wifi_name`]).
    pub addresses: Vec<String>,
    /// The network's name servers, as addresses (port 53) or
    /// `address:port`.
    pub dns_servers: Vec<String>,
    /// Occupied subnets outside the tunnel, from [`occupied_network_prefixes`].
    #[uniffi(default = None)]
    pub prefixes: Option<Vec<String>>,
    /// The kind of the network (iOS: the `NWInterface` type; Android: the
    /// transport of its `NetworkCapabilities`); `other` when absent.
    #[uniffi(default = None)]
    pub kind: Option<NetworkKind>,
    /// The Wi-Fi name, when the platform lets the app read it (iOS:
    /// `NEHotspotNetwork.fetchCurrent`). With the gateway and the subnets
    /// of `addresses` it identifies the network; without it, the gateway,
    /// subnets and `dns_servers` do. Android leaves it out: reading it
    /// needs location permission.
    #[uniffi(default = None)]
    pub wifi_name: Option<String>,
    /// Whether the platform found a captive portal on the network
    /// (Android: `NET_CAPABILITY_CAPTIVE_PORTAL` without `VALIDATED`);
    /// absent where it does not say. Where it says, the kernel looks for
    /// none itself.
    #[uniffi(default = None)]
    pub captive_portal: Option<bool>,
    /// The login page, when the platform lets the app read it (Android
    /// keeps the one a network announces to system apps).
    #[uniffi(default = None)]
    pub portal_url: Option<String>,
    /// On cellular data, the carrier's MCC and MNC (Android:
    /// `TelephonyManager.getNetworkOperator()`, such as `46000`); absent
    /// elsewhere. Cellular conclusions are kept per carrier and access
    /// network; without it the carrier is read from the IPv6 address.
    #[uniffi(default = None)]
    pub carrier: Option<String>,
    /// Which connection to the network this is (Android:
    /// `Network.getNetworkHandle()`): the same number until it disconnects,
    /// another for every connection after it. On one connection the network
    /// stays the same when its name servers change, and those that come a
    /// moment after it are waited for; without it, each set of them is a
    /// network of its own.
    #[uniffi(default = None)]
    pub connection: Option<i64>,
    /// The underlying network has NET_CAPABILITY_NOT_METERED.
    #[uniffi(default = false)]
    pub unmetered: bool,
}

/// The kind of a network.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum NetworkKind {
    /// Wi-Fi.
    Wifi,
    /// Wired Ethernet.
    Wired,
    /// Cellular data.
    Cellular,
    /// Anything else.
    Other,
}

impl From<NetworkKind> for rivulet_control::types::NetworkKind {
    fn from(kind: NetworkKind) -> Self {
        match kind {
            NetworkKind::Wifi => Self::Wifi,
            NetworkKind::Wired => Self::Wired,
            NetworkKind::Cellular => Self::Cellular,
            NetworkKind::Other => Self::Other,
        }
    }
}

/// Computes the occupied subnets before the platform combines the visible
/// networks into a snapshot. Each input is a list of CIDR prefixes.
#[uniffi::export]
pub fn occupied_network_prefixes(interfaces: Vec<String>, routes: Vec<String>) -> Vec<String> {
    let parse = |prefixes: Vec<String>| prefixes.into_iter().filter_map(|p| p.parse().ok());
    rivulet_tun::occupied_subnets(parse(interfaces), parse(routes))
        .into_iter()
        .map(|n| n.to_string())
        .collect()
}

/// Text that does not parse is left out: the platform's values come from
/// the system and are valid.
fn ip(text: &str) -> Option<IpAddr> {
    text.trim().parse().ok()
}

/// An address with an optional prefix length.
fn address(text: &str) -> Option<(IpAddr, Option<u8>)> {
    match text.trim().split_once('/') {
        Some((addr, len)) => Some((ip(addr)?, Some(len.parse().ok()?))),
        None => Some((ip(text)?, None)),
    }
}

fn server(text: &str) -> Option<SocketAddr> {
    let text = text.trim();
    ip(text)
        .map(|ip| SocketAddr::new(ip, 53))
        .or_else(|| text.parse().ok())
}

pub(crate) fn platform_network(snapshot: NetworkSnapshot) -> PlatformNetwork {
    let mut routes = DefaultRoutes::default();
    let mut subnets = Vec::new();
    if let Some(name) = snapshot.interface.filter(|n| !n.is_empty()) {
        // The index is only compared; a platform that hides it still has
        // the name.
        let index = rivulet_tun::interface_index(&name).unwrap_or(0);
        let interface = |gateway: Option<String>| DefaultInterface {
            index,
            name: name.clone(),
            gateway: gateway.as_deref().and_then(ip),
        };
        routes.ipv4 = snapshot
            .ipv4_route
            .then(|| interface(snapshot.ipv4_gateway));
        routes.ipv6 = snapshot
            .ipv6_route
            .then(|| interface(snapshot.ipv6_gateway));
        let addresses: Vec<_> = snapshot
            .addresses
            .iter()
            .filter_map(|a| address(a))
            .collect();
        subnets = addresses
            .iter()
            .filter_map(|(ip, len)| ipnet::IpNet::new(*ip, (*len)?).ok())
            .map(|net| net.trunc())
            .collect();
        let addresses: Vec<IpAddr> = addresses.into_iter().map(|(ip, _)| ip).collect();
        routes.set_addresses(&addresses);
    }
    PlatformNetwork {
        routes,
        prefixes: snapshot.prefixes.map(|prefixes| {
            let mut nets: Vec<_> = prefixes
                .iter()
                .filter_map(|p| p.parse::<ipnet::IpNet>().ok())
                .map(|p| p.trunc())
                .collect();
            nets.sort_unstable();
            nets.dedup();
            nets
        }),
        dns_servers: snapshot
            .dns_servers
            .iter()
            .filter_map(|s| server(s))
            .collect(),
        kind: snapshot.kind.map(Into::into),
        wifi_name: snapshot.wifi_name.filter(|n| !n.is_empty()),
        subnets,
        captive_portal: snapshot.captive_portal,
        portal_url: snapshot.portal_url.filter(|u| !u.is_empty()),
        carrier: snapshot.carrier.filter(|c| !c.is_empty()),
        connection: snapshot.connection,
        unmetered: snapshot.unmetered,
    }
}

/// A prefix: an address and its length.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct Prefix {
    /// The address, such as `172.19.0.1` or `::`.
    pub address: String,
    /// Its prefix length.
    pub prefix_length: u8,
}

impl From<&ipnet::IpNet> for Prefix {
    fn from(net: &ipnet::IpNet) -> Self {
        Self {
            address: net.addr().to_string(),
            prefix_length: net.prefix_len(),
        }
    }
}

/// What to declare to the system for the configuration's `tun` inbound
/// (Android: `VpnService.Builder`). The fields mean what they mean for
/// `rivulet run` (docs/reference/config/index.md, "TUN 入站").
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct TunPlan {
    /// The inbound's name.
    pub name: String,
    /// `interface_name`, if set (Android: `setSession`).
    pub interface_name: Option<String>,
    /// The interface's addresses (`addAddress`).
    pub addresses: Vec<Prefix>,
    /// Its MTU (`setMtu`). On iOS at most 4064.
    pub mtu: u16,
    /// The configured `mtu` when it was lowered to the platform's limit.
    pub mtu_lowered_from: Option<u16>,
    /// The routes into the interface (`addRoute`): `route_address` minus
    /// `route_exclude_address` as the fewest prefixes, without multicast
    /// and broadcast. Empty without `auto_route`.
    pub routes: Vec<Prefix>,
    /// `route_address` alone (every address of the interface's families by
    /// default) and `route_exclude_address`, for a platform that takes
    /// exclusions itself (iOS: `includedRoutes` keeps the default route,
    /// `excludedRoutes` takes these). Empty without `auto_route`.
    pub included_routes: Vec<Prefix>,
    /// See [`TunPlan::included_routes`].
    pub excluded_routes: Vec<Prefix>,
    /// The name servers to give the system (`addDnsServer`). Empty without
    /// `system_dns`.
    pub dns_servers: Vec<String>,
    /// Families the interface carries no routes for may go around it
    /// (`allowFamily`): false with `strict_route`, which blocks them.
    pub allow_other_families: bool,
    /// Only these apps' traffic goes into the interface
    /// (`addAllowedApplication`).
    pub include_package: Vec<String>,
    /// These apps' traffic stays out of it (`addDisallowedApplication`).
    pub exclude_package: Vec<String>,
}

impl From<rivulet_engine::TunPlan> for TunPlan {
    fn from(plan: rivulet_engine::TunPlan) -> Self {
        Self {
            name: plan.tag,
            interface_name: plan.interface_name,
            addresses: plan.addresses.iter().map(Prefix::from).collect(),
            mtu: plan.mtu,
            mtu_lowered_from: plan.mtu_lowered_from,
            routes: plan.routes.iter().map(Prefix::from).collect(),
            included_routes: plan.included_routes.iter().map(Prefix::from).collect(),
            excluded_routes: plan.excluded_routes.iter().map(Prefix::from).collect(),
            dns_servers: plan.dns_servers.iter().map(ToString::to_string).collect(),
            allow_other_families: !plan.strict_route,
            include_package: plan.include_package,
            exclude_package: plan.exclude_package,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshots_become_default_routes() {
        let network = platform_network(NetworkSnapshot {
            interface: Some("wlan0".into()),
            ipv4_route: true,
            ipv4_gateway: Some("192.168.1.1".into()),
            ipv6_route: true,
            ipv6_gateway: None,
            addresses: vec![
                "192.168.1.20/24".into(),
                "fe80::1".into(),
                "2001:db8::20/64".into(),
                "bogus".into(),
                "10.9.8.7/x".into(),
            ],
            kind: Some(NetworkKind::Wifi),
            wifi_name: Some("Home".into()),
            prefixes: Some(occupied_network_prefixes(
                vec!["10.1.2.3/8".into(), "192.0.2.1/0".into()],
                vec!["::/0".into(), "128.0.0.0/1".into()],
            )),
            dns_servers: vec![
                "192.168.1.1".into(),
                "[2001:db8::53]:5353".into(),
                "x".into(),
            ],
            captive_portal: Some(true),
            portal_url: Some("http://wifi.example/login".into()),
            carrier: Some("46000".into()),
            connection: Some(7),
            unmetered: true,
        });
        assert_eq!(network.captive_portal, Some(true));
        assert_eq!(network.connection, Some(7));
        assert_eq!(network.carrier.as_deref(), Some("46000"));
        assert_eq!(
            network.portal_url.as_deref(),
            Some("http://wifi.example/login")
        );
        assert_eq!(
            network.prefixes,
            Some(vec![
                "0.0.0.0/0".parse().unwrap(),
                "10.0.0.0/8".parse().unwrap()
            ])
        );
        let v4 = network.routes.ipv4.as_ref().unwrap();
        assert_eq!(v4.name, "wlan0");
        assert_eq!(v4.gateway, Some("192.168.1.1".parse().unwrap()));
        assert_eq!(network.routes.ipv6.as_ref().unwrap().gateway, None);
        assert_eq!(
            network.routes.addresses,
            ["192.168.1.20".parse::<std::net::Ipv4Addr>().unwrap()]
        );
        assert!(network.routes.global_ipv6);
        assert_eq!(
            network.subnets,
            [
                "192.168.1.0/24".parse::<ipnet::IpNet>().unwrap(),
                "2001:db8::/64".parse().unwrap()
            ]
        );
        assert_eq!(
            network.kind,
            Some(rivulet_control::types::NetworkKind::Wifi)
        );
        assert_eq!(network.wifi_name.as_deref(), Some("Home"));
        assert_eq!(
            network.dns_servers,
            [
                "192.168.1.1:53".parse::<SocketAddr>().unwrap(),
                "[2001:db8::53]:5353".parse().unwrap()
            ]
        );
        // Offline: no routes, whatever else is said.
        let offline = platform_network(NetworkSnapshot {
            ipv4_route: true,
            addresses: vec!["10.0.0.2".into()],
            ..NetworkSnapshot::default()
        });
        assert_eq!(offline.routes, DefaultRoutes::default());
    }
}
