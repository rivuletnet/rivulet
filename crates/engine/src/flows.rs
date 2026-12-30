//! Active flows with the components, generation and selector choices they use.
mod activity;
pub(crate) mod detail;
pub(crate) mod groups;
pub(crate) mod origin;

use crate::{
    snapshot::{Instance, Role},
    transfer::Dir,
};
use rivulet_control::{
    FlowEndReason,
    types::{
        DomainSource, Flow, FlowDetail, FlowEndInfo, FlowFilter, FlowList, FlowOrigin,
        FlowOriginKind, FlowPage, FlowScope, FlowState, FlowTarget, InsightServices, InsightSite,
        InsightSubjectKind, Network, ProtocolObservation, RouteSummary, TrafficBytes,
    },
};
use rivulet_core::{addr::DomainName, cancel::CancellationToken, tag::Tag};
use rivulet_route::{Facts, ProcessIdentity, Table, WeakTable};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    net::SocketAddr,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

/// The host name shown for a flow and where it came from.
pub(crate) type KnownDomain = (DomainName, DomainSource);
/// The groups on a way, each with the member it chose.
pub(crate) type Chosen = Vec<(Tag, Tag)>;

/// The common key for flow filters, events, minute totals and experience samples.
pub(crate) fn registrable((name, _): &KnownDomain) -> Option<&str> {
    rivulet_route::registrable_domain(name.as_str())
}

/// The rules that decided on a flow, for explanations.
#[derive(Clone, Debug)]
pub(crate) enum DecidedBy {
    /// Known for as long as the flow lasts.
    Kept(Table),
    /// Forgotten with the snapshot: their rule sets are too large to keep
    /// beside newer ones for a flow that lasts for days.
    InEffect(WeakTable),
}
impl DecidedBy {
    /// The rules, unless they are forgotten.
    pub fn table(&self) -> Option<Table> {
        match self {
            Self::Kept(table) => Some(table.clone()),
            Self::InEffect(table) => table.upgrade(),
        }
    }
}

/// Routing outcome of a flow, or of the latest destination of a UDP session.
#[derive(Clone, Debug)]
pub(crate) struct RouteInfo {
    pub summary: RouteSummary,
    /// Routing tags from the rule's target down to the dialing member.
    pub chain: Vec<Tag>,
    /// The choices taken while resolving `chain`.
    pub selectors: Chosen,
    /// Table and facts that reproduce the decision for explanations.
    pub explain: Option<(DecidedBy, Facts)>,
    /// The DNS lookup a `resolve` rule made, for explanations.
    pub resolution: Option<Resolved>,
}

/// A routing resolution: what it returned and which DNS servers answered.
#[derive(Clone, Debug, serde::Serialize)]
pub(crate) struct Resolved {
    pub network_only: bool,
    /// Resolved name.
    pub name: String,
    /// Addresses, absence of records, or the failure category.
    pub result: rivulet_route::Resolution,
    /// Servers that answered, one per address family at most.
    pub servers: Vec<Tag>,
    /// Duration in milliseconds.
    pub elapsed_ms: u64,
    #[serde(skip)]
    pub elapsed: std::time::Duration,
}

pub(crate) fn protocol_observation(facts: &Facts) -> Option<ProtocolObservation> {
    facts.protocol_sniff.as_ref().map(|s| ProtocolObservation {
        protocol: s.protocol.map(|p| p.as_str().to_owned()),
        elapsed_ms: s.elapsed_ms,
    })
}

/// Byte counters a relay updates as payload moves.
#[derive(Debug, Default)]
pub(crate) struct Traffic {
    pub up: AtomicU64,
    pub down: AtomicU64,
}
impl Traffic {
    pub fn load(&self) -> TrafficBytes {
        TrafficBytes {
            uploaded_bytes: self.up.load(Ordering::Relaxed),
            downloaded_bytes: self.down.load(Ordering::Relaxed),
        }
    }
}

/// `now - before`, per direction. Counters only grow, but a wrapped or
/// reset counter must not produce a huge delta.
pub(crate) fn delta(now: TrafficBytes, before: TrafficBytes) -> TrafficBytes {
    TrafficBytes {
        uploaded_bytes: now.uploaded_bytes.saturating_sub(before.uploaded_bytes),
        downloaded_bytes: now.downloaded_bytes.saturating_sub(before.downloaded_bytes),
    }
}

/// Fixed when the outbound is chosen, even if the same name is later reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TrafficRole {
    /// The system's network; the kernel resolves host names.
    Direct,
    /// An endpoint (WireGuard, Tailscale) reaching peers by IP; the kernel
    /// resolves host names.
    Mesh,
    /// A proxy node, which receives host names and resolves them itself.
    Proxy,
}

impl Instance {
    pub(crate) fn traffic_role(&self) -> TrafficRole {
        match self.role {
            Role::Endpoint(_) => TrafficRole::Mesh,
            _ if self.protocol == "direct" => TrafficRole::Direct,
            _ => TrafficRole::Proxy,
        }
    }
}

/// The part of a datagram session's traffic that went through one
/// outbound: to the destinations routed there.
#[derive(Debug)]
pub(crate) struct Leg {
    pub outbound: Tag,
    pub role: TrafficRole,
    pub traffic: Arc<Traffic>,
    /// Counters when the sampler last took this leg's traffic into account.
    pub sampled: TrafficBytes,
}

/// Sampling state of a flow, guarded together so a sampler tick and the
/// flow's end each account every byte exactly once.
#[derive(Debug, Default)]
pub(crate) struct Meter {
    /// Flow counters when last accounted.
    pub sampled: TrafficBytes,
    pulses: activity::Pulses,
    /// Speed over the last sampling interval, in bytes per second.
    pub rate: TrafficBytes,
    /// The outbound all of the flow's traffic goes through (a stream
    /// flow's dialing outbound); kept here rather than as a leg so a stream
    /// flow allocates nothing for it.
    pub outbound: Option<(Tag, TrafficRole)>,
    /// A datagram session's traffic per outbound.
    pub legs: Vec<Leg>,
    /// Bulk runs and stalls, followed interval by interval.
    pub transfer: crate::transfer::Tracker,
    /// Traffic over time, from five seconds after the flow started.
    curve: Option<Box<detail::Curve>>,
}

/// Why the traffic of a flow is taken.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Sampling {
    /// A sampling interval of `elapsed_ms` ended at `at`.
    Tick {
        elapsed_ms: u64,
        at: tokio::time::Instant,
    },
    /// The flow ended at `at`.
    End { at: tokio::time::Instant },
}

/// What a sampler tick or the flow's end takes from a flow.
#[derive(Debug, Default)]
pub(crate) struct Taken {
    pub total: TrafficBytes,
    pub outbounds: Vec<(Tag, TrafficRole, TrafficBytes)>,
}

/// The current route already names its tags and selector choices. Keep
/// separate sets only for paths replaced on a retry or by another UDP peer.
#[derive(Debug)]
struct Routes {
    current: RouteInfo,
    earlier_tags: BTreeSet<Tag>,
    earlier_choices: BTreeSet<(Tag, Tag)>,
}

impl Routes {
    fn replace(&mut self, next: RouteInfo) {
        let previous = std::mem::replace(&mut self.current, next);
        if previous.chain != self.current.chain {
            self.earlier_tags.extend(previous.chain);
        }
        if previous.selectors != self.current.selectors {
            self.earlier_choices.extend(previous.selectors);
        }
    }

    fn tags(&self) -> impl Iterator<Item = &Tag> {
        self.current.chain.iter().chain(&self.earlier_tags)
    }

    fn choices(&self) -> impl Iterator<Item = &(Tag, Tag)> {
        self.current.selectors.iter().chain(&self.earlier_choices)
    }
}

/// A stream uses the resolved leaf and its dependencies. Keeping a group
/// as well would pin all its other members until the stream ends.
#[derive(Debug)]
enum FlowInstance {
    Held(Arc<Instance>),
    StreamGroup(u64),
}

impl FlowInstance {
    fn id(&self) -> u64 {
        match self {
            Self::Held(instance) => instance.id,
            Self::StreamGroup(id) => *id,
        }
    }

    fn held(&self) -> Option<&Arc<Instance>> {
        match self {
            Self::Held(instance) => Some(instance),
            Self::StreamGroup(_) => None,
        }
    }
}

/// One tracked flow.
#[derive(Debug)]
pub(crate) struct FlowEntry {
    pub id: u64,
    pub generation: u64,
    pub inbound: Tag,
    pub source: SocketAddr,
    pub destination: String,
    pub network: Network,
    /// When the flow was admitted (Unix milliseconds).
    pub started_ms: u64,
    pub cancel: CancellationToken,
    /// The host name shown for the flow, known at admission or learned
    /// later from its first data.
    domain: OnceLock<KnownDomain>,
    /// The identifier of the network the device was on at admission.
    network_id: OnceLock<Arc<String>>,
    /// A name was learned after `flow_opened` and the next `traffic` event
    /// has not carried it yet.
    domain_unannounced: AtomicBool,
    /// The process that owns the flow's socket, from routing or from the
    /// batch attribution afterwards.
    process: OnceLock<Arc<ProcessIdentity>>,
    /// The owner was learned after `flow_opened` and the next `traffic`
    /// event has not carried it yet.
    owner_unannounced: AtomicBool,
    /// Payload moved in either direction, updated by the relay.
    pub traffic: Traffic,
    /// Monotonic activity of a relaying TCP flow or a waiting UDP session.
    pub activity: crate::relay::Activity,
    /// Wall clock origin of the relay activity clock.
    observed_ms: u64,
    /// A UDP peer differed from the session target. Its totals cannot
    /// establish activity or icon evidence for the initial host.
    pub multi_peer: AtomicBool,
    /// When each direction last moved payload, on `activity`'s clock.
    pub moves: crate::transfer::Moves,
    /// The path the flow's connection runs over.
    pub path: crate::transfer::path::PathSlot,
    meter: Mutex<Meter>,
    state: Mutex<FlowState>,
    /// Why the engine cancelled the flow; the first request wins. Unset when
    /// only the engine's root token fired, which means shutdown.
    cancelled_for: OnceLock<FlowEndReason>,
    route: Mutex<Routes>,
    /// Instances the flow has used, including earlier routes.
    instances: Mutex<Vec<FlowInstance>>,
    #[cfg(test)]
    instance_reads: AtomicU64,
    /// What the flow's outbound sockets were bound to, if to anything.
    egress: Mutex<Option<Arc<crate::network::Binding>>>,
    /// When the flow reached each point of its setup.
    pub timing: crate::timing::Timing,
    /// Where an application flow came from.
    locality: origin::Locality,
    /// The tailnet peer the flow's address belongs to, if any.
    peer: Option<rivulet_core::component::TailnetNode>,
    /// A kernel request made for a latency test or a diagnosis.
    probe: bool,
    /// What outbounds, the relay and DNS reported about the flow.
    detail: Mutex<detail::Detail>,
}
impl rivulet_core::flow::TimingObserver for FlowEntry {
    fn reached(&self, milestone: rivulet_core::flow::Milestone) {
        self.timing.milestone(milestone);
    }
    fn reused(&self, rtt: Option<std::time::Duration>) {
        self.timing.reused(rtt);
    }
    fn node_rtt(&self, rtt: std::time::Duration) {
        self.timing.node_rtt(rtt);
    }
    fn destination_address(&self, address: std::net::IpAddr) {
        self.timing.destination_address(address);
    }
    fn path(&self, source: Arc<dyn rivulet_core::path::PathSource>, shared: bool) {
        if let Some(remote) = source.remote() {
            self.detail.lock().unwrap().remote = Some(remote);
        }
        self.path.set(source, shared, self.timing.path_rtt());
    }
    fn session(&self, session: rivulet_core::flow::SessionFacts) {
        let mut detail = self.detail.lock().unwrap();
        if let Some(remote) = session.remote {
            detail.remote = Some(remote);
        }
        detail.session = Some(session);
    }
    fn remote(&self, address: SocketAddr) {
        self.detail.lock().unwrap().remote = Some(address);
    }
    fn looked_up(&self, lookup: rivulet_core::flow::LookupFacts) {
        self.detail.lock().unwrap().looked_up(lookup);
    }
}
impl rivulet_core::flow::DialObserver for FlowEntry {
    fn server_address(&self, kind: rivulet_core::component::ComponentKind, tag: &Tag, field: &str) {
        let key = crate::facts::resolver_key(
            &rivulet_config::ComponentId {
                kind,
                tag: tag.clone(),
            },
            field,
        );
        let route = &mut self.route.lock().unwrap().current;
        if !route.summary.fact_keys.contains(&key) {
            route.summary.fact_keys.push(key);
        }
    }
}
impl FlowEntry {
    pub(crate) fn observe_dials(
        self: &Arc<Self>,
        ctx: &mut rivulet_core::flow::FlowContext,
        timeline: &Arc<crate::timeline::Timeline>,
    ) {
        let session_observer = Arc::downgrade(timeline);
        ctx.session_observer = Some(session_observer);
        let observer: Arc<dyn rivulet_core::flow::DialObserver> = self.clone();
        ctx.dial_observer = Some(Arc::downgrade(&observer));
        let timing: Arc<dyn rivulet_core::flow::TimingObserver> = self.clone();
        ctx.timing = Some(Arc::downgrade(&timing));
    }
    /// A retry replaces both the timing and the session of the last attempt.
    pub fn dial_stream(&self, direct: bool, route_dns: Option<std::time::Duration>) {
        if self.timing.reached(crate::timing::Mark::FirstDial) {
            let mut detail = self.detail.lock().unwrap();
            detail.session = None;
            detail.remote = None;
        }
        self.timing.dial_stream(direct, route_dns);
    }
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: u64,
        generation: u64,
        inbound: Tag,
        source: SocketAddr,
        destination: String,
        network: Network,
        cancel: CancellationToken,
        route: RouteInfo,
        state: FlowState,
    ) -> Self {
        let observed_ms = crate::layers::now_ms();
        let entry = Self {
            id,
            generation,
            inbound,
            source,
            destination,
            network,
            started_ms: observed_ms,
            observed_ms,
            multi_peer: AtomicBool::new(false),
            cancel,
            domain: OnceLock::new(),
            network_id: OnceLock::new(),
            domain_unannounced: AtomicBool::new(false),
            process: OnceLock::new(),
            owner_unannounced: AtomicBool::new(false),
            traffic: Traffic::default(),
            activity: crate::relay::Activity::new(),
            moves: crate::transfer::Moves::default(),
            path: Default::default(),
            meter: Mutex::default(),
            state: Mutex::new(state),
            cancelled_for: OnceLock::new(),
            route: Mutex::new(Routes {
                current: route,
                earlier_tags: BTreeSet::new(),
                earlier_choices: BTreeSet::new(),
            }),
            instances: Mutex::default(),
            #[cfg(test)]
            instance_reads: AtomicU64::new(0),
            egress: Mutex::default(),
            timing: crate::timing::Timing::new(std::time::Instant::now()),
            locality: origin::Locality::of(false, source.ip(), true, |_| false),
            peer: None,
            probe: false,
            detail: Mutex::default(),
        };
        entry.note_process(&entry.route.lock().unwrap().current);
        entry
    }
    /// Sets when the flow was admitted, from its context.
    pub fn admitted(mut self, ctx: &rivulet_core::flow::FlowContext, now: u64) -> Self {
        self.observed_ms = now;
        self.started_ms = admitted_ms(ctx, now);
        self.timing = crate::timing::Timing::new(ctx.created);
        self.probe = ctx.latency_probe;
        self
    }
    /// Sets where the flow came from and the tailnet peer its address
    /// belongs to.
    pub fn with_ends(mut self, (locality, peer, fakeip): crate::flows::Ends) -> Self {
        self.locality = locality;
        self.peer = peer;
        self.detail.get_mut().unwrap().fakeip = fakeip;
        self
    }
    /// Marks a kernel request made for a latency test or a diagnosis.
    pub fn probing(mut self, probe: bool) -> Self {
        self.probe = probe;
        self
    }
    /// Who started the flow; changes once its process is found.
    pub fn origin(&self) -> FlowOrigin {
        origin::origin(
            self.route.lock().unwrap().current.summary.kernel.as_deref(),
            self.probe,
            self.process.get().map(|p| &**p),
            &self.source,
            self.locality,
        )
    }
    /// Where the flow goes; changes once a host name is learned.
    pub fn target(&self) -> FlowTarget {
        origin::target(
            self.domain().map(|(name, _)| name.as_str()),
            &self.destination,
            self.peer.as_ref(),
        )
    }
    /// Sets the host name known when the flow is tracked.
    pub fn with_domain(self, domain: Option<KnownDomain>) -> Self {
        if let Some(domain) = domain {
            let _ = self.domain.set(domain);
        }
        self
    }
    /// The host name shown for the flow, if known.
    pub fn domain(&self) -> Option<&KnownDomain> {
        self.domain.get()
    }
    /// The identifier of the network the flow was admitted on.
    pub fn network_id(&self) -> Option<String> {
        self.network_id.get().map(|id| id.to_string())
    }
    /// [`FlowEntry::network_id`] without a copy.
    pub fn network_arc(&self) -> Option<&Arc<String>> {
        self.network_id.get()
    }
    /// Announce a newly learned name on the next traffic event.
    pub fn learn_domain(&self, name: DomainName, source: DomainSource) {
        if self.domain.set((name, source)).is_ok() {
            self.domain_unannounced.store(true, Ordering::Relaxed);
        }
    }
    /// The host name learned since the last call, if not announced yet.
    pub fn take_unannounced_domain(&self) -> Option<&KnownDomain> {
        if self.domain_unannounced.swap(false, Ordering::Relaxed) {
            self.domain.get()
        } else {
            None
        }
    }
    /// The record of the flow after it ended: `moved` in total, `end` why.
    pub fn closed(&self, moved: TrafficBytes, end: FlowEndInfo) -> RecentFlow {
        let mut flow = self.to_wire();
        flow.uploaded_bytes = moved.uploaded_bytes;
        flow.downloaded_bytes = moved.downloaded_bytes;
        (flow.upload_rate, flow.download_rate) = (0, 0);
        flow.state = FlowState::Closed;
        flow.detail = self.detail(Some(end.reason));
        // Completion::record timestamps the record and its aggregate together.
        flow.end = Some(end);
        let routes = self.route.lock().unwrap();
        let mut tags: Vec<_> = routes.tags().map(ToString::to_string).collect();
        tags.sort_unstable();
        tags.dedup();
        RecentFlow {
            facts: routes.current.explain.as_ref().map(|(_, f)| f.clone()),
            flow,
            tags,
        }
    }
    /// Track every instance for reload policies. Datagram sessions can
    /// still select other members when routing another destination.
    pub fn retain_instances(&self, instances: &[Arc<Instance>]) {
        let mut held = self.instances.lock().unwrap();
        if held.is_empty() && self.network == Network::Tcp {
            held.reserve_exact(instances.len());
        }
        for i in instances {
            if held.iter().any(|h| h.id() == i.id) {
                continue;
            }
            held.push(
                if self.network == Network::Tcp
                    && matches!(i.role, Role::Selector(_) | Role::AutoGroup(_))
                {
                    FlowInstance::StreamGroup(i.id)
                } else {
                    FlowInstance::Held(i.clone())
                },
            );
        }
    }
    /// Records what the flow's outbound sockets are bound to: at its start,
    /// and again once it is connected, since a dial starts over when the
    /// network changes.
    pub fn set_egress(&self, binding: Option<Arc<crate::network::Binding>>) {
        *self.egress.lock().unwrap() = binding;
    }
    /// What the flow's outbound sockets are bound to, if to anything.
    pub fn egress(&self) -> Option<Arc<crate::network::Binding>> {
        self.egress.lock().unwrap().clone()
    }
    /// Whether the flow goes through an endpoint, which moves to another
    /// network with its flows.
    pub fn roams(&self) -> bool {
        let instances = self.instances();
        instances
            .iter()
            .filter_map(FlowInstance::held)
            .any(|i| matches!(i.role, Role::Endpoint(_)))
    }
    /// Counts all of the flow's traffic toward `outbound` (a stream flow's
    /// dialing outbound).
    pub fn attribute(&self, outbound: &Tag, role: TrafficRole) {
        self.meter.lock().unwrap().outbound = Some((outbound.clone(), role));
    }
    /// Counters for the part of the flow's traffic that goes through
    /// `outbound`, for a datagram session that routes per destination. The
    /// caller adds to them besides [`FlowEntry::traffic`].
    pub fn leg(&self, outbound: &Tag, role: TrafficRole) -> Arc<Traffic> {
        let mut meter = self.meter.lock().unwrap();
        if let Some(leg) = meter
            .legs
            .iter()
            .find(|l| &l.outbound == outbound && l.role == role)
        {
            return leg.traffic.clone();
        }
        let traffic = Arc::new(Traffic::default());
        meter.legs.push(Leg {
            role,
            outbound: outbound.clone(),
            traffic: traffic.clone(),
            sampled: TrafficBytes::default(),
        });
        traffic
    }
    /// The outbounds the flow's traffic goes through.
    pub fn outbounds(&self) -> Vec<Tag> {
        let meter = self.meter.lock().unwrap();
        meter
            .outbound
            .iter()
            .map(|(tag, _)| tag)
            .chain(meter.legs.iter().map(|l| &l.outbound))
            .cloned()
            .collect()
    }
    /// Takes the traffic not accounted yet and marks it accounted. At the
    /// end of a sampling interval, also sets the flow's speed over it;
    /// either way, follows its transfer.
    pub fn take(&self, sampling: Sampling) -> Taken {
        self.sample(true, Some(sampling))
    }
    /// The traffic not accounted yet, leaving it unaccounted.
    pub fn peek(&self) -> Taken {
        self.sample(false, None)
    }
    fn sample(&self, take: bool, sampling: Option<Sampling>) -> Taken {
        let mut meter = self.meter.lock().unwrap();
        let now = self.traffic.load();
        let total = delta(now, meter.sampled);
        let mut outbounds = Vec::new();
        if let Some((outbound, role)) = &meter.outbound
            && !total.is_zero()
        {
            outbounds.push((outbound.clone(), *role, total));
        }
        for leg in &mut meter.legs {
            let current = leg.traffic.load();
            let moved = delta(current, leg.sampled);
            if !moved.is_zero() {
                outbounds.push((leg.outbound.clone(), leg.role, moved));
            }
            if take {
                leg.sampled = current;
            }
        }
        if take {
            meter.pulses.observe(total);
            meter.sampled = now;
        }
        if let Some(Sampling::Tick { elapsed_ms: ms, .. }) = sampling {
            let per_second = |n: u64| (u128::from(n) * 1000 / u128::from(ms.max(1))) as u64;
            meter.rate = TrafficBytes {
                uploaded_bytes: per_second(total.uploaded_bytes),
                downloaded_bytes: per_second(total.downloaded_bytes),
            };
        }
        let bytes = [total.uploaded_bytes, total.downloaded_bytes];
        if take && let Some(Sampling::Tick { at, .. } | Sampling::End { at }) = sampling {
            let at_ms = self.activity.ms(at);
            if at_ms > detail::CURVE_AFTER_MS {
                meter.curve.get_or_insert_default().add(at_ms, bytes);
            }
        }
        let rtt = || self.path.rtt().or_else(|| self.timing.path_rtt());
        match sampling {
            Some(Sampling::Tick { elapsed_ms, at }) => meter.transfer.tick(
                &self.moves,
                crate::transfer::Tick {
                    bytes,
                    elapsed_ms: Some(elapsed_ms),
                    at: self.activity.ms(at) as u32,
                },
                rtt,
            ),
            Some(Sampling::End { at }) => {
                self.path.finish();
                meter.transfer.finish(
                    &self.moves,
                    bytes,
                    self.activity.ms(at) as u32,
                    self.timing.failed_in_transfer(),
                    rtt,
                )
            }
            None => {}
        }
        Taken { total, outbounds }
    }
    /// Speed over the last sampling interval.
    pub fn rate(&self) -> TrafficBytes {
        self.meter.lock().unwrap().rate
    }
    /// What the flow's transfer did so far, for its wire records.
    pub fn transfer(&self) -> Option<Box<rivulet_control::types::FlowTransfer>> {
        let path = self.path.to_wire();
        self.meter.lock().unwrap().transfer.to_wire(path)
    }
    /// Cancels the flow, recording `reason` unless another was recorded first.
    pub fn close(&self, reason: FlowEndReason) {
        let _ = self.cancelled_for.set(reason);
        self.cancel.cancel();
    }
    /// Closes this flow only if it still has the activity seen at selection
    /// and another cancellation did not take precedence.
    pub fn reclaim(&self, last: tokio::time::Instant) -> bool {
        if !self.activity.claim(last) || self.cancelled_for.set(FlowEndReason::IdleTimeout).is_err()
        {
            return false;
        }
        self.cancel.cancel();
        true
    }
    /// Why the flow was cancelled, if it was.
    pub fn cancel_reason(&self) -> FlowEndReason {
        self.cancelled_for
            .get()
            .copied()
            .unwrap_or(FlowEndReason::Shutdown)
    }
    pub fn state(&self) -> FlowState {
        *self.state.lock().unwrap()
    }
    pub fn set_state(&self, state: FlowState) {
        *self.state.lock().unwrap() = state;
    }
    pub fn set_route(&self, route: RouteInfo) {
        self.note_process(&route);
        self.route.lock().unwrap().replace(route);
    }
    fn note_process(&self, route: &RouteInfo) {
        if self.process.get().is_none()
            && let Some(identity) = route
                .explain
                .as_ref()
                .and_then(|(_, facts)| process_identity(facts))
        {
            let _ = self.process.set(Arc::new(identity.clone()));
        }
    }
    /// The owner routing or the batch attribution found, if any yet.
    pub fn owner(&self) -> Option<Arc<ProcessIdentity>> {
        self.process.get().cloned()
    }
    /// Keeps the owner found by the batch attribution, unless routing found
    /// it first; the next `traffic` event carries it.
    pub fn note_owner(&self, identity: Arc<ProcessIdentity>) {
        if self.process.set(identity).is_ok() {
            self.owner_unannounced.store(true, Ordering::Relaxed);
        }
    }
    /// Whether the owner was learned since the last `traffic` event.
    pub fn take_unannounced_owner(&self) -> bool {
        self.owner_unannounced.swap(false, Ordering::Relaxed)
    }
    /// The first data the client sent through the daemon: what it says
    /// about the connection, and the timing mark.
    pub fn first_upload(&self, data: &[u8]) {
        self.timing.first_upload(data, false);
        if let Some(handshake) = crate::sniff::handshake(data) {
            self.note_handshake(handshake);
        }
    }
    /// `data` moved in `dir` ahead of the relay, which notes what it moves
    /// itself. The flow is still setting up: it is not idle from now on.
    pub fn moved_ahead(&self, dir: Dir, data: &[u8]) {
        if dir == Dir::Up {
            self.timing.first_upload(data, false);
        }
        let at = self.activity.ms(tokio::time::Instant::now()) as u32;
        self.moves.moved(dir, at);
        self.moves.turns.moved(dir, at, data.len() as u64);
    }
    /// What the client's first data said; the first report counts.
    pub fn note_handshake(&self, handshake: rivulet_control::types::FlowHandshake) {
        self.detail
            .lock()
            .unwrap()
            .handshake
            .get_or_insert_with(|| Box::new(handshake));
    }
    /// One side dropped the flow after its answer ([`Failure::hung_up`]).
    pub fn hung_up(&self, how: crate::relay::Failure) {
        self.activity.ended(!how.remote());
        self.detail.lock().unwrap().dropped = Some(how);
    }
    /// What the kernel saw of the flow; `ended` is why it ended, for a
    /// closed one.
    pub fn detail(&self, ended: Option<FlowEndReason>) -> Option<Box<FlowDetail>> {
        let process = self.process.get();
        let rate = self
            .meter
            .lock()
            .unwrap()
            .curve
            .as_ref()
            .and_then(|c| c.to_wire(self.observed_ms));
        let d = self.detail.lock().unwrap();
        let wire = FlowDetail {
            remote: d.remote.map(|r| r.to_string()),
            pid: process.and_then(|p| p.pid),
            uid: process.and_then(|p| p.uid),
            process_path: process.and_then(|p| p.path.clone()),
            handshake: d.handshake.as_deref().cloned(),
            session: d.session(),
            closed_by: ended.and_then(|reason| {
                detail::closed_by(reason, self.network, self.activity.client_ended_first())
            }),
            dropped: d.dropped.map(crate::relay::Failure::describe),
            dropped_reason: d.dropped.map(crate::relay::Failure::reason),
            rate,
            dns: d.dns(),
        };
        (wire != FlowDetail::default()).then(|| Box::new(wire))
    }
    pub fn process_name(&self) -> Option<String> {
        self.process.get()?.display_name().map(str::to_owned)
    }
    /// The application the flow came from (see [`ProcessIdentity::app`]).
    pub fn app(&self) -> Option<String> {
        self.process.get()?.app().map(str::to_owned)
    }
    /// The application by any number, for telling a few apart; zero when
    /// unknown.
    pub fn app_number(&self) -> u32 {
        let process = self.process.get();
        process
            .and_then(|p| p.app().or_else(|| p.display_name()))
            .map_or(0, crate::insight::number)
    }
    /// The way it was routed: the group members chosen and the instance
    /// that carries it; none before it was.
    pub fn way(&self) -> Option<(Chosen, Arc<Instance>)> {
        let (leaf, selectors) = {
            let route = &self.route.lock().unwrap().current;
            (route.chain.last()?.clone(), route.selectors.clone())
        };
        let instances = self.instances();
        // The latest of a name: a retry may have been routed anew.
        let leaf = instances
            .iter()
            .rev()
            .filter_map(FlowInstance::held)
            .find(|i| i.component.tag == leaf)?;
        Some((selectors, leaf.clone()))
    }
    /// It goes to the local network: how that does says nothing of what is
    /// beyond it. For one that connects by itself.
    pub fn stays_near(&self) -> bool {
        let near = |ip: std::net::IpAddr| origin::local_network(ip);
        self.destination
            .parse::<SocketAddr>()
            .is_ok_and(|to| near(to.ip()))
            || self
                .detail
                .lock()
                .unwrap()
                .remote
                .is_some_and(|to| near(to.ip()))
    }
    pub fn protocol_observation(&self) -> Option<ProtocolObservation> {
        self.route
            .lock()
            .unwrap()
            .current
            .explain
            .as_ref()
            .and_then(|(_, f)| protocol_observation(f))
    }
    pub fn route(&self) -> RouteInfo {
        self.route.lock().unwrap().current.clone()
    }
    /// The kernel made it itself.
    pub fn by_kernel(&self) -> bool {
        self.route.lock().unwrap().current.summary.kernel.is_some()
    }
    fn instances(&self) -> std::sync::MutexGuard<'_, Vec<FlowInstance>> {
        #[cfg(test)]
        self.instance_reads.fetch_add(1, Ordering::Relaxed);
        self.instances.lock().unwrap()
    }
    pub fn uses_instance(&self, id: u64) -> bool {
        self.instances().iter().any(|instance| instance.id() == id)
    }
    pub fn uses_any(&self, ids: &BTreeSet<u64>) -> bool {
        self.instances().iter().any(|i| ids.contains(&i.id()))
    }
    /// Whether the flow went through `group` on a member other than `current`.
    pub fn uses_other_member(&self, group: &Tag, current: &Tag) -> bool {
        self.route
            .lock()
            .unwrap()
            .choices()
            .any(|(g, m)| g == group && m != current)
    }
    pub fn uses_member(&self, group: &Tag, member: &Tag) -> bool {
        self.route
            .lock()
            .unwrap()
            .choices()
            .any(|(g, m)| g == group && m == member)
    }
    fn matches(&self, filter: &FlowFilter) -> bool {
        filter.id.is_none_or(|id| id == self.id)
            && filter.session.is_none_or(|key| {
                self.detail
                    .lock()
                    .unwrap()
                    .session
                    .is_some_and(|s| s.id == key.id && s.established_ms == key.established_ms)
            })
            && filter
                .inbound
                .as_ref()
                .is_none_or(|t| t == self.inbound.as_str())
            && filter.network.is_none_or(|n| n == self.network)
            && filter
                .network_id
                .as_ref()
                .is_none_or(|id| self.network_arc().is_some_and(|n| **n == *id))
            && filter
                .outbound
                .as_ref()
                .is_none_or(|t| self.route.lock().unwrap().tags().any(|o| o.as_str() == t))
            && filter
                .app
                .as_ref()
                .is_none_or(|a| self.process.get().and_then(|p| p.app()) == Some(a.as_str()))
            && filter.service.as_deref().is_none_or(|expected| {
                address_match(expected, &self.destination).unwrap_or_else(|| {
                    self.domain()
                        .and_then(registrable)
                        .is_some_and(|domain| crate::sites::matches(domain, expected))
                })
            })
            && (filter.transfer_issue != Some(true)
                || self.meter.lock().unwrap().transfer.has_issue())
            && (filter.origin_kind.is_none()
                && filter.origin_key.is_none()
                && filter.target_key.is_none()
                || ends_match(Some(&self.origin()), Some(&self.target()), filter))
    }
    pub fn to_wire(&self) -> Flow {
        let (bytes, rate, transfer) = (self.traffic.load(), self.rate(), self.transfer());
        let (origin, target) = (self.origin(), self.target());
        let route = &self.route.lock().unwrap().current;
        Flow {
            process: self.process_name(),
            app: self.app(),
            origin: Some(origin),
            target: Some(target),
            sniff: route
                .explain
                .as_ref()
                .and_then(|(_, f)| protocol_observation(f)),
            uploaded_bytes: bytes.uploaded_bytes,
            downloaded_bytes: bytes.downloaded_bytes,
            upload_rate: rate.uploaded_bytes,
            download_rate: rate.downloaded_bytes,
            id: self.id,
            generation: self.generation,
            inbound: self.inbound.to_string(),
            source: self.source.to_string(),
            destination: self.destination.clone(),
            destination_family: None,
            domain: self.domain().map(|(name, _)| name.as_str().to_owned()),
            registrable_domain: self.domain().and_then(registrable).map(str::to_owned),
            service: None,
            network_id: self.network_id(),
            domain_source: self.domain().map(|(_, source)| *source),
            network: self.network,
            route: route.summary.clone(),
            state: self.state(),
            started_ms: self.started_ms,
            ended_ms: None,
            end: None,
            rejection: None,
            timing: self.timing.stages(),
            transfer,
            detail: self.detail(None),
        }
    }
}

/// Where an application flow came from, the tailnet peer its address
/// belongs to, and the application's query that got its FakeIP address.
pub(crate) type Ends = (
    origin::Locality,
    Option<rivulet_core::component::TailnetNode>,
    Option<rivulet_control::types::FakeIpQuery>,
);

/// Whether a flow's origin and target match the filter's.
fn ends_match(
    origin: Option<&FlowOrigin>,
    target: Option<&FlowTarget>,
    filter: &FlowFilter,
) -> bool {
    filter
        .origin_kind
        .is_none_or(|kind| origin.is_some_and(|o| o.kind == kind))
        && filter
            .origin_key
            .as_ref()
            .is_none_or(|key| origin.is_some_and(|o| &o.key == key))
        && filter
            .target_key
            .as_ref()
            .is_none_or(|key| target.is_some_and(|t| &t.key == key))
}

/// Whether a record's origin is the kernel itself; for a record of an
/// older kernel without an origin, whether it was a kernel request.
pub(crate) fn is_rivulet(flow: &Flow) -> bool {
    match &flow.origin {
        Some(origin) => origin.kind == FlowOriginKind::Rivulet,
        None => flow.route.kernel.is_some(),
    }
}

/// The process routing found for this flow.
pub(crate) fn process_identity(facts: &Facts) -> Option<&ProcessIdentity> {
    facts.process.as_ref()?.result.as_ref().ok()
}

/// Display name recorded by routing for this flow.
pub(crate) fn process_name(facts: &Facts) -> Option<String> {
    process_identity(facts)?.display_name().map(str::to_owned)
}

/// The application routing found for this flow.
pub(crate) fn process_app(facts: &Facts) -> Option<String> {
    process_identity(facts)?.app().map(str::to_owned)
}

/// When the flow of `ctx` was admitted (Unix milliseconds).
pub(crate) fn admitted_ms(ctx: &rivulet_core::flow::FlowContext, now: u64) -> u64 {
    now.saturating_sub(ctx.created.elapsed().as_millis() as u64)
}

/// A closed or rejected flow, with the routing tags it used for filtering.
#[derive(Clone, Debug)]
pub(crate) struct RecentFlow {
    pub flow: Flow,
    pub tags: Vec<String>,
    /// What routing knew about the flow, for `route.preview`; none for a
    /// flow refused before routing.
    pub facts: Option<Facts>,
}
impl RecentFlow {
    fn matches(&self, filter: &FlowFilter) -> bool {
        matches(&self.flow, &self.tags, filter)
    }
}

/// Literal destinations have no registrable domain. Compare the original
/// address, not a node's address, a site's resolved IP or a LAN group key.
fn address_match(expected: &str, destination: &str) -> Option<bool> {
    let ip = expected.parse::<std::net::IpAddr>().ok()?;
    Some(
        destination
            .parse::<SocketAddr>()
            .is_ok_and(|to| to.ip().to_canonical() == ip.to_canonical()),
    )
}

/// Whether a closed or rejected flow, which used the routing `tags`,
/// matches `filter`.
pub(crate) fn matches(flow: &Flow, tags: &[String], filter: &FlowFilter) -> bool {
    filter.id.is_none_or(|id| id == flow.id)
        && filter.session.is_none_or(|key| {
            flow.detail
                .as_ref()
                .and_then(|d| d.session.as_ref())
                .is_some_and(|s| s.id == key.id && s.established_ms == key.established_ms)
        })
        && filter.inbound.as_ref().is_none_or(|t| *t == flow.inbound)
        && filter.network.is_none_or(|n| n == flow.network)
        && filter
            .network_id
            .as_ref()
            .is_none_or(|id| flow.network_id.as_ref() == Some(id))
        && filter
            .outbound
            .as_ref()
            .is_none_or(|t| *t == flow.route.outbound || tags.iter().any(|tag| tag == t))
        && filter
            .app
            .as_ref()
            .is_none_or(|a| flow.app.as_ref() == Some(a))
        && filter.service.as_deref().is_none_or(|expected| {
            address_match(expected, &flow.destination).unwrap_or_else(|| match &flow.service {
                Some(id) => crate::insight::service_matches(id, expected),
                None => flow
                    .registrable_domain
                    .as_deref()
                    .is_some_and(|domain| crate::sites::matches(domain, expected)),
            })
        })
        && (filter.transfer_issue != Some(true)
            || flow.transfer.as_ref().is_some_and(|t| {
                [t.down.as_ref(), t.up.as_ref()]
                    .into_iter()
                    .flatten()
                    .any(|d| d.stalls != 0 || d.slowdown.is_some())
            }))
        && ends_match(flow.origin.as_ref(), flow.target.as_ref(), filter)
}

fn recent_application(f: &Flow, network: &str, start: u64, now: u64) -> bool {
    f.service.is_none()
        && f.route.kernel.is_none()
        && f.network_id.as_deref() == Some(network)
        && f.ended_ms.is_some_and(|end| (start..=now).contains(&end))
}

// Raw flows may turn over within seconds. Retain only the network and
// registrable domain needed for the report, never the full hostname.
#[derive(Debug)]
struct SeenIcon {
    domain: String,
    network: String,
    ended_ms: u64,
}

fn window_start(now: u64) -> u64 {
    use crate::insight::{SLOT_MS, WINDOW_SLOTS};
    (now - now % SLOT_MS).saturating_sub((WINDOW_SLOTS as u64 - 1) * SLOT_MS)
}

/// Kept records of one scope: the applications' and the kernel's own apart,
/// so a busy kernel cannot push the applications' out.
#[derive(Debug)]
struct Ring {
    applications: VecDeque<RecentFlow>,
    rivulet: VecDeque<RecentFlow>,
    /// Every record that ended after this (Unix milliseconds) is kept,
    /// of either kind: the start of the engine, or the end of the latest
    /// record dropped for room.
    complete_after_ms: u64,
}

impl Ring {
    fn new(now_ms: u64) -> Self {
        Self {
            applications: VecDeque::new(),
            rivulet: VecDeque::new(),
            complete_after_ms: now_ms,
        }
    }
    /// The kept records, oldest first.
    fn iter(&self) -> impl DoubleEndedIterator<Item = &RecentFlow> {
        let mut merged: Vec<&RecentFlow> = self.applications.iter().chain(&self.rivulet).collect();
        merged.sort_by_key(|r| (r.flow.ended_ms.unwrap_or(r.flow.started_ms), r.flow.id));
        merged.into_iter()
    }
}

/// The most recently closed and rejected flows, up to a capacity each, the
/// kernel's own up to a capacity of their own.
/// Closed records that keep their rate curve, unless the engine says
/// otherwise.
const DEFAULT_CURVES: usize = 200;

#[derive(Debug)]
pub(crate) struct RecentFlows {
    capacity: usize,
    rivulet_capacity: usize,
    /// Closed records that keep their rate curve at most.
    curves: usize,
    closed: Mutex<Ring>,
    rejected: Mutex<Ring>,
    icons: Mutex<Vec<SeenIcon>>,
    pub activity: activity::Index,
}
impl RecentFlows {
    pub(crate) fn estimated_bytes(&self) -> usize {
        [&self.closed, &self.rejected]
            .into_iter()
            .map(|ring| {
                let ring = ring.lock().unwrap();
                [&ring.applications, &ring.rivulet]
                    .into_iter()
                    .map(|q| {
                        q.capacity() * size_of::<RecentFlow>()
                            + q.iter()
                                .map(|r| {
                                    let flow = &r.flow;
                                    flow.source.capacity()
                                        + flow.destination.capacity()
                                        + flow.inbound.capacity()
                                        + flow.domain.as_ref().map_or(0, String::capacity)
                                        + r.tags.capacity() * size_of::<String>()
                                        + flow.detail.as_ref().map_or(0, |d| {
                                            size_of_val(&**d)
                                                + d.rate.as_ref().map_or(0, |rate| {
                                                    (rate.up.capacity() + rate.down.capacity())
                                                        * size_of::<u64>()
                                                })
                                        })
                                })
                                .sum::<usize>()
                    })
                    .sum::<usize>()
            })
            .sum()
    }

    #[cfg(test)]
    pub fn new(capacity: usize) -> Self {
        Self::with_rivulet(capacity, capacity, 0)
    }
    /// Keeps `capacity` application records and `rivulet` kernel records
    /// of each scope, from `now_ms` on. Keeps nothing with a `capacity`
    /// of zero.
    pub fn with_rivulet(capacity: usize, rivulet: usize, now_ms: u64) -> Self {
        Self {
            capacity,
            rivulet_capacity: if capacity == 0 { 0 } else { rivulet },
            curves: DEFAULT_CURVES,
            closed: Mutex::new(Ring::new(now_ms)),
            rejected: Mutex::new(Ring::new(now_ms)),
            icons: Mutex::default(),
            activity: activity::Index::default(),
        }
    }
    /// Keeps the rate curves of at most `curves` closed records.
    pub fn with_curves(mut self, curves: usize) -> Self {
        self.curves = curves;
        self
    }
    /// Decides whether a closed flow about to be kept keeps its rate curve:
    /// the records that moved the most bytes do. Drops the curve of the
    /// smallest kept record that has one when the flow takes its place,
    /// or the flow's own otherwise.
    pub fn admit_curve(&self, flow: &mut Flow) {
        let moved = |f: &Flow| f.uploaded_bytes + f.downloaded_bytes;
        let has_curve = |f: &Flow| f.detail.as_ref().is_some_and(|d| d.rate.is_some());
        if !has_curve(flow) {
            return;
        }
        let drop_curve = |f: &mut Flow| {
            if let Some(detail) = &mut f.detail {
                detail.rate = None;
            }
        };
        let mut ring = self.closed.lock().unwrap();
        let ring = &mut *ring;
        let mut with_curves = 0;
        let mut smallest: Option<&mut RecentFlow> = None;
        for record in ring.applications.iter_mut().chain(ring.rivulet.iter_mut()) {
            if has_curve(&record.flow) {
                with_curves += 1;
                if smallest
                    .as_ref()
                    .is_none_or(|s| moved(&record.flow) < moved(&s.flow))
                {
                    smallest = Some(record);
                }
            }
        }
        if with_curves < self.curves {
            return;
        }
        match smallest {
            Some(record) if moved(&record.flow) < moved(flow) => drop_curve(&mut record.flow),
            _ => drop_curve(flow),
        }
    }
    fn push(&self, list: &Mutex<Ring>, flow: RecentFlow) {
        if self.capacity == 0 {
            return;
        }
        let mut ring = list.lock().unwrap();
        let ring = &mut *ring;
        let (kept, capacity) = if is_rivulet(&flow.flow) {
            (&mut ring.rivulet, self.rivulet_capacity)
        } else {
            (&mut ring.applications, self.capacity)
        };
        if capacity == 0 {
            return;
        }
        if kept.len() >= capacity
            && let Some(dropped) = kept.pop_front()
        {
            let ended = dropped.flow.ended_ms.unwrap_or(dropped.flow.started_ms);
            ring.complete_after_ms = ring.complete_after_ms.max(ended);
        }
        kept.push_back(flow);
    }
    pub fn collecting(&self) -> bool {
        self.capacity != 0
    }
    pub fn finish(&self, entry: &FlowEntry, record: RecentFlow, now: u64) {
        if !self.collecting() {
            return;
        }
        if record.flow.registrable_domain.is_some() {
            self.activity
                .closed(entry, record.flow.timing.as_deref(), now);
        }
        if entry.multi_peer.load(Ordering::Relaxed) {
            self.push(&self.closed, record);
        } else {
            self.closed(record);
        }
    }
    pub fn closed(&self, flow: RecentFlow) {
        if self.capacity != 0 {
            self.remember_icon(&flow.flow);
        }
        self.push(&self.closed, flow);
    }
    /// A previous process can supply history, never live icon authorization.
    pub fn restored(&self, flow: RecentFlow) {
        self.push(&self.closed, flow);
    }
    fn remember_icon(&self, f: &Flow) {
        const MAX_ICONS: usize = 128;
        let (Some(network), Some(ended_ms), Some(domain)) =
            (&f.network_id, f.ended_ms, crate::icons::observed(f))
        else {
            return;
        };
        let mut icons = self.icons.lock().unwrap();
        if let Some(seen) = icons
            .iter_mut()
            .find(|i| i.domain == domain && &i.network == network)
        {
            seen.ended_ms = seen.ended_ms.max(ended_ms);
            return;
        }
        if icons.len() == MAX_ICONS {
            let oldest = icons
                .iter()
                .enumerate()
                .min_by_key(|(_, i)| i.ended_ms)
                .unwrap()
                .0;
            if icons[oldest].ended_ms > ended_ms {
                return;
            }
            icons.swap_remove(oldest);
        }
        icons.push(SeenIcon {
            domain: domain.to_owned(),
            network: network.to_owned(),
            ended_ms,
        });
    }

    pub fn rejected(&self, flow: RecentFlow) {
        self.push(&self.rejected, flow);
    }
    /// Whether a refusal of flow `id` is kept.
    pub fn refused(&self, id: u64) -> bool {
        self.rejected
            .lock()
            .unwrap()
            .applications
            .iter()
            .any(|r| r.flow.id == id)
    }
    /// Writes the owner found after the refusal into what is kept of
    /// refused flow `id`: a datagram session has a record for each
    /// destination refused. Returns whether any was still kept.
    pub fn rejected_owner(&self, id: u64, owner: &ProcessIdentity) -> bool {
        let mut ring = self.rejected.lock().unwrap();
        let mut kept = false;
        for record in ring.applications.iter_mut().filter(|r| r.flow.id == id) {
            kept = true;
            let flow = &mut record.flow;
            if flow.process.is_some() {
                continue;
            }
            flow.process = owner.display_name().map(str::to_owned);
            flow.app = owner.app().map(str::to_owned);
            if owner.app().is_some()
                && let Ok(source) = flow.source.parse::<SocketAddr>()
            {
                flow.origin = Some(origin::origin(
                    None,
                    false,
                    Some(owner),
                    &source,
                    origin::Locality::Process,
                ));
            }
            let detail = flow.detail.get_or_insert_with(Default::default);
            detail.pid = owner.pid;
            detail.uid = owner.uid;
            detail.process_path = owner.path.clone();
            if let Some(facts) = &mut record.facts {
                facts.process = Some(Arc::new(rivulet_route::ProcessObservation {
                    result: Ok(owner.clone()),
                    elapsed_ms: 0,
                }));
            }
        }
        kept
    }
    /// Keep the sampled hosts out of persistent aggregates. A busy subject
    /// cannot consume the entire budget or suppress evidence of another.
    pub(crate) fn sites(&self, report: &mut InsightServices, current: Option<&str>) {
        let Some(network) = report.network.as_deref() else {
            return;
        };
        let mut keys = HashMap::<&str, Option<usize>>::new();
        for row in &report.rows {
            if row.key.kind == InsightSubjectKind::Domain
                && let Some(name) = row.key.name.as_deref()
            {
                keys.insert(name, None);
            }
        }
        let mut icons = self.icons.lock().unwrap();
        icons.retain(|i| i.ended_ms >= report.since_ms);
        icons.sort_unstable_by_key(|i| std::cmp::Reverse(i.ended_ms));
        for seen in icons.iter().filter(|i| {
            Some(network) == current && i.network == network && i.ended_ms <= report.until_ms
        }) {
            let Some(index) = keys.get_mut(seen.domain.as_str()) else {
                continue;
            };
            *index = Some(report.sites.len());
            report.sites.push(InsightSite {
                kind: InsightSubjectKind::Domain,
                name: seen.domain.clone(),
                hosts: vec![],
                icon_domain: Some(seen.domain.clone()),
            });
        }
        drop(icons);
        let mut budget = 128;
        for r in self.closed.lock().unwrap().applications.iter().rev() {
            let f = &r.flow;
            if !recent_application(f, network, report.since_ms, report.until_ms) {
                continue;
            }
            let Some(host) = f.domain.as_deref() else {
                continue;
            };
            let Some(name) = f.registrable_domain.as_deref() else {
                continue;
            };
            let Some(index) = keys.get_mut(name) else {
                continue;
            };
            let i = *index.get_or_insert_with(|| {
                report.sites.push(InsightSite {
                    kind: InsightSubjectKind::Domain,
                    name: name.to_owned(),
                    hosts: vec![],
                    icon_domain: None,
                });
                report.sites.len() - 1
            });
            let site = &mut report.sites[i];
            if site.hosts.len() < 4 && !site.hosts.iter().any(|h| h == host) {
                site.hosts.push(host.to_owned());
                budget -= 1;
                if budget == 0 {
                    break;
                }
            }
        }
    }

    /// A history row alone never authorizes a background request.
    pub(crate) fn saw_icon_source(&self, domain: &str, network: &str, now: u64) -> bool {
        let window = window_start(now)..=now;
        self.icons
            .lock()
            .unwrap()
            .iter()
            .any(|i| i.domain == domain && i.network == network && window.contains(&i.ended_ms))
    }

    /// Every closed flow that ended after this (Unix milliseconds) is kept
    /// in memory.
    pub fn closed_complete_after_ms(&self) -> u64 {
        self.closed.lock().unwrap().complete_after_ms
    }
    pub fn explainable_flow(&self, id: u64) -> Option<Flow> {
        for list in [&self.closed, &self.rejected] {
            if let Some(record) = list.lock().unwrap().iter().rev().find(|r| {
                r.flow.id == id
                    && (r.flow.route.kernel.is_some()
                        || r.flow
                            .route
                            .selectors
                            .iter()
                            .any(|choice| choice.decision.is_some())
                        || r.flow
                            .rejection
                            .as_ref()
                            .and_then(|rejected| rejected.details.as_ref())
                            .is_some_and(|reason| {
                                matches!(
                                    reason.code,
                                    rivulet_core::reason::ReasonCode::RouteFakeipUnmapped
                                        | rivulet_core::reason::ReasonCode::GroupNoUdpMember
                                        | rivulet_core::reason::ReasonCode::ConfigMemberMissing
                                )
                            }))
            }) {
                return Some(record.flow.clone());
            }
        }
        None
    }

    /// Check coverage and select under one lock: a close between the two
    /// could otherwise evict a match. Counts need neither sorting nor copies.
    pub fn closed_page(&self, page: &FlowPage, since: u64, until: u64) -> Option<FlowList> {
        let ring = self.closed.lock().unwrap();
        if ring.complete_after_ms >= since {
            return None;
        }
        let mut total = 0;
        let mut flows = Vec::new();
        let mut see = |f: &RecentFlow| {
            if f.flow
                .ended_ms
                .is_some_and(|at| (since..until).contains(&at))
                && f.matches(&page.filter)
            {
                if total >= page.offset && flows.len() < page.limit as usize {
                    flows.push(f.flow.clone());
                }
                total += 1;
            }
        };
        if page.limit == 0 {
            ring.applications.iter().chain(&ring.rivulet).for_each(see);
        } else {
            ring.iter().rev().for_each(&mut see);
        }
        Some(FlowList {
            flows,
            total,
            trace: None,
        })
    }

    /// The kept flows of `scope` (closed or rejected) matching `filter` that
    /// were routed, newest first.
    pub fn routed(&self, scope: FlowScope, filter: &FlowFilter) -> Vec<RecentFlow> {
        let list = match scope {
            FlowScope::Closed => &self.closed,
            FlowScope::Rejected => &self.rejected,
            FlowScope::Active => return Vec::new(),
        };
        list.lock()
            .unwrap()
            .iter()
            .rev()
            .filter(|f| f.facts.is_some() && f.matches(filter))
            .cloned()
            .collect()
    }
    /// Calls `visit` with each closed flow kept that was routed, and what
    /// routing knew about it.
    pub fn visit_routed(&self, visit: &mut dyn FnMut(&Flow, &Facts)) {
        let ring = self.closed.lock().unwrap();
        ring.applications
            .iter()
            .chain(&ring.rivulet)
            .filter_map(|f| Some((&f.flow, f.facts.as_ref()?)))
            .for_each(|(flow, facts)| visit(flow, facts));
    }
    /// Calls `visit` with each kept flow of `scope` (closed or rejected).
    pub fn visit(&self, scope: FlowScope, visit: &mut dyn FnMut(&Flow)) {
        let list = match scope {
            FlowScope::Closed => &self.closed,
            FlowScope::Rejected => &self.rejected,
            FlowScope::Active => return,
        };
        let ring = list.lock().unwrap();
        ring.applications
            .iter()
            .chain(&ring.rivulet)
            .for_each(|r| visit(&r.flow));
    }
    /// The kept flows of `scope` (closed or rejected) matching `filter`,
    /// newest first.
    pub fn filtered(&self, scope: FlowScope, filter: &FlowFilter) -> Vec<Flow> {
        let list = match scope {
            FlowScope::Closed => &self.closed,
            FlowScope::Rejected => &self.rejected,
            FlowScope::Active => return Vec::new(),
        };
        list.lock()
            .unwrap()
            .iter()
            .rev()
            .filter(|f| f.matches(filter))
            .map(|f| f.flow.clone())
            .collect()
    }
}

impl RecentFlows {
    /// `flows.groups` over the `active` flows and the kept records.
    pub fn groups(
        &self,
        active: &FlowTable,
        query: &rivulet_control::types::FlowGroupsQuery,
        now_ms: u64,
    ) -> rivulet_control::types::FlowGroups {
        let mut items: Vec<groups::Item> = active
            .all()
            .iter()
            .map(|entry| {
                let (bytes, rate) = (entry.traffic.load(), entry.rate());
                groups::Item {
                    origin: entry.origin(),
                    target: entry.target(),
                    outbound: Some(entry.route().summary.outbound).filter(|o| !o.is_empty()),
                    state: entry.state(),
                    network_id: entry.network_id(),
                    started_ms: entry.started_ms,
                    ended_ms: None,
                    failed: false,
                    uploaded_bytes: bytes.uploaded_bytes,
                    downloaded_bytes: bytes.downloaded_bytes,
                    upload_rate: rate.uploaded_bytes,
                    download_rate: rate.downloaded_bytes,
                }
            })
            .collect();
        for scope in [FlowScope::Closed, FlowScope::Rejected] {
            self.visit(scope, &mut |flow| items.extend(groups::Item::of(flow)));
        }
        groups::group(items, query, now_ms)
    }
}

/// All active flows by id.
#[derive(Debug, Default)]
pub(crate) struct FlowTable {
    flows: Mutex<BTreeMap<u64, Arc<FlowEntry>>>,
    // Only allocated once the daemon starts draining.
    draining: OnceLock<tokio::sync::Notify>,
    /// The identifier of the network the device is on, given to every flow
    /// admitted.
    network: arc_swap::ArcSwapOption<String>,
}
impl FlowTable {
    pub fn insert(&self, entry: Arc<FlowEntry>) {
        self.insert_on(entry, self.network_arc());
    }
    pub fn insert_on(&self, entry: Arc<FlowEntry>, network: Option<Arc<String>>) {
        if let Some(network) = network {
            let _ = entry.network_id.set(network);
        }
        self.flows.lock().unwrap().insert(entry.id, entry);
    }
    /// [`FlowTable::network`] without a copy.
    pub fn network_arc(&self) -> Option<Arc<String>> {
        self.network.load_full()
    }
    /// The identifier of the network flows are admitted on now.
    pub fn network(&self) -> Option<String> {
        self.network.load().as_ref().map(|id| id.to_string())
    }
    /// Flows inserted from now on were admitted on `network`.
    pub fn set_network(&self, network: Option<Arc<String>>) {
        self.network.store(network);
    }
    pub fn remove(&self, id: u64) -> Option<Arc<FlowEntry>> {
        let removed = self.flows.lock().unwrap().remove(&id);
        if let Some(waiting) = self.draining.get() {
            waiting.notify_waiters();
        }
        removed
    }
    pub async fn drained(&self) {
        let draining = self.draining.get_or_init(tokio::sync::Notify::new);
        loop {
            // Register before checking the table so the last close cannot be missed.
            let closed = draining.notified();
            if !self
                .flows
                .lock()
                .unwrap()
                .values()
                .any(|flow| !flow.by_kernel())
            {
                return;
            }
            closed.await;
        }
    }
    pub fn get(&self, id: u64) -> Option<Arc<FlowEntry>> {
        self.flows.lock().unwrap().get(&id).cloned()
    }
    pub fn len(&self) -> usize {
        self.flows.lock().unwrap().len()
    }
    /// Every active flow.
    pub fn all(&self) -> Vec<Arc<FlowEntry>> {
        self.flows.lock().unwrap().values().cloned().collect()
    }
    /// All instance identities in use, including previous UDP destinations.
    pub fn active_instance_ids(&self) -> HashSet<u64> {
        let mut ids = HashSet::new();
        for flow in self.flows.lock().unwrap().values() {
            ids.extend(flow.instances().iter().map(FlowInstance::id));
        }
        ids
    }
    pub fn application_count(&self) -> usize {
        self.flows
            .lock()
            .unwrap()
            .values()
            .filter(|f| !f.by_kernel())
            .count()
    }
    /// Chooses the longest-idle eligible UDP flow, then the longest-idle TCP flow.
    pub fn oldest_idle(
        &self,
        now: tokio::time::Instant,
        udp_idle: std::time::Duration,
        tcp_idle: std::time::Duration,
    ) -> Option<(Arc<FlowEntry>, tokio::time::Instant)> {
        self.flows
            .lock()
            .unwrap()
            .values()
            .filter_map(|flow| {
                let (priority, idle) = match flow.network {
                    Network::Udp => (0, udp_idle),
                    Network::Tcp => (1, tcp_idle),
                    _ => return None,
                };
                let last = flow.activity.last()?;
                (!flow.cancel.is_cancelled() && now.saturating_duration_since(last) >= idle)
                    .then_some((priority, last, flow))
            })
            .min_by_key(|&(priority, last, _)| (priority, last))
            .map(|(_, last, flow)| (flow.clone(), last))
    }
    /// Flows in id order that satisfy `keep`.
    pub fn select(&self, mut keep: impl FnMut(&FlowEntry) -> bool) -> Vec<Arc<FlowEntry>> {
        self.flows
            .lock()
            .unwrap()
            .values()
            .filter(|e| keep(e))
            .cloned()
            .collect()
    }
    pub fn filtered(&self, filter: &FlowFilter) -> Vec<Arc<FlowEntry>> {
        self.select(|e| e.matches(filter))
    }
    /// How much each flow has received, by id.
    pub fn received(&self) -> HashMap<u64, u64> {
        let flows = self.flows.lock().unwrap();
        flows
            .iter()
            .map(|(id, f)| (*id, f.traffic.load().downloaded_bytes))
            .collect()
    }
    /// Cancels the flows satisfying `which` for `reason`; returns how many.
    pub fn cancel(&self, reason: FlowEndReason, which: impl FnMut(&FlowEntry) -> bool) -> usize {
        let flows = self.select(which);
        for f in &flows {
            f.close(reason);
        }
        flows.len()
    }
}

#[cfg(test)]
mod tests;
