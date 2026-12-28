//! Per-endpoint inference over the current or last known network map.
use crate::{Facts, Table, lan};
use arc_swap::ArcSwapOption;
use ipnet::IpNet;
use rivulet_config::{
    Config,
    rules::{Action, Policy, RejectMethod},
};
use rivulet_core::{addr::Target, component::TailnetMap, reason::Reason, tag::Tag};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Stable configuration fact key for an endpoint's route or DNS inference.
pub fn tailnet_key(traffic: bool, tag: &Tag) -> String {
    let prefix = if traffic { "route" } else { "dns" };
    format!(
        "{prefix}.tailnet.{}",
        tag.as_str().replace('%', "%25").replace('.', "%2E")
    )
}

/// A route or DNS inference in endpoint declaration order.
#[derive(Debug)]
pub struct TailnetRule {
    /// Stable configuration fact key.
    pub key: String,
    /// Configured endpoint.
    pub endpoint: Tag,
    /// Outbound or resolver selected when the map matches.
    pub target: Tag,
    /// Whether the DNS router supplies a resolver for this endpoint.
    pub implicit_server: bool,
    preferred: Vec<Tag>,
    traffic: bool,
    index: ArcSwapOption<IndexedMap>,
}
#[derive(Debug)]
struct IndexedMap {
    map: Arc<TailnetMap>,
    prefixes: BTreeMap<u8, BTreeSet<IpNet>>,
}

impl Table {
    /// Adds the endpoint inferences to a freshly compiled policy.
    pub fn with_tailnets(mut self, config: &Config, policy: &Policy, traffic: bool) -> Self {
        if self.0.lan_rule.is_none() {
            return self;
        }
        let raw = config.execution_value();
        let servers: Vec<_> = raw["dns"]["servers"]
            .as_array()
            .into_iter()
            .flatten()
            .collect();
        let mut used: BTreeSet<String> = servers
            .iter()
            .filter_map(|s| s["tag"].as_str().map(str::to_owned))
            .collect();
        let endpoints: Vec<_> = raw["endpoints"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|e| e["type"] == "tailscale")
            .filter_map(|e| e["tag"].as_str())
            .collect();
        if endpoints.is_empty() {
            return self;
        }
        let reserved: BTreeSet<_> = endpoints.iter().copied().collect();
        let mut next_id = 0;
        let t = Arc::get_mut(&mut self.0).expect("newly compiled table");
        t.diagnostics.retain(|d| {
            d.message != crate::compile::UNREACHABLE
                || !lan::Scope::AnyEndpoint.mentions(&policy.rules[d.rule], traffic, &t.sets)
        });
        for name in endpoints {
            let endpoint = Tag::new(name).expect("validated endpoint tag");
            let mut preferred = Vec::new();
            if traffic || !used.contains(name) {
                preferred.push(endpoint.clone());
            }
            let aliases: Vec<_> = servers
                .iter()
                .filter(|s| s["type"] == "tailscale" && s["endpoint"] == name)
                .filter_map(|s| s["tag"].as_str())
                .map(|s| Tag::new(s).unwrap())
                .collect();
            let implicit_server = !traffic && aliases.is_empty();
            let target = if traffic {
                endpoint.clone()
            } else if let Some(first) = aliases.first() {
                preferred.extend(aliases.iter().cloned());
                first.clone()
            } else if used.insert(name.to_owned()) {
                endpoint.clone()
            } else {
                loop {
                    next_id += 1;
                    let name = format!("magicdns-{next_id}");
                    if !reserved.contains(name.as_str()) && used.insert(name.clone()) {
                        break Tag::new(&name).unwrap();
                    }
                }
            };
            let key = tailnet_key(traffic, &endpoint);
            t.tailnets.push(TailnetRule {
                key,
                endpoint,
                target,
                preferred,
                traffic,
                implicit_server,
                index: Default::default(),
            });
        }
        self
    }

    /// Tailnet rules in endpoint declaration order.
    pub fn tailnets(&self) -> &[TailnetRule] {
        &self.0.tailnets
    }
}

impl TailnetRule {
    /// Failure returned when a destination belongs to the retained map.
    pub fn unavailable_reason(&self) -> Reason {
        Reason::config_tailnet_unavailable(self.endpoint.to_string(), "last_known".into())
    }
    fn indexed(&self, map: Arc<TailnetMap>) -> Arc<IndexedMap> {
        if let Some(cached) = self.index.load_full()
            && Arc::ptr_eq(&map, &cached.map)
        {
            return cached;
        }
        let mut prefixes = BTreeMap::<_, BTreeSet<_>>::new();
        if self.traffic {
            for net in &map.networks {
                prefixes
                    .entry(net.prefix_len())
                    .or_default()
                    .insert(net.trunc());
            }
        }
        let result = Arc::new(IndexedMap { map, prefixes });
        self.index.store(Some(result.clone()));
        result
    }

    pub(super) fn owns(&self, map: &Arc<TailnetMap>, target: &Target) -> bool {
        self.ownership(&self.indexed(map.clone()), target).is_some()
    }

    fn ownership(&self, indexed: &IndexedMap, target: &Target) -> Option<Ownership> {
        let map = &indexed.map;
        match target {
            Target::Socket(addr) if self.traffic => {
                let ip = addr.ip().to_canonical();
                indexed.prefixes.iter().rev().find_map(|(&len, nets)| {
                    let net = IpNet::new(ip, len).ok()?.trunc();
                    nets.contains(&net).then_some(Ownership::Network(net))
                })
            }
            Target::Domain(d, _) if self.traffic => {
                map.peers.contains(d.as_str()).then_some(Ownership::Name)
            }
            Target::Domain(d, _) => (map.dns_names.contains(d.as_str())
                || lan::suffixes(d.as_str()).any(|s| map.zones.iter().any(|z| z == s)))
            .then_some(Ownership::Name),
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
enum Ownership {
    Network(IpNet),
    Name,
}
impl Ownership {
    fn length(self) -> u8 {
        match self {
            Self::Network(n) => n.prefix_len(),
            Self::Name => u8::MAX,
        }
    }
}

pub(super) enum Selection<'a> {
    Tailnet(&'a TailnetRule, Action),
    Lan,
}

/// Chooses the default route independently of the user rules.
pub(super) fn select<'a>(
    rules: &'a [TailnetRule],
    facts: &Facts,
    explain: bool,
    note: &mut Option<String>,
) -> Selection<'a> {
    let mut best = None;
    let mut competing = None;
    for rule in rules {
        let map = match &facts.tailnet_maps {
            Some(maps) => maps.get(&rule.endpoint).cloned(),
            None => facts
                .claims
                .as_ref()
                .and_then(|l| l.claims(&rule.target))
                .and_then(|c| c.tailnet_map()),
        };
        let Some(map) = map else { continue };
        let indexed = rule.indexed(map);
        let Some(owned) = rule.ownership(&indexed, &facts.target) else {
            continue;
        };
        if best
            .as_ref()
            .is_none_or(|(_, _, prev): &(_, _, Ownership)| owned.length() > prev.length())
        {
            if explain {
                competing = best
                    .as_ref()
                    .map(|(r, _, p): &(&TailnetRule, _, _)| (*r, *p));
            }
            best = Some((rule, indexed, owned));
        } else if explain && competing.is_none_or(|(_, p)| owned.length() > p.length()) {
            competing = Some((rule, owned));
        }
    }
    let Some((rule, indexed, owned)) = best else {
        return Selection::Lan;
    };
    if let Some((other, rival)) = competing {
        *note = Some(match (owned, rival) {
            (Ownership::Network(a), Ownership::Network(b)) if a.prefix_len() != b.prefix_len() => {
                format!(
                    "{} {a} is more specific than {} {b}",
                    rule.endpoint, other.endpoint
                )
            }
            _ => format!(
                "{} precedes {} in endpoint declaration order",
                rule.endpoint, other.endpoint
            ),
        });
    }
    if let (Ownership::Network(net), Target::Socket(addr)) = (owned, &facts.target)
        && let Some(local) = lan::lan_networks()
            .iter()
            .find(|n| n.contains(&addr.ip().to_canonical()))
    {
        let local_wins = local.prefix_len() > net.prefix_len();
        if explain {
            let comparison = if local_wins {
                format!("LAN {local} is more specific than {} {net}", rule.endpoint)
            } else if local.prefix_len() == net.prefix_len() {
                format!(
                    "{} {net} ties LAN {local}; accepted tailnet route takes precedence",
                    rule.endpoint
                )
            } else {
                format!("{} {net} is more specific than LAN {local}", rule.endpoint)
            };
            if let Some(previous) = note {
                previous.push_str("; ");
                previous.push_str(&comparison);
            } else {
                *note = Some(comparison);
            }
        }
        if local_wins {
            return Selection::Lan;
        }
    }
    // What the device reaches without a gateway needs no tunnel, and works
    // while the device that publishes the subnet is away.
    if let (Ownership::Network(net), Target::Socket(addr)) = (owned, &facts.target)
        && let Some(near) = facts
            .current_network
            .iter()
            .flat_map(|network| neighbourhoods(&network.on_link))
            .filter(|near| near.contains(&addr.ip().to_canonical()))
            .max_by_key(|near| near.prefix_len())
        && near.prefix_len() >= net.prefix_len()
    {
        if explain {
            *note = Some(format!(
                "{near} is directly connected and at least as specific as {} {net}",
                rule.endpoint
            ));
        }
        return Selection::Lan;
    }
    let action = if !indexed.map.usable {
        if explain {
            *note = Some(format!(
                "{} is not logged in; destination belongs to its last known network map",
                rule.endpoint
            ));
        }
        Action::Reject(RejectMethod::Default)
    } else if rule.traffic {
        Action::Route(rule.target.clone())
    } else {
        Action::Server(rule.target.clone())
    };
    Selection::Tailnet(rule, action)
}

/// The subnets the device is on that are private. A provider's shared or public
/// range is no neighbourhood, and the tailnet's own addresses are in the former.
fn neighbourhoods(on_link: &[IpNet]) -> impl Iterator<Item = &IpNet> {
    on_link
        .iter()
        .filter(|net| lan::lan_networks().iter().any(|lan| lan.contains(*net)))
}

mod facts;
pub use facts::InferenceFact;

#[cfg(test)]
mod tests;
