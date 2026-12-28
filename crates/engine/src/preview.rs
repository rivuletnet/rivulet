//! `route.preview` (the kept flows routed again by candidate rules,
//! offline) and `rule_set.match` (which loaded rule-set entries a name or
//! address matches).
use crate::{
    dispatch::resolve_chain,
    engine::{EngineError, Inner},
    snapshot::Snapshot,
};
use rivulet_config::rules::{Action, RejectMethod, RuleSetSource};
use rivulet_control::{
    RejectMethod as WireReject,
    types::{
        DomainSource as NameSource, Flow, FlowFilter, FlowScope, Network, PlanRequest, RouteChange,
        RouteOutcome, RoutePreview, RuleSetHit, RuleSetMatch, RuleSetUnavailable,
    },
};
use rivulet_core::addr::{DomainName, Target};
use rivulet_core::reason::Reason;
use rivulet_core::tag::Tag;
use rivulet_route::{Answer, DomainFact, DomainSource, Facts, Need, Resolution, Step, Table};
use std::{collections::BTreeSet, path::Path};

/// The rule a table chooses for `facts` without resolving or sniffing: a
/// rule that needs a resolution the facts lack sees no addresses, one that
/// needs the first data of the flow sees no name.
pub(crate) fn offline(table: &Table, facts: &Facts) -> RouteOutcome {
    let mut eval = table.evaluate(facts, false);
    let mut unresolved = false;
    let decision = loop {
        let answer = match eval.step() {
            Step::Done(d) => break Some(d),
            Step::Need(Need::Resolve) => {
                unresolved = true;
                Answer::Resolved {
                    result: Resolution::NoRecords,
                    server: None,
                    elapsed_ms: 0,
                }
            }
            Step::Need(Need::Protocol | Need::Process) => {
                unreachable!("preview does not gather observations")
            }
            Step::Need(Need::Domain) => Answer::Domain {
                name: None,
                source: DomainSource::Sniff,
                elapsed_ms: 0,
            },
        };
        if eval.supply(answer).is_err() {
            break None;
        }
    };
    let (rule, inferred, action) = match decision {
        Some(d) => (d.rule, d.inferred.map(|key| key.into_owned()), d.action),
        None => (None, None, None),
    };
    route_outcome(table, rule, inferred, action, unresolved)
}

pub(crate) fn route_outcome(
    table: &Table,
    rule: Option<usize>,
    inferred: Option<String>,
    action: Option<Action>,
    unresolved: bool,
) -> RouteOutcome {
    let (outbound, reject) = match action {
        Some(Action::Route(tag)) => (Some(tag.to_string()), None),
        Some(Action::Reject(RejectMethod::Drop)) => (None, Some(WireReject::Drop)),
        Some(Action::Reject(_)) => (None, Some(WireReject::Default)),
        _ => (None, None),
    };
    RouteOutcome {
        inferred,
        rule: rule.map(|r| r as u64),
        name: rule.and_then(|r| table.rule_name(r).map(str::to_owned)),
        outbound,
        reject,
        unresolved,
    }
}

/// The facts a preview routes a flow with: those routing had, and a name
/// read from the flow's first data, which routing got as an answer.
fn preview_facts(flow: &Flow, facts: &Facts) -> Facts {
    let mut facts = facts.clone();
    facts.tailnet_maps = None;
    facts.can_sniff_protocol = false;
    facts.can_lookup_process = false;
    if let (Target::Socket(_), Some(NameSource::Sniff), Some(name)) =
        (&facts.target, flow.domain_source, &flow.domain)
        && let Ok(name) = DomainName::new(name)
    {
        facts.domain = DomainFact::Exact {
            name,
            source: DomainSource::Sniff,
        };
    }
    facts
}

/// Whether two outcomes route differently.
fn differs(a: &RouteOutcome, b: &RouteOutcome) -> bool {
    (&a.outbound, a.reject) != (&b.outbound, b.reject)
}

impl Inner {
    /// Where another flow like `flow` would go now, with the group whose
    /// choice takes it there. None when that takes a lookup to tell, or it
    /// would go nowhere.
    pub(crate) fn goes(
        &self,
        snapshot: &Snapshot,
        flow: &Flow,
        facts: Facts,
    ) -> Option<(String, Option<String>)> {
        let facts = self.facts_now(flow, &facts);
        let next = offline(&snapshot.route_table, &facts);
        let tag = Tag::new(&next.outbound.filter(|_| !next.unresolved)?).ok()?;
        let udp = flow.network == Network::Udp;
        let chain = resolve_chain(snapshot, &tag, Some(&facts.target), udp, false).ok()?;
        let group = chain.choices.first().map(|c| c.group.clone());
        Some((chain.leaf.component.tag.to_string(), group))
    }

    /// The flows that the rules of `after` send another way than those of
    /// `before` did, and that do not go that way already. One that takes a
    /// lookup to tell is not among them.
    pub(crate) fn turned(&self, before: &Snapshot, after: &Snapshot) -> BTreeSet<u64> {
        let turned = |entry: &crate::flows::FlowEntry| {
            let facts = entry.route().explain?.1;
            let facts = self.facts_now(&entry.to_wire(), &facts);
            let now = offline(&after.route_table, &facts);
            if now.unresolved || !differs(&offline(&before.route_table, &facts), &now) {
                return None;
            }
            let Some(outbound) = now.outbound else {
                return now.reject.map(|_| entry.id);
            };
            let udp = entry.network == Network::Udp;
            let tag = Tag::new(&outbound).ok()?;
            let chain = resolve_chain(after, &tag, Some(&facts.target), udp, false).ok()?;
            let (_, used) = entry.way()?;
            (used.id != chain.leaf.id).then_some(entry.id)
        };
        let flows = self.flows.select(|_| true);
        flows.iter().filter_map(|entry| turned(entry)).collect()
    }

    /// What routing would know of another flow like `flow` now.
    fn facts_now(&self, flow: &Flow, facts: &Facts) -> Facts {
        let mut facts = preview_facts(flow, facts);
        facts.mode = Some(self.env.state.mode());
        facts.current_network = self.env.network.joined.load_full();
        facts
    }

    /// `route.preview`.
    pub(crate) async fn route_preview(
        &self,
        request: &PlanRequest,
    ) -> Result<RoutePreview, EngineError> {
        let (current, layers, known) = {
            let ctl = self.control.lock().await;
            let known = ctl.rule_sets.clone();
            (self.snapshot.load_full(), ctl.layers.clone(), known)
        };
        let base_dir = crate::engine::base_for(
            &current,
            &request.input,
            request.base_dir.as_deref().map(Path::new),
        )?;
        let edit = crate::apply::plan_edit(&request.input, request.target)?;
        let proposal = crate::layers::propose(
            &layers,
            &current.config,
            edit,
            &self.env.registry,
            (&self.env.options.state_dir, &self.env.options.cache_dir),
        )
        .await?;
        let compiled = crate::rulesets::compile(
            &proposal.config,
            self.env
                .rule_sets(base_dir.as_deref(), Some((&known, &current))),
        )
        .await
        .map_err(|e| EngineError::Policy(e.message))?;
        let candidate = compiled.route;
        let mut kept: Vec<(FlowScope, Flow, Facts)> = self
            .flows
            .select(|_| true)
            .into_iter()
            .filter_map(|entry| {
                let facts = entry.route().explain?.1;
                Some((FlowScope::Active, entry.to_wire(), facts))
            })
            .collect();
        for scope in [FlowScope::Closed, FlowScope::Rejected] {
            kept.extend(
                self.recent
                    .routed(scope, &FlowFilter::default())
                    .into_iter()
                    .filter_map(|f| Some((scope, f.flow, f.facts?))),
            );
        }
        let mut changed = Vec::new();
        for (scope, flow, facts) in &kept {
            let facts = preview_facts(flow, facts);
            let before = offline(&current.route_table, &facts);
            let after = offline(&candidate, &facts);
            if differs(&before, &after) {
                changed.push(RouteChange {
                    flow: flow.id,
                    scope: *scope,
                    network: flow.network,
                    destination: flow.destination.clone(),
                    domain: flow.domain.clone(),
                    sniff: flow.sniff.clone(),
                    process: flow.process.clone(),
                    before,
                    after,
                });
            }
        }
        Ok(RoutePreview {
            base_generation: current.generation.0,
            flows: kept.len() as u64,
            changed,
        })
    }

    /// `rule_set.match`: the entries of the loaded rule sets that `target`
    /// matches. A set whose file changed since it was loaded is skipped, as the next reload
    /// will replace what is loaded.
    pub(crate) async fn rule_set_match(&self, target: &str) -> Result<RuleSetMatch, EngineError> {
        let target = target.trim();
        if target.is_empty() {
            return Err(EngineError::InvalidRequest(
                "expected a domain name or an IP address".into(),
            ));
        }
        let snapshot = self.snapshot.load_full();
        let loaded = self.control.lock().await.rule_sets.clone();
        let mut matches = Vec::new();
        let mut unavailable = Vec::new();
        for (tag, set) in &snapshot.config.route().rule_sets {
            let unavailable_because = |reason: &str, details| RuleSetUnavailable {
                tag: tag.to_string(),
                reason: reason.into(),
                details: Some(details),
            };
            let Some(print) = loaded.get(tag) else {
                unavailable.push(match set.source {
                    RuleSetSource::Remote(_) => {
                        unavailable_because("not downloaded yet", Reason::rule_set_not_downloaded())
                    }
                    RuleSetSource::Local { .. } => {
                        unavailable_because("not loaded", Reason::rule_set_not_loaded())
                    }
                });
                continue;
            };
            match print.has_same_content().await {
                Ok(true) => {}
                Ok(false) => {
                    unavailable.push(unavailable_because(
                        "the file changed since it was loaded; try again after it reloads",
                        Reason::rule_set_file_changed(),
                    ));
                    continue;
                }
                Err(_) => {
                    unavailable.push(unavailable_because(
                        "the file can no longer be read",
                        Reason::resource_read(),
                    ));
                    continue;
                }
            }
            let Some(parsed) = snapshot.sets.get(tag) else {
                continue;
            };
            matches.extend(parsed.lookup(target).into_iter().map(|hit| RuleSetHit {
                tag: tag.to_string(),
                entry: hit.entry as u64,
                line: hit.line,
                field: hit.field.into(),
                value: hit.value,
                other_conditions: hit.other_conditions,
            }));
        }
        Ok(RuleSetMatch {
            target: target.to_owned(),
            matches,
            unavailable,
        })
    }
}
