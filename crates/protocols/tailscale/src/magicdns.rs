//! MagicDNS names, the DNS servers the tailnet routes names to, the
//! destinations the endpoint claims and the exit node, derived from the
//! network map.
//!
//! The view is rebuilt on each network map change and swapped in whole;
//! the [`NameService`] and [`Claims`] handed to the engine read the current
//! one, so routing and DNS follow the tailnet without a new configuration.
use crate::{
    exit::{self, ExitProblem},
    key::NodePublic,
    netmap::Netmap,
    node::{peer_routes, unix_now, usable_peer},
    tailcfg::NodeId,
};
use arc_swap::ArcSwap;
use ipnet::IpNet;
use rivulet_core::{
    addr::DomainName,
    component::{Claims, Dialer, ForwardServer, NameLookup, NameService},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    net::IpAddr,
    sync::Arc,
};

/// A DNS server from the network map's `DNSConfig` (Go's
/// `dnstype.Resolver`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Resolver {
    /// `ip`, `ip:port` or a DNS-over-HTTPS URL.
    pub(crate) address: String,
    /// Addresses of the URL's host.
    pub(crate) bootstrap: Vec<IpAddr>,
    /// Still used while an exit node answers DNS (`UseWithExitNode`).
    pub(crate) with_exit_node: bool,
}

impl Resolver {
    fn list(value: Option<&serde_json::Value>) -> Vec<Self> {
        value
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .filter_map(|r| {
                let address = r.get("Addr")?.as_str()?.trim().to_owned();
                let bootstrap = r
                    .get("BootstrapResolution")
                    .and_then(|v| v.as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|ip| ip.as_str()?.parse().ok())
                    .collect();
                let with_exit_node = r
                    .get("UseWithExitNode")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                (!address.is_empty()).then_some(Self {
                    address,
                    bootstrap,
                    with_exit_node,
                })
            })
            .collect()
    }

    /// The server's IP address, when the address names one directly.
    fn ip(&self) -> Option<IpAddr> {
        let a = self.address.as_str();
        a.parse::<IpAddr>()
            .ok()
            .or_else(|| a.parse::<std::net::SocketAddr>().ok().map(|s| s.ip()))
            .or_else(|| {
                let rest = a
                    .strip_prefix("https://")
                    .or_else(|| a.strip_prefix("http://"))?;
                let host = rest.split('/').next()?;
                let host = host
                    .strip_prefix('[')
                    .and_then(|h| h.split(']').next())
                    .unwrap_or_else(|| host.rsplit_once(':').map_or(host, |(h, _)| h));
                host.parse().ok()
            })
    }
}

/// The exit node as the network map shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExitNode {
    /// What `exit_node` says.
    pub(crate) selector: String,
    /// The peer it names, if any.
    pub(crate) peer: Option<NodeId>,
    /// Why it cannot carry traffic now; `None` when it can.
    pub(crate) problem: Option<ExitProblem>,
}

impl ExitNode {
    pub(crate) fn usable(&self) -> bool {
        self.problem.is_none()
    }
}

/// What the network map says about names and routes.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct View {
    scope: Option<Arc<rivulet_core::component::TailnetMap>>,
    /// Fully qualified names (no final dot) to addresses: every node and
    /// the extra records.
    names: BTreeMap<String, Vec<IpAddr>>,
    reverse: BTreeMap<IpAddr, String>,
    /// Suffixes MagicDNS answers for.
    zones: Vec<String>,
    /// Search domains for single-label names.
    search: Vec<String>,
    /// Peer names, which the endpoint claims.
    peer_names: BTreeSet<String>,
    /// Peer addresses and accepted subnets, which the endpoint claims.
    pub(crate) prefixes: Vec<IpNet>,
    /// The tailnet's MagicDNS suffix.
    pub(crate) suffix: Option<String>,
    /// Suffixes the tailnet routes to DNS servers of its own (split DNS),
    /// longest first.
    routes: Vec<(String, Vec<Resolver>)>,
    /// The tailnet's default DNS servers (`Resolvers`, else
    /// `FallbackResolvers`).
    defaults: Vec<Resolver>,
    /// The configured exit node.
    pub(crate) exit: Option<ExitNode>,
}

/// The DoH URL of an exit node's peerAPI DNS proxy, when it runs one: a
/// peer of capability version 26 or later, or one listing the
/// `peerapi-dns-proxy` service (Go's `peerCanProxyDNS`), at the peerAPI
/// port of a family this node has (Go's `peerAPIBase`).
pub(crate) fn exit_doh(map: &Netmap, peer: &crate::tailcfg::Node) -> Option<String> {
    let services = &peer.hostinfo.services;
    let proxies = peer.cap >= 26
        || services
            .iter()
            .any(|s| s.proto == "peerapi-dns-proxy" && s.port >= 1);
    if !proxies {
        return None;
    }
    let port = |proto: &str| {
        services
            .iter()
            .find(|s| s.proto == proto && s.port != 0)
            .map(|s| s.port)
    };
    let mine = map.node.as_ref()?;
    let has = |v6: bool| mine.addresses.iter().any(|a| a.addr().is_ipv6() == v6);
    let theirs = |v6: bool| {
        peer.addresses
            .iter()
            .map(IpNet::addr)
            .find(|a| a.is_ipv6() == v6)
    };
    if has(false)
        && let (Some(port), Some(ip)) = (port("peerapi4"), theirs(false))
    {
        return Some(format!("http://{ip}:{port}/dns-query"));
    }
    if has(true)
        && let (Some(port), Some(ip)) = (port("peerapi6"), theirs(true))
    {
        return Some(format!("http://[{ip}]:{port}/dns-query"));
    }
    None
}

fn fqdn(name: &str) -> String {
    name.trim_end_matches('.').to_ascii_lowercase()
}

fn under(name: &str, zone: &str) -> bool {
    name == zone
        || name
            .strip_suffix(zone)
            .is_some_and(|head| head.ends_with('.'))
}

impl View {
    pub(crate) fn estimated_bytes(&self) -> usize {
        self.names
            .iter()
            .map(|(n, ips)| {
                n.capacity()
                    + ips.capacity() * size_of::<IpAddr>()
                    + size_of::<(String, Vec<IpAddr>)>()
            })
            .sum::<usize>()
            + self.reverse.len() * size_of::<(IpAddr, String)>()
            + self.prefixes.capacity() * size_of::<IpNet>()
            + self
                .peer_names
                .iter()
                .map(|n| n.capacity() + size_of::<String>())
                .sum::<usize>()
    }

    /// Builds the view of `map` for the node with key `me`, with
    /// `exit_node` the configured exit node.
    pub(crate) fn new(
        map: &Netmap,
        me: Option<&NodePublic>,
        accept_routes: bool,
        exit_node: Option<&str>,
    ) -> Self {
        let mut view = Self::default();
        let me = me.copied().unwrap_or_default();
        let now = unix_now();
        let add = |view: &mut Self, name: &str, addresses: Vec<IpAddr>| {
            let name = fqdn(name);
            if name.is_empty() {
                return;
            }
            for ip in &addresses {
                view.reverse.entry(*ip).or_insert_with(|| name.clone());
            }
            view.names.entry(name).or_default().extend(addresses);
        };
        if let Some(node) = &map.node {
            let name = fqdn(&node.name);
            view.suffix = name
                .split_once('.')
                .map(|(_, s)| s.to_owned())
                .filter(|s| !s.is_empty());
            add(
                &mut view,
                &name,
                node.addresses.iter().map(IpNet::addr).collect(),
            );
        }
        let mut nodes = BTreeMap::new();
        for peer in map.peers.values() {
            let node = rivulet_core::component::TailnetNode {
                id: peer.stable_key(),
                name: peer.display_name(),
            };
            for ip in &peer.addresses {
                nodes.entry(ip.addr()).or_insert_with(|| node.clone());
            }
            if peer.name.is_empty() {
                continue;
            }
            add(
                &mut view,
                &peer.name,
                peer.addresses.iter().map(IpNet::addr).collect(),
            );
            if usable_peer(peer, &me, now) {
                view.peer_names.insert(fqdn(&peer.name));
                view.prefixes.extend(peer_routes(peer, accept_routes));
            }
        }
        if let Some(dns) = &map.dns_config {
            for record in dns
                .get("ExtraRecords")
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
            {
                let (Some(name), Some(value)) = (
                    record.get("Name").and_then(|v| v.as_str()),
                    record.get("Value").and_then(|v| v.as_str()),
                ) else {
                    continue;
                };
                let kind = record.get("Type").and_then(|v| v.as_str()).unwrap_or("");
                if let Ok(ip) = value.parse::<IpAddr>()
                    && matches!(
                        (kind, ip),
                        ("" | "A", IpAddr::V4(_)) | ("" | "AAAA", IpAddr::V6(_))
                    )
                {
                    add(&mut view, name, vec![ip]);
                }
            }
            view.search = dns
                .get("Domains")
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
                .filter_map(|d| d.as_str().map(fqdn))
                .collect();
            // Routes without resolvers are handled by MagicDNS itself;
            // the others go to their resolvers.
            if let Some(routes) = dns.get("Routes").and_then(|v| v.as_object()) {
                for (suffix, resolvers) in routes {
                    let resolvers = Resolver::list(Some(resolvers));
                    if resolvers.is_empty() {
                        view.zones.push(fqdn(suffix));
                    } else {
                        view.routes.push((fqdn(suffix), resolvers));
                    }
                }
            }
            view.routes
                .sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(&b.0)));
            view.defaults = Resolver::list(dns.get("Resolvers"));
            if view.defaults.is_empty() {
                view.defaults = Resolver::list(dns.get("FallbackResolvers"));
            }
        }
        view.exit = exit_node.map(|selector| {
            let chosen = exit::choose(map, selector, &me, now);
            ExitNode {
                selector: selector.to_owned(),
                peer: exit::find(map, selector).map(|p| p.id),
                problem: chosen.err(),
            }
        });
        // An exit node that proxies DNS answers everything, as in Go's
        // client: the default servers become its peerAPI's DoH (unless some
        // are marked to stay with an exit node), and only split DNS routes
        // marked so stay.
        let proxy = view
            .exit
            .as_ref()
            .filter(|e| e.usable())
            .and_then(|e| map.peers.get(&e.peer?))
            .and_then(|peer| exit_doh(map, peer));
        if let Some(url) = proxy {
            let kept: Vec<Resolver> = view
                .defaults
                .iter()
                .filter(|r| r.with_exit_node)
                .cloned()
                .collect();
            view.defaults = if kept.is_empty() {
                vec![Resolver {
                    address: url,
                    bootstrap: Vec::new(),
                    with_exit_node: true,
                }]
            } else {
                kept
            };
            for (_, resolvers) in &mut view.routes {
                resolvers.retain(|r| r.with_exit_node);
            }
            view.routes.retain(|(_, resolvers)| !resolvers.is_empty());
        }
        if let Some(suffix) = &view.suffix {
            view.zones.push(suffix.clone());
        }
        view.zones.sort();
        view.zones.dedup();
        let mut zones: Vec<_> = view
            .zones
            .iter()
            .chain(view.routes.iter().map(|(suffix, _)| suffix))
            .filter(|s| !s.is_empty())
            .cloned()
            .collect();
        zones.sort();
        zones.dedup();
        let mut dns_names: BTreeSet<_> = view.names.keys().cloned().collect();
        for ip in view.reverse.keys() {
            let name = match ip {
                IpAddr::V4(ip) => {
                    let [a, b, c, d] = ip.octets();
                    format!("{d}.{c}.{b}.{a}.in-addr.arpa")
                }
                IpAddr::V6(ip) => {
                    let mut name = String::with_capacity(72);
                    use std::fmt::Write;
                    for byte in ip.octets().into_iter().rev() {
                        let _ = write!(name, "{:x}.{:x}.", byte & 15, byte >> 4);
                    }
                    name.push_str("ip6.arpa");
                    name
                }
            };
            dns_names.insert(name);
        }
        view.scope = Some(Arc::new(rivulet_core::component::TailnetMap {
            live: true,
            usable: true,
            networks: view.prefixes.clone(),
            peers: view.peer_names.clone(),
            zones,
            dns_names,
            nodes,
        }));
        view
    }

    #[cfg(test)]
    pub(crate) fn scope(&self) -> Option<&rivulet_core::component::TailnetMap> {
        self.scope.as_deref()
    }

    /// There is no control connection: the map is the last known one.
    pub(crate) fn disconnected(&mut self) {
        if let Some(scope) = &mut self.scope {
            Arc::make_mut(scope).live = false;
        }
    }

    /// The node may not use the tailnet: what `previous` claimed stays
    /// claimed, and is refused.
    pub(crate) fn retain_last_scope(&mut self, previous: &View) {
        self.scope = previous.scope.clone();
        if let Some(scope) = &mut self.scope
            && scope.usable
        {
            let scope = Arc::make_mut(scope);
            scope.live = false;
            scope.usable = false;
        }
    }

    fn owns(&self, name: &str) -> bool {
        self.names.contains_key(name) || self.zones.iter().any(|z| under(name, z))
    }

    /// The servers for a name MagicDNS does not answer: those of the
    /// longest route suffix it lies under, else the defaults if `defaults`.
    fn resolvers(&self, name: &str, defaults: bool) -> &[Resolver] {
        if self.owns(name) {
            return &[];
        }
        match self.routes.iter().find(|(suffix, _)| under(name, suffix)) {
            Some((_, resolvers)) => resolvers,
            None if defaults => &self.defaults,
            None => &[],
        }
    }

    /// Whether the tailnet carries packets for `ip`: a peer or accepted
    /// subnet, or anything while an exit node is in use.
    pub(crate) fn carries(&self, ip: IpAddr) -> bool {
        self.prefixes.iter().any(|net| net.contains(&ip))
            || self.exit.as_ref().is_some_and(ExitNode::usable)
    }

    fn lookup(&self, name: &DomainName, search: bool) -> NameLookup {
        let found = |full: &str| {
            // The server chose the search domains too, valid or not.
            Some(NameLookup::Found {
                addresses: self.names.get(full)?.clone(),
                name: DomainName::new(full).ok()?,
            })
        };
        let name = name.as_str();
        if let Some(answer) = found(name) {
            return answer;
        }
        if search && !name.contains('.') {
            for domain in &self.search {
                if let Some(answer) = found(&format!("{name}.{domain}")) {
                    return answer;
                }
            }
        }
        if self.owns(name) {
            NameLookup::NotFound
        } else {
            NameLookup::NotOwned
        }
    }
}

/// The current view, shared by the endpoint and the services it hands out.
#[derive(Debug, Default)]
pub(crate) struct Tailnet(ArcSwap<View>);

impl Tailnet {
    pub(crate) fn set(&self, view: View) {
        if **self.0.load() != view {
            self.0.store(Arc::new(view));
        }
    }
    pub(crate) fn load(&self) -> Arc<View> {
        self.0.load_full()
    }
}

/// MagicDNS for the `tailscale` DNS server. Names it forwards to a server
/// the tailnet carries packets for go through `tailnet`, the endpoint.
pub(crate) struct MagicDns {
    pub(crate) view: Arc<Tailnet>,
    pub(crate) tailnet: Option<Arc<dyn Dialer>>,
}

impl fmt::Debug for MagicDns {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MagicDns").finish_non_exhaustive()
    }
}

impl MagicDns {
    /// Names only, for lookups that never forward.
    pub(crate) fn names(view: Arc<Tailnet>) -> Self {
        Self {
            view,
            tailnet: None,
        }
    }
}

impl NameService for MagicDns {
    fn tailnet_map(&self) -> Option<Arc<rivulet_core::component::TailnetMap>> {
        self.view.load().scope.clone()
    }
    fn lookup(&self, name: &DomainName, search: bool) -> NameLookup {
        self.view.load().lookup(name, search)
    }
    fn reverse(&self, ip: IpAddr) -> Option<DomainName> {
        let view = self.view.load();
        let name = view.reverse.get(&ip)?;
        DomainName::new(name).ok()
    }
    fn owns(&self, name: &DomainName) -> bool {
        self.view.load().owns(name.as_str())
    }
    fn forward(&self, name: &DomainName, defaults: bool) -> Vec<ForwardServer> {
        let view = self.view.load();
        view.resolvers(name.as_str(), defaults)
            .iter()
            .map(|r| ForwardServer {
                address: r.address.clone(),
                bootstrap: r.bootstrap.clone(),
                dialer: self.tailnet.clone().filter(|_| {
                    r.ip()
                        .or(r.bootstrap.first().copied())
                        .is_some_and(|ip| view.carries(ip))
                }),
            })
            .collect()
    }
}

/// What the endpoint claims for `preferred_by`: peers' addresses, accepted
/// subnets and peers' MagicDNS names.
#[derive(Debug)]
pub(crate) struct Claimed(pub(crate) Arc<Tailnet>);

impl Claims for Claimed {
    fn tailnet_map(&self) -> Option<Arc<rivulet_core::component::TailnetMap>> {
        self.0.load().scope.clone()
    }
    fn claims_ip(&self, ip: IpAddr) -> bool {
        self.0.load().prefixes.iter().any(|net| net.contains(&ip))
    }
    fn claims_domain(&self, name: &DomainName) -> bool {
        self.0.load().peer_names.contains(name.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tailcfg::{MapResponse, Node};

    fn map() -> Netmap {
        let response: MapResponse = serde_json::from_value(serde_json::json!({
            "Node": {"ID": 1, "Name": "me.tailnet.example.", "Key": format!("nodekey:{}", "01".repeat(32)),
                     "Addresses": ["100.64.0.1/32", "fd7a:115c:a1e0::1/128"]},
            "Peers": [
                {"ID": 2, "Name": "Peer.tailnet.example.", "Key": format!("nodekey:{}", "02".repeat(32)),
                 "Addresses": ["100.64.0.2/32", "fd7a:115c:a1e0::2/128"],
                 "AllowedIPs": ["100.64.0.2/32", "fd7a:115c:a1e0::2/128", "192.168.1.0/24", "0.0.0.0/0"],
                 "PrimaryRoutes": ["192.168.1.0/24"]},
                {"ID": 3, "Name": "old.tailnet.example.", "Key": format!("nodekey:{}", "03".repeat(32)),
                 "Addresses": ["100.64.0.3/32"], "Expired": true}
            ],
            "DNSConfig": {
                "Domains": ["tailnet.example"],
                "Routes": {"100.100.in-addr.arpa": [], "corp.example": [{"Addr": "10.0.0.53"}]},
                "ExtraRecords": [{"Name": "db.tailnet.example", "Value": "100.64.0.9"},
                                 {"Name": "bad.tailnet.example", "Type": "AAAA", "Value": "100.64.0.9"}]
            }
        }))
        .unwrap();
        let mut map = Netmap::default();
        map.apply(response, 0);
        map
    }

    fn name(s: &str) -> DomainName {
        DomainName::new(s).unwrap()
    }

    #[test]
    fn names_follow_the_netmap() {
        let tailnet = Arc::new(Tailnet::default());
        let me = NodePublic([1; 32]);
        tailnet.set(View::new(&map(), Some(&me), false, None));
        let dns = MagicDns::names(tailnet.clone());
        assert!(matches!(dns.lookup(&name("peer.tailnet.example"), false),
            NameLookup::Found { addresses, .. } if addresses.len() == 2));
        assert!(
            matches!(dns.lookup(&name("peer"), true), NameLookup::Found { name, .. } if name.as_str() == "peer.tailnet.example")
        );
        assert_eq!(dns.lookup(&name("peer"), false), NameLookup::NotOwned);
        assert_eq!(
            dns.lookup(&name("gone.tailnet.example"), false),
            NameLookup::NotFound
        );
        assert_eq!(
            dns.lookup(&name("example.com"), false),
            NameLookup::NotOwned
        );
        assert_eq!(
            dns.lookup(&name("x.corp.example"), false),
            NameLookup::NotOwned,
            "forwarded routes are not ours"
        );
        assert!(matches!(dns.lookup(&name("db.tailnet.example"), false),
            NameLookup::Found { addresses, .. } if addresses == ["100.64.0.9".parse::<IpAddr>().unwrap()]));
        assert_eq!(
            dns.lookup(&name("bad.tailnet.example"), false),
            NameLookup::NotFound
        );
        assert_eq!(
            dns.reverse("100.64.0.2".parse().unwrap()).unwrap().as_str(),
            "peer.tailnet.example"
        );
        assert!(dns.owns(&name("1.2.100.100.in-addr.arpa")));
        assert_eq!(tailnet.load().suffix.as_deref(), Some("tailnet.example"));

        // A name under a search domain that is none belongs to nothing.
        let mut odd = map();
        let domain = "x".repeat(300);
        let dns_config = serde_json::json!({"DNSConfig": {
            "Domains": [domain.clone()],
            "ExtraRecords": [{"Name": format!("db.{domain}"), "Value": "100.64.0.9"}],
        }});
        odd.apply(serde_json::from_value(dns_config).unwrap(), 0);
        let odd_net = Arc::new(Tailnet::default());
        odd_net.set(View::new(&odd, Some(&me), false, None));
        assert_eq!(
            MagicDns::names(odd_net).lookup(&name("db"), true),
            NameLookup::NotOwned
        );

        // Flows to a peer's address are grouped under it.
        let scope = tailnet.load().scope.clone().unwrap();
        for ip in ["100.64.0.2", "fd7a:115c:a1e0::2"] {
            let node = &scope.nodes[&ip.parse::<IpAddr>().unwrap()];
            assert_eq!(
                (node.id.as_str(), node.name.as_str()),
                ("2", "Peer.tailnet.example")
            );
        }
        assert!(
            !scope
                .nodes
                .contains_key(&"100.64.0.1".parse::<IpAddr>().unwrap())
        );

        let claims = Claimed(tailnet.clone());
        assert!(claims.claims_ip("100.64.0.2".parse().unwrap()));
        assert!(claims.claims_ip("fd7a:115c:a1e0::2".parse().unwrap()));
        assert!(
            !claims.claims_ip("192.168.1.10".parse().unwrap()),
            "routes not accepted"
        );
        assert!(
            !claims.claims_ip("100.64.0.3".parse().unwrap()),
            "expired peer"
        );
        assert!(
            !claims.claims_ip("100.64.0.1".parse().unwrap()),
            "not ourselves"
        );
        assert!(claims.claims_domain(&name("peer.tailnet.example")));
        assert!(!claims.claims_domain(&name("me.tailnet.example")));

        // Accepting routes claims the subnet but never the exit route.
        tailnet.set(View::new(&map(), Some(&me), true, None));
        assert!(claims.claims_ip("192.168.1.10".parse().unwrap()));
        assert!(!claims.claims_ip("8.8.8.8".parse().unwrap()));

        // A peer removed from the map is no longer claimed.
        let mut smaller = map();
        smaller.peers.remove(&2);
        smaller.node = Some(Node {
            name: "me.tailnet.example.".into(),
            ..Node::default()
        });
        tailnet.set(View::new(&smaller, Some(&me), true, None));
        assert!(!claims.claims_ip("100.64.0.2".parse().unwrap()));
        assert_eq!(
            dns.lookup(&name("peer.tailnet.example"), false),
            NameLookup::NotFound
        );
    }

    struct Nowhere(rivulet_core::component::Capabilities);
    impl Dialer for Nowhere {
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
            unreachable!()
        }
        fn open_datagrams<'a>(
            &'a self,
            _: &'a rivulet_core::flow::FlowContext,
        ) -> rivulet_core::component::BoxFuture<
            'a,
            Result<rivulet_core::datagram::DatagramSession, rivulet_core::error::FlowError>,
        > {
            unreachable!()
        }
    }

    #[test]
    fn split_dns_and_default_resolvers() {
        let mut map = map();
        let dns = map.dns_config.as_mut().unwrap();
        dns["Routes"]["internal.example."] = serde_json::json!([{"Addr": "100.64.0.2:5353"}]);
        dns["Routes"]["a.corp.example"] = serde_json::json!([
            {"Addr": "https://dns.corp.example/dns-query", "BootstrapResolution": ["192.168.1.53"]}
        ]);
        dns["FallbackResolvers"] = serde_json::json!([{"Addr": "9.9.9.9"}]);
        let tailnet = Arc::new(Tailnet::default());
        let me = NodePublic([1; 32]);
        tailnet.set(View::new(&map, Some(&me), false, None));
        let dns = MagicDns {
            view: tailnet.clone(),
            tailnet: Some(Arc::new(Nowhere(rivulet_core::component::Capabilities {
                tcp: true,
                udp: rivulet_core::component::UdpSupport::Native,
                multiplexed: false,
                requires_privilege: false,
            }))),
        };
        let ask = |n: &str, defaults: bool| -> Vec<(String, bool)> {
            dns.forward(&name(n), defaults)
                .into_iter()
                .map(|s| (s.address, s.dialer.is_some()))
                .collect()
        };
        assert_eq!(
            dns.lookup(&name("x.corp.example"), false),
            NameLookup::NotOwned
        );
        assert_eq!(
            ask("x.corp.example", false),
            [("10.0.0.53".to_owned(), false)]
        );
        assert_eq!(
            ask("b.a.corp.example", false),
            [("https://dns.corp.example/dns-query".to_owned(), false)],
            "the longest suffix wins"
        );
        assert_eq!(
            ask("db.internal.example", false),
            [("100.64.0.2:5353".to_owned(), true)],
            "a server on a peer goes through the tailnet"
        );
        assert!(ask("example.com", false).is_empty());
        assert_eq!(ask("example.com", true), [("9.9.9.9".to_owned(), false)]);
        assert!(
            ask("peer.tailnet.example", true).is_empty(),
            "MagicDNS answers it"
        );
        // With the subnet accepted, the server inside it is reached through
        // the tailnet; with an exit node, every server is.
        tailnet.set(View::new(&map, Some(&me), true, None));
        assert_eq!(
            ask("b.a.corp.example", false),
            [("https://dns.corp.example/dns-query".to_owned(), true)]
        );
        assert_eq!(ask("example.com", true), [("9.9.9.9".to_owned(), false)]);
        tailnet.set(View::new(&map, Some(&me), false, Some("peer")));
        let view = tailnet.load();
        let exit = view.exit.as_ref().unwrap();
        assert!(exit.usable() && exit.peer == Some(2), "{exit:?}");
        assert_eq!(ask("example.com", true), [("9.9.9.9".to_owned(), true)]);
        tailnet.set(View::new(&map, Some(&me), false, Some("old")));
        assert_eq!(
            tailnet.load().exit.as_ref().unwrap().problem,
            Some(ExitProblem::Unreachable)
        );

        // An exit node that proxies DNS answers the default names over its
        // peerAPI; split DNS routes not marked to stay go away.
        let peer = map.peers.get_mut(&2).unwrap();
        peer.hostinfo.services = vec![
            crate::tailcfg::Service {
                proto: "peerapi4".into(),
                port: 41112,
                ..Default::default()
            },
            crate::tailcfg::Service {
                proto: "peerapi-dns-proxy".into(),
                port: 1,
                ..Default::default()
            },
        ];
        let dns_config = map.dns_config.as_mut().unwrap();
        dns_config["Routes"]["kept.example"] =
            serde_json::json!([{"Addr": "10.9.9.9", "UseWithExitNode": true}]);
        tailnet.set(View::new(&map, Some(&me), false, Some("peer")));
        assert_eq!(
            ask("example.com", true),
            [("http://100.64.0.2:41112/dns-query".to_owned(), true)]
        );
        assert!(ask("x.corp.example", false).is_empty(), "route dropped");
        assert_eq!(
            ask("a.kept.example", false),
            [("10.9.9.9".to_owned(), true)]
        );
        // Resolvers marked to stay replace the peerAPI.
        let dns_config = map.dns_config.as_mut().unwrap();
        dns_config["FallbackResolvers"] =
            serde_json::json!([{"Addr": "9.9.9.9", "UseWithExitNode": true}]);
        tailnet.set(View::new(&map, Some(&me), false, Some("peer")));
        assert_eq!(ask("example.com", true), [("9.9.9.9".to_owned(), true)]);
    }
}
