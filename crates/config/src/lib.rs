//! Pure JSONC configuration validation, dependency-aware previews, atomic
//! patches and structural edits of configuration source.
#![deny(missing_docs)]
#![forbid(unsafe_code)]

mod comments;
pub mod control;
mod diff;
mod edit;
pub mod follow;
pub mod import;
pub mod latency;
mod layout;
pub mod managed;
mod patch;
mod rename;
pub mod rules;
pub mod schema;
pub mod secrets;
mod source;
pub mod structure;
pub mod subscriptions;
mod validate;
pub use diff::{Change, ComponentChange, Impact, Plan, diff};
pub use edit::{
    KeyOrder, edit_import, edit_source, edit_source_ordered, edit_takeover, patch_key_order,
};
pub use layout::{RuleBlock, RuleComment, RuleLayout, rule_layout};
pub use patch::{
    ComponentSection, PatchOp, RemoveSectionOp, RemoveSectionPatch, RuleRef, RuleSection, Section,
    apply_patch, parse_patch, patch_source_schema,
};
pub use rename::patch_device;
pub use source::{Diagnostic, diagnostic_at};
pub use validate::{
    AutoGroupSettings, Component, ComponentId, ComponentSettings, Config, DEFAULT_OUTBOUND_TAGS,
    FactoryLookup, FileUse, parse_config, parse_config_with_device, resolve_subscriptions,
};

/// Whether a user-visible profile name can be used as a single filename stem.
pub fn valid_profile_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && name.trim() == name
        && !name.starts_with('.')
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(char::is_control)
}
