//! From an admitted offer to a relayed flow: admission, routing, outbound
//! connection, acceptance and relaying.
use crate::sniff::{Inspection, MAX_SNIFF, Sniffed, http_host, sniff, stream_protocol};
use crate::{
    engine::{EngineError, Inner},
    flows::{
        DecidedBy, FlowEntry, KnownDomain, RecentFlow, Resolved, RouteInfo, admitted_ms,
        process_app, process_name, protocol_observation,
    },
    process::{ProcessLookup, SessionLookup, Socket, Ticket},
    relay::{End, Failure, Peer, Side, Watch, relay},
    snapshot::{Instance, Role, Snapshot},
    timing::Mark,
    transfer::Dir,
};
use rivulet_config::rules::{Action, Network as RouteNetwork, Origin, Protocol, RejectMethod};
use rivulet_control::{
    Event, EventKind, FlowEnd, FlowEndReason, FlowRejection, RejectCause,
    types::{
        DomainSource as NameSource, Explain, ExplainSubject, Flow, FlowEndInfo, FlowRefusal,
        FlowState, Network, RouteSummary, SelectorChoice, TrafficBytes,
    },
};
use rivulet_core::reason::Reason;
use rivulet_core::stream::Duplex;
use rivulet_core::{
    addr::{DomainName, Target},
    buf::AllocHint,
    component::ComponentKind,
    component::FlowSink,
    error::{FlowError, FlowErrorKind},
    flow::{AddressObserver as _, ConnectObservation, FlowContext, Observation},
    offer::{AcceptReply, DatagramOffer, StreamOffer},
    tag::Tag,
};
use rivulet_dns::FlowFacts;
use rivulet_route::{
    Answer, Decision, DomainFact, DomainSource, Facts, Need, ProtocolSniff, Resolution, Step, Table,
};
use serde_json::{Value, json};
use std::{future::poll_fn, task::Poll, time::Duration};
use std::{
    net::{IpAddr, SocketAddr},
    sync::{Arc, Weak, atomic::Ordering},
    time::Instant,
};
use tokio::sync::SemaphorePermit;

pub(crate) fn unmapped_fakeip_message(ip: IpAddr) -> String {
    format!(
        "FakeIP address {ip} has no domain mapping: this kernel never issued it or the mapping was reclaimed"
    )
}

/// The peer of a Tailscale endpoint with the address `ip`, by the
/// endpoints' live or last known network maps.
pub(crate) fn tailnet_peer(
    snapshot: &Snapshot,
    ip: IpAddr,
) -> Option<rivulet_core::component::TailnetNode> {
    if snapshot.route_table.tailnets().is_empty() {
        return None;
    }
    let ip = ip.to_canonical();
    snapshot
        .tailnet_maps(&snapshot.route_table, None)
        .values()
        .find_map(|map| map.nodes.get(&ip).cloned())
}

/// `facts` with `owner` as its process, when routing did not look it up.
pub(crate) fn with_owner(
    facts: Option<&Facts>,
    owner: Option<Arc<rivulet_route::ProcessIdentity>>,
) -> Option<std::borrow::Cow<'_, Facts>> {
    let facts = facts?;
    match owner {
        Some(owner) if facts.process.is_none() => {
            let mut facts = facts.clone();
            facts.process = Some(Arc::new(rivulet_route::ProcessObservation {
                result: Ok((*owner).clone()),
                elapsed_ms: 0,
            }));
            Some(std::borrow::Cow::Owned(facts))
        }
        _ => Some(std::borrow::Cow::Borrowed(facts)),
    }
}

/// What is known of a refused flow: its owner and the query that got its
/// FakeIP address.
fn rejected_detail(
    process: Option<&rivulet_route::ProcessIdentity>,
    fakeip: Option<rivulet_control::types::FakeIpQuery>,
) -> Option<Box<rivulet_control::types::FlowDetail>> {
    let detail = rivulet_control::types::FlowDetail {
        pid: process.and_then(|p| p.pid),
        uid: process.and_then(|p| p.uid),
        process_path: process.and_then(|p| p.path.clone()),
        dns: fakeip.map(|fakeip| rivulet_control::types::FlowDns {
            fakeip: Some(fakeip),
            lookups: Vec::new(),
        }),
        ..Default::default()
    };
    (detail != Default::default()).then(|| Box::new(detail))
}

pub(crate) fn unmapped_fakeip_reason(inbound: Option<&Instance>) -> Reason {
    if inbound.is_some_and(|instance| instance.protocol == crate::tun::TUN_TYPE) {
        Reason::route_fakeip_unmapped()
    } else {
        Reason::route_fakeip_expired()
    }
}

/// The sink handed to one inbound instance, so flows know which instance
/// admitted them.
pub(crate) struct InboundSink {
    engine: Weak<Inner>,
    instance: Weak<Instance>,
}
impl InboundSink {
    pub fn new(engine: Weak<Inner>, instance: Weak<Instance>) -> Self {
        Self { engine, instance }
    }
}
impl FlowSink for InboundSink {
    fn socket_failed(&self, role: &'static str) {
        if let Some(engine) = self.engine.upgrade() {
            engine.socket_failed(role);
        }
    }

    fn accept_stream(&self, ctx: FlowContext, offer: Box<dyn StreamOffer>) {
        // Without an engine the offer is dropped, which rejects it.
        if let Some(engine) = self.engine.upgrade() {
            tokio::spawn(engine.dispatch_stream(self.instance.upgrade(), ctx, offer));
        }
    }
    fn accept_datagrams(&self, ctx: FlowContext, offer: Box<dyn DatagramOffer>) {
        if let Some(engine) = self.engine.upgrade() {
            if let rivulet_core::flow::Network::Icmp | rivulet_core::flow::Network::Ip(_) =
                ctx.network
            {
                tokio::spawn(engine.dispatch_packets(self.instance.upgrade(), ctx, offer));
            } else {
                tokio::spawn(engine.dispatch_datagrams(self.instance.upgrade(), ctx, offer));
            }
        }
    }
}

/// The outbound routing chose for a flow.
pub(crate) struct Routed {
    /// Instance that dials.
    pub leaf: Arc<Instance>,
    /// Selectors passed and the leaf.
    pub instances: Vec<Arc<Instance>>,
    pub info: RouteInfo,
}

/// State needed after a TCP handshake, including the admission slot held
/// until the relay and its final accounting have finished.
struct EstablishedStream<'a> {
    confirmation: Option<(DomainName, Arc<rivulet_dns::Confirmations>)>,
    _admission: SemaphorePermit<'a>,
    entry: Arc<FlowEntry>,
    client: Duplex,
    server: Duplex,
    unsniffed: bool,
    leaf: Arc<Instance>,
    selectors: Vec<(Tag, Tag)>,
    /// Told when TCP to port 443 is answered: evidence on whether QUIC
    /// passes the path.
    witness: Option<Arc<crate::adaptation::PathState>>,
    /// Watches a direct flow's TLS handshake for an MTU black hole.
    mtu: Option<crate::mtu::DirectGuard>,
    /// Reads how a direct flow to port 80 is answered.
    portal: Option<Box<crate::adaptation::HttpWatch>>,
    /// The place of its socket among those whose owner is being found.
    owner: Option<crate::process::Ticket>,
}

/// Shown the first download of a flow, and the rest of a plain HTTP head
/// that began in it.
struct FirstDownload<'a> {
    entry: &'a FlowEntry,
    witness: Option<Arc<crate::adaptation::PathState>>,
    portal: Option<Box<crate::adaptation::HttpWatch>>,
}
impl Watch for FirstDownload<'_> {
    fn chunk(&self, chunk: &[u8]) -> bool {
        self.entry.timing.mark(Mark::FirstDownload);
        if let Some(path) = &self.witness {
            path.tcp_answered();
        }
        // The name the client asked for, sniffed from its request, before
        // the address it connected to.
        self.portal.as_ref().is_some_and(|portal| {
            let domain = self.entry.domain();
            portal.read(domain.as_ref().map(|(name, _)| name.as_str()), chunk)
        })
    }
    fn waiting(&self) -> bool {
        self.portal.as_ref().is_some_and(|portal| portal.waiting())
    }
}

/// A `reject` rule matched (or nothing matched at all).
pub(crate) struct Rejection {
    pub cause: RejectCause,
    /// Which rule refused, such as `rule 2 (ads)`.
    pub reason: String,
    pub details: Reason,
    /// `method: drop`: the client gets no answer.
    pub drop: bool,
    /// Table and facts that reproduce the decision for explanations.
    pub explain: (DecidedBy, Facts),
    /// The DNS lookup a `resolve` rule made.
    pub resolution: Option<Resolved>,
}

/// Why routing produced no usable outbound.
pub(crate) enum Refusal {
    /// Routing policy refused the flow.
    Policy(Box<Rejection>),
    /// The route chosen cannot be used, such as an unknown outbound.
    Failed(FlowError),
}
impl Refusal {
    /// The failure an inbound translates for its client.
    pub fn into_error(self) -> FlowError {
        match self {
            Self::Policy(r) => {
                let Rejection { reason, drop, .. } = *r;
                let kind = if drop {
                    FlowErrorKind::Dropped
                } else {
                    FlowErrorKind::Rejected
                };
                FlowError::new(kind, format!("rejected by {reason}"))
            }
            Self::Failed(e) => e,
        }
    }
}

/// Selector choices from a routing tag down to a dialing member.
pub(crate) struct Chain {
    pub choices: Vec<SelectorChoice>,
    pub fact_keys: Vec<String>,
    pub leaf: Arc<Instance>,
    pub instances: Vec<Arc<Instance>>,
    pub tags: Vec<Tag>,
    pub selectors: Vec<(Tag, Tag)>,
}

/// How long the first bytes of a stream are awaited when routing needs its
/// host name: long enough for a client's first flight, short enough not to
/// stall a protocol where the server talks first.
const SNIFF_TIMEOUT: Duration = Duration::from_millis(300);

/// First-payload observations available to a live route evaluation.
pub(crate) trait SniffSource: Send {
    fn sniff(&mut self, need: Need) -> rivulet_core::component::BoxFuture<'_, SniffResult>;
}

#[derive(Default)]
pub(crate) struct SniffResult {
    pub name: Option<DomainName>,
    pub protocol: Option<Protocol>,
}

/// A stream offer that routing may accept early to inspect its first bytes.
/// Until then it is answered as usual, keeping the delayed handshake.
pub(crate) struct Sniffer {
    offer: Option<Box<dyn StreamOffer>>,
    client: Option<Duplex>,
    /// Bytes read while sniffing; the outbound gets them first.
    prefix: Vec<u8>,
    /// A later rule may use the same prefix and remaining time.
    deadline: Option<tokio::time::Instant>,
    protocol: Option<Protocol>,
}

impl SniffSource for Sniffer {
    fn sniff(&mut self, need: Need) -> rivulet_core::component::BoxFuture<'_, SniffResult> {
        Box::pin(self.inspect(need))
    }
}

impl Sniffer {
    pub fn new(offer: Box<dyn StreamOffer>) -> Self {
        Self {
            offer: Some(offer),
            client: None,
            prefix: Vec::new(),
            deadline: None,
            protocol: None,
        }
    }

    async fn inspect(&mut self, need: Need) -> SniffResult {
        if let Some(offer) = self.offer.take() {
            self.client = offer.accept(AcceptReply::new()).await.ok();
            self.deadline = Some(tokio::time::Instant::now() + SNIFF_TIMEOUT);
        }
        let (Some(client), Some(deadline)) = (&mut self.client, self.deadline) else {
            return SniffResult::default();
        };
        loop {
            let prefix = &self.prefix[..self.prefix.len().min(MAX_SNIFF)];
            match need {
                Need::Domain => match if self.protocol == Some(Protocol::Http) {
                    http_host(prefix)
                } else {
                    sniff(&self.prefix)
                } {
                    Sniffed::Host(name) => {
                        return SniffResult {
                            name: Some(name),
                            protocol: None,
                        };
                    }
                    Sniffed::Nothing => break,
                    Sniffed::NeedMore => {}
                },
                Need::Protocol => match stream_protocol(prefix) {
                    Inspection::Found { protocol, name } => {
                        self.protocol = Some(protocol);
                        return SniffResult {
                            name,
                            protocol: Some(protocol),
                        };
                    }
                    Inspection::Miss => break,
                    Inspection::More => {}
                },
                Need::Resolve | Need::Process => {
                    unreachable!("lookup is separate from payload inspection")
                }
            }
            if self.prefix.len() >= MAX_SNIFF || tokio::time::Instant::now() >= deadline {
                break;
            }
            let read =
                tokio::time::timeout_at(deadline, poll_fn(|cx| client.recv.as_mut().poll_recv(cx)))
                    .await;
            let Ok(Ok(Some(buf))) = read else { break };
            self.prefix.extend_from_slice(buf.as_slice());
        }
        SniffResult::default()
    }
    /// Refuses the flow: the offer gets the inbound's refusal; a stream
    /// already accepted is closed.
    pub async fn reject(self, error: FlowError) {
        if let Some(offer) = self.offer {
            offer.reject(error).await;
        }
    }
    /// The client side of the flow and the bytes already read from it.
    pub async fn accept(self, reply: AcceptReply) -> Result<(Duplex, Vec<u8>), FlowError> {
        match (self.offer, self.client) {
            (Some(offer), _) => offer.accept(reply).await.map(|d| (d, Vec::new())),
            (None, Some(mut client)) => {
                client.recv.as_mut().set_alloc_hint(reply.alloc);
                Ok((client, self.prefix))
            }
            (None, None) => Err(FlowError::new(FlowErrorKind::Io, "client went away")),
        }
    }
}

pub(crate) fn target_string(target: &Target) -> String {
    match target {
        Target::Domain(name, port) => format!("{}:{port}", name.as_str()),
        Target::Socket(addr) => addr.to_string(),
    }
}
pub(crate) fn parse_target(text: &str) -> Option<Target> {
    if let Ok(addr) = text.parse::<SocketAddr>() {
        return Some(Target::Socket(addr));
    }
    let (host, port) = text.rsplit_once(':')?;
    Some(Target::Domain(
        DomainName::new(host).ok()?,
        port.parse().ok()?,
    ))
}

/// The name of a reverse-mapping fact to show for a flow: the name added
/// last among those still within their TTL, else the one added last.
pub(crate) fn reverse_name(fact: &DomainFact) -> Option<DomainName> {
    match fact {
        DomainFact::Exact { name, .. } => Some(name.clone()),
        DomainFact::Candidates(list) => list
            .iter()
            .rev()
            .find(|c| c.reliable)
            .or(list.last())
            .map(|c| c.name.clone()),
        DomainFact::Unknown(_) => None,
    }
}

/// A name safe to send to a different endpoint on the client's behalf.
fn unique_reverse_name(fact: &DomainFact) -> Option<DomainName> {
    match fact {
        DomainFact::Exact { name, .. } => Some(name.clone()),
        DomainFact::Candidates(list) => {
            let mut live = list.iter().filter(|c| c.reliable);
            let first = live.next()?;
            live.next().is_none().then(|| first.name.clone())
        }
        DomainFact::Unknown(_) => None,
    }
}

fn suspect_dns_reason(facts: &Facts) -> Option<Reason> {
    match (&facts.target, facts.suspect_dns) {
        (Target::Domain(name, _), Some(id)) => {
            Some(Reason::route_suspect_dns(id, name.as_str().to_owned()))
        }
        _ => None,
    }
}

/// The host name routing sniffed for the flow of `ctx`, if it did.
fn sniffed_name(ctx: &FlowContext) -> Option<DomainName> {
    ctx.observations().iter().rev().find_map(|o| match o {
        Observation::Sniffed(name) => Some(name.clone()),
        _ => None,
    })
}

pub(crate) struct ChainError {
    pub error: FlowError,
    /// A group refusal that should be recorded and explained as policy.
    pub refusal: Option<(Tag, Reason)>,
}

impl From<FlowError> for ChainError {
    fn from(error: FlowError) -> Self {
        Self {
            error,
            refusal: None,
        }
    }
}

impl ChainError {
    fn missing(group: &Tag, member: &Tag) -> Self {
        Self {
            error: crate::selector::missing_member(group, member),
            refusal: Some((
                group.clone(),
                Reason::config_member_missing(member.to_string()),
            )),
        }
    }

    fn no_udp(group: &Tag, selected: Option<&Tag>) -> Self {
        Self {
            error: crate::selector::no_udp(group),
            refusal: Some((
                group.clone(),
                Reason::group_no_udp_member(group.to_string(), selected.map(ToString::to_string)),
            )),
        }
    }
}

/// Follows selectors from `tag` per the runtime state.
pub(crate) fn resolve_chain(
    snapshot: &Snapshot,
    tag: &Tag,
    target: Option<&Target>,
    udp: bool,
    live: bool,
) -> Result<Chain, ChainError> {
    let mut instance = snapshot
        .routable(tag)
        .cloned()
        .ok_or_else(|| FlowError::new(FlowErrorKind::Rejected, format!("no outbound '{tag}'")))?;
    let (mut instances, mut tags, mut selectors) = (Vec::new(), Vec::new(), Vec::new());
    let mut fact_keys = Vec::new();
    let mut choices = Vec::new();
    // Activating a nested automatic group can change its choice between
    // checking a replacement and reaching the actual leaf.
    let mut replacement = None;
    let mut udp_alternative = None;
    loop {
        tags.push(instance.component.tag.clone());
        instances.push(instance.clone());
        fact_keys.extend_from_slice(&instance.dial_facts);
        let group = &instance.component.tag;
        let (selected, (member, next)) = match &instance.role {
            Role::Selector(selector) => {
                use crate::selector::Selection;
                let choice = selector
                    .choice()
                    .map_err(|m| ChainError::missing(group, &m))?;
                if let Some((_, source)) = &choice
                    && !matches!(source, Selection::Explicit)
                {
                    if let Selection::Replacement(missing) = source {
                        replacement = Some((group.clone(), missing.clone()));
                    }
                    fact_keys.push(crate::facts::group_fact_key(
                        snapshot.config(),
                        group,
                        "selected",
                    ));
                }
                let current = choice.map(|(member, _)| member);
                if udp {
                    let selected = current.as_ref().map(|(tag, _)| tag.clone());
                    let effective = selector
                        .udp_member(current.as_ref())
                        .ok_or_else(|| ChainError::no_udp(group, selected.as_ref()))?;
                    (selected, effective)
                } else {
                    (
                        None,
                        current.ok_or_else(|| crate::selector::empty_group(group))?,
                    )
                }
            }
            Role::AutoGroup(auto) => {
                let (selected, effective) = auto.route_member(udp, live);
                let effective = effective.ok_or_else(|| {
                    if udp {
                        ChainError::no_udp(group, selected.as_ref())
                    } else {
                        auto.unavailable().into()
                    }
                })?;
                (selected, effective)
            }
            _ => break,
        };
        if udp {
            fact_keys.push(crate::facts::group_fact_key(
                snapshot.config(),
                group,
                "udp",
            ));
        }
        let decision = selected.filter(|tag| tag != &member).map(|tag| {
            if !matches!(instance.role, Role::AutoGroup(_))
                || !snapshot
                    .routable(&tag)
                    .is_some_and(|i| crate::selector::exits(i).tcp == crate::selector::Exit::Direct)
            {
                udp_alternative = Some((group.clone(), tag.clone()));
            }
            Reason::config_group_udp_member(
                group.to_string(),
                Some(tag.to_string()),
                Some(member.to_string()),
            )
        });
        choices.push(SelectorChoice {
            group: group.to_string(),
            member: member.to_string(),
            decision,
        });
        selectors.push((group.clone(), member));
        instance = next;
    }
    if instance.protocol == "direct" {
        if let Some((group, missing)) = replacement {
            return Err(ChainError::missing(&group, &missing));
        }
        if let Some((group, selected)) = udp_alternative {
            return Err(ChainError::no_udp(&group, Some(&selected)));
        }
    }
    if let Role::Endpoint(endpoint) = &instance.role
        && let Some(field) = target.and_then(|t| endpoint.server_field(t))
    {
        fact_keys.push(crate::facts::resolver_key(&instance.component, &field));
    }
    Ok(Chain {
        choices,
        fact_keys,
        leaf: instance,
        instances,
        tags,
        selectors,
    })
}

/// `flow_rejected` reason of a flow refused because
/// [`EngineOptions::max_flows`](crate::EngineOptions::max_flows) flows are
/// already being handled.
pub(crate) const FLOW_LIMIT: &str = "flow limit reached";
/// While flows are refused for the flow limit, a log line at most this often.
const LIMIT_LOG_EVERY_MS: u64 = 10_000;

/// `flow_rejected` reason of a flow routed to a `block` outbound:
/// `block outbound '<tag>' (<route reason>)`, where the route reason is the
/// rule and selector choices that led there, as in [`RouteSummary::reason`].
pub(crate) fn blocked_reason(leaf: &Instance, info: &RouteInfo) -> String {
    format!(
        "block outbound '{}' ({})",
        leaf.component.tag, info.summary.reason
    )
}

/// The routing rule a decision names, followed by the selector choices made
/// on the way to the outbound: `rule 2 (ads), proxy selects hk`, or `final`.
/// A refusal by a `reject` rule reports this as its `flow_rejected` reason
/// (`no route` when no rule decided and there is no fallback).
pub(crate) fn reason(snapshot: &Snapshot, decision: &Decision, selectors: &[(Tag, Tag)]) -> String {
    let mut text = match decision.rule {
        Some(i) => match snapshot
            .config
            .route()
            .policy
            .rules
            .get(i)
            .and_then(|r| r.name.as_deref())
        {
            // People count rules from 1.
            Some(name) => format!("rule {} ({name})", i + 1),
            None => format!("rule {}", i + 1),
        },
        None if let Some(key) = decision.inferred.as_deref() => {
            if matches!(decision.action, Some(Action::Reject(_))) {
                format!("inferred {key}: endpoint disconnected (last known network map)")
            } else {
                format!("inferred {key} (default for this target)")
            }
        }
        None => "final".into(),
    };
    for (group, member) in selectors {
        text.push_str(&format!(", {group} selects {member}"));
    }
    text
}

pub(crate) fn end_reason(reason: FlowEndReason) -> Reason {
    match reason {
        FlowEndReason::Completed => Reason::flow_completed(),
        FlowEndReason::IdleTimeout => Reason::flow_idle_timeout(),
        FlowEndReason::Closed => Reason::flow_closed(),
        FlowEndReason::Reload => Reason::flow_reload(),
        FlowEndReason::SelectorChanged => Reason::flow_selector_changed(),
        FlowEndReason::Shutdown => Reason::flow_shutdown(),
        _ => Reason::flow_failed(),
    }
}

/// What the outbounds and endpoints of the snapshot in effect claim, for
/// `preferred_by` in routing rules. Flows keep it with their facts, so it
/// holds no snapshot: one that did would hold the TUN interface with it.
struct LiveClaims(std::sync::Weak<Inner>);
impl std::fmt::Debug for LiveClaims {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LiveClaims")
    }
}
impl rivulet_route::ClaimLookup for LiveClaims {
    fn claims(&self, tag: &Tag) -> Option<Arc<dyn rivulet_core::component::Claims>> {
        let inner = self.0.upgrade()?;
        let snapshot = inner.snapshot.load();
        match &snapshot.routable(tag)?.role {
            crate::snapshot::Role::Endpoint(e) => e.claims(),
            _ => None,
        }
    }
}

impl Inner {
    pub(crate) async fn admit(&self) -> Option<SemaphorePermit<'_>> {
        use rivulet_core::ios_shape;
        loop {
            if let Ok(slot) = self.admission.try_acquire() {
                return Some(slot);
            }
            if !self.env.options.ios_shape {
                break;
            }
            let Some((flow, last)) = self.flows.oldest_idle(
                tokio::time::Instant::now(),
                ios_shape::RECLAIM_UDP_IDLE,
                ios_shape::RECLAIM_TCP_IDLE,
            ) else {
                if let Ok(slot) = self.admission.try_acquire() {
                    return Some(slot);
                }
                break;
            };
            let mut victim = Some((flow, last));
            let mut acquire = std::pin::pin!(self.admission.acquire());
            let wait = poll_fn(|cx| {
                let result = acquire.as_mut().poll(cx);
                // Join the queue before releasing a victim's slot, so a new
                // arrival cannot take it. A free slot needs no cancellation.
                if result.is_pending()
                    && let Some((flow, last)) = victim.take()
                {
                    if !flow.reclaim(last) {
                        return Poll::Ready(None);
                    }
                    self.reclaimed.fetch_add(1, Ordering::Relaxed);
                }
                result.map(Result::ok)
            });
            tokio::select! {
                biased;
                () = self.env.root.cancelled() => return None,
                slot = wait => if slot.is_some() { return slot },
            }
        }
        let now = crate::layers::now_ms();
        let last = self.limit_logged.load(Ordering::Relaxed);
        if now.saturating_sub(last) >= LIMIT_LOG_EVERY_MS
            && self
                .limit_logged
                .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
        {
            self.publish(Event::RoutingProblem(
                rivulet_control::RoutingProblem::FlowLimit {
                    limit: self.env.options.max_flows as u64,
                },
            ));
        }
        None
    }

    /// Facts available at admission for `target`. For a numeric target, the
    /// reverse mapping supplies the names hijacked queries resolved to it;
    /// they only inform routing, and the flow still connects to the address.
    pub(crate) fn facts(&self, ctx: &FlowContext, network: RouteNetwork, target: Target) -> Facts {
        let reverse = match &target {
            Target::Socket(addr) => Some(self.env.reverse.lookup(addr.ip())),
            Target::Domain(..) => None,
        };
        let mut facts = Facts::new(target);
        if let Some(domain) = reverse {
            facts.domain = domain;
        }
        facts.network = Some(network);
        let ipv6 = match &facts.target {
            Target::Socket(addr) => addr.is_ipv6(),
            Target::Domain(..) => ctx.source.is_ipv6(),
        };
        facts.ip_protocol = Some(ctx.network.ip_protocol(ipv6));
        facts.source_ip = Some(ctx.source.ip());
        facts.source_port = Some(ctx.source.port());
        facts.inbound = Some(ctx.inbound.clone());
        facts.auth_user = ctx.auth_user().map(str::to_owned);
        facts.mode = Some(self.env.state.mode());
        facts.current_network = self.env.network.joined.load_full();
        facts.claims = Some(Arc::new(LiveClaims(self.weak.clone())));
        facts
    }

    /// The host name shown for a flow, as far as it is known without extra
    /// work: the name the inbound was given (`original` is a domain), the
    /// name of a FakeIP address (`original` is an address and `target`, the
    /// destination after FakeIP translation, a domain), the name routing
    /// `sniffed`, or the name `reverse` finds in the DNS reverse mapping for
    /// the address.
    pub(crate) fn known_domain(
        original: &Target,
        target: &Target,
        sniffed: Option<DomainName>,
        reverse: impl FnOnce(IpAddr) -> Option<DomainName>,
    ) -> Option<KnownDomain> {
        match (original, target) {
            (Target::Domain(name, _), _) => Some((name.clone(), NameSource::Request)),
            (Target::Socket(_), Target::Domain(name, _)) => {
                Some((name.clone(), NameSource::FakeIp))
            }
            (Target::Socket(_), Target::Socket(addr)) => match sniffed {
                Some(name) => Some((name, NameSource::Sniff)),
                None => reverse(addr.ip()).map(|name| (name, NameSource::Reverse)),
            },
        }
    }

    /// The reverse mapping's name for `ip`, for showing only: the lookup
    /// is not counted in the mapping's statistics.
    pub(crate) fn reverse_peek(&self, ip: IpAddr) -> Option<DomainName> {
        reverse_name(&self.env.reverse.peek(ip))
    }

    /// The shown host name of a flow whose destination is `target` and
    /// whose reverse-mapping name, if needed, is looked up now.
    pub(crate) fn domain_of(&self, ctx: &FlowContext, target: &Target) -> Option<KnownDomain> {
        Self::known_domain(ctx.original_target(), target, sniffed_name(ctx), |ip| {
            self.reverse_peek(ip)
        })
    }

    /// Notes how resolving `name` for the rules ended. Whether it failed for
    /// the first time since it last had an answer: a page asks for the same
    /// few names over and over.
    fn resolution_ended(&self, name: &DomainName, failed: bool) -> bool {
        const MOST: usize = 1024;
        let mut unresolved = self.unresolved.lock().unwrap();
        if !failed {
            unresolved.remove(name);
            return false;
        }
        if unresolved.len() >= MOST {
            unresolved.clear();
        }
        unresolved.insert(name.clone())
    }

    /// Resolves a routing target through DNS rules with origin `route`,
    /// carrying the flow's facts for rule conditions.
    async fn lookup(&self, snapshot: &Snapshot, facts: &Facts) -> Option<(Answer, Resolved)> {
        let Target::Domain(name, port) = &facts.target else {
            return None;
        };
        let flow = dns_flow_facts(facts, *port);
        let start = Instant::now();
        let l = snapshot
            .dns
            .lookup_until(
                name,
                snapshot.strategy,
                Origin::Route,
                &flow,
                Some(tokio::time::Instant::now() + self.env.options.resolve_timeout),
            )
            .await;
        let elapsed = start.elapsed();
        let servers = l.servers;
        let network_only = l.network_only;
        let failed = l.result.as_ref().is_err_and(|e| !e.no_such_place());
        let first = self.resolution_ended(name, failed);
        let result = match l.result {
            Ok(ips) if ips.is_empty() => Resolution::NoRecords,
            Ok(ips) => Resolution::Addresses(ips),
            Err(e) => {
                // By category: a server's error can quote its URL.
                let category = crate::logs::error_category(&e);
                let details = if let Some(reason) = e.reason() {
                    reason.clone()
                } else if e.kind == FlowErrorKind::Timeout {
                    Reason::dns_timeout(crate::latency::millis(self.env.options.resolve_timeout))
                } else {
                    Reason::dns_failed()
                };
                self.record_diagnose_dns_failure(name, category.clone(), details.clone());
                if first {
                    self.publish(Event::RoutingProblem(
                        rivulet_control::RoutingProblem::ResolveFailed {
                            name: name.as_str().to_owned(),
                            category,
                            reason: details,
                        },
                    ));
                }
                Resolution::Failed(e.kind)
            }
        };
        let elapsed_ms = elapsed.as_millis() as u64;
        let answer = Answer::Resolved {
            result: result.clone(),
            server: servers.first().cloned(),
            elapsed_ms,
        };
        let resolved = Resolved {
            network_only,
            name: name.as_str().to_owned(),
            result,
            servers,
            elapsed_ms,
            elapsed,
        };
        Some((answer, resolved))
    }

    /// Runs the route policy, supplying each requested observation once.
    /// A resolution is kept in `facts` (and observed on `ctx`) so the
    /// decision can be explained later without another lookup.
    async fn decide(
        &self,
        snapshot: &Snapshot,
        ctx: &mut FlowContext,
        facts: &mut Facts,
        mut sniffer: Option<&mut dyn SniffSource>,
        process: Result<Socket, &'static str>,
        session: Option<&SessionLookup>,
    ) -> (Decision, Option<Resolved>) {
        if !snapshot.route_table.tailnets().is_empty() {
            facts.tailnet_maps = Some(snapshot.tailnet_maps(&snapshot.route_table, None));
        }
        let mut resolved: Option<Resolved> = None;
        let mut protocol_sniff = None;
        let mut observed_process = facts.process.clone();
        let package = self
            .env
            .options
            .platform
            .as_ref()
            .and_then(|p| p.find_package.as_ref());
        let mut sniff_elapsed = Duration::ZERO;
        let mut routed_name = None;
        let (decision, unavailable) = {
            let mut eval = snapshot.route_table.evaluate(facts, false);
            if snapshot.route_table.has_process() {
                eval.track_process_support(
                    package.is_none()
                        && cfg!(any(target_os = "linux", target_os = "macos", windows)),
                    package.is_some() || cfg!(target_os = "macos"),
                );
            }
            let decision = loop {
                let answer = match eval.step() {
                    Step::Done(d) => break d,
                    Step::Need(Need::Resolve) => {
                        self.recent.activity.resolving(ctx.id.get(), true);
                        let answer = self.lookup(snapshot, facts).await;
                        self.recent.activity.resolving(ctx.id.get(), false);
                        match answer {
                            Some((answer, info)) => {
                                resolved = Some(info);
                                answer
                            }
                            None => Answer::Resolved {
                                result: Resolution::NoRecords,
                                server: None,
                                elapsed_ms: 0,
                            },
                        }
                    }
                    Step::Need(Need::Process) => {
                        let socket =
                            process.expect("only eligible flows can request a process lookup");
                        let lookup = || self.process_lookup.observe(socket, package);
                        let observation = match session {
                            Some(session) => session.get_or_init(lookup).await.clone(),
                            None => lookup().await,
                        };
                        observed_process = Some(observation.clone());
                        Answer::Process(observation)
                    }
                    Step::Need(need @ (Need::Domain | Need::Protocol)) => {
                        let start = Instant::now();
                        let result = match sniffer.as_deref_mut() {
                            Some(sniffer) => sniffer.sniff(need).await,
                            None => SniffResult::default(),
                        };
                        let elapsed = start.elapsed();
                        sniff_elapsed += elapsed;
                        if let Some(name) = &result.name {
                            if matches!(facts.target, Target::Socket(_)) {
                                self.recent
                                    .activity
                                    .sniffed(ctx.id.get(), name, self.now_ms());
                            }
                            ctx.observe(Observation::Sniffed(name.clone()));
                        }
                        if need == Need::Protocol {
                            let observation = ProtocolSniff {
                                protocol: result.protocol,
                                elapsed_ms: sniff_elapsed.as_millis() as u64,
                                name: routed_name.clone().unwrap_or(result.name),
                            };
                            protocol_sniff = Some(observation.clone());
                            Answer::Protocol(observation)
                        } else {
                            routed_name = Some(result.name.clone());
                            if let Some(observation) = &mut protocol_sniff {
                                observation.elapsed_ms = sniff_elapsed.as_millis() as u64;
                                observation.name = result.name.clone();
                            }
                            Answer::Domain {
                                name: result.name,
                                source: DomainSource::Sniff,
                                elapsed_ms: elapsed.as_millis() as u64,
                            }
                        }
                    }
                };
                if eval.supply(answer).is_err() {
                    break Decision {
                        rule: None,
                        inferred: None,
                        action: None,
                        candidates_disagreed: false,
                        sniff: None,
                    };
                }
            };
            (decision, eval.take_unavailable_fields())
        };
        facts
            .config_fact_keys
            .extend(unavailable.into_iter().map(|path| {
                snapshot
                    .config
                    .source_pointer(&path)
                    .trim_start_matches('/')
                    .replace('/', ".")
            }));
        if let Some(key) = decision.inferred.as_deref() {
            facts.config_fact_keys.push(key.into());
        }
        if let Some(rule) = decision.rule {
            let raw = &snapshot.config.execution_value()["route"]["rules"][rule];
            if raw.get("action").is_none() {
                facts.config_fact_keys.push(format!("rules.{rule}.action"));
            }
            if matches!(decision.action, Some(Action::Reject(_))) && raw.get("method").is_none() {
                facts.config_fact_keys.push(format!("rules.{rule}.method"));
            }
        }
        if resolved.is_some() && snapshot.config.dns().strategy.is_none() {
            facts.config_fact_keys.push("dns.strategy".into());
        }
        if let Some(info) = &resolved {
            if let Target::Domain(name, _) = &facts.target
                && !info.result.ips().is_empty()
            {
                ctx.observe(Observation::Resolved(
                    name.clone(),
                    info.result.ips().to_vec(),
                ));
            }
            facts.resolved = Some(info.result.clone());
        }
        facts.matched_rule = decision.rule;
        facts.protocol_sniff = protocol_sniff;
        facts.can_lookup_process = false;
        facts.process = observed_process;
        (decision, resolved)
    }

    pub(crate) async fn route(
        &self,
        snapshot: &Snapshot,
        ctx: &mut FlowContext,
        mut facts: Facts,
        sniffer: Option<&mut dyn SniffSource>,
        tun: bool,
        session: Option<&SessionLookup>,
    ) -> Result<Routed, Refusal> {
        if ctx.to_self {
            // For the inbound's own host: back through the inbound itself,
            // whatever the rules say (see `FlowContext::to_self`).
            let chain = resolve_chain(
                snapshot,
                &ctx.inbound,
                None,
                ctx.network == rivulet_core::flow::Network::Udp,
                true,
            )
            .map_err(|e| Refusal::Failed(e.error))?;
            return Ok(Routed {
                info: RouteInfo {
                    summary: RouteSummary {
                        adaptations: Vec::new(),
                        kernel: None,
                        fact_keys: chain.fact_keys,
                        outbound: chain.leaf.component.tag.to_string(),
                        reason: "to this node: delivered by the inbound".into(),
                        selectors: Vec::new(),
                    },
                    chain: chain.tags,
                    selectors: chain.selectors,
                    explain: Some((self.env.decided_by(&snapshot.route_table), facts)),
                    resolution: None,
                },
                leaf: chain.leaf,
                instances: chain.instances,
            });
        }
        let process = if facts.inbound.is_some() && snapshot.route_table.has_process() {
            let package = self
                .env
                .options
                .platform
                .as_ref()
                .and_then(|p| p.find_package.as_ref());
            if ProcessLookup::supported(package) {
                Socket::new(ctx, tun)
            } else {
                Err("process_platform_unsupported")
            }
        } else {
            Err("process_unavailable")
        };
        facts.can_lookup_process = process.is_ok();
        facts.process_unavailable = process.as_ref().err().copied();
        facts.process = session.and_then(SessionLookup::get).cloned();
        let (decision, resolution) = self
            .decide(snapshot, ctx, &mut facts, sniffer, process, session)
            .await;
        if let Some(key) = decision.inferred.as_deref() {
            snapshot.rule_hits.record_inferred(key);
        } else if decision.action.is_some() {
            snapshot.rule_hits.record(decision.rule);
        }
        match &decision.action {
            Some(Action::Route(tag)) => {
                let chain = match resolve_chain(
                    snapshot,
                    tag,
                    Some(&facts.target),
                    ctx.network == rivulet_core::flow::Network::Udp,
                    true,
                ) {
                    Ok(chain) => chain,
                    Err(ChainError {
                        error,
                        refusal: Some((group, details)),
                    }) => {
                        facts.config_fact_keys.push(crate::facts::group_fact_key(
                            snapshot.config(),
                            &group,
                            if details.code == rivulet_core::reason::ReasonCode::ConfigMemberMissing
                            {
                                "selected"
                            } else {
                                "udp"
                            },
                        ));
                        return Err(Refusal::Policy(Box::new(Rejection {
                            cause: RejectCause::Unsupported,
                            reason: error.to_string(),
                            details,
                            drop: false,
                            explain: (self.env.decided_by(&snapshot.route_table), facts),
                            resolution,
                        })));
                    }
                    Err(e) => return Err(Refusal::Failed(e.error)),
                };
                let mut adaptations = Vec::new();
                let chain = match self.captive_direct(snapshot, ctx, &facts, &chain) {
                    Some((direct, reason)) => {
                        adaptations.push(reason);
                        direct
                    }
                    None => chain,
                };
                if chain.leaf.protocol == "direct"
                    && matches!(facts.target, Target::Domain(..))
                    && snapshot.config.dns().strategy.is_none()
                    && !facts.config_fact_keys.iter().any(|k| k == "dns.strategy")
                {
                    facts.config_fact_keys.push("dns.strategy".into());
                }
                facts.config_fact_keys.extend(chain.fact_keys);
                let fact_keys = facts.config_fact_keys.clone();
                Ok(Routed {
                    info: RouteInfo {
                        summary: RouteSummary {
                            adaptations,
                            kernel: None,
                            fact_keys,
                            outbound: chain.leaf.component.tag.to_string(),
                            reason: reason(snapshot, &decision, &chain.selectors),
                            selectors: chain.choices,
                        },
                        chain: chain.tags,
                        selectors: chain.selectors,
                        explain: Some((self.env.decided_by(&snapshot.route_table), facts)),
                        resolution,
                    },
                    leaf: chain.leaf,
                    instances: chain.instances,
                })
            }
            Some(Action::Reject(method)) => Err(Refusal::Policy(Box::new(Rejection {
                cause: RejectCause::Rule,
                reason: reason(snapshot, &decision, &[]),
                details: snapshot
                    .route_table
                    .tailnets()
                    .iter()
                    .find(|r| decision.inferred.as_deref() == Some(&r.key))
                    .map(|rule| rule.unavailable_reason())
                    .unwrap_or_else(|| {
                        Reason::route_rule_rejected(
                            decision.rule,
                            decision
                                .rule
                                .and_then(|i| snapshot.config.route().policy.rules[i].name.clone()),
                        )
                    }),
                drop: *method == RejectMethod::Drop,
                explain: (self.env.decided_by(&snapshot.route_table), facts),
                resolution,
            }))),
            _ => Err(Refusal::Policy(Box::new(Rejection {
                cause: RejectCause::Rule,
                reason: "no route".into(),
                details: Reason::route_no_route(),
                drop: false,
                explain: (self.env.decided_by(&snapshot.route_table), facts),
                resolution,
            }))),
        }
    }

    /// The direct chain for a flow that rules send through a node when it
    /// is for the network's captive portal (the login page's host), with
    /// the reason.
    fn captive_direct(
        &self,
        snapshot: &Snapshot,
        ctx: &FlowContext,
        facts: &Facts,
        chain: &Chain,
    ) -> Option<(Chain, Reason)> {
        if !is_node(&chain.leaf) {
            return None;
        }
        let target = match &facts.target {
            Target::Domain(name, _) => name.as_str().to_owned(),
            Target::Socket(addr) => addr.ip().to_string(),
        };
        let sniffed = sniffed_name(ctx).map(|n| n.as_str().to_owned());
        let path = self.env.network.direct_path();
        let (observation, host) = std::iter::once(target)
            .chain(sniffed)
            .find_map(|host| Some((path.captive_route(&host)?, host)))?;
        let direct = resolve_chain(
            snapshot,
            &Tag::new("direct").ok()?,
            Some(&facts.target),
            ctx.network == rivulet_core::flow::Network::Udp,
            true,
        )
        .ok()?;
        Some((direct, Reason::route_captive_portal(observation, host)))
    }

    pub(crate) fn fake_pool<'a>(
        &'a self,
        snapshot: &'a Snapshot,
    ) -> &'a Arc<rivulet_dns::FakeIpStore> {
        snapshot
            .dns
            .options()
            .destination
            .as_ref()
            .map_or(&self.env.network.fakeip, |p| &p.pool)
    }

    /// The destination to use for `target`: a FakeIP address becomes the
    /// name it was handed out for (observed on `ctx`), since there is no
    /// real address to connect to. `Err` for a FakeIP address that maps to
    /// no name any more.
    pub(crate) fn unfake(
        &self,
        snapshot: &Snapshot,
        ctx: &mut FlowContext,
        target: &Target,
    ) -> Result<Target, String> {
        let Target::Socket(addr) = target else {
            return Ok(target.clone());
        };
        let fakeip = self.fake_pool(snapshot);
        if !fakeip.contains(addr.ip()) {
            return Ok(target.clone());
        }
        match fakeip.lookup(addr.ip()) {
            Some(name) => {
                ctx.observe(Observation::FakeIp(name.clone()));
                Ok(Target::Domain(name, addr.port()))
            }
            None => Err(unmapped_fakeip_message(addr.ip())),
        }
    }

    /// Counts a refusal and announces it with `flow_rejected`. `reason` is
    /// a routing rule's [`reason`] (cause `rule`), [`FLOW_LIMIT`] (cause
    /// `flow_limit`) or a [`blocked_reason`] (cause `block`). `domain` is
    /// the host name shown for the destination.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_rejection(
        &self,
        ctx: &FlowContext,
        network_id: Option<&Arc<String>>,
        network: Network,
        destination: &Target,
        domain: Option<KnownDomain>,
        cause: RejectCause,
        (reason, details): (&str, Reason),
        drop: bool,
        facts: Option<&Facts>,
    ) {
        self.record_routed_rejection(
            ctx,
            network_id,
            network,
            destination,
            domain,
            cause,
            (reason, details),
            drop,
            facts,
            None,
        );
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_routed_rejection(
        &self,
        ctx: &FlowContext,
        network_id: Option<&Arc<String>>,
        network: Network,
        destination: &Target,
        domain: Option<KnownDomain>,
        cause: RejectCause,
        (reason, details): (&str, Reason),
        drop: bool,
        facts: Option<&Facts>,
        summary: Option<RouteSummary>,
    ) {
        let registrable_domain = domain
            .as_ref()
            .and_then(crate::flows::registrable)
            .map(str::to_owned);
        let ended_ms = self.now_ms();
        if self.recent.collecting()
            && registrable_domain.is_some()
            && let (Some(net), Some(host)) = (network_id, &domain)
            && summary.as_ref().is_none_or(|s| s.kernel.is_none())
        {
            self.recent
                .activity
                .rejected(ctx.id.get(), net, host, ended_ms);
        }
        let (locality, peer, fakeip) = self.ends(ctx, destination, domain.is_some());
        let (domain, domain_source) = match domain {
            Some((name, source)) => (Some(name.as_str().to_owned()), Some(source)),
            None => (None, None),
        };
        let origin = crate::flows::origin::origin(
            summary.as_ref().and_then(|s| s.kernel.as_deref()),
            ctx.latency_probe,
            facts.and_then(crate::flows::process_identity),
            &ctx.source,
            locality,
        );
        let target = crate::flows::origin::target(
            domain.as_deref(),
            &target_string(destination),
            peer.as_ref(),
        );
        let counter = if drop { &self.dropped } else { &self.rejected };
        counter.fetch_add(1, Ordering::Relaxed);
        let method = if drop {
            rivulet_control::RejectMethod::Drop
        } else {
            rivulet_control::RejectMethod::Default
        };
        let generation = match ctx.generation.0 {
            // Refused before admission set it: by the flow limit.
            0 => self.snapshot.load().generation.0,
            g => g,
        };
        let sniff = facts.and_then(protocol_observation);
        let process = facts.and_then(process_name);
        let app = facts.and_then(process_app);
        self.recent.rejected(RecentFlow {
            flow: Flow {
                id: ctx.id.get(),
                generation,
                inbound: ctx.inbound.to_string(),
                source: ctx.source.to_string(),
                destination: target_string(destination),
                destination_family: None,
                registrable_domain: registrable_domain.clone(),
                service: None,
                network_id: network_id.map(|id| id.to_string()),
                domain: domain.clone(),
                domain_source,
                sniff: sniff.clone(),
                process: process.clone(),
                app: app.clone(),
                origin: Some(origin.clone()),
                target: Some(target.clone()),
                network,
                route: summary.unwrap_or_else(|| RouteSummary {
                    adaptations: facts.and_then(suspect_dns_reason).into_iter().collect(),
                    kernel: None,
                    fact_keys: facts
                        .map(|f| f.config_fact_keys.clone())
                        .unwrap_or_default(),
                    outbound: String::new(),
                    reason: reason.to_owned(),
                    selectors: Vec::new(),
                }),
                state: FlowState::Rejected,
                uploaded_bytes: 0,
                downloaded_bytes: 0,
                upload_rate: 0,
                download_rate: 0,
                started_ms: admitted_ms(ctx, ended_ms),
                ended_ms: Some(ended_ms),
                end: None,
                rejection: Some(FlowRefusal {
                    cause,
                    reason: reason.to_owned(),
                    details: Some(details.clone()),
                    method,
                }),
                timing: None,
                transfer: None,
                detail: rejected_detail(facts.and_then(crate::flows::process_identity), fakeip),
            },
            tags: Vec::new(),
            facts: facts.cloned(),
        });
        self.publish(Event::FlowRejected(FlowRejection {
            id: ctx.id.get(),
            inbound: ctx.inbound.to_string(),
            source: ctx.source.to_string(),
            destination: target_string(destination),
            registrable_domain,
            service: None,
            domain,
            domain_source,
            sniff,
            process,
            app,
            origin: Some(origin),
            target: Some(target),
            network,
            cause,
            reason: reason.to_owned(),
            details: Some(details),
            method,
        }));
    }

    /// The flows open now, as samples of what they moved so far.
    pub(crate) fn open_samples(&self) -> Vec<crate::insight::Sample> {
        self.flows
            .all()
            .iter()
            .filter_map(|entry| self.flow_sample(entry, entry.traffic.load()))
            .collect()
    }

    /// A draining flow still counts for its domain, but not for a new
    /// outbound that has taken over the same name.
    fn flow_sample(
        &self,
        entry: &FlowEntry,
        moved: TrafficBytes,
    ) -> Option<crate::insight::Sample> {
        let mut sample = crate::insight::Sample::of(entry, moved)?;
        let current = self.snapshot.load();
        if current.generation.0 != entry.generation
            && let Some(tag) = sample
                .key
                .outbound
                .as_deref()
                .and_then(|name| Tag::new(name).ok())
            && current
                .routable(&tag)
                .is_none_or(|i| !entry.uses_instance(i.id))
        {
            sample.key.outbound = None;
            sample.group = None;
        }
        // Counted like the rest, or the site would seem to fail all the time.
        if sample.site_failed() && self.is_aside(entry) {
            sample.failed = None;
        }
        Some(sample)
    }

    /// Forgets a flow whose outbound did not connect, keeping it among the
    /// recently closed flows.
    fn connect_failed(&self, entry: &FlowEntry, error: &FlowError) {
        let completion = self.completions.enter();
        self.flows.remove(entry.id);
        let end = match error.kind {
            FlowErrorKind::Cancelled => FlowEndInfo {
                reason: entry.cancel_reason(),
                error: None,
                details: Some(end_reason(entry.cancel_reason())),
            },
            _ => {
                entry.timing.connect_failed(error);
                if !error.blocked_by_dns() {
                    self.connect_failed
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                FlowEndInfo {
                    reason: FlowEndReason::Error,
                    error: Some(format!("connect: {}", crate::logs::error_category(error))),
                    details: Some(
                        error
                            .reason()
                            .cloned()
                            .unwrap_or_else(|| crate::control::outbound_failure(error.kind)),
                    ),
                }
            }
        };
        // A refusal by policy, ours or the DNS server's, says nothing about
        // the network.
        let sample = if matches!(
            error.kind,
            FlowErrorKind::Cancelled | FlowErrorKind::Rejected
        ) || error.blocked_by_dns()
        {
            None
        } else {
            self.flow_sample(entry, TrafficBytes::default())
        };
        completion.record(
            self,
            entry,
            entry.closed(TrafficBytes::default(), end),
            sample,
        );
    }

    pub(crate) async fn dispatch_stream(
        self: Arc<Self>,
        inbound: Option<Arc<Instance>>,
        ctx: FlowContext,
        offer: Box<dyn StreamOffer>,
    ) {
        // Release the routing and handshake future before running the relay.
        if let Some(stream) = Box::pin(self.prepare_stream(inbound, ctx, offer)).await {
            self.relay_stream(stream).await;
        }
    }

    async fn prepare_stream(
        self: &Arc<Self>,
        inbound: Option<Arc<Instance>>,
        mut ctx: FlowContext,
        offer: Box<dyn StreamOffer>,
    ) -> Option<EstablishedStream<'_>> {
        let network_id = self.flows.network_arc();
        let Some(admission) = self.admit().await else {
            let target = ctx.original_target().clone();
            self.record_rejection(
                &ctx,
                network_id.as_ref(),
                Network::Tcp,
                &target,
                self.domain_of(&ctx, &target),
                RejectCause::FlowLimit,
                (
                    FLOW_LIMIT,
                    Reason::route_flow_limit(self.env.options.max_flows),
                ),
                false,
                None,
            );
            offer
                .reject(FlowError::new(FlowErrorKind::Rejected, FLOW_LIMIT))
                .await;
            return None;
        };
        let snapshot = self.snapshot.load_full();
        ctx.generation = snapshot.generation;
        let original = ctx.original_target().clone();
        let target = match self.unfake(&snapshot, &mut ctx, &original) {
            Ok(target) => target,
            Err(reason) => {
                self.record_rejection(
                    &ctx,
                    network_id.as_ref(),
                    Network::Tcp,
                    &original,
                    None,
                    RejectCause::Rule,
                    (&reason, unmapped_fakeip_reason(inbound.as_deref())),
                    false,
                    None,
                );
                offer
                    .reject(FlowError::new(FlowErrorKind::Rejected, reason))
                    .await;
                return None;
            }
        };
        // Only a TUN connection to an address can be sniffed: its client
        // sends first and has no other way to name the host.
        let via_tun = inbound
            .as_ref()
            .is_some_and(|i| i.protocol == crate::tun::TUN_TYPE);
        let sniffable = matches!(target, Target::Socket(_)) && via_tun;
        let mut client = Sniffer::new(offer);
        let mut facts = self.facts(&ctx, RouteNetwork::Tcp, target.clone());
        facts.can_sniff = sniffable;
        facts.can_sniff_protocol = snapshot.route_table.has_protocol();
        // Looked up for routing anyway; shown when nothing better is known.
        let reversed = reverse_name(&facts.domain);
        let mapped_name = unique_reverse_name(&facts.domain);
        let confirmation = snapshot
            .dns
            .confirmation_for(&target, matches!(original, Target::Socket(_)));
        let direct = self.env.network.direct_path();
        facts.suspect_dns = match &target {
            Target::Domain(name, port) if !ctx.to_self => direct.name(name).filter(|_| {
                snapshot.dns.uses_network_dns(
                    name,
                    &dns_flow_facts(&facts, *port),
                    snapshot.strategy,
                )
            }),
            _ => None,
        };
        let suspect = suspect_dns_reason(&facts);
        let pending = self.recent.activity.routing(
            ctx.id.get(),
            network_id.as_ref(),
            match &target {
                Target::Domain(name, _) => Some(name.clone()),
                Target::Socket(_) => None,
            },
            self.now_ms(),
        );
        let routed = self
            .route(
                &snapshot,
                &mut ctx,
                facts,
                Some(&mut client as &mut dyn SniffSource),
                via_tun,
                None,
            )
            .await;
        drop(pending);
        let dial_name = match &target {
            Target::Domain(name, _) => Some(name.clone()),
            Target::Socket(_) => sniffed_name(&ctx).or(mapped_name),
        };
        let domain = Self::known_domain(ctx.original_target(), &target, sniffed_name(&ctx), |_| {
            reversed
        });
        let Routed {
            mut leaf,
            mut instances,
            mut info,
        } = match routed {
            Ok(routed) => routed,
            Err(Refusal::Policy(r)) if r.drop => {
                let Rejection {
                    reason,
                    details,
                    explain,
                    resolution,
                    ..
                } = *r;
                self.record_rejection(
                    &ctx,
                    network_id.as_ref(),
                    Network::Tcp,
                    &target,
                    domain.clone(),
                    RejectCause::Rule,
                    (&reason, details),
                    true,
                    Some(&explain.1),
                );
                self.attribute_refusal(&ctx, via_tun, Some(&explain.1));
                let info = RouteInfo {
                    summary: RouteSummary {
                        adaptations: suspect.into_iter().collect(),
                        kernel: None,
                        fact_keys: explain.1.config_fact_keys.clone(),
                        outbound: String::new(),
                        reason: format!("dropped by {reason}"),
                        selectors: Vec::new(),
                    },
                    chain: Vec::new(),
                    selectors: Vec::new(),
                    explain: Some(explain),
                    resolution,
                };
                let error = FlowError::new(FlowErrorKind::Dropped, format!("dropped by {reason}"));
                // A sniffed client was already answered; it is just closed.
                let offer = client.offer.take()?;
                self.hold_dropped(
                    inbound, network_id, &ctx, &target, domain, info, offer, error,
                )
                .await;
                return None;
            }
            Err(refusal) => {
                let (cause, reason, details, facts) = match &refusal {
                    Refusal::Policy(r) => (
                        r.cause,
                        r.reason.clone(),
                        r.details.clone(),
                        Some(&r.explain.1),
                    ),
                    // An empty selector can refuse a real request before
                    // there is a dial or a flow to close.
                    Refusal::Failed(error) => (
                        RejectCause::Unsupported,
                        error.to_string(),
                        error
                            .reason()
                            .cloned()
                            .unwrap_or_else(|| crate::control::outbound_failure(error.kind)),
                        None,
                    ),
                };
                self.record_rejection(
                    &ctx,
                    network_id.as_ref(),
                    Network::Tcp,
                    &target,
                    domain,
                    cause,
                    (&reason, details),
                    false,
                    facts,
                );
                self.attribute_refusal(&ctx, via_tun, facts);
                client.reject(refusal.into_error()).await;
                return None;
            }
        };
        if let Some(reason) = suspect {
            info.summary.adaptations.push(reason);
        }
        if leaf.is_block() {
            let reason = blocked_reason(&leaf, &info);
            let facts = info.explain.as_ref().map(|(_, facts)| facts);
            self.record_rejection(
                &ctx,
                network_id.as_ref(),
                Network::Tcp,
                &target,
                domain,
                RejectCause::Block,
                (
                    &reason,
                    Reason::route_blocked(leaf.component.tag.to_string()),
                ),
                false,
                facts,
            );
            self.attribute_refusal(&ctx, via_tun, facts);
            client
                .reject(FlowError::new(
                    FlowErrorKind::Rejected,
                    format!("blocked by outbound '{}'", leaf.component.tag),
                ))
                .await;
            return None;
        }
        // Tracked from here on, so closing it or a policy that disconnects
        // its components also reaches it while it connects.
        instances.extend(inbound);
        let entry = Arc::new(
            FlowEntry::new(
                ctx.id.get(),
                ctx.generation.0,
                ctx.inbound.clone(),
                ctx.source,
                target_string(&target),
                Network::Tcp,
                self.env.root.child_token(),
                info.clone(),
                FlowState::Connecting,
            )
            .admitted(&ctx, self.now_ms())
            .with_ends(self.ends(&ctx, &target, domain.is_some()))
            .with_domain(domain),
        );
        entry.retain_instances(&instances);
        entry.set_egress(self.env.network.binding());
        entry.attribute(&leaf.component.tag, leaf.traffic_role());
        drop(instances);
        entry.observe_dials(&mut ctx, &self.timeline);
        self.flows.insert_on(entry.clone(), network_id);
        let owner = self.attribute(&ctx, via_tun, &entry);
        // One retry on a new connection when the first attempt failed in a
        // way another connection may not: nothing of the flow was sent yet,
        // since the client is answered only after the outbound connected.
        // Both attempts share the deadline. The first flow after a sleep the
        // clocks noticed (without a notification) must not go out on
        // connections from before it.
        self.power.check_clock_gap(self);
        let deadline = tokio::time::Instant::now() + self.env.options.connect_timeout;
        let mut dial_target = target.clone();
        let mut adapted = !info.summary.adaptations.is_empty();
        let mut reconnected = false;
        let mut mtu_clamped: Option<u64>;
        let connected = loop {
            let direct_leaf = leaf.protocol == "direct";
            ctx.direct_destination = direct_leaf;
            let matched = info.explain.as_ref().and_then(|(_, f)| f.matched_rule);
            let family_allowed = !ctx.to_self
                && snapshot.config.dns().strategy.is_none()
                && !dial_name
                    .as_ref()
                    .is_some_and(|n| snapshot.config.dns().hosts.contains_key(n.as_str()))
                && !((matches!(&target, Target::Socket(s) if s.is_ipv6())
                    || info
                        .resolution
                        .as_ref()
                        .is_some_and(|r| r.result.ips().iter().any(IpAddr::is_ipv6)))
                    && matched.is_some_and(|i| snapshot.route_table.rule_uses_ip(i)));
            let path = if direct_leaf {
                Some(direct.clone())
            } else if is_node(&leaf) && matches!(dial_target, Target::Socket(_)) {
                Some(leaf.node_path(&self.announce_observations))
            } else {
                None
            };
            let dialing = path
                .as_ref()
                .filter(|_| family_allowed)
                .map(crate::adaptation::PathState::dialing);
            ctx.address_observer = match &dialing {
                Some(dialing) if direct_leaf => Some(dialing.clone()),
                _ => None,
            };
            if family_allowed
                && !ctx.ipv4_only
                && let Some(id) = path.as_ref().and_then(|p| p.family())
                && let Some(reason) = crate::adaptation::apply_family(
                    id,
                    direct_leaf,
                    &mut dial_target,
                    dial_name.as_ref(),
                    &mut ctx,
                )
                && !info.summary.adaptations.contains(&reason)
            {
                info.summary.adaptations.push(reason);
                entry.set_route(info.clone());
            }
            // While IPv6 is concluded unreachable, a due shadow attempt
            // follows this direct connection without holding it up.
            if family_allowed
                && direct_leaf
                && let Some(id) = direct.begin_shadow()
            {
                let shadow = match (&target, &dial_name) {
                    (Target::Socket(s), _) if s.is_ipv6() => {
                        Some(crate::adaptation::ShadowTarget::Address(*s))
                    }
                    (_, Some(name)) => Some(crate::adaptation::ShadowTarget::Name(
                        name.clone(),
                        match &target {
                            Target::Socket(s) => s.port(),
                            Target::Domain(_, port) => *port,
                        },
                    )),
                    _ => None,
                };
                match shadow {
                    Some(shadow) => {
                        tokio::spawn(crate::adaptation::shadow(
                            direct.clone(),
                            id,
                            shadow,
                            self.env.resolver.clone(),
                            leaf.clone(),
                            FlowContext::new(
                                rivulet_core::flow::Network::Tcp,
                                ctx.inbound.clone(),
                                ctx.source,
                                target.clone(),
                                ctx.generation,
                            ),
                        ));
                    }
                    None => direct.end_shadow(id, None),
                }
            }
            // While a path is concluded to lose large packets, its TCP
            // connections fit a path MTU of 1280 from the start.
            let node_path = (is_node(&leaf) && !ctx.to_self)
                .then(|| leaf.node_path(&self.announce_observations));
            mtu_clamped = if direct_leaf || node_path.is_some() {
                crate::mtu::prepare(&mut ctx, &direct, node_path.as_deref())
            } else {
                ctx.mtu_clamp = None;
                None
            };
            if let Some(id) = mtu_clamped {
                let reason = crate::mtu::reason(Some(id));
                if !info.summary.adaptations.contains(&reason) {
                    info.summary.adaptations.push(reason);
                    entry.set_route(info.clone());
                }
            }
            if ctx.ipv4_only && matches!(&dial_target, Target::Socket(s) if s.is_ipv6()) {
                // Handling the conclusion failed here: the user is told why.
                let object = if direct_leaf {
                    rivulet_control::types::ConclusionObject {
                        kind: rivulet_control::types::ConclusionObjectKind::Network,
                        name: direct
                            .scope()
                            .map(|s| s.network().to_owned())
                            .unwrap_or_default(),
                    }
                } else {
                    rivulet_control::types::ConclusionObject {
                        kind: rivulet_control::types::ConclusionObjectKind::Node,
                        name: leaf.component.tag.to_string(),
                    }
                };
                self.conclusion_escalate(
                    rivulet_control::types::ConclusionKind::Ipv6Unreachable,
                    &object,
                );
                break Err(FlowError::new(
                    FlowErrorKind::Unsupported,
                    "IPv6 is unreachable on this path and no name is known for an IPv4 retry",
                ));
            }
            let Some(dialer) = leaf.dialer() else {
                break Err(FlowError::new(
                    FlowErrorKind::Unsupported,
                    "outbound cannot dial",
                ));
            };
            let numeric_node =
                family_allowed && is_node(&leaf) && matches!(dial_target, Target::Socket(_));
            entry.dial_stream(direct_leaf, info.resolution.as_ref().map(|r| r.elapsed));
            // Someone has to notice when this takes long.
            self.ledger.pulse.beat();
            let connecting = async {
                match &node_path {
                    Some(_) => {
                        crate::mtu::connect_node(
                            dialer.as_ref(),
                            &ctx,
                            &dial_target,
                            rivulet_transport::mtu::clamp_available(),
                        )
                        .await
                    }
                    None => (
                        dialer.connect(&ctx, &dial_target).await,
                        crate::mtu::Outcome::Plain,
                    ),
                }
            };
            let (mut result, outcome) = tokio::select! {
                biased;
                () = entry.cancel.cancelled() => (
                    Err(FlowError::new(FlowErrorKind::Cancelled, "closed while connecting")),
                    crate::mtu::Outcome::Plain,
                ),
                result = tokio::time::timeout_at(deadline, connecting) => {
                    result.unwrap_or_else(|_| (
                        Err(FlowError::new(FlowErrorKind::Timeout, "outbound connect timed out")),
                        crate::mtu::Outcome::Plain,
                    ))
                }
            };
            // A due shadow attempt of a node path's MTU conclusion follows
            // a connection that is up, so it holds up no connection of the
            // flows (an outbound may set up one at a time).
            if let Some(path) = &node_path
                && result.is_ok()
                && mtu_clamped.is_some()
                && let Some(id) = path.begin_mtu_shadow()
            {
                tokio::spawn(crate::mtu::shadow_node(
                    path.clone(),
                    id,
                    dialer.clone(),
                    ctx.clone(),
                    dial_target.clone(),
                ));
            }
            if let Some(path) = &node_path
                && outcome != crate::mtu::Outcome::Plain
            {
                // Every connection to a node goes to the same server: each
                // rescue counts as a destination of its own. Where
                // connections cannot be clamped, the stall is only counted.
                if outcome == crate::mtu::Outcome::Detected {
                    path.mtu_stalled();
                } else {
                    path.mtu_rescued(crate::insight::Destination::default());
                }
                if outcome == crate::mtu::Outcome::Rescued {
                    info.summary.adaptations.push(crate::mtu::reason(None));
                    entry.set_route(info.clone());
                }
            }
            let unreachable = result.as_ref().is_err_and(|e| {
                e.is_destination_reply()
                    && matches!(
                        e.kind,
                        FlowErrorKind::Refused | FlowErrorKind::Timeout | FlowErrorKind::Io
                    )
            });
            if numeric_node && let (Target::Socket(s), Some(dialing)) = (&dial_target, &dialing) {
                match &mut result {
                    Ok(stream) => stream.recv.as_mut().observe_connect(ConnectObservation {
                        observer: dialing.clone(),
                        address: s.ip(),
                        name: dial_name.clone(),
                    }),
                    Err(_) if unreachable => {
                        dialing.completed(s.ip(), dial_name.as_ref(), false);
                    }
                    Err(_) => {}
                }
            }
            result = result.map_err(|e| {
                if e.kind == FlowErrorKind::Timeout
                    && e.reason().is_none()
                    && let Some(reason) = dialer.unanswered(&dial_target)
                {
                    e.with_reason(reason)
                } else {
                    e
                }
            });
            let Err(error) = &result else { break result };
            if error.blocked_by_dns() {
                break result;
            }
            self.group_failure(&info.selectors, &leaf, false, error);
            let stage = entry.timing.failure_stage(error);
            if is_node(&leaf) {
                self.attention_failed(&entry, &info.selectors, &leaf, error, stage);
            }
            if unreachable && direct_leaf && !adapted && tokio::time::Instant::now() < deadline {
                if family_allowed
                    && via_tun
                    && client.client.is_some()
                    && !ctx.ipv4_only
                    && let (Target::Socket(s), Some(name)) = (&dial_target, &dial_name)
                    && s.is_ipv6()
                {
                    dial_target = Target::Domain(name.clone(), s.port());
                    ctx.ipv4_only = true;
                    info.summary
                        .adaptations
                        .push(Reason::route_prefix_replayed());
                    entry.set_route(info.clone());
                    adapted = true;
                    continue;
                }
                if let Target::Domain(name, port) = &target
                    && info.resolution.as_ref().is_some_and(|r| r.network_only)
                    && let Some((_, facts)) = &info.explain
                    && matched.is_some_and(|i| snapshot.route_table.rule_needs_answer(i, facts))
                    && snapshot.dns.uses_network_dns(
                        name,
                        &dns_flow_facts(facts, *port),
                        snapshot.strategy,
                    )
                    && Arc::ptr_eq(&direct, &self.env.network.direct_path())
                {
                    let id = direct.suspect(name);
                    let reason = Reason::route_suspect_dns(id, name.as_str().to_owned());
                    let mut facts = facts.clone();
                    facts.suspect_dns = Some(id);
                    facts.resolved = None;
                    let next = self
                        .route(&snapshot, &mut ctx, facts, Some(&mut client), via_tun, None)
                        .await;
                    info.summary.adaptations.push(reason);
                    match next {
                        Ok(mut next) => {
                            next.info.summary.adaptations =
                                std::mem::take(&mut info.summary.adaptations);
                            info = next.info;
                            leaf = next.leaf;
                            entry.set_route(info.clone());
                            entry.retain_instances(&next.instances);
                            entry.attribute(&leaf.component.tag, leaf.traffic_role());
                            dial_target = target.clone();
                            ctx.ipv4_only = false;
                            adapted = true;
                            continue;
                        }
                        Err(refusal) => {
                            if let Refusal::Policy(r) = &refusal {
                                info.summary.reason = format!("rejected by {}", r.reason);
                                info.summary.outbound.clear();
                                info.summary.selectors.clear();
                                info.summary.fact_keys = r.explain.1.config_fact_keys.clone();
                                info.explain = Some(r.explain.clone());
                                info.resolution = r.resolution.clone();
                            }
                            entry.set_route(info.clone());
                            break Err(refusal.into_error());
                        }
                    }
                }
            }
            if !adapted
                && !reconnected
                && retryable(error)
                && tokio::time::Instant::now() < deadline
            {
                reconnected = true;
                self.retried.fetch_add(1, Ordering::Relaxed);
                self.log(rivulet_control::types::LogLevel::Debug, || {
                    format!(
                        "{} via {}: retrying on a new connection after: {error}",
                        target_string(&dial_target),
                        leaf.component.tag
                    )
                });
                ctx.retry = true;
                continue;
            }
            break result;
        };
        drop(snapshot);
        // Whether the network works is judged by the proxy nodes: a login
        // page in front of it lets nothing through but its own answers.
        self.expire_unverified();
        match &connected {
            Ok(_) => self.attention_connected(&entry, &info.selectors, &leaf),
            // Every attempt through a node counts, told above; of the others
            // only how it ended: the first may have been to the wrong address.
            Err(e) if !is_node(&leaf) => {
                let stage = entry.timing.failure_stage(e);
                self.saw_attempt(&entry, &info.selectors, &leaf, Err((e, stage)));
            }
            Err(_) => {}
        }
        if is_node(&leaf) {
            match &connected {
                Ok(_) => {
                    self.env.network.direct_path().node_reached();
                    self.network_verified()
                }
                Err(e) => {
                    if !matches!(
                        e.kind,
                        FlowErrorKind::Rejected
                            | FlowErrorKind::Cancelled
                            | FlowErrorKind::Refused
                            | FlowErrorKind::Dropped
                    ) {
                        self.network_unverified();
                    }
                    // A portal that resets connections fails nodes as
                    // much as one that drops them.
                    if node_failure(&leaf, e) {
                        self.captive_node_failed(&leaf);
                    }
                }
            }
        }
        let mut server = match connected {
            Ok(d) => {
                entry.set_egress(self.env.network.binding());
                entry.timing.mark(Mark::Handoff);
                d
            }
            Err(e) => {
                if e.kind != FlowErrorKind::Cancelled {
                    self.confirm_negative(confirmation, &leaf);
                }
                // The app lets go of the socket as soon as it hears, and
                // then nobody can tell whose it was.
                if let Some(ticket) = owner
                    && e.kind != FlowErrorKind::Cancelled
                    && entry.process_name().is_none()
                {
                    self.process_lookup.wait(ticket).await;
                }
                self.connect_failed(&entry, &e);
                if !matches!(e.kind, FlowErrorKind::Rejected | FlowErrorKind::Cancelled)
                    && !e.blocked_by_dns()
                {
                    self.component_error(&leaf.component.tag, Some(target_string(&target)), &e);
                }
                client.reject(e).await;
                return None;
            }
        };
        let mut reply = AcceptReply::new().with_alloc(AllocHint::new(
            server.send.headroom(),
            server.send.tailroom(),
        ));
        if let Some(local) = server.send.local_addr() {
            reply = reply.with_bound(local);
        }
        let Ok((client, prefix)) = client.accept(reply).await else {
            self.flows.remove(entry.id);
            return None;
        };
        server.recv.as_mut().set_alloc_hint(AllocHint::new(
            client.send.headroom(),
            client.send.tailroom(),
        ));
        // Bytes sniffing read were already searched for a name.
        let unsniffed = prefix.is_empty();
        let mtu = if leaf.protocol == "direct" && !ctx.to_self {
            leaf.dialer().map(|dialer| crate::mtu::DirectGuard {
                path: direct.clone(),
                dialer,
                ctx: ctx.clone(),
                name: dial_name.clone(),
                clamped: mtu_clamped,
                prefix: prefix.clone(),
                pool: self.env.pool.clone(),
                idle: self.env.options.tcp_idle_timeout,
                can_clamp: rivulet_transport::mtu::clamp_available(),
            })
        } else {
            None
        };
        if !prefix.is_empty() {
            // What sniffing read goes out first.
            let mut buf = self.env.pool.allocate(
                server.send.headroom(),
                prefix.len(),
                server.send.tailroom(),
            );
            buf.append(&prefix);
            entry.first_upload(&prefix);
            if crate::tun::send_stream(server.send.as_mut(), buf)
                .await
                .is_err()
            {
                self.confirm_negative(confirmation, &leaf);
                self.flows.remove(entry.id);
                return None;
            }
            entry.moved_ahead(Dir::Up, &prefix);
            entry
                .traffic
                .up
                .fetch_add(prefix.len() as u64, std::sync::atomic::Ordering::Relaxed);
        }
        entry.set_state(FlowState::Established);
        self.flow_opened(&entry);
        let port = match &target {
            Target::Socket(s) => s.port(),
            Target::Domain(_, port) => *port,
        };
        let witness = if port == 443 && !ctx.to_self {
            self.observation_path(&leaf)
        } else {
            None
        };
        let portal = (port == 80 && leaf.protocol == "direct" && !ctx.to_self).then(|| {
            let host = match &target {
                Target::Socket(s) => s.ip().to_string(),
                Target::Domain(name, _) => name.as_str().to_owned(),
            };
            Box::new(crate::adaptation::HttpWatch::new(
                self.env.network.direct_path(),
                host,
            ))
        });
        Some(EstablishedStream {
            confirmation,
            _admission: admission,
            entry,
            client,
            server,
            unsniffed,
            leaf,
            selectors: info.selectors,
            witness,
            mtu,
            portal,
            owner,
        })
    }

    pub(crate) fn confirm_negative(
        &self,
        candidate: Option<(DomainName, Arc<rivulet_dns::Confirmations>)>,
        leaf: &Instance,
    ) {
        if leaf.protocol == "direct" || leaf.is_block() {
            return;
        }
        if let Some((name, state)) = candidate
            && let Some(dialer) = leaf.dialer()
        {
            let tag = &leaf.component.tag;
            state.start(
                name,
                tag.clone(),
                self.env.confirmation_dialer(tag, dialer),
                self.env.pool.clone(),
                self.env.root.clone(),
            );
        }
    }

    async fn relay_stream(&self, stream: EstablishedStream<'_>) {
        let EstablishedStream {
            confirmation,
            _admission,
            entry,
            client,
            server,
            unsniffed,
            leaf,
            selectors,
            witness,
            mtu,
            portal,
            owner,
        } = stream;
        // A flow without a name may show the one in its first data, if that
        // passes through the daemon anyway: looking costs no read, wait or
        // copy, and a direction spliced from the start never shows its data.
        let group = server.send.relay_group();
        let flow = entry.clone();
        let idle = self.env.options.tcp_idle_timeout;
        let fast_path = !self.env.options.ios_shape;
        let pulse = self.ledger.pulse.clone();
        let pool = self.env.pool.clone();
        let lookup = self.process_lookup.clone();
        let transfer = async move {
            let entry = flow;
            let (mut client, mut server) = (client, server);
            let learn = unsniffed && entry.domain().is_none();
            let first_upload = |chunk: &[u8]| {
                entry.first_upload(chunk);
                if learn && let Sniffed::Host(name) = sniff(chunk) {
                    entry.learn_domain(name, NameSource::Sniff);
                }
            };
            let first_download = FirstDownload {
                entry: &entry,
                witness,
                portal,
            };
            let up = crate::telemetry::Counter {
                bytes: &entry.traffic.up,
                pulse: &pulse,
            };
            let down = crate::telemetry::Counter {
                bytes: &entry.traffic.down,
                pulse: &pulse,
            };
            // Watching for an MTU black hole moves the first flight of
            // each direction itself.
            let mut first = [
                Some(&first_upload as crate::relay::FirstChunk<'_>),
                Some(&first_download),
            ];
            if let Some(guard) = mtu {
                let sent = |chunk: &[u8]| entry.moved_ahead(Dir::Up, chunk);
                let guarded =
                    crate::mtu::guard(guard, &mut client, &mut server, &entry.cancel, &sent).await;
                if guarded.rescued {
                    let mut route = entry.route();
                    route.summary.adaptations.push(crate::mtu::reason(None));
                    entry.set_route(route);
                }
                if !guarded.uploaded.is_empty() {
                    first_upload(&guarded.uploaded);
                    up.add(guarded.uploaded.len() as u64);
                    first[0] = None;
                }
                if let Some(chunk) = guarded.download {
                    if !first_download.chunk(chunk.as_slice()) {
                        first[1] = None;
                    }
                    entry.moved_ahead(Dir::Down, chunk.as_slice());
                    down.add(chunk.as_slice().len() as u64);
                    let mut buf = pool.allocate(
                        client.send.headroom(),
                        chunk.as_slice().len(),
                        client.send.tailroom(),
                    );
                    buf.append(chunk.as_slice());
                    if let Err(e) = crate::tun::send_stream(client.send.as_mut(), buf).await {
                        return End::Failed(Failure::new(Side::Download, Peer::App, &e));
                    }
                }
                if let Some(failure) = guarded.failed {
                    return End::Failed(failure);
                }
            }
            let settle = || -> futures_util::future::BoxFuture<'static, ()> {
                match owner.filter(|_| entry.process_name().is_none()) {
                    Some(ticket) => {
                        let lookup = lookup.clone();
                        Box::pin(async move { lookup.wait(ticket).await })
                    }
                    None => Box::pin(std::future::ready(())),
                }
            };
            relay(
                client,
                server,
                up,
                down,
                &entry.activity,
                &entry.moves,
                &entry.path,
                idle,
                &entry.cancel,
                // Sniffing is done before the relay starts, and no other
                // processing step exists yet, so every flow may take the fastest
                // path.
                fast_path,
                first,
                Some(&settle),
            )
            .await
        };
        let end = if let Some(group) = group {
            crate::relay::run_in_group(group, transfer).await
        } else {
            transfer.await
        };
        entry.activity.busy();
        if let End::Failed(failure) = end
            && let Some(kind) = failure.node_handshake
        {
            let error = FlowError::new(kind, "deferred proxy handshake failed");
            self.group_failure(&selectors, &leaf, false, &error);
        }
        if matches!(end, End::Completed | End::Failed(_))
            && entry
                .traffic
                .down
                .load(std::sync::atomic::Ordering::Relaxed)
                == 0
        {
            self.confirm_negative(confirmation, &leaf);
        }
        self.close_flow(&entry, end);
    }

    /// Leaves a dropped flow unanswered until its inbound releases it (at the
    /// handshake deadline), tracked as a dropped flow meanwhile so it can be
    /// listed and closed early.
    #[allow(clippy::too_many_arguments)]
    async fn hold_dropped(
        &self,
        inbound: Option<Arc<Instance>>,
        network_id: Option<Arc<String>>,
        ctx: &FlowContext,
        target: &Target,
        domain: Option<KnownDomain>,
        info: RouteInfo,
        offer: Box<dyn StreamOffer>,
        error: FlowError,
    ) {
        let entry = Arc::new(
            FlowEntry::new(
                ctx.id.get(),
                ctx.generation.0,
                ctx.inbound.clone(),
                ctx.source,
                target_string(target),
                Network::Tcp,
                self.env.root.child_token(),
                info,
                FlowState::Dropped,
            )
            .admitted(ctx, self.now_ms())
            .with_ends(self.ends(ctx, target, domain.is_some()))
            .with_domain(domain),
        );
        entry.retain_instances(inbound.as_slice());
        self.flows.insert_on(entry.clone(), network_id);
        tokio::select! {
            () = offer.reject(error) => {}
            () = entry.cancel.cancelled() => {}
        }
        self.flows.remove(entry.id);
    }

    /// Where an application flow of `ctx` came from and the tailnet peer
    /// `target` belongs to; no peer once a host name is `named`.
    pub(crate) fn ends(
        &self,
        ctx: &FlowContext,
        target: &Target,
        named: bool,
    ) -> crate::flows::Ends {
        let snapshot = self.snapshot.load();
        let tun = snapshot
            .components
            .get(&rivulet_config::ComponentId {
                kind: ComponentKind::Inbound,
                tag: ctx.inbound.clone(),
            })
            .is_some_and(|i| i.protocol == crate::tun::TUN_TYPE);
        let package = self
            .env
            .options
            .platform
            .as_ref()
            .and_then(|p| p.find_package.as_ref());
        let locality = crate::flows::origin::Locality::of(
            tun,
            ctx.source.ip(),
            ProcessLookup::supported(package),
            crate::flows::origin::is_local_address,
        );
        let peer = match target {
            Target::Socket(addr) if !named => tailnet_peer(&snapshot, addr.ip()),
            _ => None,
        };
        // The application's query for the FakeIP address it connected to.
        let fakeip = match ctx.original_target() {
            Target::Socket(addr)
                if ctx
                    .observations()
                    .iter()
                    .any(|o| matches!(o, Observation::FakeIp(_))) =>
            {
                self.fake_pool(&snapshot)
                    .asked(addr.ip())
                    .map(|at| crate::flows::detail::fakeip_query(addr.ip(), at))
            }
            _ => None,
        };
        (locality, peer, fakeip)
    }

    /// Queues a refused flow's socket for the batch attribution to its
    /// process, when routing did not find it and the platform can. The
    /// refusal does not wait: the owner, once found, is written into the
    /// rejection's record while that is still kept.
    pub(crate) fn attribute_refusal(&self, ctx: &FlowContext, tun: bool, facts: Option<&Facts>) {
        if facts.is_some_and(|facts| facts.process.is_some()) {
            return;
        }
        self.tell_owner(ctx, tun, None);
    }

    /// Queues the flow for the batch attribution to its process, when
    /// routing did not find it and the platform can.
    pub(crate) fn attribute(
        &self,
        ctx: &FlowContext,
        tun: bool,
        entry: &Arc<FlowEntry>,
    ) -> Option<Ticket> {
        if entry.process_name().is_some() {
            return None;
        }
        let (socket, package) = self.socket(ctx, tun)?;
        self.process_lookup.attribute(socket, entry, package)
    }

    /// Like [`attribute`](Self::attribute) for a datagram session, whose
    /// refusals are kept apart from it: most are over before their owner is
    /// known, and then the refusals are all that is left to say it of.
    pub(crate) fn attribute_session(&self, ctx: &FlowContext, tun: bool, entry: &Arc<FlowEntry>) {
        if entry.process_name().is_none() {
            self.tell_owner(ctx, tun, Some(Arc::downgrade(entry)));
        }
    }

    /// Has the owner of a socket, once found, written into the flow if it
    /// still runs, and into what is kept of its refusals. Those are kept in
    /// memory only (the timeline does not keep `flow_rejected`).
    fn tell_owner(&self, ctx: &FlowContext, tun: bool, flow: Option<Weak<FlowEntry>>) {
        let (Some((socket, package)), Some(engine)) =
            (self.socket(ctx, tun), self.env.engine.get().cloned())
        else {
            return;
        };
        let id = ctx.id.get();
        self.process_lookup.tell(socket, package, move |owner| {
            if let Some(engine) = engine.upgrade() {
                engine.recent.rejected_owner(id, &owner);
            }
            if let Some(flow) = flow.and_then(|flow| flow.upgrade()) {
                flow.note_owner(Arc::new(owner));
            }
        });
    }

    /// The socket to look up for `ctx`, where the platform can.
    fn socket(
        &self,
        ctx: &FlowContext,
        tun: bool,
    ) -> Option<(Socket, Option<&crate::process::FindPackage>)> {
        let platform = self.env.options.platform.as_ref();
        let package = platform.and_then(|p| p.find_package.as_ref());
        if !ProcessLookup::supported(package) {
            return None;
        }
        Some((Socket::new(ctx, tun).ok()?, package))
    }

    pub(crate) fn close_flow(&self, entry: &FlowEntry, end: End) {
        // Only the network or the node fails a flow: the app resetting or
        // abandoning its side still ends it with an error, but no stage
        // failed.
        let received = entry.received();
        // The other end closed without a word to what it was sent: nothing
        // answered, however orderly that was, and whatever the app made of
        // it, which may well reset its side then. A node that cannot reach
        // the site may do that for want of a way to say so.
        let sent = entry.traffic.up.load(std::sync::atomic::Ordering::Relaxed) > 0;
        let silent = sent
            && !received
            && entry.activity.client_ended_first() == Some(false)
            && match end {
                End::Completed => true,
                End::Failed(failure) => !failure.remote(),
                End::Idle | End::Cancelled => false,
            };
        let end = match end {
            End::Failed(failure) if silent || failure.hung_up(received) => {
                entry.hung_up(failure);
                End::Completed
            }
            end => end,
        };
        if let End::Failed(failure) = end
            && failure.remote()
        {
            entry.timing.relay_failed(received && !failure.unreached());
        }
        let waiting = entry.waits_for_answer();
        if silent {
            entry.timing.relay_failed(false);
        }
        let (reason, error) = match end {
            End::Completed => (FlowEndReason::Completed, None),
            End::Failed(failure) => (FlowEndReason::Error, Some(failure.describe())),
            End::Idle => (FlowEndReason::IdleTimeout, None),
            End::Cancelled => (entry.cancel_reason(), None),
        };
        let given_up = match end {
            End::Completed => entry.activity.client_ended_first() == Some(true),
            End::Failed(failure) => !failure.remote(),
            _ => false,
        };
        let details = Some(match end {
            _ if silent => Reason::flow_no_answer(),
            _ if given_up && waiting.is_some_and(|ms| ms >= crate::insight::SILENT_MS) => {
                Reason::flow_given_up()
            }
            End::Failed(failure) => failure.reason(),
            _ => end_reason(reason),
        });
        self.finish_flow(entry, reason, error, details);
    }
    pub(crate) fn finish_flow(
        &self,
        entry: &FlowEntry,
        reason: FlowEndReason,
        error: Option<String>,
        details: Option<Reason>,
    ) {
        let completion = self.completions.enter();
        let moved = self.ledger.finish(&self.flows, entry);
        self.saw_end(entry);
        let sample = self.flow_sample(entry, moved);
        // The refusals of a datagram session are kept per destination under
        // its number. When it got no further, they are all there is to it.
        let only_refused =
            entry.route().summary.outbound.is_empty() && self.recent.refused(entry.id);
        if !only_refused {
            completion.record(
                self,
                entry,
                entry.closed(
                    moved,
                    FlowEndInfo {
                        reason,
                        error: error.clone(),
                        details: details.clone(),
                    },
                ),
                sample,
            );
        }
        self.publish_flow(EventKind::FlowClosed, || {
            let domain = entry.domain();
            Event::FlowClosed(FlowEnd {
                sniff: entry.protocol_observation(),
                process: entry.process_name(),
                app: entry.app(),
                origin: Some(entry.origin()),
                target: Some(entry.target()),
                id: entry.id,
                only_refused,
                domain: domain.map(|(name, _)| name.as_str().to_owned()),
                registrable_domain: domain
                    .and_then(crate::flows::registrable)
                    .map(str::to_owned),
                service: None,
                network_id: entry.network_id(),
                domain_source: domain.map(|(_, source)| *source),
                route: entry.route().summary,
                uploaded_bytes: moved.uploaded_bytes,
                downloaded_bytes: moved.downloaded_bytes,
                reason,
                error,
                details,
                timing: entry.timing.stages(),
                transfer: entry.transfer(),
                detail: entry.detail(Some(reason)),
            })
        });
    }

    /// The route explanation record returned by `route.explain`.
    pub(crate) async fn explain(&self, request: &Explain) -> Result<Value, EngineError> {
        match &request.subject {
            ExplainSubject::Destination(text) => self.explain_destination(text, request).await,
            ExplainSubject::FlowId(id) => {
                if request.network.is_some() || request.inbound.is_some() || request.resolve {
                    return Err(EngineError::InvalidRequest(
                        "network, inbound and resolve apply to destinations, not flows".into(),
                    ));
                }
                if let Some(flow) = self.recent.explainable_flow(*id) {
                    return Ok(
                        json!({"flow": flow.id, "generation": flow.generation, "inbound": flow.inbound,
                        "destination": flow.destination, "state": flow.state, "summary": flow.route, "end": flow.end, "rejection": flow.rejection}),
                    );
                }
                let flow = self
                    .flows
                    .get(*id)
                    .ok_or_else(|| EngineError::NotFound(format!("flow {id}")))?;
                let info = flow.route();
                let decided = info
                    .explain
                    .as_ref()
                    .and_then(|(by, facts)| Some((by.table()?, facts)));
                let (trace, pending) = match decided {
                    Some((table, facts)) => {
                        let (trace, pending, _) = explain_trace(&table, facts);
                        (trace, pending)
                    }
                    None => (Value::Null, None),
                };
                let leaf = info.chain.last().cloned();
                Ok(json!({
                    "flow": flow.id,
                    "generation": flow.generation,
                    "inbound": flow.inbound,
                    "destination": flow.destination,
                    "state": flow.state(),
                    "trace": trace,
                    "sniff": info.explain.as_ref().and_then(|(_, facts)| protocol_observation(facts)),
                    "pending": pending,
                    "route": leaf.map(|l| route_json(&l, &info.chain, &info.summary.selectors)),
                    "resolution": info.resolution,
                    "summary": info.summary,
                }))
            }
        }
    }

    async fn explain_destination(
        &self,
        text: &str,
        request: &Explain,
    ) -> Result<Value, EngineError> {
        let target = parse_target(text).ok_or_else(|| {
            EngineError::InvalidRequest(format!("expected host:port, got '{text}'"))
        })?;
        let snapshot = self.snapshot.load_full();
        let network = request.network.unwrap_or(match request.ip_protocol {
            None | Some(6) => Network::Tcp,
            Some(17) => Network::Udp,
            Some(1 | 58) => Network::Icmp,
            Some(_) => Network::Ip,
        });
        let facts = self.destination_facts(
            &snapshot,
            target.clone(),
            network,
            request.ip_protocol,
            request.inbound.as_deref(),
        )?;
        if let Target::Socket(addr) = &target {
            let pool = self.fake_pool(&snapshot);
            if pool.contains(addr.ip()) && pool.peek(addr.ip()).is_none() {
                let reason = if let Some(tag) = facts.inbound.as_ref() {
                    unmapped_fakeip_reason(
                        snapshot
                            .components
                            .get(&rivulet_config::ComponentId {
                                kind: ComponentKind::Inbound,
                                tag: tag.clone(),
                            })
                            .map(Arc::as_ref),
                    )
                } else {
                    Reason::route_fakeip_unmapped()
                };
                return Ok(
                    json!({"generation":snapshot.generation.0,"destination":text,"network":network,
                    "inbound":request.inbound,"mode":facts.mode,"route":{"error":unmapped_fakeip_message(addr.ip()),"code":reason.code,"params":reason.params}}),
                );
            }
        }
        let (trace, pending, decision, resolution) = if request.resolve {
            self.explain_resolving(&snapshot, &facts).await
        } else {
            let (trace, pending, decision) = explain_trace(&snapshot.route_table, &facts);
            (trace, pending, decision, None)
        };
        let by_protocol = self
            .explain_protocols(&snapshot, &facts, request, &trace)
            .await?;
        let route = decided_route(&snapshot, &target, network, decision);
        Ok(json!({
            "generation": snapshot.generation.0,
            "destination": target_string(&target),
            "network": network,
            "inbound": facts.inbound,
            "mode": facts.mode,
            "trace": trace,
            "pending": pending,
            "route": route,
            "resolution": resolution,
            "by_protocol": by_protocol,
        }))
    }

    /// A destination alone does not say what its first payload is, so rules
    /// on `protocol` are passed over. For each protocol such a rule names,
    /// what happens to a flow that carries it, where that is something else.
    /// Without a transport asked for, QUIC is explained over UDP.
    async fn explain_protocols(
        &self,
        snapshot: &Arc<Snapshot>,
        facts: &Facts,
        request: &Explain,
        trace: &Value,
    ) -> Result<Vec<Value>, EngineError> {
        let asked = request.network.is_some() || request.ip_protocol.is_some();
        let mut found = Vec::new();
        for protocol in Protocol::ALL {
            if !snapshot.route_table.mentions_protocol(protocol) {
                continue;
            }
            let network = match facts.network {
                Some(RouteNetwork::Tcp) if protocol.runs_over(RouteNetwork::Tcp) => Network::Tcp,
                Some(RouteNetwork::Tcp) if !asked => Network::Udp,
                Some(RouteNetwork::Udp) if protocol.runs_over(RouteNetwork::Udp) => Network::Udp,
                _ => continue,
            };
            let mut facts = self.destination_facts(
                snapshot,
                facts.target.clone(),
                network,
                None,
                request.inbound.as_deref(),
            )?;
            facts.protocol_sniff = Some(ProtocolSniff {
                protocol: Some(protocol),
                elapsed_ms: 0,
                name: None,
            });
            let (with, pending, decision) = if request.resolve {
                let (with, pending, decision, _) = self.explain_resolving(snapshot, &facts).await;
                (with, pending, decision)
            } else {
                explain_trace(&snapshot.route_table, &facts)
            };
            let same = |field: &str| with["decision"][field] == trace["decision"][field];
            if same("rule") && same("inferred") && same("action") {
                continue;
            }
            found.push(json!({
                "protocol": protocol,
                "network": network,
                "pending": pending,
                "decision": with["decision"],
                "route": decided_route(snapshot, &facts.target, network, decision),
            }));
        }
        Ok(found)
    }

    /// Routing facts supplied by a synthetic destination request.
    pub(crate) fn destination_facts(
        &self,
        snapshot: &Snapshot,
        target: Target,
        network: Network,
        ip_protocol: Option<u8>,
        inbound: Option<&str>,
    ) -> Result<Facts, EngineError> {
        let ipv6 = matches!(&target, Target::Socket(addr) if addr.is_ipv6());
        let mut facts = Facts::new(target);
        facts.ip_protocol = ip_protocol.or(match network {
            Network::Tcp => Some(6),
            Network::Udp => Some(17),
            Network::Icmp => Some(if ipv6 { 58 } else { 1 }),
            Network::Ip => None,
        });
        // Other IP protocols match no `network` condition.
        facts.network = match network {
            Network::Tcp => Some(RouteNetwork::Tcp),
            Network::Udp => Some(RouteNetwork::Udp),
            Network::Icmp => Some(RouteNetwork::Icmp),
            Network::Ip => None,
        };
        facts.mode = Some(self.env.state.mode());
        facts.current_network = self.env.network.joined.load_full();
        facts.claims = Some(Arc::new(LiveClaims(self.weak.clone())));
        if let Some(inbound) = inbound {
            let tag = Tag::new(inbound)
                .map_err(|e| EngineError::InvalidRequest(format!("inbound '{inbound}': {e}")))?;
            let known = [ComponentKind::Inbound, ComponentKind::Endpoint]
                .into_iter()
                .any(|kind| {
                    snapshot
                        .components
                        .contains_key(&rivulet_config::ComponentId {
                            kind,
                            tag: tag.clone(),
                        })
                });
            if !known {
                return Err(EngineError::NotFound(format!("inbound '{tag}'")));
            }
            facts.inbound = Some(tag);
        }
        Ok(facts)
    }

    /// Like [`explain_trace`], but performs the DNS lookups the rules ask
    /// for (origin `route`), as a real flow would.
    async fn explain_resolving(
        &self,
        snapshot: &Snapshot,
        facts: &Facts,
    ) -> (
        Value,
        Option<&'static str>,
        Option<Decision>,
        Option<Resolved>,
    ) {
        let mut resolved = None;
        let mut eval = snapshot.route_table.evaluate(facts, true);
        let decision = loop {
            let answer = match eval.step() {
                Step::Done(d) => break Some(d),
                Step::Need(Need::Resolve) => match self.lookup(snapshot, facts).await {
                    Some((answer, info)) => {
                        resolved = Some(info);
                        answer
                    }
                    None => Answer::Resolved {
                        result: Resolution::NoRecords,
                        server: None,
                        elapsed_ms: 0,
                    },
                },
                Step::Need(Need::Protocol | Need::Process) => {
                    unreachable!("destination explanations have no payload")
                }
                Step::Need(Need::Domain) => Answer::Domain {
                    name: None,
                    source: DomainSource::Sniff,
                    elapsed_ms: 0,
                },
            };
            if eval.supply(answer).is_err() {
                break None;
            }
        };
        let trace = serde_json::to_value(eval.trace()).unwrap_or(Value::Null);
        (trace, None, decision, resolved)
    }
}

/// What a routing decision does to a flow to `target`: the outbound it
/// reaches through the groups, or why it cannot; null when none was named.
fn decided_route(
    snapshot: &Snapshot,
    target: &Target,
    network: Network,
    decision: Option<Decision>,
) -> Value {
    match decision.and_then(|d| d.action) {
        Some(Action::Route(tag)) => {
            match resolve_chain(snapshot, &tag, Some(target), network == Network::Udp, false) {
                Ok(c) => {
                    let mut route = route_json(&c.leaf.component.tag, &c.tags, &c.choices);
                    // A proxy protocol cannot carry ICMP, nor
                    // other IP protocols.
                    let carried = |d: &Arc<dyn rivulet_core::component::Dialer>| match network {
                        Network::Icmp => d.carries_icmp(),
                        Network::Ip => d.carries_ip(),
                        Network::Tcp | Network::Udp => true,
                    };
                    if matches!(network, Network::Icmp | Network::Ip)
                        && !c.leaf.is_block()
                        && !c.leaf.dialer().is_some_and(|d| carried(&d))
                    {
                        let (what, outcome) = if network == Network::Icmp {
                            ("ICMP", "the client gets ICMP unreachable")
                        } else {
                            ("other IP protocols", "their packets are dropped")
                        };
                        route["unsupported"] = json!(format!(
                            "outbound '{}' cannot carry {what}: {outcome}",
                            c.leaf.component.tag
                        ));
                        let reason = Reason::route_unsupported(
                            if network == Network::Icmp {
                                "icmp"
                            } else {
                                "ip"
                            }
                            .into(),
                        );
                        route["code"] = json!(reason.code);
                        route["params"] = json!(reason.params);
                    }
                    route
                }
                Err(e) => {
                    let mut error =
                        json!(e.refusal.map(|(_, details)| details).unwrap_or_else(|| {
                            Reason::route_outbound_unavailable(tag.to_string())
                        }));
                    error["error"] = json!(e.error.to_string());
                    error
                }
            }
        }
        _ => Value::Null,
    }
}

fn route_json(leaf: &Tag, chain: &[Tag], selectors: &[SelectorChoice]) -> Value {
    json!({
        "outbound": leaf,
        "chain": chain,
        "selectors": selectors,
    })
}

/// Explains without generating traffic: an explanation that would need a DNS
/// lookup stops there and reports `pending: "resolve"`.
pub(crate) fn explain_trace(
    table: &Table,
    facts: &Facts,
) -> (Value, Option<&'static str>, Option<Decision>) {
    let mut eval = table.evaluate(facts, true);
    let mut pending = None;
    let decision = loop {
        match eval.step() {
            Step::Done(d) => break Some(d),
            Step::Need(Need::Resolve) => {
                pending = Some("resolve");
                break None;
            }
            Step::Need(need @ (Need::Protocol | Need::Process)) => {
                pending = Some(if need == Need::Process {
                    "process"
                } else {
                    "protocol"
                });
                break None;
            }
            Step::Need(Need::Domain) => {
                if eval
                    .supply(Answer::Domain {
                        name: None,
                        source: DomainSource::Sniff,
                        elapsed_ms: 0,
                    })
                    .is_err()
                {
                    break None;
                }
            }
        }
    };
    let trace = serde_json::to_value(eval.trace()).unwrap_or(Value::Null);
    (trace, pending, decision)
}

/// The routing facts visible to a DNS rule during a route-origin lookup.
pub(crate) fn dns_flow_facts(facts: &Facts, port: u16) -> FlowFacts {
    FlowFacts {
        inbound: facts.inbound.clone(),
        source: facts.source_ip.zip(facts.source_port).map(SocketAddr::from),
        network: facts.network,
        ip_protocol: facts.ip_protocol,
        port: Some(port),
        auth_user: facts.auth_user.clone(),
        mode: facts.mode.clone(),
    }
}

/// Whether `leaf` is an outbound that dials a proxy node (not `direct`,
/// `block`, a selector or an endpoint).
pub(crate) fn is_node(leaf: &crate::snapshot::Instance) -> bool {
    matches!(leaf.role, crate::snapshot::Role::Outbound(_))
        && leaf.protocol != "direct"
        && !leaf.is_block()
}

/// Evidence of a failure reaching or negotiating with a proxy node.
pub(crate) fn node_failure(leaf: &Instance, error: &FlowError) -> bool {
    is_node(leaf)
        && !error.is_destination_reply()
        && !matches!(
            error.kind,
            FlowErrorKind::Cancelled | FlowErrorKind::Dropped | FlowErrorKind::Rejected
        )
}

/// Whether a failed connect may succeed on another connection: the
/// transport or the protocol session failed, or it took too long. Answers
/// about the destination itself (refused, rejected, not resolvable, a bad
/// certificate) would only repeat.
fn retryable(e: &FlowError) -> bool {
    matches!(
        e.kind,
        FlowErrorKind::Timeout | FlowErrorKind::Io | FlowErrorKind::Protocol
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_route::{Candidate, UnknownReason};

    fn name(s: &str) -> DomainName {
        DomainName::new(s).unwrap()
    }
    fn addr(s: &str) -> Target {
        Target::Socket(s.parse().unwrap())
    }
    fn none(_: IpAddr) -> Option<DomainName> {
        None
    }

    #[test]
    fn the_inbound_name_comes_first() {
        let target = Target::Domain(name("www.example.com"), 443);
        assert_eq!(
            Inner::known_domain(&target, &target, None, |_| unreachable!()),
            Some((name("www.example.com"), NameSource::Request))
        );
    }

    #[test]
    fn a_fakeip_address_shows_its_name() {
        let original = addr("198.18.0.7:443");
        let target = Target::Domain(name("app.fake.test"), 443);
        assert_eq!(
            Inner::known_domain(&original, &target, None, none),
            Some((name("app.fake.test"), NameSource::FakeIp))
        );
    }

    #[test]
    fn a_sniffed_name_beats_the_reverse_mapping() {
        let target = addr("192.0.2.1:443");
        assert_eq!(
            Inner::known_domain(&target, &target, Some(name("sni.test")), |_| {
                Some(name("mapped.test"))
            }),
            Some((name("sni.test"), NameSource::Sniff))
        );
    }

    #[test]
    fn the_reverse_mapping_names_an_address() {
        let target = addr("192.0.2.1:443");
        let mut asked = None;
        assert_eq!(
            Inner::known_domain(&target, &target, None, |ip| {
                asked = Some(ip);
                Some(name("mapped.test"))
            }),
            Some((name("mapped.test"), NameSource::Reverse))
        );
        assert_eq!(asked, Some("192.0.2.1".parse().unwrap()));
        assert_eq!(Inner::known_domain(&target, &target, None, none), None);
    }

    #[test]
    fn the_newest_live_candidate_is_shown() {
        let candidate = |n: &str, reliable| Candidate {
            name: name(n),
            reliable,
        };
        let fact = DomainFact::Candidates(vec![
            candidate("old.test", true),
            candidate("new.test", true),
            candidate("expired.test", false),
        ]);
        assert_eq!(reverse_name(&fact), Some(name("new.test")));
        assert_eq!(unique_reverse_name(&fact), None);
        let one_live = DomainFact::Candidates(vec![
            candidate("old.test", false),
            candidate("one.test", true),
        ]);
        assert_eq!(unique_reverse_name(&one_live), Some(name("one.test")));
        let stale =
            DomainFact::Candidates(vec![candidate("a.test", false), candidate("b.test", false)]);
        assert_eq!(reverse_name(&stale), Some(name("b.test")));
        assert_eq!(unique_reverse_name(&stale), None);
        assert_eq!(
            reverse_name(&DomainFact::Unknown(UnknownReason::TooManyCandidates)),
            None
        );
    }
}
