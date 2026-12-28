//! Where the problems of [`crate::insight::problems`] come from: the
//! conclusions that hold, the aggregates the judgements track and the
//! groups' changes of member, together with what a problem's numbers need
//! of the engine.
use crate::{
    engine::Inner,
    insight::{
        nodes::Context,
        problems::{Fact, Note, Seen, facts_of, sentence, site_object},
    },
};
use rivulet_control::{
    Event,
    types::{
        Conclusion, ConclusionEnd, ConclusionKind, ConclusionObject, ConclusionObjectKind,
        GroupSwitchReason, InsightCauseKind, InsightCondition, InsightEnd, InsightFinding,
        InsightProblemKind, InsightState, InsightSwitch,
    },
};
use rivulet_core::component::ComponentKind;
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    io,
};

/// Outbounds that reach their node over QUIC, whatever their settings: with
/// QUIC blocked on the network, none of them works.
const OVER_QUIC: [&str; 2] = ["hysteria2", "tuic"];

/// The kind of problem a conclusion is; none for what is no trouble with
/// the network, such as an expiring subscription, and for what is only
/// recorded, which is read from its source.
fn problem_kind(kind: ConclusionKind) -> Option<InsightProblemKind> {
    use ConclusionKind as C;
    use InsightProblemKind as P;
    Some(match kind {
        C::Ipv6Unreachable => P::Ipv6Unreachable,
        C::QuicUnreachable => P::QuicUnreachable,
        C::MtuBlackhole => P::MtuBlackhole,
        C::CaptivePortal => P::CaptivePortal,
        C::SuspectDns => P::SuspectDns,
        C::CaptureExternal => P::CaptureExternal,
        C::NodeDown | C::GroupDown | C::LocalNetworkFailing | C::ServiceDown => P::Failing,
        C::LocalNetworkSlow | C::NodeSlow => P::Slow,
        C::DnsSlow => P::DnsSlow,
        C::DnsFailing => P::DnsFailing,
        C::Slower
        | C::FailingMore
        | C::SubscriptionExpiring
        | C::SubscriptionExpired
        | C::SubscriptionQuotaLow
        | C::SubscriptionUsedUp
        | C::RuleSetEmpty
        | C::TailscaleNeedsLogin
        | C::TailscaleNeedsApproval
        | C::ManagedFailed
        | C::FlowLimit
        | C::StateNotSaved
        | C::DeviceViewing
        | C::ChangeLeft => return None,
    })
}

/// Told on the word of the judgements: `kind` says how much to tell, they say
/// whether it holds, what is wrong, where, and until when.
fn inferred(kind: ConclusionKind) -> bool {
    use ConclusionKind as C;
    matches!(
        kind,
        C::LocalNetworkSlow
            | C::LocalNetworkFailing
            | C::NodeSlow
            | C::ServiceDown
            | C::DnsSlow
            | C::DnsFailing
    )
}

/// The fact a conclusion states on `network` at `now`.
fn fact(c: Conclusion, network: Option<&str>, now: u64) -> Option<Fact> {
    let kind = problem_kind(c.kind)?;
    let object = site_object(c.object);
    let condition = match kind {
        InsightProblemKind::Failing => InsightCondition::Failing,
        InsightProblemKind::Slow => InsightCondition::Slow,
        _ => InsightCondition::Fine,
    };
    Some(Fact {
        kind,
        text: sentence(kind, object.kind, None),
        network: match object.kind {
            ConclusionObjectKind::Network => Some(object.name.clone()),
            ConclusionObjectKind::Device => None,
            _ => network.map(str::to_owned),
        },
        since_ms: c.since_ms,
        last_ms: match c.kind {
            // Until the last attempt that failed.
            ConclusionKind::NodeDown | ConclusionKind::GroupDown => c.evidence.last_ms,
            _ => now,
        },
        level: c.level,
        action: c.action,
        slow_in: None,
        sites: if object.kind == ConclusionObjectKind::Site {
            BTreeMap::from([(object.name.clone(), condition)])
        } else {
            BTreeMap::new()
        },
        outbounds: if object.kind == ConclusionObjectKind::Node {
            BTreeSet::from([object.name.clone()])
        } else {
            BTreeSet::new()
        },
        remembered: c.remembered,
        object,
    })
}

/// What a finding is as a problem.
fn problem_of(f: &InsightFinding) -> Option<(InsightProblemKind, ConclusionObject)> {
    let cause = f.cause.as_ref()?;
    let fails = f.states.first() == Some(&InsightState::FailingMore);
    let kind = match (cause.kind, fails) {
        (InsightCauseKind::Dns, true) => InsightProblemKind::DnsFailing,
        (InsightCauseKind::Dns, false) => InsightProblemKind::DnsSlow,
        (_, true) => InsightProblemKind::Failing,
        (_, false) => InsightProblemKind::Slow,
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
        name: name?.clone(),
    };
    Some((kind, object))
}

impl Inner {
    /// Passes on what `event` means for the problems, and has them settled
    /// soon.
    pub(crate) fn problems_event(&self, event: &Event) {
        let now = self.now_ms();
        match event {
            Event::ConclusionStarted(_) | Event::ConclusionUpdated(_) => self.insight.note(None),
            Event::ConclusionEnded(e) => {
                let c = &e.conclusion;
                self.insight
                    .note(problem_kind(c.kind).map(|kind| Note::Ended {
                        kind,
                        object: c.object.clone(),
                        end: e.ended,
                        // Not before it began, which was when it was told of:
                        // the judgements know.
                        last_ms: (!inferred(c.kind)).then_some(e.ended_ms),
                        at_ms: now,
                    }));
            }
            Event::InsightFindingEnded(f) => self.problems_passed(f, now),
            Event::NetworkChanged(change) => self.insight.note(Some(Note::Network(
                change.network.as_ref().map(|n| n.id.clone()),
                now,
            ))),
            Event::GroupSwitched(e) => {
                if let (GroupSwitchReason::Failure, Some(from), Some(to)) =
                    (e.reason, &e.previous, &e.member)
                {
                    let switch = InsightSwitch {
                        group: e.group.clone(),
                        from: from.clone(),
                        to: to.clone(),
                        reason: e.details.as_ref().map(|d| d.code.as_str().to_owned()),
                        failures: None,
                    };
                    self.insight.note(Some(Note::Switched(switch, now)));
                }
            }
            _ => {}
        }
    }

    /// The trouble `f` is over as is known `now`, told or not.
    pub(crate) fn problems_passed(&self, f: &InsightFinding, now: u64) {
        let end = match f.ended {
            Some(InsightEnd::Recovered) => ConclusionEnd::Recovered,
            Some(InsightEnd::Superseded) => ConclusionEnd::Superseded,
            Some(InsightEnd::NoSamples) | None => ConclusionEnd::NoSamples,
        };
        let note = problem_of(f).map(|(kind, object)| Note::Ended {
            kind,
            object,
            end,
            last_ms: Some(f.window_end_ms.map_or(now, |end| end - 1)),
            at_ms: now,
        });
        self.insight.note(note);
    }

    /// Calls `with` with what holds now, after settling the problems with
    /// it; nothing while the network is not known yet, which would end all
    /// of its problems. Reads files.
    pub(crate) fn with_problems<T>(
        &self,
        with: impl FnOnce(&Seen<'_>, u64) -> T,
    ) -> (T, io::Result<()>) {
        let now = self.now_ms();
        let network = self.flows.network();
        let network = network.as_deref();
        let mut facts = facts_of(self.insight.tracked());
        for conclusion in self.conclusions_list(false, None) {
            let inferred = inferred(conclusion.kind);
            let Some(mut fact) = fact(conclusion, network, now) else {
                continue;
            };
            if inferred {
                let Some(judged) = facts.iter().find(|f| f.same(&fact)) else {
                    continue;
                };
                fact.kind = judged.kind;
                fact.text.clone_from(&judged.text);
                // That it is told of is no sight of it.
                fact.last_ms = judged.last_ms;
            }
            facts.push(fact);
        }
        let ctx = self.node_context();
        let seen = Seen {
            network,
            facts,
            ctx: &ctx,
            router: self.router.reading(network),
            minute: &|at| self.ledger.minute(at, now),
        };
        let resolving = self.current_network().1;
        let settled = if resolving {
            Ok(())
        } else {
            self.insight.settle(&seen, now)
        };
        (with(&seen, now), settled)
    }

    /// Settles the problems and reports what could not be saved.
    pub(crate) fn settle_problems(&self) {
        let ((), settled) = self.with_problems(|_, _| ());
        self.problems_saved(settled);
    }

    pub(crate) fn problems_saved(&self, settled: io::Result<()>) {
        if let Err(e) = settled {
            self.save_failed(rivulet_control::StateStore::Insight, e);
        }
    }

    /// What the node and network queries know besides the insight layers:
    /// subscriptions, groups and kinds of outbounds from the running
    /// configuration, and the networks' kinds and conclusions.
    pub(crate) fn node_context(&self) -> Context {
        use crate::snapshot::Role;
        let snapshot = self.snapshot.load_full();
        let effective = &snapshot.effective;
        let mut ctx = Context {
            subscription: effective
                .subscription_nodes()
                .iter()
                .flat_map(|(source, nodes)| {
                    nodes
                        .iter()
                        .map(move |(tag, _)| (tag.to_string(), source.to_string()))
                })
                .collect(),
            original: effective
                .original_names()
                .iter()
                .map(|(tag, name)| (tag.to_string(), name.clone()))
                .collect(),
            current: self.flows.network(),
            kinds: self
                .network_list()
                .into_iter()
                .map(|n| (n.id, n.kind))
                .collect(),
            conclusions: self.conclusions.kinds(),
            ..Default::default()
        };
        for (id, instance) in &snapshot.components {
            if id.kind != ComponentKind::Outbound {
                continue;
            }
            let tag = id.tag.to_string();
            let members = match &instance.role {
                Role::Selector(s) => &s.members,
                Role::AutoGroup(g) => &g.members,
                _ => {
                    ctx.udp
                        .insert(tag.clone(), crate::auto_group::supports_udp(instance));
                    match instance.protocol.as_str() {
                        "direct" => ctx.direct.insert(tag),
                        crate::registry::BLOCK_TYPE => ctx.not_nodes.insert(tag),
                        p if OVER_QUIC.contains(&p) => ctx.over_quic.insert(tag),
                        _ => false,
                    };
                    continue;
                }
            };
            ctx.groups
                .push(members.iter().map(|(t, _)| t.to_string()).collect());
            let mut seen = HashSet::new();
            let leaves = members.iter().filter_map(|(_, member)| {
                let leaf = crate::auto_group::selected_leaf(member.clone(), false);
                let leaf = leaf.component.tag.to_string();
                seen.insert(leaf.clone()).then_some(leaf)
            });
            ctx.members.insert(tag, leaves.collect());
        }
        ctx
    }

    /// The router of the current network, for `insight.overview`; `usual`
    /// are its earlier times.
    pub(crate) fn router_wire(
        &self,
        usual: &crate::insight::hist::Hist,
    ) -> rivulet_control::types::InsightRouter {
        let reading = self.router.reading(self.flows.network().as_deref());
        let mut now = crate::insight::hist::Hist::default();
        for (_, ms) in &reading.answers {
            now.add_ms(*ms, 1);
        }
        rivulet_control::types::InsightRouter {
            state: reading.state,
            latest_ms: reading.answers.last().map(|(_, ms)| *ms),
            at_ms: reading.answers.last().map(|(at, _)| *at),
            time: crate::insight::usage::measure(
                &now,
                crate::insight::problems::ROUTER_ENOUGH,
                reading.answers.first().map_or(0, |(at, _)| *at),
                Some(usual),
            ),
        }
    }
}
