//! Problems worth the user's attention: the kernel keeps the ones that hold
//! now in a table, judged from what the engine already sees, and the apps
//! turn them into notifications.
//!
//! This module holds the state; the engine feeds it from a few places:
//! the outcome of each connection attempt through a node
//! ([`Inner::attention_connected`], [`Inner::attention_failed`]), each
//! probe round of an automatic group ([`Inner::attention_probed`]), the
//! events it publishes ([`Inner::attention_event`]), the node subscriptions
//! as they change ([`Inner::attention_providers`]) and managed updates
//! that succeed ([`Inner::attention_managed_updated`]). What is wrong with
//! the network, and where, is the insight's to judge; it is decided here
//! which of it the user is told of. Nothing here runs on a timer: the items
//! that start or stop holding by time do so at the next feed, event or
//! query.
//!
//! The items and when recently ended keys ended are kept in
//! `attention.json` in the state directory, written when an item starts
//! or ends.
mod kinds;
mod table;

use crate::{
    engine::{Clock, Inner},
    flows::FlowEntry,
    insight::Through,
    snapshot::{Instance, Role, Snapshot},
};
pub(crate) use kinds::{EXPIRING_MS, follows};
use rivulet_control::{
    Event, StateProblem, StateStore,
    types::{
        AttentionEnd, AttentionGroupDown, AttentionItem, AttentionKind, AttentionNodeDown,
        AttentionResolution, InsightCauseKind, NetworkChangeKind, PathFact, TimingStage,
    },
};
use rivulet_core::{error::FlowError, tag::Tag};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
};
pub(crate) use table::{Item, fingerprint};
use table::{Raised, Table};

/// The file in the state directory.
pub(crate) const FILE: &str = "attention.json";
/// Format of the file.
const VERSION: u32 = 1;

/// A node or group without attempts for this long is no longer in use.
pub(crate) const IDLE_MS: u64 = 15 * 60_000;

/// Reports a failed write.
type Warn = Arc<dyn Fn(StateProblem) + Send + Sync>;

#[derive(Default, Serialize, Deserialize)]
struct Document {
    version: u32,
    #[serde(default)]
    items: Vec<Item>,
    /// Keys that ended lately, by their FNV-1a hash, with when (Unix
    /// milliseconds).
    #[serde(default)]
    ended: Vec<(u64, u64)>,
    /// The subscriptions' expiries told of, by their FNV-1a hash.
    #[serde(default)]
    told: Vec<u64>,
}

#[derive(Debug, Default)]
struct State {
    table: Table,
    /// The automatic groups whose last probe round failed for every member,
    /// with how many there are.
    dead_groups: BTreeMap<Tag, u32>,
    /// What the judgement of the network tells of now.
    findings: Vec<kinds::Finding>,
    /// The providers of the node subscriptions and of the configuration.
    providers: BTreeMap<String, kinds::Provider>,
    /// The capture as another program left it.
    capture: kinds::Capture,
    /// When it is next judged whether the devices that look at this one
    /// still do.
    viewers_due: Option<u64>,
    /// The problems that tell why only when they keep happening.
    persisting: kinds::Persisting,
}

/// The table and the criteria behind it.
pub(crate) struct Attention {
    state: Mutex<State>,
    /// When a capture changed by another program or a device that looks at
    /// this one is next judged, 0 when none is: checked on every event
    /// without the lock.
    due_ms: AtomicU64,
    /// Set while anything is followed or held. Otherwise a success ends
    /// nothing, and does not take the lock.
    watching: AtomicBool,
    clock: Option<Clock>,
    path: Option<PathBuf>,
    /// The document to write next; holding it serializes the writes.
    pending: Arc<Mutex<Option<Document>>>,
    /// Where a failed write is reported, once the engine is up.
    pub warn: OnceLock<Warn>,
}

impl std::fmt::Debug for Attention {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Attention")
            .field("state", &self.state)
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl Attention {
    fn new(path: Option<PathBuf>, clock: Option<Clock>, table: Table) -> Self {
        let watching = !table.is_empty();
        Attention {
            state: Mutex::new(State {
                table,
                ..State::default()
            }),
            due_ms: AtomicU64::new(0),
            watching: AtomicBool::new(watching),
            clock,
            path,
            pending: Arc::default(),
            warn: OnceLock::new(),
        }
    }

    /// The table kept in `state_dir`; a warning when the file is
    /// unreadable, which is then ignored.
    pub fn load(state_dir: &Path, clock: Option<Clock>) -> (Self, Option<StateProblem>) {
        let path = state_dir.join(FILE);
        let (document, warning) = match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<Document>(&bytes) {
                Ok(document) if document.version == VERSION => (document, None),
                Ok(document) => (
                    Document::default(),
                    Some(StateProblem::unsupported_version(
                        StateStore::Attention,
                        document.version.into(),
                    )),
                ),
                Err(e) => (
                    Document::default(),
                    Some(StateProblem::unreadable(StateStore::Attention, e)),
                ),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => (Document::default(), None),
            Err(e) => (
                Document::default(),
                Some(StateProblem::unreadable(StateStore::Attention, e)),
            ),
        };
        let now = now(clock.as_ref());
        // What holds only while a kernel runs does not outlive it.
        let items = document
            .items
            .into_iter()
            .filter(|i| !kinds::persisting(&i.kind))
            .collect();
        let table = Table::restore(items, document.ended, document.told, now);
        (Self::new(Some(path), clock, table), warning)
    }

    fn now(&self) -> u64 {
        now(self.clock.as_ref())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn settle(&self, state: &State, changed: bool) {
        self.watching.store(
            !state.dead_groups.is_empty() || !state.table.is_empty(),
            Relaxed,
        );
        if changed {
            self.save_soon(Document {
                version: VERSION,
                items: state.table.items().to_vec(),
                ended: state.table.ended().to_vec(),
                told: state.table.told().to_vec(),
            });
        }
    }

    /// Writes `document` off the runtime's threads; items start and end
    /// rarely. Each write takes the latest document, so the file ends up
    /// with the last one whatever order the writes run in.
    fn save_soon(&self, document: Document) {
        let Some(path) = self.path.clone() else {
            return;
        };
        *self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(document);
        let pending = self.pending.clone();
        let warn = self.warn.get().cloned();
        let save = move || {
            let mut pending = pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(document) = pending.take() else {
                return;
            };
            let result = serde_json::to_vec_pretty(&document)
                .map_err(io::Error::other)
                .and_then(|bytes| crate::state::write_atomic(&path, &bytes));
            // The table follows the warning, and may save again.
            drop(pending);
            if let Err(e) = result
                && let Some(warn) = warn
            {
                warn(StateProblem::save_failed(StateStore::Attention, e));
            }
        };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn_blocking(save)),
            Err(_) => save(),
        }
    }

    /// The items that hold.
    pub fn items(&self) -> Vec<Item> {
        self.lock().table.items().to_vec()
    }
}

fn now(clock: Option<&Clock>) -> u64 {
    clock.map_or_else(crate::layers::now_ms, |c| (c.0)())
}

/// The innermost automatic group among those that chose the way: it judges
/// its members itself.
pub(crate) fn automatic<'a>(
    snapshot: &'a Snapshot,
    selectors: &[(Tag, Tag)],
) -> Option<&'a Arc<Instance>> {
    let instances = selectors.iter().rev();
    instances
        .filter_map(|(tag, _)| snapshot.routable(tag))
        .find(|instance| matches!(instance.role, Role::AutoGroup(_)))
}

/// What a connection attempt is about: the automatic group on the way, or
/// the node.
fn subject<'a>(
    snapshot: &'a Snapshot,
    selectors: &[(Tag, Tag)],
    leaf: &'a Instance,
) -> &'a Instance {
    automatic(snapshot, selectors).map_or(leaf, |group| group)
}

fn is_group(subject: &Instance) -> bool {
    matches!(subject.role, Role::AutoGroup(_))
}

fn key(subject: &Instance) -> String {
    let kind = if is_group(subject) {
        "group_down"
    } else {
        "node_down"
    };
    format!("{kind}:{}", subject.component.tag)
}

/// What a feed changed in the table, announced once the lock is
/// released.
enum Change {
    Raised(Item),
    Updated(Item),
    Ended(Item, AttentionEnd),
}

impl Change {
    fn event(self) -> Event {
        match self {
            Change::Raised(item) => Event::AttentionRaised(item.public()),
            Change::Updated(item) => Event::AttentionUpdated(item.public()),
            Change::Ended(item, ended) => Event::AttentionResolved(AttentionResolution {
                key: item.key(),
                since_ms: item.since_ms,
                ended,
                ended_ms: item.seen_ms,
                text: crate::conclusions::sentence(&item.kind),
                kind: item.kind,
            }),
        }
    }
}

impl Inner {
    fn attention(&self) -> &Attention {
        &self.env.attention
    }

    /// Saves the table if items started or ended, and announces the
    /// changes.
    fn attention_settle(&self, state: std::sync::MutexGuard<'_, State>, changes: Vec<Change>) {
        let saved = changes
            .iter()
            .any(|c| matches!(c, Change::Raised(_) | Change::Ended(..)));
        self.attention().settle(&state, saved);
        drop(state);
        for change in changes {
            self.publish(change.event());
        }
    }

    /// The connection attempt of `entry` through `leaf` connected.
    pub(crate) fn attention_connected(
        &self,
        entry: &FlowEntry,
        selectors: &[(Tag, Tag)],
        leaf: &Instance,
    ) {
        self.saw_attempt(entry, selectors, leaf, Ok(()));
        let attention = self.attention();
        if !attention.watching.load(Relaxed) || !crate::dispatch::is_node(leaf) {
            return;
        }
        let now = attention.now();
        let mut keys = vec![key(leaf)];
        if let Some(group) = automatic(&self.snapshot.load(), selectors) {
            keys.push(key(group));
        }
        let mut state = attention.lock();
        let ended: Vec<Item> = keys
            .into_iter()
            .filter_map(|key| state.table.resolve(&key, now))
            .collect();
        if !ended.is_empty() {
            let tag = leaf.component.tag.as_str();
            // That it ended is told once the judgement's changes are.
            state.findings.retain(|f| !f.about.outbound(tag));
            self.insight.works_again(tag, leaf.hash);
        }
        let changes = ended
            .into_iter()
            .map(|item| Change::Ended(item, AttentionEnd::Recovered))
            .collect();
        self.attention_settle(state, changes);
    }

    /// A connection attempt of `entry` through `leaf` failed in `stage`.
    pub(crate) fn attention_failed(
        &self,
        entry: &FlowEntry,
        selectors: &[(Tag, Tag)],
        leaf: &Instance,
        error: &FlowError,
        stage: TimingStage,
    ) {
        self.saw_attempt(entry, selectors, leaf, Err((error, stage)));
        if !crate::dispatch::node_failure(leaf, error) {
            return;
        }
        let attention = self.attention();
        let now = attention.now();
        let snapshot = self.snapshot.load();
        let subject = subject(&snapshot, selectors, leaf);
        // The manual group the node was chosen in.
        let group = selectors
            .iter()
            .rev()
            .find(|(_, member)| *member == leaf.component.tag)
            .map(|(group, _)| group);
        let mut state = attention.lock();
        state.table.seen(&key(subject), now);
        let mut changes = self.attention_sweep(&mut state, &snapshot, now, None);
        if let Some(kind) = self.attention_holds(&state, &snapshot, subject, group, now) {
            raise(&mut state, kind, subject.hash, now, &mut changes);
        }
        self.attention_settle(state, changes);
    }

    /// The probe round of the automatic group `tag` ended: `members`
    /// probed, `failed` of them failed.
    pub(crate) fn attention_probed(&self, tag: &Tag, members: u32, failed: u32) {
        let attention = self.attention();
        let dead = members > 0 && failed == members;
        if !dead && !attention.watching.load(Relaxed) {
            return;
        }
        let snapshot = self.snapshot.load();
        let Some(group) = snapshot.routable(tag) else {
            return;
        };
        let now = attention.now();
        let mut state = attention.lock();
        let mut changes = Vec::new();
        if dead {
            state.dead_groups.insert(tag.clone(), members);
            if let Some(kind) = self.attention_holds(&state, &snapshot, group, None, now) {
                raise(&mut state, kind, group.hash, now, &mut changes);
            }
        } else {
            state.dead_groups.remove(tag);
            if let Some(item) = state.table.resolve(&key(group), now) {
                changes.push(Change::Ended(item, AttentionEnd::Recovered));
            }
        }
        self.attention_settle(state, changes);
    }

    /// Follows the events that change what holds: network changes and
    /// wakes start the grace period; inferences, captures, rule sets,
    /// Tailscale and managed updates raise and end their kinds (see
    /// [`follows`]). Called after `event` is published, so the items
    /// follow what caused them.
    pub(crate) fn attention_event(&self, event: &Event) {
        let attention = self.attention();
        match event {
            // Starting on a network known only after a wait has no old
            // connections to fail: no grace, only the failures before it
            // are forgotten.
            Event::NetworkChanged(change) if change.change == NetworkChangeKind::Started => {
                self.insight.forget_judgement();
            }
            Event::NetworkChanged(_) | Event::SystemResumed(_) => {
                self.insight.settle_judgement(attention.now());
            }
            Event::ObservationAdded(o) if o.fact == PathFact::QuicUnreachable => {
                self.insight.forget_quic();
            }
            _ => {}
        }
        let now = attention.now();
        let snapshot = self.snapshot.load();
        let mut state = attention.lock();
        let mut changes = Vec::new();
        self.attention_kinds(&mut state, &snapshot, event, now, &mut changes);
        changes.extend(self.attention_sweep(&mut state, &snapshot, now, Some(event)));
        self.attention_settle(state, changes);
    }

    /// Another event was published: judges a capture change, or a device
    /// that looks at this one, that became due. Without the lock when none
    /// is.
    pub(crate) fn attention_tick(&self) {
        let attention = self.attention();
        let due = attention.due_ms.load(Relaxed);
        if due != 0 && due <= attention.now() {
            self.attention_now();
        }
    }

    /// Judges what holds by time or by state read now.
    pub(crate) fn attention_now(&self) {
        let attention = self.attention();
        let now = attention.now();
        let snapshot = self.snapshot.load();
        let mut state = attention.lock();
        let changes = self.attention_sweep(&mut state, &snapshot, now, None);
        self.attention_settle(state, changes);
    }

    /// The items that hold now, after ending those that stopped: the
    /// most interrupting level first, then the latest first.
    pub(crate) fn attention_list(&self) -> Vec<AttentionItem> {
        let attention = self.attention();
        let now = attention.now();
        let snapshot = self.snapshot.load();
        let mut state = attention.lock();
        let changes = self.attention_sweep(&mut state, &snapshot, now, None);
        let mut items: Vec<AttentionItem> = state.table.items().iter().map(Item::public).collect();
        self.attention_settle(state, changes);
        items.sort_by_key(|i| std::cmp::Reverse((i.level, i.since_ms)));
        items
    }

    /// Whether a captive portal holds on the direct path.
    fn captive_portal(&self) -> bool {
        self.env.network.direct_path().captive().is_some()
    }

    /// Whether the network the device is on is to blame: what follows from
    /// that is not told.
    fn local_network_blamed(&self, state: &State) -> bool {
        let network = self.current_network().0;
        network.is_some_and(|network| {
            let mut findings = state.findings.iter().map(|f| &f.about);
            findings.any(|f| f.network == network.id && f.cause == InsightCauseKind::LocalNetwork)
        })
    }

    /// The item `subject` warrants now, if any: it stopped working, the
    /// network is identified and no cause ahead of it holds.
    fn attention_holds(
        &self,
        state: &State,
        snapshot: &Snapshot,
        subject: &Instance,
        chosen_in: Option<&Tag>,
        now: u64,
    ) -> Option<AttentionKind> {
        let tag = &subject.component.tag;
        let group = is_group(subject);
        let members = state.dead_groups.get(tag).copied();
        if group && members.is_none() {
            return None;
        }
        let through = if group {
            Through::Group(tag.as_str())
        } else {
            Through::Node(tag.as_str(), subject.hash)
        };
        let down = self.insight.down(through, now)?;
        if self.current_network().1
            || self.captive_portal()
            || (!group && self.local_network_blamed(state))
            || kinds::ruled_out(
                snapshot,
                &kinds::dead_providers(state, now),
                tag.as_str(),
                group,
            )
        {
            return None;
        }
        Some(if let Some(members) = members.filter(|_| group) {
            AttentionKind::GroupDown(AttentionGroupDown {
                group: tag.to_string(),
                members,
                failed_members: members,
            })
        } else {
            AttentionKind::NodeDown(AttentionNodeDown {
                outbound: tag.to_string(),
                group: chosen_in.map(ToString::to_string),
                stage: down.stage,
                failures: down.failures,
                window_ms: down.span_ms,
            })
        })
    }

    /// Judges what holds by time or by state read now, then ends the
    /// items that stopped holding by time, by a reload, by the user's
    /// choice or because a cause ahead of them holds.
    fn attention_sweep(
        &self,
        state: &mut State,
        snapshot: &Snapshot,
        now: u64,
        event: Option<&Event>,
    ) -> Vec<Change> {
        let mut changes = Vec::new();
        self.attention_judge(state, now, &mut changes);
        let causes = Causes {
            portal: self.captive_portal(),
            local: self.local_network_blamed(state),
            dead: kinds::dead_providers(state, now),
        };
        let ends: Vec<(String, AttentionEnd)> = state
            .table
            .items()
            .iter()
            .filter_map(|item| {
                let end = item_end(item, state, snapshot, now, &causes, event)?;
                Some((item.key(), end))
            })
            .collect();
        changes
            .extend(ends.into_iter().filter_map(|(key, end)| {
                Some(Change::Ended(state.table.resolve(&key, now)?, end))
            }));
        self.attention_findings(state, snapshot, &causes, now, &mut changes);
        changes
    }
}

/// The causes ahead of other items that hold now.
struct Causes {
    /// A captive portal on the direct path.
    portal: bool,
    /// The network the device is on is to blame.
    local: bool,
    /// The providers expired or used up.
    dead: kinds::Dead,
}

/// Raises `kind`, noting what to announce in `changes`.
fn raise(state: &mut State, kind: AttentionKind, hash: u64, now: u64, changes: &mut Vec<Change>) {
    let key = kind.key();
    let mut raised = state.table.raise(kind, hash, now);
    if let Raised::Added { evicted } = &mut raised
        && let Some(evicted) = evicted.take()
    {
        changes.push(Change::Ended(evicted, AttentionEnd::NoSamples));
    }
    let Some(item) = state
        .table
        .items()
        .iter()
        .find(|i| table::is(&i.kind, &key))
    else {
        return;
    };
    match raised {
        Raised::Added { .. } => changes.push(Change::Raised(item.clone())),
        Raised::Updated => changes.push(Change::Updated(item.clone())),
        Raised::Unchanged => {}
    }
}

/// Why `item` no longer holds at `now`, if it does not.
fn item_end(
    item: &Item,
    state: &State,
    snapshot: &Snapshot,
    now: u64,
    causes: &Causes,
    event: Option<&Event>,
) -> Option<AttentionEnd> {
    let (tag, group, node) = match &item.kind {
        AttentionKind::NodeDown(n) => (&n.outbound, n.group.as_ref(), true),
        AttentionKind::GroupDown(g) => (&g.group, None, false),
        kind => {
            return kinds::removed(kind, snapshot)
                .or_else(|| kinds::finding_end(state, snapshot, causes, kind, event));
        }
    };
    if item.seen_ms.saturating_add(IDLE_MS) <= now {
        return Some(AttentionEnd::NotInUse);
    }
    let instance = Tag::new(tag)
        .ok()
        .and_then(|t| snapshot.routable(&t).cloned());
    if instance.is_none_or(|i| i.hash != item.hash) {
        return Some(AttentionEnd::Replaced);
    }
    if let Some(group) = group.and_then(|g| Tag::new(g).ok())
        && let Some(selector) = snapshot.routable(&group)
        && let Role::Selector(selector) = &selector.role
        && selector
            .current()
            .is_none_or(|(member, _)| member.as_str() != tag)
    {
        return Some(AttentionEnd::NotInUse);
    }
    if causes.portal
        || (node && causes.local)
        || kinds::ruled_out(snapshot, &causes.dead, tag, !node)
    {
        return Some(AttentionEnd::Superseded);
    }
    None
}

/// The table at full load, for the memory test: every item held and as many
/// keys ended lately, all with the longest names; half as many automatic
/// groups without a member that works, eight findings and eight providers.
pub(crate) fn full_load() -> Box<dyn std::any::Any + Send> {
    let name = |i: usize| Tag::new(&format!("{i:03}{}", "n".repeat(61))).unwrap();
    let mut state = State::default();
    for i in 0..table::ITEMS / 2 {
        state.dead_groups.insert(name(i), 9);
    }
    for i in 0..2 * table::ITEMS {
        state.table.raise(
            AttentionKind::NodeDown(AttentionNodeDown {
                outbound: name(i).to_string(),
                group: Some(name(200 + i % 50).to_string()),
                stage: TimingStage::Tls,
                failures: 8,
                window_ms: 60_000,
            }),
            i as u64,
            1_000,
        );
        if i < table::ITEMS {
            state
                .table
                .resolve(&format!("node_down:{}", name(i)), 1_000);
        }
    }
    for i in 0..8 {
        state.findings.push(kinds::Finding::longest(
            format!("{i:016x}"),
            name(i).as_str(),
        ));
        state
            .providers
            .insert(name(i).to_string(), kinds::Provider::default());
    }
    Box::new(Mutex::new(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Starting on a network known only after waiting for the gateway
    /// forgets the failures before it and starts no grace period; a
    /// change of network starts one. Through the engine: the settlement
    /// publishes `network_changed`, which the table follows.
    #[tokio::test]
    async fn only_a_change_of_network_starts_the_grace_period() {
        use crate::{
            Engine, EngineOptions, Registry, fingerprint::Settlement, network::NetworkChange,
        };
        let dir = tempfile::tempdir().unwrap();
        let now = Arc::new(AtomicU64::new(1_000_000));
        let clock = now.clone();
        let mut options = EngineOptions::new(dir.path().join("state"), dir.path().join("cache"));
        options.clock = Some(Clock(Arc::new(move || clock.load(Relaxed))));
        let engine = Engine::start(
            Registry::new(),
            options,
            r#"{"nodes": [{"type": "direct", "name": "a"}], "final": "a"}"#,
        )
        .await
        .unwrap();
        let inner = &engine.inner;
        // Three failures of a node, and one that gets through elsewhere.
        let key = |outbound: &str| crate::insight::Key {
            network: Arc::from(""),
            subject: crate::insight::Subject::NoDomain,
            outbound: Some(Arc::from(outbound)),
            family: crate::insight::Family::V4,
            transport: crate::insight::Transport::Tcp,
        };
        let see = |node: Option<u64>, what, flow, at| {
            let key = key(node.map_or("direct", |_| "hk"));
            let sight = crate::insight::Sight {
                key: &key,
                node,
                proxied: node.is_some(),
                group: None,
                app: 0,
                asked: 0,
                flow,
                what,
            };
            inner.insight.see(&sight, at);
        };
        let fail = |at: u64| {
            for i in 0..3 {
                let what = crate::insight::What::Failed(TimingStage::Connect);
                see(Some(1), what, i, at + i * 5_000);
            }
            see(None, crate::insight::What::Connected(None), 9, at + 10_000);
        };
        let down = |at: u64| inner.insight.down(Through::Node("hk", 1), at + 10_000);
        let settle = |change, waited| {
            inner.network_settled(Settlement::Known {
                previous: None,
                network: None,
                change,
                waited,
                scope: None,
            });
        };

        fail(1_000_000);
        // Known at the start without waiting: nothing announced, nothing
        // changes.
        settle(None, false);
        assert!(down(1_000_000).is_some());
        // Known at the start after waiting (`started`): the failures
        // before go, no grace period.
        settle(None, true);
        assert_eq!(down(1_000_000), None);
        fail(1_020_000);
        assert!(down(1_020_000).is_some());

        // Another interface: the failures before go, and those in the next
        // thirty seconds do not count.
        now.store(2_000_000, Relaxed);
        settle(Some(NetworkChange::Interface), false);
        fail(2_000_000);
        assert_eq!(down(2_000_000 + 25_000), None);
        fail(2_030_000);
        assert!(down(2_030_000).is_some());
    }

    /// The table follows a failed write's warning and may save again from
    /// it: the warning comes once the write let go of the document.
    #[test]
    fn a_failed_write_warns_after_letting_go() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(FILE)).unwrap();
        let (attention, _) = Attention::load(dir.path(), None);
        let attention = Arc::new(attention);
        let warned = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let again = Arc::downgrade(&attention);
        let count = warned.clone();
        let warn: Warn = Arc::new(move |p: StateProblem| {
            assert_eq!(p.store, StateStore::Attention);
            if count.fetch_add(1, Relaxed) == 0
                && let Some(attention) = again.upgrade()
            {
                attention.save_soon(Document::default());
            }
        });
        attention.warn.set(warn).ok().unwrap();
        let (done, saved) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            attention.save_soon(Document::default());
            done.send(()).unwrap();
        });
        saved
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("the warning waits for the write it reports");
        assert_eq!(warned.load(Relaxed), 2);
    }

    #[test]
    fn the_table_survives_a_restart_and_a_bad_file_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let clock = || Some(Clock(Arc::new(|| 1_000)));
        let (attention, warning) = Attention::load(dir.path(), clock());
        assert!(warning.is_none());
        {
            let mut state = attention.lock();
            state.table.raise(
                AttentionKind::GroupDown(AttentionGroupDown {
                    group: "auto".into(),
                    members: 2,
                    failed_members: 2,
                }),
                5,
                900,
            );
            state.table.raise(
                AttentionKind::GroupDown(AttentionGroupDown {
                    group: "other".into(),
                    members: 2,
                    failed_members: 2,
                }),
                5,
                900,
            );
            state.table.resolve("group_down:other", 950);
            attention.settle(&state, true);
        }
        let kept = attention.items();
        {
            // What holds only while a kernel runs is not restored.
            let mut state = attention.lock();
            let limit = rivulet_control::types::AttentionFlowLimit { limit: 4 };
            state.table.raise(AttentionKind::FlowLimit(limit), 0, 960);
            let tun = rivulet_control::types::AttentionCaptureExternal {
                which: rivulet_control::types::AttentionCaptureWay::Tun,
            };
            state
                .table
                .raise(AttentionKind::CaptureExternal(tun), 0, 960);
            attention.settle(&state, true);
        }
        let (back, warning) = Attention::load(dir.path(), clock());
        assert!(warning.is_none());
        assert_eq!(back.items(), kept);
        assert_eq!(
            back.lock().table.ended(),
            [(table::fingerprint("group_down:other"), 950)]
        );
        assert!(back.watching.load(Relaxed));

        std::fs::write(dir.path().join(FILE), b"{not json").unwrap();
        let (empty, warning) = Attention::load(dir.path(), clock());
        assert!(empty.items().is_empty());
        let warning = warning.unwrap();
        assert_eq!(warning.store, StateStore::Attention);
        assert_eq!(
            warning.problem,
            rivulet_control::StateProblemKind::Unreadable
        );
    }
}
