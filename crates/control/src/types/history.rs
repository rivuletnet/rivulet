//! `config.history`: what each retained generation changed, without its
//! content, which `config.get` returns by generation.
use super::{HistorySource, Invalidation};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How many names a [`HistoryChange`] and how many operations a
/// [`HistoryOverlay`] spell out.
pub const HISTORY_NAMES: usize = 8;

/// One retained generation, or one version of a configuration's file, which
/// is asked for with its `profile`. Generations that differ in device settings
/// only, which going back never changes, are one entry: what made the first,
/// under the number of the newest. Its content is what `config.get` returns
/// for `generation` and the same `profile`.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct HistoryEntry {
    /// Configuration generation.
    pub generation: u64,
    /// Application time in Unix milliseconds.
    pub applied_at_ms: u64,
    /// Operator supplied at apply time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    /// The account logged in over HTTP that made the change (through the
    /// panel), as well as `actor`; absent for local clients.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// The paired device it was changed from, by its `id` in `link.status`;
    /// `actor` is then what that device is called here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_device: Option<String>,
    /// What made this generation. Absent in entries saved by daemons that
    /// did not record it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<HistorySource>,
    /// The configuration that was in use, as `profile.list` names it, or the
    /// one converted, for a conversion generation. Absent when it is not
    /// known, or is gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// The generation a rollback went back to, while it is retained: the
    /// newest older one with the same configuration file layer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored: Option<u64>,
    /// Another configuration than in the preceding generation came into use:
    /// `profile`. How the two compare is in neither `changes` nor `changed`;
    /// each is as it was.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub switched: bool,
    /// What the configuration changed from the preceding generation. Device
    /// settings are not in it: going back leaves them alone. When whose the
    /// routing is changed (`takeover`, `hand_back`, going back over one),
    /// only components new in the user's own are, and other subscriptions
    /// than the provider's: its nodes and groups are what they were, listed
    /// or from a subscription.
    pub changes: HistoryChanges,
    /// What differs from the preceding retained generation besides
    /// `changes`. With `changes`, never empty when the two differ: a
    /// generation the same as the one before it is not retained.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<HistoryLayer>,
    /// Temporary modifications included in this generation, in stacking
    /// order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlays: Vec<HistoryOverlay>,
    /// Temporary modifications of the preceding generation that ended with
    /// this change: removed, expired, or made lasting by it
    /// (`replaces_overlays`). The rules they had added are not in `changes`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ended: Vec<HistoryOverlay>,
    /// Temporary modifications this change dropped because they no longer
    /// applied on top of it, with why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub invalidated: Vec<Invalidation>,
}

/// A change of configuration in short: counts, the first names, and the
/// sections that changed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HistoryChanges {
    /// Components and rules that changed, by kind and then by change.
    pub items: Vec<HistoryChange>,
    /// The new `final`, when it changed.
    #[serde(default, rename = "final", skip_serializing_if = "Option::is_none")]
    pub fallback: Option<String>,
    /// Which comments changed when the rules of the file stayed the same,
    /// up to the first eight. The comments themselves stay in the file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rule_notes: Vec<HistoryRuleNote>,
    /// The named rules only changed their order.
    pub rules_moved: bool,
    /// Ordered routing rules changed.
    pub route_rules_changed: bool,
    /// Local rule-set definitions or route fallback changed.
    pub route_settings_changed: bool,
    /// Ordered DNS server-selection rules changed.
    pub dns_rules_changed: bool,
    /// DNS fallback, address-family strategy, `suppress_https_records` or hosts
    /// settings changed.
    pub dns_settings_changed: bool,
    /// The `control` section changed in effect.
    pub control_changed: bool,
    /// The `latency_test` section changed in effect.
    pub latency_test_changed: bool,
    /// At least one node subscription source or schedule changed in effect.
    pub subscriptions_changed: bool,
}

/// A change to a rule's comment or the heading or footer of a block.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
pub struct HistoryRuleNote {
    /// First rule, zero-based, in the file before temporary modifications.
    pub first: u64,
    /// Last rule, inclusive. Equal to `first` for a single rule.
    pub last: u64,
    /// For a block, the footer rather than the heading.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub below: bool,
}

/// Things of one kind that changed in the same way.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HistoryChange {
    /// What they are.
    pub kind: HistoryKind,
    /// What happened to them.
    pub change: HistoryVerb,
    /// How many there are.
    pub count: u64,
    /// The names of the first eight; a rule can do without.
    pub names: Vec<String>,
    /// The first eight, when they are rules.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<HistoryRule>,
    /// How many nodes they had then, when they are subscriptions and have
    /// been downloaded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nodes: Option<u64>,
}

/// How many values a [`HistoryRule`] spells out.
pub const HISTORY_VALUES: usize = 3;

/// A rule that changed, in short.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HistoryRule {
    /// Its name, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The condition that tells most of what it is about, as the
    /// configuration calls it; absent for a rule for everything, and one
    /// whose conditions are only combined ones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// The first three values of that condition.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<String>,
    /// How many values it has.
    #[serde(default)]
    pub count: u64,
    /// The node or group it sends traffic to, when that is new.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// It rejects traffic, and that is new.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rejects: bool,
}

/// What a [`HistoryChange`] counts.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum HistoryKind {
    /// A device's own entrance, such as the proxy port.
    Inbound,
    /// A node.
    Node,
    /// A group.
    Group,
    /// A subscription nodes come from.
    Subscription,
    /// A network endpoint.
    Endpoint,
    /// A DNS server.
    DnsServer,
    /// A rule set.
    RuleSet,
    /// A routing rule.
    Rule,
}

/// What happened to the things of a [`HistoryChange`].
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum HistoryVerb {
    /// Only in the new generation.
    Added,
    /// In both, with other settings.
    Modified,
    /// Only in the preceding generation.
    Removed,
    /// A rule in effect again.
    Enabled,
    /// A rule kept without effect.
    Disabled,
}

/// A temporary modification a generation includes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HistoryOverlay {
    /// Identifier, unique for the daemon's state directory.
    pub id: u64,
    /// Free-form description supplied when it was added.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// How many operations it has.
    pub count: u64,
    /// The first eight operations, without the values they set.
    pub ops: Vec<HistoryOperation>,
}

/// A patch operation without the value it sets.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HistoryOperation {
    /// `upsert`, `remove`, `rename`, `set` or a rule operation.
    pub op: String,
    /// The profile section it changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    /// The component it changes, or the name of the rule it adds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The new name, for a rename.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// The rule it changes, by name or position.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<Value>,
}

/// A part of a generation that can differ from the one before it besides
/// the configuration's components and sections.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HistoryLayer {
    /// This machine's device settings. The history does not show them;
    /// `device.get` shows the current ones.
    Device,
    /// The temporary modifications, or the configuration file layer under
    /// them, where nothing else in the entry says so.
    Overlays,
    /// The directory relative rule-set paths are resolved against.
    BaseDir,
    /// The managed profile's source.
    Managed,
    /// The configuration differs where `changes` shows nothing, or the
    /// preceding generation's configuration cannot be read by this version
    /// and was not compared item by item.
    Config,
}
