//! Preparing, switching to and finalizing configuration generations.
use crate::{
    FlowPolicy,
    auto_group::AutoGroup,
    dns,
    engine::{EngineError, Env, Inner},
    files::{self, ComponentFiles},
    layers::{self, EXPIRY_ACTOR, Edit, Layers, Proposal, now_ms},
    link::manage::Wants,
    registry::{DirectSettings, Registry},
    renames::Renames,
    rulesets::{self, Fingerprint},
    selector::{Selector, switch_policy},
    snapshot::{Instance, Role, Snapshot},
    state::{Document, Revision, store_history},
    subscriptions::{self, Entries},
    versions::{Made, Versions},
};
use rivulet_config::{
    Change, Component, ComponentChange, ComponentId, ComponentSettings, Config, Impact, Plan, diff,
};
use rivulet_control::{
    Event, FlowEndReason, OverlayInvalidation,
    types::{
        ConfigFact, ConfigInput, HistorySource, Invalidation, PlanFacts, PlanRequest, PlanTarget,
        Preview, Rebuild,
    },
};
use rivulet_core::reason::Reason;
use rivulet_core::{
    cancel::CancellationToken,
    component::{BuildContext, ComponentKind, Dialer, Inbound, ValidatedSettings},
    generation::Generation,
    tag::Tag,
};
use rivulet_dns::{ServerContext, Upstream};
use rivulet_route::RuleSet;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    hash::{DefaultHasher, Hash, Hasher},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Weak, atomic::AtomicBool},
    time::Duration,
};

/// State owned by whoever holds the engine's change lock.
#[derive(Debug)]
pub(crate) struct ControlState {
    /// Retained generations, oldest first.
    pub history: VecDeque<crate::state::Retained>,
    /// Rule-set files behind the current tables.
    pub rule_sets: BTreeMap<Tag, Fingerprint>,
    /// Files behind the current component instances.
    pub files: ComponentFiles,
    pub subscriptions: Entries,
    /// Last reload failure, so polling reports each distinct failure once.
    pub reload_failure: Option<String>,
    /// The configuration file layer and the overlays on it.
    pub layers: Layers,
    /// What agents changed lately.
    pub agents: crate::agents::Records,
}

/// How many nodes each subscription has in `effective`.
pub(crate) fn brought(effective: &Config) -> BTreeMap<String, u64> {
    let nodes = effective.subscription_nodes().iter();
    nodes
        .filter(|(_, nodes)| !nodes.is_empty())
        .map(|(source, nodes)| (source.to_string(), nodes.len() as u64))
        .collect()
}

/// The paired device that makes the change this task makes, if one does.
pub(crate) fn from_device() -> Option<String> {
    let from = rivulet_control::Requester::current().device?;
    Some(from.id)
}

/// The history entry of `snapshot` with `layers` under it, before it is
/// compared with the one before it.
pub(crate) fn history_entry(
    snapshot: &Snapshot,
    layers: &Layers,
    plan: Plan,
    origin: Origin,
) -> crate::state::Retained {
    let entry = Revision {
        profile: layers.profile().map(str::to_owned),
        conversion_report: None,
        rule_notes: Vec::new(),
        snapshot: Document {
            generation: snapshot.generation.0,
            config: snapshot.config.shared_value(),
        },
        diff: plan,
        applied_at_ms: now_ms(),
        actor: origin.actor,
        account: origin.account,
        from_device: from_device(),
        source: Some(origin.source),
        invalidated: origin.invalidated,
        base_dir: snapshot
            .base_dir
            .as_ref()
            .map(|d| d.to_string_lossy().into_owned()),
        file_config: (!layers.overlays.is_empty()).then(|| layers.file.config.shared_value()),
        overlays: layers.overlays.iter().map(|o| o.wire.clone()).collect(),
        managed: layers
            .file
            .managed
            .as_ref()
            .map(crate::managed::Entry::revision),
        brought: brought(&snapshot.effective),
        changed: vec![],
    };
    crate::state::Retained {
        entry,
        version: None,
        original: None,
        folded: vec![],
        device: Some(snapshot.config.device().clone()),
    }
}

/// Components `id` is built on: its detour, selector members and every
/// reference its factory reports.
fn dependencies(
    registry: &Registry,
    config: &Config,
    id: &ComponentId,
    comp: &Component,
) -> Vec<ComponentId> {
    let mut deps: Vec<ComponentId> = comp
        .detour
        .iter()
        .filter_map(|t| routable_id(config, t))
        .collect();
    match &comp.settings {
        ComponentSettings::Selector { members, .. }
        | ComponentSettings::AutoGroup { members, .. } => {
            deps.extend(members.iter().filter_map(|t| routable_id(config, t)))
        }
        ComponentSettings::Protocol(settings) => {
            if let Some(factory) =
                rivulet_config::FactoryLookup::lookup(registry, id.kind, &comp.protocol)
            {
                deps.extend(
                    factory
                        .references(settings)
                        .into_iter()
                        .map(|r| ComponentId {
                            kind: r.kind,
                            tag: r.tag,
                        })
                        .filter(|d| config.components().contains_key(d)),
                );
            }
        }
        ComponentSettings::Direct
        | ComponentSettings::Block
        | ComponentSettings::Unavailable(_) => {}
    }
    deps
}

/// Every component, each after all of its dependencies.
pub(crate) fn build_order(
    registry: &Registry,
    config: &Config,
) -> Result<Vec<ComponentId>, EngineError> {
    let deps: BTreeMap<&ComponentId, Vec<ComponentId>> = config
        .components()
        .iter()
        .map(|(id, c)| (id, dependencies(registry, config, id, c)))
        .collect();
    let mut order = Vec::with_capacity(deps.len());
    let mut done = BTreeSet::new();
    let mut visiting = BTreeSet::new();
    for start in deps.keys() {
        if done.contains(*start) {
            continue;
        }
        // Iterative: dependency chains may be longer than the call stack.
        let mut stack = vec![(*start, 0usize)];
        visiting.insert(*start);
        while let Some((id, next)) = stack.last_mut() {
            let id: &ComponentId = id;
            if let Some(dep) = deps[id].get(*next) {
                *next += 1;
                if done.contains(dep) {
                    continue;
                }
                let (dep, _) = deps.get_key_value(dep).expect("dependency is configured");
                if !visiting.insert(*dep) {
                    return Err(EngineError::Prepare {
                        reason: None,
                        component: id.clone(),
                        message: format!("dependency cycle through {:?} '{}'", dep.kind, dep.tag),
                    });
                }
                stack.push((*dep, 0));
            } else {
                visiting.remove(id);
                done.insert(id.clone());
                order.push(id.clone());
                stack.pop();
            }
        }
    }
    Ok(order)
}

/// The change from an empty configuration, used for the startup generation:
/// every component and rule set is added.
pub(crate) fn initial_plan(config: &Config) -> Plan {
    let mut ids: Vec<_> = config.components().keys().cloned().collect();
    ids.extend(config.route().rule_sets.keys().map(|tag| ComponentId {
        kind: ComponentKind::RuleSet,
        tag: tag.clone(),
    }));
    Plan {
        components: ids
            .iter()
            .map(|id| ComponentChange {
                id: id.clone(),
                change: Change::Added,
            })
            .collect(),
        affected: ids
            .into_iter()
            .map(|id| Impact {
                reasons: vec![match id.kind {
                    ComponentKind::RuleSet => "rule set added".into(),
                    _ => "component added".into(),
                }],
                id,
            })
            .collect(),
        route_rules_changed: true,
        dns_rules_changed: true,
        route_settings_changed: true,
        dns_settings_changed: true,
        control_changed: *config.control() != Default::default(),
        latency_test_changed: *config.latency_test() != Default::default(),
        subscriptions_changed: !config.subscriptions().is_empty(),
    }
}

fn content_hash(value: &Value) -> u64 {
    // serde_json objects are key-ordered, so the text is canonical.
    let mut hasher = DefaultHasher::new();
    value.to_string().hash(&mut hasher);
    hasher.finish()
}

/// The outbound or endpoint a routing tag names in `config`.
fn routable_id(config: &Config, tag: &Tag) -> Option<ComponentId> {
    [ComponentKind::Outbound, ComponentKind::Endpoint]
        .into_iter()
        .map(|kind| ComponentId {
            kind,
            tag: tag.clone(),
        })
        .find(|id| config.components().contains_key(id))
}

#[derive(Clone, Debug)]
struct RebuildCause {
    message: String,
    details: Reason,
}

impl RebuildCause {
    fn new(message: impl Into<String>, details: Reason) -> Self {
        Self {
            message: message.into(),
            details,
        }
    }
}

/// Components that get new instances regardless of their content, with why.
#[derive(Debug, Default)]
pub(crate) struct Forced(BTreeMap<ComponentId, RebuildCause>);
impl Forced {
    /// Every component in `ids`, as at startup.
    pub fn all(ids: &BTreeSet<ComponentId>) -> Self {
        Self(
            ids.iter()
                .map(|id| {
                    (
                        id.clone(),
                        RebuildCause::new("component added", Reason::component_added()),
                    )
                })
                .collect(),
        )
    }
    /// The components a configuration diff affects, with its reasons.
    fn from_plan(plan: &Plan, config: &Config) -> Self {
        Self(
            plan.affected
                .iter()
                .filter(|i| config.components().contains_key(&i.id))
                .map(|i| {
                    (
                        i.id.clone(),
                        RebuildCause::new(i.reasons.join("; "), Reason::component_config_changed()),
                    )
                })
                .collect(),
        )
    }
    fn tun_address(
        &mut self,
        selected: Option<&crate::tun::address::Selected>,
        current: &Snapshot,
    ) {
        if let Some(tun) = selected
            && tun.addresses_changed(current.tun.as_ref())
        {
            self.add(
                tun.id.clone(),
                RebuildCause::new("TUN address selection changed", tun.reason()),
            );
        }
    }
    fn add(&mut self, id: ComponentId, reason: RebuildCause) {
        self.0.entry(id).or_insert(reason);
    }
}

/// Rule sets a component's factory reports among its references, such as
/// those a DNS group's `accept` condition uses.
fn rule_set_refs(registry: &Registry, id: &ComponentId, comp: &Component) -> Vec<Tag> {
    let ComponentSettings::Protocol(settings) = &comp.settings else {
        return Vec::new();
    };
    rivulet_config::FactoryLookup::lookup(registry, id.kind, &comp.protocol)
        .map(|f| {
            f.references(settings)
                .into_iter()
                .filter(|r| r.kind == ComponentKind::RuleSet)
                .map(|r| r.tag)
                .collect()
        })
        .unwrap_or_default()
}

/// Components the engine rebuilds for reasons outside their own content:
/// a changed effective `dns.strategy` rebuilds every outbound and endpoint
/// that dials or resolves with it (`direct`, which dials through the base
/// dialer, and every protocol outbound or endpoint, which gets the strategy
/// in its [`BuildContext`] whether or not it has a detour), a changed
/// rule set rebuilds every component that reports it among its references
/// (such as a DNS group's `accept`), and `changed_files` (from
/// [`files::changes`]) are rebuilt with their reasons.
fn engine_forced(
    registry: &Registry,
    current: &Snapshot,
    config: &Config,
    changed_sets: &[Tag],
    changed_files: Vec<(ComponentId, String)>,
) -> Forced {
    let mut forced = Forced::default();
    let strategy_changed = Env::strategy(config) != current.strategy;
    for (id, comp) in config.components() {
        let uses_strategy = matches!(
            (&comp.settings, id.kind),
            (ComponentSettings::Direct, _)
                | (
                    ComponentSettings::Protocol(_),
                    ComponentKind::Outbound | ComponentKind::Endpoint
                )
        );
        if strategy_changed && uses_strategy {
            forced.add(
                id.clone(),
                RebuildCause::new(
                    "dns.strategy changed",
                    Reason::component_dns_strategy_changed(),
                ),
            );
        }
        if let Some(set) = rule_set_refs(registry, id, comp)
            .into_iter()
            .find(|t| changed_sets.contains(t))
        {
            forced.add(
                id.clone(),
                RebuildCause::new(
                    format!("rule set '{set}' changed"),
                    Reason::component_rule_set_changed(set.to_string()),
                ),
            );
        }
    }
    for (id, reason) in changed_files {
        forced.add(
            id,
            RebuildCause::new(reason, Reason::component_file_changed()),
        );
    }
    forced
}

pub(crate) struct Initial {
    pub snapshot: Snapshot,
    pub rule_sets: BTreeMap<Tag, Fingerprint>,
    /// Downloaded rule sets left empty, and why.
    pub refused: Vec<(Tag, String)>,
    pub files: ComponentFiles,
    pub subscriptions: Entries,
}

impl Env {
    /// Where rule sets are read from.
    pub(crate) fn rule_sets<'a>(
        &'a self,
        base: Option<&'a Path>,
        known: Option<(&'a BTreeMap<Tag, Fingerprint>, &'a Snapshot)>,
    ) -> rulesets::Place<'a> {
        rulesets::Place {
            base,
            cache: Some(&self.options.cache_dir),
            memory: rulesets::allowance(self.options.memory_limit),
            known,
        }
    }

    /// The first snapshot, with every component of `config` built, and the
    /// rule-set and component files behind it.
    pub(crate) async fn initial(
        &self,
        config: &Arc<Config>,
        base_dir: Option<&Path>,
        generation: Generation,
        layers: &Layers,
    ) -> Result<Initial, EngineError> {
        let subscriptions = self
            .load_subscriptions(config, base_dir, None, None)
            .await?;
        let effective = subscriptions::effective(config, &self.registry, &subscriptions)?;
        let crate::check::Checked {
            rules: compiled,
            files,
            ..
        } = crate::check::compile(&effective, &self.registry, self.rule_sets(base_dir, None))
            .await?;
        let all: BTreeSet<_> = effective.components().keys().cloned().collect();
        let strategy = Env::strategy(config);
        let base_dialer = self.base_dialer(strategy);
        let tun = self.select_tun(&effective, None)?;
        if let Some(platform) = &self.options.platform {
            platform.dns.set_local_answers(&effective, tun.as_ref());
        }
        self.initial_fake_ranges(&effective)?;
        let components = self.prepare(
            &effective,
            None,
            &Forced::all(&all),
            tun.as_ref(),
            &base_dialer,
            &compiled.sets,
            base_dir,
            config,
            &Renames::default(),
        )?;
        let dns = self.build_dns(
            config,
            &components,
            compiled.dns.clone(),
            compiled.route.clone(),
        );
        let snapshot = Snapshot {
            tun,
            generation,
            device_since: generation,
            config: config.clone(),
            effective,
            sets: compiled.sets,
            components,
            route_table: compiled.route,
            dns_table: compiled.dns,
            rule_sets_revision: 0,
            rule_set_entries: compiled.entries.clone(),
            rule_hits: Arc::new(crate::hits::RuleHits::new(
                &self.rule_hits,
                None,
                config,
                crate::layers::now_ms(),
            )),
            dns,
            strategy,
            base_dialer,
            base_dir: base_dir.map(Path::to_path_buf),
            layers: Arc::new(layers.view()),
        };
        Ok(Initial {
            snapshot,
            rule_sets: compiled.files,
            refused: compiled.refused,
            files,
            subscriptions,
        })
    }

    /// The components that get new instances, each with the reason, in
    /// dependency order: forced ones, new ones, ones whose content changed
    /// and ones built on any of those. Every other instance of `old` is reused.
    fn rebuild_set(
        &self,
        config: &Config,
        old: Option<&Snapshot>,
        forced: &Forced,
    ) -> Result<Vec<(ComponentId, RebuildCause)>, EngineError> {
        let mut rebuilt: Vec<(ComponentId, RebuildCause)> = Vec::new();
        let mut set = BTreeSet::new();
        for id in build_order(&self.registry, config)? {
            let comp = &config.components()[&id];
            let previous = old.and_then(|s| s.components.get(&id));
            let reason = if let Some(r) = forced.0.get(&id) {
                Some(r.clone())
            } else if previous.is_none() {
                Some(RebuildCause::new(
                    "component added",
                    Reason::component_added(),
                ))
            } else if previous.is_some_and(|i| i.hash != content_hash(comp.raw())) {
                Some(RebuildCause::new(
                    "configuration changed",
                    Reason::component_config_changed(),
                ))
            } else {
                // An instance built on a replaced dependency holds the old
                // one, so it is rebuilt as well.
                dependencies(&self.registry, config, &id, comp)
                    .into_iter()
                    .find(|d| set.contains(d))
                    .map(|d| {
                        RebuildCause::new(
                            format!("built on rebuilt {:?} '{}'", d.kind, d.tag),
                            Reason::component_dependency_rebuilt(
                                crate::control::kind_name(d.kind),
                                d.tag.to_string(),
                            ),
                        )
                    })
            };
            if let Some(reason) = reason {
                set.insert(id.clone());
                rebuilt.push((id, reason));
            }
        }
        Ok(rebuilt)
    }

    /// The components of [`Env::rebuild_set`] that a reload from `current`
    /// rebuilds beyond the configuration diff `plan` (every one when there
    /// is no diff, as for a reload of local files), with why: what
    /// `config.plan` lists under `rebuilt` and `component_rebuilt` announces.
    fn engine_rebuilds(
        &self,
        config: &Config,
        current: &Snapshot,
        plan: Option<&Plan>,
        forced: &Forced,
    ) -> Result<Vec<(ComponentId, RebuildCause)>, EngineError> {
        let in_diff: BTreeSet<&ComponentId> = plan
            .into_iter()
            .flat_map(|p| p.affected.iter().map(|i| &i.id))
            .collect();
        Ok(self
            .rebuild_set(config, Some(current), forced)?
            .into_iter()
            .filter(|(id, _)| !in_diff.contains(id) && current.components.contains_key(id))
            .collect())
    }

    /// Builds the components [`Env::rebuild_set`] selects in dependency
    /// order and reuses every other instance of `old`. On failure, the new
    /// instances are dropped (cancelling their tokens) and nothing else is
    /// touched.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn prepare(
        &self,
        config: &Config,
        old: Option<&Snapshot>,
        forced: &Forced,
        tun: Option<&crate::tun::address::Selected>,
        base_dialer: &Arc<dyn Dialer>,
        sets: &Arc<BTreeMap<Tag, RuleSet>>,
        base_dir: Option<&Path>,
        capture_config: &Config,
        renames: &Renames,
    ) -> Result<BTreeMap<ComponentId, Arc<Instance>>, EngineError> {
        let enable_tun = self
            .capture
            .tun_enabled(capture_config, self.options.platform.as_ref());
        if enable_tun
            && let Some(selected) = tun
            && let Some(name) = old.and_then(|s| selected.restart_required(s))
        {
            return Err(EngineError::Prepare {
                component: selected.id.clone(),
                message: crate::tun::restart_message(&name),
                reason: Some(Reason::config_tun_restart_required(name)),
            });
        }
        // On standby no inbound is built and endpoints are placeholders;
        // a change of standby replaces every endpoint (and what is built on
        // them).
        let standby = self.options.platform.is_none() && crate::standby::on(capture_config);
        let mut toggled = Forced::default();
        let forced = match old {
            Some(old) if crate::standby::on(&old.config) != standby => {
                toggled.0 = forced.0.clone();
                for id in config.components().keys() {
                    if id.kind == ComponentKind::Endpoint {
                        toggled.add(
                            id.clone(),
                            RebuildCause::new(
                                if standby {
                                    "standby"
                                } else {
                                    "resumed from standby"
                                },
                                Reason::component_config_changed(),
                            ),
                        );
                    }
                }
                &toggled
            }
            _ => forced,
        };
        let rebuild: BTreeSet<ComponentId> = self
            .rebuild_set(config, old, forced)?
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        let mut built: BTreeMap<ComponentId, Arc<Instance>> = BTreeMap::new();
        for id in build_order(&self.registry, config)? {
            let comp = &config.components()[&id];
            if id.kind == ComponentKind::Inbound
                && (standby || (comp.protocol == crate::tun::TUN_TYPE && !enable_tun))
            {
                continue;
            }
            let reused = (!rebuild.contains(&id))
                .then(|| old.and_then(|s| s.components.get(&id)))
                .flatten();
            let instance = match reused {
                Some(instance) => instance.clone(),
                None => self
                    .build(
                        config,
                        &id,
                        comp,
                        &built,
                        old,
                        tun,
                        base_dialer,
                        sets,
                        base_dir,
                        standby,
                        renames,
                    )
                    .map_err(|message| EngineError::Prepare {
                        reason: None,
                        component: id.clone(),
                        message,
                    })?,
            };
            built.insert(id, instance);
        }
        Ok(built)
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        &self,
        config: &Config,
        id: &ComponentId,
        comp: &Component,
        built: &BTreeMap<ComponentId, Arc<Instance>>,
        old: Option<&Snapshot>,
        tun: Option<&crate::tun::address::Selected>,
        base_dialer: &Arc<dyn Dialer>,
        sets: &Arc<BTreeMap<Tag, RuleSet>>,
        base_dir: Option<&Path>,
        standby: bool,
        renames: &Renames,
    ) -> Result<Arc<Instance>, String> {
        let deps: Vec<Arc<Instance>> = dependencies(&self.registry, config, id, comp)
            .iter()
            .filter_map(|d| built.get(d).cloned())
            .collect();
        let routable = |tag: &Tag| {
            routable_id(config, tag)
                .and_then(|i| built.get(&i).cloned())
                .ok_or_else(|| format!("'{tag}' is not prepared"))
        };
        let detour = comp
            .detour
            .as_ref()
            .map(|tag| {
                let dialer = routable(tag)?
                    .dialer()
                    .ok_or_else(|| format!("detour '{tag}' cannot dial"))?;
                Ok::<_, String>((tag.clone(), dialer))
            })
            .transpose()?;
        let mut node_dns_dialer = None;
        let dialer: Arc<dyn Dialer> =
            if id.kind == ComponentKind::Endpoint && comp.protocol == "tailscale" {
                self.request_dialer("endpoints", &id.tag, "control_route", None, detour)
            } else if id.kind == ComponentKind::DnsServer
                && matches!(comp.protocol.as_str(), "udp" | "tcp" | "dot" | "doh")
            {
                let request = self.request_dialer(
                    "dns.servers",
                    &id.tag,
                    "route",
                    dns::spec(config, &id.tag).and_then(|s| s.domain),
                    detour,
                );
                node_dns_dialer = Some(request.for_node_dns());
                request
            } else {
                detour.map_or_else(|| base_dialer.clone(), |(_, d)| d)
            };
        let cancel = self.root.child_token();
        let domains = dns::node_domains(&self.registry, id, comp);
        let dialer: Arc<dyn Dialer> = if id.kind == ComponentKind::Outbound
            && matches!(comp.settings, ComponentSettings::Protocol(_))
        {
            Arc::new(dns::NodeTransport {
                trace: crate::kernel::PhysicalPath::new(self, &id.tag, false, comp.detour.as_ref()),
                lower: dialer,
                domain_node: (!domains.is_empty()).then(|| id.tag.clone()),
            })
        } else {
            dialer
        };
        let mut egress = self.egress();
        if id.kind == ComponentKind::Endpoint
            && matches!(comp.protocol.as_str(), "wireguard" | "tailscale")
        {
            let via = (comp.protocol == "wireguard")
                .then_some(comp.detour.as_ref())
                .flatten();
            let trace = crate::kernel::PhysicalPath::new(self, &id.tag, true, via);
            egress.observe_peer = Some(Arc::new(move |target, purpose| {
                trace
                    .begin(target, rivulet_control::types::Network::Udp, purpose, false)
                    .map(|g| Box::new(g) as _)
            }));
        }
        let mut ctx = BuildContext::new(
            dialer,
            self.resolver.clone(),
            self.pool.clone(),
            cancel.clone(),
        )
        .with_tag(id.tag.clone())
        .with_strategy(Env::strategy(config))
        .with_direct_udp(Arc::new(egress))
        .with_direct_dialer(base_dialer.clone())
        .with_compact(self.options.memory_limit.is_some());
        ctx.detoured = comp.detour.is_some();
        ctx.node_resolver = self.node_resolver.clone();
        let destination = if matches!(id.kind, ComponentKind::Outbound | ComponentKind::Endpoint)
            && matches!(comp.settings, ComponentSettings::Protocol(_))
        {
            let resolver = Arc::new(dns::LiveResolver {
                dns: self.live_dns.clone(),
                origin: rivulet_config::rules::Origin::Outbound,
                purpose: rivulet_core::flow::ResolvePurpose::Destination,
                proxy: Some(dns::ProxyBinding {
                    instance: Default::default(),
                    engine: self.engine.clone(),
                }),
            });
            ctx.destination_resolver = resolver.clone();
            Some(resolver)
        } else {
            None
        };
        if let Some(dir) = base_dir {
            ctx = ctx.with_base_dir(dir);
        }
        if id.kind == ComponentKind::Endpoint {
            ctx = ctx.with_siblings(
                config
                    .components()
                    .iter()
                    .filter(|(other, c)| other.kind == id.kind && c.protocol == comp.protocol)
                    .map(|(other, c)| rivulet_core::component::Sibling {
                        tag: other.tag.clone(),
                        previous: renames.old_id(other).tag,
                        settings: c.raw().clone(),
                    })
                    .collect(),
            );
        }
        // Offer the predecessor's resource whatever its type: a listening
        // socket does not care about the protocol spoken on it, and the new
        // instance ignores a resource it cannot use.
        if let Some(prev) = old.and_then(|s| s.components.get(&renames.old_id(id)))
            && let Some(resource) = prev.inbound().and_then(|i| i.handoff())
        {
            ctx = ctx.with_inherited(resource);
        } else if comp.protocol == crate::tun::TUN_TYPE
            && let Some(resource) = self.capture.grace_resource()
        {
            ctx = ctx.with_inherited(resource);
        } else if id.kind == ComponentKind::Inbound
            && let Some(resource) = self.inherited.lock().unwrap().remove(&id.tag)
        {
            // Handed over by another process (an upgrade).
            ctx = ctx.with_inherited(resource);
        }
        let builtin: ValidatedSettings = match &comp.settings {
            ComponentSettings::Direct => Box::new(DirectSettings {
                strategy: Env::strategy(config),
                egress: self.egress(),
            }),
            _ => Box::new(()),
        };
        let missing = || format!("no factory for {:?} type '{}'", id.kind, comp.protocol);
        let result = match (id.kind, &comp.settings) {
            (ComponentKind::Outbound, ComponentSettings::Direct | ComponentSettings::Block) => self
                .registry
                .outbound(&comp.protocol)
                .ok_or_else(missing)?
                .build(&builtin, ctx)
                .map(Role::Outbound),
            (ComponentKind::Outbound, ComponentSettings::Selector { members, default }) => {
                let members = members
                    .iter()
                    .map(|t| Ok((t.clone(), routable(t)?)))
                    .collect::<Result<Vec<_>, String>>()?;
                Ok(Role::Selector(Arc::new(Selector::new(
                    id.tag.clone(),
                    members,
                    default.clone(),
                    switch_policy(comp.raw(), FlowPolicy::Interrupt),
                    self.state.clone(),
                ))))
            }
            (ComponentKind::Outbound, ComponentSettings::AutoGroup { members, settings }) => {
                let members = members
                    .iter()
                    .map(|t| Ok((t.clone(), routable(t)?)))
                    .collect::<Result<Vec<_>, String>>()?;
                Ok(Role::AutoGroup(AutoGroup::new(
                    id.tag.clone(),
                    members,
                    *settings,
                    switch_policy(comp.raw(), FlowPolicy::Keep),
                )))
            }
            (ComponentKind::Outbound, ComponentSettings::Protocol(s)) => self
                .registry
                .outbound(&comp.protocol)
                .ok_or_else(missing)?
                .build(s, ctx)
                .map(Role::Outbound),
            (ComponentKind::Inbound, ComponentSettings::Protocol(s))
                if comp.protocol == rivulet_dns::INBOUND_TYPE =>
            {
                self.registry
                    .dns_inbound()
                    .build(s, &ctx, self.dns_handler.clone())
                    .map(|i| Role::Inbound(i as Arc<dyn Inbound>))
            }
            (ComponentKind::Inbound, ComponentSettings::Protocol(_))
                if comp.protocol == crate::tun::TUN_TYPE =>
            {
                let tuns = config
                    .components()
                    .iter()
                    .filter(|(id, c)| {
                        id.kind == ComponentKind::Inbound && c.protocol == crate::tun::TUN_TYPE
                    })
                    .count();
                if tuns > 1 {
                    return Err("only one tun inbound can run at a time".into());
                }
                crate::tun::build(
                    &tun.ok_or("missing TUN address selection")?.settings,
                    &ctx,
                    self.tun_env(),
                )
                .map(|i| Role::Inbound(i as Arc<dyn Inbound>))
            }
            (ComponentKind::Inbound, ComponentSettings::Protocol(s)) => self
                .registry
                .inbound(&comp.protocol)
                .ok_or_else(missing)?
                .build(s, ctx)
                .map(Role::Inbound),
            (ComponentKind::Endpoint, _) if standby => self
                .registry
                .outbound(crate::registry::BLOCK_TYPE)
                .ok_or_else(missing)?
                .build(&builtin, ctx)
                .map(Role::Unavailable),
            (ComponentKind::Endpoint, ComponentSettings::Unavailable(_)) => self
                .registry
                .outbound(crate::registry::BLOCK_TYPE)
                .ok_or_else(missing)?
                .build(&builtin, ctx)
                .map(Role::Unavailable),
            (ComponentKind::Endpoint, ComponentSettings::Protocol(s)) => self
                .registry
                .endpoint(&comp.protocol)
                .ok_or_else(missing)?
                .build(s, ctx)
                .map(Role::Endpoint),
            (ComponentKind::DnsServer, ComponentSettings::Protocol(s)) => {
                let factory = self
                    .registry
                    .dns_server(&comp.protocol)
                    .ok_or_else(missing)?;
                // Bootstraps, members and fallbacks are built before.
                let servers: BTreeMap<Tag, Arc<dyn Upstream>> = built
                    .iter()
                    .filter_map(|(id, i)| Some((id.tag.clone(), i.upstream()?.clone())))
                    .collect();
                let names = built
                    .iter()
                    .filter_map(|(id, i)| match &i.role {
                        Role::Endpoint(e) => Some((id.tag.clone(), e.names()?)),
                        // An endpoint on standby knows no names, but the
                        // servers answering from it are still built.
                        Role::Unavailable(_) if standby && id.kind == ComponentKind::Endpoint => {
                            Some((id.tag.clone(), crate::standby::no_names()))
                        }
                        _ => None,
                    })
                    .collect();
                let mut ctx = ServerContext::new(
                    id.tag.clone(),
                    comp.detour.clone(),
                    ctx,
                    self.dns_cache.clone(),
                )
                .with_servers(servers)
                .with_names(names)
                .with_rule_sets(sets.clone())
                .with_egress(self.egress())
                .with_fakeip(
                    self.network.fakeip.clone(),
                    Some(self.options.cache_dir.clone()),
                );
                self.hook_system_dns(&mut ctx);
                ctx.node_dialer = node_dns_dialer;
                ctx.detour_is_group = comp
                    .detour
                    .as_ref()
                    .and_then(|tag| {
                        config.components().get(&ComponentId {
                            kind: ComponentKind::Outbound,
                            tag: tag.clone(),
                        })
                    })
                    .is_some_and(|detour| {
                        matches!(
                            detour.settings,
                            ComponentSettings::Selector { .. }
                                | ComponentSettings::AutoGroup { .. }
                        )
                    });
                factory.build(s, ctx).map(Role::DnsServer)
            }
            _ => {
                return Err(format!(
                    "unsupported {:?} type '{}'",
                    id.kind, comp.protocol
                ));
            }
        };
        let role = result.map_err(|e| {
            cancel.cancel();
            e.to_string()
        })?;
        let mut dial_facts = Vec::new();
        if id.kind == ComponentKind::Outbound {
            dial_facts.extend(
                domains
                    .iter()
                    .map(|(field, _)| crate::facts::resolver_key(id, field)),
            );
        }
        if id.kind == ComponentKind::Outbound
            && rivulet_config::DEFAULT_OUTBOUND_TAGS.contains(&id.tag.as_str())
            && !config.subscriptions().contains_key(&id.tag)
        {
            dial_facts.push(format!("nodes.{}.type", id.tag));
        }
        let raw = comp.raw();
        if id.kind == ComponentKind::Outbound && raw.get("server").is_some() {
            let prefix = format!("nodes.{}", crate::facts::segment(id.tag.as_str()));
            dial_facts.push(format!("{prefix}.transport_route"));
            if let ComponentSettings::Protocol(settings) = &comp.settings
                && let Some(factory) =
                    rivulet_config::FactoryLookup::lookup(&self.registry, id.kind, &comp.protocol)
            {
                for (field, _) in factory.effective_fields(settings) {
                    match field {
                        "server_port" if comp.defaulted_port || raw.get(field).is_none() => {
                            dial_facts.push(format!("{prefix}.server.port"));
                        }
                        "tls/enabled" if raw.pointer("/tls/enabled").is_none() => {
                            dial_facts.push(format!("{prefix}.tls.enabled"));
                        }
                        _ => {}
                    }
                }
            }
            if let Some(next) = comp
                .detour
                .as_ref()
                .and_then(|tag| deps.iter().find(|d| &d.component.tag == tag))
            {
                dial_facts.extend_from_slice(&next.dial_facts);
            }
        }
        let instance = Arc::new(Instance {
            observations: Default::default(),
            dial_facts,
            id: self
                .next_instance
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            component: id.clone(),
            protocol: comp.protocol.clone(),
            server: raw
                .get("server")
                .and_then(|s| s.as_str())
                .map(str::to_owned),
            hash: content_hash(raw),
            cancel,
            draining: AtomicBool::new(false),
            role,
            _deps: deps,
        });
        if let Some(proxy) = destination.as_ref().and_then(|r| r.proxy.as_ref()) {
            proxy
                .instance
                .set(Arc::downgrade(&instance))
                .expect("bind once");
        }
        Ok(instance)
    }
}

/// What becomes different with `config`, which is `effective` with the nodes
/// of its subscriptions. Nodes that only move between the file and a
/// subscription are the same ones, so with any of those both sides are
/// compared as they work.
fn compare(current: &Snapshot, config: &Config, effective: &Config) -> Plan {
    let moved = |from: &Config, to: &Config, resolved: &Config| {
        from.components()
            .keys()
            .any(|id| !to.components().contains_key(id) && resolved.components().contains_key(id))
    };
    if moved(&current.config, config, effective)
        || moved(config, &current.config, &current.effective)
    {
        diff(&current.effective, effective)
    } else {
        diff(&current.config, config)
    }
}

/// The change a preview of `input` considers: as `config.apply` applies
/// it, or as `target` says for a patch.
pub(crate) fn plan_edit(
    input: &ConfigInput,
    target: Option<PlanTarget>,
) -> Result<Edit<'_>, EngineError> {
    Ok(match (target, input) {
        (None, input) => crate::engine::edit_for(input),
        (Some(PlanTarget::Write), ConfigInput::Config(text)) => Edit::WriteText(text),
        (Some(PlanTarget::Overlay | PlanTarget::Takeover), ConfigInput::Config(_)) => {
            return Err(EngineError::InvalidRequest(
                "this change is a patch; apply a complete configuration with config.apply".into(),
            ));
        }
        (Some(PlanTarget::Takeover), ConfigInput::Patch(patch)) => Edit::Takeover(Some(patch)),
        (Some(PlanTarget::Overlay), ConfigInput::Patch(patch)) => Edit::Add {
            replaces: &[],
            patch,
            expires_in_ms: None,
            note: None,
            actor: None,
            account: None,
            connection_policy: None,
        },
        (Some(PlanTarget::Write), ConfigInput::Patch(patch)) => Edit::Write(patch),
    })
}

impl Inner {
    /// Preview of `input` against the current generation: the diff, the
    /// components the engine rebuilds on top of it, the flows affected and
    /// the static DNS checks.
    pub(crate) async fn plan(&self, request: &PlanRequest) -> Result<Preview, EngineError> {
        let ctl = self.control.lock().await;
        if let Some(name) = self.other(&ctl, request.profile.as_deref())? {
            return self.stored()?.plan(&name, request).await;
        }
        let current = self.snapshot.load_full();
        let base_dir = request.base_dir.as_deref().map(Path::new);
        let base_dir = crate::engine::base_for(&current, &request.input, base_dir)?;
        let edit = plan_edit(&request.input, request.target)?;
        let proposal = self.propose(&ctl, &current, edit).await?;
        let mut preview = self
            .preview_proposal(&ctl, &current, &proposal, base_dir.as_deref())
            .await?;
        // Both grow with the whole configuration, not with the change.
        match request.facts {
            Some(PlanFacts::All) => {}
            Some(PlanFacts::Changed) => {
                let running = self.running_facts(&ctl, &current);
                preview.facts_unchanged =
                    crate::facts::retain_changed(&mut preview.facts, &running);
            }
            None => preview.facts.clear(),
        }
        if !request.file {
            preview.file = None;
        }
        Ok(preview)
    }

    /// The effective settings in effect.
    pub(crate) fn running_facts(&self, ctl: &ControlState, current: &Snapshot) -> Vec<ConfigFact> {
        self.env.facts(
            &current.effective,
            ctl.layers.file.local(),
            &current.route_table,
            &current.dns_table,
            current,
            None,
            current.tun.as_ref(),
            self.missing_downloads(&current.effective, &ctl.subscriptions),
        )
    }

    /// Runs the same static preview for control requests and provider updates.
    pub(crate) async fn preview_proposal(
        &self,
        ctl: &ControlState,
        current: &Snapshot,
        proposal: &Proposal,
        base_dir: Option<&Path>,
    ) -> Result<Preview, EngineError> {
        let config = &proposal.config;
        let used = files::read(config, &self.env.registry, base_dir)
            .await
            .map_err(EngineError::Invalid)?;
        let known = Some((&ctl.rule_sets, current));
        let compiled = rulesets::compile(config, self.env.rule_sets(base_dir, known))
            .await
            .map_err(|e| EngineError::Policy(e.message))?;
        let changed_sets = compiled.changed(&ctl.rule_sets, &current.config, config);
        let changed_files = files::changes(&used, &ctl.files);
        let subscriptions = self
            .env
            .load_subscriptions(
                config,
                base_dir,
                Some((&ctl.subscriptions, &proposal.renames)),
                proposal.layers.file.seed.as_ref(),
            )
            .await?;
        let effective = subscriptions::effective(config, &self.env.registry, &subscriptions)?;
        let plan = compare(current, config, &effective);
        let mut checks = dns::checks(
            &effective,
            &self.env.registry,
            &compiled.dns,
            &compiled.sets,
        );
        crate::fake_ranges::add_conflicts(&effective, &mut checks.record, || {
            self.env.current_tun_prefixes(current)
        });
        let tun = self.env.select_tun(&effective, Some(current))?;
        let mut forced = Forced::from_plan(&plan, config);
        forced.tun_address(tun.as_ref(), current);
        let engine = engine_forced(
            &self.env.registry,
            current,
            config,
            &changed_sets,
            changed_files,
        );
        for (id, reason) in engine.0 {
            forced.add(id, reason);
        }
        let rebuilt = self
            .env
            .engine_rebuilds(&effective, current, Some(&plan), &forced)?;
        let ids: BTreeSet<u64> = plan
            .affected
            .iter()
            .map(|i| &i.id)
            .chain(rebuilt.iter().map(|(id, _)| id))
            .filter_map(|id| current.components.get(id).map(|c| c.id))
            .collect();
        let affected_flows = self.flows.select(|f| f.uses_any(&ids)).len() as u64;
        Ok(Preview {
            facts: self.env.facts(
                &effective,
                proposal.layers.file.local(),
                &compiled.route,
                &compiled.dns,
                current,
                Some((&ids, &proposal.renames)),
                tun.as_ref(),
                self.missing_downloads(&effective, &subscriptions),
            ),
            facts_unchanged: 0,
            facts_omitted: 0,
            base_generation: current.generation.0,
            diff: plan,
            affected_flows,
            rebuilt: rebuilt.into_iter().map(to_rebuild).collect(),
            dns: Some(checks.record),
            invalidated: proposal
                .invalidated
                .iter()
                .map(|invalidation| Invalidation {
                    id: invalidation.overlay.id,
                    reason: invalidation.reason.clone(),
                    details: invalidation.details.clone(),
                })
                .collect(),
            file: proposal.write.as_ref().map(|write| write.text.clone()),
            findings: crate::check::findings(config, &compiled),
            takeover: proposal.takeover.clone(),
        })
    }

    /// Makes `next` the snapshot for new flows and new DNS queries, then
    /// stops the inbounds it replaced and starts the new ones. Returns the
    /// replaced instances.
    ///
    /// A replaced inbound whose listening resource the replacement did not
    /// take over (it was removed, or its listen address changed) also stops
    /// listening, so its port refuses new clients right away; its admitted
    /// connections continue.
    pub(crate) fn switch(
        &self,
        current: &Snapshot,
        next: &Arc<Snapshot>,
        subscriptions_only: bool,
        renames: &Renames,
    ) -> Vec<Arc<Instance>> {
        let migration = subscriptions::migration(&current.effective, &next.effective, renames);
        let defaults = if migration.is_empty() {
            Vec::new()
        } else {
            current
                .components
                .iter()
                .filter_map(|(id, old)| {
                    let Role::Selector(previous) = &old.role else {
                        return None;
                    };
                    let id = renames.new_id(id);
                    let Role::Selector(updated) = &next.components.get(&id)?.role else {
                        return None;
                    };
                    let (chosen, _) = previous.current()?;
                    let replacement = migration.get(&chosen)?.as_ref()?;
                    // One renamed where it stands is still the default.
                    let default =
                        !renames.is_empty() && updated.default.as_ref() == Some(replacement);
                    (self.env.state.selected(&previous.tag).is_none()
                        && updated.has_member(replacement)
                        && !default)
                        .then(|| (id.tag, replacement.clone()))
                })
                .collect()
        };
        if self.env.state.move_selections(&migration, defaults) {
            self.persist_state();
        }
        let migration = renames.measured(&migration, &current.effective, &next.effective);
        self.insight.renamed(
            migration
                .iter()
                .filter(|(old, new)| new.as_ref() != Some(*old))
                .map(|(old, new)| (old.as_str(), new.as_ref().map(|tag| tag.as_str()))),
            self.now_ms(),
        );
        self.reconcile_latency(Some(current), next, &migration);
        self.move_latency(&migration, next);
        current.dns.retire_confirmations();
        self.install_groups(Some(current), next, &migration, subscriptions_only, || {
            if let Some(platform) = &self.env.options.platform {
                platform
                    .dns
                    .set_local_answers(&next.effective, next.tun.as_ref());
            }
            self.snapshot.store(next.clone());
            self.snapshot_changed.notify_one();
            self.env.live_dns.store(&next.dns);
        });
        if crate::standby::on(&current.config) != crate::standby::on(&next.config) {
            self.updates.conditions_changed(self);
        }
        // Written with the other files of the change: later a rule could no
        // longer be told from the one it was.
        if self.env.rule_hits.adopt(&next.rule_hits, layers::now_ms()) {
            self.save_rule_hits();
        }
        if current.config.execution_value().get("route")
            != next.config.execution_value().get("route")
            || current.rule_sets_revision != next.rule_sets_revision
            || current.effective.execution_value().get("outbounds")
                != next.effective.execution_value().get("outbounds")
        {
            next.reset_routed_dns();
        }
        if current.config.value().get("dns") != next.config.value().get("dns")
            || current.rule_sets_revision != next.rule_sets_revision
        {
            for (id, instance) in &next.components {
                if let Role::Endpoint(endpoint) = &instance.role
                    && current
                        .components
                        .get(id)
                        .is_some_and(|old| Arc::ptr_eq(old, instance))
                {
                    endpoint.dns_changed();
                }
            }
        }
        let replaced: Vec<(Arc<Instance>, Option<&Arc<Instance>>)> = current
            .components
            .iter()
            .filter_map(|(id, old)| match next.components.get(&renames.new_id(id)) {
                Some(new) if new.id == old.id => None,
                new => Some((old.clone(), new)),
            })
            .collect();
        for (old, new) in &replaced {
            self.stop_inbound(old.id);
            if let Some(inbound) = old.inbound()
                && !self.env.capture.keeps(old.id)
                && !new.is_some_and(|new| took_over(&inbound, new))
            {
                inbound.stop_listening();
            }
        }
        let replaced: Vec<Arc<Instance>> = replaced.into_iter().map(|(old, _)| old).collect();
        for instance in next.components.values() {
            self.start_inbound(instance);
        }
        self.sync_block();
        replaced
    }

    pub(crate) fn prepare_subscription_update(
        &self,
        entries: &Entries,
    ) -> Result<(Arc<Snapshot>, Arc<Snapshot>), EngineError> {
        let current = self.snapshot.load_full();
        let effective = subscriptions::effective(&current.config, &self.env.registry, entries)?;
        crate::check::checked_dns(
            &effective,
            &self.env.registry,
            &current.dns_table,
            &current.sets,
        )?;
        let components = self.env.prepare(
            &effective,
            Some(&current),
            &Forced::default(),
            current.tun.as_ref(),
            &current.base_dialer,
            &current.sets,
            current.base_dir.as_deref(),
            &current.config,
            &Renames::default(),
        )?;
        let dns = self.env.build_dns(
            &effective,
            &components,
            current.dns_table.clone(),
            current.route_table.clone(),
        );
        let next = Arc::new(Snapshot {
            effective,
            components,
            dns,
            ..(*current).clone()
        });
        Ok((current, next))
    }

    pub(crate) fn install_subscription_update(&self, current: &Snapshot, next: &Arc<Snapshot>) {
        self.switch(current, next, true, &Renames::default());
        self.reconcile_selectors(next);
        self.flush_dns(
            next.components
                .iter()
                .filter(|(id, new)| {
                    id.kind == ComponentKind::DnsServer
                        && current
                            .components
                            .get(id)
                            .is_some_and(|old| old.id != new.id)
                })
                .map(|(id, _)| id.tag.clone()),
        );
    }

    /// Discards the cached answers of DNS servers in `tags`.
    fn flush_dns(&self, tags: impl IntoIterator<Item = Tag>) {
        for tag in tags {
            self.env.dns_cache.flush_server(&tag);
        }
    }

    /// Applies a proposed change of the layers, recorded in the history as
    /// made by `source`, then announces what happened to the overlays:
    /// added, removed (expired when `source` says so) and invalidated, after
    /// `config_applied`. The caller holds the change lock and has checked
    /// the generation.
    pub(crate) async fn commit(
        &self,
        ctl: &mut ControlState,
        proposal: Proposal,
        base_dir: Option<PathBuf>,
        policy: Option<FlowPolicy>,
        actor: Actor,
        source: HistorySource,
    ) -> Result<u64, EngineError> {
        self.admit_device(ctl, Wants::Layers(&proposal, source))?;
        let Proposal {
            config,
            layers,
            added,
            removed,
            invalidated,
            write,
            renames,
            takeover: _,
        } = proposal;
        let watched = self.watch_agent(ctl);
        let generation = self
            .apply_config(
                ctl,
                config,
                layers,
                write,
                renames,
                base_dir,
                policy.unwrap_or_default(),
                Origin {
                    actor: actor.name,
                    account: actor.account,
                    source,
                    invalidated: invalidated.clone(),
                },
            )
            .await?;
        if let Some(overlay) = added {
            self.publish(Event::OverlayAdded(overlay));
        }
        for overlay in removed {
            self.publish(if source == HistorySource::OverlayExpired {
                Event::OverlayExpired(overlay)
            } else {
                Event::OverlayRemoved(overlay)
            });
        }
        self.announce_invalidated(invalidated);
        self.agent_changed(ctl, watched);
        Ok(generation)
    }

    /// Removes the overlays whose expiry has passed and applies the rest,
    /// with the actor [`EXPIRY_ACTOR`].
    pub(crate) async fn expire(&self, ctl: &mut ControlState) -> Result<(), EngineError> {
        let now = now_ms();
        let ids: Vec<u64> = ctl
            .layers
            .overlays
            .iter()
            .filter(|o| o.wire.expires_at_ms.is_some_and(|t| t <= now))
            .map(|o| o.wire.id)
            .collect();
        if ids.is_empty() {
            return Ok(());
        }
        let current = self.snapshot.load_full();
        let proposal = self.propose(ctl, &current, Edit::Remove(&ids)).await?;
        let base_dir = current.base_dir.clone();
        let policy = ctl.layers.policy_of(&ids);
        self.commit(
            ctl,
            proposal,
            base_dir,
            policy,
            Some(EXPIRY_ACTOR.to_owned()).into(),
            HistorySource::OverlayExpired,
        )
        .await
        .map(drop)
    }

    /// Steps 3–6 of an apply: diff, prepare, switch and finalize, with
    /// `layers` taking effect together with `config`, the configuration in
    /// effect with them. A `write` replaces the configuration file after
    /// everything is prepared and before the switch; when it fails, nothing
    /// changes. The caller holds the change lock and has validated `config`
    /// and the generation.
    #[allow(clippy::too_many_arguments)]
    async fn apply_config(
        &self,
        ctl: &mut ControlState,
        config: Arc<Config>,
        mut layers: Layers,
        write: Option<layers::FileWrite>,
        renames: Renames,
        base_dir: Option<PathBuf>,
        policy: FlowPolicy,
        origin: Origin,
    ) -> Result<u64, EngineError> {
        let current = self.snapshot.load_full();
        let seed = layers.file.seed.take();
        let generation = self.next_generation(&layers)?;
        let mut subscriptions = self
            .env
            .load_subscriptions(
                &config,
                base_dir.as_deref(),
                Some((&ctl.subscriptions, &renames)),
                seed.as_ref(),
            )
            .await?;
        if matches!(
            origin.source,
            HistorySource::Apply | HistorySource::Write | HistorySource::Takeover
        ) {
            let old = (&ctl.subscriptions, &renames);
            subscriptions::ask_added(&mut subscriptions, old, seed.as_ref());
        }
        let mut loaded = rulesets::Loaded::read(
            &config,
            self.env
                .rule_sets(base_dir.as_deref(), Some((&ctl.rule_sets, &current))),
        )
        .await
        .map_err(|e| EngineError::Policy(e.message))?;
        self.note_refused(&config, &loaded.refused);
        // Keep serving the previous configuration until the new remote
        // resources are ready or their shared prefetch deadline expires.
        let first = crate::download::FirstDownload::new(self.env.options.rule_set_startup_wait);
        let (prefetched_rules, ()) = tokio::join!(
            self.prefetch_rule_sets(&config, &mut loaded, first),
            self.prefetch_subscriptions(&ctl.subscriptions, &mut subscriptions, first),
        );
        let effective = subscriptions::effective(&config, &self.env.registry, &subscriptions)?;
        let plan = compare(&current, &config, &effective);
        let crate::check::Checked {
            rules: compiled,
            files: used,
            ..
        } = crate::check::compile_loaded(
            &effective,
            &self.env.registry,
            base_dir.as_deref(),
            loaded,
        )
        .await?;
        let changed_sets = compiled.changed(&ctl.rule_sets, &current.config, &config);
        let tun = self.env.select_tun(&effective, Some(&current))?;
        let mut forced = Forced::from_plan(&plan, &config);
        forced.tun_address(tun.as_ref(), &current);
        let engine = engine_forced(
            &self.env.registry,
            &current,
            &config,
            &changed_sets,
            files::changes(&used, &ctl.files),
        );
        // A server whose answers may differ is flushed: its configuration or
        // a dependency changed, it was removed, or its accept rule set changed.
        let flush: Vec<Tag> = current
            .components
            .keys()
            .filter(|id| id.kind == ComponentKind::DnsServer)
            .filter(|id| {
                !config.components().contains_key(id)
                    || forced.0.contains_key(id)
                    || engine.0.get(id).is_some_and(|r| {
                        r.details.code == rivulet_core::reason::ReasonCode::ComponentRuleSetChanged
                    })
            })
            .map(|id| id.tag.clone())
            .collect();
        for (id, reason) in engine.0 {
            forced.add(id, reason);
        }
        let rebuilt = self
            .env
            .engine_rebuilds(&effective, &current, Some(&plan), &forced)?;
        let strategy = Env::strategy(&config);
        let base_dialer = if strategy == current.strategy {
            current.base_dialer.clone()
        } else {
            self.env.base_dialer(strategy)
        };
        let components = self.env.prepare(
            &effective,
            Some(&current),
            &forced,
            tun.as_ref(),
            &base_dialer,
            &compiled.sets,
            base_dir.as_deref(),
            if origin.source == HistorySource::ProfileSwitch {
                &current.config
            } else {
                &effective
            },
            &renames,
        )?;
        let dns = self.env.build_dns(
            &config,
            &components,
            compiled.dns.clone(),
            compiled.route.clone(),
        );
        let rule_hits = Arc::new(crate::hits::RuleHits::new(
            &self.env.rule_hits,
            Some((&current.rule_hits, &current.config, &renames)),
            &config,
            crate::layers::now_ms(),
        ));
        let device_since = if config.device() == current.config.device() {
            current.device_since
        } else {
            generation
        };
        let next = Arc::new(Snapshot {
            tun,
            generation,
            device_since,
            config,
            effective,
            sets: compiled.sets,
            components,
            route_table: compiled.route,
            dns_table: compiled.dns,
            rule_sets_revision: current.rule_sets_revision,
            rule_set_entries: compiled.entries.clone(),
            rule_hits,
            dns,
            strategy,
            base_dialer,
            base_dir,
            layers: Arc::new(layers.view()),
        });
        let save = || {
            // A renamed endpoint has its identity under both names.
            if next.config.device() != current.config.device() {
                crate::device::save(
                    &self.env.options.state_dir,
                    next.generation().0,
                    next.config.device(),
                )?;
            }
            if origin.source == HistorySource::ProfileSwitch {
                let path = layers.path.as_ref().expect("profile file");
                if std::fs::read_to_string(path)?.as_str()
                    != layers.file.text.as_deref().expect("profile text")
                {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "profile changed during activation",
                    ));
                }
            }
            // A write that makes it follow brings what it follows with it.
            let follows =
                origin.source == HistorySource::Write && ctl.layers.file.managed.is_none();
            if (follows
                || matches!(
                    origin.source,
                    HistorySource::ManagedUpdate | HistorySource::Rollback
                ))
                && let Some(entry) = &layers.file.managed
                && entry.preview().is_some()
            {
                entry.save_for_commit()?;
            }
            if origin.source == HistorySource::FollowUpdate
                && let Some(entry) = &layers.file.follow
            {
                entry.save()?;
            }
            if let Some(seed) = &seed {
                subscriptions::save_seed(&subscriptions, seed)?;
            }
            if let Some(write) = &write {
                let path = &write.path;
                layers::replace_config_file(path, &write.text, write.over.as_deref()).map_err(
                    |e| io::Error::new(e.kind(), format!("cannot write {}: {e}", path.display())),
                )?;
            }
            if layers.path != ctl.layers.path {
                let selected = layers.selection.as_ref().expect("profile selection");
                let anchor = self
                    .env
                    .options
                    .config_file
                    .as_deref()
                    .expect("startup file");
                if self.env.read_only.is_empty()
                    || !self
                        .env
                        .read_only
                        .contains(&crate::profiles::Catalog::new(anchor).marker())
                {
                    crate::profiles::save_selection(anchor, selected)?;
                }
            }
            Ok(())
        };
        self.commit_capture_config(&current, &next, save)
            .map_err(|error| match error {
                EngineError::Io(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        && matches!(
                            origin.source,
                            HistorySource::Takeover
                                | HistorySource::Rollback
                                | HistorySource::ProfileSwitch
                        ) =>
                {
                    EngineError::FileChanged(e.to_string())
                }
                error => error,
            })?;
        // Switch: from here on, new flows use the new snapshot.
        if next.effective.has_dns_servers() {
            self.end_redemption(None);
        }

        self.refresh_fake_ranges(&next);
        let replaced = self.switch(&current, &next, false, &renames);
        let overlays_changed = layers.next_id != ctl.layers.next_id
            || layers.overlays.iter().map(|o| o.wire.id).ne(ctl
                .layers
                .overlays
                .iter()
                .map(|o| o.wire.id));
        ctl.layers = layers;
        self.announce_subscription_sources(&ctl.subscriptions, &subscriptions);
        subscriptions::keep_caches(&ctl.subscriptions, &subscriptions, &renames).await;
        ctl.subscriptions = subscriptions;
        self.announce_providers(ctl);
        self.remotes_changed.notify_one();
        if overlays_changed {
            self.persist_overlays(&ctl.layers);
            self.overlays_changed.notify_one();
        }
        self.flush_dns(flush);
        ctl.rule_sets = compiled.files;
        ctl.files = used;
        ctl.reload_failure = None;
        let applied = rivulet_control::ConfigChange {
            generation: generation.0,
            source: Some(origin.source),
            actor: origin.actor.clone(),
            account: origin.account.clone(),
            from_device: from_device(),
        };
        let source = origin.source;
        self.record_history(ctl, &next, plan, origin);
        self.reconcile_selectors(&next);
        self.sync_remotes(&next.config, &ctl.rule_sets, prefetched_rules);
        self.publish(Event::ConfigApplied(applied));
        if matches!(
            source,
            HistorySource::ManagedUpdate
                | HistorySource::FollowUpdate
                | HistorySource::Write
                | HistorySource::Rollback
                | HistorySource::Takeover
        ) && self
            .env
            .options
            .config_file
            .as_ref()
            .is_some_and(|p| p.with_file_name("profiles").is_dir())
        {
            self.publish(Event::ProfileListChanged(rivulet_control::types::Empty {}));
        }
        self.announce_managed_pending(ctl.layers.file.managed.as_ref());
        for tag in changed_sets {
            self.warn_partial_rule_set(&tag, &next.sets);
        }
        self.announce_rebuilds(rebuilt);
        let turned = if policy == FlowPolicy::Keep {
            BTreeSet::new()
        } else {
            self.turned(&current, &next)
        };
        drop(current);
        if policy == FlowPolicy::Drain {
            for old in &replaced {
                old.draining
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
        let ids: BTreeSet<u64> = replaced.iter().map(|i| i.id).collect();
        self.enforce(policy, FlowEndReason::Reload, |f| {
            f.uses_any(&ids) || turned.contains(&f.id)
        });
        Ok(generation.0)
    }

    /// Records `snapshot`, with `ctl.layers` under it, as the newest
    /// generation: what it changed from the last retained one, then the
    /// history kept to its rule (`crate::history`) and limit, and saved.
    pub(crate) fn record_history(
        &self,
        ctl: &mut ControlState,
        snapshot: &Snapshot,
        plan: Plan,
        origin: Origin,
    ) {
        self.record_history_with(ctl, snapshot, plan, origin, &[]);
    }

    /// [`Self::record_history`] with changes known besides what the
    /// comparison finds.
    pub(crate) fn record_history_with(
        &self,
        ctl: &mut ControlState,
        snapshot: &Snapshot,
        plan: Plan,
        origin: Origin,
        known: &[rivulet_control::types::HistoryLayer],
    ) {
        // `device.set` changes the device settings even when the generation
        // before it did not record them.
        let device_set = (origin.source == HistorySource::Device)
            .then_some(rivulet_control::types::HistoryLayer::Device);
        let made = Made {
            source: Some(origin.source),
            actor: origin.actor.clone(),
            account: origin.account.clone(),
            from_device: from_device(),
            brought: brought(&snapshot.effective),
        };
        let mut retained = history_entry(snapshot, &ctl.layers, plan, origin);
        if let Some(profile) = ctl.layers.profile() {
            // A version made by this change is the generation it makes.
            let before = snapshot.generation.0.saturating_sub(1);
            if let Some(recorded) = self.keep_version(profile, before, &ctl.layers.file, made) {
                retained.version = Some(recorded.id);
                retained.entry.rule_notes = recorded.rule_notes;
            }
        }
        crate::history::describe(ctl.history.back(), &mut retained);
        for layer in known.iter().chain(&device_set) {
            if !retained.entry.changed.contains(layer) {
                retained.entry.changed.push(*layer);
            }
        }
        ctl.history.push_back(retained);
        crate::history::collapse(&mut ctl.history);
        let limit = self.env.options.history_limit.max(1);
        while ctl.history.len() > limit {
            crate::history::evict(&mut ctl.history);
        }
        if let Some(last) = ctl.history.back_mut() {
            let extra = (last.folded.len() + 1).saturating_sub(limit);
            last.folded.drain(..extra);
        }
        self.save_history(ctl);
    }

    pub(crate) fn save_history(&self, ctl: &ControlState) {
        if !self.is_retired()
            && self.env.can_save(crate::state::HISTORY_FILE)
            && let Err(e) = store_history(&self.env.options.state_dir, &ctl.history)
        {
            self.save_failed(rivulet_control::StateStore::ConfigHistory, e);
        }
    }

    /// The versions of the configurations.
    pub(crate) fn versions(&self) -> Versions<'_> {
        let options = &self.env.options;
        Versions::new(
            &options.state_dir,
            &self.env.registry,
            options.history_limit,
        )
        .protect(&self.env.read_only)
    }

    /// The generation a change makes: after the one in effect, and after
    /// every version of the configuration it puts in effect.
    fn next_generation(&self, layers: &Layers) -> Result<Generation, EngineError> {
        let last = layers
            .profile()
            .and_then(|profile| self.versions().last(profile).ok())
            .unwrap_or_default();
        let current = self.snapshot.load().generation;
        Generation(current.0.max(last))
            .next()
            .ok_or(EngineError::Exhausted)
    }

    /// Keeps what a configuration's file holds as a version of it, after
    /// the generation `after`. Returns the version it is.
    pub(crate) fn keep_version(
        &self,
        profile: &str,
        after: u64,
        file: &layers::FileLayer,
        made: Made,
    ) -> Option<crate::versions::Recorded> {
        if self.is_retired() {
            return None;
        }
        let kept = self.versions().record(profile, after, file, made);
        kept.unwrap_or_else(|e| {
            self.save_failed(rivulet_control::StateStore::ConfigHistory, e);
            None
        })
    }

    /// Re-reads the rule sets and the files components use for the current
    /// configuration and swaps in a snapshot under the same generation:
    /// both tables recompiled, the DNS groups whose `accept` condition uses
    /// a changed set rebuilt, and the components whose files changed
    /// rebuilt. Returns whether anything changed. On failure nothing
    /// changes, and the failure is announced as a warning unless it repeats
    /// the previous one.
    pub(crate) async fn reload_files(&self, ctl: &mut ControlState) -> Result<bool, EngineError> {
        self.reload_with(ctl, None).await
    }

    pub(crate) async fn reload_with(
        &self,
        ctl: &mut ControlState,
        verified: Option<rulesets::Verified>,
    ) -> Result<bool, EngineError> {
        let current = self.snapshot.load_full();
        let base = current.base_dir.as_deref();
        // A component can read a whole certificate into memory. Do not
        // overlap that allocation with a newly parsed set on a limited host.
        let verified =
            verified.filter(|_| self.env.options.memory_limit.is_none() || ctl.files.is_empty());
        let read = async {
            let used = files::read(&current.config, &self.env.registry, base)
                .await
                .map_err(|e| (EngineError::Policy(files::describe(&e)), None))?;
            let compiled = rulesets::Loaded::read_with(
                &current.config,
                self.env.rule_sets(base, Some((&ctl.rule_sets, &current))),
                verified,
            )
            .await
            .and_then(|loaded| loaded.compile(&current.config))
            .map_err(|e| (EngineError::Policy(e.message), e.rule_set))?;
            Ok::<_, (EngineError, _)>((used, compiled))
        };
        let (used, compiled) = match read.await {
            Ok(read) => read,
            Err((e, rule_set)) => return Err(self.reload_failed(ctl, e, rule_set)),
        };
        let changed_sets = compiled.changed(&ctl.rule_sets, &current.config, &current.config);
        let changed_files = files::changes(&used, &ctl.files);
        if changed_sets.is_empty() && changed_files.is_empty() {
            ctl.rule_sets = compiled.files;
            ctl.files = used;
            ctl.reload_failure = None;
            return Ok(false);
        }
        let forced = engine_forced(
            &self.env.registry,
            &current,
            &current.config,
            &changed_sets,
            changed_files,
        );
        let prepared = self
            .env
            .engine_rebuilds(&current.effective, &current, None, &forced)
            .and_then(|rebuilt| {
                let components = self.env.prepare(
                    &current.effective,
                    Some(&current),
                    &forced,
                    current.tun.as_ref(),
                    &current.base_dialer,
                    &compiled.sets,
                    base,
                    &current.config,
                    &Renames::default(),
                )?;
                Ok((rebuilt, components))
            });
        let (rebuilt, components) = match prepared {
            Ok(p) => p,
            Err(e) => return Err(self.reload_failed(ctl, e, None)),
        };
        ctl.rule_sets = compiled.files;
        ctl.files = used;
        ctl.reload_failure = None;
        let dns = self.env.build_dns(
            &current.config,
            &components,
            compiled.dns.clone(),
            compiled.route.clone(),
        );
        let next = Arc::new(Snapshot {
            tun: current.tun.clone(),
            generation: current.generation,
            device_since: current.device_since,
            config: current.config.clone(),
            effective: current.effective.clone(),
            sets: compiled.sets,
            components,
            route_table: compiled.route,
            dns_table: compiled.dns,
            rule_sets_revision: current.rule_sets_revision + 1,
            rule_set_entries: compiled.entries.clone(),
            rule_hits: current.rule_hits.clone(),
            dns,
            strategy: current.strategy,
            base_dialer: current.base_dialer.clone(),
            base_dir: current.base_dir.clone(),
            layers: current.layers.clone(),
        });
        self.switch(&current, &next, false, &Renames::default());
        // Rule sets only change answers of the DNS groups that accept by them.
        self.flush_dns(
            forced
                .0
                .into_iter()
                .filter(|(id, reason)| {
                    id.kind == ComponentKind::DnsServer
                        && reason.details.code
                            == rivulet_core::reason::ReasonCode::ComponentRuleSetChanged
                })
                .map(|(id, _)| id.tag),
        );
        for tag in changed_sets {
            self.publish(Event::RuleSetUpdated(tag.to_string()));
            self.warn_partial_rule_set(&tag, &next.sets);
        }
        self.announce_rebuilds(rebuilt);
        Ok(true)
    }

    /// Announces each component rebuilt beyond the diff with `component_rebuilt`.
    fn announce_rebuilds(&self, rebuilt: Vec<(ComponentId, RebuildCause)>) {
        for rebuild in rebuilt {
            self.publish(Event::ComponentRebuilt(to_rebuild(rebuild)));
        }
    }

    /// Announces a reload failure unless it repeats the last one, and
    /// returns it: as `rule_set_failed` when it names a rule set (logged as
    /// a warning), as a `warning` otherwise.
    fn reload_failed(
        &self,
        ctl: &mut ControlState,
        error: EngineError,
        rule_set: Option<(Tag, rivulet_control::RuleSetErrorKind)>,
    ) -> EngineError {
        let message = error.to_string();
        if ctl.reload_failure.as_ref() != Some(&message) {
            if let Some((tag, category)) = rule_set {
                // A remote rule set reads its cache file, which a failed
                // download never replaces, so only local files get here.
                self.publish(Event::RuleSetFailed(rivulet_control::RuleSetFailure {
                    tag: tag.to_string(),
                    category,
                    error: message.clone(),
                    details: Some(match category {
                        rivulet_control::RuleSetErrorKind::Read => Reason::resource_read(),
                        _ => Reason::rule_set_invalid_content(),
                    }),
                    fallback: rivulet_control::RuleSetFallback::Previous,
                    next_attempt_ms: None,
                }));
            } else {
                self.publish(Event::ConfigProblem(
                    rivulet_control::ConfigProblem::FilesNotReloaded {
                        error: message.clone(),
                    },
                ));
            }
            ctl.reload_failure = Some(message);
        }
        error
    }
}

/// The wire form of a component rebuilt for `reason`.
fn to_rebuild((id, reason): (ComponentId, RebuildCause)) -> Rebuild {
    Rebuild {
        kind: serde_json::to_value(id.kind)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default(),
        tag: id.tag.to_string(),
        reason: reason.message,
        details: Some(reason.details),
    }
}

/// Whether `new` reuses the resource `old` offers through
/// [`Inbound::handoff`]: a replacement that takes it over offers the same
/// allocation in turn.
fn took_over(old: &Arc<dyn Inbound>, new: &Instance) -> bool {
    match (old.handoff(), new.inbound().and_then(|i| i.handoff())) {
        (Some(old), Some(new)) => Arc::ptr_eq(&old, &new),
        _ => false,
    }
}

/// Reloads local files (rule sets, subscriptions, hosts and component files).
/// The system reports changes to them ([`crate::watch::FileWatch`]); where
/// it cannot, they are checked every `period`. Without local files it does not wake up until the
/// configuration changes: remote rule sets reload themselves after each
/// download.
pub(crate) async fn follow_files(engine: Weak<Inner>, period: Duration) {
    /// A save is often several writes: look once they settled.
    const SETTLE: Duration = Duration::from_millis(50);
    let Some((changed, stop)) = engine
        .upgrade()
        .map(|i| (i.snapshot_changed.clone(), i.env.root.clone()))
    else {
        return;
    };
    let mut watch = Watch::new(&engine);
    // Look once the files are followed: they may have changed before (at
    // startup, after a reload), with nothing to report.
    let mut look = true;
    loop {
        let files = {
            let Some(inner) = engine.upgrade() else {
                return;
            };
            let ctl = inner.control.lock().await;
            let snapshot = inner.snapshot.load();
            let hosts = inner
                .env
                .system_hosts_path
                .as_ref()
                .filter(|_| snapshot.dns.options().system_hosts.is_some());
            local_files(&inner, &ctl)
                .into_iter()
                .map(|print| print.path)
                .chain(ctl.subscriptions.values().filter_map(|e| e.path.clone()))
                .chain(hosts.cloned())
                .collect::<Vec<_>>()
        };
        let any = !files.is_empty();
        let watching = any && watch.follow(&engine, &files);
        if look {
            look = false;
            let Some(inner) = engine.upgrade() else {
                return;
            };
            let mut ctl = inner.control.lock().await;
            // Handed over: the new process follows the files.
            if !inner.is_retired() {
                inner.reload_system_hosts().await;
                if rulesets::stale(&local_files(&inner, &ctl)) {
                    let _ = inner.reload_files(&mut ctl).await;
                }
                inner.queue_subscriptions(
                    &mut ctl.subscriptions,
                    subscriptions::Entry::local_changed,
                );
            }
            continue;
        }
        tokio::select! {
            () = stop.cancelled() => return,
            () = changed.notified() => {}
            seen = watch.changed(), if watching => {
                if seen {
                    tokio::time::sleep(SETTLE).await;
                }
            }
            () = tokio::time::sleep(period), if any && !watching => {}
        }
        look = true;
    }
}

/// The system's reports of file changes for [`follow_files`]; none once
/// they failed, and the files are polled instead.
struct Watch {
    sys: Option<crate::watch::FileWatch>,
}
impl Watch {
    fn new(engine: &Weak<Inner>) -> Self {
        let sys = crate::watch::FileWatch::new()
            .map_err(|e| Self::give_up(engine, &e))
            .ok();
        Self { sys }
    }
    fn give_up(engine: &Weak<Inner>, error: &std::io::Error) {
        if let Some(inner) = engine.upgrade() {
            inner.log(rivulet_control::types::LogLevel::Info, || {
                format!(
                    "local files are checked for changes periodically: cannot follow them ({error})"
                )
            });
        }
    }
    /// Follows `files`; false when the system cannot.
    fn follow(&mut self, engine: &Weak<Inner>, files: &[PathBuf]) -> bool {
        if let Some(sys) = &mut self.sys {
            if let Err(e) = sys.watch(files) {
                Self::give_up(engine, &e);
                self.sys = None;
                return false;
            }
            return true;
        }
        false
    }
    /// The next reported change: true, or false when the reports stopped.
    async fn changed(&mut self) -> bool {
        if let Some(sys) = &mut self.sys {
            if sys.changed().await.is_ok() {
                return true;
            }
            self.sys = None;
            return false;
        }
        std::future::pending().await
    }
}

/// Wakes the schedules that go by the wall clock (remote rule sets,
/// overlay expiry) whenever it is set, so they need not look once a minute
/// ([`Inner::clock_watched`]). Where the system does not report it, they
/// keep looking.
pub(crate) fn watch_clock(inner: &Arc<Inner>) {
    match crate::watch::ClockSet::new() {
        Ok(mut clock) => {
            inner
                .clock_watched
                .store(true, std::sync::atomic::Ordering::Relaxed);
            let engine = Arc::downgrade(inner);
            let stop = inner.env.root.clone();
            tokio::spawn(async move {
                loop {
                    let set = tokio::select! {
                        () = stop.cancelled() => return,
                        set = clock.changed() => set,
                    };
                    let Some(inner) = engine.upgrade() else {
                        return;
                    };
                    if let Err(e) = set {
                        inner
                            .clock_watched
                            .store(false, std::sync::atomic::Ordering::Relaxed);
                        inner.log(rivulet_control::types::LogLevel::Info, || {
                            format!("the wall clock is checked once a minute: {e}")
                        });
                        inner.remotes_changed.notify_one();
                        inner.overlays_changed.notify_one();
                        return;
                    }
                    inner.log(rivulet_control::types::LogLevel::Info, || {
                        "the wall clock was set; checking the schedules again".into()
                    });
                    inner.remotes_changed.notify_one();
                    inner.overlays_changed.notify_one();
                }
            });
        }
        Err(e) => {
            // Nothing is wrong where the system never reports it.
            let level = if e.kind() == std::io::ErrorKind::Unsupported {
                rivulet_control::types::LogLevel::Debug
            } else {
                rivulet_control::types::LogLevel::Info
            };
            inner.log(level, || {
                format!("the wall clock is checked once a minute: cannot follow it ({e})")
            });
        }
    }
}

/// The local files behind the configuration in effect: local rule sets
/// and the files components use, not the cache files of remote rule sets.
fn local_files(inner: &Inner, ctl: &ControlState) -> Vec<Fingerprint> {
    let snapshot = inner.snapshot.load();
    let sets = &snapshot.config.route().rule_sets;
    ctl.rule_sets
        .iter()
        .filter(|(tag, _)| {
            sets.get(*tag).is_none_or(|set| {
                !matches!(set.source, rivulet_config::rules::RuleSetSource::Remote(_))
            })
        })
        .map(|(_, print)| print)
        .chain(ctl.files.values().flatten().map(|p| &p.print))
        .cloned()
        .collect()
}

/// Removes overlays when they expire: sleeps until the earliest expiry
/// (rescheduled whenever `changed` is signalled, which a resume and the
/// wall clock being set do, and at least once a minute while one is
/// pending where the clock is not followed), then applies
/// the remaining layers. Without overlays it only waits for `changed`.
/// A failed apply is retried after a pause and reported once per distinct
/// failure. Ends when `stop` is cancelled or the engine is gone.
pub(crate) async fn expire_overlays(
    engine: Weak<Inner>,
    changed: Arc<tokio::sync::Notify>,
    stop: CancellationToken,
) {
    const LONGEST_MS: u64 = 60_000;
    const RETRY_MS: u64 = 5_000;
    let mut retry_at = 0;
    let mut failure: Option<String> = None;
    loop {
        let next = {
            let Some(inner) = engine.upgrade() else {
                return;
            };
            let mut ctl = inner.control.lock().await;
            inner.expire_agent_changes(&mut ctl);
            // What agents changed is listed for a while only.
            (ctl.layers.next_expiry(), ctl.agents.next_expiry())
        };
        let (next, listed) = next;
        let now = now_ms();
        let due = next.map(|t| t.max(retry_at));
        if let Some(due) = due
            && due <= now
        {
            let Some(inner) = engine.upgrade() else {
                return;
            };
            if inner.env.root.is_cancelled() {
                return;
            }
            let mut ctl = inner.control.lock().await;
            // Handed over: the new process removes them.
            if inner.is_retired() {
                drop(ctl);
                tokio::select! {
                    () = changed.notified() => {}
                    () = stop.cancelled() => return,
                }
                continue;
            }
            match inner.expire(&mut ctl).await {
                Ok(()) => failure = None,
                Err(e) => {
                    let message = e.to_string();
                    if failure.as_ref() != Some(&message) {
                        inner.publish(Event::ConfigProblem(
                            rivulet_control::ConfigProblem::ExpiryFailed {
                                error: message.clone(),
                            },
                        ));
                        failure = Some(message);
                    }
                    retry_at = now + RETRY_MS;
                }
            }
            continue;
        }
        // Without an expiry there is nothing to wait for but a change.
        let watched = engine
            .upgrade()
            .is_some_and(|i| i.clock_watched.load(std::sync::atomic::Ordering::Relaxed));
        let next = due.into_iter().chain(listed).min();
        let wait = next.map(|d| {
            let left = d.saturating_sub(now);
            if watched { left } else { left.min(LONGEST_MS) }
        });
        tokio::select! {
            () = tokio::time::sleep(Duration::from_millis(wait.unwrap_or(0))), if wait.is_some() => {}
            () = changed.notified() => {}
            () = stop.cancelled() => return,
        }
    }
}

/// Who makes a change: the actor a request named, and the account logged
/// in over HTTP when the change comes through one.
#[derive(Clone, Debug, Default)]
pub(crate) struct Actor {
    pub name: Option<String>,
    pub account: Option<String>,
}
impl From<Option<String>> for Actor {
    fn from(name: Option<String>) -> Self {
        Self {
            name,
            account: None,
        }
    }
}
impl Actor {
    /// Whoever asked for what this task does now.
    pub fn requested() -> Self {
        let rivulet_control::Requester { actor, account, .. } =
            rivulet_control::Requester::current();
        Self {
            name: actor,
            account,
        }
    }
    pub fn new(name: &Option<String>, account: &Option<String>) -> Self {
        Self {
            name: name.clone(),
            account: account.clone(),
        }
    }
}

/// Who made a change and how, as the history records it.
#[derive(Debug)]
pub(crate) struct Origin {
    pub actor: Option<String>,
    pub account: Option<String>,
    pub source: HistorySource,
    /// Overlays the change dropped because they no longer applied.
    pub invalidated: Vec<OverlayInvalidation>,
}
