//! The engine's side of DNS: the query path of the current snapshot for
//! components, the hijack handler of the DNS inbound, the per-snapshot
//! [`Dns`], the static checks shown by `config.plan` and `dns.query`.
use crate::{
    engine::{EngineError, Env, Inner},
    snapshot::Instance,
    state::RuntimeStore,
};
use arc_swap::ArcSwapOption;
use rivulet_config::{
    Component, ComponentId, ComponentSettings, Config, FactoryLookup, rules::Origin,
};
use rivulet_control::types::{DnsAnswerKind, DnsExplanation, DnsOrigin, DnsQuery};
use rivulet_core::reason::Reason;
use rivulet_core::{
    addr::{DomainName, Target},
    component::{
        BoxFuture, Capabilities, ComponentKind, Dialer, ResolveBatches, ResolveStrategy, Resolver,
    },
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, ResolvePurpose},
    stream::Duplex,
    tag::Tag,
};
use rivulet_dns::{
    ClientInfo, Dns, DnsOptions, FlowFacts, Query, QueryHandler, Question, ServerSpec, SystemHosts,
    Upstream, describe,
    graph::{self, GraphError, Node, OutboundNode, ServerNode},
    hickory_proto::{op::Message, rr::RecordType},
};
use rivulet_route::{RuleSet, Table};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    net::IpAddr,
    path::{Path, PathBuf},
    str::FromStr,
    sync::{Arc, RwLock},
};

/// The OS hosts file on supported platforms. Debug builds let tests provide
/// an isolated fixture without touching the real file.
pub(crate) fn system_hosts_path() -> Option<PathBuf> {
    if !cfg!(any(target_os = "macos", target_os = "linux", windows)) {
        return None;
    }
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("RIVULET_TEST_HOSTS_FILE") {
        return Some(path.into());
    }
    #[cfg(windows)]
    return rivulet_windows::system::system_dir()
        .ok()
        .map(|dir| dir.join(r"drivers\etc\hosts"));
    #[cfg(not(windows))]
    Some(PathBuf::from("/etc/hosts"))
}

/// Replaces the active entries, using an empty table while the file cannot be read.
async fn reload_hosts(path: &Path, hosts: &RwLock<SystemHosts>) {
    let updated = tokio::fs::read(path)
        .await
        .map(|bytes| SystemHosts::parse(&bytes))
        .unwrap_or_default();
    *hosts.write().unwrap() = updated;
}

/// The DNS of the snapshot in effect. Components keep the resolver and the
/// DNS inbound keeps the handler across reloads, so both follow the current
/// snapshot instead of the one they were built in.
#[derive(Default)]
pub(crate) struct LiveDns(ArcSwapOption<Dns>);
impl LiveDns {
    pub fn store(&self, dns: &Dns) {
        self.0.store(Some(Arc::new(dns.clone())));
    }
    /// Lets go of the DNS when the engine ends: its servers hold what
    /// follows it, and would keep each other forever.
    pub fn clear(&self) {
        self.0.store(None);
    }
    /// The DNS in effect, if a snapshot was stored.
    pub fn get(&self) -> Option<Dns> {
        self.0.load().as_deref().cloned()
    }
    fn current(&self) -> Result<Dns, FlowError> {
        self.0
            .load()
            .as_deref()
            .cloned()
            .ok_or_else(|| FlowError::new(FlowErrorKind::Dns, "DNS is not ready"))
    }
}

/// Marks the transport dial to a proxy server, including through direct or group detours.
pub(crate) struct NodeTransport {
    pub trace: crate::kernel::PhysicalPath,
    pub lower: Arc<dyn Dialer>,
    pub domain_node: Option<Tag>,
}
impl NodeTransport {
    fn node_flow<'a>(&self, ctx: &'a FlowContext) -> std::borrow::Cow<'a, FlowContext> {
        if let Some(tag) = &self.domain_node
            && let Some(observer) = ctx
                .dial_observer
                .as_ref()
                .and_then(std::sync::Weak::upgrade)
        {
            observer.server_address(ComponentKind::Outbound, tag, "server");
        }
        if ctx.resolve_purpose == ResolvePurpose::NodeServer {
            return std::borrow::Cow::Borrowed(ctx);
        }
        let mut ctx = ctx.clone();
        ctx.resolve_purpose = ResolvePurpose::NodeServer;
        std::borrow::Cow::Owned(ctx)
    }
}
impl Dialer for NodeTransport {
    fn capabilities(&self) -> &Capabilities {
        self.lower.capabilities()
    }
    fn connect<'a>(
        &'a self,
        ctx: &'a FlowContext,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(async move {
            let stream = self.lower.connect(&self.node_flow(ctx), target).await?;
            if ctx.dial_observer.is_none()
                && let Some(guard) = self.trace.begin(
                    target,
                    rivulet_control::types::Network::Tcp,
                    "node transport",
                    ctx.latency_probe,
                )
            {
                Ok(crate::kernel::observe_stream(stream, guard))
            } else {
                Ok(stream)
            }
        })
    }
    fn open_datagrams<'a>(
        &'a self,
        ctx: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async move { self.lower.open_datagrams(&self.node_flow(ctx)).await })
    }
}
/// A [`Resolver`] over the current snapshot's DNS with a fixed origin.
pub(crate) struct LiveResolver {
    pub dns: Arc<LiveDns>,
    pub origin: Origin,
    pub purpose: ResolvePurpose,
    pub proxy: Option<ProxyBinding>,
}

/// Installed before the instance becomes visible. Holding the dialer here
/// directly would keep it alive through its own destination resolver.
pub(crate) struct ProxyBinding {
    pub instance: std::sync::OnceLock<std::sync::Weak<Instance>>,
    pub engine: Arc<std::sync::OnceLock<std::sync::Weak<Inner>>>,
}

impl LiveResolver {
    fn current(&self) -> Result<Dns, FlowError> {
        let dns = self.dns.current()?.for_purpose(self.purpose);
        let Some(proxy) = &self.proxy else {
            return Ok(dns);
        };
        let leaf = proxy
            .instance
            .get()
            .and_then(std::sync::Weak::upgrade)
            .ok_or_else(|| {
                FlowError::new(FlowErrorKind::Dns, "DNS outbound no longer available")
            })?;
        let cache = dns.cache().clone();
        dns.for_proxy(leaf.id, &leaf.component.tag, || {
            use rivulet_core::component::{BuildContext, SettingsFactory};
            use rivulet_dns::ServerFactory;
            // A fixed bootstrap delivers only socket addresses to the leaf,
            // even if the node would otherwise resolve the DoH name itself.
            let engine = proxy
                .engine
                .get()
                .and_then(std::sync::Weak::upgrade)
                .ok_or_else(|| FlowError::new(FlowErrorKind::Cancelled, "engine stopped"))?;
            let env = &engine.env;
            let host = "cloudflare-dns.com";
            let tag = Tag::new(&format!("{host} (DoH)")).unwrap();
            let factory = rivulet_dns::Factory::new("doh").expect("built-in DoH");
            let settings = factory
                .validate(&json!({
                    "server": host,
                    "bootstrap": ["1.1.1.1", "2606:4700:4700::1111"]
                }))
                .expect("built-in proxy DNS settings");
            let build = BuildContext::new(
                env.proxy_dns_dialer(&leaf, tag.clone(), DomainName::new(host).unwrap()),
                env.node_resolver.clone(),
                env.pool.clone(),
                leaf.cancel.clone(),
            );
            let ctx = rivulet_dns::ServerContext::new(tag, None, build, cache);
            factory
                .build(&settings, ctx)
                .map_err(|e| FlowError::new(FlowErrorKind::Dns, e.to_string()))
        })
    }
}
impl Resolver for LiveResolver {
    fn resolve<'a>(
        &'a self,
        name: &'a DomainName,
        strategy: ResolveStrategy,
    ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
        Box::pin(async move {
            self.current()?
                .resolve(name, strategy, self.origin, &FlowFacts::default())
                .await
        })
    }
    fn resolve_traced<'a>(
        &'a self,
        name: &'a DomainName,
        strategy: ResolveStrategy,
        trace: Option<rivulet_core::flow::LookupTrace>,
    ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
        Box::pin(async move {
            self.current()?
                .resolve_traced(
                    name,
                    strategy,
                    self.origin,
                    &FlowFacts::default(),
                    trace.as_ref(),
                )
                .await
        })
    }
    fn resolve_batches<'a>(
        &'a self,
        name: &'a DomainName,
        strategy: ResolveStrategy,
    ) -> ResolveBatches<'a> {
        self.resolve_batches_traced(name, strategy, None)
    }
    fn resolve_batches_traced<'a>(
        &'a self,
        name: &'a DomainName,
        strategy: ResolveStrategy,
        trace: Option<rivulet_core::flow::LookupTrace>,
    ) -> ResolveBatches<'a> {
        match self.current() {
            Ok(dns) => dns.traced_batches(name, strategy, self.origin, FlowFacts::default(), trace),
            Err(e) => Box::pin(futures_once(Err(e))),
        }
    }
}
fn futures_once(
    item: Result<Vec<IpAddr>, FlowError>,
) -> impl futures_core::Stream<Item = Result<Vec<IpAddr>, FlowError>> + Send {
    struct Once(Option<Result<Vec<IpAddr>, FlowError>>);
    impl futures_core::Stream for Once {
        type Item = Result<Vec<IpAddr>, FlowError>;
        fn poll_next(
            mut self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<Self::Item>> {
            std::task::Poll::Ready(self.0.take())
        }
    }
    Once(Some(item))
}

/// Answers the DNS inbound's queries with the current snapshot's DNS and mode.
pub(crate) struct LiveHandler {
    pub dns: Arc<LiveDns>,
    pub state: Arc<RuntimeStore>,
}
impl QueryHandler for LiveHandler {
    fn handle<'a>(
        &'a self,
        request: &'a Message,
        client: &'a ClientInfo,
    ) -> BoxFuture<'a, Option<Message>> {
        Box::pin(async move {
            let dns = self.dns.current().ok()?;
            let mut client = client.clone();
            client.mode = Some(self.state.mode());
            dns.handle(request, &client).await
        })
    }
}

pub(crate) fn server_purpose(id: &ComponentId, component: &Component) -> ResolvePurpose {
    if id.kind == ComponentKind::Outbound
        || (id.kind == ComponentKind::Endpoint && component.protocol == "wireguard")
    {
        ResolvePurpose::NodeServer
    } else {
        ResolvePurpose::Destination
    }
}
/// Transport server domains, independent of ordinary application targets.
pub(crate) fn node_domains(
    registry: &crate::Registry,
    id: &ComponentId,
    component: &Component,
) -> Vec<(String, DomainName)> {
    if server_purpose(id, component) == ResolvePurpose::NodeServer
        && let ComponentSettings::Protocol(settings) = &component.settings
        && let Some(factory) = registry.lookup(id.kind, &component.protocol)
    {
        factory.server_domains(settings)
    } else {
        Vec::new()
    }
}
/// The lower hop receiving the unresolved address; a direct outbound resolves locally.
pub(crate) fn resolution_detour<'a>(config: &Config, component: &'a Component) -> Option<&'a Tag> {
    component.detour.as_ref().filter(|tag| {
        !config
            .components()
            .get(&ComponentId {
                kind: ComponentKind::Outbound,
                tag: (*tag).clone(),
            })
            .is_some_and(|c| matches!(c.settings, ComponentSettings::Direct))
    })
}

/// Description of a configured server built by `rivulet-dns`.
pub(crate) fn spec(config: &Config, tag: &Tag) -> Option<ServerSpec> {
    let comp = config.components().get(&ComponentId {
        kind: ComponentKind::DnsServer,
        tag: tag.clone(),
    })?;
    match &comp.settings {
        ComponentSettings::Protocol(s) => describe(s),
        _ => None,
    }
}

impl Env {
    /// `server`, reporting its answers over the local network as evidence
    /// that the network works.
    fn answering(
        &self,
        server: Arc<dyn Upstream>,
        components: &BTreeMap<ComponentId, Arc<Instance>>,
    ) -> Arc<dyn Upstream> {
        let info = server.info();
        let local = info.kind == rivulet_dns::ServerKind::System
            || info.detour.as_ref().is_some_and(|tag| {
                components
                    .get(&ComponentId {
                        kind: ComponentKind::Outbound,
                        tag: tag.clone(),
                    })
                    .is_some_and(|i| i.protocol == "direct")
            });
        Arc::new(crate::sights::Answering {
            inner: server,
            engine: self.engine.clone(),
            local,
            served: Default::default(),
        })
    }
    /// Hooks the system servers among the DNS servers: platform answers
    /// that lead back into the engine are rejected, and the direct path
    /// learns what the network's DNS answers.
    pub(crate) fn hook_system_dns(&self, ctx: &mut rivulet_dns::ServerContext) {
        // What the network's DNS answers is evidence of a captive portal.
        let network = self.network.clone();
        ctx.network_answers = Some(Arc::new(move |name, addresses| {
            if let Some(ranges) = network.destination_pool.ranges() {
                for prefix in ranges.prefixes() {
                    if addresses.iter().any(|ip| prefix.contains(ip)) {
                        network.upstream_ranges.lock().unwrap().insert(prefix);
                    }
                }
            }
            network
                .direct_path()
                .network_answer(name.as_str(), addresses);
        }));
        if let Some(platform) = &self.options.platform {
            let dns = platform.dns.clone();
            let destination = self.network.destination_pool.clone();
            let warn = self.warnings.clone();
            ctx.platform_dns_guard = Some(Arc::new(move |ip| {
                let blocked = dns.rejects(ip, &destination);
                if blocked {
                    warn(rivulet_control::Event::RoutingProblem(
                        rivulet_control::RoutingProblem::DnsSelfAnswer {
                            address: ip.to_string(),
                        },
                    ));
                }
                blocked
            }));
        }
    }

    /// The query path over the DNS servers among `components`.
    pub(crate) fn build_dns(
        &self,
        config: &Config,
        components: &BTreeMap<ComponentId, Arc<Instance>>,
        table: Table,
        routes: Table,
    ) -> Dns {
        let mut servers: BTreeMap<Tag, Arc<dyn Upstream>> = components
            .iter()
            .filter_map(|(id, i)| {
                Some((
                    id.tag.clone(),
                    self.answering(i.upstream()?.clone(), components),
                ))
            })
            .collect();
        let children = servers
            .keys()
            .filter_map(|tag| {
                let spec = spec(config, tag)?;
                let list: Vec<Tag> = spec.members.into_iter().chain(spec.otherwise).collect();
                (!list.is_empty()).then(|| (tag.clone(), list))
            })
            .collect();
        let system_hosts = self
            .system_hosts_path
            .as_ref()
            .filter(|_| config.dns().system_hosts)
            .map(|path| {
                // Share file updates across snapshots that use system hosts.
                // When first enabled, read before admitting any queries.
                self.live_dns
                    .get()
                    .and_then(|dns| dns.options().system_hosts.clone())
                    .unwrap_or_else(|| {
                        let hosts = std::fs::read(path)
                            .map(|bytes| SystemHosts::parse(&bytes))
                            .unwrap_or_default();
                        Arc::new(RwLock::new(hosts))
                    })
            });
        let factory = self
            .registry
            .dns_server("system")
            .expect("built-in system DNS");
        let settings = factory
            .validate(&json!({}))
            .expect("default system DNS settings");
        let build = rivulet_core::component::BuildContext::new(
            self.base_dialer(Self::strategy(config)),
            self.resolver.clone(),
            self.pool.clone(),
            self.root.clone(),
        );
        for rule in table.tailnets().iter().filter(|r| r.implicit_server) {
            let id = ComponentId {
                kind: ComponentKind::Endpoint,
                tag: rule.endpoint.clone(),
            };
            let Some(crate::snapshot::Role::Endpoint(endpoint)) =
                components.get(&id).map(|instance| &instance.role)
            else {
                continue;
            };
            let Some(names) = endpoint.names() else {
                continue;
            };
            let factory = self
                .registry
                .dns_server("tailscale")
                .expect("built-in MagicDNS");
            let settings = factory
                .validate(&json!({"endpoint":rule.endpoint}))
                .expect("validated endpoint");
            let ctx = rivulet_dns::ServerContext::new(
                rule.target.clone(),
                None,
                build.clone(),
                self.dns_cache.clone(),
            )
            .with_names(BTreeMap::from([(rule.endpoint.clone(), names)]))
            .with_egress(self.egress());
            let upstream = factory
                .build(&settings, ctx)
                .expect("endpoint provides MagicDNS");
            servers.insert(rule.target.clone(), upstream);
        }
        let mut ctx = rivulet_dns::ServerContext::new(
            Tag::new("network-dns").unwrap(),
            None,
            build,
            self.dns_cache.clone(),
        )
        .with_egress(self.egress());
        self.hook_system_dns(&mut ctx);
        let network_dns = self.answering(
            factory.build(&settings, ctx).expect("direct system DNS"),
            components,
        );
        let routes = {
            let outbounds: BTreeMap<_, _> = components
                .iter()
                .filter(|(id, _)| {
                    matches!(id.kind, ComponentKind::Outbound | ComponentKind::Endpoint)
                })
                .map(|(id, instance)| (id.tag.clone(), Arc::downgrade(instance)))
                .collect();
            rivulet_dns::DestinationPolicy {
                routes,
                pool: self.network.destination_pool.clone(),
                outbound: Arc::new(move |tag| {
                    use rivulet_dns::Destination;
                    let Some(instance) = outbounds.get(tag).and_then(std::sync::Weak::upgrade)
                    else {
                        return Destination::Block;
                    };
                    let leaf = crate::auto_group::selected_leaf(instance, false);
                    if leaf.is_block() {
                        Destination::Block
                    } else if leaf.protocol == "direct" {
                        Destination::Direct
                    } else {
                        Destination::Proxy
                    }
                }),
            }
        };
        let network = self.network.clone();
        let portal = self.network.clone();
        let joined = self.network.clone();
        let options = DnsOptions {
            destination: (!config.has_dns_servers()).then(|| routes.clone()),
            family_observation: config.dns().strategy.is_none().then(|| {
                (
                    routes,
                    Arc::new(move || network.direct_path().family()) as _,
                )
            }),
            network_dns: Some(network_dns),
            hijack_strategy: config.dns().strategy,
            reject_https: config.dns().suppress_https_records.unwrap_or(true),
            reverse: Some(self.reverse.clone()),
            hosts: config.dns().hosts.clone(),
            system_hosts,
            hosts_log: Some(self.hosts_log.clone()),
            captive_portal: Some(Arc::new(move |name| {
                portal.direct_path().captive_route(name.as_str()).is_some()
            })),
            current_network: Some(Arc::new(move || joined.joined.load_full())),
        };
        Dns::with_table(
            table,
            config.dns().policy.fallback.clone(),
            servers,
            children,
            self.dns_cache.clone(),
            options,
        )
    }
}

/// Static DNS checks of one configuration.
pub(crate) struct Checks {
    /// `{"dependencies", "leaks", "hints"}` for `config.plan`.
    pub record: Value,
    /// Every dependency cycle, as text.
    pub cycles: Vec<String>,
}

fn node_name(node: &Node) -> String {
    match node {
        Node::DnsServer(t) => format!("DNS server '{t}'"),
        Node::Outbound(t) => format!("outbound '{t}'"),
    }
}

/// Builds the dependency graph, leak report and private-address hints.
pub(crate) fn checks(
    config: &Config,
    registry: &crate::Registry,
    dns_table: &Table,
    sets: &BTreeMap<Tag, RuleSet>,
) -> Checks {
    let mut servers = BTreeMap::new();
    let mut outbounds = BTreeMap::new();
    for (id, comp) in config.components() {
        match id.kind {
            ComponentKind::DnsServer => {
                if let ComponentSettings::Protocol(s) = &comp.settings
                    && let Some(spec) = describe(s)
                {
                    servers.insert(
                        id.tag.clone(),
                        ServerNode {
                            spec,
                            detour: comp.detour.clone(),
                        },
                    );
                }
            }
            ComponentKind::Outbound | ComponentKind::Endpoint => {
                let mut node = OutboundNode {
                    detour: comp.detour.clone(),
                    ..Default::default()
                };
                match &comp.settings {
                    ComponentSettings::Direct => node.resolves_locally = true,
                    ComponentSettings::Selector { members, .. }
                    | ComponentSettings::AutoGroup { members, .. } => {
                        node.members = members.clone()
                    }
                    ComponentSettings::Protocol(s) => {
                        if server_purpose(id, comp) == ResolvePurpose::NodeServer {
                            node.node_domains = node_domains(registry, id, comp)
                                .into_iter()
                                .map(|(_, name)| name)
                                .collect();
                        } else {
                            node.server = registry
                                .lookup(id.kind, &comp.protocol)
                                .and_then(|f| f.server_name(s));
                        }
                    }
                    ComponentSettings::Block | ComponentSettings::Unavailable(_) => {}
                }
                outbounds.insert(id.tag.clone(), node);
            }
            ComponentKind::Inbound | ComponentKind::RuleSet => {}
        }
    }
    let report = graph::dependencies(&servers, &outbounds, dns_table);
    let cycles = report
        .errors
        .iter()
        .filter_map(|e| match e {
            GraphError::Cycle { path } => {
                let mut text: Vec<String> = path.iter().map(|e| node_name(&e.from)).collect();
                text.extend(path.first().map(|e| node_name(&e.from)));
                Some(text.join(" -> "))
            }
            _ => None,
        })
        .collect();
    let leaks = graph::leak_report(&servers, &config.dns().policy);
    let hints = graph::private_hints(&servers, &config.dns().policy, dns_table, sets);
    let mut record = json!({"dependencies": report, "leaks": leaks, "hints": hints});
    if let Some(cause) = registry.system_source.unavailable() {
        let keys = crate::facts::system_dns_keys(config, registry, dns_table);
        if !keys.is_empty() {
            let reason = cause.reason();
            let message = format!(
                "Current network DNS unavailable ({}): {}",
                cause.cause(),
                keys.iter().cloned().collect::<Vec<_>>().join(", ")
            );
            record
                .as_object_mut()
                .unwrap()
                .entry("advisories")
                .or_insert_with(|| json!([]))
                .as_array_mut()
                .unwrap()
                .push(json!({"message":message, "reason":reason, "facts":keys}));
        }
    }
    Checks { record, cycles }
}

impl Inner {
    /// Updates only the live system hosts entries. Missing or unreadable
    /// files have no entries, and can become readable again.
    pub(crate) async fn reload_system_hosts(&self) {
        let snapshot = self.snapshot.load_full();
        if let (Some(path), Some(hosts)) = (
            &self.env.system_hosts_path,
            &snapshot.dns.options().system_hosts,
        ) {
            reload_hosts(path, hosts).await;
        }
    }

    /// Runs one query through the current DNS and returns its explanation.
    pub(crate) async fn dns_query(
        &self,
        request: &DnsQuery,
    ) -> Result<DnsExplanation, EngineError> {
        let bad = |m: String| EngineError::InvalidRequest(m);
        let name = DomainName::new(&request.domain)
            .map_err(|e| bad(format!("domain '{}': {e}", request.domain)))?;
        let query_type = match &request.query_type {
            None => RecordType::A,
            Some(t) => RecordType::from_str(&t.to_ascii_uppercase())
                .map_err(|_| bad(format!("unknown record type '{t}'")))?,
        };
        let snapshot = self.snapshot.load_full();
        let default_origin = if snapshot.dns.options().destination.is_some() {
            DnsOrigin::Hijack
        } else {
            DnsOrigin::Route
        };
        let origin = match request.origin.unwrap_or(default_origin) {
            DnsOrigin::Hijack => Origin::Hijack,
            DnsOrigin::Route => Origin::Route,
            DnsOrigin::Outbound => Origin::Outbound,
        };
        let query = Query {
            question: Question::for_domain(&name, query_type),
            origin,
            flow: FlowFacts {
                mode: (origin != Origin::Outbound).then(|| self.env.state.mode()),
                ..FlowFacts::default()
            },
        };
        use rivulet_dns::{Outcome, Selection};

        let node = origin == Origin::Outbound;
        let mut node_key = None;
        if node {
            let mut path = None;
            for (id, component) in snapshot.effective.components() {
                for (field, server) in node_domains(&self.env.registry, id, component) {
                    if server != name {
                        continue;
                    }
                    let detour = resolution_detour(&snapshot.effective, component);
                    let key = crate::facts::resolver_key(id, &field);
                    if path.is_some_and(|existing| existing != detour) {
                        return Err(bad(format!(
                            "node domain '{}' has different resolution paths in {} and {key}; see rivulet config plan",
                            name.as_str(),
                            node_key.as_deref().unwrap_or_default()
                        )));
                    }
                    path = Some(detour);
                    node_key.get_or_insert(key);
                }
            }
            if let Some(Some(detour)) = path {
                return Ok(DnsExplanation {
                    generation: snapshot.generation.0,
                    name: query.question.name().to_ascii(),
                    query_type: query_type.to_string(),
                    origin: DnsOrigin::Outbound,
                    shortcut: Some("node_detour".into()),
                    hosts: None,
                    rules: None,
                    selection: Some(rivulet_control::types::DnsSelection {
                        action: "detour".into(),
                        detour: Some(detour.to_string()),
                        server: None,
                        method: None,
                    }),
                    servers: vec![],
                    cache: None,
                    group: None,
                    result: Default::default(),
                    elapsed_ms: 0,
                    route: None,
                    fact_key: node_key,
                    reason: Some(Reason::config_node_domain_resolution()),
                    answer_server: None,
                });
            }
        }
        let dns = if node {
            snapshot.dns.for_purpose(ResolvePurpose::NodeServer)
        } else {
            snapshot.dns.clone()
        };
        let (outcome, explanation) = dns.explain(&query).await;
        let reason = match outcome {
            Outcome::Refused => Some(Reason::dns_rejected("refused".into())),
            Outcome::Dropped => Some(Reason::dns_rejected("drop".into())),
            Outcome::Failed(ref e) if e.reason().is_some() => e.reason().cloned(),
            Outcome::Failed(_) if matches!(explanation.selection, Some(Selection::None)) => {
                Some(Reason::dns_no_server())
            }
            Outcome::Failed(_) => Some(Reason::dns_failed()),
            Outcome::Answer { .. } => None,
        };
        let mut value = serde_json::to_value(&explanation)
            .map_err(|e| EngineError::Io(std::io::Error::other(e)))?;
        value["generation"] = json!(snapshot.generation.0);
        if let Some(reason) = reason {
            value["result"]["code"] = json!(reason.code);
            value["result"]["params"] = json!(reason.params);
        }
        let mut report: DnsExplanation =
            serde_json::from_value(value).map_err(|e| EngineError::Io(std::io::Error::other(e)))?;
        if !node {
            for server in &mut report.servers {
                server.kernel_decision = self.env.kernel_decision(&format!(
                    "dns.servers.{}.route",
                    crate::facts::segment(&server.tag)
                ));
            }
        }
        let decision = report.rules.as_ref().and_then(|t| t.decision.as_ref());
        let rule = decision.and_then(|d| d.rule);
        let inferred = decision.and_then(|d| d.inferred.as_deref());
        report.fact_key = match explanation.shortcut {
            Some(rivulet_dns::Shortcut::ApplicationSignal) => {
                Some(rivulet_dns::APPLICATION_SIGNALS_KEY.into())
            }
            Some(rivulet_dns::Shortcut::HttpsRejected) => Some("dns.suppress_https_records".into()),
            Some(rivulet_dns::Shortcut::FamilyExcluded) => Some("dns.strategy".into()),
            _ if report
                .hosts
                .as_ref()
                .is_some_and(|h| h.source == "dns.hosts") =>
            {
                Some(format!(
                    "dns.hosts.{}",
                    crate::facts::segment(name.as_str().trim_end_matches('.'))
                ))
            }
            _ if report
                .hosts
                .as_ref()
                .is_some_and(|h| h.source == "system_hosts") =>
            {
                Some("dns.system_hosts".into())
            }
            _ if let Some(key) = inferred => Some(key.into()),
            _ if node => node_key,
            _ if rule.is_none() && report.hosts.is_none() => Some("dns.final".into()),
            _ => None,
        };
        report.reason = if explanation.shortcut == Some(rivulet_dns::Shortcut::ApplicationSignal) {
            Some(Reason::config_dns_application_signals())
        } else if let Some(rule) = rule {
            Some(Reason::dns_rule_selected(rule))
        } else if explanation.shortcut == Some(rivulet_dns::Shortcut::NodeNetworkDns) {
            Some(Reason::config_node_domain_resolution())
        } else if inferred == Some(rivulet_route::LAN_RESOLVER) {
            Some(Reason::config_lan_resolver(Vec::new()))
        } else if let Some(rule) = snapshot
            .dns_table
            .tailnets()
            .iter()
            .find(|r| Some(r.key.as_str()) == inferred)
        {
            if matches!(
                decision.and_then(|d| d.action.as_ref()),
                Some(rivulet_control::types::DnsRuleAction::Reject(_))
            ) {
                let reason = rule.unavailable_reason();
                report.result.details = Some(reason.clone());
                Some(reason)
            } else {
                Some(Reason::dns_fact_selected(rule.key.clone()))
            }
        } else if report.hosts.is_some() {
            Some(Reason::dns_hosts_answer())
        } else {
            report.fact_key.clone().map(Reason::dns_fact_selected)
        };
        report.answer_server = explanation.answer_server.map(|tag| tag.to_string());
        if report.result.rcode.is_some() {
            report.result.kind = if report.result.addresses.is_empty() {
                Some(DnsAnswerKind::Empty)
            } else if report.hosts.is_some() {
                Some(DnsAnswerKind::Real)
            } else if origin == Origin::Hijack
                && let Some(policy) = &dns.options().destination
                && report
                    .result
                    .addresses
                    .iter()
                    .any(|ip| policy.pool.contains(*ip))
            {
                // LAN names and portal logins can also be remapped, without
                // going through a destination decision.
                Some(DnsAnswerKind::FakeIp)
            } else {
                report
                    .servers
                    .iter()
                    .find(|s| Some(&s.tag) == report.answer_server.as_ref())
                    .map(|s| {
                        if s.kind == "fake_ip" {
                            DnsAnswerKind::FakeIp
                        } else {
                            DnsAnswerKind::Real
                        }
                    })
            };
        }
        if let Some(d) = explanation.destination {
            report.fact_key = Some(d.kind.key().into());
            report.reason = Some(d.kind.reason());
            report.route = Some(crate::preview::route_outcome(
                &snapshot.route_table,
                d.rule,
                d.inferred,
                d.action,
                d.kind == rivulet_dns::Destination::IpRule,
            ));
        }
        if let Some(id) = explanation.family_observation {
            report.fact_key = None;
            let reason = Reason::route_family_unavailable(id, "empty_aaaa".into());
            report.result.details = Some(reason.clone());
            report.reason = Some(reason);
        }
        if let Some(reason) = explanation.confirmation {
            report.fact_key = Some(rivulet_dns::CONFIRMATION_KEY.into());
            report.result.details = Some(reason.clone());
            report.reason = Some(reason);
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn system_hosts_reload_replaces_the_previous_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hosts");
        let hosts = Arc::new(RwLock::new(SystemHosts::default()));
        let dns = Dns::new(
            &Default::default(),
            &BTreeMap::new(),
            BTreeMap::new(),
            BTreeMap::new(),
            Default::default(),
            DnsOptions {
                system_hosts: Some(hosts.clone()),
                ..Default::default()
            },
        )
        .unwrap();
        let name = DomainName::new("example.test").unwrap();
        let query = Query {
            question: Question::for_domain(&name, RecordType::A),
            origin: Origin::Route,
            flow: FlowFacts::default(),
        };
        for address in ["192.0.2.1", "192.0.2.2"] {
            std::fs::write(&path, format!("{address} example.test\n")).unwrap();
            reload_hosts(&path, &hosts).await;
            let (_, explanation) = dns.explain(&query).await;
            assert_eq!(
                explanation.result.addresses,
                [address.parse::<IpAddr>().unwrap()]
            );
        }
        std::fs::remove_file(&path).unwrap();
        reload_hosts(&path, &hosts).await;
        let (_, explanation) = dns.explain(&query).await;
        assert!(explanation.hosts.is_none());
    }
}
