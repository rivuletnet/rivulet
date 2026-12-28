//! The engine side of the control protocol.
use crate::engine::ControlGuard;
use crate::engine::{Engine, EngineError};
use crate::snapshot::Role;
use crate::timeline::Line;
use rivulet_control::{
    ErrorCode, Event, EventKind, EventSubscription, FlowEndReason, Handler, Origin, RpcError,
    methods::{Reply, Request},
    types::{
        CloseSelection, Closed, ComponentStatus, ConfigFact, ConfigFacts, ConfigPage, DaemonInfo,
        Empty, Flow, FlowList, FlowPage, FlowScope, FlowSessionTrace, FlowSort, GroupKind,
        GroupStatus, InsightTimeline, InsightTimelineQuery, Listener, Preview, RuntimeState, Stats,
        TailscaleStatus, Version,
    },
};
use rivulet_core::{component::ComponentKind, reason::Reason};
use std::sync::atomic::Ordering;

/// Installation and handover are available only on hosts with the matching hook.
fn features(engine: &Engine) -> Vec<String> {
    use rivulet_control::methods::{DaemonUpdate, DaemonUpgrade, Method, NAMES, UpdateInstall};
    let inner = &engine.inner;
    NAMES
        .iter()
        .filter(|name| inner.upgrade_hook.get().is_some() || **name != DaemonUpgrade::NAME)
        .filter(|name| inner.update_hook.get().is_some() || **name != DaemonUpdate::NAME)
        .filter(|name| inner.updates.can_install() || **name != UpdateInstall::NAME)
        .map(|name| (*name).into())
        .collect()
}

/// An endpoint and its tag.
type NamedEndpoint = (
    String,
    std::sync::Arc<dyn rivulet_core::component::Endpoint>,
);

/// Configuration type of the Tailscale endpoint.
pub(crate) const TAILSCALE: &str = "tailscale";
/// Configuration type of the WireGuard endpoint.
const WIREGUARD: &str = "wireguard";

/// What `state.get` shows of a WireGuard endpoint besides its status: the
/// bound port and the peers, from the state it reports.
fn wireguard_status(
    instance: &crate::snapshot::Instance,
) -> (
    Option<u16>,
    Option<Vec<rivulet_control::types::EndpointPeer>>,
) {
    #[derive(serde::Deserialize)]
    struct Report {
        listen_port: Option<u16>,
        peers: Vec<rivulet_control::types::EndpointPeer>,
    }
    match &instance.role {
        Role::Endpoint(endpoint) if instance.protocol == WIREGUARD => endpoint
            .status()
            .and_then(|value| serde_json::from_value::<Report>(value).ok())
            .map_or((None, None), |r| (r.listen_port, Some(r.peers))),
        _ => (None, None),
    }
}

/// The `tailscale.status` item of an endpoint, from the state it reports.
pub(crate) fn tailscale_status(
    env: &crate::engine::Env,
    tag: &str,
    endpoint: &dyn rivulet_core::component::Endpoint,
) -> Option<TailscaleStatus> {
    let mut value = endpoint.status()?;
    value["name"] = serde_json::Value::String(tag.to_owned());
    let mut status: TailscaleStatus = serde_json::from_value(value).ok()?;
    status.kernel_decision = env.kernel_decision(&format!(
        "endpoints.{}.control_route",
        crate::facts::segment(tag)
    ));
    status.details = status.error.as_ref().map(|_| Reason::tailscale_failed());
    Some(status)
}

fn share_error(e: rivulet_core::share::ShareError) -> EngineError {
    use rivulet_core::share::ShareErrorKind;
    match e.kind {
        ShareErrorKind::NotFound => EngineError::NotFound(e.message),
        ShareErrorKind::Invalid => EngineError::InvalidRequest(e.message),
        ShareErrorKind::Unavailable => EngineError::Unsupported(e.message),
        ShareErrorKind::Io => EngineError::Io(std::io::Error::other(e.message)),
    }
}

fn no_file() -> EngineError {
    EngineError::InvalidRequest("no file was passed with the request".into())
}

/// The control event of a file sharing event of endpoint `tag`.
pub(crate) fn share_event(
    tag: &str,
    event: rivulet_core::share::ShareEvent,
) -> rivulet_control::Event {
    use rivulet_control::types::{TaildropReceived, TaildropSendState, TaildropSending};
    use rivulet_core::share::{SendState, ShareEvent};
    match event {
        ShareEvent::Received { name, size, from } => {
            rivulet_control::Event::TaildropReceived(TaildropReceived {
                tag: tag.to_owned(),
                name,
                size,
                from,
            })
        }
        ShareEvent::Sending(p) => rivulet_control::Event::TaildropSending(TaildropSending {
            tag: tag.to_owned(),
            id: p.id,
            target: p.target,
            name: p.name,
            size: p.size,
            sent: p.sent,
            state: match p.state {
                SendState::Sending => TaildropSendState::Sending,
                SendState::Done => TaildropSendState::Done,
                SendState::Failed => TaildropSendState::Failed,
                SendState::Canceled => TaildropSendState::Canceled,
            },
            details: p.error.as_ref().map(|_| Reason::taildrop_failed()),
            error: p.error,
        }),
    }
}

pub(crate) fn kind_name(kind: rivulet_core::component::ComponentKind) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// The modes worth offering for `mode.set`: the default one, those the
/// route and DNS rules mention and the current one, ordered `rule`,
/// `global`, `direct`, then the rest by name.
pub(crate) fn modes(config: &rivulet_config::Config, current: &str) -> Vec<String> {
    use rivulet_config::rules::{Condition, Matcher};
    fn visit(c: &Condition, found: &mut std::collections::BTreeSet<String>) {
        match c {
            Condition::Field(Matcher::Mode(names)) => found.extend(names.iter().cloned()),
            Condition::Field(_) => {}
            Condition::All(v) | Condition::Any(v) => v.iter().for_each(|c| visit(c, found)),
            Condition::Not(c) => visit(c, found),
        }
    }
    let mut found = std::collections::BTreeSet::new();
    for rule in config
        .route()
        .policy
        .rules
        .iter()
        .chain(&config.dns().policy.rules)
    {
        visit(&rule.condition, &mut found);
    }
    found.insert(crate::DEFAULT_MODE.to_owned());
    found.insert(current.to_owned());
    const FIRST: [&str; 3] = ["rule", "global", "direct"];
    let mut modes: Vec<String> = FIRST
        .iter()
        .filter(|m| found.contains(**m))
        .map(|m| (*m).to_owned())
        .collect();
    modes.extend(found.into_iter().filter(|m| !FIRST.contains(&m.as_str())));
    modes
}

fn page(engine: &Engine, page: &FlowPage) -> (Vec<std::sync::Arc<crate::flows::FlowEntry>>, u64) {
    let mut all = engine.inner.flows.filtered(&page.filter);
    let total = all.len() as u64;
    if page.sort == FlowSort::Rate {
        // Read each rate once: it changes while sorting.
        let mut keyed: Vec<_> = all
            .into_iter()
            .map(|f| {
                let r = f.rate();
                (r.uploaded_bytes.saturating_add(r.downloaded_bytes), f)
            })
            .collect();
        // Stable, so equal rates stay in ID order.
        keyed.sort_by_key(|(rate, _)| std::cmp::Reverse(*rate));
        all = keyed.into_iter().map(|(_, f)| f).collect();
    }
    let flows = all
        .into_iter()
        .skip(usize::try_from(page.offset).unwrap_or(usize::MAX))
        .take(page.limit as usize)
        .collect();
    (flows, total)
}

fn range_needs_closed() -> EngineError {
    EngineError::InvalidRequest("since_ms and until_ms only apply to closed flows".into())
}

fn rate_sort_needs_active() -> EngineError {
    EngineError::InvalidRequest("only active flows can be sorted by rate".into())
}

impl Engine {
    /// Where the running inbounds and endpoints accept clients.
    fn listeners(&self) -> Vec<Listener> {
        self.snapshot()
            .components
            .iter()
            .filter_map(|(id, instance)| {
                let inbound = instance.inbound()?;
                Some(Listener {
                    kind: kind_name(id.kind),
                    tag: id.tag.to_string(),
                    protocol: instance.protocol.clone(),
                    addresses: inbound
                        .local_addrs()
                        .iter()
                        .map(ToString::to_string)
                        .collect(),
                })
            })
            .collect()
    }
    fn runtime_state(&self) -> RuntimeState {
        let snapshot = self.snapshot();
        let mut selectors = std::collections::BTreeMap::new();
        let subscriptions = crate::nodes::of(&snapshot.effective);
        let whole = crate::nodes::Whole::of(&subscriptions);
        let groups = snapshot
            .components
            .values()
            .filter_map(|instance| {
                let mut status = match &instance.role {
                    Role::Selector(selector) => {
                        let current = selector.current();
                        let tcp = current.as_ref().map(|(tag, _)| tag.to_string());
                        if let Some(member) = &tcp {
                            selectors.insert(selector.tag.to_string(), member.clone());
                        }
                        GroupStatus {
                            kind: GroupKind::Selector,
                            manual: true,
                            members: selector.members.iter().map(|m| m.0.to_string()).collect(),
                            subscriptions: Vec::new(),
                            tcp,
                            udp: selector
                                .udp_member(current.as_ref())
                                .map(|(tag, _)| tag.to_string()),
                            last_probe_ms: None,
                            in_use: !self
                                .inner
                                .flows
                                .select(|flow| flow.uses_instance(instance.id))
                                .is_empty(),
                        }
                    }
                    Role::AutoGroup(group) => group.status(),
                    _ => return None,
                };
                whole.fold(&mut status);
                Some((instance.component.tag.to_string(), status))
            })
            .collect();
        let components = snapshot
            .components
            .iter()
            .filter_map(|(id, instance)| {
                let (listen_port, peers) = wireguard_status(instance);
                let status = self.inner.status(instance);
                if id.kind == ComponentKind::Outbound
                    && status == crate::engine::ACTIVE
                    && whole.has(id.tag.as_str())
                {
                    return None;
                }
                Some(ComponentStatus {
                    kernel_decision: match id.kind {
                        ComponentKind::Endpoint => self.inner.env.kernel_decision(&format!(
                            "endpoints.{}.control_route",
                            crate::facts::segment(id.tag.as_str())
                        )),
                        ComponentKind::DnsServer => self.inner.env.kernel_decision(&format!(
                            "dns.servers.{}.route",
                            crate::facts::segment(id.tag.as_str())
                        )),
                        _ => None,
                    },
                    kind: kind_name(id.kind),
                    tag: id.tag.to_string(),
                    status,
                    listen_port,
                    peers,
                })
            })
            .collect();
        let mode = self.mode();
        RuntimeState {
            modes: modes(&snapshot.config, &mode),
            mode,
            selectors,
            components,
            subscriptions,
            groups,
            latency: self.inner.latency.results(),
        }
    }
    /// The Tailscale endpoints, by tag, optionally only `tag`.
    fn tailscale_endpoints(&self, tag: Option<&str>) -> Result<Vec<NamedEndpoint>, EngineError> {
        let endpoints: Vec<_> = self
            .snapshot()
            .components
            .values()
            .filter(|i| i.protocol == TAILSCALE)
            .filter_map(|i| match &i.role {
                Role::Endpoint(e) => Some((i.component.tag.to_string(), e.clone())),
                _ => None,
            })
            .filter(|(t, _)| tag.is_none_or(|tag| tag == t))
            .collect();
        if let Some(tag) = tag
            && endpoints.is_empty()
        {
            return Err(EngineError::NotFound(format!("tailscale endpoint '{tag}'")));
        }
        Ok(endpoints)
    }
    /// The file sharing of the Tailscale endpoint `tag`, or of the only
    /// one when `tag` is `None`.
    fn file_share(
        &self,
        tag: Option<&str>,
    ) -> Result<(String, std::sync::Arc<dyn rivulet_core::share::FileShare>), EngineError> {
        let mut endpoints = self.tailscale_endpoints(tag)?;
        let (tag, endpoint) = match endpoints.len() {
            0 => {
                return Err(EngineError::NotFound(
                    "no tailscale endpoint is configured".into(),
                ));
            }
            1 => endpoints.pop().expect("one endpoint"),
            _ => {
                return Err(EngineError::InvalidRequest(
                    "several tailscale endpoints: name one with tag".into(),
                ));
            }
        };
        let share = endpoint.files().ok_or_else(|| {
            EngineError::Unsupported(format!("tailscale endpoint '{tag}' does not share files"))
        })?;
        Ok((tag, share))
    }
    fn memory_estimates(&self) -> rivulet_control::types::MemoryEstimates {
        let snapshot = self.snapshot();
        let inner = &self.inner;
        let tailscale = snapshot
            .components
            .values()
            .filter_map(|instance| match &instance.role {
                Role::Endpoint(endpoint) if instance.protocol == TAILSCALE => {
                    Some(endpoint.estimated_bytes())
                }
                _ => None,
            })
            .sum::<usize>();
        let pool = inner.fake_pool(&snapshot);
        let mut fakeip = pool.estimated_bytes();
        if !std::sync::Arc::ptr_eq(pool, &inner.env.network.fakeip) {
            fakeip += inner.env.network.fakeip.estimated_bytes();
        }
        rivulet_control::types::MemoryEstimates {
            process: crate::memory::process_memory(),
            dns_answers: inner.env.dns_cache.estimated_bytes() as u64,
            dns_reverse: inner.env.reverse.estimated_bytes() as u64,
            fakeip: fakeip as u64,
            rule_sets: snapshot.sets.values().map(|s| s.memory() as u64).sum(),
            history: (inner.ledger.estimated_bytes() + inner.insight.estimated_bytes()) as u64,
            flow_records: (inner.recent.estimated_bytes()
                + inner.flows.len() * size_of::<crate::flows::FlowEntry>())
                as u64,
            tailscale: tailscale as u64,
        }
    }
    fn stats(&self, memory: bool) -> Stats {
        // Outbounds that dial: selectors count toward their members, and
        let (total, outbounds) = self.inner.ledger.outbound_stats(&self.inner.flows);
        let (process_lookups, process_lookup_failures, process_lookup_batches) =
            self.inner.process_lookup.counts();
        Stats {
            quic_udp_batch_fallbacks: rivulet_transport::quic::udp_batch_fallbacks(),
            utun_batch_fallbacks: rivulet_tun::utun_batch_fallbacks(),
            process_lookups,
            process_lookup_failures,
            process_lookup_batches,
            uploaded_bytes: total.uploaded_bytes,
            downloaded_bytes: total.downloaded_bytes,
            active_flows: self.inner.flows.len() as u64,
            own_flows: self.inner.flows.select(|f| f.by_kernel()).len() as u64,
            outbounds,
            rejected_flows: self.inner.rejected.load(Ordering::Relaxed),
            reclaimed_flows: self.inner.reclaimed.load(Ordering::Relaxed),
            dropped_flows: self.inner.dropped.load(Ordering::Relaxed),
            unsupported_flows: self.inner.unsupported.load(Ordering::Relaxed),
            resident_bytes: crate::memory::resident_bytes(),
            memory_estimates: memory.then(|| self.memory_estimates()),
            retried_flows: self.inner.retried.load(Ordering::Relaxed),
            tasks: tokio::runtime::Handle::current()
                .metrics()
                .num_alive_tasks() as u64,
            buffer_pool: Some(self.inner.pool_keeper.stats()),
        }
    }
    /// The configuration a request names, unless it is the one in use.
    async fn other(&self, name: Option<&str>) -> Result<Option<String>, EngineError> {
        self.inner.other(&*self.inner.control.lock().await, name)
    }
    async fn serve(&self, request: Request, guard: ControlGuard) -> Result<Reply, EngineError> {
        Ok(match request {
            Request::DaemonInfoMethod(_) => {
                let snapshot = self.snapshot();
                let file = &snapshot.layers.file;
                let (network, network_resolving) = self.inner.current_network();
                Reply::DaemonInfoMethod(DaemonInfo {
                    fakeip_grace_remaining_s: self.inner.env.capture.grace_remaining(),
                    profile: file
                        .profile
                        .as_ref()
                        .zip(file.path.as_ref())
                        .map(|(name, path)| rivulet_control::types::ProfileLocation {
                            name: name.clone(),
                            path: path.clone(),
                            base_dir: self
                                .inner
                                .env
                                .options
                                .config_dir
                                .as_ref()
                                .map(|dir| dir.to_string_lossy().into_owned()),
                        }),
                    locations: Some(Box::new(rivulet_control::types::DaemonLocations {
                        config_file: file.path.clone(),
                        state_dir: self.inner.env.options.state_dir.display().to_string(),
                        cache_dir: self.inner.env.options.cache_dir.display().to_string(),
                    })),
                    version: env!("CARGO_PKG_VERSION").into(),
                    build: self.inner.env.options.build.clone(),
                    handover_version: self
                        .inner
                        .upgrade_hook
                        .get()
                        .map(|_| crate::upgrade::VERSION),
                    started_at_ms: self.inner.started_at_ms,
                    active_since_ms: self.active_since(),
                    pid: std::process::id(),
                    previous: self.previous_process(),
                    generation: snapshot.generation().0,
                    features: features(self),
                    listeners: self.listeners(),
                    overlays: self.overlay_summary(),
                    service_catalog: None,
                    network,
                    network_resolving,
                    standby: crate::standby::on(snapshot.config()),
                    block_when_down: self.inner.block_status(),
                })
            }
            Request::DaemonUpgrade(request) => {
                if guard == ControlGuard::Locked
                    || rivulet_control::Requester::current().device.is_some()
                {
                    return Err(EngineError::Upgrade(
                        RpcError::new(
                            ErrorCode::Forbidden,
                            "upgrades are only available on the local control socket",
                        )
                        .with_reason(Reason::service_permission_denied()),
                    ));
                }
                let hook = self.inner.upgrade_hook.get().cloned().ok_or_else(|| {
                    EngineError::Upgrade(
                        RpcError::new(ErrorCode::Unsupported, "this daemon cannot upgrade itself")
                            .with_reason(Reason::service_upgrade_unsupported()),
                    )
                })?;
                Reply::DaemonUpgrade(
                    hook(self.clone(), request)
                        .await
                        .map_err(EngineError::Upgrade)?,
                )
            }
            Request::ProfileList(_) => Reply::ProfileList(self.profiles().await?),
            Request::ProfileRead(req) => Reply::ProfileRead(self.read_profile(&req.name).await?),
            Request::ProfileCreate(req) => {
                Reply::ProfileCreate(self.create_profile(req, guard).await?)
            }
            Request::ProfileWrite(req) => {
                self.write_profile(req, guard).await?;
                Reply::ProfileWrite(Empty {})
            }
            Request::ProfileDelete(req) => {
                self.delete_profile(&req.name).await?;
                Reply::ProfileDelete(Empty {})
            }
            Request::ProfileRename(req) => {
                self.rename_profile(req).await?;
                Reply::ProfileRename(Empty {})
            }
            Request::ProfileSwitch(req) => Reply::ProfileSwitch(Version {
                generation: self.switch_profile(req, guard).await?,
            }),
            Request::ConfigGet(query) => {
                let other = self.other(query.profile.as_deref()).await?;
                let mut view = match (query.generation, &other) {
                    (Some(generation), _) => {
                        self.version_view(query.profile.as_deref(), generation)
                            .await?
                    }
                    (None, Some(name)) => self.inner.stored()?.view(name).await?,
                    (None, None) => self.config_view(),
                };
                if other.is_none() && query.profile.is_some() && query.generation.is_none() {
                    view.subscriptions = crate::nodes::of(&self.inner.snapshot.load().effective);
                }
                Reply::ConfigGet(ConfigPage::new(view, query.offset))
            }
            Request::ManagedStatusMethod(query) => {
                Reply::ManagedStatusMethod(match self.other(query.profile.as_deref()).await? {
                    Some(name) => self.inner.stored()?.status(&name).await?,
                    None => self.inner.managed_status().await,
                })
            }
            Request::ManagedUpdate(query) => {
                Reply::ManagedUpdate(match self.other(query.profile.as_deref()).await? {
                    Some(name) => self.inner.update_other(&name, false).await?,
                    None => self.inner.update_managed_now().await?,
                })
            }
            Request::ConfigTakeover(request) => Reply::ConfigTakeover(Version {
                generation: self.takeover_guarded(&request, guard).await?,
            }),
            Request::ConfigHandBack(request) => Reply::ConfigHandBack(Version {
                generation: self.hand_back_guarded(&request, guard).await?,
            }),
            Request::ConfigHistory(query) => Reply::ConfigHistory(match &query.profile {
                Some(profile) => self.versions_of(profile).await?,
                None => self.history().await,
            }),
            Request::ConfigSchema(_) => Reply::ConfigSchema(rivulet_config::schema::schema()),
            Request::ObservationsList(_) => Reply::ObservationsList(self.inner.observations()),
            Request::AttentionList(_) => Reply::AttentionList(self.inner.attention_list()),
            Request::ConclusionsList(query) => {
                Reply::ConclusionsList(self.conclusions(query.all).await?)
            }
            Request::ObservationsClear(request) => {
                if !self.inner.clear_observation(request.id) {
                    return Err(EngineError::NotFound(format!("observation {}", request.id)));
                }
                Reply::ObservationsClear(Empty {})
            }
            Request::RouteHitsMethod(_) => Reply::RouteHitsMethod(self.snapshot().rule_hits.wire()),
            Request::RoutePreviewMethod(request) => {
                Reply::RoutePreviewMethod(self.inner.route_preview(&request).await?)
            }
            Request::RuleSetMatchMethod(request) => {
                Reply::RuleSetMatchMethod(self.inner.rule_set_match(&request.target).await?)
            }
            request @ (Request::LinkStatusMethod(_)
            | Request::LinkPairMethod(_)
            | Request::LinkCancelPairing(_)
            | Request::LinkJoinMethod(_)
            | Request::LinkRenameMethod(_)
            | Request::LinkRemove(_)
            | Request::LinkAllow(_)
            | Request::LinkAllowManage(_)
            | Request::LinkDisallow(_)
            | Request::LinkAllowFollow(_)
            | Request::LinkDisallowFollow(_)
            | Request::LinkQueryMethod(_)
            | Request::LinkChangeMethod(_)
            | Request::LinkProfiles(_)
            | Request::FollowStartMethod(_)
            | Request::FollowStatusMethod(_)
            | Request::FollowUpdate(_)
            | Request::FollowStop(_)) => self.link_request(request, guard).await?,
            Request::DomainRegistrable(request) => {
                if request.names.len() > 1000 {
                    return Err(EngineError::InvalidRequest(
                        "domain.registrable takes at most 1000 names".into(),
                    ));
                }
                Reply::DomainRegistrable(request.names.iter().map(|n| registrable(n)).collect())
            }
            Request::ConfigConvert(request) => Reply::ConfigConvert(
                rivulet_config::structure::convert(&request.config, &self.inner.env.registry)
                    .map_err(EngineError::Invalid)?,
            ),
            Request::ConfigImport(request) => {
                Reply::ConfigImport(self.import_config(request).await?)
            }
            Request::ConfigFactsMethod(query) => {
                let control = self.inner.control.lock().await;
                let snapshot = self.inner.snapshot.load_full();
                let facts = self.inner.running_facts(&control, &snapshot);
                let (facts, next) = facts_page(facts, query.offset);
                Reply::ConfigFactsMethod(ConfigFacts {
                    generation: snapshot.generation.0,
                    facts,
                    next,
                })
            }
            Request::ConfigPlan(request) => {
                Reply::ConfigPlan(fit_preview(self.inner.plan(&request).await?))
            }
            Request::ConfigWrite(write) => Reply::ConfigWrite(Version {
                generation: self.write_config_guarded(&write, guard).await?,
            }),
            Request::OverlayAdd(add) => {
                Reply::OverlayAdd(self.add_overlay_guarded(&add, guard).await?)
            }
            Request::CaptiveBypass(_) => {
                Reply::CaptiveBypass(self.captive_bypass_guarded(guard).await?)
            }
            Request::AgentChangesMethod(_) => Reply::AgentChangesMethod(self.agent_changes()),
            Request::AgentUndo(change) => Reply::AgentUndo(Version {
                generation: self.undo_agent(change.id, guard).await?,
            }),
            Request::OverlayList(_) => Reply::OverlayList(self.overlays()),
            Request::OverlayRemove(remove) => Reply::OverlayRemove(Version {
                generation: self.remove_overlay_guarded(&remove, guard).await?,
            }),
            Request::ConfigApply(apply) => {
                let generation = self
                    .apply_guarded(
                        apply.base_generation,
                        &apply.input,
                        apply.base_dir.as_deref().map(std::path::Path::new),
                        apply.connection_policy.map(Into::into),
                        crate::apply::Actor::new(&apply.actor, &apply.account),
                        guard,
                    )
                    .await?;
                Reply::ConfigApply(Version { generation })
            }
            Request::ConfigRollback(rollback) => {
                let generation = self
                    .rollback_guarded(
                        &rollback,
                        rollback.connection_policy.map(Into::into),
                        crate::apply::Actor::new(&rollback.actor, &rollback.account),
                        guard,
                    )
                    .await?;
                Reply::ConfigRollback(Version { generation })
            }
            Request::StateGet(_) => Reply::StateGet(self.runtime_state()),
            Request::SelectorSelect(selection) => {
                self.select_with(
                    &selection.group,
                    &selection.member,
                    selection.connection_policy.map(Into::into),
                )
                .await?;
                Reply::SelectorSelect(Empty {})
            }
            Request::OutboundsTest(test) => {
                Reply::OutboundsTest(self.inner.test_latency(&test).await?)
            }
            Request::ModeSet(mode) => {
                self.set_mode_by(
                    &mode.mode,
                    crate::apply::Actor::new(&mode.actor, &mode.account),
                )
                .await?;
                Reply::ModeSet(Empty {})
            }
            Request::DeviceGet(_) => Reply::DeviceGet(self.device_settings()),
            Request::DeviceSet(update) => Reply::DeviceSet(Version {
                generation: self.set_device_guarded(update, guard).await?,
            }),
            Request::UpdateInstall(_)
            | Request::UpdateCheck(_)
            | Request::UpdateDownload(_)
            | Request::UpdateTake(_)
            | Request::UpdateStatus(_)
            | Request::UpdateCancel(_)
            | Request::UpdateSet(_) => {
                if guard == ControlGuard::Locked
                    || rivulet_control::Requester::current().device.is_some()
                {
                    return Err(EngineError::Forbidden(
                        "software updates are only available on this device".into(),
                    ));
                }
                self.inner.updates.answer(request).await?
            }
            Request::StandbyGet(_) => Reply::StandbyGet(self.standby()),
            Request::StandbySet(request) => {
                Reply::StandbySet(self.set_standby_guarded(request.standby, guard).await?)
            }
            Request::DaemonUpdate(request) => {
                if guard == ControlGuard::Locked
                    || rivulet_control::Requester::current().device.is_some()
                {
                    return Err(EngineError::Upgrade(
                        RpcError::new(
                            ErrorCode::Forbidden,
                            "updates are only available on the local control socket",
                        )
                        .with_reason(Reason::service_permission_denied()),
                    ));
                }
                let hook = self.inner.update_hook.get().cloned().ok_or_else(|| {
                    EngineError::Upgrade(
                        RpcError::new(
                            ErrorCode::Unsupported,
                            "this daemon does not support installing a kernel",
                        )
                        .with_reason(Reason::service_update_unsupported()),
                    )
                })?;
                Reply::DaemonUpdate(
                    hook(self.clone(), request)
                        .await
                        .map_err(EngineError::Upgrade)?,
                )
            }
            Request::CaptureGet(_) => Reply::CaptureGet(self.inner.capture_status().await),
            Request::CaptureSet(request) => {
                Reply::CaptureSet(self.inner.set_capture(request).await?)
            }
            Request::FlowsGroups(query) => Reply::FlowsGroups(self.inner.recent.groups(
                &self.inner.flows,
                &query,
                self.inner.now_ms(),
            )),
            Request::FlowsList(p) if p.scope != FlowScope::Active => {
                if p.sort == FlowSort::Rate {
                    return Err(rate_sort_needs_active());
                }
                let (all, trace) = if p.since_ms.is_some()
                    || p.until_ms.is_some()
                    || (p.scope == FlowScope::Closed && p.filter.session.is_some())
                {
                    if p.scope != FlowScope::Closed {
                        return Err(range_needs_closed());
                    }
                    self.closed_between(&p).await?
                } else {
                    (self.inner.recent.filtered(p.scope, &p.filter), None)
                };
                let total = all.len() as u64;
                Reply::FlowsList(FlowList {
                    trace,
                    flows: all
                        .into_iter()
                        .skip(usize::try_from(p.offset).unwrap_or(usize::MAX))
                        .take(p.limit as usize)
                        .map(|mut flow| {
                            if let Some(id) = &mut flow.service {
                                crate::insight::escape_service(id);
                            }
                            flow
                        })
                        .collect(),
                    total,
                })
            }
            Request::FlowsList(p) => {
                if p.since_ms.is_some() || p.until_ms.is_some() {
                    return Err(range_needs_closed());
                }
                let (flows, total) = page(self, &p);
                Reply::FlowsList(FlowList {
                    trace: None,
                    flows: flows.iter().map(|f| f.to_wire()).collect(),
                    total,
                })
            }
            Request::FlowsClose(close) => {
                let flows = match &close.selection {
                    CloseSelection::FlowId(id) => vec![
                        self.inner
                            .flows
                            .get(*id)
                            .ok_or_else(|| EngineError::NotFound(format!("flow {id}")))?,
                    ],
                    CloseSelection::Page(p) if p.scope != FlowScope::Active => {
                        return Err(EngineError::InvalidRequest(
                            "only active flows can be closed".into(),
                        ));
                    }
                    CloseSelection::Page(p) if p.since_ms.is_some() || p.until_ms.is_some() => {
                        return Err(range_needs_closed());
                    }
                    CloseSelection::Page(p) => page(self, p).0,
                };
                for flow in &flows {
                    flow.close(FlowEndReason::Closed);
                }
                match flows.len() {
                    0 => {}
                    n => self.inner.log_request(&format!("closed {n} connection(s)")),
                }
                Reply::FlowsClose(Closed {
                    closed: flows.len() as u64,
                })
            }
            Request::RouteExplain(explain) => {
                Reply::RouteExplain(self.inner.explain(&explain).await?)
            }
            Request::StatsGet(q) if q.memory == Some(true) => {
                // Reading the memory map can block. Normal polling never walks it.
                let engine = self.clone();
                Reply::StatsGet(
                    tokio::task::spawn_blocking(move || engine.stats(true))
                        .await
                        .map_err(|e| EngineError::Io(std::io::Error::other(e)))?,
                )
            }
            Request::StatsGet(_) => Reply::StatsGet(self.stats(false)),
            Request::TrafficMinuteMethod(query) => Reply::TrafficMinuteMethod(
                self.inner.ledger.minute(query.time_ms, self.inner.now_ms()),
            ),
            Request::TrafficHistoryMethod(query) => {
                Reply::TrafficHistoryMethod(self.traffic_history(&query))
            }
            Request::InsightIconMethod(query) => {
                Reply::InsightIconMethod(self.inner.service_icon(&query.service).await?)
            }
            Request::InsightServicesMethod(query) => {
                let current = self.inner.flows.network();
                let mut report = self
                    .insight(move |i, now| i.services(query.network, current, now))
                    .await?;
                if report.network == self.inner.flows.network() {
                    self.inner.note_ways(&mut report);
                }
                self.inner
                    .recent
                    .sites(&mut report, self.inner.flows.network().as_deref());
                self.inner
                    .recent
                    .activity
                    .report(&self.inner.flows, &mut report, |site| {
                        self.inner.site_name(site)
                    });
                Reply::InsightServicesMethod(report)
            }
            Request::InsightHistoryMethod(query) => {
                let current = self.inner.flows.network();
                Reply::InsightHistoryMethod(
                    self.insight(move |i, now| i.history(&query, current, now))
                        .await?,
                )
            }
            Request::InsightExportMethod(query) => Reply::InsightExportMethod(
                self.insight(move |i, now| i.export(query.after.as_ref(), now))
                    .await?,
            ),
            Request::InsightTimelineMethod(query) => {
                Reply::InsightTimelineMethod(self.timeline(query).await?)
            }
            Request::InsightReviewMethod(query) => {
                let timeline = self.inner.timeline.clone();
                let now = self.inner.now_ms();
                let (result, warnings) =
                    tokio::task::spawn_blocking(move || timeline.review(query, now))
                        .await
                        .map_err(|e| EngineError::Io(std::io::Error::other(e)))?;
                for warning in warnings {
                    self.inner.publish(Event::StateProblem(warning));
                }
                Reply::InsightReviewMethod(result)
            }
            Request::InsightIncidentsMethod(query) => Reply::InsightIncidentsMethod(
                self.inner.timeline.incidents(&query, self.inner.now_ms()),
            ),
            Request::InsightFindingsMethod(query) => {
                let inner = self.inner.clone();
                let now = inner.now_ms();
                Reply::InsightFindingsMethod(
                    tokio::task::spawn_blocking(move || {
                        inner.findings(query.network.as_deref(), now)
                    })
                    .await
                    .map_err(|e| EngineError::Io(std::io::Error::other(e)))?,
                )
            }
            Request::InsightOutboundsMethod(query) => {
                let current = self.inner.flows.network();
                let open = self.open_flows();
                Reply::InsightOutboundsMethod(
                    self.insight(move |i, now| Ok(i.outbounds(query.network, current, now, &open)))
                        .await?,
                )
            }
            Request::InsightNodesMethod(query) => {
                let ctx = self.node_context();
                Reply::InsightNodesMethod(
                    self.insight(move |i, now| i.nodes(&query, &ctx, now))
                        .await?,
                )
            }
            Request::InsightNodeMethod(query) => {
                let ctx = self.node_context();
                Reply::InsightNodeMethod(
                    self.insight(move |i, now| i.node(&query, &ctx, now))
                        .await?,
                )
            }
            Request::InsightAppsMethod(query) => {
                let inner = self.inner.clone();
                Reply::InsightAppsMethod(
                    self.insight(move |i, now| i.apps(&query, now, &|| inner.open_samples()))
                        .await?,
                )
            }
            Request::InsightOriginsMethod(query) => {
                Reply::InsightOriginsMethod(self.blocking(move |i| i.origins(&query)).await?)
            }
            Request::InsightTargetsMethod(query) => {
                let inner = self.inner.clone();
                Reply::InsightTargetsMethod(
                    self.insight(move |i, now| i.targets(&query, now, &|| inner.open_samples()))
                        .await?,
                )
            }
            Request::InsightReportMethod(query) => {
                Reply::InsightReportMethod(self.report(query).await?)
            }
            Request::InsightOverviewMethod(query) => {
                Reply::InsightOverviewMethod(self.blocking(move |i| i.overview(&query)).await?)
            }
            Request::InsightProblemsMethod(query) => {
                Reply::InsightProblemsMethod(self.blocking(move |i| i.problems(&query)).await?)
            }
            Request::InsightProblemMethod(query) => {
                Reply::InsightProblemMethod(self.problem(query).await?)
            }
            Request::InsightSitesMethod(query) => {
                Reply::InsightSitesMethod(self.blocking(move |i| i.sites(&query)).await?)
            }
            Request::InsightSiteMethod(query) => {
                Reply::InsightSiteMethod(self.blocking(move |i| i.site(&query)).await?)
            }
            Request::InsightOutboundUsageMethod(query) => Reply::InsightOutboundUsageMethod(
                self.blocking(move |i| i.outbound_usage(&query)).await?,
            ),
            Request::InsightNetworksMethod(query) => {
                let ctx = self.node_context();
                Reply::InsightNetworksMethod(
                    self.insight(move |i, now| i.networks(&query, &ctx, now))
                        .await?,
                )
            }
            Request::NetworkList(_) => Reply::NetworkList(self.inner.network_list()),
            Request::NetworkSetName(naming) => Reply::NetworkSetName(
                self.inner
                    .name_network(&naming.network, naming.name.as_deref())?,
            ),
            Request::NetworkReportWifiName(report) => Reply::NetworkReportWifiName(
                self.inner
                    .report_wifi_name(&report.network, report.wifi_name)?,
            ),
            Request::LogsRead(query) => Reply::LogsRead(self.logs(&query)),
            Request::LogsSetLevel(set) => Reply::LogsSetLevel(self.set_log_level(set.level)),
            // The server attaches subscriptions itself; nothing to do here.
            Request::EventsSubscribe(_) => Reply::EventsSubscribe(Empty {}),
            Request::DiagnoseRun(request) => {
                Reply::DiagnoseRun(Box::new(self.inner.diagnose(request).await?))
            }
            Request::DnsQueryMethod(query) => {
                Reply::DnsQueryMethod(Box::new(self.inner.dns_query(&query).await?))
            }
            Request::TailscaleStatusMethod(query) => Reply::TailscaleStatusMethod(
                self.tailscale_endpoints(query.tag.as_deref())?
                    .iter()
                    .filter_map(|(tag, e)| tailscale_status(&self.inner.env, tag, e.as_ref()))
                    .collect(),
            ),
            Request::TailscaleLoginMethod(login) => {
                let (tag, endpoint) = self
                    .tailscale_endpoints(Some(&login.tag))?
                    .pop()
                    .expect("one endpoint");
                endpoint
                    .command("login", &serde_json::Value::Null)
                    .await
                    .map_err(EngineError::InvalidRequest)?;
                Reply::TailscaleLoginMethod(
                    tailscale_status(&self.inner.env, &tag, endpoint.as_ref()).ok_or_else(
                        || EngineError::Io(std::io::Error::other("endpoint reported no state")),
                    )?,
                )
            }
            Request::TailscalePingMethod(ping) => {
                let (_, endpoint) = self
                    .tailscale_endpoints(Some(&ping.tag))?
                    .pop()
                    .expect("one endpoint");
                let kind = serde_json::to_value(ping.kind).unwrap_or_default();
                let result = endpoint
                    .command(
                        "ping",
                        &serde_json::json!({ "peer": ping.peer, "type": kind }),
                    )
                    .await
                    .map_err(EngineError::InvalidRequest)?;
                Reply::TailscalePingMethod(
                    serde_json::from_value(result)
                        .map_err(|e| EngineError::Io(std::io::Error::other(e.to_string())))?,
                )
            }
            Request::TailscaleSetExitNodeMethod(set) => {
                let (tag, endpoint) = self
                    .tailscale_endpoints(Some(&set.tag))?
                    .pop()
                    .expect("one endpoint");
                endpoint
                    .command(
                        "set_exit_node",
                        &serde_json::json!({ "node": set.node, "off": set.off }),
                    )
                    .await
                    .map_err(EngineError::InvalidRequest)?;
                self.inner.log_request(&format!(
                    "tailscale endpoint '{tag}': exit node {}",
                    if set.off { "off" } else { "changed" }
                ));
                Reply::TailscaleSetExitNodeMethod(
                    tailscale_status(&self.inner.env, &tag, endpoint.as_ref()).ok_or_else(
                        || EngineError::Io(std::io::Error::other("endpoint reported no state")),
                    )?,
                )
            }
            Request::TailscaleFileList(query) => {
                let mut files = Vec::new();
                for (tag, endpoint) in self.tailscale_endpoints(query.tag.as_deref())? {
                    let Some(share) = endpoint.files() else {
                        continue;
                    };
                    files.extend(share.waiting().map_err(share_error)?.into_iter().map(|f| {
                        rivulet_control::types::TaildropFile {
                            tag: tag.clone(),
                            name: f.name,
                            size: f.size,
                            received_ms: f.received_ms,
                        }
                    }));
                }
                Reply::TailscaleFileList(files)
            }
            Request::TailscaleFileTake(take) => {
                let (_, share) = self.file_share(take.tag.as_deref())?;
                let file = take.file.take().ok_or_else(no_file)?;
                let size = share.take(&take.name, file).await.map_err(share_error)?;
                Reply::TailscaleFileTake(rivulet_control::types::TaildropTaken { size })
            }
            Request::TailscaleFileDelete(delete) => {
                let (_, share) = self.file_share(delete.tag.as_deref())?;
                share.delete(&delete.name).map_err(share_error)?;
                Reply::TailscaleFileDelete(Empty {})
            }
            Request::TailscaleFileSend(send) => {
                let (_, share) = self.file_share(send.tag.as_deref())?;
                let file = send.file.take().ok_or_else(no_file)?;
                let id = share
                    .send(&send.target, &send.name, file, send.id.clone())
                    .map_err(share_error)?;
                Reply::TailscaleFileSend(rivulet_control::types::TaildropSendStarted { id })
            }
            Request::TailscaleFileCancel(cancel) => {
                let (_, share) = self.file_share(cancel.tag.as_deref())?;
                share.cancel(&cancel.id).map_err(share_error)?;
                Reply::TailscaleFileCancel(Empty {})
            }
            Request::SubscriptionList(query) => {
                Reply::SubscriptionList(match self.other(query.profile.as_deref()).await? {
                    Some(name) => self.inner.stored()?.statuses(&name).await?,
                    None => self.inner.subscription_status().await,
                })
            }
            Request::SubscriptionUpdateMethod(params) => {
                let tag = &params.tag;
                Reply::SubscriptionUpdateMethod(
                    match self.other(params.profile.as_deref()).await? {
                        Some(name) => self.inner.update_subscription_other(&name, tag).await?,
                        None => self.inner.update_subscription_now(tag).await?,
                    },
                )
            }
            Request::SubscriptionPreviewMethod(params) => {
                Reply::SubscriptionPreviewMethod(self.inner.preview_subscription(params).await?)
            }
            Request::SubscriptionParseMethod(params) => {
                let process = rivulet_config::subscriptions::Process::compile(params.process)
                    .map_err(EngineError::InvalidRequest)?;
                let import = crate::subscriptions::parse_text(
                    params.text.into(),
                    self.inner.env.registry.clone(),
                    process,
                )
                .await
                .map_err(|e| EngineError::RequestFailure {
                    message: e.message,
                    reason: e.reason,
                })?;
                let mut tags = rivulet_config::subscriptions::Tags::default();
                let outbounds = import
                    .nodes
                    .into_iter()
                    .map(|node| {
                        let tag = tags.allocate(&node.name, None);
                        rivulet_config::structure::portable_node(node.outbound, tag.as_str())
                    })
                    .collect();
                Reply::SubscriptionParseMethod(rivulet_control::types::SubscriptionImport {
                    outbounds,
                    skipped: import.skipped,
                    process: import.process,
                })
            }
            Request::RuleSetList(_) => Reply::RuleSetList(self.rule_sets().await),
            Request::RuleSetUpdateMethod(update) => {
                Reply::RuleSetUpdateMethod(self.update_rule_sets(&update.tags).await?)
            }
        })
    }
}

/// Bytes `value` takes in a message.
fn sent_len(value: &impl serde::Serialize) -> usize {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    // One that cannot be written fails when it is sent.
    let _ = serde_json::to_writer(&mut count, value);
    count.0
}

/// The facts from `offset` on that fit in a message, and where the rest start.
fn facts_page(mut facts: Vec<ConfigFact>, offset: u64) -> (Vec<ConfigFact>, Option<u64>) {
    const PAGE_BYTES: usize = rivulet_control::DEFAULT_MESSAGE_LIMIT / 2;
    let total = facts.len();
    let start = usize::try_from(offset).map_or(total, |o| o.min(total));
    facts.drain(..start);
    // One larger than a page still goes out, alone.
    let count = fitting(&facts, PAGE_BYTES).max(1).min(facts.len());
    facts.truncate(count);
    let next = start + count;
    (facts, (next < total).then_some(next as u64))
}

/// How many of `facts`, from the first, take at most `room` bytes.
fn fitting(facts: &[ConfigFact], mut room: usize) -> usize {
    facts
        .iter()
        .take_while(|fact| {
            let size = sent_len(fact) + 1;
            let fits = size <= room;
            room = room.saturating_sub(size);
            fits
        })
        .count()
}

/// `preview` without the DNS checks, the file and the settings that do not
/// fit in a message beside the change itself.
fn fit_preview(mut preview: Preview) -> Preview {
    // Room for the envelope and for what hiding values adds.
    const ROOM: usize = rivulet_control::DEFAULT_MESSAGE_LIMIT * 15 / 16;
    /// `part`, taking its room, when it fits.
    fn fit<T: serde::Serialize>(part: Option<T>, room: &mut usize) -> Option<T> {
        let left = room.checked_sub(sent_len(part.as_ref()?))?;
        *room = left;
        part
    }
    let (dns, file) = (preview.dns.take(), preview.file.take());
    let mut facts = std::mem::take(&mut preview.facts);
    let mut room = ROOM.saturating_sub(sent_len(&preview));
    preview.dns = fit(dns, &mut room);
    preview.file = fit(file, &mut room);
    let count = fitting(&facts, room);
    preview.facts_omitted = (facts.len() - count) as u64;
    facts.truncate(count);
    preview.facts = facts;
    preview
}

impl Handler for Engine {
    fn socket_failed(&self, role: &'static str) {
        self.inner.socket_failed(role);
    }

    async fn handle(&self, request: Request) -> Result<Reply, RpcError> {
        self.handle_from(request, Origin::Local).await
    }
    async fn handle_from(&self, request: Request, origin: Origin) -> Result<Reply, RpcError> {
        let guard = match origin {
            Origin::Local => ControlGuard::Open,
            Origin::Account => ControlGuard::Locked,
        };
        let mut reply = self.serve(request, guard).await.map_err(|e| e.to_rpc())?;
        crate::sites::name(&mut reply, &|site| self.inner.site_name(site));
        Ok(reply)
    }
    fn watch(&self, device: &str, kinds: Vec<EventKind>) -> Result<EventSubscription, RpcError> {
        self.watch_device(device, kinds).map_err(|e| e.to_rpc())
    }
}

impl Engine {
    /// [`Inner::node_context`].
    pub(crate) fn node_context(&self) -> crate::insight::nodes::Context {
        self.inner.node_context()
    }
}

impl Engine {
    /// A page of `insight.report`.
    async fn report(
        &self,
        query: rivulet_control::types::InsightReportQuery,
    ) -> Result<rivulet_control::types::InsightReport, EngineError> {
        let now = self.inner.now_ms();
        let (cursor, first) = crate::report::cursor(query, now)?;
        let sources = self.report_sources(&cursor).await;
        let (page, warnings) =
            tokio::task::spawn_blocking(move || crate::report::page(&sources, cursor, first))
                .await
                .map_err(|e| EngineError::Io(std::io::Error::other(e)))??;
        for warning in warnings {
            self.inner.publish(Event::StateProblem(warning));
        }
        Ok(page)
    }

    /// What a page of a report reads besides the insight layers and the
    /// timeline: the configuration's summary and names, the networks,
    /// groups, findings and log lines of the period.
    async fn report_sources(
        &self,
        cursor: &rivulet_control::types::InsightReportCursor,
    ) -> crate::report::Sources {
        use crate::report::Known;
        use rivulet_control::types::ReportCategory::{Networks, Nodes};
        use serde_json::json;
        use std::collections::BTreeMap;
        let snapshot = self.snapshot();
        let effective = &snapshot.effective;
        let mut known: std::collections::HashMap<String, Known> = Default::default();
        let mut protocols: BTreeMap<String, u64> = BTreeMap::new();
        let mut dns_servers: BTreeMap<String, u64> = BTreeMap::new();
        for (id, instance) in &snapshot.components {
            let tag = id.tag.to_string();
            match id.kind {
                ComponentKind::Outbound | ComponentKind::Endpoint => {
                    known.insert(tag, Known::Of(Nodes));
                    if !matches!(instance.role, Role::Selector(_) | Role::AutoGroup(_)) {
                        *protocols.entry(instance.protocol.clone()).or_default() += 1;
                    }
                }
                ComponentKind::DnsServer => {
                    known.insert(tag, Known::Config);
                    *dns_servers.entry(instance.protocol.clone()).or_default() += 1;
                }
                _ => {
                    known.insert(tag, Known::Config);
                }
            }
        }
        for tag in effective.subscriptions().keys() {
            known.insert(tag.to_string(), Known::Of(Nodes));
        }
        for name in effective
            .node_names()
            .values()
            .chain(effective.original_names().values())
        {
            known.insert(name.clone(), Known::Of(Nodes));
        }
        let mut conditions: BTreeMap<&'static str, u64> = BTreeMap::new();
        fn count(c: &rivulet_config::rules::Condition, into: &mut BTreeMap<&'static str, u64>) {
            use rivulet_config::rules::Condition::*;
            match c {
                Field(m) => *into.entry(m.field()).or_default() += 1,
                All(cs) | Any(cs) => cs.iter().for_each(|c| count(c, into)),
                Not(c) => count(c, into),
            }
        }
        let route = effective.route();
        for rule in &route.policy.rules {
            count(&rule.condition, &mut conditions);
            if let Some(name) = &rule.name {
                known.insert(name.clone(), Known::Config);
            }
        }
        for tag in route.rule_sets.keys() {
            known.insert(tag.to_string(), Known::Config);
        }
        let networks = self.inner.network_list();
        for n in &networks {
            known.insert(n.id.clone(), Known::Of(Networks));
            known.insert(n.name.clone(), Known::Of(Networks));
            if let Some(wifi) = &n.wifi_name {
                known.insert(wifi.clone(), Known::Of(Networks));
            }
        }
        let mut state = self.runtime_state();
        state.expand();
        let groups: Vec<_> = state.groups.into_iter().collect();
        let facts = {
            let control = self.inner.control.lock().await;
            self.inner.running_facts(&control, &snapshot)
        };
        let facts: Vec<serde_json::Value> = facts
            .into_iter()
            .filter_map(|f| {
                use rivulet_control::types::FactValue::*;
                let value = match f.value? {
                    Text(t) => json!(t),
                    Number(n) => json!(n),
                    Flag(b) => json!(b),
                    List(l) => json!(l),
                };
                // The value is read as a field named like the key's last
                // part, so `….server` is an address and `….port` a port.
                let last = f.key.rsplit('.').next().unwrap_or_default();
                let field = if !last.is_empty()
                    && last
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                {
                    last.to_owned()
                } else {
                    "value".to_owned()
                };
                Some(json!({"fact": f.key, field: value}))
            })
            .collect();
        let config = json!({
            "nodes": protocols,
            "groups": groups.iter().map(|(tag, g)| json!({
                "group": tag, "group_kind": g.kind, "members": g.members.len(),
            })).collect::<Vec<_>>(),
            "subscriptions": effective.subscription_nodes().iter().map(|(tag, nodes)| json!({
                "subscription": tag.to_string(), "nodes": nodes.len(),
            })).collect::<Vec<_>>(),
            "rules": {
                "rules": route.policy.rules.len(),
                "conditions": conditions,
                "outbound": route.policy.fallback.as_ref().map(ToString::to_string),
            },
            "rule_sets": route.rule_sets.keys().map(ToString::to_string).collect::<Vec<_>>(),
            "dns": {
                "rules": effective.dns().policy.rules.len(),
                "servers": dns_servers,
                "strategy": effective.dns().strategy,
            },
            "facts": facts,
        });
        let (since, until) = (cursor.since_ms, cursor.until_ms);
        let (logs, logs_without_event, logs_beyond) =
            self.inner
                .logs
                .events(since, until, crate::report::MAX_LOGS);
        let inner = self.inner.clone();
        let at = cursor.at_ms;
        let findings = tokio::task::spawn_blocking(move || inner.findings(None, at).findings)
            .await
            .unwrap_or_default();
        crate::report::Sources {
            insight: self.inner.insight.clone(),
            timeline: self.inner.timeline.clone(),
            logs,
            logs_without_event,
            logs_beyond,
            config,
            current: self.inner.flows.network(),
            networks,
            conclusions: self.inner.conclusions.kinds(),
            holds: self.inner.conclusions_list(true, Some(&findings)),
            groups,
            findings,
            nodes: self.node_context(),
            known,
            platform: crate::report::PLATFORM,
            build: self.inner.env.options.build.clone(),
            offset_s: self.inner.insight.offset_s(at),
        }
    }

    /// The flows open now, as the insight queries count them.
    fn open_flows(&self) -> Vec<crate::insight::Open> {
        self.inner
            .flows
            .all()
            .iter()
            .filter_map(|entry| crate::insight::Open::of(entry))
            .collect()
    }

    /// Runs `query`, which reads files, off the runtime's threads.
    async fn blocking<T: Send + 'static>(
        &self,
        query: impl FnOnce(&crate::engine::Inner) -> Result<T, EngineError> + Send + 'static,
    ) -> Result<T, EngineError> {
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || query(&inner))
            .await
            .map_err(|e| EngineError::Io(std::io::Error::other(e)))?
    }

    /// `insight.problem`, with the flows of its time that are still kept.
    async fn problem(
        &self,
        query: rivulet_control::types::InsightProblemQuery,
    ) -> Result<rivulet_control::types::InsightProblemDetail, EngineError> {
        let mut detail = self.blocking(move |i| i.problem(&query)).await?;
        let now = self.inner.now_ms();
        if let Some((since, until)) = crate::overview::flows_of(&detail.problem, now) {
            let page = FlowPage {
                since_ms: Some(since),
                until_ms: Some(until),
                offset: 0,
                limit: 0,
                filter: rivulet_control::types::FlowFilter::default(),
                scope: FlowScope::Closed,
                sort: FlowSort::Default,
            };
            let (flows, _) = self.closed_between(&page).await?;
            detail.flows = Some(flows.len() as u64).filter(|n| *n > 0);
        }
        Ok(detail)
    }

    /// Runs a query of the insight aggregates, which reads files, off the
    /// runtime's threads.
    async fn insight<T: Send + 'static>(
        &self,
        query: impl FnOnce(&crate::insight::Insight, u64) -> std::io::Result<T> + Send + 'static,
    ) -> Result<T, EngineError> {
        let insight = self.inner.insight.clone();
        let now = self.inner.now_ms();
        tokio::task::spawn_blocking(move || query(&insight, now))
            .await
            .map_err(|e| EngineError::Io(std::io::Error::other(e)))?
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::InvalidInput => EngineError::InvalidRequest(e.to_string()),
                _ => EngineError::Io(e),
            })
    }
}

impl Engine {
    /// Reads the timeline from `since_ms` up to `until_ms` off the
    /// runtime's threads, warning of unreadable files.
    async fn timeline_lines(
        &self,
        since_ms: u64,
        until_ms: u64,
        keep: impl Fn(&Line) -> bool + Send + 'static,
    ) -> Result<Vec<Line>, EngineError> {
        let timeline = self.inner.timeline.clone();
        let (lines, warnings) =
            tokio::task::spawn_blocking(move || timeline.read_matching(since_ms, until_ms, keep))
                .await
                .map_err(|e| EngineError::Io(std::io::Error::other(e)))?;
        for warning in warnings {
            self.inner.publish(Event::StateProblem(warning));
        }
        Ok(lines)
    }

    /// Read a session's flows and its phase changes from the same window.
    /// The flow cache alone cannot tell when the session itself ended.
    async fn closed_between(
        &self,
        p: &FlowPage,
    ) -> Result<(Vec<Flow>, Option<FlowSessionTrace>), EngineError> {
        let key = p.filter.session;
        let (since, until) = if key.is_some() {
            let now = self.inner.now_ms();
            (
                p.since_ms
                    .unwrap_or_else(|| now.saturating_sub(crate::timeline::KEEP_MS)),
                p.until_ms.unwrap_or_else(|| now.saturating_add(1)),
            )
        } else {
            (p.since_ms.unwrap_or(0), p.until_ms.unwrap_or(u64::MAX))
        };
        // Flows dropped from memory may have ended in the same millisecond
        // as the latest one dropped.
        if key.is_none() && self.inner.recent.closed_complete_after_ms() < since {
            let mut all = self.inner.recent.filtered(FlowScope::Closed, &p.filter);
            all.retain(|f| f.ended_ms.is_some_and(|t| (since..until).contains(&t)));
            return Ok((all, None));
        }
        let filter = p.filter.clone();
        let lines = self
            .timeline_lines(since, until, move |line| match line {
                Line::Flow { flow, tags, .. } => {
                    flow.ended_ms.is_some() && crate::flows::matches(flow, tags, &filter)
                }
                Line::Session { key: recorded, .. } => Some(*recorded) == key,
                Line::Event(_) => false,
            })
            .await?;
        let mut all = Vec::with_capacity(lines.len());
        let mut trace = key.map(|session| FlowSessionTrace {
            session,
            since_ms: since,
            until_ms: until,
            events: Vec::new(),
        });
        for line in lines {
            match line {
                Line::Flow { flow, .. } => all.push(*flow),
                Line::Session { event, .. } => {
                    if let Some(trace) = &mut trace {
                        trace.events.push(*event);
                    }
                }
                Line::Event(_) => {}
            }
        }
        all.reverse();
        Ok((all, trace))
    }

    /// `conclusions.list`; with `all`, the inferences now are read off the
    /// runtime's threads for those only recorded.
    pub(crate) async fn conclusions(
        &self,
        all: bool,
    ) -> Result<Vec<rivulet_control::types::Conclusion>, EngineError> {
        if !all {
            return Ok(self.inner.conclusions_list(false, None));
        }
        let inner = self.inner.clone();
        let now = inner.now_ms();
        let findings = tokio::task::spawn_blocking(move || inner.findings(None, now))
            .await
            .map_err(|e| EngineError::Io(std::io::Error::other(e)))?;
        Ok(self.inner.conclusions_list(true, Some(&findings.findings)))
    }

    /// `insight.timeline`.
    async fn timeline(&self, query: InsightTimelineQuery) -> Result<InsightTimeline, EngineError> {
        let now = self.inner.now_ms();
        // Up to now, this millisecond included.
        let until = query.until_ms.unwrap_or(now + 1);
        let since = query
            .since_ms
            .unwrap_or(now.saturating_sub(crate::timeline::KEEP_MS));
        let on = |id: &Option<String>| query.network.is_none() || *id == query.network;
        let entries = self
            .timeline_lines(since, until, |line| matches!(line, Line::Event(_)))
            .await?
            .into_iter()
            .filter_map(|line| match line {
                Line::Event(entry) => Some(*entry),
                Line::Flow { .. } | Line::Session { .. } => None,
            })
            .filter(|entry| {
                on(&entry.network_id)
                    || matches!(&entry.event, Event::NetworkChanged(change)
                        if on(&change.previous)
                            || on(&change.network.as_ref().map(|n| n.id.clone())))
            })
            .map(|mut entry| {
                if let Event::InsightFindingStarted(f) | Event::InsightFindingEnded(f) =
                    &mut entry.event
                {
                    link_finding(f);
                }
                entry
            })
            .collect();
        let entries = crate::timeline::rows(entries);
        Ok(InsightTimeline {
            since_ms: since,
            until_ms: until,
            entries,
        })
    }
}

/// A service cause can also denote a domain. Only matching, unambiguous
/// evidence identifies an old catalog ID. Inspect it before escaping names.
fn link_finding(finding: &mut rivulet_control::types::InsightFinding) {
    use rivulet_control::types::{InsightCauseKind, InsightSubjectKind};

    if let Some(cause) = &mut finding.cause
        && cause.kind == InsightCauseKind::Service
        && let Some(id) = &mut cause.service
    {
        let mut kinds = finding
            .evidence
            .iter()
            .filter(|e| e.key.name.as_ref() == Some(id))
            .map(|e| e.key.kind);
        if kinds.next() == Some(InsightSubjectKind::Service)
            && kinds.all(|kind| kind == InsightSubjectKind::Service)
        {
            crate::insight::escape_service(id);
        }
    }
    for e in &mut finding.evidence {
        if e.key.kind == InsightSubjectKind::Service
            && let Some(id) = &mut e.key.name
        {
            crate::insight::escape_service(id);
        }
    }
}

/// The registrable domain and public suffix of an untrusted query name.
fn registrable(name: &str) -> rivulet_control::types::Registrable {
    let domain = rivulet_core::addr::DomainName::new(name).ok();
    let suffix = domain
        .as_ref()
        .and_then(|d| rivulet_route::public_suffix(d.as_str()));
    rivulet_control::types::Registrable {
        name: name.to_owned(),
        registrable_domain: domain
            .as_ref()
            .and_then(|d| rivulet_route::registrable_domain(d.as_str()))
            .map(str::to_owned),
        public_suffix: suffix.map(str::to_owned),
    }
}

pub(crate) fn outbound_failure(kind: rivulet_core::error::FlowErrorKind) -> Reason {
    use rivulet_core::error::FlowErrorKind::*;
    match kind {
        Refused => Reason::outbound_connect_refused(),
        Timeout => Reason::outbound_timeout(),
        Dns => Reason::outbound_dns_failed(),
        Rejected => Reason::outbound_rejected(),
        Dropped => Reason::outbound_dropped(),
        Certificate => Reason::outbound_certificate(),
        Auth => Reason::outbound_auth(),
        Protocol => Reason::outbound_protocol(),
        Unsupported => Reason::outbound_unsupported(),
        Cancelled => Reason::outbound_cancelled(),
        Io => Reason::outbound_io(),
        _ => Reason::outbound_failed(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a preview drops when it is too large, and in which order.
    #[test]
    fn a_preview_always_fits() {
        const MESSAGE: usize = rivulet_control::DEFAULT_MESSAGE_LIMIT;
        let preview = |dns: usize, file: usize| {
            fit_preview(Preview {
                base_generation: 1,
                diff: rivulet_config::Plan::default(),
                facts: Vec::new(),
                facts_unchanged: 0,
                facts_omitted: 0,
                affected_flows: 0,
                rebuilt: Vec::new(),
                dns: Some("d".repeat(dns).into()),
                invalidated: Vec::new(),
                file: Some("f".repeat(file)),
                findings: Vec::new(),
                takeover: None,
            })
        };
        for (dns, file, kept) in [
            (MESSAGE / 4, MESSAGE / 4, (true, true)),
            (MESSAGE / 2, MESSAGE / 2, (true, false)),
            (MESSAGE, MESSAGE / 2, (false, true)),
        ] {
            let fitted = preview(dns, file);
            assert!(sent_len(&fitted) < MESSAGE);
            assert_eq!((fitted.dns.is_some(), fitted.file.is_some()), kept);
        }
    }
}
