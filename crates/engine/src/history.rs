//! How retained configuration generations compare: one notion of "the same
//! generation" for starting, recording and loading the history.
//!
//! A generation is its configuration, device settings, configuration file
//! layer under temporary modifications, temporary modifications, base
//! directory and managed source. Two adjacent generations that agree on all
//! of these and have no change of rule comments are the same. Only the
//! newer one is kept. A generation that differs says how: `diff` itemizes
//! the configuration, `rule_notes` records edits to its rule comments, and
//! `changed` names the other layers and any unitemized configuration change.
use rivulet_config::{Change, ComponentId, import::stands_for};
use rivulet_control::types::{
    ConfigView, FileLayer, HISTORY_NAMES, HISTORY_VALUES, HistoryChange, HistoryChanges,
    HistoryEntry, HistoryKind, HistoryLayer, HistoryOperation, HistoryOverlay, HistoryRule,
    HistorySource, HistoryVerb, Invalidation, Overlay,
};
use rivulet_core::component::ComponentKind;
use serde_json::Value;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};

use crate::state::{Retained, Revision};

/// What differs between two generations besides their configuration.
/// Device settings an older daemon did not record are taken as unchanged.
pub(crate) fn layers(prev: &Retained, next: &Retained) -> Vec<HistoryLayer> {
    let mut out = Vec::new();
    if let (Some(a), Some(b)) = (&prev.device, &next.device)
        && a != b
    {
        out.push(HistoryLayer::Device);
    }
    let (prev, next) = (&prev.entry, &next.entry);
    let overlays = |e: &Revision| serde_json::to_value(&e.overlays).ok();
    if prev.file_config != next.file_config || overlays(prev) != overlays(next) {
        out.push(HistoryLayer::Overlays);
    }
    if prev.base_dir != next.base_dir {
        out.push(HistoryLayer::BaseDir);
    }
    // A takeover needs its own generation even when routing stays the same.
    if prev.managed.as_ref().map(|m| &m.source) != next.managed.as_ref().map(|m| &m.source) {
        out.push(HistoryLayer::Managed);
    }
    out
}

/// The configuration `old` is called `new`, or is gone. Returns whether an
/// entry is of it.
pub(crate) fn renamed<'a>(
    entries: impl IntoIterator<Item = &'a mut Retained>,
    old: &str,
    new: Option<&str>,
) -> bool {
    let mut found = false;
    for retained in entries {
        let folded = retained.folded.iter_mut().map(|folded| &mut folded.profile);
        for profile in folded.chain([&mut retained.entry.profile]) {
            if profile.as_deref() == Some(old) {
                *profile = new.map(str::to_owned);
                found = true;
            }
        }
    }
    found
}

/// Says which configuration the generations are of that a daemon retained
/// without it: `profile`, the one in use, as far back as it was. What was in
/// use before the last switch is not known.
pub(crate) fn assign(entries: &mut [Retained], profile: &str) {
    for retained in entries.iter_mut().rev() {
        let entry = &mut retained.entry;
        if entry.profile.is_some() {
            break;
        }
        entry.profile = Some(profile.to_owned());
        if entry.source == Some(HistorySource::ProfileSwitch) {
            break;
        }
    }
}

/// Whether two generations are the same.
pub(crate) fn same(prev: &Retained, next: &Retained) -> bool {
    prev.entry.snapshot.config == next.entry.snapshot.config && layers(prev, next).is_empty()
}

/// Names what `next` changed from `prev` besides its `diff`: the layers that
/// differ, and the configuration when it differs where `diff` shows
/// nothing.
pub(crate) fn describe(prev: Option<&Retained>, next: &mut Retained) {
    let Some(prev) = prev else {
        next.entry.changed.clear();
        return;
    };
    let mut changed = layers(prev, next);
    if prev.entry.snapshot.config != next.entry.snapshot.config && next.entry.diff.is_empty() {
        changed.push(HistoryLayer::Config);
    }
    next.entry.changed = changed;
}

/// Brings retained generations to the rule: one that shows no change names
/// what differs from the one before it, then adjacent generations that are
/// the same keep only the newest. Returns whether anything changed.
pub(crate) fn normalize<C>(entries: &mut C) -> bool
where
    C: Entries,
{
    let mut touched = false;
    for i in 1..entries.count() {
        let shown = {
            let e = &entries.at(i).entry;
            !e.diff.is_empty() || !e.changed.is_empty() || !e.rule_notes.is_empty()
        };
        if !shown {
            let prev = entries.at(i - 1).clone();
            let next = entries.at_mut(i);
            describe(Some(&prev), next);
            touched |= !next.entry.changed.is_empty();
        }
    }
    collapse(entries) || touched
}

/// Keeps only the newest of adjacent generations that are the same. The
/// kept one takes what made the first of them (its diff, source, actor and
/// what it changed and dropped), which is the change into that state; its
/// generation and time stay its own, and it answers for the others'. A generation that names a change is
/// never folded, which keeps a change the earlier one could not record
/// (device settings saved by a daemon that did not record them). Returns
/// whether anything was removed.
pub(crate) fn collapse<C>(entries: &mut C) -> bool
where
    C: Entries,
{
    let mut removed = false;
    let mut i = 1;
    while i < entries.count() {
        let next = entries.at(i);
        // A conversion retains a private source file for rollback. Equal
        // routing can belong to different files, or predate the conversion.
        let prev = entries.at(i - 1);
        if prev.original.is_none()
            && next.original.is_none()
            && next.entry.changed.is_empty()
            && next.entry.rule_notes.is_empty()
            && same(prev, next)
        {
            let first = entries.remove(i - 1);
            entries.at_mut(i - 1).fold(&first);
            let first = first.entry;
            let kept = &mut entries.at_mut(i - 1).entry;
            kept.diff = first.diff;
            kept.rule_notes = first.rule_notes;
            kept.changed = first.changed;
            kept.source = first.source;
            kept.actor = first.actor;
            kept.account = first.account;
            kept.from_device = first.from_device;
            kept.invalidated = first.invalidated;
            kept.profile = kept.profile.take().or(first.profile);
            kept.conversion_report = first.conversion_report;
            removed = true;
        } else {
            i += 1;
        }
    }
    removed
}

/// Makes room for one more: the oldest that a paired device made goes before
/// the oldest there is, so that no device can push out what was here before
/// it. One that others are folded into is not only the device's.
pub(crate) fn evict<C>(entries: &mut C)
where
    C: Entries,
{
    let before_last = 0..entries.count().saturating_sub(1);
    let of_device = |i: &usize| {
        let retained = entries.at(*i);
        retained.entry.from_device.is_some() && retained.folded.is_empty()
    };
    let oldest = before_last.into_iter().find(of_device).unwrap_or(0);
    entries.remove(oldest);
}

/// The retained history as a list or a queue.
pub(crate) trait Entries {
    fn count(&self) -> usize;
    fn at(&self, i: usize) -> &Retained;
    fn at_mut(&mut self, i: usize) -> &mut Retained;
    fn remove(&mut self, i: usize) -> Retained;
}

impl Entries for Vec<Retained> {
    fn count(&self) -> usize {
        self.len()
    }
    fn at(&self, i: usize) -> &Retained {
        &self[i]
    }
    fn at_mut(&mut self, i: usize) -> &mut Retained {
        &mut self[i]
    }
    fn remove(&mut self, i: usize) -> Retained {
        Vec::remove(self, i)
    }
}

impl Entries for std::collections::VecDeque<Retained> {
    fn count(&self) -> usize {
        self.len()
    }
    fn at(&self, i: usize) -> &Retained {
        &self[i]
    }
    fn at_mut(&mut self, i: usize) -> &mut Retained {
        &mut self[i]
    }
    fn remove(&mut self, i: usize) -> Retained {
        std::collections::VecDeque::remove(self, i).expect("index in range")
    }
}

/// The configuration file layer of a generation.
fn file_layer(e: &Revision) -> &Value {
    e.file_config.as_ref().unwrap_or(&e.snapshot.config)
}

/// Whether `e` changed the device settings of `prev` alone. Going back never
/// changes those, so there is nothing to go back to in between.
fn device_only(prev: &Revision, e: &Revision) -> bool {
    e.changed == [HistoryLayer::Device]
        && prev.snapshot.config == e.snapshot.config
        && prev.profile == e.profile
}

/// Whether the routing became the provider's or the user's own from `prev`
/// to `e`. The provider's nodes and groups are what they were, in another
/// form: listed, or from a subscription.
fn changes_hands(prev: &Revision, e: &Revision) -> bool {
    prev.profile == e.profile && prev.managed.is_some() != e.managed.is_some()
}

/// Whether another configuration came into use between `prev` and `e`.
fn switches(prev: &Revision, e: &Revision) -> bool {
    match (&prev.profile, &e.profile) {
        (Some(prev), Some(e)) => prev != e,
        _ => e.source == Some(HistorySource::ProfileSwitch),
    }
}

/// The retained generations as `config.history` lists them, oldest first:
/// one for all that differ in device settings only, with the number of the
/// newest and what made the first.
pub(crate) fn list(entries: &[&Revision]) -> Vec<HistoryEntry> {
    let mut versions: Vec<(&Revision, u64)> = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        let generation = e.snapshot.generation;
        match versions.last_mut() {
            Some((_, newest)) if device_only(entries[i - 1], e) => *newest = generation,
            _ => versions.push((e, generation)),
        }
    }
    versions
        .iter()
        .enumerate()
        .map(|(i, &(e, generation))| {
            let restored = (e.source == Some(HistorySource::Rollback))
                .then(|| {
                    // The version just before is the one rolled back from.
                    versions[..i.saturating_sub(1)]
                        .iter()
                        .rfind(|(old, _)| file_layer(old) == file_layer(e))
                })
                .flatten()
                .map(|(_, generation)| *generation);
            let prev = i.checked_sub(1).map(|p| versions[p].0);
            let hands = prev.is_some_and(|prev| changes_hands(prev, e));
            let source = match e.source {
                Some(HistorySource::Write) if hands && e.managed.is_some() => {
                    Some(HistorySource::HandBack)
                }
                source => source,
            };
            // The source says that much.
            let told = matches!(
                source,
                Some(HistorySource::Takeover | HistorySource::HandBack)
            );
            let switched = prev.is_some_and(|prev| switches(prev, e));
            let changes = if switched {
                HistoryChanges::default()
            } else {
                changes(prev, e, hands)
            };
            let dropped = |o: &&Overlay| e.invalidated.iter().any(|i| i.overlay.id == o.id);
            let ended: Vec<_> = gone(prev, e).filter(|o| !dropped(o)).map(overlay).collect();
            let shown = !ended.is_empty() || changes != HistoryChanges::default();
            HistoryEntry {
                generation,
                applied_at_ms: e.applied_at_ms,
                actor: e.actor.clone(),
                account: e.account.clone(),
                from_device: e.from_device.clone(),
                source,
                profile: e.profile.clone(),
                restored,
                switched,
                changes,
                changed: e
                    .changed
                    .iter()
                    .copied()
                    .filter(|layer| match layer {
                        _ if switched => false,
                        HistoryLayer::Device => false,
                        HistoryLayer::Overlays => !shown,
                        // Changing hands, even by rollback, leaves the address alone.
                        HistoryLayer::Managed => !told && !hands,
                        _ => true,
                    })
                    .collect(),
                overlays: e.overlays.iter().map(overlay).collect(),
                ended,
                invalidated: e
                    .invalidated
                    .iter()
                    .map(|i| Invalidation {
                        id: i.overlay.id,
                        reason: i.reason.clone(),
                        details: i.details.clone(),
                    })
                    .collect(),
            }
        })
        .collect()
}

/// The generation's content as `config.get` returns it. The file's own text
/// is kept only for the generation in effect.
pub(crate) fn view(e: &Revision) -> ConfigView {
    let source = e.managed.as_ref().map(|m| &m.source);
    let with_source = |config: &Value| {
        let mut config = config.clone();
        if let Some(source) = source {
            config["managed"] = source.clone();
        }
        config
    };
    let mut report = e.conversion_report.clone();
    for item in report.iter_mut().flat_map(|r| &mut r.items) {
        // Free text attached to a device key may repeat the key. The private
        // history file retains the complete report.
        if item.kind == rivulet_config::structure::DEVICE_COMMENT {
            item.reason = "device comment retained in the local conversion report".into();
        }
    }
    ConfigView {
        generation: e.snapshot.generation,
        config: with_source(&e.snapshot.config),
        file: FileLayer {
            profile: e.profile.clone(),
            config: with_source(file_layer(e)),
            path: None,
            from_file: false,
            text: None,
        },
        overlays: e.overlays.clone(),
        rule_blocks: Vec::new(),
        rule_comments: Vec::new(),
        managed_sections: vec![],
        subscriptions: Default::default(),
        conversion_report: report,
    }
}

fn overlay(o: &Overlay) -> HistoryOverlay {
    let ops = o.ops.as_array().map_or(&[][..], Vec::as_slice);
    let text = |v: &Value| v.as_str().map(str::to_owned);
    HistoryOverlay {
        id: o.id,
        note: o.note.clone(),
        count: ops.len() as u64,
        ops: ops
            .iter()
            .take(HISTORY_NAMES)
            .map(|op| HistoryOperation {
                op: text(&op["op"]).unwrap_or_default(),
                section: text(&op["section"]),
                name: text(&op["name"]).or_else(|| text(&op["value"]["name"])),
                to: text(&op["to"]),
                rule: op.get("rule").cloned(),
            })
            .collect(),
    }
}

/// The temporary modifications of `prev` that `e` no longer has.
fn gone<'a>(prev: Option<&'a Revision>, e: &'a Revision) -> impl Iterator<Item = &'a Overlay> {
    let kept = |o: &&Overlay| e.overlays.iter().all(|other| other.id != o.id);
    prev.into_iter().flat_map(|p| &p.overlays).filter(kept)
}

/// Items by kind and change, with the first of each.
#[derive(Default)]
struct Items(BTreeMap<(HistoryKind, HistoryVerb), HistoryChange>);

impl Items {
    fn add(
        &mut self,
        kind: HistoryKind,
        change: HistoryVerb,
        name: Option<&str>,
    ) -> &mut HistoryChange {
        let item = self
            .0
            .entry((kind, change))
            .or_insert_with(|| HistoryChange {
                kind,
                change,
                count: 0,
                names: Vec::new(),
                rules: Vec::new(),
                nodes: None,
            });
        item.count += 1;
        if item.names.len() < HISTORY_NAMES {
            item.names.extend(name.map(str::to_owned));
        }
        item
    }

    fn rule(&mut self, change: HistoryVerb, rule: HistoryRule) {
        let item = self.add(HistoryKind::Rule, change, rule.name.as_deref());
        if item.rules.len() < HISTORY_NAMES {
            item.rules.push(rule);
        }
    }

    /// `nodes`: how many it has, when that is known.
    fn subscription(&mut self, change: HistoryVerb, name: &str, nodes: Option<&u64>) {
        let item = self.add(HistoryKind::Subscription, change, Some(name));
        let others = if item.count == 1 { Some(0) } else { item.nodes };
        item.nodes = others.zip(nodes).map(|(others, nodes)| others + nodes);
    }
}

/// What the shared configuration changed. `hands`: see [`changes_hands`].
fn changes(prev: Option<&Revision>, e: &Revision, hands: bool) -> HistoryChanges {
    let mut items = Items::default();
    let (now, was) = (
        &*e.snapshot.config,
        prev.map_or(&Value::Null, |p| &*p.snapshot.config),
    );
    let (groups, old_groups) = (names(now, "groups"), names(was, "groups"));
    let (sources, old_sources) = (by_name(now), by_name(was));
    let (nodes, old_nodes) = (single_nodes(now), single_nodes(was));
    let mut touched = BTreeSet::new();
    // Handed back, every node and group is the provider's.
    let shown = |verb| !hands || verb == HistoryVerb::Added && e.managed.is_none();
    for c in &e.diff.components {
        let (verb, groups) = match c.change {
            Change::Added => (HistoryVerb::Added, &groups),
            Change::Modified => (HistoryVerb::Modified, &groups),
            Change::Removed => (HistoryVerb::Removed, &old_groups),
        };
        let name = c.id.tag.as_str();
        if c.id.kind == ComponentKind::Outbound
            && (sources.contains_key(name) || old_sources.contains_key(name))
        {
            touched.insert(name);
            continue;
        }
        if nodes.contains_key(name) || old_nodes.contains_key(name) {
            continue;
        }
        let kind = kind(&c.id, groups);
        // A device's entrances are its settings.
        if kind != HistoryKind::Inbound && shown(verb) {
            items.add(kind, verb, Some(name));
        }
    }
    if let Some(prev) = prev {
        // What the provider's nodes come from is the same before and after.
        let provider = [prev, e]
            .into_iter()
            .filter(|_| hands)
            .find_map(|e| e.managed.as_ref())
            .and_then(|managed| managed.source["url"].as_str());
        let theirs = |source: &Value| provider.is_some() && source["url"].as_str() == provider;
        for (name, source) in &sources {
            let verb = match old_sources.get(name) {
                None if !theirs(source) => HistoryVerb::Added,
                Some(old) if old != source || touched.contains(name) => HistoryVerb::Modified,
                _ => continue,
            };
            items.subscription(verb, name, e.brought.get(*name));
        }
        for (name, source) in &old_sources {
            if !sources.contains_key(name) && !theirs(source) {
                items.subscription(HistoryVerb::Removed, name, prev.brought.get(*name));
            }
        }
    }
    let ended: Vec<&Overlay> = gone(prev, e).collect();
    // Without an earlier generation to compare with, `diff` says all there is.
    let rules_moved = prev.is_some()
        && (e.diff.route_rules_changed || !ended.is_empty())
        && compare_rules(
            &rules_without(was, &ended, &old_nodes),
            &rules_without(now, &[], &nodes),
            &mut items,
        );
    let fallback = |config: &Value, nodes| {
        let target = config["final"].as_str();
        target.map(|name| plain_name(name, nodes).to_owned())
    };
    let (target, old_target) = (fallback(now, &nodes), fallback(was, &old_nodes));
    HistoryChanges {
        items: items.0.into_values().collect(),
        fallback: target.filter(|now| prev.is_some() && Some(now) != old_target.as_ref()),
        rule_notes: e.rule_notes.clone(),
        rules_moved,
        route_rules_changed: e.diff.route_rules_changed,
        route_settings_changed: e.diff.route_settings_changed,
        dns_rules_changed: e.diff.dns_rules_changed,
        dns_settings_changed: e.diff.dns_settings_changed,
        control_changed: false,
        latency_test_changed: e.diff.latency_test_changed,
        subscriptions_changed: e.diff.subscriptions_changed && !hands,
    }
}

fn kind(id: &ComponentId, groups: &BTreeSet<&str>) -> HistoryKind {
    match id.kind {
        ComponentKind::Inbound => HistoryKind::Inbound,
        ComponentKind::Outbound if groups.contains(id.tag.as_str()) => HistoryKind::Group,
        ComponentKind::Outbound => HistoryKind::Node,
        ComponentKind::Endpoint => HistoryKind::Endpoint,
        ComponentKind::DnsServer => HistoryKind::DnsServer,
        ComponentKind::RuleSet => HistoryKind::RuleSet,
    }
}

fn section<'a>(config: &'a Value, section: &str) -> impl Iterator<Item = &'a Value> {
    config[section].as_array().into_iter().flatten()
}

fn names<'a>(config: &'a Value, of: &str) -> BTreeSet<&'a str> {
    section(config, of)
        .filter_map(|item| item["name"].as_str())
        .collect()
}

/// The subscriptions of a configuration.
fn by_name(config: &Value) -> BTreeMap<&str, &Value> {
    section(config, "subscriptions")
        .filter_map(|source| Some((source["name"].as_str()?, source)))
        .collect()
}

/// The nodes that groups made for a single one stand for: a rule for such a
/// group is one for its node.
fn single_nodes(config: &Value) -> BTreeMap<&str, &str> {
    section(config, "groups")
        .filter_map(|group| Some((group["name"].as_str()?, stands_for(group)?)))
        .collect()
}

fn plain_name<'a>(name: &'a str, nodes: &BTreeMap<&str, &'a str>) -> &'a str {
    nodes.get(name).copied().unwrap_or(name)
}

/// The rules of `config` but those that `ended` had added, with `nodes`
/// themselves in place of the groups that stand for them.
fn rules_without<'a>(
    config: &'a Value,
    ended: &[&Overlay],
    nodes: &BTreeMap<&str, &str>,
) -> Vec<Cow<'a, Value>> {
    let mut rules: Vec<_> = section(config, "rules").collect();
    let ops = ended.iter().filter_map(|o| o.ops.as_array()).flatten();
    for op in ops.filter(|op| op["op"] == "insert_rule" && op["section"] == "rules") {
        if let Some(at) = rules.iter().position(|rule| **rule == op["value"]) {
            rules.remove(at);
        }
    }
    let plain = |rule: &'a Value| {
        let node = rule["to"].as_str().and_then(|to| nodes.get(to));
        node.map_or(Cow::Borrowed(rule), |node| {
            let mut rule = rule.clone();
            rule["to"] = Value::from(*node);
            Cow::Owned(rule)
        })
    };
    rules.into_iter().map(plain).collect()
}

/// Adds what happened to the rules. Returns whether those that are in both
/// only are in another order.
fn compare_rules(before: &[Cow<Value>], after: &[Cow<Value>], items: &mut Items) -> bool {
    let start = before.iter().zip(after).take_while(|(a, b)| a == b).count();
    let (before, after) = (&before[start..], &after[start..]);
    let end = before
        .iter()
        .rev()
        .zip(after.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let mut old: Vec<Option<&Value>> = before[..before.len() - end]
        .iter()
        .map(|rule| Some(&**rule))
        .collect();
    let new = &after[..after.len() - end];
    // Which of the old rules each one is: that of its name, else the same
    // rule, else one for the same traffic, unless both have a name.
    let mut was: Vec<Option<(usize, &Value)>> = vec![None; new.len()];
    let is: [fn(&Value, &Value) -> bool; 3] = [
        |a, b| a["name"].is_string() && a["name"] == b["name"],
        |a, b| a == b,
        |a, b| !(a["name"].is_string() && b["name"].is_string()) && conditions(a).eq(conditions(b)),
    ];
    for is in is {
        for (rule, was) in new.iter().zip(&mut was).filter(|(_, was)| was.is_none()) {
            let same = |old: &Option<&Value>| old.is_some_and(|old| is(old, rule));
            *was = old
                .iter()
                .position(same)
                .and_then(|at| old[at].take().map(|old| (at, old)));
        }
    }
    let off = |rule: &Value| rule["disabled"] == true;
    for (rule, was) in new.iter().zip(&was) {
        let Some((_, old)) = was else {
            items.rule(HistoryVerb::Added, brief(None, rule));
            continue;
        };
        match (off(old), off(rule)) {
            (false, true) => items.rule(HistoryVerb::Disabled, brief(Some(old), rule)),
            (true, false) => items.rule(HistoryVerb::Enabled, brief(Some(old), rule)),
            _ => {}
        }
        if !same_rule(old, rule) {
            items.rule(HistoryVerb::Modified, brief(Some(old), rule));
        }
    }
    for old in old.iter().flatten() {
        items.rule(HistoryVerb::Removed, brief(Some(old), old));
    }
    old.iter().all(Option::is_none)
        && was.iter().all(Option::is_some)
        && !was.iter().flatten().is_sorted_by_key(|(at, _)| *at)
}

/// What of a rule is not which traffic it is for.
const NOT_CONDITIONS: [&str; 6] = ["name", "disabled", "to", "action", "method", "resolve"];

fn conditions(rule: &Value) -> impl Iterator<Item = (&String, &Value)> {
    let fields: BTreeMap<_, _> = rule
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(key, _)| !NOT_CONDITIONS.contains(&key.as_str()))
        .collect();
    fields.into_iter()
}

/// The conditions that tell what a rule is about, the most telling first.
const TELLING: [&str; 13] = [
    "domain_suffix",
    "domain",
    "domain_wildcard",
    "domain_keyword",
    "domain_regex",
    "rule_set",
    "process_name",
    "process_path",
    "package_name",
    "ip_cidr",
    "source_ip_cidr",
    "port",
    "protocol",
];

/// `rule` in short, with where it sends traffic if that is not so in `old`.
fn brief(old: Option<&Value>, rule: &Value) -> HistoryRule {
    let new = |field: &str| old.is_none_or(|old| old[field] != rule[field]);
    let field = TELLING
        .into_iter()
        .find(|field| !rule[*field].is_null())
        .or_else(|| {
            let mut fields = conditions(rule).map(|(key, _)| key.as_str());
            fields.find(|key| !matches!(*key, "all" | "any" | "not"))
        });
    let values = match field.map(|field| &rule[field]) {
        Some(Value::Array(values)) => &values[..],
        Some(value) => std::slice::from_ref(value),
        None => &[],
    };
    let text = |value: &Value| match value {
        Value::String(text) => text.clone(),
        value => value.to_string(),
    };
    HistoryRule {
        name: rule["name"].as_str().map(str::to_owned),
        field: field.map(str::to_owned),
        values: values.iter().take(HISTORY_VALUES).map(text).collect(),
        count: values.len() as u64,
        to: rule["to"].as_str().filter(|_| new("to")).map(str::to_owned),
        rejects: rule["action"] == "reject" && new("action"),
    }
}

/// Whether two rules differ in nothing but being in effect.
fn same_rule(a: &Value, b: &Value) -> bool {
    let fields = |rule: &Value| -> BTreeMap<String, Value> {
        let fields = rule.as_object().into_iter().flatten();
        fields
            .filter(|(key, _)| *key != "disabled")
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect()
    };
    fields(a) == fields(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Document;
    use serde_json::json;

    fn revision(generation: u64, config: Value, source: HistorySource) -> Revision {
        Revision {
            profile: None,
            conversion_report: None,
            rule_notes: Vec::new(),
            snapshot: Document {
                generation,
                config: config.into(),
            },
            diff: serde_json::from_value::<Wrapper>(json!({"diff": {
                "components": [], "affected": [], "route_rules_changed": true,
                "dns_rules_changed": false, "route_settings_changed": false,
                "dns_settings_changed": false,
            }}))
            .unwrap()
            .diff,
            applied_at_ms: 0,
            actor: None,
            account: None,
            from_device: None,
            base_dir: None,
            file_config: None,
            managed: None,
            overlays: vec![],
            brought: BTreeMap::new(),
            source: Some(source),
            invalidated: vec![],
            changed: vec![],
        }
    }
    #[derive(serde::Deserialize)]
    struct Wrapper {
        #[serde(deserialize_with = "rivulet_control::deserialize_plan")]
        diff: rivulet_config::Plan,
    }
    fn said(e: &HistoryEntry) -> Vec<(HistoryVerb, Vec<&str>)> {
        e.changes
            .items
            .iter()
            .map(|i| (i.change, i.names.iter().map(String::as_str).collect()))
            .collect()
    }

    #[test]
    fn rules_are_named_by_what_happened_to_them() {
        let rule = |name: &str, to: &str| json!({"name": name, "port": 1, "to": to});
        let config = |rules: Value, target: &str| json!({"rules": rules, "final": target});
        let first = config(json!([rule("a", "x"), rule("b", "x"), rule("c", "x")]), "x");
        let mut off = rule("b", "x");
        off["disabled"] = json!(true);
        let second = config(json!([rule("a", "y"), off, rule("d", "x")]), "y");
        let moved = config(json!([rule("b", "x"), rule("a", "x"), rule("c", "x")]), "x");
        let entries = [
            revision(1, first.clone(), HistorySource::Startup),
            revision(2, second.clone(), HistorySource::Write),
            revision(3, second, HistorySource::Device),
            revision(4, first, HistorySource::Rollback),
            revision(5, moved, HistorySource::Write),
        ];
        let list = list(&entries.iter().collect::<Vec<_>>());
        assert!(list[0].changes.items.is_empty() && list[0].changes.route_rules_changed);
        assert_eq!(
            said(&list[1]),
            [
                (HistoryVerb::Added, vec!["d"]),
                (HistoryVerb::Modified, vec!["a"]),
                (HistoryVerb::Removed, vec!["c"]),
                (HistoryVerb::Disabled, vec!["b"]),
            ]
        );
        assert_eq!(list[1].changes.fallback.as_deref(), Some("y"));
        assert_eq!(list[3].restored, Some(1));
        assert!(list[4].changes.rules_moved && list[4].changes.items.is_empty());
        assert_eq!(list[4].restored, None);
    }

    fn briefs(e: &HistoryEntry) -> Vec<(HistoryVerb, &HistoryRule)> {
        let items = e.changes.items.iter();
        items
            .flat_map(|i| i.rules.iter().map(|rule| (i.change, rule)))
            .collect()
    }

    #[test]
    fn rules_without_a_name_say_what_they_are_about() {
        let one = |to: &str| json!({"port": 1, "domain_suffix": ["a.test", "b.test"], "to": to});
        let ads = json!({"rule_set": "ads", "action": "reject"});
        let rest = json!({"network": "udp", "to": "x"});
        let entries = [
            revision(
                1,
                json!({"rules": [one("x"), rest]}),
                HistorySource::Startup,
            ),
            revision(
                2,
                json!({"rules": [ads, one("y"), rest]}),
                HistorySource::Write,
            ),
            revision(3, json!({"rules": [rest, one("y")]}), HistorySource::Write),
        ];
        let list = list(&entries.iter().collect::<Vec<_>>());
        let rule = |field: &str, values: &[&str]| HistoryRule {
            field: Some(field.into()),
            values: values.iter().map(|v| (*v).to_owned()).collect(),
            count: values.len() as u64,
            ..HistoryRule::default()
        };
        assert_eq!(
            briefs(&list[1]),
            [
                (
                    HistoryVerb::Added,
                    &HistoryRule {
                        rejects: true,
                        ..rule("rule_set", &["ads"])
                    }
                ),
                (
                    HistoryVerb::Modified,
                    &HistoryRule {
                        to: Some("y".into()),
                        ..rule("domain_suffix", &["a.test", "b.test"])
                    }
                ),
            ]
        );
        assert_eq!(
            briefs(&list[2]),
            [(HistoryVerb::Removed, &rule("rule_set", &["ads"]))]
        );
        assert!(!list[2].changes.rules_moved);
    }

    #[test]
    fn another_configuration_is_not_compared_with_the_one_before() {
        let rules = |to: &str| json!({"rules": [{"port": 1, "to": to}]});
        let of = |profile: &str, mut revision: Revision| {
            revision.profile = Some(profile.into());
            revision.changed = vec![HistoryLayer::BaseDir, HistoryLayer::Overlays];
            revision
        };
        let entries = [
            of("a", revision(1, rules("x"), HistorySource::Startup)),
            of("b", revision(2, rules("y"), HistorySource::ProfileSwitch)),
            of("b", revision(3, rules("z"), HistorySource::Write)),
        ];
        let list = list(&entries.iter().collect::<Vec<_>>());
        assert!(list[1].switched && list[1].changed.is_empty());
        assert_eq!(list[1].changes, HistoryChanges::default());
        assert!(!list[2].switched && list[2].changes.items.len() == 1);
        // The rule says what the layer would.
        assert_eq!(list[2].changed, [HistoryLayer::BaseDir]);
    }

    #[test]
    fn a_subscription_says_how_many_nodes_it_brought() {
        let source = |name: &str| json!({"name": name, "url": format!("https://{name}.test")});
        let mut entries = [
            revision(
                1,
                json!({"subscriptions": [source("a")]}),
                HistorySource::Startup,
            ),
            revision(
                2,
                json!({"subscriptions": [source("a"), source("b")]}),
                HistorySource::Takeover,
            ),
            revision(
                3,
                json!({"subscriptions": [source("c")]}),
                HistorySource::Write,
            ),
        ];
        entries[0].brought = [("a".to_owned(), 4)].into();
        entries[1].brought = [("a".to_owned(), 4), ("b".to_owned(), 6)].into();
        let list = list(&entries.iter().collect::<Vec<_>>());
        let said = |e: &HistoryEntry| -> Vec<_> {
            let items = e.changes.items.iter().cloned();
            items
                .map(|i| (i.kind, i.change, i.names, i.nodes))
                .collect()
        };
        let kind = HistoryKind::Subscription;
        let names = |of: &[&str]| of.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            said(&list[1]),
            [(kind, HistoryVerb::Added, names(&["b"]), Some(6))]
        );
        assert_eq!(
            said(&list[2]),
            [
                (kind, HistoryVerb::Added, names(&["c"]), None),
                (kind, HistoryVerb::Removed, names(&["a", "b"]), Some(10)),
            ]
        );
    }

    #[test]
    fn overlays_are_listed_without_the_values_they_set() {
        let ops: Vec<_> = (0..20)
            .map(|i| {
                json!({"op": "upsert", "section": "nodes", "name": format!("n{i}"),
                "value": {"name": format!("n{i}"), "password": "hunter2"}})
            })
            .chain([json!({"op": "insert_rule", "section": "rules", "before": 0})])
            .collect();
        let listed = overlay(&Overlay {
            id: 3,
            ops: json!(ops),
            requires: vec![],
            actor: None,
            account: None,
            note: None,
            created_at_ms: 0,
            expires_at_ms: None,
            connection_policy: None,
        });
        assert_eq!((listed.count, listed.ops.len()), (21, HISTORY_NAMES));
        assert_eq!(listed.ops[1].name.as_deref(), Some("n1"));
        assert!(!serde_json::to_string(&listed).unwrap().contains("hunter2"));
    }
}
