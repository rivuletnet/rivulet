//! Whole-policy indexing and preparation of executable predicates.
use crate::{
    Error, Result, RuleSet,
    index::{Filter, HostKind, Patterns, Room, levels},
    mrs::{Domains, IpRanges},
    set::{Content, Lists, SetExpr},
};
use rivulet_config::rules::{Action, Condition, Matcher, Network, Policy, Protocol};
use rivulet_core::tag::Tag;
use serde::Serialize;
use std::{collections::BTreeMap, net::IpAddr, sync::Arc};

pub(super) const UNREACHABLE: &str = "unreachable after unconditional rule";

/// Severity of a non-fatal static check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// Informational scope of a rule.
    Hint,
    /// A rule cannot be reached.
    Warning,
}
/// Static finding for a zero-based policy rule.
#[derive(Debug, Serialize)]
pub struct Diagnostic {
    /// Index in configuration order.
    pub rule: usize,
    /// Severity.
    pub level: Level,
    /// Human-readable description.
    pub message: &'static str,
}
/// Immutable policy snapshot. Cloning shares the indexes and executable rules.
#[derive(Clone, Debug)]
pub struct Table(pub(super) Arc<Compiled>);
/// A [`Table`] that is only remembered: it goes with its last user.
#[derive(Clone, Debug)]
pub struct WeakTable(std::sync::Weak<Compiled>);
impl WeakTable {
    /// The table, while somebody uses it.
    pub fn upgrade(&self) -> Option<Table> {
        self.0.upgrade().map(Table)
    }
}
#[derive(Debug, Default)]
pub(super) struct Compiled {
    node_rules: Option<Table>,
    pub rules: Vec<Row>,
    /// Values of the policy itself. Their fields are predicates.
    lists: Lists,
    /// Lists of rule sets, and the predicate that is their field 0.
    names: Vec<(Arc<Content>, usize)>,
    /// Of all names, when they are in more than a few lists.
    filter: Filter,
    destinations: Vec<(Arc<Content>, usize)>,
    sources: Vec<(Arc<Content>, usize)>,
    patterns: Patterns,
    mrs_domains: Vec<(Arc<Domains>, usize)>,
    mrs_ip: Vec<(Arc<IpRanges>, usize)>,
    pub fallback: Option<Action>,
    pub tailnets: Vec<crate::TailnetRule>,
    pub lan_rule: Option<LanRule>,
    pub sets: BTreeMap<Tag, RuleSet>,
    pub diagnostics: Vec<Diagnostic>,
    next_id: usize,
    pub selector: Selector,
    has_protocol: bool,
    has_process: bool,
    has_network_type: bool,
    has_wifi_ssid: bool,
}
/// The predicates that are field 0 of a rule set's lists.
struct Bases {
    names: usize,
    destinations: usize,
    sources: usize,
}
pub(super) const LISTED_NAMES: &str = "domain/domain_suffix";
pub(super) const LISTED_RANGES: &str = "ip_cidr";
#[derive(Debug)]
pub(super) enum LanRule {
    Route(Tag),
    Dns,
}

#[derive(Debug)]
pub(super) struct Row {
    pub destination_ip: bool,
    pub name: Option<String>,
    pub disabled: bool,
    pub resolve: bool,
    pub expr: Expr,
    pub action: Action,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Axis {
    Domain,
    Ip,
    Source,
}
#[derive(Debug)]
pub(super) enum Expr {
    All(Vec<Self>),
    Any(Vec<Self>),
    Choice(Vec<Self>, Box<Selector>),
    Not(Box<Self>),
    Shared(Arc<Self>),
    Lines(Box<LineRules>),
    Indexed(Axis, usize, &'static str),
    Plain(Matcher),
}
/// A rule set with one entry a line, of which any may hold.
#[derive(Debug)]
pub(super) struct LineRules {
    pub tag: Tag,
    pub content: Arc<Content>,
    /// The predicates of all entries that are names, and address ranges.
    pub names: Option<usize>,
    pub ranges: Option<usize>,
    /// Alternatives: the other entries.
    pub others: Expr,
}
impl LineRules {
    pub fn others(&self) -> &[Expr] {
        match &self.others {
            Expr::Any(parts) | Expr::Choice(parts, _) => parts,
            other => std::slice::from_ref(other),
        }
    }
}
fn group(mut parts: Vec<Expr>, all: bool) -> Expr {
    if parts.len() == 1 {
        parts.pop().unwrap()
    } else if all {
        Expr::All(parts)
    } else if parts.len() >= 16 {
        let mut selector = Selector::default();
        for (i, part) in parts.iter().enumerate() {
            selector.add(i, part, true);
        }
        selector.finish();
        Expr::Choice(parts, Box::new(selector))
    } else {
        Expr::Any(parts)
    }
}
impl Expr {
    // Every true result needs at least one of these positive indexed predicates.
    fn gates(&self) -> Option<Vec<(Axis, usize)>> {
        match self {
            Self::Indexed(axis, id, _) => Some(vec![(*axis, *id)]),
            Self::All(v) => v.iter().find_map(Self::gates),
            Self::Any(v) | Self::Choice(v, _) => v
                .iter()
                .map(Self::gates)
                .collect::<Option<Vec<_>>>()
                .map(|lists| lists.into_iter().flatten().collect()),
            Self::Shared(expr) => expr.gates(),
            Self::Lines(rules) => {
                let mut gates = rules.others.gates()?;
                gates.extend(rules.names.map(|id| (Axis::Domain, id)));
                gates.extend(rules.ranges.map(|id| (Axis::Ip, id)));
                Some(gates)
            }
            _ => None,
        }
    }
    fn has_protocol(&self) -> bool {
        match self {
            Self::Plain(Matcher::Protocol(_)) => true,
            Self::All(v) | Self::Any(v) | Self::Choice(v, _) => v.iter().any(Self::has_protocol),
            Self::Not(e) => e.has_protocol(),
            _ => false,
        }
    }
    fn has_process(&self) -> bool {
        match self {
            Self::Plain(
                Matcher::ProcessName(_) | Matcher::ProcessPath(_) | Matcher::PackageName(_),
            ) => true,
            Self::All(v) | Self::Any(v) | Self::Choice(v, _) => v.iter().any(Self::has_process),
            Self::Not(e) => e.has_process(),
            Self::Lines(rules) => rules.others.has_process(),
            Self::Shared(e) => e.has_process(),
            _ => false,
        }
    }
    fn has(&self, field: &impl Fn(&Matcher) -> bool) -> bool {
        match self {
            Self::Plain(m) => field(m),
            Self::All(v) | Self::Any(v) | Self::Choice(v, _) => v.iter().any(|e| e.has(field)),
            Self::Not(e) => e.has(field),
            Self::Lines(rules) => rules.others.has(field),
            Self::Shared(e) => e.has(field),
            Self::Indexed(..) => false,
        }
    }
    fn uses_ip(&self) -> bool {
        match self {
            Self::Indexed(Axis::Ip, ..) | Self::Plain(Matcher::IpIsPrivate(_)) => true,
            Self::All(v) | Self::Any(v) | Self::Choice(v, _) => v.iter().any(Self::uses_ip),
            Self::Not(e) => e.uses_ip(),
            Self::Lines(rules) => rules.ranges.is_some() || rules.others.uses_ip(),
            Self::Shared(e) => e.uses_ip(),
            _ => false,
        }
    }
    fn ip_only(&self) -> bool {
        match self {
            Self::Indexed(Axis::Ip, ..) | Self::Plain(Matcher::IpIsPrivate(_)) => true,
            Self::All(v) | Self::Any(v) | Self::Choice(v, _) => {
                !v.is_empty() && v.iter().all(Self::ip_only)
            }
            Self::Shared(e) => e.ip_only(),
            Self::Lines(rules) => {
                rules.names.is_none()
                    && rules.others().iter().all(Self::ip_only)
                    && (rules.ranges.is_some() || !rules.others().is_empty())
            }
            _ => false,
        }
    }
}
impl Table {
    /// Remembers this table without keeping it.
    pub fn downgrade(&self) -> WeakTable {
        WeakTable(Arc::downgrade(&self.0))
    }

    /// Whether the rule explicitly tests a destination address, including rule sets.
    pub fn rule_uses_ip(&self, rule: usize) -> bool {
        self.0.rules.get(rule).is_some_and(|row| row.destination_ip)
    }

    /// Compiles traffic rules and their explicit final target.
    pub fn traffic(policy: &Policy, sets: &BTreeMap<Tag, RuleSet>) -> Result<Self> {
        let tag = policy
            .fallback
            .as_ref()
            .ok_or_else(|| Error::new("missing route.final"))?;
        Self::compile(
            policy,
            sets,
            Some(Action::Route(tag.clone())),
            Some(LanRule::Route(Tag::new("direct").unwrap())),
        )
    }
    /// A traffic table that rejects requests until a managed profile is available.
    pub fn pending_managed() -> Self {
        Self::compile(
            &Policy {
                rules: Vec::new(),
                fallback: None,
            },
            &BTreeMap::new(),
            Some(Action::Reject(rivulet_config::rules::RejectMethod::Default)),
            None,
        )
        .expect("empty policy with a reject fallback")
    }
    /// Compiles DNS selection rules. An unconfigured DNS section has no fallback.
    pub fn dns(policy: &Policy, sets: &BTreeMap<Tag, RuleSet>) -> Result<Self> {
        let mut table = Self::compile(
            policy,
            sets,
            policy.fallback.clone().map(Action::Server),
            Some(LanRule::Dns),
        )?;
        let mut nodes = Policy {
            rules: Vec::new(),
            fallback: None,
        };
        for (i, rule) in policy.rules.iter().enumerate() {
            if !rule.disabled
                && let Some(condition) = outbound_branch(&rule.condition)
            {
                while nodes.rules.len() < i {
                    let mut skipped = policy.rules[nodes.rules.len()].clone();
                    skipped.disabled = true;
                    skipped.condition = Condition::Any(vec![]);
                    nodes.rules.push(skipped);
                }
                nodes.rules.push(rivulet_config::rules::Rule {
                    condition,
                    ..rule.clone()
                });
            }
        }
        let compiled = Arc::get_mut(&mut table.0).expect("new DNS table");
        // A catch-all in the ordinary policy cannot shadow an explicit node rule.
        compiled.diagnostics.retain(|d| {
            d.message != UNREACHABLE || nodes.rules.get(d.rule).is_none_or(|rule| rule.disabled)
        });
        compiled.node_rules = Some(Self::compile(&nodes, sets, None, None)?);
        Ok(table)
    }
    /// DNS rules whose matching branch explicitly requests outbound-origin queries.
    pub fn node_rules(&self) -> &Table {
        self.0.node_rules.as_ref().expect("compiled DNS table")
    }
    /// Whether local destinations have an inferred default.
    pub fn has_lan_default(&self) -> bool {
        self.0.lan_rule.is_some()
    }
    /// The `name` of a rule, by zero-based index.
    pub fn rule_name(&self, rule: usize) -> Option<&str> {
        self.0.rules.get(rule)?.name.as_deref()
    }
    /// Whether any enabled rule can request a process lookup.
    pub fn has_process(&self) -> bool {
        self.0.has_process
    }
    /// Whether any enabled rule depends on the network the device is on.
    pub fn has_current_network(&self) -> bool {
        self.0.has_network_type || self.0.has_wifi_ssid
    }
    /// Whether any enabled rule depends on the name of the Wi-Fi network.
    pub fn has_wifi_ssid(&self) -> bool {
        self.0.has_wifi_ssid
    }
    /// Whether any enabled rule can request application protocol sniffing.
    pub fn has_protocol(&self) -> bool {
        self.0.has_protocol
    }
    /// Whether any enabled rule has a condition on this application protocol.
    pub fn mentions_protocol(&self, protocol: Protocol) -> bool {
        self.0.rules.iter().any(|row| {
            !row.disabled
                && row
                    .expr
                    .has(&|m| matches!(m, Matcher::Protocol(v) if v.contains(&protocol)))
        })
    }
    /// Returns the findings generated while compiling this snapshot.
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.0.diagnostics
    }
    fn compile(
        policy: &Policy,
        sets: &BTreeMap<Tag, RuleSet>,
        fallback: Option<Action>,
        lan_rule: Option<LanRule>,
    ) -> Result<Self> {
        let mut t = Compiled {
            fallback,
            lan_rule,
            ..Default::default()
        };
        let mut compiled_sets = BTreeMap::new();
        let mut unreachable = false;
        for (i, r) in policy.rules.iter().enumerate() {
            let expr = t
                .condition(&r.condition, sets, &mut compiled_sets)
                .map_err(|e| e.at(format!("rule {i}")))?;
            if unreachable
                && !t.lan_rule.as_ref().is_some_and(|kind| {
                    crate::lan::Scope::Lan.mentions(r, matches!(kind, LanRule::Route(_)), sets)
                })
            {
                t.diagnostics.push(Diagnostic {
                    rule: i,
                    level: Level::Warning,
                    message: UNREACHABLE,
                });
            }
            if excludes(&r.condition) {
                t.diagnostics.push(Diagnostic {
                    rule: i,
                    level: Level::Warning,
                    message: "its network and ip_protocol conditions exclude each other, so this rule never matches",
                });
            }
            if !r.resolve && expr.ip_only() {
                t.diagnostics.push(Diagnostic {
                    rule: i,
                    level: Level::Hint,
                    message: "this rule applies only to IP targets",
                })
            }
            if !r.disabled {
                t.has_protocol |= expr.has_protocol();
                t.has_process |= expr.has_process();
                t.has_network_type |= expr.has(&|m| matches!(m, Matcher::NetworkType(_)));
                t.has_wifi_ssid |= expr.has(&|m| matches!(m, Matcher::WifiSsid(_)));
                unreachable |= matches!(&expr,Expr::All(parts) if parts.is_empty());
                t.selector.add(i, &expr, r.resolve);
            }
            t.rules.push(Row {
                destination_ip: expr.uses_ip(),
                name: r.name.clone(),
                disabled: r.disabled,
                resolve: r.resolve,
                action: r.action.clone(),
                expr,
            });
        }
        t.selector.finish();
        t.lists.finish();
        t.names.retain(|(set, _)| !set.lists.names.is_empty());
        if t.names.len() > 3 {
            let sets = t.names.iter().map(|(set, _)| &set.lists.names);
            t.filter = Filter::new(sets.chain([&t.lists.names]));
        }
        t.patterns.finish()?;
        Ok(Self(Arc::new(t)))
    }
}
// An OR branch cannot opt unrelated alternatives into node resolution.
fn outbound_branch(condition: &Condition) -> Option<Condition> {
    use rivulet_config::rules::Origin;
    match condition {
        Condition::Field(Matcher::Origin(origins)) if origins.contains(&Origin::Outbound) => {
            Some(condition.clone())
        }
        Condition::Any(children) => {
            let branches: Vec<_> = children.iter().filter_map(outbound_branch).collect();
            (!branches.is_empty()).then_some(Condition::Any(branches))
        }
        Condition::All(children) => {
            if children.iter().any(|c| matches!(c, Condition::Field(Matcher::Origin(origins)) if origins.contains(&Origin::Outbound))) {
                return Some(condition.clone());
            }
            let branches: Vec<_> = children.iter().filter_map(outbound_branch).collect();
            (!branches.is_empty())
                .then(|| Condition::All(vec![condition.clone(), Condition::Any(branches)]))
        }
        _ => None,
    }
}
impl Compiled {
    pub fn domain_hits(&self, name: &str, hits: &mut Vec<usize>) {
        let listed = !self.names.is_empty() || !self.lists.names.is_empty();
        let levels = levels(name).take_while(|_| listed);
        for level in levels.filter(|level| self.filter.passes(*level)) {
            self.lists.names.find(level, |id| hits.push(id as usize));
            for (set, base) in &self.names {
                let names = &set.lists.names;
                names.find(level, |field| hits.push(base + field as usize));
            }
        }
        self.patterns.lookup(name, hits);
        hits.extend(
            self.mrs_domains
                .iter()
                .filter_map(|(domains, id)| domains.contains(name).then_some(*id)),
        );
    }
    pub fn destination_hits(&self, ip: IpAddr, hits: &mut Vec<usize>) {
        self.lists
            .destinations
            .find(ip, |id| hits.push(id as usize));
        for (set, base) in &self.destinations {
            let ranges = &set.lists.destinations;
            ranges.find(ip, |field| hits.push(base + field as usize));
        }
        hits.extend(
            self.mrs_ip
                .iter()
                .filter_map(|(ranges, id)| ranges.contains(ip).then_some(*id)),
        );
    }
    pub fn source_hits(&self, ip: IpAddr, hits: &mut Vec<usize>) {
        self.lists.sources.find(ip, |id| hits.push(id as usize));
        for (set, base) in &self.sources {
            let ranges = &set.lists.sources;
            ranges.find(ip, |field| hits.push(base + field as usize));
        }
    }
    fn condition(
        &mut self,
        c: &Condition,
        sets: &BTreeMap<Tag, RuleSet>,
        cache: &mut BTreeMap<Tag, Arc<Expr>>,
    ) -> Result<Expr> {
        Ok(match c {
            Condition::Field(Matcher::RuleSet(tags)) => {
                let mut parts = Vec::new();
                for tag in tags {
                    let e = match cache.get(tag) {
                        Some(e) => Arc::clone(e),
                        None => {
                            let set = sets
                                .get(tag)
                                .ok_or_else(|| Error::new(format!("missing rule set {tag}")))?;
                            let e = Arc::new(self.import_set(tag, set).map_err(|e| e.at(tag))?);
                            self.sets.insert(tag.clone(), set.clone());
                            cache.insert(tag.clone(), e.clone());
                            e
                        }
                    };
                    parts.push(Expr::Shared(e));
                }
                group(parts, false)
            }
            Condition::Field(f) => self.field(f)?,
            Condition::All(v) | Condition::Any(v) => group(
                v.iter()
                    .map(|e| self.condition(e, sets, cache))
                    .collect::<Result<_>>()?,
                matches!(c, Condition::All(_)),
            ),
            Condition::Not(v) => Expr::Not(Box::new(self.condition(v, sets, cache)?)),
        })
    }
    fn import_set(&mut self, tag: &Tag, set: &RuleSet) -> Result<Expr> {
        let content = &set.0;
        let mut base = |lists: &mut Vec<_>, fields: usize| {
            let base = self.next_id;
            if fields != 0 {
                lists.push((content.clone(), base));
                self.next_id += fields;
            }
            base
        };
        let lists = &content.lists;
        let bases = Bases {
            names: base(&mut self.names, lists.names.fields()),
            destinations: base(&mut self.destinations, lists.destinations.fields()),
            sources: base(&mut self.sources, lists.sources.fields()),
        };
        let Some(lines) = &content.lines else {
            return self.import(&content.expr, &bases);
        };
        let SetExpr::Any(others) = &content.expr else {
            return Err(Error::new("a list without its entries"));
        };
        let others = others
            .iter()
            .enumerate()
            .map(|(i, e)| {
                self.import(e, &bases)
                    .map_err(|e| e.at(format!("line {}", lines.other(i))))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Expr::Lines(Box::new(LineRules {
            tag: tag.clone(),
            content: content.clone(),
            names: lines.has_names().then_some(bases.names),
            ranges: lines.has_ranges().then_some(bases.destinations),
            others: match others.len() {
                1 => Expr::Any(others),
                _ => group(others, false),
            },
        })))
    }
    fn import(&mut self, e: &SetExpr, bases: &Bases) -> Result<Expr> {
        Ok(match e {
            SetExpr::All(v) | SetExpr::Any(v) => group(
                v.iter()
                    .enumerate()
                    .map(|(i, p)| self.import(p, bases).map_err(|e| e.at(i)))
                    .collect::<Result<_>>()?,
                matches!(e, SetExpr::All(_)),
            ),
            SetExpr::Not(v) => Expr::Not(Box::new(self.import(v, bases)?)),
            SetExpr::Field(f) => self.field(f)?,
            SetExpr::Names(field) => {
                Expr::Indexed(Axis::Domain, bases.names + *field as usize, LISTED_NAMES)
            }
            SetExpr::Ranges {
                source: true,
                field,
            } => Expr::Indexed(
                Axis::Source,
                bases.sources + *field as usize,
                "source_ip_cidr",
            ),
            SetExpr::Ranges {
                source: false,
                field,
            } => Expr::Indexed(
                Axis::Ip,
                bases.destinations + *field as usize,
                LISTED_RANGES,
            ),
            SetExpr::MrsDomains(domains) => {
                let id = self.id();
                self.mrs_domains.push((domains.clone(), id));
                Expr::Indexed(Axis::Domain, id, "domain/domain_suffix/domain_wildcard")
            }
            SetExpr::MrsIp(ranges) => {
                let id = self.id();
                self.mrs_ip.push((ranges.clone(), id));
                Expr::Indexed(Axis::Ip, id, LISTED_RANGES)
            }
        })
    }
    fn id(&mut self) -> usize {
        let id = self.next_id;
        self.next_id += 1;
        id
    }
    fn names<S: AsRef<str>>(
        &mut self,
        names: impl IntoIterator<Item = S>,
        kind: HostKind,
        label: &'static str,
    ) -> Result<Expr> {
        let id = self.id();
        for name in names {
            let list = &mut self.lists.names;
            list.insert(name.as_ref(), kind, id as u32, &mut Room::new(usize::MAX))?;
        }
        Ok(Expr::Indexed(Axis::Domain, id, label))
    }
    fn field(&mut self, f: &Matcher) -> Result<Expr> {
        Ok(match f {
            Matcher::Domain(names) => {
                let names = names.iter().map(|s| s.as_str());
                self.names(names, HostKind::Exact, "domain")?
            }
            Matcher::DomainSuffix(names) => {
                let names = names
                    .iter()
                    .map(|s| s.trim_matches('.').to_ascii_lowercase());
                self.names(names, HostKind::Suffix, "domain_suffix")?
            }
            Matcher::DomainKeyword(v) => {
                let id = self.id();
                for word in v {
                    self.patterns.keyword(word.clone(), id)
                }
                Expr::Indexed(Axis::Domain, id, "domain_keyword")
            }
            Matcher::DomainRegex(v) => {
                crate::pattern::validate(v)?;
                let id = self.id();
                for pattern in v {
                    self.patterns.regex(pattern.clone(), id)
                }
                Expr::Indexed(Axis::Domain, id, "domain_regex")
            }
            Matcher::DomainWildcard(v) => {
                let id = self.id();
                for glob in v {
                    self.patterns.regex(crate::pattern::wildcard(glob), id);
                }
                Expr::Indexed(Axis::Domain, id, "domain_wildcard")
            }
            Matcher::IpCidr(v) | Matcher::SourceIpCidr(v) => {
                let id = self.id();
                let (ranges, expr) = if matches!(f, Matcher::SourceIpCidr(_)) {
                    let expr = Expr::Indexed(Axis::Source, id, "source_ip_cidr");
                    (&mut self.lists.sources, expr)
                } else {
                    let expr = Expr::Indexed(Axis::Ip, id, LISTED_RANGES);
                    (&mut self.lists.destinations, expr)
                };
                for net in v {
                    let (lo, hi) = (net.network(), net.broadcast());
                    ranges.insert(lo, hi, id as u32, &mut Room::new(usize::MAX))?;
                }
                expr
            }
            _ => Expr::Plain(f.clone()),
        })
    }
}

// A disjunction or first-match table needs only children whose necessary indexed
// predicates matched, plus children which might still match after an observation.
#[derive(Default, Debug)]
pub(super) struct Selector {
    subscribers: Vec<(usize, usize)>,
    unindexed: Vec<usize>,
    pending_domain: Vec<usize>,
    pending_ip: Vec<usize>,
}
impl Selector {
    fn add(&mut self, i: usize, expr: &Expr, resolve: bool) {
        if let Some(gates) = expr.gates() {
            let mut domain = false;
            let mut ip = false;
            for (axis, id) in gates {
                domain |= axis == Axis::Domain;
                ip |= axis == Axis::Ip;
                self.subscribers.push((id, i));
            }
            if domain {
                self.pending_domain.push(i)
            }
            if ip && resolve {
                self.pending_ip.push(i)
            }
        } else {
            self.unindexed.push(i)
        }
    }
    fn finish(&mut self) {
        self.subscribers.sort_unstable();
        self.subscribers.dedup();
    }
    // `disputed` holds predicates that might still hold once a disagreement is settled.
    pub fn select(
        &self,
        hits: &[usize],
        disputed: &[usize],
        domain: bool,
        ip: bool,
        out: &mut Vec<usize>,
    ) {
        out.clear();
        out.extend_from_slice(&self.unindexed);
        for ids in [hits, disputed] {
            for &id in ids {
                let start = self.subscribers.partition_point(|(k, _)| *k < id);
                out.extend(
                    self.subscribers[start..]
                        .iter()
                        .take_while(|(k, _)| *k == id)
                        .map(|(_, i)| i),
                );
            }
        }
        if domain {
            out.extend_from_slice(&self.pending_domain)
        }
        if ip {
            out.extend_from_slice(&self.pending_ip)
        }
        out.sort_unstable();
        out.dedup();
    }
}

/// Whether a conjunction requires a `network` and an `ip_protocol` no flow
/// has together: TCP is protocol 6, UDP 17, ICMP 1 or 58, and flows of the
/// other protocols match no `network` condition.
fn excludes(condition: &Condition) -> bool {
    let Condition::All(parts) = condition else {
        return false;
    };
    let fields = |pick: &dyn Fn(&Matcher) -> bool| {
        parts
            .iter()
            .filter_map(|p| match p {
                Condition::Field(m) if pick(m) => Some(m),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let networks = fields(&|m| matches!(m, Matcher::Network(_)));
    let protocols = fields(&|m| matches!(m, Matcher::IpProtocol(_)));
    networks.iter().any(|n| {
        let Matcher::Network(networks) = n else {
            return false;
        };
        protocols.iter().any(|p| {
            let Matcher::IpProtocol(protocols) = p else {
                return false;
            };
            !protocols.iter().any(|&protocol| {
                networks.iter().any(|n| {
                    matches!(
                        (n, protocol),
                        (Network::Tcp, 6) | (Network::Udp, 17) | (Network::Icmp, 1 | 58)
                    )
                })
            })
        })
    })
}
