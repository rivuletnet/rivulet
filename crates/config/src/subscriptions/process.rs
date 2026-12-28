use super::{Import, Skip, SkipReason};
use crate::source::Node;
use regex::Regex;
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, mem};

/// One operation in a subscription's processing list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ProcessStep {
    /// Keep nodes whose original names match.
    Include(String),
    /// Remove nodes whose original names match.
    Exclude(String),
    /// Apply replacements to the current names, in order.
    Rename(Vec<RenameRule>),
    /// Keep the first occurrence of each node identity.
    Dedupe(#[schemars(schema_with = "enabled_schema")] bool),
    /// Order the remaining nodes.
    Sort(SortOrder),
}

impl ProcessStep {
    /// An `exclude` step that removes exactly the nodes whose original
    /// names are `names`, and no others.
    pub fn exclude_exactly<'a>(names: impl IntoIterator<Item = &'a str>) -> Self {
        let names: Vec<String> = names.into_iter().map(regex::escape).collect();
        ProcessStep::Exclude(format!("^(?:{})$", names.join("|")))
    }
}

fn enabled_schema(_: &mut SchemaGenerator) -> Schema {
    json_schema!({"type": "boolean", "const": true})
}

/// A regular expression replacement for a node name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenameRule {
    /// Regular expression to match in the current name.
    pub pattern: String,
    /// Replacement text, which can reference capture groups.
    pub replace: String,
}

/// Ordering for the remaining subscription nodes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SortOrder {
    /// Order by current display name.
    Name,
    /// Order by position in the subscription.
    Original,
}

/// Effect of a single step, in the same order as configured.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProcessEffect {
    /// Number of non-matching nodes removed.
    Include(usize),
    /// Number of matching nodes removed.
    Exclude(usize),
    /// Changed names and any rename errors.
    Rename(RenameEffect),
    /// Number of duplicate nodes removed.
    Dedupe(usize),
    /// Sort order and number of nodes that changed position.
    Sort(SortEffect),
}

/// Effect of one rename step.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RenameEffect {
    /// Renames that produced a usable name.
    pub changed: Vec<NameChange>,
    /// Nodes skipped because their names became empty.
    pub errors: usize,
}

/// One node's display name before and after a rename step.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NameChange {
    /// Name at the start of the step.
    pub before: String,
    /// Name at the end of the step.
    pub after: String,
}

/// Effect of one sort step.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SortEffect {
    /// Requested sort order.
    pub order: SortOrder,
    /// Number of nodes that changed position during this step.
    pub moved: usize,
}

/// Validated processing steps with their regular expressions compiled.
#[derive(Clone, Debug, Default)]
pub struct Process {
    raw: Vec<ProcessStep>,
    steps: Vec<CompiledStep>,
}

impl PartialEq for Process {
    fn eq(&self, other: &Self) -> bool {
        self.raw == other.raw
    }
}
impl Eq for Process {}

#[derive(Clone, Debug)]
enum CompiledStep {
    Include(Regex),
    Exclude(Regex),
    Rename(Vec<(Regex, String)>),
    Dedupe,
    Sort(SortOrder),
}

impl Process {
    /// Validates every step before processing any nodes.
    pub fn compile(steps: Vec<ProcessStep>) -> Result<Self, String> {
        let mut result = Self::default();
        for (index, step) in steps.into_iter().enumerate() {
            result
                .push(step)
                .map_err(|error| format!("process step {}: {error}", index + 1))?;
        }
        Ok(result)
    }

    pub(crate) fn read(entry: &Node<'_>) -> Self {
        let mut process = Self::default();
        for field in entry.array_field("process") {
            if let Some(step) = field.read()
                && let Err(error) = process.push(step)
            {
                field.error(error);
            }
        }
        process
    }

    fn push(&mut self, step: ProcessStep) -> Result<(), String> {
        let compiled = match &step {
            ProcessStep::Include(pattern) => {
                CompiledStep::Include(Regex::new(pattern).map_err(|e| format!("include: {e}"))?)
            }
            ProcessStep::Exclude(pattern) => {
                CompiledStep::Exclude(Regex::new(pattern).map_err(|e| format!("exclude: {e}"))?)
            }
            ProcessStep::Rename(rules) => CompiledStep::Rename(
                rules
                    .iter()
                    .enumerate()
                    .map(|(index, rule)| {
                        Regex::new(&rule.pattern)
                            .map(|regex| (regex, rule.replace.clone()))
                            .map_err(|e| format!("rename rule {}: {e}", index + 1))
                    })
                    .collect::<Result<_, _>>()?,
            ),
            ProcessStep::Dedupe(true) => CompiledStep::Dedupe,
            ProcessStep::Dedupe(false) => return Err("dedupe must be true".into()),
            ProcessStep::Sort(order) => CompiledStep::Sort(*order),
        };
        self.raw.push(step);
        self.steps.push(compiled);
        Ok(())
    }

    /// Applies the steps to a parsed subscription and records their effects.
    pub fn apply(&self, import: &mut Import) {
        let nodes = &mut import.nodes;
        for step in &self.steps {
            let before = nodes.len();
            let effect = match step {
                CompiledStep::Include(regex) => {
                    nodes.retain(|node| regex.is_match(node.original_name()));
                    ProcessEffect::Include(before - nodes.len())
                }
                CompiledStep::Exclude(regex) => {
                    nodes.retain(|node| !regex.is_match(node.original_name()));
                    ProcessEffect::Exclude(before - nodes.len())
                }
                CompiledStep::Rename(rules) => {
                    let mut changed = Vec::new();
                    nodes.retain_mut(|node| {
                        let mut name = std::borrow::Cow::Borrowed(node.name.as_str());
                        for (regex, replace) in rules {
                            if let std::borrow::Cow::Owned(result) =
                                regex.replace_all(&name, replace.as_str())
                            {
                                name = result.into();
                            }
                        }
                        if name == node.name {
                            return true;
                        }
                        if name.is_empty() {
                            import.skipped.push(Skip {
                                index: node.index,
                                name: Some(node.name.clone()),
                                reason: SkipReason::InvalidField,
                                details: Some(SkipReason::InvalidField.details("name")),
                                example: "empty name after rename".into(),
                            });
                            return false;
                        }
                        let after = name.into_owned();
                        let before = mem::replace(&mut node.name, after.clone());
                        changed.push(NameChange {
                            before: before.clone(),
                            after,
                        });
                        node.original_name.get_or_insert(before);
                        true
                    });
                    ProcessEffect::Rename(RenameEffect {
                        changed,
                        errors: before - nodes.len(),
                    })
                }
                CompiledStep::Dedupe => {
                    let mut seen = HashSet::new();
                    let keep: Vec<_> = nodes
                        .iter()
                        .map(|node| seen.insert(node.identity()))
                        .collect();
                    let mut keep = keep.into_iter();
                    nodes.retain(|_| keep.next().expect("one decision per node"));
                    ProcessEffect::Dedupe(before - nodes.len())
                }
                CompiledStep::Sort(order) => {
                    let indices: Vec<_> = nodes.iter().map(|node| node.index).collect();
                    match order {
                        SortOrder::Name => nodes.sort_by(|a, b| a.name.cmp(&b.name)),
                        SortOrder::Original => nodes.sort_by_key(|node| node.index),
                    }
                    let moved = nodes
                        .iter()
                        .zip(indices)
                        .filter(|(node, index)| node.index != *index)
                        .count();
                    ProcessEffect::Sort(SortEffect {
                        order: *order,
                        moved,
                    })
                }
            };
            import.process.push(effect);
        }
        import.skipped.sort_by_key(|skip| skip.index);
    }
}
