//! Local defaults and the destination conditions that can override them.
use crate::{RuleSet, index::HostKind, set::SetExpr};
use ipnet::IpNet;
use rivulet_config::rules::{Action, Condition, Matcher, Rule};
use rivulet_core::{addr::Target, component::TailnetMap, tag::Tag};
use std::{collections::BTreeMap, net::IpAddr};

pub(super) const SUFFIXES: [&str; 3] = ["lan", "local", "home.arpa"];
pub(super) const PREFIXES: [&str; 6] = [
    "10.0.0.0/8",
    "169.254.0.0/16",
    "172.16.0.0/12",
    "192.168.0.0/16",
    "fc00::/7",
    "fe80::/10",
];

pub(super) fn suffixes(name: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(name), |name| {
        name.split_once('.').map(|(_, tail)| tail)
    })
}

pub(super) fn lan_networks() -> &'static [IpNet] {
    static NETWORKS: std::sync::LazyLock<[IpNet; 6]> =
        std::sync::LazyLock::new(|| PREFIXES.map(|s| s.parse().unwrap()));
    &*NETWORKS
}

pub(super) fn matches(target: &Target) -> bool {
    match target {
        Target::Domain(name, _) => suffixes(name.as_str()).any(|s| SUFFIXES.contains(&s)),
        Target::Socket(addr) => lan_networks()
            .iter()
            .any(|n| n.contains(&addr.ip().to_canonical())),
    }
}

pub(super) fn blocks(action: &Action) -> bool {
    matches!(action, Action::Reject(_))
        || matches!(action, Action::Route(tag) if tag.as_str() == "block")
}

/// Static checks look for possible overlap, without assuming a port, mode or other flow facts.
pub(super) enum Scope<'a> {
    Lan,
    Endpoint(&'a [Tag], Option<&'a TailnetMap>),
    // A static configuration check has no live network map.
    AnyEndpoint,
}

pub(super) fn positive(
    c: &Condition,
    even: bool,
    visit: &mut impl FnMut(&Matcher) -> bool,
) -> bool {
    match c {
        Condition::All(v) | Condition::Any(v) => v.iter().any(|c| positive(c, even, visit)),
        Condition::Not(inner) => positive(inner, !even, visit),
        Condition::Field(m) => even && visit(m),
    }
}

impl Scope<'_> {
    pub fn mentions(&self, rule: &Rule, traffic: bool, sets: &BTreeMap<Tag, RuleSet>) -> bool {
        positive(&rule.condition, true, &mut |m| match m {
            Matcher::RuleSet(tags) => {
                blocks(&rule.action)
                    && tags
                        .iter()
                        .filter_map(|t| sets.get(t))
                        .any(|set| self.in_set(set, traffic))
            }
            _ => self.field(m, traffic),
        })
    }

    fn range(&self, lo: IpAddr, hi: IpAddr) -> bool {
        let nets = match self {
            Self::AnyEndpoint => return true,
            Self::Lan => lan_networks(),
            Self::Endpoint(_, map) => map.map_or(&[][..], |m| &m.networks),
        };
        nets.iter()
            .any(|n| lo <= n.broadcast() && n.network() <= hi)
    }

    fn name(&self, name: &str, kind: HostKind, traffic: bool) -> bool {
        let overlaps = |zone: &str| {
            suffixes(name).any(|s| s == zone)
                || kind != HostKind::Exact && suffixes(zone).any(|s| s == name)
        };
        match self {
            Self::Lan => SUFFIXES.into_iter().any(overlaps),
            Self::AnyEndpoint => true,
            Self::Endpoint(_, None) => false,
            Self::Endpoint(_, Some(map)) => {
                if !traffic && map.zones.iter().any(|z| overlaps(z)) {
                    return true;
                }
                let names = if traffic { &map.peers } else { &map.dns_names };
                (kind != HostKind::Subdomain && names.contains(name))
                    || (kind != HostKind::Exact
                        && names.iter().any(|n| suffixes(n).skip(1).any(|s| s == name)))
            }
        }
    }

    pub fn field(&self, m: &Matcher, traffic: bool) -> bool {
        match m {
            Matcher::IpCidr(nets) => {
                traffic && nets.iter().any(|n| self.range(n.network(), n.broadcast()))
            }
            Matcher::IpIsPrivate(_) => traffic && matches!(self, Self::Lan),
            Matcher::Domain(v) => v
                .iter()
                .any(|n| self.name(n.as_str(), HostKind::Exact, traffic)),
            Matcher::DomainSuffix(v) => v.iter().any(|n| {
                self.name(
                    &n.trim_matches('.').to_ascii_lowercase(),
                    HostKind::Suffix,
                    traffic,
                )
            }),
            Matcher::PreferredBy(tags) => match self {
                Self::Lan => false,
                Self::AnyEndpoint => true,
                Self::Endpoint(preferred, _) => tags.iter().any(|t| preferred.contains(t)),
            },
            Matcher::DomainKeyword(_) | Matcher::DomainRegex(_) | Matcher::DomainWildcard(_) => {
                let overlaps = |zone: &str| {
                    let Matcher::DomainWildcard(globs) = m else {
                        // A keyword can occur in a subdomain. Arbitrary regular
                        // expressions may also match names under this zone.
                        return true;
                    };
                    let suffix = format!(".{zone}");
                    globs.iter().any(|glob| match glob.rsplit_once(['*', '?']) {
                        None => glob == zone || glob.ends_with(&suffix),
                        Some((_, tail)) => suffix.ends_with(tail) || tail.ends_with(&suffix),
                    })
                };
                let map = match self {
                    Self::Lan => return SUFFIXES.into_iter().any(overlaps),
                    Self::AnyEndpoint => return true,
                    Self::Endpoint(_, None) => return false,
                    Self::Endpoint(_, Some(map)) => map,
                };
                if !traffic && map.zones.iter().any(|z| overlaps(z)) {
                    return true;
                }
                let names = if traffic { &map.peers } else { &map.dns_names };
                match m {
                    Matcher::DomainKeyword(words) => {
                        words.iter().any(|k| names.iter().any(|n| n.contains(k)))
                    }
                    Matcher::DomainRegex(v) | Matcher::DomainWildcard(v) => v.iter().any(|s| {
                        let pattern = if matches!(m, Matcher::DomainWildcard(_)) {
                            crate::pattern::wildcard(s)
                        } else {
                            s.clone()
                        };
                        regex::bytes::RegexBuilder::new(&pattern)
                            .unicode(false)
                            .build()
                            .is_ok_and(|re| names.iter().any(|n| re.is_match(n.as_bytes())))
                    }),
                    _ => false,
                }
            }
            _ => false,
        }
    }

    fn in_set(&self, set: &RuleSet, traffic: bool) -> bool {
        // Packed lists store a field number per entry. Collect eligible fields once,
        // then scan each list once, even for large sets with one field per rule.
        let content = &set.0;
        let mut names = vec![false; content.lists.names.fields()];
        let mut ranges = vec![false; content.lists.destinations.fields()];
        if let Some(lines) = &content.lines {
            if lines.has_names() {
                names[0] = true;
            }
            if lines.has_ranges() {
                ranges[0] = true;
            }
        }
        let mut pending = vec![(&content.expr, true)];
        while let Some((e, even)) = pending.pop() {
            match e {
                SetExpr::All(v) | SetExpr::Any(v) => pending.extend(v.iter().map(|e| (e, even))),
                SetExpr::Not(e) => pending.push((e, !even)),
                _ if !even => {}
                SetExpr::Names(i) => {
                    names[*i as usize] = true;
                }
                SetExpr::Ranges {
                    source: false,
                    field,
                } => {
                    ranges[*field as usize] = true;
                }
                SetExpr::Field(m) if self.field(m, traffic) => return true,
                SetExpr::MrsIp(ranges)
                    if traffic && ranges.ranges().iter().any(|&(lo, hi)| self.range(lo, hi)) =>
                {
                    return true;
                }
                SetExpr::MrsDomains(domains) => {
                    return match self {
                        Self::Lan => SUFFIXES.into_iter().any(|zone| domains.overlaps(zone)),
                        Self::Endpoint(_, Some(map)) if traffic => {
                            map.peers.iter().any(|n| domains.contains(n))
                        }
                        Self::Endpoint(_, Some(map)) => {
                            map.dns_names.iter().any(|n| domains.contains(n))
                                || map.zones.iter().any(|zone| domains.overlaps(zone))
                        }
                        Self::Endpoint(_, None) => false,
                        Self::AnyEndpoint => true,
                    };
                }
                _ => {}
            }
        }
        content
            .lists
            .names
            .iter()
            .any(|n| names[n.field as usize] && self.name(n.text(), n.kind, traffic))
            || traffic
                && content
                    .lists
                    .destinations
                    .iter()
                    .any(|(i, lo, hi)| ranges[i as usize] && self.range(lo, hi))
    }
}
