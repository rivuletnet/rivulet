//! The server abstraction, its build context and the registered server types.
use crate::fakeip::{FakeIpStore, FakeIpUpstream};
use crate::{
    cache::Cache,
    client,
    group::{GroupReport, GroupUpstream},
    settings::{self, AcceptMode, Bootstrap, CachePolicy, Host, Kind, Settings},
    system::{OsSource, SystemSource},
};
use hickory_proto::op::Message;
use rivulet_config::rules::Condition;
use rivulet_core::{
    component::{
        BoxFuture, BuildContext, BuildError, Capabilities, ComponentKind, ComponentRef,
        SettingsError, SettingsFactory, UdpSupport, ValidatedSettings,
    },
    error::FlowError,
    tag::Tag,
};
use rivulet_route::RuleSet;
use rivulet_transport::EgressPolicy;
use serde::Serialize;
use std::{collections::BTreeMap, fmt, sync::Arc};

pub use crate::message::Question;

/// Path selected dynamically by an endpoint-backed DNS server.
#[derive(Clone, Debug)]
pub struct AnswerPath {
    /// Local answer, direct socket, configured outbound or endpoint tag.
    pub egress: String,
    /// Actual resolver when the endpoint forwarded the question.
    pub address: Option<String>,
    /// Whether the upstream transport encrypted the query.
    pub encrypted: bool,
}

/// Result of one upstream exchange.
#[derive(Debug)]
pub struct Exchange {
    /// Runtime path when the configured server can answer in more than one way.
    pub path: Option<Arc<AnswerPath>>,
    /// The upstream's response, or why none was obtained.
    pub result: Result<Message, FlowError>,
    /// For a server group, how each member answered.
    pub group: Option<GroupReport>,
}
impl Exchange {
    /// An exchange of a single server.
    pub fn single(result: Result<Message, FlowError>) -> Self {
        Self {
            result,
            path: None,
            group: None,
        }
    }
}

/// A configured DNS server: sends one question and returns the response.
///
/// Implementations validate that the response answers the question. Caching
/// happens above this layer, keyed by the server's tag.
pub trait Upstream: Send + Sync + 'static {
    /// Static description used by explanations and leak reports.
    fn info(&self) -> &ServerInfo;
    /// Whether the transport outbound is chosen by routing policy for this server.
    fn routes_by_policy(&self) -> bool {
        false
    }
    /// Queries the server once, including retries and fallbacks it owns.
    fn exchange<'a>(&'a self, question: &'a Question) -> BoxFuture<'a, Exchange>;
    /// Drops connections and rereads system configuration after a network
    /// change. The default does nothing.
    fn reset(&self) {}
    /// Names the server claims, for `preferred_by` in DNS rules. The
    /// default claims none.
    fn claims(&self) -> Option<Arc<dyn rivulet_core::component::Claims>> {
        None
    }
}

/// Server type as configured.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerKind {
    /// Plain DNS over UDP, with TCP for truncated answers.
    Udp,
    /// Plain DNS over TCP.
    Tcp,
    /// DNS over TLS.
    Dot,
    /// DNS over HTTPS (HTTP/2).
    Doh,
    /// The operating system's configured name servers, queried over UDP.
    System,
    /// Concurrent members with answer validation.
    Group,
    /// Addresses from reserved ranges, mapped back to the name on connection.
    FakeIp,
    /// Names an endpoint knows: Tailscale's MagicDNS.
    Tailscale,
}
impl ServerKind {
    /// Whether queries leave the process encrypted.
    pub fn encrypted(self) -> bool {
        matches!(self, Self::Dot | Self::Doh)
    }
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "udp" => Self::Udp,
            "tcp" => Self::Tcp,
            "dot" => Self::Dot,
            "doh" => Self::Doh,
            "system" => Self::System,
            "group" => Self::Group,
            "fakeip" => Self::FakeIp,
            "tailscale" => Self::Tailscale,
            _ => return None,
        })
    }
}

/// Configuration-level description of a server, available before it is built.
#[derive(Clone, Debug, Serialize)]
pub struct ServerSpec {
    /// Server type.
    pub kind: ServerKind,
    /// Configured address: IP or host name, and port. None for system and groups.
    pub address: Option<String>,
    /// Host name that needs a bootstrap, if the address is not numeric.
    #[serde(skip)]
    pub domain: Option<rivulet_core::addr::DomainName>,
    /// Bootstrap server tag, when the bootstrap is another server.
    pub bootstrap_server: Option<Tag>,
    /// Whether a bootstrap (addresses or server) is configured.
    pub has_bootstrap: bool,
    /// Group members, in order.
    pub members: Vec<Tag>,
    /// Group fallback.
    pub otherwise: Option<Tag>,
    /// The group's `accept` condition.
    #[serde(skip)]
    pub accept: Option<(AcceptMode, Condition)>,
    /// Cache behavior.
    pub cache: CachePolicy,
}
impl ServerSpec {
    /// Whether queries leave the process encrypted.
    pub fn encrypted(&self) -> bool {
        self.kind.encrypted()
    }
    /// Whether the group's `accept` condition rejects answers made of private
    /// addresses, as answers for LAN names such as a router's management page
    /// are. Probes one address of each private range (`10/8`, `172.16/12`,
    /// `192.168/16`, `fc00::/7`); `rule_sets` supplies the sets the condition
    /// references. False for servers without a condition.
    pub fn rejects_private(&self, rule_sets: &BTreeMap<Tag, RuleSet>) -> bool {
        let Some((mode, condition)) = &self.accept else {
            return false;
        };
        crate::group::rejects_private(*mode, condition, rule_sets)
    }
}

/// Effective ranges of an explicit FakeIP server, including its defaults.
pub fn fakeip_ranges(settings: &ValidatedSettings) -> Option<crate::FakeIpRanges> {
    match &settings.downcast_ref::<Settings>()?.kind {
        Kind::FakeIp(fake) => Some(fake.ranges),
        _ => None,
    }
}

/// Describes validated settings produced by one of this crate's factories.
pub fn describe(settings: &ValidatedSettings) -> Option<ServerSpec> {
    let s = settings.downcast_ref::<Settings>()?;
    let (kind, remote, members, otherwise) = match &s.kind {
        Kind::Udp(r) => (ServerKind::Udp, Some(r), vec![], None),
        Kind::Tcp(r) => (ServerKind::Tcp, Some(r), vec![], None),
        Kind::Dot(r, _) => (ServerKind::Dot, Some(r), vec![], None),
        Kind::Doh(r, _, _) => (ServerKind::Doh, Some(r), vec![], None),
        Kind::System => (ServerKind::System, None, vec![], None),
        Kind::FakeIp(_) => (ServerKind::FakeIp, None, vec![], None),
        Kind::Tailscale(_) => (ServerKind::Tailscale, None, vec![], None),
        Kind::Group(g) => (
            ServerKind::Group,
            None,
            g.servers.clone(),
            g.otherwise.clone(),
        ),
    };
    let accept = match &s.kind {
        Kind::Group(g) => g.accept.clone(),
        _ => None,
    };
    Some(ServerSpec {
        kind,
        address: remote.map(|r| match &r.host {
            Host::Ip(ip) if ip.is_ipv6() => format!("[{ip}]:{}", r.port),
            host => format!("{host}:{}", r.port),
        }),
        domain: remote.and_then(|r| match &r.host {
            Host::Domain(d) => Some(d.clone()),
            Host::Ip(_) => None,
        }),
        bootstrap_server: remote.and_then(|r| match &r.bootstrap {
            Some(Bootstrap::Server(tag)) => Some(tag.clone()),
            _ => None,
        }),
        has_bootstrap: remote.is_some_and(|r| r.bootstrap.is_some()),
        members,
        otherwise,
        accept,
        cache: s.cache,
    })
}

/// Runtime description of a built server.
#[derive(Clone, Debug, Serialize)]
pub struct ServerInfo {
    /// Configured tag.
    #[serde(rename = "name")]
    pub tag: Tag,
    /// Server type.
    pub kind: ServerKind,
    /// Configured address, if the type has one.
    pub address: Option<String>,
    /// Explicit outbound for this server, if configured.
    pub detour: Option<Tag>,
    /// Cache behavior.
    pub cache: CachePolicy,
    /// Client subnet sent with queries, part of the cache key.
    #[serde(serialize_with = "subnet_str")]
    pub client_subnet: Option<ipnet::IpNet>,
}
fn subnet_str<S: serde::Serializer>(net: &Option<ipnet::IpNet>, s: S) -> Result<S::Ok, S::Error> {
    match net {
        Some(net) => s.serialize_str(&net.to_string()),
        None => s.serialize_none(),
    }
}
impl ServerInfo {
    /// Whether queries leave the process encrypted.
    pub fn encrypted(&self) -> bool {
        self.kind.encrypted()
    }
    /// Whether queries leave the process in plaintext without a proxy.
    pub fn plaintext_direct(&self) -> bool {
        !self.encrypted()
            && self.detour.is_none()
            && !matches!(
                self.kind,
                ServerKind::Group | ServerKind::FakeIp | ServerKind::Tailscale
            )
    }
}

/// Tests a platform answer against the local tunnel and active FakeIP pools.
pub type AddressGuard = Arc<dyn Fn(std::net::IpAddr) -> bool + Send + Sync>;
/// Told the addresses a system server answered a name with.
pub type AnswerObserver =
    Arc<dyn Fn(&rivulet_core::addr::DomainName, &[std::net::IpAddr]) + Send + Sync>;

/// Dependencies a DNS server receives when built.
#[derive(Clone)]
#[non_exhaustive]
pub struct ServerContext {
    /// The server's tag, used as the cache namespace.
    pub tag: Tag,
    /// Rejects platform DNS answers that lead back into the engine.
    pub platform_dns_guard: Option<AddressGuard>,
    /// Told the addresses the network's DNS answers with, by `system`
    /// servers.
    pub network_answers: Option<AnswerObserver>,
    /// Configured detour. When absent, the engine supplies a policy-routed dialer to remote servers.
    pub detour: Option<Tag>,
    /// The detour is a group. What it can carry changes with its members,
    /// so it is found out by each query and not when the server is built.
    pub detour_is_group: bool,
    /// Dialer, buffers and lifetime.
    pub build: BuildContext,
    /// Separate transport for queries resolving a node or WireGuard peer.
    pub node_dialer: Option<Arc<dyn rivulet_core::component::Dialer>>,
    /// Socket policy for the system server's own sockets, normally binding the
    /// physical interface.
    pub egress: EgressPolicy,
    /// Shared answer cache, used for bootstrap lookups.
    pub cache: Cache,
    /// Servers built earlier: bootstrap servers and group members.
    pub servers: BTreeMap<Tag, Arc<dyn Upstream>>,
    /// Rule sets available to group accept conditions.
    pub rule_sets: Arc<BTreeMap<Tag, RuleSet>>,
    /// The address store `fakeip` servers allocate from, shared with whoever
    /// maps connections back to names.
    pub fakeip: Option<Arc<FakeIpStore>>,
    /// Directory for data worth keeping across restarts, such as the FakeIP
    /// mapping.
    pub cache_dir: Option<std::path::PathBuf>,
    /// Name services of the endpoints, by tag, for servers that answer from
    /// one (`tailscale`).
    pub names: BTreeMap<Tag, Arc<dyn rivulet_core::component::NameService>>,
}
impl ServerContext {
    /// Supplies the dependencies of one server.
    pub fn new(tag: Tag, detour: Option<Tag>, build: BuildContext, cache: Cache) -> Self {
        Self {
            tag,
            detour,
            detour_is_group: false,
            build,
            node_dialer: None,
            platform_dns_guard: None,
            network_answers: None,
            egress: EgressPolicy::default(),
            cache,
            servers: BTreeMap::new(),
            rule_sets: Arc::default(),
            fakeip: None,
            cache_dir: None,
            names: BTreeMap::new(),
        }
    }
    /// Makes the endpoints' name services available, by tag.
    pub fn with_names(
        mut self,
        names: BTreeMap<Tag, Arc<dyn rivulet_core::component::NameService>>,
    ) -> Self {
        self.names = names;
        self
    }
    /// Sets the FakeIP store and the directory its mapping persists in.
    pub fn with_fakeip(
        mut self,
        store: Arc<FakeIpStore>,
        cache_dir: Option<std::path::PathBuf>,
    ) -> Self {
        self.fakeip = Some(store);
        self.cache_dir = cache_dir;
        self
    }
    /// Sets the socket policy used by the system server.
    pub fn with_egress(mut self, egress: EgressPolicy) -> Self {
        self.egress = egress;
        self
    }
    /// Makes previously built servers available as bootstraps and members.
    pub fn with_servers(mut self, servers: BTreeMap<Tag, Arc<dyn Upstream>>) -> Self {
        self.servers = servers;
        self
    }
    /// Makes rule sets available to accept conditions.
    pub fn with_rule_sets(mut self, sets: Arc<BTreeMap<Tag, RuleSet>>) -> Self {
        self.rule_sets = sets;
        self
    }
    pub(crate) fn server(&self, tag: &Tag) -> Result<Arc<dyn Upstream>, BuildError> {
        self.servers
            .get(tag)
            .cloned()
            .ok_or_else(|| format!("DNS server '{tag}' is not built yet").into())
    }
    pub(crate) fn info(&self, kind: ServerKind, settings: &Settings) -> ServerInfo {
        let spec = describe_settings(settings);
        ServerInfo {
            tag: self.tag.clone(),
            kind,
            address: spec.address,
            detour: self.detour.clone(),
            cache: settings.cache,
            client_subnet: settings.client_subnet,
        }
    }
}
impl fmt::Debug for ServerContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerContext")
            .field("tag", &self.tag)
            .field("detour", &self.detour)
            .field("servers", &self.servers.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

fn describe_settings(settings: &Settings) -> ServerSpec {
    let boxed: ValidatedSettings = Box::new(settings.clone());
    describe(&boxed).expect("settings type")
}

/// Factory for a DNS server type.
pub trait ServerFactory: SettingsFactory {
    /// Builds a server. Referenced servers must already be in `ctx.servers`.
    fn build(
        &self,
        settings: &ValidatedSettings,
        ctx: ServerContext,
    ) -> Result<Arc<dyn Upstream>, BuildError>;
}

/// The factory of one server type.
pub struct Factory {
    kind: ServerKind,
    name: &'static str,
    system: Arc<dyn SystemSource>,
}
impl fmt::Debug for Factory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Factory").field("type", &self.name).finish()
    }
}
impl Factory {
    /// Returns the factory for a type name: `udp`, `tcp`, `dot`, `doh`,
    /// `system`, `group` or `fakeip`.
    pub fn new(name: &str) -> Option<Self> {
        let kind = ServerKind::parse(name)?;
        let name = match kind {
            ServerKind::Udp => "udp",
            ServerKind::Tcp => "tcp",
            ServerKind::Dot => "dot",
            ServerKind::Doh => "doh",
            ServerKind::System => "system",
            ServerKind::Group => "group",
            ServerKind::FakeIp => "fakeip",
            ServerKind::Tailscale => "tailscale",
        };
        Some(Self {
            kind,
            name,
            system: Arc::new(OsSource::default()),
        })
    }
    /// The system server factory reading configuration from `source`.
    pub fn system(source: Arc<dyn SystemSource>) -> Self {
        Self {
            kind: ServerKind::System,
            name: "system",
            system: source,
        }
    }
}

/// Factories for every supported server type; `system` reads the OS configuration.
pub fn factories() -> Vec<Arc<dyn ServerFactory>> {
    [
        "udp",
        "tcp",
        "dot",
        "doh",
        "system",
        "group",
        "fakeip",
        "tailscale",
    ]
    .into_iter()
    .map(|name| Arc::new(Factory::new(name).expect("known type")) as Arc<dyn ServerFactory>)
    .collect()
}

impl SettingsFactory for Factory {
    fn type_name(&self) -> &'static str {
        self.name
    }
    fn validate(
        &self,
        settings: &serde_json::Value,
    ) -> Result<ValidatedSettings, Vec<SettingsError>> {
        settings::parse(self.name, settings).map(|s| Box::new(s) as ValidatedSettings)
    }
    fn capabilities(&self, _: &ValidatedSettings) -> Capabilities {
        // What the server needs from its detour.
        let (tcp, udp) = match self.kind {
            // A tailscale server forwards over UDP (TCP for truncated
            // answers) or HTTPS to servers outside the tailnet.
            ServerKind::Udp | ServerKind::System | ServerKind::Tailscale => {
                (true, UdpSupport::Native)
            }
            ServerKind::Tcp | ServerKind::Dot | ServerKind::Doh => (true, UdpSupport::None),
            ServerKind::Group | ServerKind::FakeIp => (false, UdpSupport::None),
        };
        Capabilities {
            tcp,
            udp,
            multiplexed: matches!(
                self.kind,
                ServerKind::Tcp | ServerKind::Dot | ServerKind::Doh
            ),
            requires_privilege: false,
        }
    }
    fn effective_fields(
        &self,
        settings: &ValidatedSettings,
    ) -> Vec<(&'static str, rivulet_core::component::FactValue)> {
        use rivulet_core::component::FactValue;
        let Some(s) = settings.downcast_ref::<Settings>() else {
            return Vec::new();
        };
        let mut fields = Vec::new();
        if let Some(r) = s.remote() {
            fields.push(("port", FactValue::Number(r.port.into())));
        }
        match &s.kind {
            Kind::FakeIp(f) => {
                if let Some(net) = f.ranges.inet4 {
                    fields.push(("inet4_range", FactValue::Text(net.to_string())));
                }
                if let Some(net) = f.ranges.inet6 {
                    fields.push(("inet6_range", FactValue::Text(net.to_string())));
                }
                fields.push(("ttl", FactValue::Number(f.ttl.into())));
            }
            Kind::Tailscale(t) => fields.extend([
                (
                    "accept_default_resolvers",
                    FactValue::Flag(t.accept_default_resolvers),
                ),
                (
                    "accept_search_domain",
                    FactValue::Flag(t.accept_search_domain),
                ),
            ]),
            Kind::Doh(_, _, path) => fields.push(("path", FactValue::Text(path.clone()))),
            _ => {}
        }
        if !matches!(s.kind, Kind::FakeIp(_) | Kind::Tailscale(_)) {
            fields.extend([
                ("cache/enabled", FactValue::Flag(s.cache.enabled)),
                ("cache/min_ttl", FactValue::Number(s.cache.min_ttl.into())),
                ("cache/serve_stale", FactValue::Flag(s.cache.serve_stale)),
                (
                    "cache/max_stale",
                    FactValue::Text(format!("{}s", s.cache.max_stale.as_secs())),
                ),
                (
                    "timeout",
                    FactValue::Text(format!("{}ms", s.timeout.as_millis())),
                ),
            ]);
            if let Some(ttl) = s.cache.max_ttl {
                fields.push(("cache/max_ttl", FactValue::Number(ttl.into())));
            }
        }
        fields
    }
    fn references(&self, settings: &ValidatedSettings) -> Vec<ComponentRef> {
        let Some(s) = settings.downcast_ref::<Settings>() else {
            return Vec::new();
        };
        let reference = |tag: &Tag, path: String| ComponentRef {
            kind: ComponentKind::DnsServer,
            tag: tag.clone(),
            path,
        };
        let mut refs = Vec::new();
        if let Kind::Tailscale(t) = &s.kind {
            refs.push(ComponentRef {
                kind: ComponentKind::Endpoint,
                tag: t.endpoint.clone(),
                path: "/endpoint".into(),
            });
        }
        if let Some(Bootstrap::Server(tag)) = s.remote().and_then(|r| r.bootstrap.as_ref()) {
            refs.push(reference(tag, "/bootstrap".into()));
        }
        if let Kind::Group(g) = &s.kind {
            for (i, tag) in g.servers.iter().enumerate() {
                refs.push(reference(tag, format!("/servers/{i}")));
            }
            if let Some(tag) = &g.otherwise {
                refs.push(reference(tag, "/otherwise".into()));
            }
            // The engine rebuilds the group when one of these rule sets changes.
            refs.extend(g.rule_sets.iter().map(|(path, tag)| ComponentRef {
                kind: ComponentKind::RuleSet,
                tag: tag.clone(),
                path: path.clone(),
            }));
        }
        refs
    }
}

impl ServerFactory for Factory {
    fn build(
        &self,
        settings: &ValidatedSettings,
        mut ctx: ServerContext,
    ) -> Result<Arc<dyn Upstream>, BuildError> {
        let s = settings
            .downcast_ref::<Settings>()
            .ok_or("settings were not validated by this factory")?;
        // A server keeps its context, for longer than these sets are in use.
        let rule_sets = std::mem::take(&mut ctx.rule_sets);
        let info = ctx.info(self.kind, s);
        Ok(match &s.kind {
            Kind::Group(g) => {
                if ctx.detour.is_some() {
                    return Err("a server group has no detour; set it on the members".into());
                }
                Arc::new(GroupUpstream::build(info, g, &ctx, &rule_sets)?)
            }
            Kind::FakeIp(fake) => {
                if ctx.detour.is_some() {
                    return Err("a fakeip server answers locally and has no detour".into());
                }
                Arc::new(FakeIpUpstream::build(
                    info,
                    fake,
                    ctx.fakeip.clone(),
                    ctx.cache_dir.as_deref(),
                )?)
            }
            Kind::Tailscale(t) => {
                let names = ctx.names.get(&t.endpoint).cloned().ok_or_else(|| {
                    format!("endpoint '{}' does not answer DNS names", t.endpoint)
                })?;
                Arc::new(crate::names::NamesUpstream::new(
                    info,
                    names,
                    t,
                    Some(ctx.clone()),
                ))
            }
            Kind::System => {
                if ctx.detour.is_some() {
                    return Err("the system server always queries directly".into());
                }
                client::system(info, s, &ctx, self.system.clone())?
            }
            _ => client::remote(info, s, &ctx)?,
        })
    }
}
