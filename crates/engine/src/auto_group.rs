//! Automatic group selection and demand-driven latency probe scheduling.
use crate::{
    FlowPolicy,
    dispatch::node_failure,
    engine::Inner,
    layers::now_ms,
    selector::{Exit, Exits, exits},
    snapshot::{Instance, Role, Snapshot},
};
use rivulet_config::AutoGroupSettings;
use rivulet_control::{
    Event, FlowEndReason,
    types::{GroupKind, GroupStatus, GroupSwitch, GroupSwitchReason, LatencyResult, Network},
};
use rivulet_core::reason::Reason;
use rivulet_core::{
    addr::Target,
    cancel::CancellationToken,
    component::{BoxFuture, Capabilities, Dialer, UdpSupport},
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::FlowContext,
    stream::Duplex,
    tag::Tag,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    hash::{BuildHasher, RandomState},
    sync::{Arc, Mutex, OnceLock, Weak},
    time::Duration,
};
use tokio::{sync::Notify, time::Instant};

const FAILURE_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Clone, Copy)]
pub(crate) struct Sample {
    delay: Option<u64>,
    healthy: bool,
    at: u64,
}
impl From<&LatencyResult> for Sample {
    fn from(result: &LatencyResult) -> Self {
        Self {
            delay: result.unified_ms.filter(|_| result.error.is_none()),
            healthy: result.error.is_none(),
            at: result.tested_at_ms,
        }
    }
}

#[derive(Default)]
struct Round {
    samples: BTreeMap<Tag, Sample>,
    any_healthy: bool,
}

#[derive(Clone, Default)]
struct State {
    last_used: Option<Instant>,
    last_failure: Option<Instant>,
    last_probe_ms: Option<u64>,
    next: Option<Instant>,
    pending: Option<GroupSwitchReason>,
    running: bool,
    probing: Option<GroupSwitchReason>,
    current: [Option<Tag>; 2],
    samples: BTreeMap<Tag, Sample>,
}

pub(crate) struct AutoGroup {
    pub tag: Tag,
    pub members: Vec<(Tag, Arc<Instance>)>,
    settings: AutoGroupSettings,
    policy: FlowPolicy,
    caps: Capabilities,
    state: Mutex<State>,
    owner: OnceLock<Weak<Inner>>,
    this: Weak<Self>,
    stop: CancellationToken,
    wake: Notify,
}

impl AutoGroup {
    pub fn new(
        tag: Tag,
        members: Vec<(Tag, Arc<Instance>)>,
        settings: AutoGroupSettings,
        policy: FlowPolicy,
    ) -> Arc<Self> {
        let caps = Capabilities {
            tcp: members
                .iter()
                .filter_map(|(_, i)| i.dialer())
                .any(|d| d.capabilities().tcp),
            udp: crate::selector::group_udp_capability(&members),
            multiplexed: false,
            requires_privilege: false,
        };
        let group = Arc::new_cyclic(|this| Self {
            tag,
            members,
            settings,
            policy,
            caps,
            state: Mutex::default(),
            owner: OnceLock::new(),
            this: this.clone(),
            stop: CancellationToken::new(),
            wake: Notify::new(),
        });
        let mut state = group.state.lock().unwrap();
        state.current = group.choices(&state, false);
        drop(state);
        group
    }

    fn kind(&self) -> GroupKind {
        if self.settings.tolerance.is_some() {
            GroupKind::Urltest
        } else {
            GroupKind::Fallback
        }
    }

    fn active(&self, state: &State, now: Instant) -> bool {
        state
            .last_used
            .is_some_and(|used| now.saturating_duration_since(used) < self.settings.idle_timeout)
    }

    fn choices(&self, state: &State, retain: bool) -> [Option<Tag>; 2] {
        let current = |n: usize| state.current[n].as_ref().filter(|_| retain);
        let tcp = self.choose(&state.samples, current(0));
        let udp = self.choose_udp(&state.samples, current(1), tcp, exits);
        [tcp.cloned(), udp.cloned()]
    }

    fn choose<'a>(
        &'a self,
        samples: &BTreeMap<Tag, Sample>,
        current: Option<&Tag>,
    ) -> Option<&'a Tag> {
        choose_member(
            self.members.iter().map(|(tag, _)| tag),
            samples,
            current,
            self.settings.tolerance,
        )
    }

    fn choose_udp<'a>(
        &'a self,
        samples: &BTreeMap<Tag, Sample>,
        current: Option<&Tag>,
        tcp: Option<&Tag>,
        path: impl Fn(&Instance) -> Exits + Copy,
    ) -> Option<&'a Tag> {
        let direct = self
            .members
            .iter()
            .find(|(t, _)| Some(t) == tcp)
            .is_some_and(|(_, i)| path(i).tcp == Exit::Direct);
        let eligible = self
            .members
            .iter()
            .filter(|(_, i)| path(i).udp.eligible(direct))
            .map(|(t, _)| t);
        choose_member(eligible, samples, current, self.settings.tolerance)
    }

    pub(crate) fn exits(&self, path: impl Fn(&Instance) -> Exits + Copy) -> Exits {
        let state = self.state.lock().unwrap();
        let tcp = state.current[0].as_ref();
        let udp = self.choose_udp(&state.samples, state.current[1].as_ref(), tcp, path);
        let get = |tag| {
            self.members
                .iter()
                .find(|(t, _)| Some(t) == tag)
                .map(|(_, i)| path(i))
                .unwrap_or_default()
        };
        Exits {
            tcp: get(tcp).tcp,
            udp: get(udp).udp,
        }
    }

    pub(crate) fn retains_choices<'a>(
        &self,
        members: impl Iterator<Item = &'a Tag>,
        settings: &AutoGroupSettings,
        migration: &crate::subscriptions::Migration,
    ) -> bool {
        self.settings.tolerance.is_some() == settings.tolerance.is_some()
            && self.members.iter().map(|(tag, _)| tag).eq(members)
            && self
                .members
                .iter()
                .all(|(tag, _)| !migration.contains_key(tag))
    }

    pub(crate) fn preview_state(&self) -> ([Option<Tag>; 2], BTreeMap<Tag, Sample>) {
        let state = self.state.lock().unwrap();
        (state.current.clone(), state.samples.clone())
    }

    pub fn status(&self) -> GroupStatus {
        let state = self.state.lock().unwrap();
        GroupStatus {
            kind: self.kind(),
            manual: false,
            subscriptions: Vec::new(),
            members: self.members.iter().map(|(t, _)| t.to_string()).collect(),
            tcp: state.current[0].as_ref().map(ToString::to_string),
            udp: self
                .choose_udp(
                    &state.samples,
                    state.current[1].as_ref(),
                    state.current[0].as_ref(),
                    exits,
                )
                .map(ToString::to_string),
            last_probe_ms: state.last_probe_ms,
            in_use: self.active(&state, Instant::now()),
        }
    }

    pub fn current(&self, udp: bool, live: bool) -> Option<(Tag, Arc<Instance>)> {
        self.route_member(udp, live).1
    }

    /// Read the TCP choice and effective member from the same probe round.
    pub(crate) fn route_member(
        &self,
        udp: bool,
        live: bool,
    ) -> (Option<Tag>, Option<(Tag, Arc<Instance>)>) {
        let mut state = self.state.lock().unwrap();
        if live && !self.stop.is_cancelled() {
            let now = Instant::now();
            if !self.active(&state, now) {
                if let Some(inner) = self.owner.get().and_then(Weak::upgrade) {
                    let results = self.samples_from(&inner.latency.results());
                    self.update(&inner, &mut state, results, GroupSwitchReason::Probe);
                }
                state.pending = Some(GroupSwitchReason::Probe);
            }
            state.last_used = Some(now);
            self.kick(&mut state);
        }
        let selected = if udp {
            let udp_member = self
                .choose_udp(
                    &state.samples,
                    state.current[1].as_ref(),
                    state.current[0].as_ref(),
                    exits,
                )
                .cloned();
            if live
                && udp_member != state.current[1]
                && let Some(inner) = self.owner.get().and_then(Weak::upgrade)
            {
                let previous = state.current.clone();
                state.current[1] = udp_member.clone();
                self.announce(&inner, &previous, &state.current, |_| {
                    GroupSwitchReason::Probe
                });
            }
            udp_member
        } else {
            state.current[0].clone()
        };
        let member = self
            .members
            .iter()
            .find(|(tag, _)| Some(tag) == selected.as_ref())
            .cloned();
        (if udp { state.current[0].clone() } else { None }, member)
    }

    /// Schedules a probe without activating an idle group.
    fn request(&self, reason: GroupSwitchReason, failed_member: Option<(&Tag, bool)>) {
        // Behind a captive portal every node fails alike: switching would
        // only lose the member in use.
        if failed_member.is_some()
            && self
                .owner
                .get()
                .and_then(Weak::upgrade)
                .is_some_and(|inner| inner.env.network.direct_path().captive().is_some())
        {
            return;
        }
        let mut state = self.state.lock().unwrap();
        let now = Instant::now();
        if self.stop.is_cancelled() || !self.active(&state, now) {
            return;
        }
        if let Some((member, udp)) = failed_member {
            if state.current[usize::from(udp)].as_ref() != Some(member)
                || state
                    .last_failure
                    .is_some_and(|last| now - last < FAILURE_INTERVAL)
            {
                return;
            }
            state.last_failure = Some(now);
            if state.probing.is_some() {
                state.probing = Some(reason);
                return;
            }
        }
        state.pending = Some(reason);
        self.kick(&mut state);
        self.wake.notify_one();
    }

    fn kick(&self, state: &mut State) {
        if state.running
            || self.owner.get().is_none()
            || self.stop.is_cancelled()
            || !self.active(state, Instant::now())
            || (state.pending.is_none() && !state.next.is_some_and(|next| self.active(state, next)))
        {
            return;
        }
        if let Some(group) = self.this.upgrade() {
            state.running = true;
            tokio::spawn(group.run());
        }
    }

    async fn run(self: Arc<Self>) {
        let Some(owner) = self.owner.get() else {
            return;
        };
        let Some(root) = owner.upgrade().map(|inner| inner.env.root.clone()) else {
            return;
        };
        tokio::select! {
            () = self.stop.cancelled() => {}
            () = root.cancelled() => {}
            () = self.run_probes(owner) => {}
        }
    }

    async fn run_probes(&self, owner: &Weak<Inner>) {
        loop {
            let (reason, next, current) = {
                let mut state = self.state.lock().unwrap();
                let now = Instant::now();
                if !self.active(&state, now)
                    || (state.pending.is_none()
                        && !state.next.is_some_and(|next| self.active(&state, next)))
                {
                    state.running = false;
                    return;
                }
                let next = state.next;
                let reason = state.pending.take().or_else(|| {
                    next.filter(|next| *next <= now)
                        .map(|_| GroupSwitchReason::Probe)
                });
                state.probing = reason;
                (reason, next, state.current.clone())
            };
            if reason.is_some() {
                let Some(inner) = owner.upgrade() else { return };
                let path = inner.probe_path();
                let mut round = Round::default();
                inner
                    .probe_group(self, &path, &current, |tag, sample| {
                        if path == inner.probe_path() {
                            self.relieve(&inner, &mut round, tag, sample);
                        }
                    })
                    .await;
                let mut state = self.state.lock().unwrap();
                let reason = state.probing.take().expect("probe in progress");
                if self.stop.is_cancelled() {
                    return;
                }
                if path != inner.probe_path() {
                    // Verification schedules active groups. Until then even a
                    // past-due timer must not restart the interrupted round.
                    if inner
                        .probe_when_verified
                        .load(std::sync::atomic::Ordering::Relaxed)
                    {
                        state.pending = None;
                        state.next = None;
                    } else {
                        // Identity settled, or verification already raced us.
                        state.pending.get_or_insert(reason);
                    }
                    continue;
                }
                state.last_probe_ms = Some(now_ms());
                state.next = Instant::now().checked_add(jitter(self.settings.interval));
                self.update(&inner, &mut state, round.samples, reason);
            } else {
                tokio::select! {
                    () = self.wake.notified() => {}
                    () = tokio::time::sleep_until(next.expect("scheduled probe")) => {}
                }
            }
        }
    }

    /// Leaves a member that does not work, or that nothing is known of, as
    /// soon as another one of an unfinished round does: with hundreds of
    /// members the end of the round is a minute away.
    fn relieve(&self, inner: &Inner, round: &mut Round, tag: &Tag, sample: Sample) {
        round.samples.insert(tag.clone(), sample);
        round.any_healthy |= sample.healthy;
        if !round.any_healthy {
            return;
        }
        let round = &round.samples;
        let mut state = self.state.lock().unwrap();
        let Some(reason) = state.probing.filter(|_| !self.stop.is_cancelled()) else {
            return;
        };
        let works = |tag: &Tag| round.get(tag).map(|sample| sample.healthy);
        let current = &state.current;
        // Faster members compete at the end of the round. Early selection
        // can only help a current member that has not yet succeeded.
        if current.iter().flatten().all(|tag| works(tag) == Some(true)) {
            return;
        }
        // One that worked is measured before the others, so its answer is near.
        let known = |tag: &Tag| works(tag).is_some() || !state.samples.contains_key(tag);
        if !current.iter().flatten().all(known) {
            return;
        }
        let tcp = self.choose(round, current[0].as_ref());
        let udp = self.choose_udp(round, current[1].as_ref(), tcp, exits);
        let better = current.iter().zip([tcp, udp]).any(|(old, new)| {
            old.as_ref().is_some_and(|tag| works(tag) != Some(true))
                && new.and_then(works) == Some(true)
        });
        if better {
            // What the others were before says little now.
            state.samples.retain(|tag, _| round.contains_key(tag));
            self.update(inner, &mut state, round.clone(), reason);
        }
    }

    fn update(
        &self,
        inner: &Inner,
        state: &mut State,
        results: BTreeMap<Tag, Sample>,
        reason: GroupSwitchReason,
    ) {
        if !results.is_empty() {
            let failed = self
                .members
                .iter()
                .filter(|(tag, _)| results.get(tag).is_some_and(|s| !s.healthy))
                .count();
            // A partial manual test can establish recovery by a success.
            // Missing members are neither successes nor failures.
            if results.values().any(|s| s.healthy) || failed == self.members.len() {
                inner.attention_probed(&self.tag, self.members.len() as u32, failed as u32);
            }
        }
        if results.is_empty()
            || self
                .members
                .iter()
                .all(|(tag, _)| results.get(tag).is_some_and(|s| !s.healthy))
        {
            return;
        }
        let previous = state.current.clone();
        let recoveries: BTreeSet<_> = results
            .iter()
            .filter(|(tag, sample)| {
                sample.healthy
                    && state
                        .samples
                        .get(*tag)
                        .is_some_and(|old| !old.healthy && old.at <= sample.at)
            })
            .map(|(tag, _)| tag.clone())
            .collect();
        for (tag, sample) in results {
            if state
                .samples
                .get(&tag)
                .is_none_or(|old| old.at <= sample.at)
            {
                state.samples.insert(tag, sample);
            }
        }
        state.current = self.choices(state, state.last_used.is_some());
        self.announce(inner, &previous, &state.current, |new| {
            if self.settings.tolerance.is_none() && new.is_some_and(|tag| recoveries.contains(tag))
            {
                GroupSwitchReason::Recovered
            } else {
                reason
            }
        });
    }

    fn announce(
        &self,
        inner: &Inner,
        previous: &[Option<Tag>; 2],
        current: &[Option<Tag>; 2],
        reason: impl Fn(Option<&Tag>) -> GroupSwitchReason,
    ) {
        for (index, network) in [Network::Tcp, Network::Udp].into_iter().enumerate() {
            let (old, new) = (&previous[index], &current[index]);
            if old == new {
                continue;
            }
            let reason = reason(new.as_ref());
            inner.publish(Event::GroupSwitched(GroupSwitch {
                group: self.tag.to_string(),
                previous: old.as_ref().map(ToString::to_string),
                member: new.as_ref().map(ToString::to_string),
                reason,
                details: Some(match reason {
                    _ if network == Network::Udp && new.is_none() => Reason::group_no_udp_member(
                        self.tag.to_string(),
                        current[0].as_ref().map(ToString::to_string),
                    ),
                    GroupSwitchReason::Probe => Reason::group_probe(),
                    GroupSwitchReason::Failure => Reason::group_failure(),
                    GroupSwitchReason::Recovered => Reason::group_recovered(),
                }),
                network,
            }));
            if let Some(old) = old {
                inner.enforce(self.policy, FlowEndReason::SelectorChanged, |flow| {
                    flow.network == network && flow.uses_member(&self.tag, old)
                });
            }
        }
    }

    fn failure(&self, member: &Tag, udp: bool, leaf: &Instance, error: &FlowError) {
        if node_failure(leaf, error) {
            self.request(GroupSwitchReason::Failure, Some((member, udp)));
        }
    }

    fn member(&self, udp: bool, ctx: &FlowContext) -> Result<(Tag, Arc<Instance>), FlowError> {
        self.current(udp, !ctx.latency_probe).ok_or_else(|| {
            if udp {
                crate::selector::no_udp(&self.tag)
            } else {
                self.unavailable()
            }
        })
    }

    pub(crate) fn unavailable(&self) -> FlowError {
        if self.members.is_empty() {
            crate::selector::empty_group(&self.tag)
        } else {
            FlowError::new(
                FlowErrorKind::Unsupported,
                format!("group '{}' cannot carry UDP", self.tag),
            )
        }
    }
}

impl Dialer for AutoGroup {
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    fn connect<'a>(
        &'a self,
        ctx: &'a FlowContext,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(async move {
            let (member, instance) = self.member(false, ctx)?;
            let result = instance
                .dialer()
                .expect("routable member")
                .connect(ctx, target)
                .await;
            if !ctx.latency_probe
                && let Err(error) = &result
            {
                self.failure(&member, false, &selected_leaf(instance, false), error);
            }
            result
        })
    }

    fn open_datagrams<'a>(
        &'a self,
        ctx: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async move {
            let (member, instance) = self.member(true, ctx)?;
            let result = instance
                .dialer()
                .expect("routable member")
                .open_datagrams(ctx)
                .await;
            if !ctx.latency_probe
                && let Err(error) = &result
            {
                self.failure(&member, true, &selected_leaf(instance, true), error);
            }
            result
        })
    }

    fn carries_icmp(&self) -> bool {
        self.current(false, false)
            .and_then(|(_, i)| i.dialer())
            .is_some_and(|d| d.carries_icmp())
    }

    fn carries_ip(&self) -> bool {
        self.current(false, false)
            .and_then(|(_, i)| i.dialer())
            .is_some_and(|d| d.carries_ip())
    }
}

/// Ranks eligible members for both a running group and a configuration preview.
pub(crate) fn choose_member<'a>(
    eligible: impl Iterator<Item = &'a Tag> + Clone,
    samples: &BTreeMap<Tag, Sample>,
    current: Option<&Tag>,
    tolerance: Option<u64>,
) -> Option<&'a Tag> {
    #[cfg(test)]
    tests::ELECTIONS.set(tests::ELECTIONS.get() + 1);
    let mut candidates = eligible.clone();
    let first = candidates.next()?;
    let current = current.and_then(|tag| eligible.clone().find(|member| *member == tag));
    let Some(tolerance) = tolerance else {
        return std::iter::once(first)
            .chain(candidates)
            .find(|tag| samples.get(*tag).is_none_or(|sample| sample.healthy))
            .or(current)
            .or(Some(first));
    };
    let best = std::iter::once(first)
        .chain(candidates)
        .filter_map(|tag| Some((tag, samples.get(tag)?.delay?)))
        .min_by_key(|(_, delay)| *delay);
    let Some((best, delay)) = best else {
        let healthy = |tag: &&Tag| samples.get(*tag).is_some_and(|sample| sample.healthy);
        return current
            .filter(healthy)
            .or_else(|| eligible.clone().find(healthy))
            .or_else(|| eligible.clone().find(|tag| !samples.contains_key(*tag)))
            .or(current)
            .or(Some(first));
    };
    match current.and_then(|tag| Some((tag, samples.get(tag)?.delay?))) {
        Some((tag, previous)) if previous.saturating_sub(delay) <= tolerance => Some(tag),
        _ => Some(best),
    }
}

pub(crate) fn supports_udp(instance: &Instance) -> bool {
    instance
        .dialer()
        .is_some_and(|d| d.capabilities().udp != UdpSupport::None)
}

pub(crate) fn selected_leaf(mut instance: Arc<Instance>, udp: bool) -> Arc<Instance> {
    while let Some(next) = match &instance.role {
        Role::Selector(group) if udp => group
            .udp_member(group.current().as_ref())
            .map(|(_, member)| member),
        Role::Selector(group) => group.current().map(|(_, member)| member),
        Role::AutoGroup(group) => group.current(udp, false).map(|(_, member)| member),
        _ => None,
    } {
        instance = next;
    }
    instance
}

fn jitter(interval: Duration) -> Duration {
    let tenth = interval / 10;
    let fraction = RandomState::new().hash_one(()) % 2001;
    (interval - tenth).saturating_add((tenth / 1000) * fraction as u32)
}

impl Inner {
    pub(crate) fn probe_active_groups(&self) {
        for instance in self.snapshot.load().components.values() {
            if let Role::AutoGroup(group) = &instance.role {
                group.request(GroupSwitchReason::Probe, None);
            }
        }
    }

    pub(crate) fn group_failure(
        &self,
        choices: &[(Tag, Tag)],
        leaf: &Instance,
        udp: bool,
        error: &FlowError,
    ) {
        if choices.is_empty() || !node_failure(leaf, error) {
            return;
        }
        let snapshot = self.snapshot.load();
        if snapshot
            .routable(&leaf.component.tag)
            .is_none_or(|current| current.id != leaf.id)
        {
            return;
        }
        for (tag, member) in choices {
            if let Some(instance) = snapshot.routable(tag)
                && let Role::AutoGroup(group) = &instance.role
            {
                group.request(GroupSwitchReason::Failure, Some((member, udp)));
            }
        }
    }

    pub(crate) fn install_groups(
        &self,
        previous: Option<&Snapshot>,
        next: &Snapshot,
        migration: &crate::subscriptions::Migration,
        subscriptions_only: bool,
        publish_snapshot: impl FnOnce(),
    ) {
        let mut migration = std::borrow::Cow::Borrowed(migration);
        if let Some(previous) = previous {
            let stable = crate::latency::unchanged_subscription_nodes(
                Some(&previous.effective),
                &next.effective,
            );
            let mut replaced = Vec::new();
            // A rebuilt node under the same name is not a rename. Apply
            // the same identity boundary to samples and choices.
            for (id, instance) in &previous.components {
                if let Some(new) = next.routable(&id.tag)
                    && new.id != instance.id
                    && previous
                        .routable(&id.tag)
                        .is_some_and(|r| r.id == instance.id)
                    && !stable.contains(&id.tag)
                    && !migration.contains_key(&id.tag)
                {
                    migration.to_mut().insert(id.tag.clone(), None);
                    if matches!(instance.role, Role::Outbound(_) | Role::Endpoint(_)) {
                        replaced.push(id.tag.as_str());
                    }
                }
                if let Role::AutoGroup(group) = &instance.role
                    && next.components.get(id).is_none_or(|i| i.id != instance.id)
                {
                    group.stop.cancel();
                }
            }
            let now = self.now_ms();
            if !replaced.is_empty() {
                self.insight
                    .renamed(replaced.into_iter().map(|tag| (tag, None)), now);
            }
            self.insight.replaced_outbounds(
                migration
                    .iter()
                    .filter(|(tag, now)| now.as_ref() != Some(*tag) && next.routable(tag).is_some())
                    .map(|(tag, _)| tag.as_str()),
            );
        }
        let results = self.latency.results();
        let mut installed = BTreeMap::new();
        for instance in next.components.values() {
            self.install_group(instance, previous, &results, &migration, &mut installed);
        }
        publish_snapshot();
        for (tag, previous_choice) in installed {
            let Some(instance) = next.routable(&tag) else {
                continue;
            };
            let Role::AutoGroup(group) = &instance.role else {
                continue;
            };
            let mut state = group.state.lock().unwrap();
            if let Some(previous) = previous_choice
                && !subscriptions_only
            {
                group.announce(self, &previous, &state.current, |_| {
                    GroupSwitchReason::Probe
                });
            }
            group.kick(&mut state);
        }
    }

    fn install_group(
        &self,
        instance: &Instance,
        previous: Option<&Snapshot>,
        results: &BTreeMap<String, LatencyResult>,
        migration: &crate::subscriptions::Migration,
        installed: &mut BTreeMap<Tag, Option<[Option<Tag>; 2]>>,
    ) {
        let Role::AutoGroup(group) = &instance.role else {
            return;
        };
        if group.owner.get().is_some() {
            return;
        }
        for (_, member) in &group.members {
            let mut member = member.clone();
            while let Role::Selector(selector) = &member.role {
                let Some((_, next)) = selector.current() else {
                    break;
                };
                member = next;
            }
            self.install_group(&member, previous, results, migration, installed);
        }

        let mut state = group.state.lock().unwrap();
        let mut previous_choice = None;
        let mut retained = false;
        let mut carried = BTreeMap::new();
        let origin = crate::subscriptions::origin(migration, &instance.component.tag);
        if let Some(old) = previous.and_then(|s| s.routable(origin))
            && let Role::AutoGroup(old) = &old.role
        {
            let old_state = old.state.lock().unwrap();
            if old.retains_choices(
                group.members.iter().map(|(tag, _)| tag),
                &group.settings,
                migration,
            ) {
                *state = old_state.clone();
                state.running = false;
                if state.next.is_some() && old.settings.interval != group.settings.interval {
                    state.next = Instant::now().checked_add(jitter(group.settings.interval));
                }
                if let Some(probing) = state.probing.take() {
                    state.pending.get_or_insert(probing);
                }
                retained = true;
            } else {
                state.last_used = old_state.last_used;
                state.last_failure = old_state.last_failure;
                state.last_probe_ms = old_state.last_probe_ms;
                state.pending = Some(GroupSwitchReason::Probe);
                let old_ids: BTreeMap<_, _> = old
                    .members
                    .iter()
                    .map(|(tag, member)| (tag, member.id))
                    .collect();
                let new_ids: BTreeMap<_, _> = group
                    .members
                    .iter()
                    .map(|(tag, member)| (tag, member.id))
                    .collect();
                for (old_tag, sample) in &old_state.samples {
                    let Some(new_tag) = crate::subscriptions::translated(migration, old_tag) else {
                        continue;
                    };
                    if let Some(id) = new_ids.get(new_tag)
                        && (migration.contains_key(old_tag) || old_ids.get(old_tag) == Some(id))
                    {
                        carried.insert(new_tag.clone(), *sample);
                    }
                }
                state.current = old_state.current.each_ref().map(|choice| {
                    crate::subscriptions::translated(migration, choice.as_ref()?).cloned()
                });
                previous_choice = Some(state.current.clone());
            }
        }
        if !retained {
            state.samples = group.samples_from(results);
            state.samples.extend(carried);
            state.current = group.choices(&state, true);
        }
        let _ = group.owner.set(self.weak.clone());
        installed.insert(group.tag.clone(), previous_choice);
    }

    pub(crate) fn apply_manual_group_results(&self, results: &BTreeMap<String, LatencyResult>) {
        let snapshot = self.snapshot.load_full();
        // Dependencies precede parents, so a parent can use the new selection
        // of a nested group whose members were tested by this request.
        let mut seen = BTreeSet::new();
        for instance in snapshot.components.values() {
            if let Role::AutoGroup(group) = &instance.role {
                self.update_manual_group(group, results, &mut seen);
            }
        }
    }

    fn update_manual_group(
        &self,
        group: &AutoGroup,
        results: &BTreeMap<String, LatencyResult>,
        seen: &mut BTreeSet<Tag>,
    ) {
        if !seen.insert(group.tag.clone()) {
            return;
        }
        for (_, member) in &group.members {
            let mut member = member.clone();
            while let Role::Selector(selector) = &member.role {
                let Some((_, next)) = selector.current() else {
                    break;
                };
                member = next;
            }
            if let Role::AutoGroup(child) = &member.role {
                self.update_manual_group(child, results, seen);
            }
        }
        let samples = group.samples_from(results);
        let mut state = group.state.lock().unwrap();
        if !samples.is_empty() && !group.stop.is_cancelled() {
            if group
                .members
                .iter()
                .all(|(tag, _)| samples.contains_key(tag))
            {
                state.last_probe_ms = Some(now_ms());
            }
            group.update(self, &mut state, samples, GroupSwitchReason::Probe);
        }
    }
}

impl AutoGroup {
    fn samples_from(&self, results: &BTreeMap<String, LatencyResult>) -> BTreeMap<Tag, Sample> {
        self.members
            .iter()
            .filter_map(|(tag, member)| {
                let leaf = selected_leaf(member.clone(), false);
                let direct = results.get(tag.as_str());
                let via = results.get(leaf.component.tag.as_str());
                direct
                    .into_iter()
                    .chain(via)
                    .max_by_key(|r| r.tested_at_ms)
                    .map(|result| (tag.clone(), Sample::from(result)))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Engine, EngineOptions, Registry};

    thread_local! {
        pub(super) static ELECTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[tokio::test(start_paused = true)]
    async fn early_elections_only_rescue_unhealthy_choices() {
        let dir = tempfile::tempdir().unwrap();
        let names: Vec<_> = (0..128).map(|i| format!("node{i}")).collect();
        let config = serde_json::json!({
            "nodes": names.iter().map(|name| serde_json::json!({"name":name,"type":"direct"})).collect::<Vec<_>>(),
            "groups": [{"type":"urltest","name":"auto","members":names}],
            "final":"auto"
        });
        let engine = Engine::start(
            Registry::new(),
            EngineOptions::new(dir.path().join("state"), dir.path().join("cache")),
            &config.to_string(),
        )
        .await
        .unwrap();
        let snapshot = engine.snapshot();
        let Role::AutoGroup(group) = &snapshot.routable(&Tag::new("auto").unwrap()).unwrap().role
        else {
            panic!()
        };
        let tags: Vec<_> = group.members.iter().map(|(t, _)| t.clone()).collect();
        let start = |tcp: usize, udp: usize| {
            let mut state = group.state.lock().unwrap();
            state.probing = Some(GroupSwitchReason::Probe);
            state.last_used = Some(Instant::now());
            state.current = [Some(tags[tcp].clone()), Some(tags[udp].clone())];
            state.samples.clear();
            ELECTIONS.set(0);
            Round::default()
        };
        let record = |round: &mut Round, index: usize, delay: Option<u64>| {
            group.relieve(
                &engine.inner,
                round,
                &tags[index],
                Sample {
                    delay,
                    healthy: delay.is_some(),
                    at: 1,
                },
            );
        };
        for fastest in [50, 49] {
            let mut round = start(0, 0);
            for i in 0..tags.len() {
                record(&mut round, i, Some(if i == 1 { fastest } else { 100 }));
            }
            assert_eq!(ELECTIONS.get(), 0);
            let mut state = group.state.lock().unwrap();
            group.update(
                &engine.inner,
                &mut state,
                round.samples,
                GroupSwitchReason::Probe,
            );
            assert_eq!(ELECTIONS.get(), 2);
            assert_eq!(
                state.current,
                [(); 2].map(|_| Some(tags[usize::from(fastest < 50)].clone()))
            );
        }
        let mut round = start(0, 1);
        for i in 0..tags.len() {
            record(&mut round, i, None);
        }
        let mut state = group.state.lock().unwrap();
        group.update(
            &engine.inner,
            &mut state,
            round.samples,
            GroupSwitchReason::Probe,
        );
        assert_eq!(ELECTIONS.get(), 0);
        assert_eq!(
            state.current,
            [Some(tags[0].clone()), Some(tags[1].clone())]
        );
        drop(state);

        for failed in [0, 1] {
            let mut round = start(0, 1);
            record(&mut round, failed, None);
            record(&mut round, 1 - failed, Some(100));
            assert_eq!(
                group.state.lock().unwrap().current,
                [(); 2].map(|_| Some(tags[1 - failed].clone()))
            );
            let elections = ELECTIONS.get();
            record(&mut round, 2, Some(1));
            assert_eq!(ELECTIONS.get(), elections);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn urltest_respects_tolerance_and_switches_immediately_on_failure() {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::start(
            Registry::new(),
            EngineOptions::new(dir.path().join("state"), dir.path().join("cache")),
            r#"{
                "nodes": [{"type": "direct", "name": "a"},
                  {"type": "direct", "name": "b"}],
                "groups": [{"type": "urltest", "name": "auto", "members": ["a", "b"]}],
                "final": "auto"
            }"#,
        )
        .await
        .unwrap();
        let snapshot = engine.snapshot();
        let Role::AutoGroup(group) = &snapshot.routable(&Tag::new("auto").unwrap()).unwrap().role
        else {
            panic!("expected an automatic group");
        };
        let (a, b) = (Tag::new("a").unwrap(), Tag::new("b").unwrap());
        let measured = |delay, healthy| Sample {
            delay,
            healthy,
            at: 0,
        };
        let mut samples = BTreeMap::from([
            (a.clone(), measured(Some(100), true)),
            (b.clone(), measured(Some(50), true)),
        ]);
        assert_eq!(group.choose(&samples, Some(&a)), Some(&a));
        samples.insert(b.clone(), measured(Some(49), true));
        assert_eq!(group.choose(&samples, Some(&a)), Some(&b));
        samples.insert(b.clone(), measured(Some(99), true));
        assert_eq!(group.choose(&samples, Some(&a)), Some(&a));
        samples.insert(a.clone(), measured(None, false));
        assert_eq!(group.choose(&samples, Some(&a)), Some(&b));

        // An unused group never creates a worker or registers a timer.
        assert!(!group.state.lock().unwrap().running);
        tokio::time::advance(Duration::from_secs(24 * 60 * 60)).await;
        assert!(!group.state.lock().unwrap().running);
        assert!(group.state.lock().unwrap().next.is_none());
        assert!(group.status().last_probe_ms.is_none());
    }
}
