//! Provenance of effective configuration settings.
use super::Empty;
use crate::Reason;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Effective settings of a running configuration.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ConfigFacts {
    /// Generation inspected.
    pub generation: u64,
    /// Facts ordered by stable key.
    pub facts: Vec<ConfigFact>,
    /// `offset` of the next page; absent in the last one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<u64>,
}

/// `config.facts` parameters.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfigFactsQuery {
    /// Where the page starts: `next` of the page before, or 0. Pages of
    /// different generations do not belong together.
    #[serde(default)]
    pub offset: u64,
}

/// One addressable effective setting.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ConfigFact {
    /// Stable dotted identifier, with dynamic segments percent-escaped.
    pub key: String,
    /// Effective value. Absent when there is no selected value.
    pub value: Option<FactValue>,
    /// Origin of the effective value.
    pub source: FactSource,
    /// Inference overridden by the explicit setting, when applicable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<FactAlternative>,
    /// Whether the setting applies here.
    pub status: FactStatus,
    /// Ownership for synchronization across devices.
    pub scope: FactScope,
}

pub use rivulet_core::component::FactValue;

/// Location in the effective configuration or runtime state.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct FactLocation {
    /// Configuration or persisted selector state.
    pub document: FactDocument,
    /// RFC 6901 JSON Pointer.
    pub path: String,
    /// One-based source line, when available.
    pub line: Option<usize>,
}

/// Document containing a setting.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FactDocument {
    /// Configuration being inspected.
    Config,
    /// Machine settings in device.jsonc.
    Device,
    /// Persisted selector choices.
    RuntimeState,
}

/// Source of an effective setting.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FactSource {
    /// Set by a writer.
    Explicit(FactLocation),
    /// Computed from other settings.
    Derived(FactInference),
    /// Fixed built-in value.
    Default(Reason),
}

/// Inputs and reason for a computed setting.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct FactInference {
    /// Inputs in evaluation order.
    pub basis: Vec<FactBasis>,
    /// Stable reason and substitution values.
    pub reason: Reason,
}

/// One input to an inference.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FactBasis {
    /// A network prefix already used by an interface or a route on this device.
    NetworkPrefix(String),
    /// Another fact in this report.
    Key(String),
    /// Input field in a document.
    Location(FactLocation),
}

/// An inference that would apply if the writer removed the explicit value.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct FactAlternative {
    /// Value that would have applied.
    pub value: Option<FactValue>,
    /// Inputs and reason for that value.
    pub inference: FactInference,
}

/// Applicability of an effective setting.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FactStatus {
    /// In effect.
    Active(Empty),
    /// Reference lost its target.
    Invalid(Reason),
    /// This device cannot evaluate or apply it.
    Unavailable(Reason),
}

/// Settings travel with a profile or belong to one device.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FactScope {
    /// Part of the portable configuration.
    Shared,
    /// Local to this device.
    Device,
}
