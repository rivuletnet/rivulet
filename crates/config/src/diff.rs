use crate::{ComponentId, Config};
use rivulet_core::{component::ComponentKind, tag::Tag};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// Canonical component content comparison; object key order is insignificant.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    /// Only present in the new snapshot.
    Added,
    /// Only present in the old snapshot.
    Removed,
    /// Present in both with different settings.
    Modified,
}
/// Status of a single configured component or rule set.
#[derive(Clone, Debug, Serialize)]
pub struct ComponentChange {
    /// Stable component address.
    #[serde(flatten)]
    pub id: ComponentId,
    /// Component's own change, independent of its dependencies.
    pub change: Change,
}
/// Why a component is affected by the plan.
#[derive(Clone, Debug, Serialize)]
pub struct Impact {
    /// Component to prepare, replace or retire.
    #[serde(flatten)]
    pub id: ComponentId,
    /// Direct change or fields referring to other affected components.
    pub reasons: Vec<String>,
}
/// Serializable preview of the transition between validated snapshots.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Plan {
    /// The components and rule sets (kind
    /// [`RuleSet`](rivulet_core::component::ComponentKind::RuleSet)) that
    /// changed, in stable identity order. A rule set is modified when its definition
    /// (path, format or type) changes; a change of its file's content alone
    /// is not a configuration change.
    pub components: Vec<ComponentChange>,
    /// Changed components and rule sets, and their transitive dependents.
    pub affected: Vec<Impact>,
    /// Ordered routing rules changed.
    pub route_rules_changed: bool,
    /// Ordered DNS server-selection rules changed.
    pub dns_rules_changed: bool,
    /// Local rule-set definitions or route fallback changed.
    pub route_settings_changed: bool,
    /// DNS fallback, address-family strategy, `suppress_https_records` or hosts settings changed.
    pub dns_settings_changed: bool,
    /// The `control` section (local socket users, HTTP port, accounts)
    /// changed in effect; differences that keep the same settings, such as
    /// spelling out a default, do not count.
    pub control_changed: bool,
    /// The `latency_test` section changed in effect. It only changes later
    /// tests; nothing is rebuilt.
    pub latency_test_changed: bool,
    /// At least one node subscription source or schedule changed in effect.
    pub subscriptions_changed: bool,
}

impl Plan {
    /// Whether the plan itemizes no change at all.
    pub fn is_empty(&self) -> bool {
        self.components.is_empty()
            && !self.route_rules_changed
            && !self.dns_rules_changed
            && !self.route_settings_changed
            && !self.dns_settings_changed
            && !self.control_changed
            && !self.latency_test_changed
            && !self.subscriptions_changed
    }
}
// The endpoint order breaks ties between inferred scopes. The first explicit
// MagicDNS server for each endpoint supplies its resolver settings.
fn tailnet_order<'a>(
    config: &'a Config,
    path: &str,
) -> impl Iterator<Item = (&'a Value, &'a Value)> {
    config
        .execution_value()
        .pointer(path)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|component| component["type"] == "tailscale")
        .map(|component| (&component["tag"], &component["endpoint"]))
}

/// Computes a preview including transitive effects of factory and built-in references.
pub fn diff(old: &Config, new: &Config) -> Plan {
    let (old_sets, new_sets) = (rule_set_entries(old), rule_set_entries(new));
    let ids: BTreeSet<_> = old
        .components
        .keys()
        .chain(new.components.keys())
        .chain(old_sets.keys())
        .chain(new_sets.keys())
        .collect();
    let mut components = Vec::new();
    let mut pending = VecDeque::new();
    let mut impact: BTreeMap<&ComponentId, BTreeSet<String>> = BTreeMap::new();
    for id in ids {
        let change = match (raw(old, &old_sets, id), raw(new, &new_sets, id)) {
            (None, Some(_)) => Change::Added,
            (Some(_), None) => Change::Removed,
            (Some(a), Some(b)) if a != b => Change::Modified,
            _ => continue,
        };
        components.push(ComponentChange {
            id: id.clone(),
            change,
        });
        impact.entry(id).or_default().insert(match id.kind {
            ComponentKind::RuleSet => format!("rule set {change:?}").to_lowercase(),
            _ => format!("component {change:?}").to_lowercase(),
        });
        pending.push_back(id);
    }
    let mut reverse = BTreeMap::<_, Vec<_>>::new();
    for (owner, edges) in &new.deps {
        for edge in edges {
            reverse
                .entry(&edge.target)
                .or_default()
                .push((owner, &edge.field));
        }
    }
    while let Some(id) = pending.pop_front() {
        if let Some(owners) = reverse.get(id) {
            for &(owner, field) in owners {
                let reasons = impact.entry(owner).or_default();
                if reasons.is_empty() {
                    pending.push_back(owner);
                }
                reasons.insert(format!(
                    "{field} references affected {:?} '{}'",
                    id.kind, id.tag
                ));
            }
        }
    }
    let changed = |path: &str| old.raw.pointer(path) != new.raw.pointer(path);
    let endpoints_changed = tailnet_order(old, "/endpoints").ne(tailnet_order(new, "/endpoints"));
    Plan {
        components,
        affected: impact
            .into_iter()
            .map(|(id, reasons)| Impact {
                id: id.clone(),
                reasons: reasons.into_iter().collect(),
            })
            .collect(),
        route_rules_changed: changed("/route/rules") || endpoints_changed,
        dns_rules_changed: changed("/dns/rules")
            || endpoints_changed
            || tailnet_order(old, "/dns/servers").ne(tailnet_order(new, "/dns/servers")),
        route_settings_changed: changed("/route/rule_sets") || changed("/route/final"),
        dns_settings_changed: changed("/dns/strategy")
            || changed("/dns/final")
            || changed("/dns/suppress_https_records")
            || changed("/dns/hosts")
            || changed("/dns/system_hosts"),
        control_changed: old.control() != new.control(),
        latency_test_changed: old.latency_test() != new.latency_test(),
        subscriptions_changed: old.subscriptions() != new.subscriptions(),
    }
}

/// The configured content of a component or rule set, if `config` has it.
fn raw<'a>(
    config: &'a Config,
    sets: &BTreeMap<ComponentId, &'a Value>,
    id: &ComponentId,
) -> Option<&'a Value> {
    config
        .components
        .get(id)
        .map(|c| c.raw())
        .or_else(|| sets.get(id).copied())
}

/// The `route.rule_sets` entries of a validated configuration by identity.
fn rule_set_entries(config: &Config) -> BTreeMap<ComponentId, &Value> {
    config
        .raw
        .pointer("/route/rule_sets")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let tag = Tag::new(entry.get("tag")?.as_str()?).ok()?;
            Some((
                ComponentId {
                    kind: ComponentKind::RuleSet,
                    tag,
                },
                entry,
            ))
        })
        .collect()
}
