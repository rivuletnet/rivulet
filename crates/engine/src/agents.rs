//! What coding agents and paired devices changed lately, and putting it back.
//!
//! Such a change is recorded as the state before it and after it. Changes
//! of one agent or device at most [`TOGETHER_MS`] apart are one record, from before the
//! first to after the last. Whatever someone else changes afterwards is
//! theirs: it leaves the record, so undoing never takes it back. The
//! configuration file is one text and cannot be split that way; once someone
//! else changed it, the record says it cannot be undone.
//!
//! Records live in memory for [`KEPT_MS`] or [`LEFT_KEPT_MS`]: they are for telling the user what
//! just happened. The configuration history keeps what was changed.
//!
//! What a paired device changes can cut it off from here, so it has to say that
//! it still gets through ([`crate::link::manage`]). Until then the change is
//! [`Pending`], and [`Engine::take_back`] undoes it as a user would: by its
//! record, leaving what others did.
use crate::{
    Engine, FlowPolicy,
    apply::{Actor, ControlState},
    engine::{ControlGuard, EngineError, Inner},
    layers::{Edit, OverlayEntry, Restored, now_ms},
    link::{
        journal::{self, Files, Interrupted, Journal},
        manage::{CONFIRM, Wants, not_last},
    },
    profiles::Selection,
    snapshot::{Role, Snapshot},
};
use rivulet_config::{Config, Section};
use rivulet_control::{
    Event, FlowEndReason, FromDevice, Requester,
    types::{AgentChange, AgentSelection, HistorySource, LogLevel, SectionChange},
};
use rivulet_core::{reason::Reason, tag::Tag};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
    sync::Arc,
};

/// Changes of one agent further apart than this are told apart.
const TOGETHER_MS: u64 = 10 * 60 * 1000;
/// How long after its last change a record is kept.
const KEPT_MS: u64 = 60 * 60 * 1000;
/// The same for one that was to be taken back and could not be: whoever sits
/// here has to see to it.
const LEFT_KEPT_MS: u64 = 24 * KEPT_MS;
/// Records kept at most, of agents and of devices each, so that no device
/// pushes out what an agent did; the oldest goes first.
const KEPT: usize = 16;
/// Changes that do not hold any more are kept for each agent or device at
/// most; the oldest goes first.
const GONE: usize = 8;
/// Who takes back what was not confirmed, in the history.
const TAKER: &str = "not confirmed";

/// The configuration file layer, as far as a change to it matters here.
#[derive(Clone, Debug)]
struct File {
    /// The profile selected, if one was, and since when.
    profile: Option<String>,
    epoch: Option<u64>,
    path: Option<PathBuf>,
    base_dir: Option<PathBuf>,
    text: Option<Arc<str>>,
    config: Arc<Config>,
}
impl File {
    fn same(&self, other: &Self) -> bool {
        self.path == other.path
            && match (&self.text, &other.text) {
                (Some(a), Some(b)) => a == b,
                _ => self.config.value() == other.config.value(),
            }
    }
}

/// Everything an agent can change that can be put back.
#[derive(Clone, Debug)]
struct State {
    generation: u64,
    file: File,
    overlays: Vec<OverlayEntry>,
    device: Map<String, Value>,
    mode: String,
    selections: BTreeMap<Tag, Tag>,
}
impl State {
    fn of(inner: &Inner, ctl: &ControlState) -> Self {
        let snapshot = inner.snapshot.load();
        Self {
            generation: snapshot.generation().0,
            file: File {
                profile: ctl.layers.profile().map(str::to_owned),
                epoch: ctl.layers.selection.as_ref().and_then(|s| s.epoch),
                path: ctl.layers.path.clone(),
                base_dir: snapshot.base_dir.clone(),
                text: ctl.layers.file.text.clone(),
                config: ctl.layers.file.local().clone(),
            },
            overlays: ctl.layers.overlays.clone(),
            device: snapshot
                .config()
                .device()
                .as_object()
                .cloned()
                .unwrap_or_default(),
            mode: inner.env.state.mode(),
            selections: inner.env.state.selection_facts().0,
        }
    }
    fn overlay(&self, id: u64) -> bool {
        self.overlays.iter().any(|o| o.wire.id == id)
    }
    fn files(&self) -> Files {
        let file = &self.file;
        Files {
            selection: file.profile.clone().map(|name| Selection {
                name,
                epoch: file.epoch,
                capture: None,
            }),
            text: file.text.as_deref().map(str::to_owned),
            overlays: self.overlays.iter().map(|o| o.wire.clone()).collect(),
            selections: self.selections.clone(),
        }
    }
}

/// Gives up the entries someone else changed since `after`: both sides take
/// the value they have now.
fn leave<K: Ord + Clone, V: PartialEq + Clone>(
    before: &mut BTreeMap<K, V>,
    after: &mut BTreeMap<K, V>,
    now: &BTreeMap<K, V>,
) {
    let keys: BTreeSet<K> = after.keys().chain(now.keys()).cloned().collect();
    for key in keys {
        let value = now.get(&key);
        if after.get(&key) == value {
            continue;
        }
        for side in [&mut *before, &mut *after] {
            match value {
                Some(value) => side.insert(key.clone(), value.clone()),
                None => side.remove(&key),
            };
        }
    }
}

fn differing<'a, K: Ord, V: PartialEq>(
    before: &'a BTreeMap<K, V>,
    after: &'a BTreeMap<K, V>,
) -> Vec<&'a K> {
    let keys: BTreeSet<&K> = before.keys().chain(after.keys()).collect();
    keys.into_iter()
        .filter(|k| before.get(*k) != after.get(*k))
        .collect()
}

fn sorted(map: &Map<String, Value>) -> BTreeMap<String, Value> {
    map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
}

/// Who made a change: an agent, or a paired device.
#[derive(Clone, Debug, Default)]
struct By {
    actor: Option<String>,
    device: Option<String>,
    viewer: Option<String>,
}
impl By {
    fn of(requester: Requester) -> Self {
        let from = requester.device;
        Self {
            actor: requester.actor,
            viewer: from.as_ref().and_then(|from| from.viewer.clone()),
            device: from.map(|from| from.id),
        }
    }
    /// A device stays the same whatever it is called, and whoever asks there.
    fn same(&self, other: &Self) -> bool {
        self.device == other.device && (self.device.is_some() || self.actor == other.actor)
    }
}

#[derive(Clone, Debug)]
struct Record {
    id: u64,
    by: By,
    since_ms: u64,
    at_ms: u64,
    before: State,
    after: State,
    /// It was not confirmed, and could not be taken back.
    left: bool,
}
/// When what was done at `at_ms` is not told any more.
fn expiry(at_ms: u64, left: bool) -> u64 {
    at_ms.saturating_add(if left { LEFT_KEPT_MS } else { KEPT_MS })
}

impl Record {
    fn touches_file(&self) -> bool {
        !self.before.file.same(&self.after.file)
    }
    /// Whether it leaves another profile selected.
    fn switches(&self) -> bool {
        self.before.file.path != self.after.file.path
    }

    /// Leaves out what `now` shows someone else changed since the record's
    /// last change.
    fn settle(&mut self, now: &State) {
        let away = self.away(now);
        let (before, after) = (&mut self.before, &mut self.after);
        if after.mode != now.mode {
            before.mode.clone_from(&now.mode);
            after.mode.clone_from(&now.mode);
        }
        leave(
            &mut before.selections,
            &mut after.selections,
            &now.selections,
        );
        let mut sides = (sorted(&before.device), sorted(&after.device));
        leave(&mut sides.0, &mut sides.1, &sorted(&now.device));
        before.device = sides.0.into_iter().collect();
        after.device = sides.1.into_iter().collect();
        if away {
            return;
        }
        // One gone since is gone on both sides; one new since is on both.
        let gone: BTreeSet<u64> = after
            .overlays
            .iter()
            .map(|o| o.wire.id)
            .filter(|id| !now.overlay(*id))
            .collect();
        for side in [&mut *before, &mut *after] {
            side.overlays.retain(|o| !gone.contains(&o.wire.id));
        }
        for new in &now.overlays {
            if after.overlay(new.wire.id) {
                continue;
            }
            for side in [&mut *before, &mut *after] {
                if !side.overlay(new.wire.id) {
                    side.overlays.push(new.clone());
                }
            }
        }
        // The file cannot be split: it is still the agent's, put back as it
        // was, or someone else's, which `AgentChange::undoable` tells.
        if before.file.same(&after.file) {
            before.file = now.file.clone();
            after.file = now.file.clone();
        } else if before.file.same(&now.file) {
            after.file = now.file.clone();
        }
    }

    /// Whether what it did to temporary modifications is of a profile that is
    /// not in use: they come back with it when the switch is undone.
    fn away(&self, now: &State) -> bool {
        let (added, removed) = self.all_overlays();
        !self.switches()
            && self.after.file.path != now.file.path
            && !(added.is_empty() && removed.is_empty())
    }

    /// The temporary modifications added and removed, of the profile in use.
    fn overlays(&self, now: &State) -> (Vec<&OverlayEntry>, Vec<&OverlayEntry>) {
        if self.away(now) {
            return Default::default();
        }
        self.all_overlays()
    }

    fn all_overlays(&self) -> (Vec<&OverlayEntry>, Vec<&OverlayEntry>) {
        fn only<'a>(side: &'a State, other: &State) -> Vec<&'a OverlayEntry> {
            let mut list: Vec<_> = side.overlays.iter().collect();
            list.retain(|o| !other.overlay(o.wire.id));
            list
        }
        (
            only(&self.after, &self.before),
            only(&self.before, &self.after),
        )
    }

    fn device_keys(&self) -> Vec<String> {
        let (a, b) = (sorted(&self.before.device), sorted(&self.after.device));
        differing(&a, &b).into_iter().cloned().collect()
    }

    /// What the record says now; none when nothing of it is left.
    fn view(&self, now: &State) -> Option<AgentChange> {
        let (before, after) = (&self.before, &self.after);
        let file = self.touches_file();
        let switched = self.switches();
        let (added, removed) = self.overlays(now);
        let mut temporary = Vec::new();
        for op in added.iter().flat_map(|o| &o.ops) {
            let op = serde_json::to_value(op).unwrap_or_default();
            if let Some(section) = op["section"].as_str().and_then(section_of) {
                count(&mut temporary, section, 1);
            }
        }
        let keys = self.device_keys();
        let has = |key: &str| keys.iter().any(|k| k == key);
        let change = AgentChange {
            id: self.id,
            actor: self.by.actor.clone(),
            from_device: self.by.device.clone(),
            viewer: self.by.viewer.clone(),
            since_ms: self.since_ms,
            at_ms: self.at_ms,
            from_generation: before.generation,
            generation: after.generation,
            undoable: !file || now.file.same(&after.file),
            confirming_until_ms: None,
            taken_back: None,
            left: self.left,
            file: file && !switched,
            sections: if file && !switched {
                changed_sections(before.file.config.value(), after.file.config.value())
            } else {
                Vec::new()
            },
            temporary,
            // Switching profiles drops them; that is not told twice.
            removed_overlays: if switched { 0 } else { removed.len() as u32 },
            profile: switched.then(|| after.file.profile.clone()).flatten(),
            mode: (before.mode != after.mode).then(|| after.mode.clone()),
            // A choice that fell away with the member is not one it made.
            selections: differing(&before.selections, &after.selections)
                .into_iter()
                .filter_map(|group| {
                    Some(AgentSelection {
                        group: group.to_string(),
                        member: after.selections.get(group)?.to_string(),
                    })
                })
                .collect(),
            capture: has("capture").then(|| {
                after
                    .device
                    .get("capture")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default()
            }),
            standby: has(crate::standby::KEY).then(|| {
                after
                    .device
                    .get(crate::standby::KEY)
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            }),
            device: keys
                .into_iter()
                .filter(|k| k != "capture" && k != crate::standby::KEY)
                .collect(),
        };
        let something = file
            || !added.is_empty()
            || !removed.is_empty()
            || change.mode.is_some()
            || !change.selections.is_empty()
            || change.capture.is_some()
            || change.standby.is_some()
            || !change.device.is_empty();
        something.then_some(change)
    }
}

fn section_of(key: &str) -> Option<Section> {
    let key = key.split('.').next()?;
    serde_json::from_value(Value::String(key.into())).ok()
}

fn count(list: &mut Vec<SectionChange>, section: Section, changed: u32) {
    match list.iter_mut().find(|s| s.section == section) {
        Some(entry) => entry.changed += changed,
        None => list.push(SectionChange { section, changed }),
    }
}

/// How many entries of each section differ between two configurations.
fn changed_sections(before: &Value, after: &Value) -> Vec<SectionChange> {
    let empty = Map::new();
    let before = before.as_object().unwrap_or(&empty);
    let after = after.as_object().unwrap_or(&empty);
    let keys: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    let mut sections = Vec::new();
    for key in keys {
        let (a, b) = (before.get(key), after.get(key));
        if a != b
            && let Some(section) = section_of(key)
        {
            let changed = match section {
                Section::Dns => {
                    let fields = |v: Option<&Value>| {
                        v.and_then(Value::as_object).cloned().unwrap_or_default()
                    };
                    let (a, b) = (fields(a), fields(b));
                    let keys: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
                    keys.into_iter()
                        .map(|k| changed_entries(a.get(k), b.get(k)))
                        .sum()
                }
                _ => changed_entries(a, b),
            };
            count(&mut sections, section, changed.max(1));
        }
    }
    sections
}

/// How many entries differ: by name in lists whose entries have one, else as
/// many as were added or removed, whichever is more, so that an edited one
/// counts once. Anything but a list is one entry.
fn changed_entries(before: Option<&Value>, after: Option<&Value>) -> u32 {
    if before == after {
        return 0;
    }
    let none = Vec::new();
    let list = |v: Option<&Value>| match v {
        None => Some(none.clone()),
        Some(v) => v.as_array().cloned(),
    };
    let (Some(a), Some(b)) = (list(before), list(after)) else {
        return 1;
    };
    let named = |items: &[Value]| -> Option<BTreeMap<String, Value>> {
        let map: BTreeMap<_, _> = items
            .iter()
            .map(|v| Some((v.get("name")?.as_str()?.to_owned(), v.clone())))
            .collect::<Option<_>>()?;
        (map.len() == items.len()).then_some(map)
    };
    let changed = match (named(&a), named(&b)) {
        (Some(a), Some(b)) => differing(&a, &b).len(),
        _ => {
            let missing = |from: &[Value], other: &[Value]| {
                let mut left = other.to_vec();
                from.iter()
                    .filter(|v| match left.iter().position(|o| o == *v) {
                        Some(i) => {
                            left.swap_remove(i);
                            false
                        }
                        None => true,
                    })
                    .count()
            };
            missing(&a, &b).max(missing(&b, &a))
        }
    };
    // Only their order differs.
    changed.max(1) as u32
}

/// A change of a paired device that is taken back unless it is confirmed.
#[derive(Debug)]
struct Pending {
    journal: Journal,
    by: By,
    before: State,
    /// What the device did before, without this.
    record: Option<Record>,
    last_id: u64,
    /// What this did, once it did something.
    own: Option<Record>,
    /// The change it undid, listed as undone for as long as this stays.
    undone: Option<u64>,
    until_ms: u64,
}

impl Pending {
    /// Whether it is the change that the device calls so: another can use the
    /// same name.
    fn is(&self, device: &str, change: &str) -> bool {
        (&*self.journal.device, &*self.journal.change) == (device, change)
    }
}

/// What became of a change that was to be taken back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Taken {
    Back,
    /// It is not there any more, or somebody changed the same since.
    Left,
}

/// The records, oldest first, under the engine's change lock.
#[derive(Debug, Default)]
pub(crate) struct Records {
    list: VecDeque<Record>,
    last_id: u64,
    pending: Option<Pending>,
    /// What was taken back or undone by who made it, or what a kernel before
    /// this one did and this one could not take back; the latest last.
    taken: Vec<AgentChange>,
}
impl Records {
    /// When the next record gets too old.
    pub fn next_expiry(&self) -> Option<u64> {
        let taken = self.taken.iter().map(|c| expiry(c.at_ms, c.left));
        let list = self.list.iter().map(|r| expiry(r.at_ms, r.left));
        list.chain(taken).min()
    }

    /// The device whose change waits to be confirmed, and that change.
    pub fn waiting(&self) -> Option<(&str, &str)> {
        let journal = &self.pending.as_ref()?.journal;
        Some((&journal.device, &journal.change))
    }

    /// Tells of a change that was taken back.
    pub fn taken_back(&mut self, change: AgentChange, why: Reason) {
        self.last_id += 1;
        let id = self.last_id;
        self.gone(AgentChange { id, ..change }, why);
    }

    /// Tells of a change that an earlier kernel left and this one could not
    /// take back.
    fn interrupted_left(&mut self, change: AgentChange) {
        self.last_id += 1;
        self.taken.push(AgentChange {
            id: self.last_id,
            undoable: false,
            confirming_until_ms: None,
            left: true,
            ..change
        });
    }

    /// An agent or a device put back what `record` says of `now`. Whoever sits
    /// here knows what they undo, but not that this was ever in effect.
    fn undone(&mut self, record: &Record, now: &State) {
        self.list.retain(|r| r.id != record.id);
        if let Some(view) = record.view(now) {
            self.gone(view, Reason::change_undone());
        }
        if let Some(pending) = &mut self.pending {
            pending.undone = Some(record.id);
        }
    }

    /// Keeps telling of a change that does not hold any more.
    fn gone(&mut self, change: AgentChange, why: Reason) {
        let change = AgentChange {
            undoable: false,
            confirming_until_ms: None,
            taken_back: Some(why),
            left: false,
            ..change
        };
        // The same tried again is told once.
        let what = |of: &AgentChange| AgentChange {
            id: 0,
            since_ms: 0,
            at_ms: 0,
            from_generation: 0,
            generation: 0,
            ..of.clone()
        };
        let by = |of: &AgentChange| (of.from_device.clone(), of.actor.clone());
        self.taken.retain(|t| what(t) != what(&change));
        let own = self.taken.iter().filter(|t| by(t) == by(&change));
        if own.count() >= GONE
            && let Some(first) = self.taken.iter().position(|t| by(t) == by(&change))
        {
            self.taken.remove(first);
        }
        self.taken.push(change);
    }

    /// A profile's file was renamed, which changes nothing in it.
    pub fn renamed(&mut self, from: &Path, to: &Path, name: &str) {
        let pending = self.pending.iter_mut();
        let pending = pending.flat_map(|p| p.own.iter_mut().chain(&mut p.record));
        for record in self.list.iter_mut().chain(pending) {
            for file in [&mut record.before.file, &mut record.after.file] {
                if file.path.as_deref() == Some(from) {
                    file.path = Some(to.to_owned());
                    file.profile = Some(name.to_owned());
                }
            }
        }
    }

    fn add(&mut self, by: By, at_ms: u64, before: State, after: State) {
        if let Some(last) = self.list.iter_mut().rev().find(|r| r.by.same(&by))
            && at_ms.saturating_sub(last.at_ms) <= TOGETHER_MS
        {
            last.settle(&before);
            // A record holds one text of the file: it cannot take a change on
            // top of someone else's, nor one to the file and to which file.
            let new = Record {
                before: before.clone(),
                after: after.clone(),
                ..last.clone()
            };
            let one_kind =
                !last.touches_file() || !new.touches_file() || last.switches() == new.switches();
            if one_kind && last.after.file.same(&before.file) {
                last.by = by;
                last.after = after;
                last.at_ms = at_ms;
                return;
            }
        }
        self.last_id += 1;
        let of_device = by.device.is_some();
        self.list.push_back(Record {
            id: self.last_id,
            by,
            since_ms: at_ms,
            at_ms,
            before,
            after,
            left: false,
        });
        let kind = |r: &Record| r.by.device.is_some() == of_device;
        if self.list.iter().filter(|r| kind(r)).count() > KEPT
            // Going on changing things does not hide one that has to be seen.
            && let Some(oldest) = (self.list.iter().position(|r| kind(r) && !r.left))
                .or_else(|| self.list.iter().position(kind))
        {
            self.list.remove(oldest);
        }
    }

    /// The records as they stand now, the latest first; those with nothing
    /// left are dropped.
    fn views(&mut self, now: &State, now_ms: u64) -> Vec<AgentChange> {
        self.list.retain_mut(|record| {
            record.settle(now);
            expiry(record.at_ms, record.left) > now_ms
                && (record.away(now) || record.view(now).is_some())
        });
        self.taken
            .retain(|taken| expiry(taken.at_ms, taken.left) > now_ms);
        let list = &self.list;
        let mut views: Vec<_> = list
            .iter()
            .enumerate()
            // An agent's own later change of the same file is told instead;
            // undoing that one brings this one back.
            .filter(|(i, record)| {
                now.file.same(&record.after.file)
                    || !record.touches_file()
                    || !list.iter().skip(i + 1).any(|later| {
                        later.by.same(&record.by)
                            && later.touches_file()
                            && later.before.file.same(&record.after.file)
                    })
            })
            .filter_map(|(_, record)| record.view(now))
            .collect();
        if let Some(pending) = self.pending.as_ref().filter(|p| p.own.is_some())
            && let Some(view) = views
                .iter_mut()
                .rfind(|view| view.from_device.as_ref() == Some(&pending.journal.device))
        {
            view.confirming_until_ms = Some(pending.until_ms);
        }
        views.extend(self.taken.iter().cloned());
        views.sort_by_key(|view| std::cmp::Reverse((view.at_ms, view.id)));
        views
    }
}

tokio::task_local! {
    /// Set while something is put back: that takes several changes, which are
    /// told as one when all of them are made.
    static PUTTING_BACK: ();
}

/// The state before a change, kept only when an agent or a paired device
/// makes it.
pub(crate) struct Watched(Option<(Requester, State, Arc<Snapshot>)>);

impl Inner {
    /// Remembers the state before a change this task makes.
    pub(crate) fn watch_agent(&self, ctl: &ControlState) -> Watched {
        let requester = Requester::current();
        let device = requester.device.as_ref();
        let watched = PUTTING_BACK.try_with(|()| ()).is_err()
            && (requester.agent || device.is_some_and(|from| !from.taken_back));
        let before = || (requester, State::of(self, ctl), self.snapshot.load_full());
        Watched(watched.then(before))
    }

    /// Records the change made since `before` if one was watched, and tells
    /// what the records say now, if that is not what they said.
    pub(crate) fn agent_changed(&self, ctl: &mut ControlState, before: Watched) {
        self.agent_did(ctl, before, None);
    }

    /// The same when all it did was to put `undone` back.
    fn agent_did(&self, ctl: &mut ControlState, before: Watched, undone: Option<Record>) {
        if PUTTING_BACK.try_with(|()| ()).is_ok() {
            return;
        }
        if let Watched(Some((requester, before, snapshot))) = before {
            let after = State::of(self, ctl);
            if let Some(from) = &requester.device {
                self.redial_own(&snapshot);
                self.did(ctl, from, &after);
            }
            drop(snapshot);
            let by = By::of(requester);
            let own = undone.as_ref().is_some_and(|undone| undone.by.same(&by));
            if let Some(undone) = undone {
                ctl.agents.undone(&undone, &before);
            }
            // What it did and undid is one line, not two.
            if !own {
                ctl.agents.add(by, now_ms(), before, after);
            }
        } else if ctl.agents.list.is_empty() && ctl.agents.taken.is_empty() {
            return;
        } else {
            self.overtaken(ctl);
        }
        self.tell_agent_changes(ctl);
    }

    /// A paired device is about to change something: remembers what to go back
    /// to, also on disk, when it does not confirm that.
    pub(crate) fn brace(
        &self,
        ctl: &mut ControlState,
        from: &FromDevice,
    ) -> Result<(), EngineError> {
        if ctl.agents.pending.is_some() {
            return Ok(());
        }
        let before = State::of(self, ctl);
        let journal = Journal::new(from.change.clone(), from.id.clone(), before.files());
        if self
            .env
            .read_only
            .contains(&journal::path(&self.env.options.state_dir))
        {
            return Err(std::io::Error::other("cannot safely record a remote change").into());
        }
        journal.write(&self.env.options.state_dir)?;
        let by = By::of(Requester::current());
        let mut records = ctl.agents.list.iter().rev();
        ctl.agents.pending = Some(Pending {
            journal,
            record: records.find(|r| r.by.same(&by)).cloned(),
            by,
            before,
            last_id: ctl.agents.last_id,
            own: None,
            undone: None,
            until_ms: 0,
        });
        Ok(())
    }

    /// Notes what the change a device makes did so far.
    fn did(&self, ctl: &mut ControlState, from: &FromDevice, after: &State) {
        let Some(pending) = &mut ctl.agents.pending else {
            return;
        };
        if !pending.is(&from.id, &from.change) {
            return;
        }
        let at_ms = now_ms();
        let own = Record {
            id: 0,
            by: pending.by.clone(),
            since_ms: at_ms,
            at_ms,
            before: pending.before.clone(),
            after: after.clone(),
            left: false,
        };
        pending.journal.after = Some(after.files());
        pending.journal.view = own.view(after);
        pending.until_ms = at_ms + CONFIRM.as_millis() as u64;
        pending.own = pending.journal.view.is_some().then_some(own);
        // Without this it says what was before, which is enough.
        let _ = pending.journal.write(&self.env.options.state_dir);
    }

    /// Someone else changed something: when that leaves nothing to take back
    /// of the change that waits, it is theirs now.
    fn overtaken(&self, ctl: &mut ControlState) {
        let now = State::of(self, ctl);
        let Some(own) = ctl.agents.pending.as_mut().and_then(|p| p.own.as_mut()) else {
            return;
        };
        own.settle(&now);
        if own.view(&now).is_none_or(|view| !view.undoable) {
            self.leave_change(ctl);
        }
    }

    /// The change that waits stays as it is and is not taken back any more,
    /// which somebody at this device saw to.
    pub(crate) fn leave_change(&self, ctl: &mut ControlState) {
        if let Some(pending) = ctl.agents.pending.take() {
            self.forget_journal();
            let journal = &pending.journal;
            self.link.change_left(&journal.device, &journal.change);
        }
    }

    /// The change cannot be taken back: if it still waits it stays as it is,
    /// and whoever sits here is told so.
    pub(crate) fn give_up_change(&self, ctl: &mut ControlState, device: &str, change: &str) {
        if ctl.agents.waiting() == Some((device, change)) {
            let records = &mut ctl.agents;
            // What it undid is not there any more: nothing of it to see to.
            if let Some(pending) = records.pending.as_ref().filter(|p| p.undone.is_none())
                && let Some(record) =
                    (records.list.iter_mut()).rfind(|record| record.by.same(&pending.by))
            {
                record.left = true;
            }
            self.leave_change(ctl);
            self.tell_agent_changes(ctl);
        }
    }

    fn forget_journal(&self) {
        if let Err(e) = journal::clear(&self.env.options.state_dir) {
            self.log(LogLevel::Error, || {
                format!("cannot forget a change that is settled: {e}")
            });
        }
    }

    /// The change is confirmed: it stays. Whether it waited for that.
    pub(crate) fn confirm_change(
        &self,
        ctl: &mut ControlState,
        device: &str,
        change: &str,
    ) -> std::io::Result<bool> {
        if ctl.agents.waiting() != Some((device, change)) {
            return Ok(false);
        }
        // First: what is said to stay must, whatever happens next.
        journal::clear(&self.env.options.state_dir)?;
        ctl.agents.pending = None;
        self.tell_agent_changes(ctl);
        Ok(true)
    }

    /// Tells what became of a change that was not confirmed when the kernel
    /// before this one ended.
    pub(crate) async fn tell_interrupted(&self, found: Option<Interrupted>) {
        let failed = |e| {
            self.log(LogLevel::Error, || {
                format!("cannot take back a change that was not confirmed: {e}")
            });
        };
        let (journal, taken_back) = match found {
            None => return,
            Some(Interrupted {
                journal,
                taken_back: Ok(taken_back),
            }) => (journal, taken_back),
            Some(Interrupted {
                journal,
                taken_back: Err(e),
            }) => {
                failed(e);
                if let Some(view) = journal.view {
                    let mut ctl = self.control.lock().await;
                    ctl.agents.interrupted_left(view);
                    self.tell_agent_changes(&mut ctl);
                }
                return;
            }
        };
        self.link
            .change_interrupted(&journal.device, &journal.change, taken_back);
        if let Some(view) = journal.view.filter(|_| taken_back) {
            let mut ctl = self.control.lock().await;
            ctl.agents
                .taken_back(view, Reason::link_change_interrupted());
            self.tell_agent_changes(&mut ctl);
        }
    }

    /// Whether the change did anything that has to be confirmed; if not, it is
    /// over.
    pub(crate) fn needs_confirming(
        &self,
        ctl: &mut ControlState,
        device: &str,
        change: &str,
    ) -> bool {
        let waits = |pending: &Pending| pending.is(device, change);
        match ctl.agents.pending.as_ref().filter(|p| waits(p)) {
            None => false,
            Some(pending) if pending.own.is_some() => true,
            Some(_) => {
                ctl.agents.pending = None;
                self.forget_journal();
                false
            }
        }
    }

    /// Has the kernel's own connections made anew that would go another way
    /// by now, such as those that keep it in a tailnet: one that only goes on
    /// from before says nothing about whether it could be made.
    fn redial_own(&self, before: &Snapshot) {
        let now = self.snapshot.load_full();
        let turned = if now.generation() == before.generation() {
            BTreeSet::new()
        } else {
            self.turned(before, &now)
        };
        let members: Vec<_> = now
            .components
            .values()
            .filter_map(|instance| match &instance.role {
                Role::Selector(selector) => {
                    let (member, _) = selector.current()?;
                    Some((instance.component.tag.clone(), member))
                }
                _ => None,
            })
            .collect();
        self.flows.cancel(FlowEndReason::Reload, |flow| {
            let moved = || members.iter().any(|(g, m)| flow.uses_other_member(g, m));
            flow.by_kernel() && (turned.contains(&flow.id) || moved())
        });
    }

    /// Drops the records that got too old.
    pub(crate) fn expire_agent_changes(&self, ctl: &mut ControlState) {
        if ctl
            .agents
            .next_expiry()
            .is_some_and(|expiry| expiry <= now_ms())
        {
            self.tell_agent_changes(ctl);
        }
    }

    fn tell_agent_changes(&self, ctl: &mut ControlState) {
        let now = State::of(self, ctl);
        let views = ctl.agents.views(&now, now_ms());
        let changed = {
            let mut told = self.agent_changes.lock().unwrap();
            let changed = *told != views;
            told.clone_from(&views);
            changed
        };
        if changed {
            // The next one to expire may be another.
            self.overlays_changed.notify_one();
            self.publish(Event::AgentChanges(views));
        }
    }
}

impl Engine {
    /// What agents changed lately and still holds, the latest first.
    pub fn agent_changes(&self) -> Vec<AgentChange> {
        self.inner.agent_changes.lock().unwrap().clone()
    }

    /// Puts back what record `id` says an agent changed: first the
    /// configuration, in one new generation with the file as it was written
    /// before, then mode and selections. Whatever others changed stays. When
    /// that is not possible nothing changes.
    pub(crate) async fn undo_agent(
        &self,
        id: u64,
        guard: ControlGuard,
    ) -> Result<u64, EngineError> {
        let inner = &self.inner;
        let mut ctl = inner.control.lock().await;
        // A device puts back what it did last, and only that.
        if let Some(from) = Requester::current().device {
            inner.admit_device(&mut ctl, Wants::Undo)?;
            let mut own = ctl.agents.list.iter().rev();
            let last = own.find(|r| r.by.device.as_ref() == Some(&from.id));
            if last.is_none_or(|last| last.id != id) {
                return Err(not_last());
            }
        }
        let watched = inner.watch_agent(&ctl);
        let now = State::of(inner, &ctl);
        let record = ctl
            .agents
            .list
            .iter_mut()
            .find(|r| r.id == id)
            .ok_or_else(|| EngineError::NotFound(format!("agent change {id}")))?;
        record.settle(&now);
        let record = record.clone();
        let current = inner.snapshot.load_full();
        if record.touches_file() && !now.file.same(&record.after.file) {
            return Err(EngineError::Conflict {
                current: current.generation().0,
            });
        }
        drop(current);
        self.put_back(&mut ctl, &now, &record, guard).await?;
        inner.agent_did(&mut ctl, watched, Some(record));
        Ok(self.generation())
    }

    /// Takes back the change that waits to be confirmed, if it is still
    /// `change` of `device`: `why` is what the device that made it and whoever sits here
    /// are told. After a failure it waits as before.
    pub(crate) async fn take_back(
        &self,
        ctl: &mut ControlState,
        device: &str,
        change: &str,
        why: Reason,
    ) -> Result<Taken, EngineError> {
        let inner = &self.inner;
        let waits = |pending: &Pending| pending.is(device, change);
        if !ctl.agents.pending.as_ref().is_some_and(waits) {
            return Ok(Taken::Left);
        }
        inner.overtaken(ctl);
        let Some(pending) = ctl.agents.pending.take() else {
            return Ok(Taken::Left);
        };
        let Some(own) = &pending.own else {
            inner.forget_journal();
            return Ok(Taken::Left);
        };
        let now = State::of(inner, ctl);
        let before = inner.snapshot.load_full();
        let requester = Requester {
            actor: Some(TAKER.into()),
            device: Some(Box::new(FromDevice {
                id: pending.journal.device.clone(),
                viewer: None,
                base_generation: before.generation().0,
                base_member: None,
                change: change.into(),
                taken_back: true,
            })),
            ..Requester::default()
        };
        let guard = ControlGuard::Open;
        let done = requester.scope(self.put_back(ctl, &now, own, guard)).await;
        match done {
            Ok(()) => {}
            // One of someone else's stands on it.
            Err(EngineError::Conflict { .. }) => {
                ctl.agents.pending = Some(pending);
                inner.leave_change(ctl);
                return Ok(Taken::Left);
            }
            Err(e) => {
                ctl.agents.pending = Some(pending);
                return Err(e);
            }
        }
        inner.redial_own(&before);
        drop(before);
        inner.forget_journal();
        // What the device did before this is as it was.
        ctl.agents.taken.retain(|t| Some(t.id) != pending.undone);
        let records = &mut ctl.agents.list;
        records.retain(|r| {
            let earlier = pending.record.as_ref().map(|record| record.id);
            !r.by.same(&pending.by) || (r.id <= pending.last_id && Some(r.id) != earlier)
        });
        if let Some(record) = pending.record {
            let at = records.partition_point(|r| r.id < record.id);
            records.insert(at, record);
        }
        inner.link.change_taken_back(device, change, why.clone());
        if let Some(view) = own.view(&now) {
            ctl.agents.taken_back(view, why);
        }
        inner.tell_agent_changes(ctl);
        Ok(Taken::Back)
    }

    /// Before another process takes over: a change that is not confirmed yet
    /// will not be.
    pub(crate) async fn settle_change(&self, ctl: &mut ControlState) {
        let Some((device, change)) = ctl.agents.waiting() else {
            return;
        };
        let (device, change) = (device.to_owned(), change.to_owned());
        let why = Reason::link_change_interrupted();
        if let Err(e) = self.take_back(ctl, &device, &change, why).await {
            self.inner.log(LogLevel::Error, || {
                format!("cannot take back a change that was not confirmed: {e}")
            });
        }
    }

    /// Puts back what `record` says: first the configuration, then mode and
    /// selections.
    async fn put_back(
        &self,
        ctl: &mut ControlState,
        now: &State,
        record: &Record,
        guard: ControlGuard,
    ) -> Result<(), EngineError> {
        let inner = &self.inner;
        let current = inner.snapshot.load_full();
        PUTTING_BACK
            .scope((), self.undo_config(ctl, &current, now, record, guard))
            .await?;
        drop(current);
        if record.before.mode != record.after.mode {
            inner.change_mode(&record.before.mode, Actor::requested());
        }
        for group in differing(&record.before.selections, &record.after.selections) {
            let member = record.before.selections.get(group);
            match inner.choose(group.clone(), member.cloned(), None) {
                // A group or member the file no longer has.
                Ok(()) | Err(EngineError::NotFound(_)) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    async fn undo_config(
        &self,
        ctl: &mut ControlState,
        current: &Arc<Snapshot>,
        now: &State,
        record: &Record,
        guard: ControlGuard,
    ) -> Result<(), EngineError> {
        let inner = &self.inner;
        let (before, after) = (&record.before.file, &record.after.file);
        let (added, removed) = record.overlays(now);
        let keys = record.device_keys();
        if !record.touches_file() && added.is_empty() && removed.is_empty() && keys.is_empty() {
            return Ok(());
        }
        let switched = record.switches();
        let file = if !record.touches_file() {
            None
        } else if switched {
            Some(self.profile_again(before.profile.as_deref())?)
        } else {
            Some(match &before.text {
                Some(text) => Restored::Text {
                    text,
                    over: after.text.as_deref(),
                },
                None => Restored::Memory(before.config.value()),
            })
        };
        let mut overlays: Vec<OverlayEntry> = now
            .overlays
            .iter()
            .filter(|o| !added.iter().any(|a| a.wire.id == o.wire.id))
            .cloned()
            .collect();
        let at = now_ms();
        overlays.extend(
            removed
                .into_iter()
                .filter(|o| o.wire.expires_at_ms.is_none_or(|t| t > at))
                .cloned(),
        );
        overlays.sort_by_key(|o| o.wire.id);
        let mut device = now.device.clone();
        for key in &keys {
            match record.before.device.get(key) {
                Some(value) => device.insert(key.clone(), value.clone()),
                None => device.remove(key),
            };
        }
        let device = Value::Object(device);
        let kept = overlays.len();
        let proposal = inner
            .propose(
                ctl,
                current,
                Edit::Undo {
                    file,
                    overlays,
                    device: &device,
                },
            )
            .await?;
        // One of someone else's stands on what the agent changed.
        if proposal.invalidated.len() + proposal.layers.overlays.len() > kept
            || !proposal.invalidated.is_empty()
        {
            return Err(EngineError::Conflict {
                current: current.generation().0,
            });
        }
        guard.check(current, &proposal)?;
        let standby = keys.iter().any(|k| k == crate::standby::KEY);
        let source = if switched {
            HistorySource::ProfileSwitch
        } else {
            HistorySource::Rollback
        };
        let base_dir = if record.touches_file() {
            before.base_dir.clone()
        } else {
            current.base_dir.clone()
        };
        inner
            .commit(
                ctl,
                proposal,
                base_dir,
                standby.then_some(FlowPolicy::Interrupt),
                Actor::requested(),
                source,
            )
            .await?;
        if switched && let Some(selection) = &ctl.layers.selection {
            self.current_changed(&selection.name);
        }
        if keys.iter().any(|k| k == "capture") || standby {
            inner.announce_capture();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sections(before: Value, after: Value) -> Vec<(&'static str, u32)> {
        changed_sections(&before, &after)
            .into_iter()
            .map(|s| (s.section.key(), s.changed))
            .collect()
    }

    #[test]
    fn entries_are_counted_as_people_would() {
        let rules = |list: Value| json!({"rules": list});
        let (a, b, c) = (json!({"to": "a"}), json!({"to": "b"}), json!({"to": "c"}));
        // An edited rule is one, two new ones are two, a new order is one.
        assert_eq!(
            sections(rules(json!([a, b])), rules(json!([a, c]))),
            [("rules", 1)]
        );
        assert_eq!(
            sections(rules(json!([a])), rules(json!([b, a, c]))),
            [("rules", 2)]
        );
        assert_eq!(
            sections(rules(json!([a, b])), rules(json!([b, a]))),
            [("rules", 1)]
        );
        // Nodes go by name; DNS adds up its parts; anything else is one.
        let node = |name: &str, port: u16| json!({"name": name, "port": port});
        assert_eq!(
            sections(
                json!({"nodes": [node("x", 1), node("y", 1)], "final": "x"}),
                json!({"nodes": [node("x", 2), node("z", 1)], "final": "z"}),
            ),
            [("final", 1), ("nodes", 3)]
        );
        assert_eq!(
            sections(
                json!({"dns": {"servers": [node("x", 1)], "rules": [a]}}),
                json!({"dns": {"servers": [node("x", 2)], "rules": [a, b]}}),
            ),
            [("dns", 2)]
        );
        assert!(sections(json!({"final": "x"}), json!({"final": "x"})).is_empty());
    }
}
