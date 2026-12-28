//! What coding agents and paired devices changed lately.
use super::CaptureSettings;
use rivulet_config::Section;
use rivulet_core::reason::Reason;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// What one agent, or one paired device, changed in a row of changes at most ten minutes apart, as
/// far as it still holds: what others changed since is left out.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentChange {
    /// Identifier for `agent.undo`, unique while the kernel runs.
    pub id: u64,
    /// The name the agent gave, or what the device is called here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    /// Of a paired device: its `id` in `link.status`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_device: Option<String>,
    /// Who changed it on that device, as the client there named itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewer: Option<String>,
    /// When the first of the changes was made.
    pub since_ms: u64,
    /// When the last one was made.
    pub at_ms: u64,
    /// The generation before the first change.
    pub from_generation: u64,
    /// The generation after the last one; the same when no change made one.
    pub generation: u64,
    /// Whether `agent.undo` can put everything back. It cannot once someone
    /// else changed the configuration file since.
    pub undoable: bool,
    /// Of a paired device: when it is taken back unless that device shows
    /// that it still reaches this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirming_until_ms: Option<u64>,
    /// It is not in effect any more, and this is why: the kernel took it back
    /// by itself, or who made it undid it (`change.undone`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taken_back: Option<Reason>,
    /// Of a paired device: it was not confirmed, and as taking it back failed
    /// it stays.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub left: bool,
    /// The configuration file changed, even if only in its comments.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub file: bool,
    /// What changed in the configuration file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sections: Vec<SectionChange>,
    /// What temporary modifications the agent added change.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub temporary: Vec<SectionChange>,
    /// How many temporary modifications the agent removed.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub removed_overlays: u32,
    /// The profile it switched to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// The mode it set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// The members it selected.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selections: Vec<AgentSelection>,
    /// The device capture it set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture: Option<CaptureSettings>,
    /// Whether it put the kernel on standby or took it off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standby: Option<bool>,
    /// The other device settings it changed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub device: Vec<String>,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// How much of a configuration section changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SectionChange {
    /// The section.
    pub section: Section,
    /// How many of its entries were added, removed or changed.
    pub changed: u32,
}

/// The member an agent selected in a group.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AgentSelection {
    /// The group.
    pub group: String,
    /// The member selected now.
    pub member: String,
}

/// Names an entry of `agent.changes`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentChangeId {
    /// Its identifier.
    pub id: u64,
}
