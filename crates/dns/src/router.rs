//! The single query path: DNS rules, server selection, cache and upstream.
use crate::{
    cache::{Cache, CacheStatus},
    group::GroupReport,
    hosts::{self, HostsSource, SystemHosts},
    message::{self, Question},
    reverse::ReverseMap,
    upstream::{ServerInfo, ServerKind, Upstream},
};
use futures_util::{StreamExt, stream::FuturesUnordered};
use hickory_proto::{
    op::{Message, MessageType, OpCode, ResponseCode},
    rr::{DNSClass, RecordType},
};
use rivulet_config::rules::{Action, Network, Origin, Policy, RejectMethod};
use rivulet_core::{
    addr::{DomainName, Target},
    component::{BoxFuture, ResolveBatches, ResolveStrategy, Resolver},
    error::{FlowError, FlowErrorKind},
    flow,
    tag::Tag,
};
use rivulet_route::{
    Answer, CurrentNetwork, DomainSource, Facts, Resolution, RuleSet, Step, Table,
};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fmt,
    net::{IpAddr, SocketAddr},
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio::time::{Instant, timeout};

tokio::task_local! {
    static DIAGNOSIS: ();
}

pub(crate) fn diagnosing() -> bool {
    DIAGNOSIS.try_with(|()| ()).is_ok()
}

/// Propagates the diagnostic scope to an upstream query on a separate task.
pub(crate) fn spawn_query<T: Send + 'static>(
    query: impl Future<Output = T> + Send + 'static,
) -> tokio::task::JoinHandle<T> {
    if diagnosing() {
        tokio::spawn(DIAGNOSIS.scope((), query))
    } else {
        tokio::spawn(query)
    }
}

/// Retrieves the observation currently suppressing IPv6 for direct destinations.
pub type FamilyObservation = Arc<dyn Fn() -> Option<u64> + Send + Sync>;

/// Query-path behavior not expressed in DNS rules.
#[derive(Clone)]
pub struct DnsOptions {
    /// Destination policy for configurations that omit DNS entirely.
    pub destination: Option<crate::DestinationPolicy>,
    /// Route classifier and the current direct path's IPv6 observation, if enabled.
    pub family_observation: Option<(crate::DestinationPolicy, FamilyObservation)>,
    /// Direct current-network server for local names and node transport lookups.
    pub network_dns: Option<Arc<dyn Upstream>>,
    /// Address-family policy for hijacked queries: with `ipv4_only`, AAAA
    /// queries get an empty answer without an upstream query, and likewise A
    /// queries with `ipv6_only`. Fixed answers honor this policy for all
    /// origins. Preferences have no effect on individual queries.
    pub hijack_strategy: Option<ResolveStrategy>,
    /// Answer hijacked HTTPS (type 65) queries with an empty answer, because
    /// their address hints bypass FakeIP and the reverse mapping.
    pub reject_https: bool,
    /// Records hijacked and fixed answers for reverse lookups.
    pub reverse: Option<Arc<ReverseMap>>,
    /// Fixed addresses, keyed by normalized host name.
    pub hosts: BTreeMap<String, Vec<IpAddr>>,
    /// Live system hosts entries, if system hosts are enabled.
    pub system_hosts: Option<Arc<RwLock<SystemHosts>>>,
    /// Reports a query answered by hosts to the engine's log.
    pub hosts_log: Option<HostsLog>,
    /// Whether a name is the network's captive portal: it is resolved by
    /// the network's DNS, whatever the rules say, with real addresses kept
    /// for a second.
    pub captive_portal: Option<PortalCheck>,
    /// The network the device is on, for rule conditions.
    pub current_network: Option<CurrentNetworkSource>,
}
/// See [`DnsOptions::current_network`].
pub type CurrentNetworkSource = Arc<dyn Fn() -> Option<Arc<CurrentNetwork>> + Send + Sync>;
/// See [`DnsOptions::captive_portal`].
pub type PortalCheck = Arc<dyn Fn(&DomainName) -> bool + Send + Sync>;
/// Logging hook for fixed answers.
pub type HostsLog = Arc<dyn Fn(&Query, &HostsSource) + Send + Sync>;

impl fmt::Debug for DnsOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DnsOptions")
            .field("hijack_strategy", &self.hijack_strategy)
            .field("reject_https", &self.reject_https)
            .field("reverse", &self.reverse)
            .field("hosts", &self.hosts)
            .field("system_hosts", &self.system_hosts)
            .finish_non_exhaustive()
    }
}
impl Default for DnsOptions {
    fn default() -> Self {
        Self {
            destination: None,
            family_observation: None,
            network_dns: None,
            hijack_strategy: None,
            reject_https: true,
            reverse: None,
            hosts: BTreeMap::new(),
            system_hosts: None,
            hosts_log: None,
            captive_portal: None,
            current_network: None,
        }
    }
}

/// Facts about the flow a query belongs to, for DNS rule conditions.
#[derive(Clone, Debug, Default)]
pub struct FlowFacts {
    /// Admitting inbound of the flow, or the DNS inbound for hijacked queries.
    pub inbound: Option<Tag>,
    /// Source of the flow or of the hijacked query.
    pub source: Option<SocketAddr>,
    /// Transport of the flow or of the hijacked query.
    pub network: Option<Network>,
    /// IP protocol number of the flow or of the hijacked query.
    pub ip_protocol: Option<u8>,
    /// Destination port of the flow, for port conditions.
    pub port: Option<u16>,
    /// Authenticated user of the flow.
    pub auth_user: Option<String>,
    /// Current mode.
    pub mode: Option<String>,
}

/// One query entering the path.
#[derive(Clone, Debug)]
pub struct Query {
    /// Normalized question.
    pub question: Question,
    /// Why the query is made.
    pub origin: Origin,
    /// The flow it belongs to, if any.
    pub flow: FlowFacts,
}

/// Result of a query.
#[derive(Debug)]
pub enum Outcome {
    /// An answer to return, from a server or synthesized by policy.
    Answer {
        /// The answer, with TTLs as served.
        message: Message,
        /// Server that answered; none when synthesized by policy.
        server: Option<Tag>,
        /// The resolver was selected implicitly from this network.
        network_dns: bool,
        /// Hosts source, when the answer came from fixed addresses.
        hosts: Option<HostsSource>,
        /// The cache had the answer, fresh or stale.
        cached: bool,
    },
    /// A rule rejected the query with REFUSED.
    Refused,
    /// A rule rejected the query silently.
    Dropped,
    /// No answer could be obtained.
    Failed(FlowError),
}

/// Configuration fact for the inferred local answers to application probes.
pub const APPLICATION_SIGNALS_KEY: &str = "dns.application_signals";
/// Exact probe names, normalized like the domain of a question.
pub const APPLICATION_SIGNAL_NAMES: &[&str] = &[
    "use-application-dns.net",
    "mask.icloud.com",
    "mask-h2.icloud.com",
];

/// Why a hijacked query was answered without consulting rules.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Shortcut {
    /// A failed application connection led to an authoritative negative answer.
    AuthoritativeNegative,
    /// An application asks whether to use its own encrypted service.
    ApplicationSignal,
    /// HTTPS (type 65) queries are rejected with an empty answer.
    HttpsRejected,
    /// The hijack strategy excludes the queried address family.
    FamilyExcluded,
    /// Direct IPv6 connections failed on the current network.
    FamilyUnreachable,
    /// The name is not a host name, so rules cannot inspect it; `dns.final` was used.
    NotHostName,
    /// The node uses the direct current-network resolver.
    NodeNetworkDns,
}

/// Selected rule action.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Selection {
    /// Query this server.
    Server {
        /// Server tag.
        server: Tag,
    },
    /// Reject the query.
    Reject {
        /// `refused` or `drop`.
        method: &'static str,
    },
    /// Nothing selected: no rule matched and no `dns.final` exists.
    None,
}

/// The answer part of an explanation.
#[derive(Clone, Debug, Default, Serialize)]
pub struct ResultView {
    /// Response code name, when an answer was produced.
    pub rcode: Option<String>,
    /// Address records of the answer.
    pub addresses: Vec<IpAddr>,
    /// Smallest record TTL as served.
    pub ttl: Option<u32>,
    /// Error, rejection or drop.
    pub error: Option<String>,
}

/// Complete reasoning for one query: rules, server, cache, group members and result.
///
/// Serializes to JSON for the control interface's `dns.query`.
#[derive(Debug, Serialize)]
pub struct Explanation {
    /// Path observation responsible for an empty AAAA answer.
    #[serde(skip)]
    pub family_observation: Option<u64>,
    /// Authoritative negative answer observed through the triggering outbound.
    #[serde(skip)]
    pub confirmation: Option<rivulet_core::reason::Reason>,
    /// Application route that determined the answer.
    #[serde(skip)]
    pub destination: Option<crate::DestinationDecision>,
    /// Queried name.
    pub name: String,
    /// Record type mnemonic.
    pub query_type: String,
    /// `hijack`, `route` or `outbound`.
    pub origin: &'static str,
    /// Policy that answered before rules, if any.
    pub shortcut: Option<Shortcut>,
    /// Where a fixed answer came from, when a hosts entry matched.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hosts: Option<HostsSource>,
    /// DNS rule trace from `rivulet-route`.
    pub rules: Option<serde_json::Value>,
    /// Selected action.
    pub selection: Option<Selection>,
    /// Every server that may carry this query: the selected one and, for a
    /// group, its members and fallbacks. Shows the path and encryption.
    pub servers: Vec<ServerView>,
    /// Cache involvement for the selected server.
    pub cache: Option<CacheStatus>,
    /// Member results, when a group answered upstream (not from cache).
    pub group: Option<GroupReport>,
    /// Actual answering server, including a cached group winner.
    pub answer_server: Option<Tag>,
    /// What was returned.
    pub result: ResultView,
    /// Total time in milliseconds.
    pub elapsed_ms: u64,
}

/// A server on the query's path.
#[derive(Clone, Debug, Serialize)]
pub struct ServerView {
    /// Node transport decision for this lookup, including cache hits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kernel_decision: Option<rivulet_core::reason::Reason>,
    /// Description.
    #[serde(flatten)]
    pub info: ServerInfo,
    /// Whether queries leave encrypted.
    pub encrypted: bool,
    /// Outbound name, or `policy` when the routing table chooses it.
    pub egress: String,
    /// Plaintext and direct: visible to the local network.
    pub plaintext_direct: bool,
}
impl ServerView {
    fn new(server: &dyn Upstream, node_lookup: bool) -> Self {
        let info = server.info();
        let by_policy = !node_lookup && server.routes_by_policy();
        Self {
            kernel_decision: (node_lookup
                && matches!(
                    info.kind,
                    ServerKind::Udp
                        | ServerKind::Tcp
                        | ServerKind::Dot
                        | ServerKind::Doh
                        | ServerKind::System
                ))
            .then(rivulet_core::reason::Reason::config_kernel_node_route),
            info: info.clone(),
            encrypted: info.encrypted(),
            egress: info.detour.as_ref().map_or_else(
                || if by_policy { "policy" } else { "direct" }.to_owned(),
                |t| t.to_string(),
            ),
            plaintext_direct: !by_policy && info.plaintext_direct(),
        }
    }
}

fn origin_name(origin: Origin) -> &'static str {
    match origin {
        Origin::Hijack => "hijack",
        Origin::Route => "route",
        Origin::Outbound => "outbound",
    }
}

/// The claims of the servers that make any, by tag.
struct ServerClaims(BTreeMap<Tag, Arc<dyn rivulet_core::component::Claims>>);
impl fmt::Debug for ServerClaims {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.0.keys()).finish()
    }
}
impl rivulet_route::ClaimLookup for ServerClaims {
    fn claims(&self, tag: &Tag) -> Option<Arc<dyn rivulet_core::component::Claims>> {
        self.0.get(tag).cloned()
    }
}

struct Proxy {
    id: u64,
    via: Tag,
    server: Arc<dyn Upstream>,
}

struct Inner {
    // Only populated for nodes which actually need destination addresses.
    proxies: std::sync::Mutex<BTreeMap<u64, Arc<Proxy>>>,
    confirmations: arc_swap::ArcSwap<crate::Confirmations>,
    table: Table,
    fallback: Option<Tag>,
    servers: BTreeMap<Tag, Arc<dyn Upstream>>,
    // What the servers claim, for `preferred_by` in DNS rules.
    claims: Arc<dyn rivulet_route::ClaimLookup>,
    // Members and fallbacks of each group, for explanations.
    children: BTreeMap<Tag, Vec<Tag>>,
    cache: Cache,
    options: DnsOptions,
}

/// The DNS query path of one configuration snapshot. Cloning shares it.
#[derive(Clone)]
pub struct Dns(
    Arc<Inner>,
    rivulet_core::flow::ResolvePurpose,
    Option<Arc<Proxy>>,
);
impl fmt::Debug for Dns {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Dns")
            .field("servers", &self.0.servers.keys().collect::<Vec<_>>())
            .field("options", &self.0.options)
            .finish_non_exhaustive()
    }
}

impl Dns {
    /// Compiles the DNS rules and binds the built servers.
    ///
    /// `children` lists, per group tag, the members and fallback, as reported
    /// by [`ServerSpec`](crate::ServerSpec); it is only used for explanations.
    pub fn new(
        policy: &Policy,
        rule_sets: &BTreeMap<Tag, RuleSet>,
        servers: BTreeMap<Tag, Arc<dyn Upstream>>,
        children: BTreeMap<Tag, Vec<Tag>>,
        cache: Cache,
        options: DnsOptions,
    ) -> Result<Self, rivulet_route::Error> {
        Ok(Self::with_table(
            Table::dns(policy, rule_sets)?,
            policy.fallback.clone(),
            servers,
            children,
            cache,
            options,
        ))
    }
    /// Like [`Dns::new`], with DNS rules already compiled (from the same
    /// policy) into `table`, so the engine compiles each policy once.
    pub fn with_table(
        table: Table,
        fallback: Option<Tag>,
        servers: BTreeMap<Tag, Arc<dyn Upstream>>,
        children: BTreeMap<Tag, Vec<Tag>>,
        cache: Cache,
        options: DnsOptions,
    ) -> Self {
        let mut claims: BTreeMap<Tag, Arc<dyn rivulet_core::component::Claims>> = servers
            .iter()
            .filter_map(|(tag, server)| Some((tag.clone(), server.claims()?)))
            .collect();
        for rule in table.tailnets() {
            if !servers.contains_key(&rule.endpoint)
                && let Some(claim) = claims.get(&rule.target).cloned()
            {
                claims.insert(rule.endpoint.clone(), claim);
            }
        }
        Self(
            Arc::new(Inner {
                proxies: Default::default(),
                confirmations: Default::default(),
                table,
                fallback,
                servers,
                claims: Arc::new(ServerClaims(claims)),
                children,
                cache,
                options,
            }),
            rivulet_core::flow::ResolvePurpose::Destination,
            None,
        )
    }
    /// Capture the policy for a failed connection to a name with an issued FakeIP.
    pub fn confirmation_for(
        &self,
        target: &Target,
        restored: bool,
    ) -> Option<(DomainName, Arc<crate::Confirmations>)> {
        let Target::Domain(name, _) = target else {
            return None;
        };
        let policy = self.0.options.destination.as_ref()?;
        (restored || policy.pool.has_inferred_name(name))
            .then(|| (name.clone(), self.0.confirmations.load_full()))
    }
    /// Stop attempts attached to a retired DNS snapshot.
    pub fn retire_confirmations(&self) {
        self.0.confirmations.load().cancel();
    }

    /// Invalidate queued and cached confirmations on a policy change.
    pub fn reset_confirmations(&self) {
        self.0.confirmations.swap(Arc::default()).cancel();
    }
    /// Selects the policy for a specific dialing purpose within this snapshot.
    pub fn for_purpose(&self, purpose: rivulet_core::flow::ResolvePurpose) -> Self {
        Self(self.0.clone(), purpose, None)
    }

    /// Bind default destination queries to a concrete outbound instance.
    /// Explicit DNS servers keep their own routing and bootstrap policy.
    pub fn for_proxy(
        mut self,
        id: u64,
        via: &Tag,
        build: impl FnOnce() -> Result<Arc<dyn Upstream>, FlowError>,
    ) -> Result<Self, FlowError> {
        if self.1 == rivulet_core::flow::ResolvePurpose::Destination
            && self.0.options.destination.is_some()
        {
            use std::collections::btree_map::Entry;
            let mut proxies = self.0.proxies.lock().unwrap();
            let proxy = match proxies.entry(id) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => entry.insert(Arc::new(Proxy {
                    id,
                    via: via.clone(),
                    server: build()?,
                })),
            };
            self.2 = Some(proxy.clone());
        }
        Ok(self)
    }
    fn current_network(&self) -> Option<Arc<CurrentNetwork>> {
        self.0.options.current_network.as_ref()?()
    }
    fn is_node(&self) -> bool {
        self.1 == rivulet_core::flow::ResolvePurpose::NodeServer
    }
    /// The compiled DNS rules.
    pub fn table(&self) -> &Table {
        &self.0.table
    }
    /// Query-path options.
    pub fn options(&self) -> &DnsOptions {
        &self.0.options
    }
    /// The shared answer cache.
    pub fn cache(&self) -> &Cache {
        &self.0.cache
    }
    /// The built servers by tag.
    pub fn servers(&self) -> &BTreeMap<Tag, Arc<dyn Upstream>> {
        &self.0.servers
    }
    /// Clears the cache and lets every server drop connections and reread
    /// system configuration. The engine calls this on network changes.
    pub fn network_changed(&self) {
        self.0.cache.flush();
        self.reset_servers();
    }
    /// Discard transports without changing the cache's network verification policy.
    pub fn reset_servers(&self) {
        for proxy in self.0.proxies.lock().unwrap().values() {
            proxy.server.reset();
        }
        for server in self.0.servers.values().chain(&self.0.options.network_dns) {
            server.reset();
        }
    }
    /// A [`Resolver`] for flows and outbounds, querying with the given origin.
    pub fn resolver(&self, origin: Origin) -> Arc<dyn Resolver> {
        Arc::new(OriginResolver {
            dns: self.clone(),
            origin,
            flow: FlowFacts::default(),
        })
    }
    /// A [`Resolver`] querying with the given origin and flow facts.
    pub fn resolver_for(&self, origin: Origin, flow: FlowFacts) -> Arc<dyn Resolver> {
        Arc::new(OriginResolver {
            dns: self.clone(),
            origin,
            flow,
        })
    }

    /// Runs diagnostic lookups without recording hosts observations.
    pub async fn during_diagnosis<T>(work: impl Future<Output = T>) -> T {
        DIAGNOSIS.scope((), work).await
    }

    /// Runs a query through rules, cache and upstream.
    pub async fn query(&self, query: &Query) -> Outcome {
        self.run(query, None).await
    }
    /// Runs a query and records every step.
    pub async fn explain(&self, query: &Query) -> (Outcome, Explanation) {
        self.explain_with_limit(query, None).await
    }

    async fn explain_with_limit(
        &self,
        query: &Query,
        limit: Option<Duration>,
    ) -> (Outcome, Explanation) {
        let mut explanation = Explanation {
            confirmation: None,
            family_observation: None,
            destination: None,
            name: query.question.name().to_ascii(),
            query_type: query.question.query_type().to_string(),
            origin: origin_name(query.origin),
            shortcut: None,
            hosts: None,
            rules: None,
            selection: None,
            servers: Vec::new(),
            cache: None,
            group: None,
            result: ResultView::default(),
            elapsed_ms: 0,
            answer_server: None,
        };
        let start = Instant::now();
        let lookup = self.run(query, Some(&mut explanation));
        let outcome = match limit {
            Some(limit) => timeout(limit, lookup).await.unwrap_or_else(|_| {
                Outcome::Failed(FlowError::new(
                    FlowErrorKind::Timeout,
                    "DNS lookup timed out",
                ))
            }),
            None => lookup.await,
        };
        if let Outcome::Answer { hosts, .. } = &outcome {
            explanation.hosts.clone_from(hosts);
        }
        explanation.elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        explanation.result = match &outcome {
            Outcome::Answer { message, .. } => ResultView {
                rcode: Some(message::rcode_name(message.metadata.response_code)),
                addresses: message::addresses(message),
                ttl: message::min_ttl(message),
                error: None,
            },
            Outcome::Refused => ResultView {
                error: Some("rejected: refused".into()),
                ..Default::default()
            },
            Outcome::Dropped => ResultView {
                error: Some("rejected: drop".into()),
                ..Default::default()
            },
            Outcome::Failed(e) => ResultView {
                error: Some(e.to_string()),
                ..Default::default()
            },
        };
        (outcome, explanation)
    }

    fn shortcut(&self, query: &Query, domain: Option<&DomainName>) -> Option<Shortcut> {
        if query.origin != Origin::Hijack {
            return None;
        }
        let t = query.question.query_type();
        if t == RecordType::HTTPS && self.0.options.reject_https {
            return Some(Shortcut::HttpsRejected);
        }
        if self.0.options.destination.is_some()
            && domain.is_some_and(|n| APPLICATION_SIGNAL_NAMES.contains(&n.as_str()))
        {
            return Some(Shortcut::ApplicationSignal);
        }
        match (self.0.options.hijack_strategy, t) {
            (Some(ResolveStrategy::Ipv4Only), RecordType::AAAA)
            | (Some(ResolveStrategy::Ipv6Only), RecordType::A) => Some(Shortcut::FamilyExcluded),
            _ => None,
        }
    }

    fn select(
        &self,
        query: &Query,
        domain: &DomainName,
        explain: bool,
    ) -> (rivulet_route::Decision, bool, Option<serde_json::Value>) {
        let flow = &query.flow;
        let mut facts = Facts::new(Target::Domain(domain.clone(), flow.port.unwrap_or(0)));
        facts.query_type = Some(query.question.query_type().into());
        facts.origin = Some(query.origin);
        facts.network = flow.network;
        facts.ip_protocol = flow.ip_protocol;
        facts.source_ip = flow.source.map(|s| s.ip());
        facts.source_port = flow.source.map(|s| s.port());
        facts.inbound = flow.inbound.clone();
        facts.auth_user = flow.auth_user.clone();
        facts.mode = flow.mode.clone();
        facts.current_network = self.current_network();
        facts.claims = Some(self.0.claims.clone());
        let table = if self.is_node() {
            self.0.table.node_rules()
        } else {
            &self.0.table
        };
        let mut evaluation = table.evaluate(&facts, explain);
        let mut passed = false;
        let decision = loop {
            match evaluation.step() {
                Step::Done(decision)
                    if decision
                        .action
                        .as_ref()
                        .is_some_and(|action| self.unreal(query, action))
                        && evaluation.pass_over("FakeIP answers applications only") =>
                {
                    passed = true;
                }
                Step::Done(decision) => break decision,
                // DNS rules cannot depend on resolving the name they route.
                Step::Need(rivulet_route::Need::Resolve) => evaluation
                    .supply(Answer::Resolved {
                        result: Resolution::Failed(FlowErrorKind::Unsupported),
                        server: None,
                        elapsed_ms: 0,
                    })
                    .expect("pending resolve"),
                Step::Need(rivulet_route::Need::Protocol | rivulet_route::Need::Process) => {
                    unreachable!("DNS rules cannot sniff protocols")
                }
                Step::Need(rivulet_route::Need::Domain) => evaluation
                    .supply(Answer::Domain {
                        name: None,
                        source: DomainSource::Sniff,
                        elapsed_ms: 0,
                    })
                    .expect("pending domain"),
            }
        };
        let trace = evaluation
            .trace()
            .and_then(|t| serde_json::to_value(t).ok());
        (decision, passed, trace)
    }

    /// Whether `action` answers `query` with an address of no use to it. A
    /// FakeIP address is only good for an application that connects to it
    /// through Rivulet; Rivulet's own lookups need real addresses.
    fn unreal(&self, query: &Query, action: &Action) -> bool {
        query.origin != Origin::Hijack
            && matches!(action, Action::Server(tag)
                if self.0.servers.get(tag).is_some_and(|s| s.info().kind == ServerKind::FakeIp))
    }

    fn involved(&self, tag: &Tag, out: &mut Vec<ServerView>) {
        if out.iter().any(|v| &v.info.tag == tag) {
            return;
        }
        let Some(server) = self.0.servers.get(tag) else {
            return;
        };
        out.push(ServerView::new(server.as_ref(), self.is_node()));
        if server.info().kind == ServerKind::Group {
            for child in self.0.children.get(tag).into_iter().flatten() {
                self.involved(child, out);
            }
        }
    }

    fn fixed_answer(&self, query: &Query, name: &DomainName) -> Option<Outcome> {
        let (message, source) = self.hosts_answer(name, &query.question)?;
        if !diagnosing() {
            if let Some(log) = &self.0.options.hosts_log {
                log(query, &source);
            }
            if let Some(map) = &self.0.options.reverse {
                map.record(name, &message::addresses_with_ttl(&message));
            }
        }
        Some(Outcome::Answer {
            network_dns: false,
            message,
            server: None,
            hosts: Some(source),
            cached: false,
        })
    }

    async fn run(&self, query: &Query, mut explain: Option<&mut Explanation>) -> Outcome {
        let domain = query.question.domain();
        let policy = self.0.options.destination.as_ref();
        let by_route = policy.is_some() && query.origin == Origin::Hijack;
        if by_route
            && matches!(
                query.question.query_type(),
                RecordType::A | RecordType::AAAA | RecordType::HTTPS
            )
            && let Some(name) = &domain
            && let Some((message, reason)) =
                self.0.confirmations.load().answer(name, &query.question)
        {
            if let Some(e) = explain {
                e.confirmation = Some(reason);
                e.shortcut = Some(Shortcut::AuthoritativeNegative);
                e.cache = Some(CacheStatus::Hit);
            }
            return Outcome::Answer {
                network_dns: false,
                message,
                server: None,
                hosts: None,
                cached: false,
            };
        }
        // By destination, the system's hosts file only speaks for direct names.
        if let Some(name) = &domain
            && !self.is_node()
            && ((!by_route && self.2.is_none()) || self.0.options.hosts.contains_key(name.as_str()))
            && let Some(answer) = self.fixed_answer(query, name)
        {
            return answer;
        }
        if let Some(shortcut) = self.shortcut(query, domain.as_ref()) {
            if let Some(e) = explain.as_deref_mut() {
                e.shortcut = Some(shortcut);
            }
            let mut message = message::empty_answer(&query.question);
            if shortcut == Shortcut::ApplicationSignal {
                message.metadata.response_code = ResponseCode::NXDomain;
            }
            return Outcome::Answer {
                network_dns: false,
                message,
                server: None,
                hosts: None,
                cached: false,
            };
        }
        let bootstrap = self.1 == rivulet_core::flow::ResolvePurpose::DnsBootstrap;
        // A login page in front of the network is only reachable on it.
        let captive = !self.is_node()
            && domain.as_ref().is_some_and(|name| {
                self.0
                    .options
                    .captive_portal
                    .as_ref()
                    .is_some_and(|is_portal| is_portal(name))
            });
        let mut unreal = false;
        let mut inferred = false;
        let (action, lan, explicit_rule) = match domain.as_ref() {
            _ if bootstrap => (None, false, false),
            _ if captive => (None, true, false),
            Some(domain) => {
                let (decision, passed, trace) = self.select(query, domain, explain.is_some());
                unreal = passed;
                inferred = decision.inferred.is_some();
                if let Some(e) = explain.as_deref_mut() {
                    e.rules = trace;
                }
                (
                    decision.action,
                    decision.inferred.as_deref() == Some(rivulet_route::LAN_RESOLVER),
                    decision.rule.is_some(),
                )
            }
            None => {
                if let Some(e) = explain.as_deref_mut() {
                    e.shortcut = Some(Shortcut::NotHostName);
                }
                (self.0.fallback.clone().map(Action::Server), false, false)
            }
        };
        // Where the last word is FakeIP's, the network's servers have it.
        unreal |= action
            .as_ref()
            .is_some_and(|action| self.unreal(query, action));
        let mut action = action.filter(|action| !self.unreal(query, action));
        // A DNS default still answers when no explicit traffic rule selects
        // another answer. In particular, a peer's inferred route is not a proxy.
        if by_route
            && !captive
            && !bootstrap
            && (inferred || action.is_none())
            && let (Some(policy), Some(name)) = (policy, &domain)
            && let decision = policy.decide(
                name,
                &query.flow,
                self.0.claims.clone(),
                self.current_network(),
                inferred,
            )
            && (!inferred || decision.rule.is_some())
        {
            let kind = decision.kind;
            if let Some(e) = explain.as_deref_mut() {
                if inferred {
                    e.rules = None;
                }
                e.destination = Some(decision);
            }
            match kind {
                crate::Destination::Proxy | crate::Destination::IpRule => {
                    return match crate::fakeip::answer(&query.question, &policy.pool, 1) {
                        Ok(message) => Outcome::Answer {
                            network_dns: false,
                            message,
                            server: None,
                            hosts: None,
                            cached: false,
                        },
                        Err(error) => Outcome::Failed(error),
                    };
                }
                crate::Destination::Block => {
                    return Outcome::Answer {
                        network_dns: false,
                        message: message::empty_answer(&query.question),
                        server: None,
                        hosts: None,
                        cached: false,
                    };
                }
                crate::Destination::Direct => action = None,
            }
        }
        if (by_route || (self.2.is_some() && lan))
            && let Some(answer) = domain
                .as_ref()
                .and_then(|name| self.fixed_answer(query, name))
        {
            if let Some(e) = explain.as_deref_mut() {
                e.rules = None;
            }
            return answer;
        }
        // The leaf is already chosen. Re-evaluating a selector here could send
        // the query through a different node from the application's connection.
        let proxy = self
            .2
            .as_deref()
            .filter(|_| query.origin == Origin::Outbound && !lan && action.is_none());
        let network = if proxy.is_some() {
            None
        } else if bootstrap
            || lan
            || ((self.is_node() || policy.is_some() || unreal) && action.is_none())
        {
            self.0.options.network_dns.as_ref()
        } else {
            None
        };
        let implicit = proxy.map(|p| &p.server).or(network);
        let selection = match &action {
            None if let Some(server) = implicit => {
                if self.is_node()
                    && let Some(e) = explain.as_deref_mut()
                {
                    e.shortcut = Some(Shortcut::NodeNetworkDns);
                }
                Selection::Server {
                    server: server.info().tag.clone(),
                }
            }
            Some(Action::Server(tag)) => Selection::Server {
                server: tag.clone(),
            },
            Some(Action::Reject(RejectMethod::Drop)) => Selection::Reject { method: "drop" },
            Some(Action::Reject(_)) => Selection::Reject { method: "refused" },
            _ => Selection::None,
        };
        if let Some(e) = explain.as_deref_mut() {
            e.selection = Some(selection.clone());
        }
        let tag = match selection {
            Selection::Server { server } => server,
            Selection::Reject { method: "drop" } => return Outcome::Dropped,
            Selection::Reject { .. } => return Outcome::Refused,
            Selection::None => {
                return Outcome::Failed(FlowError::new(
                    FlowErrorKind::Dns,
                    "no DNS server selected",
                ));
            }
        };
        let Some(server) = implicit.or_else(|| self.0.servers.get(&tag)) else {
            return Outcome::Failed(FlowError::new(
                FlowErrorKind::Dns,
                format!("DNS server '{tag}' is not available"),
            ));
        };
        if query.origin == Origin::Hijack
            && query.question.query_type() == RecordType::AAAA
            && self.0.options.hijack_strategy.is_none()
            && !explicit_rule
            && !matches!(server.info().kind, ServerKind::FakeIp | ServerKind::Group)
            && let Some((routes, current)) = &self.0.options.family_observation
            && let Some(id) = current()
            && let Some(name) = domain.as_ref()
            && routes
                .decide(
                    name,
                    &query.flow,
                    self.0.claims.clone(),
                    self.current_network(),
                    inferred,
                )
                .kind
                == crate::Destination::Direct
        {
            if let Some(e) = explain {
                e.shortcut = Some(Shortcut::FamilyUnreachable);
                e.family_observation = Some(id);
            }
            return Outcome::Answer {
                message: message::empty_answer(&query.question),
                server: None,
                network_dns: false,
                hosts: None,
                cached: false,
            };
        }
        if let Some(e) = explain.as_deref_mut() {
            if implicit.is_some() {
                let mut view = ServerView::new(server.as_ref(), self.is_node());
                if let Some(p) = proxy {
                    view.info.detour = Some(p.via.clone());
                    view.egress = p.via.to_string();
                }
                e.servers.push(view);
            } else {
                self.involved(&tag, &mut e.servers);
            }
        }
        match self
            .0
            .cache
            .query_scoped(
                server,
                &query.question,
                network.is_some(),
                self.is_node(),
                proxy.map(|p| p.id),
            )
            .await
        {
            Ok(mut cached) => {
                if captive {
                    message::set_ttl(&mut cached.message, 1);
                }
                if let Some(e) = explain {
                    e.answer_server = cached
                        .answer_server
                        .or_else(|| (server.info().kind != ServerKind::Group).then(|| tag.clone()));
                    if let Some(view) = e
                        .servers
                        .iter_mut()
                        .find(|v| Some(&v.info.tag) == e.answer_server.as_ref())
                    {
                        if let Some(path) = cached.path {
                            view.egress.clone_from(&path.egress);
                            view.info.address.clone_from(&path.address);
                            view.encrypted = path.encrypted;
                            view.plaintext_direct = !path.encrypted && path.egress == "direct";
                        } else if view.info.kind == ServerKind::FakeIp {
                            view.egress = "local".into();
                        } else if view.info.kind == ServerKind::Tailscale
                            && matches!(cached.status, CacheStatus::Hit | CacheStatus::Stale)
                        {
                            view.egress = "cache".into();
                        }
                    }
                    e.cache = Some(cached.status);
                    e.group = cached.group.map(|g| (*g).clone());
                }
                // A network whose own resolver hands out fake addresses may use
                // the same ones. An application that connects to one comes here
                // with an address that was never issued, so it gets one that
                // was: the direct connection asks that resolver again.
                if by_route
                    && let Some(policy) = policy
                    && message::addresses(&cached.message)
                        .iter()
                        .any(|ip| policy.pool.contains(*ip))
                {
                    return match crate::fakeip::answer(&query.question, &policy.pool, 1) {
                        Ok(message) => Outcome::Answer {
                            network_dns: false,
                            message,
                            server: Some(tag),
                            hosts: None,
                            cached: false,
                        },
                        Err(error) => Outcome::Failed(error),
                    };
                }
                Outcome::Answer {
                    network_dns: network.is_some(),
                    message: cached.message,
                    server: Some(tag),
                    hosts: None,
                    cached: matches!(cached.status, CacheStatus::Hit | CacheStatus::Stale),
                }
            }
            Err(error) => Outcome::Failed(error),
        }
    }

    fn hosts_answer(
        &self,
        name: &DomainName,
        question: &Question,
    ) -> Option<(Message, HostsSource)> {
        let options = &self.0.options;
        let strategy = options.hijack_strategy;
        if let Some(addresses) = options.hosts.get(name.as_str()) {
            return Some((
                hosts::answer(question, strategy, addresses.iter().copied()),
                HostsSource::Config,
            ));
        }
        options
            .system_hosts
            .as_ref()?
            .read()
            .unwrap()
            .answer(name, question, strategy)
    }

    /// Addresses of one family for `name`, through the query path, with the
    /// server that answered; `trace` is told about an answer.
    async fn traced_addresses(
        &self,
        name: &DomainName,
        family: RecordType,
        origin: Origin,
        flow: &FlowFacts,
        trace: Option<&rivulet_core::flow::LookupTrace>,
    ) -> (Result<Vec<IpAddr>, FlowError>, Option<Tag>, bool) {
        let query = Query {
            question: Question::for_domain(name, family),
            origin,
            flow: flow.clone(),
        };
        let started = Instant::now();
        let outcome = self.query(&query).await;
        if let Some(trace) = trace
            && let Outcome::Answer {
                message,
                server,
                cached,
                ..
            } = &outcome
            && message.metadata.response_code == ResponseCode::NoError
        {
            let answers: Vec<(IpAddr, u32)> = message::addresses_with_ttl(message)
                .into_iter()
                .filter(|(ip, _)| ip.is_ipv4() == (family == RecordType::A))
                .collect();
            trace(rivulet_core::flow::LookupFacts {
                query_type: if family == RecordType::A { "A" } else { "AAAA" },
                server: server.clone(),
                via: self
                    .2
                    .as_ref()
                    .filter(|p| server.as_ref() == Some(&p.server.info().tag))
                    .map(|p| p.via.clone()),
                ttl: answers.iter().map(|(_, ttl)| *ttl).min(),
                addresses: answers.into_iter().map(|(ip, _)| ip).collect(),
                elapsed: started.elapsed(),
                cached: *cached,
            });
        }
        let blocked = match self.is_node() {
            false => self.blocked(name, &outcome),
            true => None,
        };
        let (result, server, network_dns) = Self::address_result(name, family, outcome);
        let result = match blocked {
            // The rules may be about the address of nowhere.
            Some(e) if origin == Origin::Outbound || result.is_err() => Err(e),
            _ => result,
        };
        (result, server, network_dns)
    }

    /// The answer of a server that blocks `name`, as one that filters
    /// advertisements does, rather than fails: it turns this name away and
    /// answers others. The error has the reason `dns.blocked`. The
    /// hosts files say so by themselves.
    fn blocked(&self, name: &DomainName, outcome: &Outcome) -> Option<FlowError> {
        let Outcome::Answer {
            message,
            server,
            hosts,
            ..
        } = outcome
        else {
            return None;
        };
        let by = match server {
            Some(tag) if self.0.cache.serves(tag) => tag.as_str(),
            None if hosts.is_some() => "hosts",
            _ => return None,
        };
        message::turns_away(message).then(|| {
            FlowError::new(
                FlowErrorKind::Dns,
                format!("{} is blocked by DNS ({by})", name.as_str()),
            )
            .with_reason(rivulet_core::reason::Reason::dns_blocked(by.into()))
        })
    }

    fn address_result(
        name: &DomainName,
        family: RecordType,
        outcome: Outcome,
    ) -> (Result<Vec<IpAddr>, FlowError>, Option<Tag>, bool) {
        match outcome {
            Outcome::Answer {
                network_dns,
                message,
                server,
                ..
            } => {
                let result = match message.metadata.response_code {
                    ResponseCode::NoError => Ok(message::addresses(&message)
                        .into_iter()
                        .filter(|ip| ip.is_ipv4() == (family == RecordType::A))
                        .collect()),
                    code => {
                        let code = message::rcode_name(code);
                        Err(FlowError::new(
                            FlowErrorKind::Dns,
                            format!("{code} for {}", name.as_str()),
                        )
                        .with_reason(rivulet_core::reason::Reason::dns_response_error(code)))
                    }
                };
                (result, server, network_dns)
            }
            Outcome::Refused | Outcome::Dropped => (
                Err(FlowError::new(
                    FlowErrorKind::Rejected,
                    "DNS rule rejected the query",
                )),
                None,
                false,
            ),
            Outcome::Failed(e) => (Err(e), None, false),
        }
    }

    /// Explains each family of a route-origin lookup in strategy order.
    /// One family's deadline does not discard the other family's answer.
    pub async fn explain_addresses(
        &self,
        name: &DomainName,
        strategy: ResolveStrategy,
        flow: &FlowFacts,
        limit: Duration,
    ) -> Vec<AddressExplanation> {
        let lookup = |family| async move {
            let query = Query {
                question: Question::for_domain(name, family),
                origin: Origin::Route,
                flow: flow.clone(),
            };
            let (outcome, explanation) = self.explain_with_limit(&query, Some(limit)).await;
            AddressExplanation {
                family,
                result: Self::address_result(name, family, outcome).0,
                explanation,
            }
        };
        match *families(strategy) {
            [first, second] => {
                let (first, second) = tokio::join!(lookup(first), lookup(second));
                vec![first, second]
            }
            [only] => vec![lookup(only).await],
            _ => unreachable!("address strategies have one or two families"),
        }
    }

    /// Whether an observation about network DNS still applies under the current DNS policy.
    pub fn uses_network_dns(
        &self,
        name: &DomainName,
        flow: &FlowFacts,
        strategy: ResolveStrategy,
    ) -> bool {
        families(strategy).iter().all(|&family| {
            let query = Query {
                question: Question::for_domain(name, family),
                origin: Origin::Route,
                flow: flow.clone(),
            };
            if self.hosts_answer(name, &query.question).is_some() {
                return false;
            }
            let (decision, ..) = self.select(&query, name, false);
            decision.rule.is_none()
                && decision.action.is_none()
                && (self.0.options.destination.is_some()
                    || decision.inferred.as_deref() == Some(rivulet_route::LAN_RESOLVER))
        })
    }

    /// Resolves `name` under `strategy`; preferred family first.
    pub async fn resolve(
        &self,
        name: &DomainName,
        strategy: ResolveStrategy,
        origin: Origin,
        flow: &FlowFacts,
    ) -> Result<Vec<IpAddr>, FlowError> {
        self.lookup(name, strategy, origin, flow).await.result
    }

    /// Resolves `name` under `strategy` like [`Dns::resolve`], and reports
    /// which servers answered.
    pub async fn lookup(
        &self,
        name: &DomainName,
        strategy: ResolveStrategy,
        origin: Origin,
        flow: &FlowFacts,
    ) -> Lookup {
        self.lookup_until(name, strategy, origin, flow, None).await
    }

    /// Returns any usable answer before the caller's overall lookup deadline.
    pub async fn lookup_until(
        &self,
        name: &DomainName,
        strategy: ResolveStrategy,
        origin: Origin,
        flow: &FlowFacts,
        deadline: Option<tokio::time::Instant>,
    ) -> Lookup {
        self.traced_lookup(name, strategy, origin, flow, deadline, None)
            .await
    }

    /// [`Dns::resolve`], telling `trace` about each answer.
    pub async fn resolve_traced(
        &self,
        name: &DomainName,
        strategy: ResolveStrategy,
        origin: Origin,
        flow: &FlowFacts,
        trace: Option<&rivulet_core::flow::LookupTrace>,
    ) -> Result<Vec<IpAddr>, FlowError> {
        self.traced_lookup(name, strategy, origin, flow, None, trace)
            .await
            .result
    }

    async fn traced_lookup(
        &self,
        name: &DomainName,
        strategy: ResolveStrategy,
        origin: Origin,
        flow: &FlowFacts,
        mut deadline: Option<tokio::time::Instant>,
        trace: Option<&rivulet_core::flow::LookupTrace>,
    ) -> Lookup {
        let families = families(strategy);
        let mut pending = families
            .iter()
            .enumerate()
            .map(|(index, &family)| async move {
                (
                    index,
                    self.traced_addresses(name, family, origin, flow, trace)
                        .await,
                )
            })
            .collect::<FuturesUnordered<_>>();
        let mut replies = Vec::with_capacity(families.len());
        while let Some((index, (result, tag, network))) = match deadline {
            Some(at) => tokio::time::timeout_at(at, pending.next())
                .await
                .ok()
                .flatten(),
            None => pending.next().await,
        } {
            if origin == Origin::Route && result.as_ref().is_ok_and(|ips| !ips.is_empty()) {
                let grace = tokio::time::Instant::now() + rivulet_transport::RESOLUTION_DELAY;
                deadline = Some(deadline.map_or(grace, |end| end.min(grace)));
            }
            replies.push((index, (result, tag, network)));
        }
        replies.sort_by_key(|(index, _)| *index);
        let mut ips = Vec::new();
        let mut servers = Vec::new();
        let mut network_only = true;
        let mut answered = false;
        let mut error = None;
        for (_, (result, tag, network)) in replies {
            if let Some(tag) = tag
                && !servers.contains(&tag)
            {
                servers.push(tag);
            }
            match result {
                Ok(batch) => {
                    answered = true;
                    if !batch.is_empty() {
                        network_only &= network;
                    }
                    ips.extend(batch);
                }
                Err(e) => {
                    error.get_or_insert(e);
                }
            }
        }
        Lookup {
            network_only: network_only && !ips.is_empty(),
            result: if pending.is_empty() || !ips.is_empty() {
                if answered {
                    Ok(ips)
                } else {
                    Err(error.expect("all families returned errors"))
                }
            } else {
                Err(FlowError::new(
                    FlowErrorKind::Timeout,
                    "routing resolution timed out",
                ))
            },
            servers,
        }
    }

    /// The batches of [`Resolver::resolve_batches`] for `name`, owning
    /// everything they need: one lookup per family the strategy permits.
    pub fn batches(
        &self,
        name: &DomainName,
        strategy: ResolveStrategy,
        origin: Origin,
        flow: FlowFacts,
    ) -> ResolveBatches<'static> {
        self.traced_batches(name, strategy, origin, flow, None)
    }

    /// [`Dns::batches`], telling `trace` about each answer.
    pub fn traced_batches(
        &self,
        name: &DomainName,
        strategy: ResolveStrategy,
        origin: Origin,
        flow: FlowFacts,
        trace: Option<rivulet_core::flow::LookupTrace>,
    ) -> ResolveBatches<'static> {
        let flow = Arc::new(flow);
        let lookups: FuturesUnordered<_> = families(strategy)
            .iter()
            .map(|&family| {
                let (dns, name, flow, trace) =
                    (self.clone(), name.clone(), flow.clone(), trace.clone());
                async move {
                    dns.traced_addresses(&name, family, origin, &flow, trace.as_ref())
                        .await
                        .0
                }
            })
            .collect();
        Box::pin(lookups)
    }

    /// Handles a hijacked query from a client; none means send nothing back.
    ///
    /// Malformed or unsupported requests get FORMERR or NOTIMP. The response
    /// is not truncated here; the inbound fits it to its transport.
    pub async fn handle(&self, request: &Message, client: &ClientInfo) -> Option<Message> {
        if request.metadata.message_type != MessageType::Query {
            return None;
        }
        if request.metadata.op_code != OpCode::Query {
            return Some(message::reply(request, None, ResponseCode::NotImp));
        }
        // Only version 0 exists; the reply names it (RFC 6891, section 6.1.3).
        if request.edns.as_ref().is_some_and(|e| e.version() != 0) {
            return Some(message::reply(request, None, ResponseCode::BADVERS));
        }
        let [q] = request.queries.as_slice() else {
            return Some(message::reply(request, None, ResponseCode::FormErr));
        };
        if q.query_class() != DNSClass::IN {
            return Some(message::reply(request, None, ResponseCode::NotImp));
        }
        let query = Query {
            question: Question::new(q.name(), q.query_type()),
            origin: Origin::Hijack,
            flow: FlowFacts {
                inbound: client.inbound.clone(),
                source: Some(client.source),
                network: match client.network {
                    flow::Network::Tcp => Some(Network::Tcp),
                    flow::Network::Udp => Some(Network::Udp),
                    flow::Network::Icmp => Some(Network::Icmp),
                    flow::Network::Ip(_) => None,
                },
                ip_protocol: Some(client.network.ip_protocol(client.source.is_ipv6())),
                mode: client.mode.clone(),
                ..Default::default()
            },
        };
        match self.query(&query).await {
            Outcome::Answer {
                message,
                server,
                hosts,
                ..
            } => {
                let fake = server
                    .as_ref()
                    .and_then(|t| self.0.servers.get(t))
                    .is_some_and(|s| s.info().kind == ServerKind::FakeIp);
                if server.is_some()
                    && !fake
                    && hosts.is_none()
                    && let (Some(map), Some(name)) =
                        (&self.0.options.reverse, query.question.domain())
                {
                    map.record(&name, &message::addresses_with_ttl(&message));
                }
                Some(message::reply(
                    request,
                    Some(&message),
                    ResponseCode::NoError,
                ))
            }
            Outcome::Refused => Some(message::reply(request, None, ResponseCode::Refused)),
            Outcome::Dropped => None,
            Outcome::Failed(_) => Some(message::reply(request, None, ResponseCode::ServFail)),
        }
    }
}

/// One family of an explained address lookup.
#[derive(Debug)]
pub struct AddressExplanation {
    /// DNS record type queried.
    pub family: RecordType,
    /// Addresses of this family or the failure.
    pub result: Result<Vec<IpAddr>, FlowError>,
    /// Query explanation, which may be partial after a timeout.
    pub explanation: Explanation,
}

/// Result of [`Dns::lookup`].
#[derive(Debug)]
pub struct Lookup {
    /// Every usable address came from the implicitly selected current-network DNS.
    pub network_only: bool,
    /// Addresses in strategy order, or why none were obtained.
    pub result: Result<Vec<IpAddr>, FlowError>,
    /// Servers that answered, in strategy order (one per family at most).
    pub servers: Vec<Tag>,
}

/// Where a hijacked query came from.
#[derive(Clone, Debug)]
pub struct ClientInfo {
    /// Inbound that received it.
    pub inbound: Option<Tag>,
    /// Client address.
    pub source: SocketAddr,
    /// Transport it arrived on.
    pub network: flow::Network,
    /// Current routing mode, for `mode` conditions of DNS rules.
    pub mode: Option<String>,
}

fn families(strategy: ResolveStrategy) -> &'static [RecordType] {
    match strategy {
        ResolveStrategy::Ipv4Only => &[RecordType::A],
        ResolveStrategy::Ipv6Only => &[RecordType::AAAA],
        ResolveStrategy::PreferIpv4 => &[RecordType::A, RecordType::AAAA],
        ResolveStrategy::PreferIpv6 => &[RecordType::AAAA, RecordType::A],
    }
}

struct OriginResolver {
    dns: Dns,
    origin: Origin,
    flow: FlowFacts,
}
impl Resolver for OriginResolver {
    fn resolve<'a>(
        &'a self,
        name: &'a DomainName,
        strategy: ResolveStrategy,
    ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
        Box::pin(self.dns.resolve(name, strategy, self.origin, &self.flow))
    }
    fn resolve_traced<'a>(
        &'a self,
        name: &'a DomainName,
        strategy: ResolveStrategy,
        trace: Option<rivulet_core::flow::LookupTrace>,
    ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
        Box::pin(async move {
            self.dns
                .resolve_traced(name, strategy, self.origin, &self.flow, trace.as_ref())
                .await
        })
    }
    fn resolve_batches<'a>(
        &'a self,
        name: &'a DomainName,
        strategy: ResolveStrategy,
    ) -> ResolveBatches<'a> {
        self.dns
            .batches(name, strategy, self.origin, self.flow.clone())
    }
    fn resolve_batches_traced<'a>(
        &'a self,
        name: &'a DomainName,
        strategy: ResolveStrategy,
        trace: Option<rivulet_core::flow::LookupTrace>,
    ) -> ResolveBatches<'a> {
        self.dns
            .traced_batches(name, strategy, self.origin, self.flow.clone(), trace)
    }
}
