//! The kernel's conclusions: one view over the runtime observations on the
//! paths ([`crate::adaptation`]), the attention table ([`crate::attention`])
//! and the inferences ([`crate::insight`]). Those keep their own methods and
//! events; the view follows their events and announces each conclusion once:
//! `conclusion_started` when it starts to hold, `conclusion_updated` when
//! what it says changes, `conclusion_ended` once for each start.
//!
//! A conclusion is one fact about one object, its key: the same fact seen
//! by several sources (the names of `suspect_dns`) is one conclusion whose
//! evidence adds up. Its level, action and scope come from the kind table
//! ([`kinds`]), by what the platform can do.
//!
//! Conclusions only recorded (level `record_only`: the troubles the user is
//! not told of, the stalls counted where connections cannot be clamped) are
//! not announced; `conclusions.list` with `all` reads them from their
//! sources when asked.
//!
//! Like the attention table, nothing here runs on a timer: an observation
//! that expires ends at the next event or query, with its expiry as the
//! time it ended.
mod kinds;
pub(crate) mod scope;
mod store;

#[cfg(test)]
mod tests;

pub(crate) use kinds::{Capabilities, attention_buttons, attention_level, event_level};
pub(crate) use scope::Scope;
pub(crate) use store::*;

use crate::engine::Inner;
use rivulet_control::{
    Event,
    types::{
        AttentionItem, AttentionKind, Conclusion, ConclusionEnd, ConclusionEnded,
        ConclusionEvidence, ConclusionKind, ConclusionLevel, ConclusionObject,
        ConclusionObjectKind, ConclusionScope, InsightCauseKind, InsightFinding, InsightState,
        ObservationPath, PathFact, PathObservation,
    },
};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
};

/// Whether the view follows `event`: the events of its sources, and a
/// network identified.
pub(crate) fn follows(event: &Event) -> bool {
    matches!(
        event,
        Event::ObservationAdded(_)
            | Event::ObservationCleared(_)
            | Event::AttentionRaised(_)
            | Event::AttentionUpdated(_)
            | Event::AttentionResolved(_)
            | Event::NetworkChanged(_)
    )
}

/// A conclusion that holds again this soon after it ended is quiet.
pub(crate) const COOLDOWN_MS: u64 = 10 * 60_000;
/// While only its numbers change, a conclusion is announced at most this
/// often.
const UPDATE_MS: u64 = 60_000;

/// The key of a conclusion: its kind and object.
pub(crate) fn key(kind: ConclusionKind, object: &ConclusionObject) -> String {
    format!("{}:{}:{}", kind.name(), object.kind.name(), object.name)
}

/// The kind of a fact on a path.
fn fact_kind(fact: &PathFact) -> ConclusionKind {
    match fact {
        PathFact::Ipv6Unreachable => ConclusionKind::Ipv6Unreachable,
        PathFact::SuspectDns { .. } => ConclusionKind::SuspectDns,
        PathFact::QuicUnreachable => ConclusionKind::QuicUnreachable,
        PathFact::MtuBlackhole => ConclusionKind::MtuBlackhole,
        PathFact::CaptivePortal { .. } => ConclusionKind::CaptivePortal,
    }
}

/// What an observation is about: the network of the direct path (`current`
/// when the path does not say), or the node.
fn observation_object(o: &PathObservation, current: Option<&str>) -> ConclusionObject {
    match &o.path {
        ObservationPath::Direct { .. } => ConclusionObject {
            kind: ConclusionObjectKind::Network,
            name: o
                .network_id
                .clone()
                .or_else(|| current.map(str::to_owned))
                .unwrap_or_default(),
        },
        ObservationPath::Node { tag, .. } => ConclusionObject {
            kind: ConclusionObjectKind::Node,
            name: tag.clone(),
        },
    }
}

/// What an attention item is about: its object, by the kind the
/// conclusion's kind is about.
fn attention_object(kind: &AttentionKind) -> ConclusionObject {
    let (_, object) = kinds::of_attention(kind);
    ConclusionObject {
        kind: object,
        name: kind.object().to_owned(),
    }
}

/// The scalar fields of an attention item's data, as text: the sentence's
/// named values.
fn attention_args(kind: &AttentionKind) -> BTreeMap<String, String> {
    let mut args = BTreeMap::new();
    let Ok(serde_json::Value::Object(mut value)) = serde_json::to_value(kind) else {
        return args;
    };
    let Some(serde_json::Value::Object(data)) = value.remove("data") else {
        return args;
    };
    for (name, value) in data {
        let text = match value {
            serde_json::Value::String(s) => s,
            serde_json::Value::Number(n) => n.to_string(),
            serde_json::Value::Bool(b) => b.to_string(),
            serde_json::Value::Array(items) => items
                .iter()
                .filter_map(|i| match i {
                    serde_json::Value::String(s) => Some(s.clone()),
                    serde_json::Value::Number(n) => Some(n.to_string()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join(", "),
            _ => continue,
        };
        args.insert(name, text);
    }
    args
}

/// The variant of a phrase of the text table that says what a trouble the
/// judgements found is: mostly `state`, and maybe of the local network
/// instead. The plain phrase says slower.
pub(crate) fn variant(state: Option<InsightState>, unsure: bool) -> &'static str {
    match (unsure, state) {
        (false, Some(InsightState::FailingMore)) => "/failing_more",
        (false, Some(InsightState::Lossy)) => "/lossy",
        (false, _) => "",
        (true, Some(InsightState::FailingMore)) => "/unsure_failing_more",
        (true, Some(InsightState::Lossy)) => "/unsure_lossy",
        (true, _) => "/unsure",
    }
}

/// The key of an attention item's sentence in the text table, which its
/// conclusion says too: its kind, or the variant its data calls for, such
/// as a node that loses packets (`node_slow/lossy`).
pub(crate) fn sentence(item: &AttentionKind) -> String {
    let variant = match item {
        AttentionKind::NodeSlow(n) => variant(n.states.first().copied(), n.unsure),
        AttentionKind::LocalNetworkSlow(l) if l.stage.is_none() => {
            variant(Some(InsightState::Lossy), false)
        }
        AttentionKind::DeviceViewing(v) if v.looked_ms.is_some() => "/lately",
        _ => "",
    };
    format!("conclusion.{}{variant}", kinds::of_attention(item).0.name())
}

/// Whether `told` says of its object what the recorded `r` says.
fn covers(told: &Conclusion, r: &Conclusion) -> bool {
    use ConclusionKind as K;
    told.key == r.key
        || told.object == r.object
            && matches!(r.kind, K::Slower | K::FailingMore)
            && matches!(
                told.kind,
                K::NodeDown
                    | K::NodeSlow
                    | K::LocalNetworkSlow
                    | K::LocalNetworkFailing
                    | K::ServiceDown
            )
}

/// A conclusion of the view and what it rests on.
#[derive(Debug)]
struct Entry {
    conclusion: Conclusion,
    /// The observations it rests on, with when each expires, if it does.
    observations: BTreeMap<u64, Option<u64>>,
    /// It rests on the attention item of its key.
    attention: bool,
    /// Its start was announced, or continues one announced before.
    announced: bool,
    /// When `conclusion_updated` last announced it.
    updated_ms: u64,
    /// Handling it failed: told at least as `tells_why`.
    escalated: bool,
}

impl Entry {
    fn rests_on_nothing(&self) -> bool {
        self.observations.is_empty() && !self.attention
    }
}

#[derive(Debug, Default)]
struct ViewState {
    entries: BTreeMap<String, Entry>,
    /// Keys that ended within the cooldown, with when.
    ended: HashMap<String, u64>,
}

/// The conclusions that hold.
#[derive(Debug, Default)]
pub(crate) struct View {
    state: Mutex<ViewState>,
    /// The earliest expiry of an observation a conclusion rests on, 0 for
    /// none: checked on every event without the lock.
    due_ms: AtomicU64,
}

/// What the conclusions are made from besides their own state. Taken before
/// the lock: asking for the current direct path may start one, whose
/// observations are announced on the spot and come back here for the lock.
struct Around {
    observations: Vec<PathObservation>,
    /// What the current network is known by.
    scope: Option<scope::Scope>,
}

/// What a change asks to announce once the lock is released.
enum Change {
    Started(Conclusion),
    Updated(Conclusion),
    Ended(Conclusion, ConclusionEnd, u64),
}

impl Change {
    fn event(self) -> Event {
        match self {
            Change::Started(c) => Event::ConclusionStarted(c),
            Change::Updated(c) => Event::ConclusionUpdated(c),
            Change::Ended(conclusion, ended, ended_ms) => Event::ConclusionEnded(ConclusionEnded {
                conclusion,
                ended,
                ended_ms,
            }),
        }
    }
}

impl View {
    fn lock(&self) -> std::sync::MutexGuard<'_, ViewState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Notes the earliest expiry left.
    fn settle(&self, state: &ViewState) {
        let due = state
            .entries
            .values()
            .flat_map(|e| e.observations.values().flatten())
            .min()
            .copied()
            .unwrap_or(0);
        self.due_ms.store(due, Relaxed);
    }
}

/// Whether `a` and `b` say the same thing to the user, numbers aside.
fn same_words(a: &Conclusion, b: &Conclusion) -> bool {
    a.level == b.level
        && a.buttons == b.buttons
        && a.recheck == b.recheck
        && a.action == b.action
        && a.args.keys().eq(b.args.keys())
}

impl Inner {
    fn view(&self) -> &View {
        &self.conclusion_view
    }

    /// Not while holding the lock of the view.
    fn around(&self) -> Around {
        Around {
            observations: self.observations(),
            scope: self.env.network.direct_path().scope(),
        }
    }

    /// What the platform can do, as the conclusions need it.
    pub(crate) fn capabilities(&self) -> Capabilities {
        Capabilities {
            clamp: rivulet_transport::mtu::clamp_available(),
            tcp_state: cfg!(any(
                target_os = "linux",
                target_os = "android",
                target_vendor = "apple"
            )),
            system_captive: self.env.network.platform_captive.lock().unwrap().is_some(),
            process: crate::process::ProcessLookup::supported(
                self.env
                    .options
                    .platform
                    .as_ref()
                    .and_then(|p| p.find_package.as_ref()),
            ),
        }
    }

    /// The scope a conclusion of `kind` about `object` has now.
    fn public_scope(
        &self,
        kind: ConclusionKind,
        object: &ConclusionObject,
        around: &Around,
    ) -> ConclusionScope {
        let rule = kinds::contract(kind, object.kind, self.capabilities()).map(|c| c.scope);
        match rule {
            Some(kinds::ScopeRule::NodeInstance) => ConclusionScope::NodeInstance,
            Some(kinds::ScopeRule::Device) | None => match kind {
                ConclusionKind::SuspectDns => ConclusionScope::Name,
                _ if object.kind == ConclusionObjectKind::Network => ConclusionScope::LocalNetwork,
                _ => ConclusionScope::Device,
            },
            Some(kinds::ScopeRule::LocalOnly) => ConclusionScope::LocalNetwork,
            Some(kinds::ScopeRule::NetworkInMemory) if kind == ConclusionKind::SuspectDns => {
                ConclusionScope::Name
            }
            Some(kinds::ScopeRule::NetworkInMemory | kinds::ScopeRule::Network { .. }) => {
                let rule_carrier =
                    matches!(rule, Some(kinds::ScopeRule::Network { carrier: true }));
                match &around.scope {
                    Some(scope) if scope.is_cellular() => {
                        let carrier = rule_carrier
                            && scope.carrier().is_some_and(|c| match kind {
                                ConclusionKind::Ipv6Unreachable => {
                                    self.conclusions.ipv6_carrier(c).is_some()
                                }
                                ConclusionKind::QuicUnreachable => {
                                    self.conclusions.quic_carrier(c).is_some()
                                }
                                _ => false,
                            });
                        scope.public(carrier)
                    }
                    _ => ConclusionScope::LocalNetwork,
                }
            }
        }
    }

    /// The conclusion `observations` (one or more, of the same key) make.
    fn observed(
        &self,
        observations: &[&PathObservation],
        since_ms: u64,
        around: &Around,
    ) -> Option<Conclusion> {
        let first = observations.first()?;
        let kind = fact_kind(&first.fact);
        let current = self.current_network().0.map(|n| n.id);
        let object = observation_object(first, current.as_deref());
        let contract = kinds::contract(kind, object.kind, self.capabilities())?;
        let mut args = BTreeMap::new();
        let mut buttons = Vec::new();
        if let PathFact::CaptivePortal { portal } = &first.fact {
            if let Some(portal) = portal {
                args.insert("portal".to_owned(), portal.clone());
            }
            buttons = kinds::portal_buttons(portal.is_some());
        }
        let count = if kind == ConclusionKind::SuspectDns {
            args.insert("names".to_owned(), observations.len().to_string());
            observations.len() as u64
        } else {
            observations.iter().map(|o| o.evidence).sum()
        };
        let first_ms = observations.iter().map(|o| o.started_ms).min()?;
        let last_ms = observations
            .iter()
            .map(|o| o.last_evidence_ms.unwrap_or(o.started_ms))
            .max()?;
        Some(Conclusion {
            key: key(kind, &object),
            kind,
            scope: self.public_scope(kind, &object, around),
            object,
            level: contract.level,
            evidence: ConclusionEvidence {
                count,
                first_ms,
                last_ms,
            },
            action: contract.action,
            buttons,
            text: format!("conclusion.{}", kind.name()),
            args,
            since_ms,
            remembered: observations.iter().any(|o| o.remembered),
            recheck: observations.iter().any(|o| o.recheck),
            quiet: false,
        })
    }

    /// The conclusion an attention item makes.
    fn attended(&self, item: &AttentionItem, around: &Around) -> Conclusion {
        let (kind, _) = kinds::of_attention(&item.kind);
        let object = attention_object(&item.kind);
        let action = kinds::contract(kind, object.kind, self.capabilities()).and_then(|c| c.action);
        let count = match &item.kind {
            AttentionKind::NodeDown(n) => n.failures.into(),
            AttentionKind::GroupDown(g) => g.failed_members.into(),
            AttentionKind::ServiceDown(s) => s.outbounds.len() as u64,
            _ => 1,
        };
        Conclusion {
            key: key(kind, &object),
            kind,
            scope: self.public_scope(kind, &object, around),
            object,
            level: item.conclusion_level,
            evidence: ConclusionEvidence {
                count,
                first_ms: item.since_ms,
                last_ms: item.updated_ms,
            },
            action,
            buttons: item.buttons.clone(),
            text: item.text.clone(),
            args: attention_args(&item.kind),
            since_ms: item.since_ms,
            remembered: false,
            recheck: false,
            quiet: item.quiet,
        }
    }

    /// Takes in the attention items read back at the start: they continue
    /// the conclusions announced before the restart.
    pub(crate) fn conclusions_seed(&self) {
        let items: Vec<AttentionItem> = self
            .env
            .attention
            .items()
            .iter()
            .map(crate::attention::Item::public)
            .collect();
        let around = self.around();
        let mut state = self.view().lock();
        for item in items {
            if matches!(item.kind, AttentionKind::CaptivePortal(_)) {
                continue;
            }
            let conclusion = self.attended(&item, &around);
            state.entries.insert(
                conclusion.key.clone(),
                Entry {
                    updated_ms: conclusion.since_ms,
                    conclusion,
                    observations: BTreeMap::new(),
                    attention: true,
                    announced: true,
                    escalated: false,
                },
            );
        }
    }

    /// Follows `event`, published just before: observations and attention
    /// items start, change and end conclusions. Also ends the conclusions
    /// whose observations expired.
    pub(crate) fn conclusions_event(&self, event: &Event) {
        let mut changes = Vec::new();
        let now = self.now_ms();
        let around = self.around();
        let mut state = self.view().lock();
        self.conclusions_expire(&mut state, &around, now, &mut changes);
        match event {
            Event::ObservationAdded(o) => {
                self.conclusion_observed(&mut state, o, &around, now, &mut changes)
            }
            Event::ObservationCleared(o) => {
                let ended = o.ended.unwrap_or(ConclusionEnd::Overturned);
                let key = state
                    .entries
                    .iter()
                    .find(|(_, e)| e.observations.contains_key(&o.id))
                    .map(|(k, _)| k.clone());
                if let Some(key) = key {
                    let entry = state.entries.get_mut(&key).expect("found");
                    entry.observations.remove(&o.id);
                    if entry.rests_on_nothing() {
                        Self::conclusion_end(&mut state, &key, ended, now, now, &mut changes);
                    } else if let Some(fresh) = self.rendered(&state, &key, &around) {
                        Self::conclusion_update(&mut state, &key, fresh, now, false, &mut changes);
                    }
                }
            }
            Event::AttentionRaised(item) | Event::AttentionUpdated(item) => {
                if !matches!(item.kind, AttentionKind::CaptivePortal(_)) {
                    let conclusion = self.attended(item, &around);
                    self.conclusion_hold(&mut state, conclusion, None, now, &mut changes);
                }
            }
            Event::AttentionResolved(r) => {
                if !matches!(r.kind, AttentionKind::CaptivePortal(_)) {
                    let (kind, _) = kinds::of_attention(&r.kind);
                    let key = key(kind, &attention_object(&r.kind));
                    if let Some(entry) = state.entries.get_mut(&key) {
                        entry.attention = false;
                        if entry.rests_on_nothing() {
                            use rivulet_control::types::AttentionEnd as Item;
                            let ended = match r.ended {
                                Item::Recovered => ConclusionEnd::Recovered,
                                Item::NotInUse => ConclusionEnd::NotInUse,
                                Item::Replaced => ConclusionEnd::Replaced,
                                Item::Superseded => ConclusionEnd::Superseded,
                                Item::NoSamples => ConclusionEnd::NoSamples,
                            };
                            let at = r.ended_ms;
                            Self::conclusion_end(&mut state, &key, ended, at, now, &mut changes);
                        }
                    }
                }
            }
            // A network identified after its conclusions started: they are
            // about it.
            Event::NetworkChanged(change) => {
                if let Some(network) = &change.network {
                    let unnamed: Vec<String> = state
                        .entries
                        .iter()
                        .filter(|(_, e)| {
                            e.conclusion.object.kind == ConclusionObjectKind::Network
                                && e.conclusion.object.name.is_empty()
                        })
                        .map(|(k, _)| k.clone())
                        .collect();
                    for old in unnamed {
                        let entry = state.entries.remove(&old).expect("listed");
                        let mut fresh = entry.conclusion.clone();
                        fresh.object.name.clone_from(&network.id);
                        fresh.key = key(fresh.kind, &fresh.object);
                        let new_key = fresh.key.clone();
                        match state.entries.get_mut(&new_key) {
                            // The same fact already holds for the network:
                            // one conclusion.
                            Some(named) => {
                                named.observations.extend(entry.observations);
                                if entry.announced {
                                    changes.push(Change::Ended(
                                        entry.conclusion,
                                        ConclusionEnd::Superseded,
                                        now,
                                    ));
                                }
                            }
                            None => {
                                state.entries.insert(new_key.clone(), entry);
                                Self::conclusion_update(
                                    &mut state,
                                    &new_key,
                                    fresh,
                                    now,
                                    true,
                                    &mut changes,
                                );
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        self.view().settle(&state);
        drop(state);
        for change in changes {
            self.publish(change.event());
        }
    }

    /// Another event was published: ends the conclusions whose
    /// observations expired, if one is due. Without the lock when none is.
    pub(crate) fn conclusions_tick(&self) {
        let due = self.view().due_ms.load(Relaxed);
        let now = self.now_ms();
        if due == 0 || due > now {
            return;
        }
        let mut changes = Vec::new();
        let around = self.around();
        let mut state = self.view().lock();
        self.conclusions_expire(&mut state, &around, now, &mut changes);
        self.view().settle(&state);
        drop(state);
        for change in changes {
            self.publish(change.event());
        }
    }

    /// Ends the conclusions that rested only on observations that expired
    /// by `now`, as of their expiry.
    fn conclusions_expire(
        &self,
        state: &mut ViewState,
        around: &Around,
        now: u64,
        changes: &mut Vec<Change>,
    ) {
        state
            .ended
            .retain(|_, at| at.saturating_add(COOLDOWN_MS) > now);
        let keys: Vec<String> = state
            .entries
            .iter()
            .filter(|(_, e)| e.observations.values().flatten().any(|&at| at <= now))
            .map(|(k, _)| k.clone())
            .collect();
        for key in keys {
            let entry = state.entries.get_mut(&key).expect("listed");
            let mut expired = 0;
            entry.observations.retain(|_, at| match at {
                Some(at) if *at <= now => {
                    expired = expired.max(*at);
                    false
                }
                _ => true,
            });
            if entry.rests_on_nothing() {
                Self::conclusion_end(state, &key, ConclusionEnd::Expired, expired, now, changes);
            } else {
                // One name of several expired: fewer names now.
                let remaining: Vec<u64> = entry.observations.keys().copied().collect();
                let of: Vec<&PathObservation> = around
                    .observations
                    .iter()
                    .filter(|o| remaining.contains(&o.id))
                    .collect();
                let since = entry.conclusion.since_ms;
                if let Some(fresh) = self.observed(&of, since, around) {
                    Self::conclusion_update(state, &key, fresh, now, false, changes);
                }
            }
        }
    }

    /// An observation started, held again or changed.
    fn conclusion_observed(
        &self,
        state: &mut ViewState,
        o: &PathObservation,
        around: &Around,
        now: u64,
        changes: &mut Vec<Change>,
    ) {
        let Some(fresh) = self.observed(&[o], now, around) else {
            return;
        };
        let expires = o.expires_ms;
        let key = fresh.key.clone();
        match state.entries.get_mut(&key) {
            Some(entry) => {
                entry.observations.insert(o.id, expires);
                if let Some(fresh) = self.rendered(state, &key, around) {
                    Self::conclusion_update(state, &key, fresh, now, false, changes);
                }
            }
            None => {
                let continued = o.continued;
                self.conclusion_hold(state, fresh, Some((o.id, expires)), now, changes);
                if continued && let Some(entry) = state.entries.get_mut(&key) {
                    // Announced before the kernel restarted.
                    if let Some(pos) = changes
                        .iter()
                        .position(|c| matches!(c, Change::Started(c) if c.key == key))
                    {
                        changes.remove(pos);
                    }
                    entry.announced = true;
                }
            }
        }
    }

    /// The conclusion of `key` as its observations say now.
    fn rendered(&self, state: &ViewState, key: &str, around: &Around) -> Option<Conclusion> {
        let entry = state.entries.get(key)?;
        if entry.observations.is_empty() {
            return Some(entry.conclusion.clone());
        }
        let of: Vec<&PathObservation> = around
            .observations
            .iter()
            .filter(|o| entry.observations.contains_key(&o.id))
            .collect();
        let mut fresh = self.observed(&of, entry.conclusion.since_ms, around)?;
        fresh.quiet = entry.conclusion.quiet;
        if entry.escalated {
            fresh.level = fresh.level.max(ConclusionLevel::TellsWhy);
        }
        Some(fresh)
    }

    /// `conclusion` holds: starts it, or updates the one of its key.
    /// `observation`: the observation it rests on, with its expiry; none
    /// for an attention item.
    fn conclusion_hold(
        &self,
        state: &mut ViewState,
        mut conclusion: Conclusion,
        observation: Option<(u64, Option<u64>)>,
        now: u64,
        changes: &mut Vec<Change>,
    ) {
        let key = conclusion.key.clone();
        if let Some(entry) = state.entries.get_mut(&key) {
            match observation {
                Some((id, expires)) => {
                    entry.observations.insert(id, expires);
                }
                None => entry.attention = true,
            }
            conclusion.since_ms = entry.conclusion.since_ms;
            conclusion.quiet |= entry.conclusion.quiet;
            if entry.escalated {
                conclusion.level = conclusion.level.max(ConclusionLevel::TellsWhy);
            }
            Self::conclusion_update(state, &key, conclusion, now, false, changes);
            return;
        }
        // An attention item says itself whether it is.
        conclusion.quiet |= observation.is_some() && state.ended.contains_key(&key);
        let announced = conclusion.level > ConclusionLevel::RecordOnly;
        if announced {
            changes.push(Change::Started(conclusion.clone()));
        }
        let (observations, attention) = match observation {
            Some((id, expires)) => (BTreeMap::from([(id, expires)]), false),
            None => (BTreeMap::new(), true),
        };
        state.entries.insert(
            key,
            Entry {
                conclusion,
                observations,
                attention,
                announced,
                updated_ms: now,
                escalated: false,
            },
        );
    }

    /// Replaces what the conclusion of `key` says with `fresh`, announcing
    /// it when its words changed, or its numbers and a minute passed
    /// (`always`: whenever anything changed).
    fn conclusion_update(
        state: &mut ViewState,
        key: &str,
        fresh: Conclusion,
        now: u64,
        always: bool,
        changes: &mut Vec<Change>,
    ) {
        let Some(entry) = state.entries.get_mut(key) else {
            return;
        };
        if entry.conclusion == fresh {
            return;
        }
        let words = !same_words(&entry.conclusion, &fresh);
        let rose = fresh.level > ConclusionLevel::RecordOnly && !entry.announced;
        entry.conclusion = fresh;
        if rose {
            entry.announced = true;
            entry.updated_ms = now;
            changes.push(Change::Started(entry.conclusion.clone()));
        } else if entry.announced
            && (always || words || entry.updated_ms.saturating_add(UPDATE_MS) <= now)
        {
            entry.updated_ms = now;
            changes.push(Change::Updated(entry.conclusion.clone()));
        }
    }

    /// Ends the conclusion of `key`, which held until `at` as is known
    /// `now`.
    fn conclusion_end(
        state: &mut ViewState,
        key: &str,
        ended: ConclusionEnd,
        at: u64,
        now: u64,
        changes: &mut Vec<Change>,
    ) {
        let Some(entry) = state.entries.remove(key) else {
            return;
        };
        if entry.announced {
            state.ended.insert(key.to_owned(), now);
            changes.push(Change::Ended(entry.conclusion, ended, at));
        }
    }

    /// Handling the conclusion of `kind` about `object` failed (such as
    /// dialing IPv4 to a destination without IPv4): it is told at least as
    /// `tells_why` from now on.
    pub(crate) fn conclusion_escalate(&self, kind: ConclusionKind, object: &ConclusionObject) {
        let key = key(kind, object);
        let now = self.now_ms();
        let mut changes = Vec::new();
        let mut state = self.view().lock();
        if let Some(entry) = state.entries.get_mut(&key)
            && !entry.escalated
        {
            entry.escalated = true;
            let mut fresh = entry.conclusion.clone();
            fresh.level = fresh.level.max(ConclusionLevel::TellsWhy);
            Self::conclusion_update(&mut state, &key, fresh, now, true, &mut changes);
        }
        drop(state);
        for change in changes {
            self.publish(change.event());
        }
    }

    /// `conclusions.list`: the conclusions that hold, of level `passing`
    /// and above, with `findings` (the inferences now) and `all` also
    /// those only recorded. The most important level first, then the
    /// latest first.
    pub(crate) fn conclusions_list(
        &self,
        all: bool,
        findings: Option<&[InsightFinding]>,
    ) -> Vec<Conclusion> {
        let now = self.now_ms();
        let mut changes = Vec::new();
        let around = self.around();
        // Announced at most once a minute, and not when nothing but the time
        // is new.
        let seen: HashMap<String, u64> = self
            .env
            .attention
            .items()
            .iter()
            .map(|item| {
                let (kind, _) = kinds::of_attention(&item.kind);
                (key(kind, &attention_object(&item.kind)), item.seen_ms)
            })
            .collect();
        let mut state = self.view().lock();
        self.conclusions_expire(&mut state, &around, now, &mut changes);
        self.view().settle(&state);
        let keys: Vec<String> = state.entries.keys().cloned().collect();
        let mut out: Vec<Conclusion> = keys
            .iter()
            .filter_map(|key| {
                let mut conclusion = self.rendered(&state, key, &around)?;
                if let Some(seen_ms) = seen.get(key) {
                    let last_ms = &mut conclusion.evidence.last_ms;
                    *last_ms = (*last_ms).max(*seen_ms);
                }
                Some(conclusion)
            })
            .filter(|c| all || c.level > ConclusionLevel::RecordOnly)
            .collect();
        drop(state);
        for change in changes {
            self.publish(change.event());
        }
        if all {
            let mut recorded = self.recorded(findings.unwrap_or_default(), now);
            recorded.retain(|r| !out.iter().any(|told| covers(told, r)));
            out.extend(recorded);
        }
        out.sort_by_key(|c| std::cmp::Reverse((c.level, c.since_ms)));
        out
    }

    /// The conclusions only recorded, read from their sources: the stalls
    /// counted where connections cannot be clamped, and the troubles in
    /// `findings`.
    fn recorded(&self, findings: &[InsightFinding], now: u64) -> Vec<Conclusion> {
        let caps = self.capabilities();
        let mut out: Vec<Conclusion> = Vec::new();
        let mut add = |kind: ConclusionKind,
                       variant: &str,
                       object: ConclusionObject,
                       evidence: ConclusionEvidence,
                       args: BTreeMap<String, String>| {
            if kinds::contract(kind, object.kind, caps).is_none() {
                return;
            }
            let key = key(kind, &object);
            if let Some(prior) = out.iter_mut().find(|c| c.key == key) {
                prior.evidence.count += evidence.count;
                prior.evidence.first_ms = prior.evidence.first_ms.min(evidence.first_ms);
                prior.evidence.last_ms = prior.evidence.last_ms.max(evidence.last_ms);
                return;
            }
            out.push(Conclusion {
                key,
                kind,
                scope: match object.kind {
                    ConclusionObjectKind::Network => ConclusionScope::LocalNetwork,
                    ConclusionObjectKind::Node => ConclusionScope::NodeInstance,
                    _ => ConclusionScope::Device,
                },
                object,
                level: ConclusionLevel::RecordOnly,
                since_ms: evidence.first_ms,
                evidence,
                // Only recorded: nothing is done about it.
                action: None,
                buttons: Vec::new(),
                text: format!("conclusion.{}{variant}", kind.name()),
                args,
                remembered: false,
                recheck: false,
                quiet: false,
            });
        };
        let current = self.current_network().0.map(|n| n.id).unwrap_or_default();
        for (path, (count, first_ms, last_ms)) in self.mtu_stalls() {
            let object = match path {
                ObservationPath::Direct { .. } => ConclusionObject {
                    kind: ConclusionObjectKind::Network,
                    name: current.clone(),
                },
                ObservationPath::Node { tag, .. } => ConclusionObject {
                    kind: ConclusionObjectKind::Node,
                    name: tag,
                },
            };
            add(
                ConclusionKind::MtuBlackhole,
                "",
                object,
                ConclusionEvidence {
                    count,
                    first_ms,
                    last_ms,
                },
                BTreeMap::new(),
            );
        }
        for f in findings {
            let Some(cause) = &f.cause else { continue };
            let fails = f.states.first() == Some(&InsightState::FailingMore);
            let kind = match (cause.kind, fails) {
                (InsightCauseKind::Dns, true) => ConclusionKind::DnsFailing,
                (InsightCauseKind::Dns, false) => ConclusionKind::DnsSlow,
                (_, true) => ConclusionKind::FailingMore,
                (_, false) => ConclusionKind::Slower,
            };
            let (object, name) = match cause.kind {
                InsightCauseKind::LocalNetwork | InsightCauseKind::Dns => {
                    (ConclusionObjectKind::Network, Some(&f.network))
                }
                InsightCauseKind::Outbound => (ConclusionObjectKind::Node, cause.outbound.as_ref()),
                InsightCauseKind::Service => (ConclusionObjectKind::Site, cause.service.as_ref()),
            };
            let object = ConclusionObject {
                kind: object,
                name: name.cloned().unwrap_or_default(),
            };
            let evidence = ConclusionEvidence {
                count: f.evidence.iter().map(|e| e.flows).sum(),
                first_ms: f.since_ms,
                last_ms: now,
            };
            let mut args = BTreeMap::new();
            if let Some(stage) = f.slower_stages.first() {
                let stage = serde_json::to_value(stage).ok();
                let stage = stage.and_then(|v| v.as_str().map(str::to_owned));
                args.insert("stage".to_owned(), stage.unwrap_or_default());
            }
            let lossy = kind == ConclusionKind::Slower && f.slower_stages.is_empty();
            add(
                kind,
                if lossy { "/lossy" } else { "" },
                object,
                evidence,
                args,
            );
        }
        out
    }
}
