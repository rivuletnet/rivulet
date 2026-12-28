use crate::{Config, Diagnostic, FactoryLookup, parse_config_with_device, source};
use rivulet_core::tag::Tag;
use schemars::{JsonSchema, Schema, json_schema};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cell::RefCell;
/// A whole portable profile section.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum Section {
    /// The `nodes` section.
    #[serde(rename = "nodes")]
    Nodes,
    /// The `groups` section.
    #[serde(rename = "groups")]
    Groups,
    /// The `subscriptions` section.
    #[serde(rename = "subscriptions")]
    Subscriptions,
    /// The `endpoints` section.
    #[serde(rename = "endpoints")]
    Endpoints,
    /// The `rule_sets` section.
    #[serde(rename = "rule_sets")]
    RuleSets,
    /// The `rules` section.
    #[serde(rename = "rules")]
    Rules,
    /// The `final` section.
    #[serde(rename = "final")]
    Final,
    /// The `dns` section.
    #[serde(rename = "dns")]
    Dns,
    /// The `managed` section.
    #[serde(rename = "managed")]
    Managed,
    /// The `latency_test` section.
    #[serde(rename = "latency_test")]
    LatencyTest,
}
impl Section {
    /// Wire name of the section.
    pub fn key(self) -> &'static str {
        match self {
            Self::Nodes => "nodes",
            Self::Groups => "groups",
            Self::Subscriptions => "subscriptions",
            Self::Endpoints => "endpoints",
            Self::RuleSets => "rule_sets",
            Self::Rules => "rules",
            Self::Final => "final",
            Self::Dns => "dns",
            Self::Managed => "managed",
            Self::LatencyTest => "latency_test",
        }
    }
}

/// A collection of named components.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum ComponentSection {
    /// The `nodes` section.
    #[serde(rename = "nodes")]
    Nodes,
    /// The `groups` section.
    #[serde(rename = "groups")]
    Groups,
    /// The `subscriptions` section.
    #[serde(rename = "subscriptions")]
    Subscriptions,
    /// The `endpoints` section.
    #[serde(rename = "endpoints")]
    Endpoints,
    /// The `rule_sets` section.
    #[serde(rename = "rule_sets")]
    RuleSets,
    /// The `dns.servers` section.
    #[serde(rename = "dns.servers")]
    DnsServers,
}
impl ComponentSection {
    /// Wire name of the section.
    pub fn key(self) -> &'static str {
        match self {
            Self::Nodes => "nodes",
            Self::Groups => "groups",
            Self::Subscriptions => "subscriptions",
            Self::Endpoints => "endpoints",
            Self::RuleSets => "rule_sets",
            Self::DnsServers => "dns.servers",
        }
    }
}

/// An ordered rule list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum RuleSection {
    /// The `rules` section.
    #[serde(rename = "rules")]
    Rules,
    /// The `dns.rules` section.
    #[serde(rename = "dns.rules")]
    DnsRules,
}
impl RuleSection {
    /// Wire name of the section.
    pub fn key(self) -> &'static str {
        match self {
            Self::Rules => "rules",
            Self::DnsRules => "dns.rules",
        }
    }
}

/// One rule of a section's list: by position (from 0) or by its `name`,
/// which must then be unique in the list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum RuleRef {
    /// Position in the list.
    Index(usize),
    /// The rule's `name`.
    Name(String),
}
impl RuleRef {
    /// The position this reference names in `rules`.
    pub fn resolve(&self, rules: &[Value]) -> Result<usize, String> {
        match self {
            Self::Index(i) if *i < rules.len() => Ok(*i),
            Self::Index(i) => Err(format!(
                "there is no rule {i}: the list has {} rules",
                rules.len()
            )),
            Self::Name(name) => {
                let mut found = rules
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| r.get("name").and_then(Value::as_str) == Some(name));
                match (found.next(), found.next()) {
                    (Some((i, _)), None) => Ok(i),
                    (None, _) => Err(format!("there is no rule named '{name}'")),
                    (Some(_), Some(_)) => Err(format!("more than one rule is named '{name}'")),
                }
            }
        }
    }
}

/// Where a rule operation acts in `rules`: the position to insert at, or
/// the rule to replace or remove. `Err` holds the patch field at fault and
/// why.
pub(crate) fn rule_position(
    op: &PatchOp,
    rules: &[Value],
) -> Option<Result<usize, (&'static str, String)>> {
    Some(match op {
        PatchOp::InsertRule { before, after, .. } => match (before, after) {
            // First, also into an empty list.
            (Some(RuleRef::Index(0)), None) => Ok(0),
            (Some(r), None) => r.resolve(rules).map_err(|e| ("before", e)),
            (None, Some(r)) => r.resolve(rules).map(|i| i + 1).map_err(|e| ("after", e)),
            (None, None) => Ok(rules.len()),
            (Some(_), Some(_)) => Err(("after", "give before or after, not both".into())),
        },
        PatchOp::ReplaceRule { rule, .. } | PatchOp::RemoveRule { rule, .. } => {
            rule.resolve(rules).map_err(|e| ("rule", e))
        }
        _ => return None,
    })
}

/// The rules from `first` to `last`, if that is given. `Err` is as for
/// [`rule_position`].
pub(crate) fn block_position(
    first: &RuleRef,
    last: Option<&RuleRef>,
    rules: &[Value],
) -> Result<(usize, Option<usize>), (&'static str, String)> {
    let first = first.resolve(rules).map_err(|e| ("first", e))?;
    let last = last.map(|last| last.resolve(rules));
    let last = last.transpose().map_err(|e| ("last", e))?;
    if last.is_some_and(|last| last < first) {
        return Err(("last", "it comes before the first one".into()));
    }
    Ok((first, last))
}
/// One edit in an ordered configuration transaction.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum PatchOp {
    /// Replace a matching component in place, or append it.
    Upsert {
        /// Component category.
        section: ComponentSection,
        /// Addressed name, which must agree with value.name.
        #[schemars(with = "String")]
        name: Tag,
        /// Complete new component.
        #[schemars(schema_with = "object_schema")]
        value: Value,
    },
    /// Remove a component if present.
    Remove {
        /// Component category.
        section: ComponentSection,
        /// Name to remove.
        #[schemars(with = "String")]
        name: Tag,
    },
    /// Give a component another name where it stands, and use it in every
    /// place that names the component. Refused as a whole when the
    /// component does not exist or the new name is taken.
    Rename {
        /// Component category.
        section: ComponentSection,
        /// Its name now.
        #[schemars(with = "String")]
        name: Tag,
        /// Its new name.
        #[schemars(with = "String")]
        to: Tag,
    },
    /// Add or replace the local managed source.
    SetManaged {
        /// Complete managed source settings.
        #[schemars(schema_with = "object_schema")]
        value: Value,
        /// Remove the local routing sections the provider will supply.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        replace_sections: bool,
    },
    /// Remove the local managed source if present.
    RemoveManaged {},
    /// Replace an entire policy section.
    Set {
        /// Section to replace.
        section: Section,
        /// Complete section content.
        value: Value,
    },
    /// Insert one rule into a section's `rules`: before or after a rule,
    /// or at the end when neither is given. It joins the block of the rule
    /// it is put next to: between two blocks, `after` the last rule of one
    /// is another place than `before` the first of the next. `before` a rule
    /// whose own comment is right above it is above that comment, and at the
    /// end it does not join a rule that has a comment above or below.
    InsertRule {
        /// Section whose rules change.
        section: RuleSection,
        /// Insert before this rule (`0` inserts first).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<RuleRef>,
        /// Insert after this rule.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<RuleRef>,
        /// The new rule. One that the same patch removed comes back as it
        /// was written, with its own comment: that moves a rule.
        #[schemars(schema_with = "object_schema")]
        value: Value,
        /// Its comment, written on the line of the rule.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        comment: Option<String>,
    },
    /// Replace one rule of a section's `rules`.
    ReplaceRule {
        /// Section whose rules change.
        section: RuleSection,
        /// The rule replaced.
        rule: RuleRef,
        /// The new rule.
        #[schemars(schema_with = "object_schema")]
        value: Value,
        /// Its new comment, none when empty, written where the one it has is
        /// or else on the line of the rule. The one it has stays when this
        /// is left out.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        comment: Option<String>,
    },
    /// Remove one rule from a section's `rules`, with its comment: what is
    /// above or below a block goes with the last rule of it.
    RemoveRule {
        /// Section whose rules change.
        section: RuleSection,
        /// The rule removed.
        rule: RuleRef,
    },
    /// Write what is above or below rules that stand together: change, add
    /// or remove the comment of a block, or make some rules that follow each
    /// other a block of their own. Only what these rules are said to be
    /// changes; it is refused where the comment of others would. Comments
    /// are written to the configuration file, so a temporary modification
    /// cannot have this.
    SetRuleBlock {
        /// Section whose rules are meant.
        section: RuleSection,
        /// The first of the rules.
        first: RuleRef,
        /// The last of them; left out, the last one of the block that
        /// `first` is in. When they are not a block yet, they become one: a
        /// blank line sets them off where nothing else does, and those
        /// between them go.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        last: Option<RuleRef>,
        /// The comment above them, none when empty. What is there stays
        /// when this is left out.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        above: Option<String>,
        /// The comment below them, likewise.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        below: Option<String>,
    },
    /// Remove an entire policy section if present.
    #[serde(untagged)]
    RemoveSection(RemoveSectionPatch),
}

/// Delete a top-level policy section from a configuration.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoveSectionPatch {
    /// The patch operation discriminator.
    pub op: RemoveSectionOp,
    /// The section to delete.
    pub section: Section,
}

/// The discriminator of a section removal patch.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RemoveSectionOp {
    /// Delete a policy section.
    RemoveSection,
}

fn object_schema(_: &mut schemars::SchemaGenerator) -> Schema {
    json_schema!({"type": "object"})
}

/// Annotates a JSONC patch string with the schema of the decoded operations.
pub fn patch_source_schema(schema: &mut Schema) {
    let mut generator = schemars::generate::SchemaSettings::default()
        .with(|settings| settings.inline_subschemas = true)
        .into_generator();
    schema.insert("contentMediaType".into(), json!("application/jsonc"));
    schema.insert(
        "contentSchema".into(),
        generator.subschema_for::<Vec<PatchOp>>().to_value(),
    );
}

/// Parses a JSONC patch, locating malformed operations in the patch source.
pub fn parse_patch(text: &str) -> Result<Vec<PatchOp>, Vec<Diagnostic>> {
    let doc = source::parse(text).map_err(|e| vec![e])?;
    let errors = RefCell::new(Vec::new());
    let mut ops = Vec::new();
    for n in doc.root(&errors).array() {
        if !n.object() {
            continue;
        }
        let op = match n.value["op"].as_str() {
            Some(op @ ("upsert" | "remove")) => {
                let upsert = op == "upsert";
                n.fields(if upsert {
                    &["op", "section", "name", "value"]
                } else {
                    &["op", "section", "name"]
                });
                let section = n.field("section").read::<ComponentSection>();
                let value = n.field("value");
                let inner = value.value["name"].as_str();
                let name = if upsert && !n.has("name") {
                    // Easily left out, since the component has one too.
                    n.error(format!(
                        "expected \"name\": \"{}\" here as well as in \"value\"",
                        inner.unwrap_or("...")
                    ));
                    None
                } else {
                    n.field("name").read::<Tag>()
                };
                if upsert
                    && value.object()
                    && let Some(name) = &name
                    && inner != Some(name.as_str())
                {
                    value.field("name").error(format!(
                        "expected the operation's name: \"name\": \"{name}\""
                    ));
                }
                section.zip(name).map(|(section, name)| {
                    if upsert {
                        PatchOp::Upsert {
                            section,
                            name,
                            value: value.value.clone(),
                        }
                    } else {
                        PatchOp::Remove { section, name }
                    }
                })
            }
            Some("rename") => {
                n.fields(&["op", "section", "name", "to"]);
                let section = n.field("section").read::<ComponentSection>();
                let name = n.field("name").read::<Tag>();
                let to = n.field("to").read::<Tag>();
                section
                    .zip(name.zip(to))
                    .map(|(section, (name, to))| PatchOp::Rename { section, name, to })
            }
            Some("set_managed") => {
                n.fields(&["op", "value", "replace_sections"]);
                let value = n.field("value");
                value.object();
                let replace_sections = if n.has("replace_sections") {
                    n.field("replace_sections").read::<bool>()
                } else {
                    Some(false)
                };
                replace_sections.map(|replace_sections| PatchOp::SetManaged {
                    value: value.value.clone(),
                    replace_sections,
                })
            }
            Some("remove_managed") => {
                n.fields(&["op"]);
                Some(PatchOp::RemoveManaged {})
            }
            Some("set") => {
                n.fields(&["op", "section", "value"]);
                let value = n.field("value");
                if !n.has("value") {
                    value.error("expected a section value");
                }
                n.field("section").read().map(|section| PatchOp::Set {
                    section,
                    value: value.value.clone(),
                })
            }
            Some("remove_section") => {
                n.fields(&["op", "section"]);
                n.field("section").read().map(|section| {
                    PatchOp::RemoveSection(RemoveSectionPatch {
                        op: RemoveSectionOp::RemoveSection,
                        section,
                    })
                })
            }
            Some(op @ ("insert_rule" | "replace_rule" | "remove_rule")) => {
                let section: Option<RuleSection> = n.field("section").read();
                match op {
                    "insert_rule" => {
                        n.fields(&["op", "section", "before", "after", "value", "comment"]);
                        let before = n.field("before").read::<Option<RuleRef>>();
                        let after = n.field("after").read::<Option<RuleRef>>();
                        if n.has("before") && n.has("after") {
                            n.field("after").error("give before or after, not both");
                        }
                        let value = n.field("value");
                        value.object();
                        let comment = read_comment(&n, "comment");
                        section
                            .zip(before.zip(after))
                            .map(|(section, (before, after))| PatchOp::InsertRule {
                                section,
                                before,
                                after,
                                value: value.value.clone(),
                                comment,
                            })
                    }
                    "replace_rule" => {
                        n.fields(&["op", "section", "rule", "value", "comment"]);
                        let value = n.field("value");
                        value.object();
                        let comment = read_comment(&n, "comment");
                        section
                            .zip(n.field("rule").read::<RuleRef>())
                            .map(|(section, rule)| PatchOp::ReplaceRule {
                                section,
                                rule,
                                value: value.value.clone(),
                                comment,
                            })
                    }
                    _ => {
                        n.fields(&["op", "section", "rule"]);
                        section
                            .zip(n.field("rule").read::<RuleRef>())
                            .map(|(section, rule)| PatchOp::RemoveRule { section, rule })
                    }
                }
            }
            Some("set_rule_block") => {
                n.fields(&["op", "section", "first", "last", "above", "below"]);
                let section = n.field("section").read::<RuleSection>();
                let first = n.field("first").read::<RuleRef>();
                let last = n.field("last").read::<Option<RuleRef>>();
                let (above, below) = (read_comment(&n, "above"), read_comment(&n, "below"));
                if !(n.has("above") || n.has("below")) {
                    n.error("give the comment \"above\" or \"below\"");
                }
                section
                    .zip(first.zip(last))
                    .map(|(section, (first, last))| PatchOp::SetRuleBlock {
                        section,
                        first,
                        last,
                        above,
                        below,
                    })
            }
            _ => {
                n.field("op").error(
                    "expected upsert, remove, rename, set, remove_section, insert_rule, replace_rule, remove_rule, set_rule_block, set_managed or remove_managed",
                );
                None
            }
        };
        if let Some(op) = op {
            ops.push(op);
        }
    }
    let errors = errors.into_inner();
    if errors.is_empty() {
        Ok(ops)
    } else {
        Err(errors)
    }
}

/// What is commented out is no comment.
pub(crate) const COMMENTED_OUT: &str =
    "this reads as a rule that is commented out; add words or leave it out";

/// The comment that a rule operation has at `key`. What would read as a rule
/// that is commented out is refused: it would not be a comment.
fn read_comment(op: &source::Node<'_>, key: &str) -> Option<String> {
    if !op.has(key) {
        return None;
    }
    let field = op.field(key);
    let text = field.read::<String>()?;
    if crate::comments::holds_json(&text) {
        field.error(COMMENTED_OUT);
    }
    Some(text)
}

/// Applies operations in order to a copy, then performs full cross-component validation.
/// Invalid operation diagnostics address the pretty-printed patch; configuration diagnostics
/// address the pretty-printed candidate configuration. The input snapshot is immutable.
pub fn apply_patch(
    current: &Config,
    ops: &[PatchOp],
    factories: &dyn FactoryLookup,
) -> Result<Config, Vec<Diagnostic>> {
    let mut raw = current.value().clone();
    for (i, op) in ops.iter().enumerate() {
        let (section, name, replacement) = match op {
            PatchOp::Set { section, value } => {
                raw[section.key()] = value.clone();
                continue;
            }
            PatchOp::RemoveSection(remove) => {
                raw.as_object_mut()
                    .expect("configuration object")
                    .remove(remove.section.key());
                continue;
            }
            PatchOp::SetManaged {
                value,
                replace_sections,
            } => {
                if *replace_sections {
                    let object = raw.as_object_mut().expect("configuration object");
                    for key in crate::managed::SECTIONS {
                        object.remove(key);
                    }
                }
                raw["managed"] = value.clone();
                continue;
            }
            PatchOp::RemoveManaged {} => {
                raw.as_object_mut()
                    .expect("configuration object")
                    .remove("managed");
                continue;
            }
            PatchOp::InsertRule { section, value, .. }
            | PatchOp::ReplaceRule { section, value, .. } => {
                apply_rule_op(&mut raw, ops, i, *section, Some(value))?;
                continue;
            }
            PatchOp::RemoveRule { section, .. } => {
                apply_rule_op(&mut raw, ops, i, *section, None)?;
                continue;
            }
            PatchOp::SetRuleBlock {
                section,
                first,
                last,
                ..
            } => {
                let path = match section {
                    RuleSection::Rules => "/rules",
                    RuleSection::DnsRules => "/dns/rules",
                };
                let rules = raw.pointer(path).and_then(Value::as_array);
                block_position(first, last.as_ref(), rules.map_or(&[], Vec::as_slice))
                    .map_err(|(field, message)| op_diagnostic(ops, i, field, message))?;
                continue;
            }
            PatchOp::Rename { section, name, to } => {
                let doc = source::Document {
                    value: raw,
                    locations: Default::default(),
                };
                let places = crate::rename::places(&doc, *section, name, to, factories)
                    .map_err(|e| op_diagnostic(ops, i, e.field, e.message))?;
                raw = doc.value;
                for place in places {
                    *raw.pointer_mut(&place).expect("a place in it") = json!(to);
                }
                continue;
            }
            PatchOp::Remove { section, name } => (*section, name, None),
            PatchOp::Upsert {
                section,
                name,
                value,
            } => (*section, name, Some(value)),
        };
        if replacement.is_some_and(|v| v["name"].as_str() != Some(name.as_str())) {
            return Err(op_diagnostic(
                ops,
                i,
                "value/name",
                "upsert name must match address".into(),
            ));
        }
        let key = section.key();
        let dns = section == ComponentSection::DnsServers;
        // A preceding set may have replaced dns with malformed content. Report that
        // candidate through the same source-mapped validator instead of indexing it.
        if dns && raw.get("dns").is_some_and(|v| !v.is_object()) {
            break;
        }
        let pointer = if dns {
            "/dns/servers".into()
        } else {
            format!("/{key}")
        };
        if raw.pointer(&pointer).is_none() {
            if replacement.is_none() {
                continue;
            }
            if dns {
                raw["dns"]["servers"] = json!([]);
            } else {
                raw[key] = json!([]);
            }
        }
        let Some(items) = raw.pointer_mut(&pointer).and_then(Value::as_array_mut) else {
            break;
        };
        let pos = items
            .iter()
            .position(|v| v.get("name").and_then(Value::as_str) == Some(name.as_str()));
        match (pos, replacement) {
            (Some(i), Some(v)) => items[i] = v.clone(),
            (None, Some(v)) => items.push(v.clone()),
            (Some(i), None) => {
                items.remove(i);
            }
            (None, None) => (),
        }
    }
    parse_config_with_device(
        &serde_json::to_string_pretty(&raw).expect("configuration is JSON"),
        &crate::rename::patch_device(current.device(), ops)?.to_string(),
        factories,
    )
    .map(Config::without_source_lines)
}

/// A diagnostic at `field` of operation `i`, located in the pretty-printed patch.
pub(crate) fn op_diagnostic(
    ops: &[PatchOp],
    i: usize,
    field: &str,
    message: String,
) -> Vec<Diagnostic> {
    let text = serde_json::to_string_pretty(ops).expect("patch is JSON");
    match source::parse(&text) {
        Ok(doc) => vec![doc.diagnostic(&format!("/{i}/{field}"), message)],
        Err(e) => vec![e],
    }
}

/// Applies rule operation `i` of `ops` to `raw`: inserts or replaces with
/// `value`, or removes without one.
fn apply_rule_op(
    raw: &mut Value,
    ops: &[PatchOp],
    i: usize,
    section: RuleSection,
    value: Option<&Value>,
) -> Result<(), Vec<Diagnostic>> {
    let op = &ops[i];
    let parent = match section {
        RuleSection::Rules => raw.as_object_mut(),
        RuleSection::DnsRules => raw.as_object_mut().and_then(|profile| {
            profile
                .entry("dns")
                .or_insert_with(|| json!({}))
                .as_object_mut()
        }),
    }
    .ok_or_else(|| op_diagnostic(ops, i, "section", "expected object".into()))?;
    let rules = parent.entry("rules").or_insert_with(|| json!([]));
    let Some(rules) = rules.as_array_mut() else {
        return Err(op_diagnostic(
            ops,
            i,
            "section",
            "expected a rule array".into(),
        ));
    };
    let at = rule_position(op, rules)
        .expect("a rule operation")
        .map_err(|(field, message)| op_diagnostic(ops, i, field, message))?;
    match (op, value) {
        (PatchOp::InsertRule { .. }, Some(value)) => rules.insert(at, value.clone()),
        (_, Some(value)) => rules[at] = value.clone(),
        (_, None) => {
            rules.remove(at);
        }
    }
    Ok(())
}
