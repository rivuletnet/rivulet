//! Rules that can never match because an earlier rule always matches first.
//!
//! The check is conservative: a rule is reported only when its condition
//! provably implies an earlier enabled rule's condition, judged field by
//! field (a domain suffix inside a shorter one, a port inside a range, a
//! set of alternatives inside a larger one, a conjunction with more
//! fields), with rule-set contents taken into account. Anything it cannot
//! decide counts as "not implied", so it can miss shadowed rules but never
//! reports one that can still match.
use crate::{
    RuleSet, Table,
    index::{HostKind, levels},
    lan::{self, Scope},
    set::{Content, SetExpr},
};
use rivulet_config::rules::{Condition, Matcher, Network, Origin, Policy};
use rivulet_core::tag::Tag;
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    net::IpAddr,
    rc::Rc,
    sync::Arc,
};

/// A rule an earlier rule always matches first. Indexes are zero-based.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct Shadowed {
    /// The rule that never matches.
    pub rule: usize,
    /// The first earlier rule that matches whenever it would.
    pub by: usize,
}

/// The enabled rules of `policy` that an earlier enabled rule always
/// matches first, with the first such rule. Rules after an unconditional
/// rule are left to the compiler's "unreachable" warning.
pub fn shadowed(policy: &Policy, sets: &BTreeMap<Tag, RuleSet>) -> Vec<Shadowed> {
    check(policy, sets, true, false)
}

impl Table {
    /// Shadowed rules under this table's local and endpoint defaults.
    pub fn shadowed(&self, policy: &Policy) -> Vec<Shadowed> {
        check(
            policy,
            &self.0.sets,
            matches!(self.0.lan_rule, Some(crate::compile::LanRule::Route(_))),
            !self.tailnets().is_empty(),
        )
    }
}

fn check(
    policy: &Policy,
    sets: &BTreeMap<Tag, RuleSet>,
    traffic: bool,
    endpoints: bool,
) -> Vec<Shadowed> {
    let mut cache = BTreeMap::new();
    let norms: Vec<Norm> = policy
        .rules
        .iter()
        .map(|r| norm(&r.condition, sets, &mut cache))
        .collect();
    // Inferred destinations have a second necessary condition: the rule must
    // name the original target. Compare that separately from the ordinary
    // predicates. An IP and a recovered name may both occur in the latter.
    let mut targets = HashMap::new();
    let mut covers = |i: usize, j: usize| {
        for scope in [Scope::Lan, Scope::AnyEndpoint]
            .into_iter()
            .take(if endpoints { 2 } else { 1 })
        {
            let local = matches!(scope, Scope::Lan);
            for index in [j, i] {
                let rule = &policy.rules[index];
                targets.entry((index, local)).or_insert_with(|| {
                    if !scope.mentions(rule, traffic, sets) {
                        return None;
                    }
                    let mut parts = Vec::new();
                    lan::positive(&rule.condition, true, &mut |m| {
                        if scope.field(m, traffic)
                            || matches!(m, Matcher::RuleSet(_)) && lan::blocks(&rule.action)
                        {
                            parts.push(matcher(m, sets, &mut cache));
                        }
                        false
                    });
                    Some(alternatives(parts.into_iter()))
                });
            }
            if let Some(later) = &targets[&(j, local)]
                && !targets[&(i, local)].as_ref().is_some_and(|earlier| {
                    implies(
                        later,
                        earlier,
                        Flags {
                            implying: false,
                            implied: false,
                            target_only: true,
                        },
                    )
                })
            {
                return false;
            }
        }
        true
    };
    let mut found = Vec::new();
    // Comparing every pair takes too long for the thousands of names some
    // providers list one a rule, so those are looked up.
    let mut named = Named::default();
    let mut others = Vec::new();
    for (j, later) in policy.rules.iter().enumerate() {
        if later.disabled || norms[j].unconditional() {
            continue;
        }
        let mut matches_first = |i: &usize| {
            let flags = Flags {
                implying: later.resolve,
                implied: policy.rules[*i].resolve,
                target_only: false,
            };
            implies(&norms[j], &norms[*i], flags) && covers(*i, j)
        };
        let named_first = named
            .candidates(&norms[j])
            .into_iter()
            .find(&mut matches_first);
        let limit = named_first.unwrap_or(j);
        let earlier = others.iter().copied().take_while(|i| *i < limit);
        if let Some(by) = earlier.into_iter().find(matches_first).or(named_first) {
            found.push(Shadowed { rule: j, by });
        }
        if !named.insert(j, &norms[j]) {
            others.push(j);
        }
    }
    found
}

/// Earlier rules that only list names and plain values, by each of them.
#[derive(Default)]
struct Named {
    exact: HashMap<String, Vec<usize>>,
    suffix: HashMap<String, Vec<usize>>,
    below: HashMap<String, Vec<usize>>,
    values: HashMap<(&'static str, String), Vec<usize>>,
}
impl Named {
    /// Takes the rule, if it is such a one.
    fn insert(&mut self, rule: usize, norm: &Norm) -> bool {
        let Norm::Any(any) = norm else { return false };
        let plain = |atom: &Atom| {
            use Atom::{Below, Exact, Suffix, Value};
            matches!(atom, Exact(_) | Suffix(_) | Below(_) | Value(..))
        };
        if !any.names.is_empty() || !any.rest.is_empty() || !any.atoms.iter().all(plain) {
            return false;
        }
        for atom in &any.atoms {
            let rules = match atom {
                Atom::Exact(name) => self.exact.entry(name.clone()).or_default(),
                Atom::Suffix(name) => self.suffix.entry(name.clone()).or_default(),
                Atom::Below(name) => self.below.entry(name.clone()).or_default(),
                Atom::Value(kind, value) => self.values.entry((kind, value.clone())).or_default(),
                _ => unreachable!("checked above"),
            };
            rules.push(rule);
        }
        true
    }

    /// The rules `later` may imply, in order: such a rule can only be
    /// implied through one of its atoms.
    fn candidates(&self, later: &Norm) -> Vec<usize> {
        let mut atoms = Vec::new();
        witnesses(later, &mut atoms);
        let mut found = Vec::new();
        for atom in &atoms {
            // As `Index::covers` looks them up.
            let (name, itself) = match atom {
                Atom::Exact(name) => {
                    found.extend(self.exact.get(name).into_iter().flatten());
                    (name, false)
                }
                Atom::Suffix(name) => (name, false),
                Atom::Below(name) => (name, true),
                Atom::Value(kind, value) => {
                    let rules = self.values.get(&(*kind, value.clone()));
                    found.extend(rules.into_iter().flatten());
                    continue;
                }
                _ => continue,
            };
            for (up, name) in chain(name).enumerate() {
                found.extend(self.suffix.get(name).into_iter().flatten());
                if itself || up > 0 {
                    found.extend(self.below.get(name).into_iter().flatten());
                }
            }
        }
        found.sort_unstable();
        found.dedup();
        found
    }
}

/// Atoms of which one at least must imply whatever `norm` implies: of
/// alternatives all do, so any one will do; of a conjunction one part does.
fn witnesses(norm: &Norm, out: &mut Vec<Atom>) {
    match norm {
        Norm::All(parts) => parts.iter().for_each(|part| witnesses(part, out)),
        Norm::Any(any) => {
            let listed = || any.names.iter().find_map(|names| names.atoms().next());
            if let Some(atom) = any.atoms.first().cloned().or_else(listed) {
                out.push(atom);
            } else if let Some(part) = any.rest.first() {
                witnesses(part, out);
            }
        }
        Norm::Not(_) | Norm::Opaque => {}
    }
}

/// Whether each side resolves domain targets for its IP conditions.
#[derive(Clone, Copy)]
struct Flags {
    /// The implying side (the later rule, until a negation swaps sides).
    implying: bool,
    /// The implied side.
    implied: bool,
    /// Only the original destination can prove eligibility for a default.
    target_only: bool,
}
impl Flags {
    /// Whether a destination IP condition of the implying side can imply
    /// one of the implied side: the implied side resolves domain targets
    /// whenever the implying side does.
    fn ip(self) -> bool {
        self.implied || !self.implying
    }
    fn swap(self) -> Self {
        Self {
            implying: self.implied,
            implied: self.implying,
            ..self
        }
    }
}

/// A condition in a form the implication works on.
enum Norm {
    /// Every part holds.
    All(Vec<Norm>),
    /// One of the alternatives holds.
    Any(Rc<AnyOf>),
    /// The inner condition does not hold.
    Not(Box<Norm>),
    /// Unknown content, such as a rule set that is not loaded (an empty
    /// set is indistinguishable from one not downloaded yet).
    Opaque,
}
impl Norm {
    fn unconditional(&self) -> bool {
        matches!(self, Norm::All(parts) if parts.is_empty())
    }
}

/// Alternatives: single-valued conditions, indexed for lookups, and
/// composite ones.
#[derive(Default)]
struct AnyOf {
    atoms: Vec<Atom>,
    names: Vec<Listed>,
    rest: Vec<Norm>,
    index: Index,
}

/// Fields of a rule set's names, which may be many and stay where they are.
#[derive(Clone)]
struct Listed {
    set: Arc<Content>,
    /// Sorted.
    fields: Vec<u32>,
}
impl Listed {
    fn has(&self, field: u32) -> bool {
        self.fields.binary_search(&field).is_ok()
    }
    fn atoms(&self) -> impl Iterator<Item = Atom> {
        let listed = self.set.lists.names.iter();
        listed.filter(|name| self.has(name.field)).map(|name| {
            let text = lower(name.text());
            match name.kind {
                HostKind::Exact => Atom::Exact(text),
                HostKind::Suffix => Atom::Suffix(text),
                HostKind::Subdomain => Atom::Below(text),
            }
        })
    }
    /// As [`Index::covers`].
    fn covers(&self, atom: &Atom) -> bool {
        let (name, itself): (_, &[HostKind]) = match atom {
            Atom::Exact(n) => (n, &[HostKind::Exact, HostKind::Suffix]),
            Atom::Suffix(n) => (n, &[HostKind::Suffix]),
            Atom::Below(n) => (n, &[HostKind::Suffix, HostKind::Subdomain]),
            _ => return false,
        };
        let above = [HostKind::Suffix, HostKind::Subdomain];
        let mut covered = false;
        for (hash, name, whole) in levels(name) {
            let names = &self.set.lists.names;
            names.listing(hash, name, |field, kind| {
                let kinds = if whole { itself } else { &above };
                covered |= kinds.contains(&kind) && self.has(field);
            });
        }
        covered
    }
}
/// Fields of the same rule set together.
fn together(names: Vec<Listed>) -> Vec<Listed> {
    let mut out: Vec<Listed> = Vec::new();
    for listed in names {
        match out.iter_mut().find(|l| Arc::ptr_eq(&l.set, &listed.set)) {
            Some(known) => known.fields.extend(listed.fields),
            None => out.push(listed),
        }
    }
    for listed in &mut out {
        listed.fields.sort_unstable();
        listed.fields.dedup();
    }
    out
}

/// One single-valued condition.
#[derive(Clone, Debug)]
enum Atom {
    Exact(String),
    /// The name and every name below it.
    Suffix(String),
    /// Only names below it (a rule-set suffix with a leading dot).
    Below(String),
    Keyword(String),
    Regex(String),
    Wildcard(String),
    Ip {
        source: bool,
        lo: IpKey,
        hi: IpKey,
    },
    Private {
        source: bool,
        value: bool,
    },
    Port {
        source: bool,
        lo: u16,
        hi: u16,
    },
    /// Equality on a fact such as the network, the inbound or the mode.
    Value(&'static str, String),
}

/// An address as its family and number, so ranges of different families
/// never overlap.
type IpKey = (u8, u128);

#[derive(Default)]
struct Index {
    exact: HashSet<String>,
    suffix: HashSet<String>,
    below: HashSet<String>,
    keywords: Vec<String>,
    regexes: HashSet<String>,
    wildcards: HashSet<String>,
    /// Merged, sorted address intervals: destination and source.
    ips: [Vec<(IpKey, IpKey)>; 2],
    ports: [Vec<(u16, u16)>; 2],
    private: HashSet<(bool, bool)>,
    values: HashSet<(&'static str, String)>,
}

fn ip_key(ip: IpAddr) -> IpKey {
    match ip {
        IpAddr::V4(v4) => (4, u128::from(u32::from(v4))),
        IpAddr::V6(v6) => (6, u128::from(v6)),
    }
}

/// Merges overlapping and adjacent intervals.
fn merge<T: Copy + Ord>(mut v: Vec<(T, T)>, next: impl Fn(T) -> Option<T>) -> Vec<(T, T)> {
    v.sort_unstable();
    let mut out: Vec<(T, T)> = Vec::with_capacity(v.len());
    for (lo, hi) in v {
        if let Some(last) = out.last_mut()
            && (lo <= last.1 || next(last.1) == Some(lo))
        {
            last.1 = last.1.max(hi);
            continue;
        }
        out.push((lo, hi));
    }
    out
}
fn inside<T: Copy + Ord>(merged: &[(T, T)], lo: T, hi: T) -> bool {
    let i = merged.partition_point(|(_, h)| *h < lo);
    merged.get(i).is_some_and(|(l, h)| *l <= lo && hi <= *h)
}

impl AnyOf {
    fn new(atoms: Vec<Atom>, names: Vec<Listed>, rest: Vec<Norm>) -> Self {
        let mut index = Index::default();
        let mut ips = [Vec::new(), Vec::new()];
        let mut ports = [Vec::new(), Vec::new()];
        for atom in &atoms {
            match atom {
                Atom::Exact(n) => {
                    index.exact.insert(n.clone());
                }
                Atom::Suffix(n) => {
                    index.suffix.insert(n.clone());
                }
                Atom::Below(n) => {
                    index.below.insert(n.clone());
                }
                Atom::Keyword(k) => index.keywords.push(k.clone()),
                Atom::Regex(r) => {
                    index.regexes.insert(r.clone());
                }
                Atom::Wildcard(w) => {
                    index.wildcards.insert(w.clone());
                }
                Atom::Ip { source, lo, hi } => ips[usize::from(*source)].push((*lo, *hi)),
                Atom::Private { source, value } => {
                    index.private.insert((*source, *value));
                }
                Atom::Port { source, lo, hi } => ports[usize::from(*source)].push((*lo, *hi)),
                Atom::Value(kind, v) => {
                    index.values.insert((kind, v.clone()));
                }
            }
        }
        let next_ip = |(f, n): IpKey| n.checked_add(1).map(|n| (f, n));
        index.ips = ips.map(|v| merge(v, next_ip));
        index.ports = ports.map(|v| merge(v, |p: u16| p.checked_add(1)));
        Self {
            atoms,
            names: together(names),
            rest,
            index,
        }
    }
    fn is_empty(&self) -> bool {
        self.atoms.is_empty()
            && self.rest.is_empty()
            && self.names.iter().all(|l| l.atoms().next().is_none())
    }
}

/// The name and the names it is below, longest first.
fn chain(name: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(name), |n| n.split_once('.').map(|(_, rest)| rest))
}

impl Index {
    /// Whether one of the indexed alternatives holds whenever `atom` does.
    fn covers(&self, atom: &Atom, flags: Flags) -> bool {
        let keyword_in = |s: &str| self.keywords.iter().any(|k| s.contains(k.as_str()));
        match atom {
            Atom::Exact(n) => {
                self.exact.contains(n)
                    || chain(n).any(|s| self.suffix.contains(s))
                    || chain(n).skip(1).any(|s| self.below.contains(s))
                    || keyword_in(n)
            }
            Atom::Suffix(s) => {
                chain(s).any(|t| self.suffix.contains(t))
                    || chain(s).skip(1).any(|t| self.below.contains(t))
                    || keyword_in(s)
            }
            Atom::Below(s) => {
                chain(s).any(|t| self.suffix.contains(t) || self.below.contains(t)) || keyword_in(s)
            }
            Atom::Keyword(k) => keyword_in(k),
            Atom::Regex(r) => self.regexes.contains(r),
            Atom::Wildcard(w) => self.wildcards.contains(w),
            Atom::Ip { source, lo, hi } => {
                (*source || flags.ip()) && inside(&self.ips[usize::from(*source)], *lo, *hi)
            }
            Atom::Private { source, value } => {
                (*source || flags.ip()) && self.private.contains(&(*source, *value))
            }
            Atom::Port { source, lo, hi } => inside(&self.ports[usize::from(*source)], *lo, *hi),
            Atom::Value(kind, v) => self.values.contains(&(*kind, v.clone())),
        }
    }
}

/// Whether `b` holding implies `a` holding.
fn implies(b: &Norm, a: &Norm, flags: Flags) -> bool {
    if let Norm::All(parts) = a {
        return parts.iter().all(|p| implies(b, p, flags));
    }
    match b {
        Norm::Opaque => false,
        Norm::Any(any) => {
            !any.is_empty()
                && any.atoms.iter().all(|x| atom_implies(x, a, flags))
                && any
                    .names
                    .iter()
                    .all(|l| l.atoms().all(|x| atom_implies(&x, a, flags)))
                && any.rest.iter().all(|r| implies(r, a, flags))
        }
        Norm::All(parts) => parts.iter().any(|p| implies(p, a, flags)),
        Norm::Not(_) if flags.target_only => false,
        Norm::Not(inner_b) => match a {
            // The contrapositive: `a`'s inner condition implies `b`'s. The
            // sides swap, and so does which one must resolve.
            Norm::Not(inner_a) => implies(inner_a, inner_b, flags.swap()),
            Norm::Any(any) => any.rest.iter().any(|r| implies(b, r, flags)),
            _ => false,
        },
    }
}

fn atom_implies(x: &Atom, a: &Norm, flags: Flags) -> bool {
    // A mixed rule set can match through the port or source of a different
    // entry. That does not prove the earlier set covers this destination.
    if flags.target_only
        && matches!(
            x,
            Atom::Port { .. }
                | Atom::Ip { source: true, .. }
                | Atom::Private { source: true, .. }
                | Atom::Value(_, _)
        )
        && !matches!(x, Atom::Value("preferred_by", _))
    {
        return false;
    }
    match a {
        Norm::All(parts) => parts.iter().all(|p| atom_implies(x, p, flags)),
        Norm::Any(any) => {
            any.index.covers(x, flags)
                || any.names.iter().any(|l| l.covers(x))
                || any.rest.iter().any(|r| atom_implies(x, r, flags))
        }
        Norm::Not(_) | Norm::Opaque => false,
    }
}

fn any(atoms: Vec<Atom>) -> Norm {
    Norm::Any(Rc::new(AnyOf::new(atoms, Vec::new(), Vec::new())))
}

fn lower(s: &str) -> String {
    s.to_ascii_lowercase()
}

fn matcher(m: &Matcher, sets: &BTreeMap<Tag, RuleSet>, cache: &mut SetCache) -> Norm {
    let value = |kind: &'static str, v: &str| Atom::Value(kind, v.to_owned());
    let ip = |source: bool, net: &ipnet::IpNet| Atom::Ip {
        source,
        lo: ip_key(net.network()),
        hi: ip_key(net.broadcast()),
    };
    let ports = |source: bool, v: &[u16]| {
        v.iter()
            .map(|&p| Atom::Port {
                source,
                lo: p,
                hi: p,
            })
            .collect()
    };
    let ranges = |source: bool, v: &[std::ops::RangeInclusive<u16>]| {
        v.iter()
            .map(|r| Atom::Port {
                source,
                lo: *r.start(),
                hi: *r.end(),
            })
            .collect()
    };
    any(match m {
        Matcher::Domain(v) => v.iter().map(|d| Atom::Exact(lower(d.as_str()))).collect(),
        Matcher::DomainSuffix(v) => v
            .iter()
            .map(|s| Atom::Suffix(lower(s.trim_matches('.'))))
            .collect(),
        Matcher::DomainKeyword(v) => v.iter().map(|k| Atom::Keyword(k.clone())).collect(),
        Matcher::DomainRegex(v) => v.iter().map(|r| Atom::Regex(r.clone())).collect(),
        Matcher::DomainWildcard(v) => v.iter().map(|w| Atom::Wildcard(w.clone())).collect(),
        Matcher::IpCidr(v) => v.iter().map(|n| ip(false, n)).collect(),
        Matcher::SourceIpCidr(v) => v.iter().map(|n| ip(true, n)).collect(),
        Matcher::IpIsPrivate(b) => vec![Atom::Private {
            source: false,
            value: *b,
        }],
        Matcher::SourceIpIsPrivate(b) => vec![Atom::Private {
            source: true,
            value: *b,
        }],
        Matcher::Port(v) => ports(false, v),
        Matcher::SourcePort(v) => ports(true, v),
        Matcher::PortRange(v) => ranges(false, v),
        Matcher::SourcePortRange(v) => ranges(true, v),
        Matcher::Network(v) => v
            .iter()
            .map(|n| {
                value(
                    "network",
                    match n {
                        Network::Tcp => "tcp",
                        Network::Udp => "udp",
                        Network::Icmp => "icmp",
                    },
                )
            })
            .collect(),
        Matcher::Origin(v) => v
            .iter()
            .map(|o| {
                value(
                    "origin",
                    match o {
                        Origin::Hijack => "hijack",
                        Origin::Route => "route",
                        Origin::Outbound => "outbound",
                    },
                )
            })
            .collect(),
        Matcher::Protocol(v) => v.iter().map(|p| value("protocol", p.as_str())).collect(),
        Matcher::ProcessName(v) => v.values.iter().map(|s| value("process_name", s)).collect(),
        Matcher::ProcessPath(v) => v.values.iter().map(|s| value("process_path", s)).collect(),
        Matcher::PackageName(v) => v.values.iter().map(|s| value("package_name", s)).collect(),
        Matcher::IpProtocol(v) => v
            .iter()
            .map(|n| value("ip_protocol", &n.to_string()))
            .collect(),
        Matcher::QueryType(v) => v
            .iter()
            .map(|t| value("query_type", &t.to_string()))
            .collect(),
        Matcher::Inbound(v) => v.iter().map(|t| value("inbound", t.as_str())).collect(),
        Matcher::AuthUser(v) => v.iter().map(|u| value("auth_user", u)).collect(),
        Matcher::Mode(v) => v.iter().map(|u| value("mode", u)).collect(),
        Matcher::NetworkType(v) => v
            .iter()
            .map(|t| value("network_type", t.as_str()))
            .collect(),
        Matcher::WifiSsid(v) => v.iter().map(|s| value("wifi_ssid", s)).collect(),
        Matcher::PreferredBy(v) => v
            .iter()
            .map(|t| value("preferred_by", t.as_str()))
            .collect(),
        Matcher::RuleSet(tags) => {
            let rest = tags.iter().map(|t| set(t, sets, cache)).collect();
            return Norm::Any(Rc::new(AnyOf::new(Vec::new(), Vec::new(), rest)));
        }
    })
}

type SetCache = BTreeMap<Tag, Rc<AnyOf>>;

/// A rule set as alternatives; [`Norm::Opaque`] when it is missing or has
/// no entries.
fn set(tag: &Tag, sets: &BTreeMap<Tag, RuleSet>, cache: &mut SetCache) -> Norm {
    if let Some(any) = cache.get(tag) {
        return Norm::Any(any.clone());
    }
    let Some(rule_set) = sets.get(tag) else {
        return Norm::Opaque;
    };
    let content = &rule_set.0;
    let list = &mut Source::new(content);
    let mut parts = vec![set_expr(&content.expr, list, sets, cache)];
    if content.lines.is_some() {
        // Entries that are only a name or a range are not in the expression.
        parts.push(list.names(0));
        parts.push(list.ranges(false, 0));
        parts = vec![alternatives(parts.into_iter())];
    }
    match parts.pop().expect("one part") {
        Norm::Any(any) if !any.is_empty() => {
            cache.insert(tag.clone(), any.clone());
            Norm::Any(any)
        }
        Norm::Any(_) | Norm::Opaque => Norm::Opaque,
        other => other,
    }
}

/// A rule set and its address ranges by field.
struct Source {
    set: Arc<Content>,
    ranges: [BTreeMap<u32, Vec<Atom>>; 2],
}
impl Source {
    fn new(set: &Arc<Content>) -> Self {
        let lists = [&set.lists.destinations, &set.lists.sources];
        let ranges = [false, true].map(|source| {
            let mut fields = BTreeMap::<_, Vec<_>>::new();
            for (field, lo, hi) in lists[usize::from(source)].iter() {
                fields.entry(field).or_default().push(Atom::Ip {
                    source,
                    lo: ip_key(lo),
                    hi: ip_key(hi),
                });
            }
            fields
        });
        Self {
            set: set.clone(),
            ranges,
        }
    }
    fn names(&self, field: u32) -> Norm {
        let names = vec![Listed {
            set: self.set.clone(),
            fields: vec![field],
        }];
        Norm::Any(Rc::new(AnyOf::new(Vec::new(), names, Vec::new())))
    }
    fn ranges(&mut self, source: bool, field: u32) -> Norm {
        any(self.ranges[usize::from(source)]
            .remove(&field)
            .unwrap_or_default())
    }
}

fn set_expr(
    e: &SetExpr,
    list: &mut Source,
    sets: &BTreeMap<Tag, RuleSet>,
    cache: &mut SetCache,
) -> Norm {
    match e {
        SetExpr::Names(field) => list.names(*field),
        SetExpr::Ranges { source, field } => list.ranges(*source, *field),
        SetExpr::Field(m) => matcher(m, sets, cache),
        SetExpr::MrsDomains(_) | SetExpr::MrsIp(_) => Norm::Opaque,
        // An entry of only address conditions is `All` of one part; unwrap
        // it so the entries' values share one index.
        SetExpr::All(parts) if parts.len() == 1 => set_expr(&parts[0], list, sets, cache),
        SetExpr::All(parts) => Norm::All(
            parts
                .iter()
                .map(|p| set_expr(p, list, sets, cache))
                .collect(),
        ),
        SetExpr::Any(parts) => alternatives(parts.iter().map(|p| set_expr(p, list, sets, cache))),
        SetExpr::Not(inner) => Norm::Not(Box::new(set_expr(inner, list, sets, cache))),
    }
}

/// Alternatives, with nested alternatives flattened so their single-valued
/// conditions share one index.
fn alternatives(parts: impl Iterator<Item = Norm>) -> Norm {
    let mut atoms = Vec::new();
    let mut names = Vec::new();
    let mut rest = Vec::new();
    for part in parts {
        match part {
            Norm::Any(any) => match Rc::try_unwrap(any) {
                Ok(any) => {
                    atoms.extend(any.atoms);
                    names.extend(any.names);
                    rest.extend(any.rest);
                }
                Err(shared) => rest.push(Norm::Any(shared)),
            },
            other => rest.push(other),
        }
    }
    Norm::Any(Rc::new(AnyOf::new(atoms, names, rest)))
}

fn norm(c: &Condition, sets: &BTreeMap<Tag, RuleSet>, cache: &mut SetCache) -> Norm {
    match c {
        Condition::Field(m) => matcher(m, sets, cache),
        Condition::All(parts) => {
            let mut parts: Vec<Norm> = parts.iter().map(|p| norm(p, sets, cache)).collect();
            if parts.len() == 1 {
                parts.pop().unwrap()
            } else {
                Norm::All(parts)
            }
        }
        Condition::Any(parts) => alternatives(parts.iter().map(|p| norm(p, sets, cache))),
        Condition::Not(inner) => Norm::Not(Box::new(norm(inner, sets, cache))),
    }
}
