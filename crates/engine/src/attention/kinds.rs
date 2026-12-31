//! The kinds beyond nodes and groups that stopped working, judged from the
//! events the engine publishes ([`Inner::attention_event`]), among them what
//! the judgement of the network finds, the quota information of the
//! providers and the captive portal on the direct path. Like the rest,
//! without timers: what holds by time is judged at the next feed, event or
//! query.
use super::{Causes, Change, State, raise};
use crate::{
    engine::Inner,
    insight::clearly_slower,
    link::Looked,
    snapshot::{Role, Snapshot},
};
use rivulet_config::subscriptions::UserInfo;
use rivulet_control::{
    Event, RoutingProblem, RuleSetFallback, StateProblem, StateProblemKind, StateStore,
    types::{
        AgentChange, AttentionCaptivePortal, AttentionCaptureExternal, AttentionCaptureWay,
        AttentionChangeLeft, AttentionDeviceViewing, AttentionDnsFailing, AttentionDnsSlow,
        AttentionEnd, AttentionFlowLimit, AttentionKind, AttentionLocalNetworkFailing,
        AttentionLocalNetworkSlow, AttentionManagedFailed, AttentionNodeSlow,
        AttentionRuleSetEmpty, AttentionServiceDown, AttentionStateNotSaved,
        AttentionSubscriptionExpiry, AttentionSubscriptionQuota, AttentionTailscale, CaptureChange,
        InsightCauseKind, InsightEnd, InsightEvidence, InsightFinding, InsightSlowStage,
        InsightStage, InsightState, NetworkKind, TailscaleState,
    },
};
use rivulet_core::tag::Tag;
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::{Arc, atomic::Ordering::Relaxed},
};

/// A capture changed by another program is announced when it stays so
/// this long.
pub(crate) const CAPTURE_MS: u64 = 5_000;
/// A subscription expiring this soon is announced.
pub(crate) const EXPIRING_MS: u64 = 3 * 24 * 3_600_000;
/// A subscription with this share of its traffic left or less is
/// announced.
const QUOTA_LOW: f64 = 0.1;

/// The stages a slow network shows in, the least of anything else in them
/// first.
const STAGES: [InsightStage; 3] = [
    InsightStage::Connect,
    InsightStage::NodeRtt,
    InsightStage::Answer,
];

const WAYS: [AttentionCaptureWay; 2] = [AttentionCaptureWay::SystemProxy, AttentionCaptureWay::Tun];

/// A problem that is only an event when it happens once tells why when it
/// keeps happening this long.
pub(crate) const PERSIST_MS: u64 = 5 * 60_000;
/// The flow limit keeps refusing while its events come this close: they
/// come at most every 10 seconds while flows are refused, so a minute
/// without one means flows got their slots again.
pub(crate) const FLOW_GAP_MS: u64 = 60_000;
/// State files keep failing while failures come this close: the regular
/// writers (the insight and the timeline, each 5-minute slot) fail at
/// least that often while the disk refuses; twice that forgives a slot
/// with nothing to write.
pub(crate) const STATE_GAP_MS: u64 = 10 * 60_000;

/// Occurrences of a problem no more than a gap apart.
#[derive(Clone, Copy, Debug)]
struct Run {
    first_ms: u64,
    last_ms: u64,
}

impl Run {
    /// The run with an occurrence at `now`: a new one after `gap`.
    fn extend(run: &mut Option<Run>, now: u64, gap: u64) -> Run {
        let run = match *run {
            Some(r) if r.last_ms.saturating_add(gap) >= now => {
                run.insert(Run { last_ms: now, ..r })
            }
            _ => run.insert(Run {
                first_ms: now,
                last_ms: now,
            }),
        };
        *run
    }

    fn holds(&self) -> bool {
        self.last_ms - self.first_ms >= PERSIST_MS
    }
}

/// The problems that tell why only when they keep happening.
#[derive(Debug, Default)]
pub(super) struct Persisting {
    flows: Option<Run>,
    state: Option<Run>,
    /// The files of the run of `state`, in the order they first failed.
    stores: Vec<StateStore>,
}

/// Whether `kind` holds only while this kernel runs: not kept across a
/// restart, where the flows start over, a file that still fails raises it
/// again, the capture is put back, and who looks asks again.
pub(super) fn persisting(kind: &AttentionKind) -> bool {
    matches!(
        kind,
        AttentionKind::FlowLimit(_)
            | AttentionKind::StateNotSaved(_)
            | AttentionKind::CaptureExternal(_)
            | AttentionKind::DeviceViewing(_)
            | AttentionKind::ChangeLeft(_)
    )
}

/// Ends the runs that stopped at `now`, and their items: recovered,
/// without a word.
fn end_quiet(state: &mut State, now: u64, changes: &mut Vec<Change>) {
    let quiet = |run: &mut Option<Run>, gap: u64| {
        if run.is_some_and(|r| r.last_ms.saturating_add(gap) < now) {
            *run = None;
        }
        run.is_none()
    };
    let p = &mut state.persisting;
    let ended = [
        ("flow_limit:flows", quiet(&mut p.flows, FLOW_GAP_MS)),
        ("state_not_saved:state", quiet(&mut p.state, STATE_GAP_MS)),
    ];
    if p.state.is_none() {
        p.stores.clear();
    }
    for (key, quiet) in ended {
        if quiet && let Some(item) = state.table.resolve(key, now) {
            changes.push(Change::Ended(item, AttentionEnd::Recovered));
        }
    }
}

/// The capture as another program left it.
#[derive(Debug, Default)]
pub(super) struct Capture {
    /// Per way of [`WAYS`]: changed away from Rivulet now.
    changed: [bool; 2],
    /// Per way: when to judge a change by another program.
    due: [Option<u64>; 2],
}

/// Whether the engine follows `event` for the table. The others only
/// bring what is due to judgement.
pub(crate) fn follows(event: &Event) -> bool {
    matches!(
        event,
        Event::NetworkChanged(_)
            | Event::SystemResumed(_)
            | Event::ObservationAdded(_)
            | Event::ObservationCleared(_)
            | Event::InsightFindingStarted(_)
            | Event::InsightFindingEnded(_)
            | Event::CaptureChanged(_)
            | Event::RuleSetFailed(_)
            | Event::RuleSetUpdated(_)
            | Event::TailscaleStatus(_)
            | Event::ManagedFailed(_)
            | Event::LinkViewed(_)
            | Event::LinkChanged(_)
            | Event::AgentChanges(_)
            | Event::RoutingProblem(RoutingProblem::FlowLimit { .. })
            | Event::StateProblem(StateProblem {
                problem: StateProblemKind::SaveFailed,
                ..
            })
    )
}

fn median(mut values: Vec<f64>) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    Some(if values.len().is_multiple_of(2) {
        f64::midpoint(values[mid - 1], values[mid])
    } else {
        values[mid]
    })
}

/// The evidence of `f` that shows `state`.
fn showing(f: &InsightFinding, state: InsightState) -> impl Iterator<Item = &InsightEvidence> {
    f.evidence.iter().filter(move |e| e.states.contains(&state))
}

/// The stage slower in the most aggregates of a finding, with its numbers.
struct Slowest {
    stage: InsightStage,
    median_ms: u64,
    reference_median_ms: u64,
    /// What is usual on cellular data, when clearly better.
    cellular_median_ms: Option<u64>,
}

fn slowest(f: &InsightFinding) -> Option<Slowest> {
    let slow: Vec<&InsightSlowStage> = showing(f, InsightState::Slower)
        .flat_map(|e| &e.slower)
        .collect();
    let count = |stage: InsightStage| slow.iter().filter(|s| s.stage == stage).count();
    let stage = STAGES
        .iter()
        .copied()
        .filter(|s| count(*s) > 0)
        .rev()
        .max_by_key(|s| count(*s))?;
    let of: Vec<&&InsightSlowStage> = slow.iter().filter(|s| s.stage == stage).collect();
    let compared: Vec<_> = of
        .iter()
        .filter_map(|s| Some((s.median_ms, s.cellular_median_ms?)))
        .collect();
    let now = median(compared.iter().map(|c| c.0).collect());
    let there = median(compared.iter().map(|c| c.1).collect());
    let ms = |ms: f64| ms.round() as u64;
    Some(Slowest {
        stage,
        median_ms: median(of.iter().map(|s| s.median_ms).collect()).map(ms)?,
        reference_median_ms: median(of.iter().map(|s| s.reference_median_ms).collect()).map(ms)?,
        cellular_median_ms: now
            .zip(there)
            .filter(|(now, there)| clearly_slower(*now, *there))
            .map(|(_, there)| ms(there)),
    })
}

/// The mean of `values`, each as often as it says.
fn mean(values: impl Iterator<Item = (f64, u64)>) -> Option<f64> {
    let (sum, of) = values.fold((0.0, 0), |(sum, of), (value, n)| {
        (sum + value * n as f64, of + n)
    });
    if of == 0 { None } else { Some(sum / of as f64) }
}

/// How often what `evidence` is of fails.
fn failing<'a>(evidence: impl Iterator<Item = &'a InsightEvidence>) -> Option<f64> {
    mean(evidence.map(|e| (e.failure_rate, e.flows)))
}

/// How much is lost, where that is wrong.
fn losing(f: &InsightFinding) -> Option<f64> {
    mean(showing(f, InsightState::Lossy).filter_map(|e| Some((e.loss_rate?, e.lossy))))
}

/// The names in the evidence of `f` that shows `state`, by `name`.
fn names<'a>(
    f: &'a InsightFinding,
    state: InsightState,
    name: impl Fn(&'a InsightEvidence) -> Option<&'a String>,
) -> Vec<String> {
    let names: BTreeSet<&String> = showing(f, state).filter_map(name).collect();
    names.into_iter().cloned().collect()
}

/// What the user may be told of `f`; none for what is only recorded: a site
/// that is slow, or that cannot be told apart from what is before it.
/// `wifi`: the network is Wi-Fi, where cellular data is worth comparing.
fn told(f: &InsightFinding, wifi: bool) -> Option<AttentionKind> {
    use InsightState::{FailingMore, Slower};
    let cause = f.cause.as_ref()?;
    let network = f.network.clone();
    let fails = f.states.first() == Some(&FailingMore);
    Some(match cause.kind {
        InsightCauseKind::LocalNetwork if fails => {
            AttentionKind::LocalNetworkFailing(AttentionLocalNetworkFailing {
                network,
                failure_rate: failing(showing(f, FailingMore))?,
            })
        }
        InsightCauseKind::LocalNetwork => {
            let slow = slowest(f);
            let slow = slow.as_ref();
            AttentionKind::LocalNetworkSlow(AttentionLocalNetworkSlow {
                network,
                stage: slow.map(|s| s.stage),
                median_ms: slow.map(|s| s.median_ms),
                reference_median_ms: slow.map(|s| s.reference_median_ms),
                cellular_median_ms: slow.filter(|_| wifi).and_then(|s| s.cellular_median_ms),
                loss_rate: losing(f),
            })
        }
        InsightCauseKind::Dns if fails => AttentionKind::DnsFailing(AttentionDnsFailing {
            network,
            servers: names(f, FailingMore, |e| e.key.name.as_ref()),
            failure_rate: failing(showing(f, FailingMore))?,
        }),
        InsightCauseKind::Dns => {
            let slow = slowest(f)?;
            AttentionKind::DnsSlow(AttentionDnsSlow {
                network,
                servers: names(f, Slower, |e| e.key.name.as_ref()),
                median_ms: slow.median_ms,
                reference_median_ms: slow.reference_median_ms,
            })
        }
        InsightCauseKind::Outbound => {
            let slow = slowest(f);
            let slow = slow.as_ref();
            AttentionKind::NodeSlow(Box::new(AttentionNodeSlow {
                network,
                outbound: cause.outbound.clone()?,
                group: None,
                states: f.states.clone(),
                unsure: cause.unsure,
                stage: slow.map(|s| s.stage),
                median_ms: slow.map(|s| s.median_ms),
                reference_median_ms: slow.map(|s| s.reference_median_ms),
                failure_rate: failing(showing(f, FailingMore)),
                loss_rate: losing(f),
            }))
        }
        InsightCauseKind::Service if fails && !cause.unsure => {
            AttentionKind::ServiceDown(AttentionServiceDown {
                network,
                service: cause.service.clone()?,
                site_name: None,
                outbounds: names(f, FailingMore, |e| e.key.outbound.as_ref()),
                failure_rate: failing(showing(f, FailingMore))?,
            })
        }
        InsightCauseKind::Service => return None,
    })
}

/// A finding that goes on, and what the user may be told of it.
#[derive(Debug)]
pub(super) struct Finding {
    pub about: About,
    /// A node's group is the one it is chosen in when it is told.
    kind: Option<AttentionKind>,
}

impl Finding {
    /// One of a node, for the memory test.
    pub fn longest(network: String, name: &str) -> Self {
        let kind = AttentionKind::NodeSlow(Box::new(AttentionNodeSlow {
            network,
            outbound: name.to_owned(),
            group: Some(name.to_owned()),
            states: vec![InsightState::Slower, InsightState::Lossy],
            unsure: false,
            stage: Some(InsightStage::NodeRtt),
            median_ms: Some(1),
            reference_median_ms: Some(1),
            failure_rate: None,
            loss_rate: None,
        }));
        Finding {
            about: About::behind(&kind).expect("rests on a finding"),
            kind: Some(kind),
        }
    }
}

/// What a finding is about: the network, and the part of it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct About {
    pub network: String,
    pub cause: InsightCauseKind,
    /// The outbound or the domain.
    name: Option<String>,
}

impl About {
    /// It is all that goes through the outbound `tag`.
    pub fn outbound(&self, tag: &str) -> bool {
        self.cause == InsightCauseKind::Outbound && self.name.as_deref() == Some(tag)
    }

    fn of(f: &InsightFinding) -> Option<Self> {
        let cause = f.cause.as_ref()?;
        Some(About {
            network: f.network.clone(),
            cause: cause.kind,
            name: cause.outbound.clone().or_else(|| cause.service.clone()),
        })
    }

    /// What the finding behind an item of `kind` is about; none for the
    /// kinds that rest on something else.
    pub fn behind(kind: &AttentionKind) -> Option<Self> {
        use InsightCauseKind::{Dns, LocalNetwork, Outbound, Service};
        let (network, cause, name) = match kind {
            AttentionKind::LocalNetworkSlow(l) => (&l.network, LocalNetwork, None),
            AttentionKind::LocalNetworkFailing(l) => (&l.network, LocalNetwork, None),
            AttentionKind::DnsSlow(d) => (&d.network, Dns, None),
            AttentionKind::DnsFailing(d) => (&d.network, Dns, None),
            AttentionKind::NodeSlow(n) => (&n.network, Outbound, Some(&n.outbound)),
            AttentionKind::ServiceDown(s) => (&s.network, Service, Some(&s.service)),
            _ => return None,
        };
        Some(About {
            network: network.clone(),
            cause,
            name: name.cloned(),
        })
    }
}

/// How the user chose the node `tag`, if they did: the manual group whose
/// current member it is (`Some(Some)`), or a rule naming it (`Some(None)`).
/// A node that an automatic group picks is the group's to replace: none.
pub(super) fn chosen(snapshot: &Snapshot, tag: &str) -> Option<Option<String>> {
    let mut selected = None;
    for instance in snapshot.components.values() {
        match &instance.role {
            Role::AutoGroup(g) if g.members.iter().any(|(m, _)| m.as_str() == tag) => {
                return None;
            }
            Role::Selector(s)
                if s.current()
                    .is_some_and(|(member, _)| member.as_str() == tag) =>
            {
                selected = Some(instance.component.tag.to_string());
            }
            _ => {}
        }
    }
    let node = Tag::new(tag)
        .ok()
        .and_then(|t| snapshot.routable(&t).cloned())?;
    crate::dispatch::is_node(&node).then_some(selected)
}

/// A provider that may tell of an expiry and a quota: a node subscription's,
/// or the one the whole configuration follows.
#[derive(Clone, Debug, Default)]
pub(crate) struct Provider {
    pub info: Option<UserInfo>,
    /// The nodes it gave, when the configuration follows it. Which are a
    /// subscription's, the configuration knows.
    pub followed: Option<Arc<[Tag]>>,
}

/// The provider of each subscription, and the one `managed` follows, under
/// its own name. A subscription of that name comes first.
fn providers(
    subscriptions: &crate::subscriptions::Entries,
    managed: Option<&crate::managed::Entry>,
) -> BTreeMap<String, Provider> {
    let mut all: BTreeMap<String, Provider> = subscriptions
        .iter()
        .map(|(tag, entry)| {
            let info = entry.userinfo();
            (
                tag.to_string(),
                Provider {
                    info,
                    followed: None,
                },
            )
        })
        .collect();
    if let Some(entry) = managed {
        all.entry(entry.name()).or_insert_with(|| Provider {
            info: entry.userinfo(),
            followed: Some(entry.nodes()),
        });
    }
    all
}

/// What `provider`, by the name `tag`, says at `now`: whether it expires
/// soon or expired, whether its traffic runs low or ran out.
pub(super) fn subscription_kinds(
    tag: &str,
    provider: &Provider,
    now: u64,
) -> [Option<AttentionKind>; 2] {
    let Some(info) = provider.info else {
        return [None, None];
    };
    let managed = provider.followed.is_some();
    let expiry = info.expire.filter(|&s| s > 0).and_then(|s| {
        let data = AttentionSubscriptionExpiry {
            subscription: tag.to_owned(),
            expire_ms: s.saturating_mul(1_000),
            managed,
        };
        if data.expire_ms <= now {
            Some(AttentionKind::SubscriptionExpired(data))
        } else if data.expire_ms - now <= EXPIRING_MS {
            Some(AttentionKind::SubscriptionExpiring(data))
        } else {
            None
        }
    });
    let quota = info.total.filter(|&t| t > 0).and_then(|total| {
        let used = info
            .upload
            .unwrap_or(0)
            .saturating_add(info.download.unwrap_or(0));
        let data = AttentionSubscriptionQuota {
            subscription: tag.to_owned(),
            used_bytes: used,
            total_bytes: total,
            managed,
        };
        if used >= total {
            Some(AttentionKind::SubscriptionUsedUp(data))
        } else if (total - used) as f64 <= QUOTA_LOW * total as f64 {
            Some(AttentionKind::SubscriptionQuotaLow(data))
        } else {
            None
        }
    });
    [expiry, quota]
}

/// Whether `kind` says its subscription no longer serves.
fn dead(kind: &AttentionKind) -> bool {
    matches!(
        kind,
        AttentionKind::SubscriptionExpired(_) | AttentionKind::SubscriptionUsedUp(_)
    )
}

/// Of two kinds about one object, `want` holds (or neither): raises it and
/// ends the other, superseded when `want` takes its place, `none` when
/// neither holds.
fn either(
    state: &mut State,
    names: [&str; 2],
    object: &str,
    want: Option<AttentionKind>,
    none: AttentionEnd,
    now: u64,
    changes: &mut Vec<Change>,
) {
    for name in names {
        if want.as_ref().is_some_and(|k| k.name() == name) {
            continue;
        }
        if let Some(item) = state.table.resolve(&format!("{name}:{object}"), now) {
            let end = if want.is_some() {
                AttentionEnd::Superseded
            } else {
                none
            };
            changes.push(Change::Ended(item, end));
        }
    }
    if let Some(kind) = want {
        raise(state, kind, 0, now, changes);
    }
}

const EXPIRY: [&str; 2] = ["subscription_expiring", "subscription_expired"];
const QUOTA: [&str; 2] = ["subscription_quota_low", "subscription_used_up"];
const TAILSCALE: [&str; 2] = ["tailscale_needs_login", "tailscale_needs_approval"];

/// Providers expired or used up, by name.
pub(super) type Dead = BTreeMap<String, Provider>;

/// The providers expired or used up at `now`, which rule their nodes out.
pub(super) fn dead_providers(state: &State, now: u64) -> Dead {
    let mut all = state.providers.clone();
    all.retain(|tag, provider| {
        let kinds = subscription_kinds(tag, provider, now);
        kinds.iter().flatten().any(dead)
    });
    all
}

/// The nodes that come from the providers `dead`.
fn dead_nodes<'a>(snapshot: &'a Snapshot, dead: &'a Dead) -> HashSet<&'a str> {
    let subscriptions = snapshot.effective.subscription_nodes();
    let mut nodes = HashSet::new();
    for (name, provider) in dead {
        if let Some(given) = &provider.followed {
            nodes.extend(given.iter().map(Tag::as_str));
        } else if let Some(given) = Tag::new(name).ok().and_then(|s| subscriptions.get(&s)) {
            nodes.extend(given.iter().map(|(n, _)| n.as_str()));
        }
    }
    nodes
}

/// Whether node or group `tag` is ruled out by the providers `dead`: the
/// node comes from one, or every member of the automatic group does.
pub(super) fn ruled_out(snapshot: &Snapshot, dead: &Dead, tag: &str, group: bool) -> bool {
    if dead.is_empty() {
        return false;
    }
    let nodes = dead_nodes(snapshot, dead);
    if !group {
        return nodes.contains(tag);
    }
    let Some(instance) = Tag::new(tag)
        .ok()
        .and_then(|t| snapshot.routable(&t).cloned())
    else {
        return false;
    };
    let Role::AutoGroup(g) = &instance.role else {
        return false;
    };
    !g.members.is_empty() && g.members.iter().all(|(m, _)| nodes.contains(m.as_str()))
}

impl Inner {
    /// Follows `event` for the kinds it starts or ends.
    pub(super) fn attention_kinds(
        &self,
        state: &mut State,
        snapshot: &Snapshot,
        event: &Event,
        now: u64,
        changes: &mut Vec<Change>,
    ) {
        match event {
            // The sweep that follows raises and ends their items.
            Event::InsightFindingStarted(f) => {
                if let Some(about) = About::of(f) {
                    let wifi = self.networks.names.kind(&f.network) == Some(NetworkKind::Wifi);
                    state.findings.retain(|f| f.about != about);
                    state.findings.push(Finding {
                        about,
                        kind: told(f, wifi),
                    });
                }
            }
            Event::InsightFindingEnded(f) => {
                let about = About::of(f);
                state.findings.retain(|f| Some(&f.about) != about.as_ref());
                if let Some(end) = f.window_end_ms {
                    let of = |kind: &AttentionKind| about.is_some() && About::behind(kind) == about;
                    state.table.last_seen(of, end - 1);
                }
            }
            Event::CaptureChanged(change) => self.attention_capture(state, change, now, changes),
            Event::RuleSetFailed(f) => {
                if f.fallback == RuleSetFallback::Empty {
                    let kind = AttentionKind::RuleSetEmpty(AttentionRuleSetEmpty {
                        rule_set: f.tag.clone(),
                        category: f.category,
                        details: f.details.clone(),
                    });
                    raise(state, kind, 0, now, changes);
                } else if let Some(item) = state
                    .table
                    .resolve(&format!("rule_set_empty:{}", f.tag), now)
                {
                    changes.push(Change::Ended(item, AttentionEnd::Recovered));
                }
            }
            Event::RuleSetUpdated(tag) => {
                if let Some(item) = state.table.resolve(&format!("rule_set_empty:{tag}"), now) {
                    changes.push(Change::Ended(item, AttentionEnd::Recovered));
                }
            }
            Event::TailscaleStatus(status) => {
                let data = |login_url| AttentionTailscale {
                    endpoint: status.tag.clone(),
                    login_url,
                };
                let want = match status.state {
                    TailscaleState::Starting => return,
                    TailscaleState::Running => None,
                    // One never logged in is still being set up, or was only looked at.
                    TailscaleState::NeedsLogin if !status.login_lapsed => None,
                    TailscaleState::NeedsLogin => Some(AttentionKind::TailscaleNeedsLogin(data(
                        status.login_url.clone(),
                    ))),
                    TailscaleState::NeedsApproval => {
                        Some(AttentionKind::TailscaleNeedsApproval(data(None)))
                    }
                };
                either(
                    state,
                    TAILSCALE,
                    &status.tag,
                    want,
                    AttentionEnd::Recovered,
                    now,
                    changes,
                );
            }
            Event::RoutingProblem(RoutingProblem::FlowLimit { limit }) => {
                end_quiet(state, now, changes);
                let run = Run::extend(&mut state.persisting.flows, now, FLOW_GAP_MS);
                if run.holds() {
                    let kind = AttentionKind::FlowLimit(AttentionFlowLimit { limit: *limit });
                    raise(state, kind, 0, now, changes);
                }
            }
            Event::StateProblem(p) if p.problem == StateProblemKind::SaveFailed => {
                end_quiet(state, now, changes);
                let persisting = &mut state.persisting;
                let run = Run::extend(&mut persisting.state, now, STATE_GAP_MS);
                if !persisting.stores.contains(&p.store) {
                    persisting.stores.push(p.store);
                }
                if run.holds() {
                    let kind = AttentionKind::StateNotSaved(AttentionStateNotSaved {
                        stores: persisting.stores.clone(),
                    });
                    raise(state, kind, 0, now, changes);
                }
            }
            Event::ManagedFailed(f) => {
                if let Some(source) = snapshot.config.managed() {
                    let kind = AttentionKind::ManagedFailed(AttentionManagedFailed {
                        host: source.download.parsed.host.clone(),
                        category: f.category,
                        details: f.details.clone(),
                    });
                    raise(state, kind, 0, now, changes);
                }
            }
            Event::LinkViewed(viewed) => {
                let kind = AttentionKind::DeviceViewing(AttentionDeviceViewing {
                    device: viewed.device.clone(),
                    name: viewed.name.clone(),
                    viewer: viewed.viewer.clone(),
                    looked_ms: None,
                });
                raise(state, kind, 0, now, changes);
            }
            Event::AgentChanges(list) => self.attention_left(state, list, now, changes),
            _ => {}
        }
    }

    /// Raises the changes of paired devices that stay though they were to be
    /// taken back, the latest of each device, and ends those that are gone.
    fn attention_left(
        &self,
        state: &mut State,
        list: &[AgentChange],
        now: u64,
        changes: &mut Vec<Change>,
    ) {
        let mut left: BTreeMap<&str, &AgentChange> = BTreeMap::new();
        for change in list.iter().filter(|change| change.left) {
            if let Some(device) = &change.from_device {
                left.entry(device).or_insert(change);
            }
        }
        let gone = state
            .table
            .items()
            .iter()
            .filter_map(|item| match &item.kind {
                AttentionKind::ChangeLeft(c) if !left.contains_key(&*c.device) => {
                    Some(item.kind.key())
                }
                _ => None,
            });
        for key in gone.collect::<Vec<_>>() {
            if let Some(item) = state.table.resolve(&key, now) {
                changes.push(Change::Ended(item, AttentionEnd::NotInUse));
            }
        }
        for (device, change) in left {
            let rules = change.sections.iter().chain(&change.temporary);
            let rules = rules.filter(|s| s.section == rivulet_config::Section::Rules);
            let kind = AttentionKind::ChangeLeft(AttentionChangeLeft {
                device: device.to_owned(),
                name: change.actor.clone().unwrap_or_default(),
                change: change.id,
                rules: Some(rules.map(|s| s.changed).sum::<u32>() + change.removed_overlays)
                    .filter(|n| *n > 0),
                groups: change.selections.iter().map(|s| s.group.clone()).collect(),
                profile: change.profile.clone(),
            });
            raise(state, kind, 0, now, changes);
        }
    }

    /// Follows whether the devices of the items look at this one: says so
    /// when one stopped, and ends its item some time after.
    fn attention_viewers(&self, state: &mut State, now: u64, changes: &mut Vec<Change>) {
        let viewing = state.table.items().iter().filter_map(|i| match &i.kind {
            AttentionKind::DeviceViewing(v) => Some(v.clone()),
            _ => None,
        });
        let viewing: Vec<_> = viewing.collect();
        state.viewers_due = None;
        for mut v in viewing {
            let (looked, due) = self.link.looked(&v.device, now);
            v.looked_ms = match looked {
                Looked::Now => None,
                Looked::Lately(last) => Some(last),
                Looked::Over(last) => last.or(v.looked_ms).or(Some(now)),
            };
            let last_ms = v.looked_ms.unwrap_or(now);
            let kind = AttentionKind::DeviceViewing(v);
            let key = kind.key();
            raise(state, kind, 0, now, changes);
            state
                .table
                .last_seen(|kind| super::table::is(kind, &key), last_ms);
            let Looked::Over(last) = looked else {
                state.viewers_due = state.viewers_due.into_iter().chain([due]).min();
                continue;
            };
            // It was over when it was due, whenever that is noticed; at once
            // when it may not look any more.
            let over_ms = last.map_or(now, |_| due);
            if let Some(item) = state.table.resolve(&key, over_ms) {
                changes.push(Change::Ended(item, AttentionEnd::NotInUse));
            }
        }
    }

    /// Raises the items of the findings that go on, where no cause ahead of
    /// them holds: a portal, then the local network, before nodes and sites;
    /// of a node that stopped working, that.
    pub(super) fn attention_findings(
        &self,
        state: &mut State,
        snapshot: &Snapshot,
        causes: &Causes,
        now: u64,
        changes: &mut Vec<Change>,
    ) {
        if state.findings.is_empty() || causes.portal {
            return;
        }
        let kinds: Vec<AttentionKind> = state
            .findings
            .iter()
            .filter(|f| !causes.local || f.about.cause == InsightCauseKind::LocalNetwork)
            .filter_map(|f| {
                let mut kind = f.kind.clone()?;
                if let AttentionKind::NodeSlow(n) = &mut kind {
                    n.group = chosen(snapshot, &n.outbound)?;
                    if stopped(state, &n.outbound)
                        || ruled_out(snapshot, &causes.dead, &n.outbound, false)
                    {
                        return None;
                    }
                }
                Some(kind)
            })
            .collect();
        for kind in kinds {
            raise(state, kind, 0, now, changes);
        }
    }

    /// The capture changed: what another program changed is judged after
    /// [`CAPTURE_MS`]; what is back ends its item.
    fn attention_capture(
        &self,
        state: &mut State,
        change: &CaptureChange,
        now: u64,
        changes: &mut Vec<Change>,
    ) {
        let s = &change.status;
        let followed = !s.platform_controlled && !s.standby;
        let wanted = [s.desired.system_proxy, s.desired.tun];
        let actual = [s.actual.system_proxy, s.actual.tun];
        // Offline there is no system proxy to have.
        let offline = s
            .system_proxy
            .as_ref()
            .is_some_and(|proxy| proxy.services.is_empty());
        for (i, way) in WAYS.into_iter().enumerate() {
            let missing = wanted[i] && actual[i] == Some(false);
            let changed = followed && missing && !(i == 0 && offline);
            state.capture.changed[i] = changed;
            let kind = AttentionKind::CaptureExternal(AttentionCaptureExternal { which: way });
            if changed {
                if change.external
                    && state.capture.due[i].is_none()
                    && !state.table.items().iter().any(|i| i.kind == kind)
                {
                    state.capture.due[i] = Some(now + CAPTURE_MS);
                }
            } else {
                state.capture.due[i] = None;
                if let Some(item) = state.table.resolve(&kind.key(), now) {
                    let end = if followed && wanted[i] {
                        AttentionEnd::Recovered
                    } else {
                        AttentionEnd::NotInUse
                    };
                    changes.push(Change::Ended(item, end));
                }
            }
        }
    }

    /// Judges what holds by time or by state read now: the captive
    /// portal, the subscriptions' thresholds, the capture changes due.
    pub(super) fn attention_judge(&self, state: &mut State, now: u64, changes: &mut Vec<Change>) {
        end_quiet(state, now, changes);
        self.attention_viewers(state, now, changes);
        match self.env.network.direct_path().captive_page() {
            Some(portal) => raise(
                state,
                AttentionKind::CaptivePortal(AttentionCaptivePortal { portal }),
                0,
                now,
                changes,
            ),
            None => {
                if let Some(item) = state.table.resolve("captive_portal:direct", now) {
                    changes.push(Change::Ended(item, AttentionEnd::Recovered));
                }
            }
        }
        for (tag, provider) in state.providers.clone() {
            let [expiry, quota] = subscription_kinds(&tag, &provider, now);
            for (names, want) in [(EXPIRY, expiry), (QUOTA, quota)] {
                either(
                    state,
                    names,
                    &tag,
                    want,
                    AttentionEnd::Recovered,
                    now,
                    changes,
                );
            }
        }
        if state.capture.due.iter().flatten().any(|&due| due <= now) {
            for (i, way) in WAYS.into_iter().enumerate() {
                if state.capture.due[i].is_some_and(|due| due <= now) {
                    state.capture.due[i] = None;
                    if state.capture.changed[i] {
                        raise(
                            state,
                            AttentionKind::CaptureExternal(AttentionCaptureExternal { which: way }),
                            0,
                            now,
                            changes,
                        );
                    }
                }
            }
        }
        let due = state.capture.due.iter().flatten();
        let due = due.chain(&state.viewers_due).min().copied();
        self.attention().due_ms.store(due.unwrap_or(0), Relaxed);
    }

    /// The providers as they are now (startup, a reload, an update): their
    /// quota information, judged at once. Items of providers removed end as
    /// replaced, of ones without information as without anything to tell.
    pub(crate) fn attention_providers(&self, providers: BTreeMap<String, Provider>) {
        let attention = self.attention();
        let now = attention.now();
        let snapshot = self.snapshot.load();
        let mut state = attention.lock();
        let mut changes = Vec::new();
        let gone: Vec<(String, AttentionEnd)> = state
            .table
            .items()
            .iter()
            .filter_map(|i| {
                let subscription = match &i.kind {
                    AttentionKind::SubscriptionExpiring(s)
                    | AttentionKind::SubscriptionExpired(s) => &s.subscription,
                    AttentionKind::SubscriptionQuotaLow(q)
                    | AttentionKind::SubscriptionUsedUp(q) => &q.subscription,
                    _ => return None,
                };
                let end = match providers.get(subscription) {
                    None => AttentionEnd::Replaced,
                    Some(Provider { info: None, .. }) => AttentionEnd::NoSamples,
                    Some(_) => return None,
                };
                Some((i.key(), end))
            })
            .collect();
        for (key, end) in gone {
            if let Some(item) = state.table.resolve(&key, now) {
                changes.push(Change::Ended(item, end));
            }
        }
        state.providers = providers;
        changes.extend(self.attention_sweep(&mut state, &snapshot, now, None));
        self.attention_settle(state, changes);
    }

    /// Tells the attention table of the providers as they are in `ctl`.
    pub(crate) fn announce_providers(&self, ctl: &crate::apply::ControlState) {
        self.attention_providers(providers(
            &ctl.subscriptions,
            ctl.layers.file.managed.as_ref(),
        ));
    }

    /// The managed configuration updated: its failure is over.
    pub(crate) fn attention_managed_updated(&self) {
        let attention = self.attention();
        if !attention.watching.load(Relaxed) {
            return;
        }
        let now = attention.now();
        let mut state = attention.lock();
        let keys: Vec<String> = state
            .table
            .items()
            .iter()
            .filter(|i| matches!(i.kind, AttentionKind::ManagedFailed(_)))
            .map(super::Item::key)
            .collect();
        let changes = keys
            .into_iter()
            .filter_map(|key| state.table.resolve(&key, now))
            .map(|item| Change::Ended(item, AttentionEnd::Recovered))
            .collect();
        self.attention_settle(state, changes);
    }
}

/// Whether node `tag` stopped working.
fn stopped(state: &State, tag: &str) -> bool {
    let mut items = state.table.items().iter();
    items.any(|i| matches!(&i.kind, AttentionKind::NodeDown(n) if n.outbound == tag))
}

/// Why an item that rests on a finding no longer holds: the finding ended, or
/// something ahead of it holds. `event` is the one just followed.
pub(super) fn finding_end(
    state: &State,
    snapshot: &Snapshot,
    causes: &Causes,
    kind: &AttentionKind,
    event: Option<&Event>,
) -> Option<AttentionEnd> {
    let about = About::behind(kind)?;
    let ahead = causes.portal
        || causes.local && about.cause != InsightCauseKind::LocalNetwork
        || matches!(kind, AttentionKind::NodeSlow(n)
            if stopped(state, &n.outbound) || ruled_out(snapshot, &causes.dead, &n.outbound, false));
    if !ahead && state.findings.iter().any(|f| f.about == about) {
        return None;
    }
    if ahead {
        return Some(AttentionEnd::Superseded);
    }
    let ended = match event {
        Some(Event::InsightFindingEnded(f)) if About::of(f) == Some(about) => f.ended,
        _ => None,
    };
    Some(match ended {
        Some(InsightEnd::Recovered) => AttentionEnd::Recovered,
        Some(InsightEnd::Superseded) => AttentionEnd::Superseded,
        Some(InsightEnd::NoSamples) | None => AttentionEnd::NoSamples,
    })
}

/// Why an item of the kinds besides nodes and groups no longer holds,
/// by what the snapshot says: what it is about was removed, or got content.
pub(super) fn removed(item: &AttentionKind, snapshot: &Snapshot) -> Option<AttentionEnd> {
    match item {
        AttentionKind::RuleSetEmpty(r) => {
            let tag = Tag::new(&r.rule_set).ok();
            if tag
                .as_ref()
                .is_none_or(|t| !snapshot.config.route().rule_sets.contains_key(t))
            {
                Some(AttentionEnd::Replaced)
            } else if tag
                .and_then(|t| snapshot.rule_set_entries.get(&t).map(|e| e.rules))
                .is_some_and(|rules| rules > 0)
            {
                Some(AttentionEnd::Recovered)
            } else {
                None
            }
        }
        AttentionKind::TailscaleNeedsLogin(t) | AttentionKind::TailscaleNeedsApproval(t) => {
            let endpoint = Tag::new(&t.endpoint)
                .ok()
                .and_then(|tag| snapshot.routable(&tag).cloned());
            endpoint
                .is_none_or(|i| !matches!(i.role, Role::Endpoint(_)))
                .then_some(AttentionEnd::Replaced)
        }
        AttentionKind::ManagedFailed(m) => snapshot
            .config
            .managed()
            .is_none_or(|s| s.download.parsed.host != m.host)
            .then_some(AttentionEnd::Replaced),
        // The user chose another node, or an automatic group now picks it.
        AttentionKind::NodeSlow(n) => match chosen(snapshot, &n.outbound) {
            None if Tag::new(&n.outbound)
                .ok()
                .and_then(|t| snapshot.routable(&t).cloned())
                .is_none() =>
            {
                Some(AttentionEnd::Replaced)
            }
            Some(group) if group == n.group => None,
            _ => Some(AttentionEnd::NotInUse),
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests;
