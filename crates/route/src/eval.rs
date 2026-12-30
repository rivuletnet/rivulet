//! Per-flow evaluation. The immutable table never owns a resolver or sniffer.
use crate::{
    Error, Result, Table,
    compile::{Axis, Compiled, Expr, LISTED_NAMES, LISTED_RANGES, LanRule, LineRules, Row},
};
use rivulet_config::rules::{Action, Matcher, Network, NetworkType, Origin, Protocol};
use rivulet_core::{
    addr::{DomainName, Target},
    component::Claims,
    error::FlowErrorKind,
    tag::Tag,
};
use serde::{Serialize, Serializer};
use std::{collections::HashMap, fmt, net::IpAddr, sync::Arc};

/// How a domain for a numeric destination was obtained.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DomainSource {
    /// The destination is a FakeIP address allocated for this name.
    FakeIp,
    /// The DNS reverse mapping recorded this name for the destination address.
    ReverseMapping,
    /// The name was read from the flow's first payload (TLS SNI, HTTP Host or QUIC).
    Sniff,
}

/// A name the DNS reverse mapping recorded for the destination address.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Candidate {
    /// Recorded name.
    #[serde(serialize_with = "domain_str")]
    pub name: DomainName,
    /// False once the record's TTL has expired and it survives only in the grace period.
    pub reliable: bool,
}

/// Why no domain is known for a numeric destination.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UnknownReason {
    /// Neither FakeIP nor the reverse mapping knows the address.
    NoMapping,
    /// The reverse mapping holds more candidates for the address than the caller's limit.
    TooManyCandidates,
}

/// Domain knowledge for a numeric destination, gathered by the caller before evaluation.
///
/// FakeIP lookup and reverse mapping are local table lookups, so the caller performs them
/// up front; only sniffing is deferred and requested with [`Need::Domain`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DomainFact {
    /// A single trusted name.
    Exact {
        /// Known name.
        #[serde(serialize_with = "domain_str")]
        name: DomainName,
        /// Where the name came from.
        source: DomainSource,
    },
    /// Reverse-mapping candidates. The caller bounds their number and passes
    /// [`DomainFact::Unknown`] with [`UnknownReason::TooManyCandidates`] beyond the bound.
    /// Evaluation cost is linear in the number of candidates. An empty list means
    /// [`UnknownReason::NoMapping`].
    ///
    /// A rule is first evaluated with the domain conditions on which candidates disagree
    /// left unknown. When its verdict still depends on them, the whole rule is evaluated
    /// once per candidate. If every candidate gives the same outcome that outcome is
    /// used; otherwise sniffing is requested, or the rule does not match if sniffing is
    /// unavailable.
    Candidates(Vec<Candidate>),
    /// No name is known.
    Unknown(UnknownReason),
}

/// Outcome of a DNS resolution of the original domain.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Resolution {
    /// Returned addresses. An empty list is equivalent to [`Resolution::NoRecords`].
    Addresses(Vec<IpAddr>),
    /// The lookup succeeded without address records.
    NoRecords,
    /// The lookup failed. IP conditions behave as for [`Resolution::NoRecords`].
    Failed(FlowErrorKind),
}
impl Resolution {
    /// Addresses usable by IP conditions; empty unless the lookup returned records.
    pub fn ips(&self) -> &[IpAddr] {
        match self {
            Self::Addresses(ips) => ips,
            Self::NoRecords | Self::Failed(_) => &[],
        }
    }
}

/// The network the device is on, as far as the platform tells.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct CurrentNetwork {
    /// Its kind.
    pub network_type: NetworkType,
    /// The Wi-Fi name. Absent on Wi-Fi when the platform withholds it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wifi_ssid: Option<String>,
    /// The subnets whose hosts the device reaches there without a gateway.
    #[serde(skip)]
    pub on_link: Vec<ipnet::IpNet>,
}

/// Admission facts and optional observations already available to the caller.
#[derive(Debug, Clone)]
pub struct Facts {
    /// A current-network DNS observation calls for routing without destination IP rules.
    pub suspect_dns: Option<u64>,
    /// Terminal user rule from live routing, when present.
    pub matched_rule: Option<usize>,
    /// Effective setting keys consulted by the engine during the actual decision.
    pub config_fact_keys: Vec<String>,
    /// Endpoint scopes at admission, retained for historical explanations.
    pub tailnet_maps:
        Option<std::collections::BTreeMap<Tag, Arc<rivulet_core::component::TailnetMap>>>,
    /// Original destination, preserved across all observations.
    pub target: Target,
    /// Transport if known.
    pub network: Option<Network>,
    /// IP protocol number if known (6 for TCP, 17 for UDP, 1 or 58 for
    /// ICMP, the number itself for other protocols).
    pub ip_protocol: Option<u8>,
    /// Source IP address, if known.
    pub source_ip: Option<IpAddr>,
    /// Source port, if known.
    pub source_port: Option<u16>,
    /// Admitting component.
    pub inbound: Option<Tag>,
    /// Ingress authentication identity.
    pub auth_user: Option<String>,
    /// Active mode.
    pub mode: Option<String>,
    /// The network the device is on; absent while offline or not known.
    pub current_network: Option<Arc<CurrentNetwork>>,
    /// DNS record type for a DNS query.
    pub query_type: Option<u16>,
    /// DNS query source.
    pub origin: Option<Origin>,
    /// Whether the flow's first payload can be sniffed for a domain of a numeric target.
    pub can_sniff: bool,
    /// Whether the live flow can supply its first payload for protocol matching.
    pub can_sniff_protocol: bool,
    /// Application protocol observation retained from the live decision.
    pub protocol_sniff: Option<ProtocolSniff>,
    /// Whether the live flow can look up a local socket owner.
    pub can_lookup_process: bool,
    /// Why no lookup can be made, if known.
    pub process_unavailable: Option<&'static str>,
    /// Process lookup retained from a live decision.
    pub process: Option<Arc<ProcessObservation>>,
    /// Domain knowledge for a numeric target; ignored for a domain target.
    pub domain: DomainFact,
    /// Previous resolution of a domain target.
    pub resolved: Option<Resolution>,
    /// Live claims for `preferred_by` when no captured map applies.
    pub claims: Option<Arc<dyn ClaimLookup>>,
}
/// Finds the claims of the components that `preferred_by` names: outbounds
/// and endpoints for routing rules, DNS servers for DNS rules.
pub trait ClaimLookup: Send + Sync + fmt::Debug {
    /// The claims of the component with this tag, if it makes any.
    fn claims(&self, tag: &Tag) -> Option<Arc<dyn Claims>>;
}
impl Facts {
    /// Starts with the supplied target and no additional known facts.
    pub fn new(target: Target) -> Self {
        Self {
            target,
            network: None,
            ip_protocol: None,
            source_ip: None,
            source_port: None,
            inbound: None,
            auth_user: None,
            mode: None,
            current_network: None,
            query_type: None,
            origin: None,
            suspect_dns: None,
            matched_rule: None,
            can_sniff: false,
            can_sniff_protocol: false,
            protocol_sniff: None,
            can_lookup_process: false,
            config_fact_keys: Vec::new(),
            tailnet_maps: None,
            process_unavailable: None,
            process: None,
            domain: DomainFact::Unknown(UnknownReason::NoMapping),
            resolved: None,
            claims: None,
        }
    }
    fn port(&self) -> u16 {
        match &self.target {
            Target::Domain(_, p) => *p,
            Target::Socket(s) => s.port(),
        }
    }
}
/// Deferred observation requested at the first rule that depends on it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Need {
    /// Resolve the original domain, using DNS routing with origin route.
    Resolve,
    /// Sniff a domain for the original numeric destination.
    Domain,
    /// Identify the application protocol from the flow's first payload.
    Protocol,
    /// Identify the local socket owner.
    Process,
}
/// Result of inspecting the first payload for an application protocol.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ProtocolSniff {
    /// Recognized protocol, if any.
    pub protocol: Option<Protocol>,
    /// Total time spent sniffing, in milliseconds.
    pub elapsed_ms: u64,
    /// Name supplied to routing by the same observation, when applicable.
    #[serde(skip)]
    pub name: Option<DomainName>,
}
/// Identity of the application that owns a socket.
#[derive(Clone, Debug, Default, Serialize)]
pub struct ProcessIdentity {
    /// File name of the executable, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Full path of the executable, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The process ID, when known (macOS, Linux).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// The user the process runs as, when known (macOS, Linux).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uid: Option<u32>,
    /// Android package name, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    /// Identifier of the outermost macOS application bundle the executable
    /// is in, when known, so that helper processes count as their app.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bundle: Option<String>,
    /// The name macOS shows for that bundle, from its `Info.plist`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bundle_name: Option<String>,
    /// Path of the app a macOS system service works for, when that is whose
    /// bundle this is rather than the executable's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serves: Option<String>,
}

impl ProcessIdentity {
    /// Name to show in the connection list.
    pub fn display_name(&self) -> Option<&str> {
        self.package.as_deref().or(self.name.as_deref())
    }
    /// The application the process belongs to: the Android package, the
    /// macOS bundle identifier, or else the executable's file name.
    pub fn app(&self) -> Option<&str> {
        self.package().as_deref().or(self.name.as_deref())
    }
    /// What `package_name` matches: the Android package or the macOS bundle
    /// identifier.
    fn package(&self) -> &Option<String> {
        if self.package.is_some() {
            &self.package
        } else {
            &self.bundle
        }
    }
}

/// Timed result of looking up the socket owner.
#[derive(Clone, Debug)]
pub struct ProcessObservation {
    /// Identity or the reason it could not be found.
    pub result: std::result::Result<ProcessIdentity, &'static str>,
    /// Duration in milliseconds.
    pub elapsed_ms: u64,
}

impl ProcessObservation {
    fn event(&self) -> TraceEvent {
        let (identity, reason) = match &self.result {
            Ok(identity) => (Some(identity.clone()), None),
            Err(reason) => (None, Some(*reason)),
        };
        TraceEvent::Process {
            identity,
            reason,
            elapsed_ms: self.elapsed_ms,
        }
    }
}

/// Caller-supplied result of a deferred observation.
#[derive(Clone, Debug)]
pub enum Answer {
    /// Resolution outcome.
    Resolved {
        /// Addresses, absence of records, or the failure category.
        result: Resolution,
        /// DNS server used, if known.
        server: Option<Tag>,
        /// Duration in milliseconds.
        elapsed_ms: u64,
    },
    /// Result of identifying the application protocol.
    Protocol(ProtocolSniff),
    /// Result of a socket owner lookup.
    Process(Arc<ProcessObservation>),
    /// Result of attempting domain recovery. A name takes precedence over candidates.
    Domain {
        /// Validated name, or none on failure.
        name: Option<DomainName>,
        /// Where the name came from.
        source: DomainSource,
        /// Duration in milliseconds.
        elapsed_ms: u64,
    },
}
/// Outcome of the observation requested with [`Need::Domain`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SniffOutcome {
    /// A name was obtained and replaced any candidates.
    Found,
    /// No name was obtained; rules whose outcome differs across candidates do not match.
    Failed,
}
/// Stable configuration fact for the inferred LAN routing rule.
pub const LAN_DIRECT: &str = "route.lan_direct";
/// Stable configuration fact for the inferred LAN DNS rule.
pub const LAN_RESOLVER: &str = "dns.lan_resolver";

/// Terminal selection for this lookup.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Decision {
    /// Matching rule, when applicable.
    pub rule: Option<usize>,
    /// Configuration fact for a matching inferred rule, which has no user rule number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inferred: Option<std::borrow::Cow<'static, str>>,
    /// Selected configured action, if any. An inferred DNS rule uses the network resolver.
    pub action: Option<Action>,
    /// Whether the outcome of an evaluated rule differed across reverse-mapping
    /// candidates. Disagreements on single conditions are not counted when every
    /// candidate still gives the rule the same outcome.
    pub candidates_disagreed: bool,
    /// Outcome of the [`Need::Domain`] observation, if one was requested.
    pub sniff: Option<SniffOutcome>,
}
/// Current state of a policy lookup.
#[derive(Debug, Clone, Eq, PartialEq)]
pub enum Step {
    /// Wait for a caller observation.
    Need(Need),
    /// Completed policy decision.
    Done(Decision),
}
/// Ordered explanation for a lookup, including its terminal decision.
#[derive(Debug, Default, Serialize)]
pub struct Trace {
    /// How overlapping default routes were compared.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inference_note: Option<String>,
    /// The network the device is on, when rules depend on it and it is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_network: Option<CurrentNetwork>,
    /// Chronological transitions.
    pub events: Vec<TraceEvent>,
    /// Present when evaluation has completed.
    pub decision: Option<Decision>,
}
/// How a domain condition was settled across reverse-mapping candidates.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Settlement {
    /// Every candidate satisfies the condition.
    Agreed,
    /// Candidates disagree, but other conditions decided the rule.
    NotNeeded,
    /// Candidates disagree and the rule depends on it, so the rule was evaluated once per
    /// candidate; see [`CandidateOutcomes`].
    PerCandidate,
}
/// How a rule evaluated once per reverse-mapping candidate was settled.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleSettlement {
    /// Every candidate gives the rule the same outcome, which is used.
    Agreed,
    /// Outcomes differ across candidates; sniffing was requested.
    SniffRequested,
    /// Outcomes differ across candidates and sniffing is unavailable; the rule misses.
    NoSniff,
    /// Outcomes differ across candidates and sniffing failed; the rule misses.
    SniffFailed,
}
/// Outcomes of a rule evaluated once per reverse-mapping candidate.
#[derive(Debug, Serialize)]
pub struct CandidateOutcomes {
    /// Whether the rule matches for each candidate, in the order of the
    /// [`TraceEvent::DomainFact`] candidates.
    pub results: Vec<bool>,
    /// Whether the outcomes agreed, and what followed if they did not.
    pub settlement: RuleSettlement,
}
/// Per-candidate results of one domain condition consulted for a rule. Conditions that
/// no candidate satisfies are omitted.
#[derive(Debug, Serialize)]
pub struct CandidateCheck {
    /// Condition kind, e.g. `domain_suffix`.
    pub condition: &'static str,
    /// Whether each candidate satisfies the condition, in the order of the
    /// [`TraceEvent::DomainFact`] candidates.
    pub results: Vec<bool>,
    /// How the condition was settled.
    pub settlement: Settlement,
}
/// Source location of a mihomo entry that matched during evaluation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct RuleSetEntry {
    /// Rule-set tag.
    #[serde(rename = "name")]
    pub tag: Tag,
    /// One-based source line.
    pub line: u64,
}
/// A single event in an explanation.
#[derive(Debug, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum TraceEvent {
    /// Domain knowledge supplied with a numeric target, recorded before any rule.
    DomainFact {
        /// Supplied knowledge, including candidate reliability.
        fact: DomainFact,
    },
    /// A complete rule evaluation.
    Rule {
        /// Zero-based index.
        rule: usize,
        /// Configured name.
        name: Option<String>,
        /// matched, missed, or skipped.
        result: &'static str,
        /// Failed predicate, `candidates_disagree`, or disabled reason.
        reason: Option<&'static str>,
        /// Matching entries in referenced rule sets.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        rule_set_entries: Vec<RuleSetEntry>,
        /// Domain conditions consulted across reverse-mapping candidates.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        candidates: Vec<CandidateCheck>,
        /// Present when the rule was evaluated once per reverse-mapping candidate.
        #[serde(skip_serializing_if = "Option::is_none")]
        candidate_outcomes: Option<CandidateOutcomes>,
    },
    /// The engine must supply an observation.
    Requested {
        /// Rule which needs it.
        rule: usize,
        /// Requested observation.
        need: Need,
        /// Domain conditions consulted across reverse-mapping candidates.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        candidates: Vec<CandidateCheck>,
        /// Present when the rule was evaluated once per reverse-mapping candidate.
        #[serde(skip_serializing_if = "Option::is_none")]
        candidate_outcomes: Option<CandidateOutcomes>,
    },
    /// DNS lookup finished.
    Resolved {
        /// Addresses, absence of records, or failure category.
        result: Resolution,
        /// Resolver used.
        server: Option<Tag>,
        /// Duration in milliseconds.
        elapsed_ms: u64,
    },
    /// Application protocol sniffing finished.
    Protocol {
        /// Recognized protocol, if any.
        protocol: Option<Protocol>,
        /// Duration in milliseconds.
        elapsed_ms: u64,
    },
    /// Socket owner lookup finished.
    Process {
        /// Identity of the application, when found.
        identity: Option<ProcessIdentity>,
        /// Why the lookup failed, when applicable.
        reason: Option<&'static str>,
        /// Duration in milliseconds.
        elapsed_ms: u64,
    },
    /// Domain recovery finished.
    Domain {
        /// Observed name, if any.
        name: Option<String>,
        /// Observation source.
        source: DomainSource,
        /// Duration in milliseconds.
        elapsed_ms: u64,
    },
}
fn domain_str<S: Serializer>(name: &DomainName, s: S) -> std::result::Result<S::Ok, S::Error> {
    s.serialize_str(name.as_str())
}
#[derive(Clone, Copy)]
enum Verdict {
    Yes,
    No(&'static str),
    Unknown(Need),
    // Depends on a fact that cannot be had: neither it nor its negation holds.
    Unavailable(&'static str),
}
const RESOLVE_DISABLED: &str = "resolve_disabled";
fn prefer_pending(current: &mut Option<Need>, next: Need) {
    let priority = |need| match need {
        Need::Process => 0,
        Need::Protocol => 1,
        Need::Resolve | Need::Domain => 2,
    };
    if current.is_none_or(|need| priority(next) > priority(need)) {
        *current = Some(next);
    }
}

// Children without a definite answer. Under an even number of negations an unavailable
// fact in a conjunction already rules a match out, as one in a disjunction does under an
// odd number: no observation is requested for the other children then.
fn unsettled(
    all: bool,
    negated: bool,
    pending: Option<Need>,
    unavailable: Option<&'static str>,
) -> Option<Verdict> {
    let unavailable = unavailable.map(Verdict::Unavailable);
    let pending = pending.map(Verdict::Unknown);
    if all != negated {
        unavailable.or(pending)
    } else {
        pending.or(unavailable)
    }
}

impl Verdict {
    fn test(matched: bool, field: &'static str) -> Self {
        if matched { Self::Yes } else { Self::No(field) }
    }
}
// Domain predicate consulted while candidates were active, recorded for explanations.
#[derive(Clone, Copy)]
struct Probe {
    id: usize,
    label: &'static str,
    disputed: bool,
}
// Evaluation parameters for one pass over a rule.
struct Pass {
    resolve: bool,
    // Evaluate domain predicates for this candidate alone instead of leaving disputed
    // predicates unknown.
    candidate: Option<usize>,
    probes: Option<Vec<Probe>>,
    entries: Vec<RuleSetEntry>,
    // Under an odd number of negations.
    negated: bool,
}
// Per-candidate domain predicate results.
#[derive(Debug, Default)]
struct Spread {
    count: usize,
    // (predicate, candidate) pairs sorted by predicate.
    pairs: Vec<(usize, usize)>,
    // Sorted predicates that hold for some but not all candidates.
    disputed: Vec<usize>,
    // Sorted domain predicates of each candidate, delimited by `bounds`.
    own: Vec<usize>,
    bounds: Vec<usize>,
}
impl Spread {
    fn own(&self, candidate: usize) -> &[usize] {
        &self.own[self.bounds[candidate]..self.bounds[candidate + 1]]
    }
    // Looks up every candidate; agreed predicates go to `hits`, the rest are disputed.
    #[cold]
    #[inline(never)]
    fn new(t: &Compiled, list: &[Candidate], hits: &mut Vec<usize>) -> Self {
        let mut spread = Self {
            count: list.len(),
            ..Self::default()
        };
        let mut own = Vec::new();
        spread.bounds.push(0);
        for (i, c) in list.iter().enumerate() {
            own.clear();
            t.domain_hits(c.name.as_str(), &mut own);
            own.sort_unstable();
            own.dedup();
            spread.pairs.extend(own.iter().map(|&id| (id, i)));
            spread.own.extend_from_slice(&own);
            spread.bounds.push(spread.own.len());
        }
        spread.pairs.sort_unstable();
        for group in spread.pairs.chunk_by(|a, b| a.0 == b.0) {
            if group.len() == list.len() {
                hits.push(group[0].0)
            } else {
                spread.disputed.push(group[0].0)
            }
        }
        spread
    }
}
/// Resumable lookup bound to a single snapshot and original flow.
#[derive(Debug)]
pub struct Evaluation<'a> {
    // Enabled only by the engine on platforms with incomplete process attribution.
    process_support: Option<(bool, bool)>,
    // Path to first encounter, allocated only on the first unsupported field.
    unavailable_fields: std::cell::RefCell<Option<HashMap<String, usize>>>,
    table: &'a Compiled,
    facts: &'a Facts,
    // Sorted indexed predicates that hold, for every candidate when candidates are active.
    hits: Vec<usize>,
    // Present only while reverse-mapping candidates are the domain source.
    spread: Option<Box<Spread>>,
    // Candidate checks and per-candidate outcomes of the rule just judged, for explanations.
    checks: Vec<CandidateCheck>,
    outcomes: Option<Box<CandidateOutcomes>>,
    selected: Vec<usize>,
    next: usize,
    waiting: Option<Need>,
    done: Option<Decision>,
    default: Option<(std::borrow::Cow<'static, str>, Option<Action>)>,
    trace: Option<Trace>,
    sniffed: Option<Option<DomainName>>,
    protocol_sniff: Option<ProtocolSniff>,
    process: Option<Arc<ProcessObservation>>,
    resolution: Option<Resolution>,
    disagreed: bool,
}
impl Table {
    /// Whether the winning rule would still require DNS with all other live facts known.
    pub fn rule_needs_answer(&self, rule: usize, facts: &Facts) -> bool {
        let Some(row) = self.0.rules.get(rule) else {
            return false;
        };
        if !row.destination_ip {
            return false;
        }
        let mut facts = facts.clone();
        facts.resolved = None;
        let mut evaluation = self.evaluate(&facts, false);
        matches!(evaluation.judge(row).0, Verdict::Unknown(Need::Resolve))
    }
    /// Starts a lookup. Explanations examine every rule up to the first match.
    pub fn evaluate<'a>(&'a self, facts: &'a Facts, explain: bool) -> Evaluation<'a> {
        let mut trace = explain.then(Trace::default);
        if let (Some(t), Target::Socket(_)) = (&mut trace, &facts.target) {
            t.events.push(TraceEvent::DomainFact {
                fact: facts.domain.clone(),
            })
        }
        if let Some(trace) = &mut trace
            && self.has_current_network()
        {
            trace.current_network = facts.current_network.as_deref().cloned();
        }
        if let (Some(trace), Some(sniff)) = (&mut trace, &facts.protocol_sniff) {
            trace.events.push(TraceEvent::Protocol {
                protocol: sniff.protocol,
                elapsed_ms: sniff.elapsed_ms,
            });
        }
        if let (Some(trace), Some(process)) = (&mut trace, &facts.process) {
            trace.events.push(process.event());
        }
        let mut state = Evaluation {
            table: &self.0,
            facts,
            hits: Vec::new(),
            spread: None,
            checks: Vec::new(),
            outcomes: None,
            process_support: None,
            unavailable_fields: Default::default(),
            selected: Vec::new(),
            next: 0,
            waiting: None,
            done: None,
            default: None,
            trace,
            sniffed: facts
                .protocol_sniff
                .as_ref()
                .filter(|_| facts.can_sniff && !matches!(facts.domain, DomainFact::Exact { .. }))
                .map(|sniff| sniff.name.clone()),
            protocol_sniff: None,
            process: None,
            resolution: None,
            disagreed: false,
        };
        let mut note = None;
        let choice = crate::tailnet::select(&self.0.tailnets, facts, explain, &mut note);
        if let Some(trace) = &mut state.trace {
            trace.inference_note = note;
        }
        state.default = match choice {
            crate::tailnet::Selection::Tailnet(rule, action) => {
                Some((std::borrow::Cow::Owned(rule.key.clone()), Some(action)))
            }
            crate::tailnet::Selection::Lan if crate::lan::matches(&facts.target) => {
                self.0.lan_rule.as_ref().and_then(|kind| match kind {
                    LanRule::Route(tag) => {
                        Some((LAN_DIRECT.into(), Some(Action::Route(tag.clone()))))
                    }
                    LanRule::Dns if matches!(facts.target, Target::Domain(..)) => {
                        Some((LAN_RESOLVER.into(), None))
                    }
                    // DNS groups also evaluate accept conditions on answer addresses.
                    LanRule::Dns => None,
                })
            }
            crate::tailnet::Selection::Lan => None,
        };
        state.collect();
        state
    }
}
impl Evaluation<'_> {
    /// A DNS-only zone can extend beyond the endpoint's peer names. When
    /// classifying its answer, only an explicit route for the name can win.
    pub fn keep_dns_default(&mut self) {
        self.default.get_or_insert((LAN_RESOLVER.into(), None));
    }

    /// Rule currently waiting for an observation.
    pub fn pending_rule(&self) -> Option<usize> {
        self.waiting.map(|_| self.next)
    }

    /// Record process predicates actually consulted that this platform cannot evaluate.
    pub fn track_process_support(&mut self, process: bool, package: bool) {
        self.process_support = Some((process, package));
    }
    /// Configured field locations in order of first use, once per path.
    pub fn take_unavailable_fields(&mut self) -> Vec<String> {
        let Some(positions) = self.unavailable_fields.get_mut().take() else {
            return Vec::new();
        };
        let mut paths = vec![String::new(); positions.len()];
        for (path, i) in positions {
            paths[i] = path;
        }
        paths
    }
    /// Explanation collected so far, if requested.
    pub fn trace(&self) -> Option<&Trace> {
        self.trace.as_ref()
    }
    // Rebuilds indexed hits from the facts and answers, then reselects candidate rules.
    fn collect(&mut self) {
        let (t, f) = (self.table, self.facts);
        self.hits.clear();
        self.spread = None;
        match (&f.target, &self.sniffed, &f.domain) {
            (Target::Domain(name, _), ..) => t.domain_hits(name.as_str(), &mut self.hits),
            (_, Some(Some(name)), _) | (_, _, DomainFact::Exact { name, .. }) => {
                t.domain_hits(name.as_str(), &mut self.hits)
            }
            (_, _, DomainFact::Candidates(list)) if !list.is_empty() => {
                self.spread = Some(Box::new(Spread::new(t, list, &mut self.hits)))
            }
            _ => {}
        }
        match f.target {
            Target::Socket(s) => t.destination_hits(s.ip(), &mut self.hits),
            Target::Domain(..) => {
                if let Some(r) = self.resolution.as_ref().or(f.resolved.as_ref()) {
                    for &ip in r.ips() {
                        t.destination_hits(ip, &mut self.hits)
                    }
                }
            }
        }
        if let Some(ip) = f.source_ip {
            t.source_hits(ip, &mut self.hits)
        }
        self.hits.sort_unstable();
        self.hits.dedup();
        if self.trace.is_none() {
            let mut selected = std::mem::take(&mut self.selected);
            t.selector.select(
                &self.hits,
                self.disputed(),
                self.missing_domain(),
                self.missing_ip(),
                &mut selected,
            );
            self.selected = selected;
        }
    }
    fn disputed(&self) -> &[usize] {
        self.spread.as_ref().map_or(&[], |s| &s.disputed)
    }
    // Domain predicates that may hold beyond `hits` in this pass.
    fn domain_extra(&self, pass: &Pass) -> &[usize] {
        match (&self.spread, pass.candidate) {
            (None, _) => &[],
            (Some(s), None) => &s.disputed,
            (Some(s), Some(c)) => s.own(c),
        }
    }
    fn sniffable(&self) -> bool {
        matches!(self.facts.target, Target::Socket(_))
            && self.facts.can_sniff
            && self.sniffed.is_none()
    }
    fn missing_domain(&self) -> bool {
        self.sniffable()
            && match &self.facts.domain {
                DomainFact::Exact { .. } => false,
                DomainFact::Candidates(list) => list.is_empty(),
                DomainFact::Unknown(_) => true,
            }
    }
    fn missing_ip(&self) -> bool {
        matches!(self.facts.target, Target::Domain(..))
            && self.facts.resolved.is_none()
            && self.resolution.is_none()
    }
    /// Supplies exactly the pending observation. An error leaves the lookup resumable.
    pub fn supply(&mut self, answer: Answer) -> Result<()> {
        match (self.waiting, answer) {
            (
                Some(Need::Resolve),
                Answer::Resolved {
                    result,
                    server,
                    elapsed_ms,
                },
            ) => {
                if let Some(trace) = &mut self.trace {
                    trace.events.push(TraceEvent::Resolved {
                        result: result.clone(),
                        server,
                        elapsed_ms,
                    })
                }
                self.resolution = Some(result);
            }
            (
                Some(Need::Domain),
                Answer::Domain {
                    name,
                    source,
                    elapsed_ms,
                },
            ) => {
                if let Some(trace) = &mut self.trace {
                    trace.events.push(TraceEvent::Domain {
                        name: name.as_ref().map(|s| s.as_str().to_owned()),
                        source,
                        elapsed_ms,
                    })
                }
                self.sniffed = Some(name);
            }
            (Some(Need::Protocol), Answer::Protocol(sniff)) => {
                if let Some(trace) = &mut self.trace {
                    trace.events.push(TraceEvent::Protocol {
                        protocol: sniff.protocol,
                        elapsed_ms: sniff.elapsed_ms,
                    });
                }
                if self.sniffed.is_none()
                    && self.facts.can_sniff
                    && !matches!(self.facts.domain, DomainFact::Exact { .. })
                    && sniff.name.is_some()
                {
                    self.sniffed = Some(sniff.name.clone());
                }
                self.protocol_sniff = Some(sniff);
            }
            (Some(Need::Process), Answer::Process(process)) => {
                if let Some(trace) = &mut self.trace {
                    trace.events.push(process.event());
                }
                self.process = Some(process);
            }
            _ => return Err(Error::new("answer does not match pending observation")),
        }
        self.waiting = None;
        self.collect();
        Ok(())
    }
    fn decision(&self, rule: Option<usize>, action: Option<Action>) -> Decision {
        Decision {
            rule,
            inferred: None,
            action,
            candidates_disagreed: self.disagreed,
            sniff: self.sniffed.as_ref().map(|name| match name {
                Some(_) => SniffOutcome::Found,
                None => SniffOutcome::Failed,
            }),
        }
    }
    /// Advances until a decision or a missing fact. Completed rules are never revisited.
    pub fn step(&mut self) -> Step {
        if let Some(decision) = &self.done {
            return Step::Done(decision.clone());
        }
        if let Some(need) = self.waiting {
            return Step::Need(need);
        }
        let table = self.table;
        let mut candidate = self.selected.partition_point(|&i| i < self.next);
        let decision = loop {
            let i = if self.trace.is_some() {
                self.next
            } else {
                self.selected
                    .get(candidate)
                    .copied()
                    .unwrap_or(table.rules.len())
            };
            let Some(row) = table.rules.get(i) else {
                if let Some((key, action)) = &self.default {
                    let mut decision = self.decision(None, action.clone());
                    decision.inferred = Some(key.clone());
                    break decision;
                }
                break self.decision(None, table.fallback.clone());
            };
            let skip = if row.disabled {
                Some("disabled")
            } else if let Some((key, _)) = &self.default
                && !self.names_target(&row.expr, true, crate::lan::blocks(&row.action))
            {
                Some(if matches!(key.as_ref(), LAN_DIRECT | LAN_RESOLVER) {
                    "LAN target not specified"
                } else {
                    "Tailscale target not specified"
                })
            } else {
                None
            };
            let (verdict, entries) = if let Some(reason) = skip {
                (Verdict::No(reason), Vec::new())
            } else {
                match self.judge(row) {
                    (Verdict::Unknown(Need::Resolve), _) if self.facts.suspect_dns.is_some() => {
                        (Verdict::No("suspect DNS answer"), Vec::new())
                    }
                    judged => judged,
                }
            };
            let (result, reason) = match verdict {
                Verdict::Yes => ("matched", None),
                Verdict::No(s) => (if skip.is_some() { "skipped" } else { "missed" }, Some(s)),
                Verdict::Unavailable(s) => ("missed", Some(s)),
                Verdict::Unknown(need) => {
                    self.next = i;
                    self.waiting = Some(need);
                    if let Some(t) = &mut self.trace {
                        t.events.push(TraceEvent::Requested {
                            rule: i,
                            need,
                            candidates: std::mem::take(&mut self.checks),
                            candidate_outcomes: self.outcomes.take().map(|o| *o),
                        })
                    }
                    return Step::Need(need);
                }
            };
            if let Some(t) = &mut self.trace {
                t.events.push(TraceEvent::Rule {
                    rule: i,
                    name: row.name.clone(),
                    result,
                    reason,
                    rule_set_entries: if matches!(verdict, Verdict::Yes) {
                        entries
                    } else {
                        Vec::new()
                    },
                    candidates: std::mem::take(&mut self.checks),
                    candidate_outcomes: self.outcomes.take().map(|o| *o),
                })
            }
            if matches!(verdict, Verdict::Yes) {
                break self.decision(Some(i), Some(row.action.clone()));
            }
            self.next = i + 1;
            candidate += 1;
        };
        if let Some(t) = &mut self.trace {
            t.decision = Some(decision.clone())
        }
        self.done = Some(decision.clone());
        Step::Done(decision)
    }
    /// Goes on after the rule that decided, whose action is of no use to who
    /// asks; [`Self::step`] then finds the next one. `false` without a rule.
    pub fn pass_over(&mut self, reason: &'static str) -> bool {
        let Some(rule) = self.done.as_ref().and_then(|decision| decision.rule) else {
            return false;
        };
        self.done = None;
        self.next = rule + 1;
        if let Some(trace) = &mut self.trace
            && let Some(TraceEvent::Rule {
                result,
                reason: why,
                ..
            }) = trace.events.last_mut()
        {
            (*result, *why) = ("skipped", Some(reason));
        }
        true
    }
    // Evaluates a rule. With candidates, a disputed predicate is first unknown; when the
    // rule depends on it, the rule is evaluated again for each candidate.
    fn judge(&mut self, row: &Row) -> (Verdict, Vec<RuleSetEntry>) {
        if self.spread.is_some() {
            return self.judge_candidates(row);
        }
        let mut pass = Pass {
            resolve: row.resolve,
            candidate: None,
            probes: None,
            entries: Vec::new(),
            negated: false,
        };
        let verdict = self.rule_verdict(row, &mut pass);
        (verdict, pass.entries)
    }
    #[cold]
    #[inline(never)]
    // Leaves the explanation of candidate checks in `self.checks` and `self.outcomes`.
    fn judge_candidates(&mut self, row: &Row) -> (Verdict, Vec<RuleSetEntry>) {
        let mut pass = Pass {
            resolve: row.resolve,
            candidate: None,
            probes: self.trace.is_some().then(Vec::new),
            entries: Vec::new(),
            negated: false,
        };
        let mut verdict = self.rule_verdict(row, &mut pass);
        let mut entries = std::mem::take(&mut pass.entries);
        let mut settlement = Settlement::NotNeeded;
        // With a non-empty candidate list only disputed predicates are unknown domains.
        if matches!(verdict, Verdict::Unknown(Need::Domain)) {
            settlement = Settlement::PerCandidate;
            (verdict, entries) = self.judge_each(row);
        }
        if let Some(probes) = pass.probes {
            self.checks = self.check_list(probes, settlement)
        }
        (verdict, entries)
    }
    // Evaluates the rule for every candidate alone. Facts other than the domain are shared,
    // so no candidate can need an observation that the first pass did not.
    fn judge_each(&mut self, row: &Row) -> (Verdict, Vec<RuleSetEntry>) {
        let count = self.spread.as_ref().map_or(0, |s| s.count);
        let explain = self.trace.is_some();
        let mut results = Vec::new();
        let mut entries = Vec::new();
        let (mut matched, mut missed) = (false, None);
        for c in 0..count {
            let mut pass = Pass {
                resolve: row.resolve,
                candidate: Some(c),
                probes: None,
                entries: Vec::new(),
                negated: false,
            };
            let hit = match self.rule_verdict(row, &mut pass) {
                Verdict::Yes => {
                    entries.extend(pass.entries);
                    true
                }
                Verdict::No(s) | Verdict::Unavailable(s) => {
                    missed.get_or_insert(s);
                    false
                }
                unknown @ Verdict::Unknown(_) => return (unknown, Vec::new()),
            };
            matched |= hit;
            if explain {
                results.push(hit)
            } else if matched && missed.is_some() {
                break;
            }
        }
        let (verdict, settlement) = match (matched, missed) {
            (true, None) => (Verdict::Yes, RuleSettlement::Agreed),
            (false, Some(s)) => (Verdict::No(s), RuleSettlement::Agreed),
            _ => {
                self.disagreed = true;
                if self.sniffable() {
                    (
                        Verdict::Unknown(Need::Domain),
                        RuleSettlement::SniffRequested,
                    )
                } else if self.sniffed.is_some() {
                    (
                        Verdict::No("candidates_disagree"),
                        RuleSettlement::SniffFailed,
                    )
                } else {
                    (Verdict::No("candidates_disagree"), RuleSettlement::NoSniff)
                }
            }
        };
        if explain {
            self.outcomes = Some(Box::new(CandidateOutcomes {
                results,
                settlement,
            }))
        }
        entries.sort_unstable();
        entries.dedup();
        (verdict, entries)
    }
    fn check_list(&self, mut probes: Vec<Probe>, settlement: Settlement) -> Vec<CandidateCheck> {
        let Some(spread) = &self.spread else {
            return Vec::new();
        };
        let mut seen = Vec::new();
        probes.retain(|p| {
            let fresh = !seen.contains(&p.id);
            seen.push(p.id);
            fresh
        });
        probes
            .into_iter()
            .map(|p| {
                let mut results = vec![false; spread.count];
                let start = spread.pairs.partition_point(|&(id, _)| id < p.id);
                for &(_, c) in spread.pairs[start..].iter().take_while(|e| e.0 == p.id) {
                    results[c] = true
                }
                CandidateCheck {
                    condition: p.label,
                    results,
                    settlement: if p.disputed {
                        settlement
                    } else {
                        Settlement::Agreed
                    },
                }
            })
            .collect()
    }
    // Only the axis of the original target counts. Hits on the other axis may
    // come from sniffing, reverse mapping or resolution.
    fn target_hit(&self, axis: Axis, id: usize) -> bool {
        matches!(
            (&self.facts.target, axis),
            (Target::Socket(_), Axis::Ip) | (Target::Domain(..), Axis::Domain)
        ) && self.hits.binary_search(&id).is_ok()
    }
    fn names_target(&self, expr: &Expr, positive: bool, sets: bool) -> bool {
        match expr {
            Expr::All(v) | Expr::Any(v) | Expr::Choice(v, _) => {
                v.iter().any(|p| self.names_target(p, positive, sets))
            }
            Expr::Not(inner) => self.names_target(inner, !positive, sets),
            Expr::Indexed(axis, id, _) => positive && self.target_hit(*axis, *id),
            Expr::Plain(Matcher::IpIsPrivate(want)) => {
                positive
                    && matches!(self.facts.target, Target::Socket(s) if private(s.ip()) == *want)
                    && self
                        .default
                        .as_ref()
                        .is_some_and(|(key, _)| key == LAN_DIRECT)
            }
            Expr::Plain(Matcher::PreferredBy(tags)) => positive && self.preferred_by(tags, true),
            Expr::Shared(inner) => positive && sets && self.names_target(inner, true, false),
            Expr::Lines(lines) => {
                lines
                    .names
                    .is_some_and(|id| self.target_hit(Axis::Domain, id))
                    || lines.ranges.is_some_and(|id| self.target_hit(Axis::Ip, id))
                    || self.names_target(&lines.others, positive, false)
            }
            Expr::Plain(_) => false,
        }
    }
    // A set may have a matching target in one entry and a matching port
    // in another. Require one complete target entry before accepting the rule.
    fn rule_verdict(&self, row: &Row, pass: &mut Pass) -> Verdict {
        if self.default.is_none()
            || !crate::lan::blocks(&row.action)
            || self.names_target(&row.expr, true, false)
        {
            return self.verdict(&row.expr, pass);
        }
        let gate = self.target_sets(&row.expr, true, pass);
        if matches!(gate, Verdict::No(_) | Verdict::Unavailable(_))
            || matches!(row.expr, Expr::Shared(_))
        {
            return gate;
        }
        match self.verdict(&row.expr, pass) {
            Verdict::Yes => gate,
            other => other,
        }
    }

    fn target_sets(&self, expr: &Expr, positive: bool, pass: &mut Pass) -> Verdict {
        let mut pending = None;
        let mut check = |result| match result {
            Verdict::Yes => true,
            Verdict::Unknown(n) => {
                prefer_pending(&mut pending, n);
                false
            }
            _ => false,
        };
        let hit = match expr {
            Expr::Not(inner) => return self.target_sets(inner, !positive, pass),
            Expr::All(parts) | Expr::Any(parts) | Expr::Choice(parts, _) => parts
                .iter()
                .any(|e| check(self.target_sets(e, positive, pass))),
            Expr::Shared(inner) if positive => {
                let entries = match inner.as_ref() {
                    Expr::Lines(lines) => {
                        if self.trace.is_some() {
                            return self.explain_lines(lines, pass, true);
                        }
                        if lines
                            .names
                            .is_some_and(|id| self.target_hit(Axis::Domain, id))
                            || lines.ranges.is_some_and(|id| self.target_hit(Axis::Ip, id))
                        {
                            return Verdict::Yes;
                        }
                        lines.others()
                    }
                    Expr::Any(parts) | Expr::Choice(parts, _) => parts.as_slice(),
                    entry => std::slice::from_ref(entry),
                };
                entries.iter().any(|entry| {
                    self.names_target(entry, true, false) && check(self.verdict(entry, pass))
                })
            }
            _ => false,
        };
        if hit {
            Verdict::Yes
        } else {
            pending.map_or(Verdict::No("rule_set"), Verdict::Unknown)
        }
    }

    fn verdict(&self, expr: &Expr, pass: &mut Pass) -> Verdict {
        match expr {
            Expr::Choice(parts, selector) if self.trace.is_none() => {
                let mut candidates = Vec::new();
                selector.select(
                    &self.hits,
                    self.domain_extra(pass),
                    self.missing_domain(),
                    pass.resolve && self.missing_ip(),
                    &mut candidates,
                );
                let mut pending = None;
                let mut unavailable = None;
                for i in candidates {
                    match self.verdict(&parts[i], pass) {
                        Verdict::Yes => return Verdict::Yes,
                        Verdict::Unknown(n) => prefer_pending(&mut pending, n),
                        Verdict::Unavailable(s) => unavailable = unavailable.or(Some(s)),
                        Verdict::No(_) => {}
                    }
                }
                unsettled(false, pass.negated, pending, unavailable).unwrap_or(Verdict::No("any"))
            }
            Expr::All(parts) | Expr::Any(parts) | Expr::Choice(parts, _) => {
                let all = matches!(expr, Expr::All(_));
                let checkpoint = pass.entries.len();
                let mut pending = None;
                let mut unavailable = None;
                let mut reason = "any";
                for child in parts {
                    match self.verdict(child, pass) {
                        Verdict::Yes if !all => return Verdict::Yes,
                        Verdict::No(s) if all => {
                            pass.entries.truncate(checkpoint);
                            return Verdict::No(s);
                        }
                        Verdict::Unknown(n) => {
                            prefer_pending(&mut pending, n);
                        }
                        Verdict::Unavailable(s) => unavailable = unavailable.or(Some(s)),
                        Verdict::No(s) => {
                            if reason != RESOLVE_DISABLED {
                                reason = s
                            }
                        }
                        Verdict::Yes => {}
                    }
                }
                let unsettled = unsettled(all, pass.negated, pending, unavailable);
                if unsettled.is_some() {
                    pass.entries.truncate(checkpoint);
                }
                unsettled.unwrap_or(Verdict::test(all, reason))
            }
            Expr::Not(v) => {
                let checkpoint = pass.entries.len();
                pass.negated = !pass.negated;
                let result = self.verdict(v, pass);
                pass.negated = !pass.negated;
                pass.entries.truncate(checkpoint);
                match result {
                    Verdict::Yes => Verdict::No("not"),
                    Verdict::No(_) => Verdict::Yes,
                    p => p,
                }
            }
            Expr::Lines(rules) if self.trace.is_some() => {
                // The gate may have already recorded the qualifying target line.
                if self.default.is_some() && pass.entries.iter().any(|e| e.tag == rules.tag) {
                    Verdict::Yes
                } else {
                    self.explain_lines(rules, pass, false)
                }
            }
            Expr::Lines(rules) => {
                let names = rules.names.map(|id| (Axis::Domain, id, LISTED_NAMES));
                let ranges = rules.ranges.map(|id| (Axis::Ip, id, LISTED_RANGES));
                let mut pending = None;
                let mut unavailable = None;
                for (axis, id, label) in names.into_iter().chain(ranges) {
                    match self.indexed(axis, id, label, pass) {
                        Verdict::Yes => return Verdict::Yes,
                        Verdict::Unknown(n) => prefer_pending(&mut pending, n),
                        _ => {}
                    }
                }
                match self.verdict(&rules.others, pass) {
                    Verdict::Yes => return Verdict::Yes,
                    Verdict::Unknown(n) => prefer_pending(&mut pending, n),
                    Verdict::Unavailable(s) => unavailable = Some(s),
                    Verdict::No(_) => {}
                }
                unsettled(false, pass.negated, pending, unavailable).unwrap_or(Verdict::No("any"))
            }
            Expr::Shared(v) => self.verdict(v, pass),
            Expr::Indexed(axis, id, label) => self.indexed(*axis, *id, label, pass),
            Expr::Plain(f) => self.plain(f, pass.resolve),
        }
    }
    fn indexed(&self, axis: Axis, id: usize, label: &'static str, pass: &mut Pass) -> Verdict {
        let hit = self.hits.binary_search(&id).is_ok();
        match axis {
            Axis::Domain if self.spread.is_none() => {
                if self.missing_domain() {
                    Verdict::Unknown(Need::Domain)
                } else {
                    Verdict::test(hit, label)
                }
            }
            Axis::Domain => self.candidate_result(id, hit, label, pass),
            Axis::Ip => self.ip_result(pass.resolve, hit, label),
            Axis::Source => Verdict::test(hit, label),
        }
    }
    // Judges a list as if entry by entry, up to the first that holds, whose line is noted.
    #[cold]
    #[inline(never)]
    fn explain_lines(&self, rules: &LineRules, pass: &mut Pass, target_only: bool) -> Verdict {
        let content = &*rules.content;
        let Some(lines) = &content.lines else {
            return Verdict::No("any");
        };
        let mut first: Option<u64> = None;
        let mut pending = None;
        let mut unavailable = None;
        let mut reasons = [None; 3];
        if let Some(id) = rules.names
            && (!target_only || self.target_hit(Axis::Domain, id))
        {
            match self.indexed(Axis::Domain, id, LISTED_NAMES, pass) {
                Verdict::Yes => {
                    let names = self.names(pass.candidate);
                    match content.lists.names.first(&names) {
                        Some(name) => first = Some(lines.name(name)),
                        // Each candidate has another entry.
                        None => {
                            if let Some(probe) = pass.probes.as_mut().and_then(|p| p.last_mut()) {
                                probe.disputed = true;
                            }
                            pending = Some(Need::Domain);
                        }
                    }
                }
                Verdict::Unknown(n) => prefer_pending(&mut pending, n),
                Verdict::Unavailable(s) => unavailable = Some(s),
                Verdict::No(s) => reasons[0] = Some(s),
            }
        }
        if let Some(id) = rules.ranges
            && (!target_only || self.target_hit(Axis::Ip, id))
        {
            match self.indexed(Axis::Ip, id, LISTED_RANGES, pass) {
                Verdict::Yes => {
                    let line = content.lists.destinations.first(&self.addresses());
                    let line = line.map(|range| lines.range(range));
                    first = first.into_iter().chain(line).min();
                }
                Verdict::Unknown(n) => prefer_pending(&mut pending, n),
                Verdict::Unavailable(s) => unavailable = unavailable.or(Some(s)),
                Verdict::No(s) => reasons[1] = Some(s),
            }
        }
        for (i, other) in rules.others().iter().enumerate() {
            if target_only && !self.names_target(other, true, false) {
                continue;
            }
            let line = lines.other(i);
            if first.is_some_and(|first| first < line) {
                break;
            }
            match self.verdict(other, pass) {
                Verdict::Yes => {
                    first = Some(line);
                    break;
                }
                Verdict::Unknown(n) => prefer_pending(&mut pending, n),
                Verdict::Unavailable(s) => unavailable = unavailable.or(Some(s)),
                Verdict::No(s) => {
                    if reasons[2] != Some(RESOLVE_DISABLED) {
                        reasons[2] = Some(s)
                    }
                }
            }
        }
        if let Some(line) = first {
            pass.entries.push(RuleSetEntry {
                tag: rules.tag.clone(),
                line,
            });
            return Verdict::Yes;
        }
        let reason = if reasons.contains(&Some(RESOLVE_DISABLED)) {
            RESOLVE_DISABLED
        } else {
            reasons[lines.last as usize].unwrap_or("any")
        };
        unsettled(false, pass.negated, pending, unavailable).unwrap_or(Verdict::No(reason))
    }
    // The names the domain predicates were looked up for.
    fn names(&self, candidate: Option<usize>) -> Vec<&str> {
        let f = self.facts;
        match (&f.target, &self.sniffed, &f.domain) {
            (Target::Domain(name, _), ..)
            | (_, Some(Some(name)), _)
            | (_, _, DomainFact::Exact { name, .. }) => vec![name.as_str()],
            (_, _, DomainFact::Candidates(list)) => match candidate {
                Some(c) => vec![list[c].name.as_str()],
                None => list.iter().map(|c| c.name.as_str()).collect(),
            },
            _ => Vec::new(),
        }
    }
    // The addresses the destination predicates were looked up for.
    fn addresses(&self) -> Vec<IpAddr> {
        match self.facts.target {
            Target::Socket(s) => vec![s.ip()],
            Target::Domain(..) => self
                .resolution
                .as_ref()
                .or(self.facts.resolved.as_ref())
                .map(|r| r.ips().to_vec())
                .unwrap_or_default(),
        }
    }
    fn candidate_result(
        &self,
        id: usize,
        hit: bool,
        label: &'static str,
        pass: &mut Pass,
    ) -> Verdict {
        if let (Some(c), Some(spread)) = (pass.candidate, &self.spread) {
            return Verdict::test(spread.own(c).binary_search(&id).is_ok(), label);
        }
        let disputed = self.disputed().binary_search(&id).is_ok();
        if let Some(probes) = &mut pass.probes
            && (hit || disputed)
        {
            probes.push(Probe {
                id,
                label,
                disputed,
            })
        }
        if disputed {
            Verdict::Unknown(Need::Domain)
        } else {
            Verdict::test(hit, label)
        }
    }
    fn ip_result(&self, resolve: bool, hit: bool, label: &'static str) -> Verdict {
        if matches!(self.facts.target, Target::Domain(..)) {
            if !resolve {
                return Verdict::No(RESOLVE_DISABLED);
            }
            if self.missing_ip() {
                return Verdict::Unknown(Need::Resolve);
            }
        }
        Verdict::test(hit, label)
    }
    fn plain(&self, m: &Matcher, resolve: bool) -> Verdict {
        use Matcher::*;
        let f = self.facts;
        let (hit, label) = match m {
            IpIsPrivate(want) => {
                let hit = match f.target {
                    Target::Socket(s) => private(s.ip()) == *want,
                    Target::Domain(..) => self
                        .resolution
                        .as_ref()
                        .or(f.resolved.as_ref())
                        .is_some_and(|r| r.ips().iter().any(|&a| private(a) == *want)),
                };
                return self.ip_result(resolve, hit, "ip_is_private");
            }
            SourceIpIsPrivate(want) => (
                f.source_ip.is_some_and(|s| private(s) == *want),
                "source_ip_is_private",
            ),
            Port(v) => (v.contains(&f.port()), "port"),
            SourcePort(v) => (f.source_port.is_some_and(|p| v.contains(&p)), "source_port"),
            PortRange(v) => (v.iter().any(|r| r.contains(&f.port())), "port_range"),
            SourcePortRange(v) => (
                f.source_port
                    .is_some_and(|p| v.iter().any(|r| r.contains(&p))),
                "source_port_range",
            ),
            Protocol(v) => {
                if let Some(sniff) = self.protocol_sniff.as_ref().or(f.protocol_sniff.as_ref()) {
                    (sniff.protocol.is_some_and(|p| v.contains(&p)), "protocol")
                } else if f.can_sniff_protocol {
                    return Verdict::Unknown(Need::Protocol);
                } else {
                    (false, "protocol")
                }
            }
            ProcessName(v) => return self.process_field(v, "process_name", |p| &p.name),
            ProcessPath(v) => return self.process_field(v, "process_path", |p| &p.path),
            PackageName(v) => {
                return self.process_field(v, "package_name", ProcessIdentity::package);
            }
            Network(v) => (f.network.is_some_and(|n| v.contains(&n)), "network"),
            IpProtocol(v) => (f.ip_protocol.is_some_and(|n| v.contains(&n)), "ip_protocol"),
            QueryType(v) => (f.query_type.is_some_and(|n| v.contains(&n)), "query_type"),
            Origin(v) => (f.origin.is_some_and(|n| v.contains(&n)), "origin"),
            Inbound(v) => (f.inbound.as_ref().is_some_and(|s| v.contains(s)), "inbound"),
            AuthUser(v) => (
                f.auth_user.as_ref().is_some_and(|s| v.contains(s)),
                "auth_user",
            ),
            NetworkType(v) => match &f.current_network {
                Some(network) => (v.contains(&network.network_type), "network_type"),
                None => return Verdict::Unavailable("network_unknown"),
            },
            WifiSsid(v) => match f.current_network.as_deref() {
                Some(CurrentNetwork {
                    wifi_ssid: Some(name),
                    ..
                }) => (v.contains(name), "wifi_ssid"),
                Some(network) if network.network_type != self::NetworkType::Wifi => {
                    (false, "wifi_ssid")
                }
                Some(_) => return Verdict::Unavailable("wifi_name_unavailable"),
                None => return Verdict::Unavailable("network_unknown"),
            },
            Mode(v) => (f.mode.as_ref().is_some_and(|s| v.contains(s)), "mode"),
            PreferredBy(v) => (self.preferred_by(v, false), "preferred_by"),
            _ => unreachable!("indexed predicate retained in scalar evaluator"),
        };
        Verdict::test(hit, label)
    }
}
// Re-evaluating a rule after a lookup should not copy its path again.
fn record_first<K: Eq + std::hash::Hash + Clone>(positions: &mut HashMap<K, usize>, path: &K) {
    if !positions.contains_key(path) {
        positions.insert(path.clone(), positions.len());
    }
}

impl Evaluation<'_> {
    fn process_field(
        &self,
        operand: &rivulet_config::rules::ProcessMatch,
        field: &'static str,
        value: impl FnOnce(&ProcessIdentity) -> &Option<String>,
    ) -> Verdict {
        if let Some((process, package)) = self.process_support
            && !(if field == "package_name" {
                package
            } else {
                process
            })
            && let Some(path) = &operand.path
        {
            record_first(
                self.unavailable_fields.borrow_mut().get_or_insert_default(),
                path,
            );
        }
        let values = &operand.values;
        if let Some(process) = self.process.as_ref().or(self.facts.process.as_ref()) {
            match &process.result {
                Ok(identity) => Verdict::test(
                    value(identity)
                        .as_ref()
                        .is_some_and(|s| values.iter().any(|v| same_file_name(v, s))),
                    field,
                ),
                Err(reason) => Verdict::Unavailable(reason),
            }
        } else if self.facts.can_lookup_process {
            Verdict::Unknown(Need::Process)
        } else {
            Verdict::Unavailable(
                self.facts
                    .process_unavailable
                    .unwrap_or("process_unavailable"),
            )
        }
    }

    // The destination is claimed by one of the components: a domain target
    // by its name, an address by itself or by the exact name it maps to.
    fn preferred_by(&self, tags: &[Tag], original_only: bool) -> bool {
        let f = self.facts;
        let name = match (&f.target, &self.sniffed, &f.domain) {
            (Target::Domain(name, _), ..) => Some(name),
            (_, Some(Some(name)), _) | (_, _, DomainFact::Exact { name, .. }) if !original_only => {
                Some(name)
            }
            _ => None,
        };
        let ip = match f.target {
            Target::Socket(s) => Some(s.ip()),
            Target::Domain(..) => None,
        };
        tags.iter().any(|tag| {
            // A retained flow must use the same map for its default and for
            // the endpoint condition, even if the live endpoint has changed.
            if self.default.is_some()
                && let Some(maps) = &f.tailnet_maps
                && let Some(rule) = self.table.tailnets.iter().find(|r| &r.endpoint == tag)
                && let Some(map) = maps.get(tag)
            {
                return rule.owns(map, &f.target)
                    || name.is_some_and(|n| map.peers.contains(n.as_str()));
            }
            f.claims
                .as_ref()
                .and_then(|l| l.claims(tag))
                .is_some_and(|c| {
                    ip.is_some_and(|ip| c.claims_ip(ip)) || name.is_some_and(|n| c.claims_domain(n))
                })
        })
    }
}
fn private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => a.is_private(),
        IpAddr::V6(a) => a.is_unique_local(),
    }
}
/// Whether the system takes `a` and `b` for the same file or package name.
fn same_file_name(a: &str, b: &str) -> bool {
    a == b
        || cfg!(windows)
            && a.chars()
                .flat_map(char::to_lowercase)
                .eq(b.chars().flat_map(char::to_lowercase))
}

#[test]
fn repeated_field_visits_do_not_scan_previous_paths() {
    use std::{
        cell::Cell,
        hash::{Hash, Hasher},
    };

    thread_local! {
        static COMPARISONS: Cell<usize> = const { Cell::new(0) };
    }
    #[derive(Clone)]
    struct Path(String);
    impl PartialEq for Path {
        fn eq(&self, other: &Self) -> bool {
            COMPARISONS.set(COMPARISONS.get() + 1);
            self.0 == other.0
        }
    }
    impl Eq for Path {}
    impl Hash for Path {
        fn hash<H: Hasher>(&self, state: &mut H) {
            self.0.hash(state);
        }
    }

    for n in [64, 512, 4096] {
        COMPARISONS.set(0);
        let mut positions = HashMap::new();
        for i in (0..n).chain(0..n) {
            let path = Path(format!("/route/rules/{i}/process_name"));
            record_first(&mut positions, &path);
        }
        assert_eq!(positions.len(), n);
        // Allow for hash collisions without permitting a scan per visit.
        let comparisons = COMPARISONS.get();
        assert!(
            comparisons <= 8 * n,
            "{n} fields, {comparisons} comparisons"
        );
    }
}
