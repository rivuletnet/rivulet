//! A profile that follows another device's: what the file on this device
//! holds, and how it joins the configuration that comes from there.
//!
//! The file names the source in `follow` and may add nodes, endpoints and
//! subscriptions of its own, also as members of the other configuration's
//! groups. The other side changes without knowing about them, so an addition
//! that no longer fits is left out, by one rule each, and never keeps the
//! rest from working.
use crate::{
    ComponentSection, Config, DEFAULT_OUTBOUND_TAGS, Diagnostic, FactoryLookup, PatchOp,
    patch::op_diagnostic, source::Node, structure::Fields,
};
use rivulet_core::tag::Tag;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// The sections a following profile may have besides `follow`.
pub const OWN: [&str; 4] = ["nodes", "endpoints", "subscriptions", "groups"];

/// The sections that come from the other device; of [`OWN`], everything
/// that is not in the file here.
pub const SECTIONS: [&str; 9] = [
    "nodes",
    "groups",
    "subscriptions",
    "endpoints",
    "rules",
    "final",
    "rule_sets",
    "dns",
    "latency_test",
];

/// The other device's profile a file follows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    /// The device's identifier.
    pub device: String,
    /// The profile's name there.
    pub profile: String,
}

pub(crate) fn read(root: &Node<'_>) -> Option<Source> {
    if !root.has("follow") {
        return None;
    }
    let entry = root.field("follow");
    if !entry.object() {
        return None;
    }
    entry.fields(&["device", "profile"]);
    let device = entry.field("device").read::<String>();
    if device.as_deref() == Some("") {
        entry.field("device").error("expected a paired device");
    }
    let profile = entry.field("profile").read::<String>();
    if profile
        .as_deref()
        .is_some_and(|name| !crate::valid_profile_name(name))
    {
        entry.field("profile").error("invalid profile name");
    }
    Some(Source {
        device: device?,
        profile: profile?,
    })
}

/// Checks what a following profile holds besides its source and takes its
/// groups out, which name groups of the other device.
pub(crate) fn take_groups(profile: &mut Fields) -> Vec<(String, String)> {
    let mut issues = Vec::new();
    for key in profile.keys() {
        if !OWN.contains(&key.as_str()) && !matches!(key.as_str(), "$schema" | "follow") {
            issues.push((
                format!("/{key}"),
                "this comes from the device the configuration follows; change it there, or stop following".into(),
            ));
        }
    }
    let Some(groups) = profile.remove("groups") else {
        return issues;
    };
    let names = |section: &str| -> BTreeSet<&str> {
        profile
            .get(section)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|item| item["name"].as_str())
            .collect()
    };
    let subscriptions = names("subscriptions");
    let members: BTreeSet<&str> = names("nodes").union(&names("endpoints")).copied().collect();
    let Some(groups) = groups.as_array() else {
        issues.push(("/groups".into(), "expected an array".into()));
        return issues;
    };
    let mut seen = BTreeSet::new();
    for (i, group) in groups.iter().enumerate() {
        let path = format!("/groups/{i}");
        let Some(fields) = group.as_object() else {
            issues.push((path, "expected an object".into()));
            continue;
        };
        match fields.get("name").and_then(Value::as_str) {
            Some(name) if Tag::new(name).is_ok() => {
                if !seen.insert(name) {
                    issues.push((format!("{path}/name"), "this group is listed twice".into()));
                }
            }
            _ => issues.push((
                format!("{path}/name"),
                "expected the name of a group of the followed configuration".into(),
            )),
        }
        for (key, value) in fields {
            if key == "name" {
                continue;
            }
            if key != "members" {
                issues.push((
                    format!("{path}/{key}"),
                    "unknown field; only members can be added to a followed group".into(),
                ));
                continue;
            }
            let Some(list) = value.as_array() else {
                issues.push((format!("{path}/{key}"), "expected an array".into()));
                continue;
            };
            for (j, item) in list.iter().enumerate() {
                let at = format!("{path}/{key}/{j}");
                if let Some(fields) = item.as_object() {
                    if !item["subscription"]
                        .as_str()
                        .is_some_and(|s| subscriptions.contains(s))
                    {
                        issues.push((
                            format!("{at}/subscription"),
                            "expected a subscription added in this file".into(),
                        ));
                    }
                    for (key, value) in fields {
                        let valid = match key.as_str() {
                            "subscription" => true,
                            "include" | "exclude" => {
                                value.as_str().is_some_and(|s| regex::Regex::new(s).is_ok())
                            }
                            "sort" => matches!(value.as_str(), Some("original" | "name")),
                            _ => false,
                        };
                        if !valid {
                            issues.push((
                                format!("{at}/{key}"),
                                "invalid subscription member field".into(),
                            ));
                        }
                    }
                } else if !item.as_str().is_some_and(|name| members.contains(name)) {
                    issues.push((at, "expected a node or endpoint added in this file".into()));
                }
            }
        }
    }
    issues
}

/// What can be added to a followed configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Added {
    /// A node.
    Node,
    /// An endpoint.
    Endpoint,
    /// A subscription.
    Subscription,
}
impl Added {
    const ALL: [Self; 3] = [Self::Node, Self::Endpoint, Self::Subscription];

    /// Where it stands in a profile.
    pub fn section(self) -> ComponentSection {
        match self {
            Self::Node => ComponentSection::Nodes,
            Self::Endpoint => ComponentSection::Endpoints,
            Self::Subscription => ComponentSection::Subscriptions,
        }
    }
}

fn reference(item: &Value, section: ComponentSection) -> Option<&str> {
    match section {
        ComponentSection::Nodes | ComponentSection::Endpoints => item.as_str(),
        ComponentSection::Subscriptions => item["subscription"].as_str(),
        _ => None,
    }
}

/// Why an addition has no effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    /// The followed configuration has something of that name.
    NameTaken,
    /// It has no such group.
    GroupGone,
    /// The addition does not work with it.
    Invalid,
}

/// An addition, or its place in a group, that has no effect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeftOut {
    /// What it is.
    pub kind: Added,
    /// Its name.
    pub name: String,
    /// The group it is missing from, for [`Cause::GroupGone`].
    pub group: Option<String>,
    /// Why.
    pub cause: Cause,
    /// What is wrong, for [`Cause::Invalid`].
    pub error: Option<String>,
}

/// A followed configuration with this device's additions.
#[derive(Debug)]
pub struct Merged {
    /// The configuration in effect.
    pub config: Config,
    /// The followed configuration alone.
    pub theirs: std::sync::Arc<Value>,
    /// How to add to the followed configuration what is in effect.
    pub added: Vec<PatchOp>,
    /// The additions without effect.
    pub left_out: Vec<LeftOut>,
}

struct Addition<'a> {
    kind: Added,
    name: &'a str,
    value: &'a Value,
}

fn items<'a>(profile: &'a Value, section: &str) -> impl Iterator<Item = &'a Value> {
    profile[section].as_array().into_iter().flatten()
}

fn named<'a>(profile: &'a Value, section: &str, name: &str) -> Option<&'a Value> {
    items(profile, section).find(|item| item["name"] == name)
}

/// The operations that add `picked` to `base`, and the groups that are gone.
fn additions(
    base: &Value,
    local: &Value,
    picked: &[&Addition<'_>],
) -> (Vec<PatchOp>, Vec<LeftOut>) {
    let mut ops: Vec<_> = picked
        .iter()
        .map(|a| PatchOp::Upsert {
            section: a.kind.section(),
            name: Tag::new(a.name).expect("a name that was read"),
            value: a.value.clone(),
        })
        .collect();
    let mut gone = Vec::new();
    for group in items(local, "groups") {
        let name = group["name"].as_str().expect("a group that was read");
        let mut target = named(base, "groups", name).cloned();
        for item in items(group, "members") {
            let Some((kind, member)) = picked.iter().find_map(|a| {
                (reference(item, a.kind.section()) == Some(a.name)).then_some((a.kind, a.name))
            }) else {
                continue;
            };
            let Some(target) = &mut target else {
                gone.push(LeftOut {
                    kind,
                    name: member.into(),
                    group: Some(name.into()),
                    cause: Cause::GroupGone,
                    error: None,
                });
                continue;
            };
            if let Some(list) = target["members"].as_array_mut()
                && !list.contains(item)
            {
                list.push(item.clone());
            }
        }
        if let Some(target) = target
            && Some(&target) != named(base, "groups", name)
        {
            ops.push(PatchOp::Upsert {
                section: ComponentSection::Groups,
                name: Tag::new(name).expect("a name that was read"),
                value: target,
            });
        }
    }
    (ops, gone)
}

/// `base` with the results of [`additions`].
fn apply(base: &Value, ops: &[PatchOp]) -> Value {
    let mut value = base.clone();
    for op in ops {
        let PatchOp::Upsert {
            section,
            name,
            value: item,
        } = op
        else {
            continue;
        };
        if value.get(section.key()).is_none() {
            value[section.key()] = json!([]);
        }
        let Some(list) = value[section.key()].as_array_mut() else {
            continue;
        };
        match list.iter_mut().find(|old| old["name"] == name.as_str()) {
            Some(old) => *old = item.clone(),
            None => list.push(item.clone()),
        }
    }
    value
}

/// Prepare the host's nodes before validating them with this device's settings.
pub fn provider_nodes(
    text: &str,
    local: &Value,
    factories: &dyn FactoryLookup,
    files: &mut BTreeMap<String, String>,
) -> Result<(String, Vec<LeftOut>), Vec<Diagnostic>> {
    let (text, skipped) = crate::managed::provider_nodes(text, local, factories)?;
    // File permissions are tied to the host's original node indices.
    if !skipped.is_empty() {
        for (pointer, path) in std::mem::take(files) {
            let mut target = pointer.clone();
            if let Some((idx, field)) = pointer
                .strip_prefix("/nodes/")
                .and_then(|s| s.split_once('/'))
                && let Ok(idx) = idx.parse::<usize>()
            {
                match skipped.binary_search_by_key(&idx, |(i, _)| *i) {
                    Ok(_) => continue,
                    Err(count) => target = format!("/nodes/{}/{field}", idx - count),
                }
            }
            files.insert(target, path);
        }
    }
    Ok((
        text,
        skipped
            .into_iter()
            .map(|(_, item)| LeftOut {
                kind: Added::Node,
                name: item.name.unwrap_or_default(),
                group: None,
                cause: Cause::Invalid,
                error: Some(item.reason),
            })
            .collect(),
    ))
}

/// Joins the followed configuration `base` with what the profile `local` on
/// this device adds, validated with this device's settings. Fails only for
/// what is wrong with `base` itself.
///
/// - A name `base` uses is used from there; the addition is left out.
/// - A member of a group `base` does not have stays without that group.
/// - Of additions that do not work together with `base`, each is tried in
///   the order of the file, and only those that still do not are left out.
pub fn merge(
    base: Config,
    local: &Value,
    factories: &dyn FactoryLookup,
) -> Result<Merged, Vec<Diagnostic>> {
    let source = base.shared_value();
    let device = base.device().to_string();
    let taken: BTreeSet<&str> = ["nodes", "groups", "endpoints", "subscriptions"]
        .into_iter()
        .flat_map(|section| items(&source, section))
        .filter_map(|item| item["name"].as_str())
        .chain(DEFAULT_OUTBOUND_TAGS)
        .collect();
    let mut left_out = Vec::new();
    let mut open = Vec::new();
    for kind in Added::ALL {
        for value in items(local, kind.section().key()) {
            let Some(name) = value["name"].as_str() else {
                continue;
            };
            if taken.contains(name) {
                left_out.push(LeftOut {
                    kind,
                    name: name.into(),
                    group: None,
                    cause: Cause::NameTaken,
                    error: None,
                });
            } else {
                open.push(Addition { kind, name, value });
            }
        }
    }
    if open.is_empty() {
        return Ok(Merged {
            config: base,
            theirs: source,
            added: Vec::new(),
            left_out,
        });
    }
    let join = |picked: &[&Addition<'_>]| {
        let (ops, gone) = additions(&source, local, picked);
        let text = apply(&source, &ops).to_string();
        crate::parse_config_with_device(&text, &device, factories)
            .map(|config| (config.without_source_lines(), ops, gone))
            .map_err(|errors| {
                errors
                    .first()
                    .map_or_else(String::new, |error| error.message.clone())
            })
    };
    let mut result = join(&open.iter().collect::<Vec<_>>()).ok();
    if result.is_none() {
        // One that another needs may come later in the file.
        let mut waiting: Vec<_> = open.iter().collect();
        let mut picked: Vec<&Addition<'_>> = Vec::new();
        loop {
            let before = waiting.len();
            waiting.retain(|addition| {
                picked.push(addition);
                match join(&picked) {
                    Ok(joined) => {
                        result = Some(joined);
                        false
                    }
                    Err(_) => {
                        picked.pop();
                        true
                    }
                }
            });
            if waiting.len() == before {
                break;
            }
        }
        left_out.extend(waiting.into_iter().map(|a| LeftOut {
            kind: a.kind,
            name: a.name.into(),
            group: None,
            cause: Cause::Invalid,
            error: join(&[a]).err(),
        }));
    }
    let Some((config, added, gone)) = result else {
        return Ok(Merged {
            config: base,
            theirs: source,
            added: Vec::new(),
            left_out,
        });
    };
    left_out.extend(gone);
    Ok(Merged {
        config,
        theirs: source,
        added,
        left_out,
    })
}

/// Every local file the shared part of `config` names: the pointer to the
/// path in its document, and the path as written.
pub fn files(config: &Config) -> BTreeMap<String, String> {
    let mut found: BTreeMap<_, _> = config
        .components()
        .values()
        .flat_map(|component| &component.files)
        .map(|used| used.pointer())
        .filter(|pointer| !pointer.starts_with("/device/"))
        .filter_map(|pointer| {
            let path = config.value().pointer(pointer)?.as_str()?;
            Some((pointer.to_owned(), path.to_owned()))
        })
        .collect();
    for section in ["rule_sets", "subscriptions"] {
        for (i, item) in items(config.value(), section).enumerate() {
            if let Some(path) = item["path"].as_str() {
                found.insert(format!("/{section}/{i}/path"), path.to_owned());
            }
        }
    }
    found
}

/// Writes other paths at the pointers of [`files`] into the source `text`.
pub fn with_files(text: &str, files: &BTreeMap<String, String>) -> Result<String, Vec<Diagnostic>> {
    crate::edit::edit_strings(text, files)
}

/// Rewrites changes to the configuration in effect as changes to the file
/// of the profile that follows: `base` is the followed configuration and
/// `local` that file. Clients edit what they see, such as a group with all
/// its members; the file keeps only what is added here. Refuses a change to
/// what comes from the other device.
pub fn own_ops(
    base: &Value,
    local: &Value,
    ops: &[PatchOp],
) -> Result<Vec<PatchOp>, Vec<Diagnostic>> {
    let mut local = local.clone();
    let mut out = Vec::new();
    for (i, op) in ops.iter().enumerate() {
        let done = own_op(base, &local, op)
            .map_err(|(field, message)| op_diagnostic(ops, i, field, message))?;
        for op in &done {
            step(&mut local, op);
        }
        out.extend(done);
    }
    Ok(out)
}

pub(crate) const THEIRS: &str = "comes from the device the configuration follows; change it there, or stop following (rivulet follow stop)";

fn own_op(
    base: &Value,
    local: &Value,
    op: &PatchOp,
) -> Result<Vec<PatchOp>, (&'static str, String)> {
    let (section, name) = match op {
        PatchOp::Upsert { section, name, .. }
        | PatchOp::Remove { section, name }
        | PatchOp::Rename { section, name, .. } => (*section, name),
        PatchOp::InsertRule { section, .. }
        | PatchOp::ReplaceRule { section, .. }
        | PatchOp::RemoveRule { section, .. }
        | PatchOp::SetRuleBlock { section, .. } => {
            return Err(("section", format!("`{}` {THEIRS}", section.key())));
        }
        PatchOp::Set { section, .. } => {
            return Err(("section", format!("`{}` {THEIRS}", section.key())));
        }
        PatchOp::RemoveSection(remove) => {
            return Err(("section", format!("`{}` {THEIRS}", remove.section.key())));
        }
        PatchOp::SetManaged { .. } | PatchOp::RemoveManaged {} => {
            return Err((
                "op",
                "a configuration that follows another device has no provider".into(),
            ));
        }
    };
    if section == ComponentSection::Groups {
        return match op {
            PatchOp::Upsert { value, .. } => own_group(base, local, name, value),
            // What is added to a group that is gone there.
            PatchOp::Remove { .. }
                if named(base, "groups", name.as_str()).is_none()
                    && named(local, "groups", name.as_str()).is_some() =>
            {
                Ok(vec![op.clone()])
            }
            _ => Err(("name", format!("the group '{name}' {THEIRS}"))),
        };
    }
    if !Added::ALL.iter().any(|a| a.section() == section) {
        return Err(("section", format!("`{}` {THEIRS}", section.key())));
    };
    if named(local, section.key(), name.as_str()).is_none()
        && named(base, section.key(), name.as_str()).is_some()
    {
        return Err(("name", format!("'{name}' {THEIRS}")));
    }
    let mut done = Vec::new();
    if matches!(op, PatchOp::Remove { .. }) {
        for group in items(local, "groups") {
            let mut group = group.clone();
            let Some(members) = group.get_mut("members").and_then(Value::as_array_mut) else {
                continue;
            };
            let before = members.len();
            members.retain(|m| reference(m, section) != Some(name.as_str()));
            if members.len() != before {
                done.extend(group_op(group));
            }
        }
    }
    done.push(op.clone());
    Ok(done)
}

/// Writes what a group of the file adds, or removes it once it adds nothing.
fn group_op(group: Value) -> Option<PatchOp> {
    let name = Tag::new(group["name"].as_str()?).ok()?;
    let empty = items(&group, "members").next().is_none();
    Some(if empty {
        PatchOp::Remove {
            section: ComponentSection::Groups,
            name,
        }
    } else {
        PatchOp::Upsert {
            section: ComponentSection::Groups,
            name,
            value: group,
        }
    })
}

fn own_group(
    base: &Value,
    local: &Value,
    name: &Tag,
    value: &Value,
) -> Result<Vec<PatchOp>, (&'static str, String)> {
    let old = named(local, "groups", name.as_str());
    let short = value.as_object().is_some_and(|fields| {
        fields
            .keys()
            .all(|key| matches!(key.as_str(), "name" | "members"))
    });
    let Some(theirs) = named(base, "groups", name.as_str()) else {
        // It is gone there: what was added to it can only be taken back.
        let fewer = items(value, "members")
            .all(|item| old.is_some_and(|old| items(old, "members").any(|known| known == item)));
        if !(short && fewer) {
            return Err((
                "name",
                format!("the followed configuration has no group '{name}'; groups {THEIRS}"),
            ));
        }
        let mut left = value.clone();
        left["name"] = name.as_str().into();
        return Ok(old.and_then(|_| group_op(left)).into_iter().collect());
    };
    let has = |profile: &Value, item: &Value| {
        Added::ALL.iter().any(|kind| {
            let section = kind.section();
            reference(item, section)
                .is_some_and(|name| named(profile, section.key(), name).is_some())
        })
    };
    let mut added = json!({"name": name.as_str()});
    let mut rest = value.clone();
    let (mut list, foreign): (Vec<_>, Vec<_>) = items(value, "members")
        .cloned()
        .partition(|item| !items(theirs, "members").any(|t| t == item) && has(local, item));
    let all_own = foreign.is_empty();
    rest["members"] = Value::Array(foreign);
    for item in old.into_iter().flat_map(|old| items(old, "members")) {
        if has(base, item) && !list.contains(item) {
            list.push(item.clone());
        }
    }
    if !list.is_empty() {
        added["members"] = Value::Array(list);
    }
    if rest != *theirs && !(short && all_own) {
        return Err((
            "value",
            format!(
                "only nodes, endpoints and subscriptions added on this device can join or leave the group '{name}'; the rest of it {THEIRS}"
            ),
        ));
    }
    Ok(match (group_op(added), old) {
        (Some(PatchOp::Remove { .. }), None) => Vec::new(),
        (op, _) => op.into_iter().collect(),
    })
}

/// `local` after one of [`own_ops`]'s results.
fn step(local: &mut Value, op: &PatchOp) {
    match op {
        PatchOp::Upsert { .. } => *local = apply(local, std::slice::from_ref(op)),
        PatchOp::Remove { section, name } => {
            if let Some(list) = local[section.key()].as_array_mut() {
                list.retain(|item| item["name"] != name.as_str());
            }
        }
        PatchOp::Rename { section, name, to } => {
            if !Added::ALL.iter().any(|a| a.section() == *section) {
                return;
            };
            for list in local["groups"]
                .as_array_mut()
                .into_iter()
                .flatten()
                .filter_map(|group| group.get_mut("members")?.as_array_mut())
            {
                for member in list
                    .iter_mut()
                    .filter(|m| reference(m, *section) == Some(name.as_str()))
                {
                    if member.is_object() {
                        member["subscription"] = json!(to.as_str());
                    } else {
                        *member = json!(to.as_str());
                    }
                }
            }
            for item in local[section.key()].as_array_mut().into_iter().flatten() {
                if item["name"] == name.as_str() {
                    item["name"] = json!(to.as_str());
                }
            }
        }
        _ => {}
    }
}

/// Pointers to where the groups of a following profile name something of
/// this device.
pub(crate) fn members(profile: &Value, section: ComponentSection, name: &str) -> Vec<String> {
    let suffix = if section == ComponentSection::Subscriptions {
        "/subscription"
    } else {
        ""
    };
    if profile.get("follow").is_none() {
        return Vec::new();
    }
    items(profile, "groups")
        .enumerate()
        .flat_map(|(i, group)| {
            items(group, "members")
                .enumerate()
                .filter(move |(_, member)| reference(member, section) == Some(name))
                .map(move |(j, _)| format!("/groups/{i}/members/{j}{suffix}"))
        })
        .collect()
}
