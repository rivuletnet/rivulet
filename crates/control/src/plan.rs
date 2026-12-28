//! Decode the config crate's serialize-only public plan without wrapping its output.
use rivulet_config::{Change, ComponentChange, ComponentId, Impact, Plan};
use rivulet_core::{component::ComponentKind, tag::Tag};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer};

#[derive(Deserialize, JsonSchema)]
#[schemars(rename = "Plan")]
pub(crate) struct PlanWire {
    components: Vec<Changed>,
    affected: Vec<Affected>,
    route_rules_changed: bool,
    dns_rules_changed: bool,
    route_settings_changed: bool,
    dns_settings_changed: bool,
    #[serde(default)]
    control_changed: bool,
    #[serde(default)]
    latency_test_changed: bool,
    #[serde(default)]
    subscriptions_changed: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(remote = "ComponentKind", rename_all = "snake_case")]
enum Kind {
    Inbound,
    Outbound,
    Endpoint,
    DnsServer,
    RuleSet,
}

#[derive(Deserialize, JsonSchema)]
#[serde(remote = "Change", rename_all = "snake_case")]
enum ChangeWire {
    Added,
    Removed,
    Modified,
}

#[derive(Deserialize, JsonSchema)]
#[serde(remote = "ComponentId")]
struct Identity {
    #[serde(with = "Kind")]
    kind: ComponentKind,
    #[schemars(with = "String")]
    #[serde(rename = "name", alias = "tag")]
    tag: Tag,
}

#[derive(Deserialize, JsonSchema)]
struct Changed {
    #[serde(flatten, with = "Identity")]
    id: ComponentId,
    #[serde(with = "ChangeWire")]
    change: Change,
}

#[derive(Deserialize, JsonSchema)]
struct Affected {
    #[serde(flatten, with = "Identity")]
    id: ComponentId,
    reasons: Vec<String>,
}

/// Decodes a plan as it is on the wire, for `#[serde(deserialize_with)]`.
pub fn deserialize<'de, D: Deserializer<'de>>(de: D) -> Result<Plan, D::Error> {
    let plan = PlanWire::deserialize(de)?;
    Ok(Plan {
        components: plan
            .components
            .into_iter()
            .map(|c| ComponentChange {
                id: c.id,
                change: c.change,
            })
            .collect(),
        affected: plan
            .affected
            .into_iter()
            .map(|a| Impact {
                id: a.id,
                reasons: a.reasons,
            })
            .collect(),
        route_rules_changed: plan.route_rules_changed,
        dns_rules_changed: plan.dns_rules_changed,
        route_settings_changed: plan.route_settings_changed,
        dns_settings_changed: plan.dns_settings_changed,
        control_changed: plan.control_changed,
        latency_test_changed: plan.latency_test_changed,
        subscriptions_changed: plan.subscriptions_changed,
    })
}
