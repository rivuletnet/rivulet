//! Who is calling and what they may do: operation levels, the actor recorded
//! in history and the local users allowed on the control socket.
use crate::{
    ErrorCode, Event, RpcError, Update,
    methods::{OperationLevel, Reply, Request},
    paths::{file_name, hide_homes},
    server::Origin,
    users::{UserId, console_user, current_user},
};
use rivulet_config::control::AccessLevel;
use serde_json::Value;
use std::{
    collections::BTreeSet,
    sync::{Arc, RwLock},
};
use tokio::sync::watch;

/// Who asked for the change being made: the name the request gave, or the
/// account it came from. The events published meanwhile carry it. It says who
/// a client claims to be; what one may do depends on its connection alone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Requester {
    /// The name the client gave, or the account's.
    pub actor: Option<String>,
    /// The account logged in over HTTP, set by the server.
    pub account: Option<String>,
    /// The client says a coding agent runs it, rather than a person.
    pub agent: bool,
    /// The paired device it comes from, which may do what [`crate::manage`]
    /// lists.
    pub device: Option<Box<crate::FromDevice>>,
}
tokio::task_local! {
    static REQUESTER: Requester;
}
impl Requester {
    /// The longest name kept, in characters.
    const LONGEST: usize = 120;

    /// Whoever asked for what this task does now; nobody outside a request.
    pub fn current() -> Self {
        REQUESTER.try_with(Clone::clone).unwrap_or_default()
    }

    /// Runs `work`, such as a task a request starts, as asked for by `self`.
    pub fn scope<F: Future>(self, work: F) -> impl Future<Output = F::Output> {
        REQUESTER.scope(self, work)
    }

    /// [`Self::scope`] for what does not wait.
    pub(crate) fn scope_sync<T>(self, work: impl FnOnce() -> T) -> T {
        REQUESTER.sync_scope(self, work)
    }
}

/// The name in a request's `actor` member, on one line and not endless.
fn given_name(actor: Option<&Value>) -> Option<String> {
    let name: String = actor?
        .as_str()?
        .chars()
        .filter(|c| !c.is_control())
        .take(Requester::LONGEST)
        .collect();
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// Rank of an operation level: a caller allowed one level may perform every
/// lower one. Read-only < test traffic < modify state < destructive.
pub(crate) fn rank(level: OperationLevel) -> u8 {
    match level {
        OperationLevel::ReadOnly => 0,
        OperationLevel::TestTraffic => 1,
        OperationLevel::ModifyState => 2,
        OperationLevel::Destructive => 3,
    }
}

/// The operation level matching a configured account level.
pub fn operation_level(level: AccessLevel) -> OperationLevel {
    match level {
        AccessLevel::ReadOnly => OperationLevel::ReadOnly,
        AccessLevel::TestTraffic => OperationLevel::TestTraffic,
        AccessLevel::ModifyState => OperationLevel::ModifyState,
        AccessLevel::Destructive => OperationLevel::Destructive,
    }
}

/// The identity a request runs under.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Caller {
    /// Actor recorded for changes, replacing whatever the request names.
    /// `None` keeps the request's own actor (local socket clients).
    pub actor: Option<String>,
    /// Highest operation level allowed.
    pub max_level: OperationLevel,
}
impl Caller {
    /// A local socket client: every operation, actor as requested.
    pub fn local() -> Self {
        Self {
            actor: None,
            max_level: OperationLevel::Destructive,
        }
    }

    /// Where the caller comes from: accounts carry their name as the actor.
    pub fn origin(&self) -> Origin {
        if self.actor.is_some() {
            Origin::Account
        } else {
            Origin::Local
        }
    }

    /// Checks the request's level, stamps the actor on changes and returns
    /// who asks for one. `named` and `agent` are the `actor` and `agent`
    /// members beside the parameters.
    pub fn authorize(
        &self,
        request: &mut Request,
        named: Option<&Value>,
        agent: Option<&Value>,
    ) -> Result<Requester, RpcError> {
        let level = request.level();
        if rank(level) > rank(self.max_level) {
            return Err(RpcError::new(
                ErrorCode::Forbidden,
                format!(
                    "Operation level {} exceeds this account's {}",
                    level_name(level),
                    level_name(self.max_level)
                ),
            ));
        }
        if rank(level) < rank(OperationLevel::ModifyState) {
            return Ok(Requester::default());
        }
        let mut requester = Requester {
            actor: self.actor.clone().or_else(|| given_name(named)),
            // Only the server says a change comes from an account.
            account: self.actor.clone(),
            agent: agent.and_then(Value::as_bool).unwrap_or(false),
            device: None,
        };
        if let Some((actor, account)) = actor_slot(request) {
            account.clone_from(&requester.account);
            if self.actor.is_none() && actor.is_some() {
                requester.actor.clone_from(actor);
            }
            actor.clone_from(&requester.actor);
        }
        Ok(requester)
    }
}

fn level_name(level: OperationLevel) -> &'static str {
    match level {
        OperationLevel::ReadOnly => "read_only",
        OperationLevel::TestTraffic => "test_traffic",
        OperationLevel::ModifyState => "modify_state",
        OperationLevel::Destructive => "destructive",
    }
}

/// The request's own actor and account fields, for methods with them. Every
/// other change is recorded through [`Requester`].
/// Deliberately exhaustive: a new method must decide whether it records an
/// actor.
type ActorSlots<'a> = (&'a mut Option<String>, &'a mut Option<String>);
pub(crate) fn actor_slot(request: &mut Request) -> Option<ActorSlots<'_>> {
    match request {
        Request::ConfigApply(r) => Some((&mut r.actor, &mut r.account)),
        Request::ProfileSwitch(r) => Some((&mut r.actor, &mut r.account)),
        Request::ProfileCreate(r) => Some((&mut r.actor, &mut r.account)),
        Request::ConfigWrite(r) => Some((&mut r.actor, &mut r.account)),
        Request::ConfigTakeover(r) => Some((&mut r.actor, &mut r.account)),
        Request::ConfigHandBack(r) => Some((&mut r.actor, &mut r.account)),
        Request::OverlayAdd(r) => Some((&mut r.actor, &mut r.account)),
        Request::OverlayRemove(r) => Some((&mut r.actor, &mut r.account)),
        Request::ConfigRollback(r) => Some((&mut r.actor, &mut r.account)),
        Request::ModeSet(r) => Some((&mut r.actor, &mut r.account)),
        Request::DaemonInfoMethod(_)
        | Request::NetworkList(_)
        | Request::NetworkSetName(_)
        | Request::NetworkReportWifiName(_)
        | Request::DaemonUpgrade(_)
        | Request::DaemonUpdate(_)
        | Request::UpdateInstall(_)
        | Request::UpdateStatus(_)
        | Request::UpdateCheck(_)
        | Request::UpdateDownload(_)
        | Request::UpdateTake(_)
        | Request::UpdateCancel(_)
        | Request::UpdateSet(_)
        | Request::StandbyGet(_)
        | Request::StandbySet(_)
        | Request::ConfigGet(_)
        | Request::ConfigHistory(_)
        | Request::ProfileList(_)
        | Request::ProfileRename(_)
        | Request::ProfileDelete(_)
        | Request::ProfileRead(_)
        | Request::ProfileWrite(_)
        | Request::ConfigFactsMethod(_)
        | Request::ConfigPlan(_)
        | Request::ManagedStatusMethod(_)
        | Request::ManagedUpdate(_)
        | Request::ConfigConvert(_)
        | Request::ConfigImport(_)
        | Request::OverlayList(_)
        | Request::ObservationsList(_)
        | Request::ObservationsClear(_)
        | Request::CaptiveBypass(_)
        | Request::AgentChangesMethod(_)
        | Request::AgentUndo(_)
        | Request::StateGet(_)
        | Request::AttentionList(_)
        | Request::ConclusionsList(_)
        | Request::SelectorSelect(_)
        | Request::OutboundsTest(_)
        | Request::FlowsList(_)
        | Request::FlowsGroups(_)
        | Request::FlowsClose(_)
        | Request::RouteExplain(_)
        | Request::DiagnoseRun(_)
        | Request::DnsQueryMethod(_)
        | Request::StatsGet(_)
        | Request::TrafficHistoryMethod(_)
        | Request::TrafficMinuteMethod(_)
        | Request::InsightServicesMethod(_)
        | Request::InsightIconMethod(_)
        | Request::InsightHistoryMethod(_)
        | Request::InsightExportMethod(_)
        | Request::InsightTimelineMethod(_)
        | Request::InsightReviewMethod(_)
        | Request::InsightIncidentsMethod(_)
        | Request::InsightFindingsMethod(_)
        | Request::InsightOutboundsMethod(_)
        | Request::InsightNodesMethod(_)
        | Request::InsightNodeMethod(_)
        | Request::InsightNetworksMethod(_)
        | Request::InsightAppsMethod(_)
        | Request::InsightOriginsMethod(_)
        | Request::InsightTargetsMethod(_)
        | Request::InsightReportMethod(_)
        | Request::InsightOverviewMethod(_)
        | Request::InsightProblemsMethod(_)
        | Request::InsightProblemMethod(_)
        | Request::InsightSitesMethod(_)
        | Request::InsightSiteMethod(_)
        | Request::InsightOutboundUsageMethod(_)
        | Request::LogsRead(_)
        | Request::LogsSetLevel(_)
        | Request::EventsSubscribe(_)
        | Request::TailscaleStatusMethod(_)
        | Request::TailscaleLoginMethod(_)
        | Request::TailscaleSetExitNodeMethod(_)
        | Request::TailscalePingMethod(_)
        | Request::TailscaleFileList(_)
        | Request::TailscaleFileTake(_)
        | Request::TailscaleFileDelete(_)
        | Request::TailscaleFileSend(_)
        | Request::TailscaleFileCancel(_)
        | Request::SubscriptionList(_)
        | Request::SubscriptionUpdateMethod(_)
        | Request::SubscriptionParseMethod(_)
        | Request::SubscriptionPreviewMethod(_)
        | Request::RuleSetList(_)
        | Request::RuleSetUpdateMethod(_)
        | Request::ConfigSchema(_)
        | Request::RouteHitsMethod(_)
        | Request::RoutePreviewMethod(_)
        | Request::RuleSetMatchMethod(_)
        | Request::DeviceGet(_)
        | Request::DeviceSet(_)
        | Request::CaptureGet(_)
        | Request::CaptureSet(_)
        | Request::LinkStatusMethod(_)
        | Request::LinkPairMethod(_)
        | Request::LinkCancelPairing(_)
        | Request::LinkJoinMethod(_)
        | Request::LinkRenameMethod(_)
        | Request::LinkRemove(_)
        | Request::LinkAllow(_)
        | Request::LinkAllowManage(_)
        | Request::LinkAllowFollow(_)
        | Request::LinkDisallowFollow(_)
        | Request::LinkDisallow(_)
        | Request::LinkQueryMethod(_)
        | Request::LinkChangeMethod(_)
        | Request::LinkProfiles(_)
        | Request::FollowStartMethod(_)
        | Request::FollowStatusMethod(_)
        | Request::FollowUpdate(_)
        | Request::FollowStop(_)
        | Request::DomainRegistrable(_) => None,
    }
}

use rivulet_config::control::hide_query;

/// `text` with the query of every `http://` or `https://` URL in it
/// hidden, such as the location a failed redirect quotes. A URL ends at
/// whitespace or a quote.
pub fn hide_queries_in(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = ["http://", "https://"]
        .iter()
        .filter_map(|scheme| rest.find(scheme))
        .min()
    {
        out.push_str(&rest[..start]);
        let tail = &rest[start..];
        let end = tail
            .find(|c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '`'))
            .unwrap_or(tail.len());
        out.push_str(&hide_query(&tail[..end]));
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

fn hide_rule_set_queries(list: &mut [crate::types::RuleSetStatus]) {
    for status in list {
        if status.kind == crate::types::RuleSetType::Remote {
            status.source = hide_query(&status.source);
        }
        if let Some(error) = &mut status.error {
            *error = hide_queries_in(error);
        }
    }
}

/// Hides the hidden values of remote rule sets inside overlay operations:
/// any object of `"type": "remote"` with a `url`.
fn hide_overlay_queries(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            if map.get("type").and_then(|t| t.as_str()) == Some("remote")
                && let Some(serde_json::Value::String(url)) = map.get_mut("url")
            {
                *url = hide_query(url);
            }
            map.values_mut().for_each(hide_overlay_queries);
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(hide_overlay_queries),
        _ => {}
    }
}

fn hide_overlays(overlays: &mut [crate::types::Overlay]) {
    for overlay in overlays {
        hide_overlay_queries(&mut overlay.ops);
    }
}

/// Whether an account of this level sees the passwords, keys and addresses
/// in the configuration, which it needs to change it, and where its files
/// are. The others get none, in replies, errors and events alike.
fn sees_credentials(level: OperationLevel) -> bool {
    rank(level) >= rank(OperationLevel::ModifyState)
}

/// What came of `method`, as an account of `level` gets it. A paired device
/// gets it like one that may only look, whatever it may change.
pub(crate) fn shown(
    outcome: Result<Reply, RpcError>,
    method: &str,
    level: OperationLevel,
) -> Result<serde_json::Value, RpcError> {
    let hides = !sees_credentials(level);
    let mut reply = outcome.map_err(|e| if hides { e.without_secrets() } else { e })?;
    redact(&mut reply, level);
    let whole = match &mut reply {
        // Before it is cut, anywhere the caller likes: what is left of a
        // password then no longer looks like one, and hiding in a part would
        // move where the next one starts.
        Reply::ConfigGet(page) if hides => {
            page.hide_secrets()
                .map_err(|e| RpcError::new(ErrorCode::Internal, e.to_string()))?;
            true
        }
        // It only names the fields that hold credentials.
        Reply::ConfigSchema(_) => true,
        _ => !hides,
    };
    let mut value = reply.encode(method)?;
    if !whole {
        rivulet_config::secrets::hide(&mut value);
        hide_homes(&mut value);
    }
    Ok(value)
}

/// An event as an account of `level` gets it, like [`shown`].
pub(crate) fn shown_event(
    mut update: Update,
    level: OperationLevel,
) -> serde_json::Result<serde_json::Value> {
    redact_event(&mut update, level);
    let mut value = serde_json::to_value(update)?;
    if !sees_credentials(level) {
        rivulet_config::secrets::hide(&mut value);
        hide_homes(&mut value);
    }
    Ok(value)
}

/// Hides values in replies to accounts: the password hashes in every
/// configuration document and configuration file text a reply carries; for
/// accounts below `destructive` (`level`), also the queries of remote
/// rule-set URLs there, in overlay operations, in rule-set states and in URLs
/// quoted in log messages; for those that may only look, also where files
/// are. Deliberately exhaustive: a new method must decide whether it carries
/// any of it.
fn redact(reply: &mut Reply, level: OperationLevel) {
    use rivulet_config::control::{Hide, redact_source_with, redact_with};
    let hide_queries = rank(level) < rank(OperationLevel::Destructive);
    let hide = Hide {
        queries: hide_queries,
    };
    let hide_places = !sees_credentials(level);
    let only_name = |path: &mut Option<String>| {
        *path = path.as_deref().map(|path| file_name(path).into());
    };
    let value = |v: &mut serde_json::Value| redact_with(v, hide);
    match reply {
        Reply::RuleSetList(list) | Reply::RuleSetUpdateMethod(list) => {
            if hide_queries {
                hide_rule_set_queries(list);
            }
            if hide_places {
                list.iter_mut().for_each(|s| only_name(&mut s.path));
            }
        }
        Reply::DaemonInfoMethod(info) => {
            if hide_places {
                info.locations = None;
                if let Some(profile) = &mut info.profile {
                    profile.path = file_name(&profile.path).into();
                    profile.base_dir = None;
                }
            }
        }
        Reply::LogsRead(list) => {
            for entry in &mut list.entries {
                redact_log_entry(entry, level);
            }
        }
        Reply::ProfileRead(text) => *text = redact_source_with(text, hide),
        Reply::ProfileList(list) => {
            for profile in list {
                for source in [&mut profile.source, &mut profile.provider] {
                    *source = source.as_deref().map(hide_query);
                }
            }
        }
        Reply::DeviceGet(view) => {
            rivulet_config::structure::hide_device_secrets(&mut view.settings)
        }
        Reply::ConfigGet(page) => {
            // The page is cut from this afterwards.
            if let Some(view) = page.view_mut() {
                value(&mut view.config);
                value(&mut view.file.config);
                if let Some(text) = &mut view.file.text {
                    *text = redact_source_with(text, hide);
                }
                if hide_queries {
                    hide_overlays(&mut view.overlays);
                }
                if hide_places {
                    only_name(&mut view.file.path);
                }
            }
        }
        Reply::OverlayList(overlays) => {
            if hide_queries {
                hide_overlays(overlays);
            }
        }
        Reply::ManagedStatusMethod(status) => {
            if let Some(status) = status {
                status.source = hide_query(&status.source);
            }
        }
        Reply::ManagedUpdate(status) => status.source = hide_query(&status.source),
        Reply::ConfigPlan(preview) => {
            if let Some(file) = &mut preview.file {
                *file = redact_source_with(file, hide);
            }
        }
        Reply::InsightTimelineMethod(timeline) => {
            for entry in &mut timeline.entries {
                redact_event_data(&mut entry.event, level);
            }
        }
        Reply::AttentionList(items) => {
            for item in items {
                redact_attention(&mut item.kind, level);
            }
        }
        Reply::ObservationsList(list) if hide_queries => {
            list.iter_mut().for_each(hide_portal_query);
        }
        Reply::ConclusionsList(list) => {
            for conclusion in list {
                redact_conclusion(conclusion, level);
            }
        }
        Reply::NetworkList(_)
        | Reply::NetworkSetName(_)
        | Reply::NetworkReportWifiName(_)
        | Reply::DaemonUpgrade(_)
        | Reply::DaemonUpdate(_)
        | Reply::UpdateInstall(_)
        | Reply::UpdateStatus(_)
        | Reply::UpdateCheck(_)
        | Reply::UpdateDownload(_)
        | Reply::UpdateTake(_)
        | Reply::UpdateCancel(_)
        | Reply::UpdateSet(_)
        | Reply::StandbyGet(_)
        | Reply::StandbySet(_)
        | Reply::ProfileCreate(_)
        | Reply::ProfileRename(_)
        | Reply::ProfileDelete(_)
        | Reply::ProfileSwitch(_)
        | Reply::ProfileWrite(_)
        | Reply::ConfigFactsMethod(_)
        // Names and counts; the operations come without their values.
        | Reply::ConfigHistory(_)
        | Reply::ConfigApply(_)
        | Reply::ConfigConvert(_)
        | Reply::ConfigImport(_)
        | Reply::ConfigRollback(_)
        | Reply::ConfigTakeover(_)
        | Reply::ConfigHandBack(_)
        | Reply::ConfigWrite(_)
        | Reply::OverlayAdd(_)
        | Reply::OverlayRemove(_)
        | Reply::TrafficHistoryMethod(_)
        | Reply::TrafficMinuteMethod(_)
        | Reply::InsightServicesMethod(_)
        | Reply::InsightIconMethod(_)
        | Reply::InsightHistoryMethod(_)
        | Reply::InsightReviewMethod(_)
        | Reply::InsightIncidentsMethod(_)
        | Reply::InsightExportMethod(_)
        | Reply::InsightFindingsMethod(_)
        | Reply::InsightOutboundsMethod(_)
        | Reply::InsightNodesMethod(_)
        | Reply::InsightNodeMethod(_)
        | Reply::InsightNetworksMethod(_)
        | Reply::InsightAppsMethod(_)
        | Reply::InsightOriginsMethod(_)
        | Reply::InsightTargetsMethod(_)
        | Reply::InsightReportMethod(_)
        | Reply::InsightOverviewMethod(_)
        | Reply::InsightProblemsMethod(_)
        | Reply::InsightProblemMethod(_)
        | Reply::InsightSitesMethod(_)
        | Reply::InsightSiteMethod(_)
        | Reply::InsightOutboundUsageMethod(_)
        | Reply::LogsSetLevel(_)
        | Reply::ObservationsList(_)
        | Reply::ObservationsClear(_)
        | Reply::CaptiveBypass(_)
        | Reply::AgentChangesMethod(_)
        | Reply::AgentUndo(_)
        | Reply::StateGet(_)
        | Reply::SelectorSelect(_)
        | Reply::OutboundsTest(_)
        | Reply::ModeSet(_)
        | Reply::DeviceSet(_)
        | Reply::CaptureGet(_)
        | Reply::CaptureSet(_)
        | Reply::FlowsList(_)
        | Reply::FlowsGroups(_)
        | Reply::FlowsClose(_)
        | Reply::RouteExplain(_)
        | Reply::DiagnoseRun(_)
        | Reply::DnsQueryMethod(_)
        | Reply::StatsGet(_)
        | Reply::EventsSubscribe(_)
        | Reply::ConfigSchema(_)
        | Reply::RouteHitsMethod(_)
        | Reply::RoutePreviewMethod(_)
        | Reply::SubscriptionList(_)
        | Reply::SubscriptionUpdateMethod(_)
        | Reply::SubscriptionParseMethod(_)
        | Reply::SubscriptionPreviewMethod(_)
        | Reply::RuleSetMatchMethod(_)
        | Reply::DomainRegistrable(_)
        | Reply::LinkStatusMethod(_)
        | Reply::LinkPairMethod(_)
        | Reply::LinkCancelPairing(_)
        | Reply::LinkJoinMethod(_)
        | Reply::LinkRenameMethod(_)
        | Reply::LinkRemove(_)
        | Reply::LinkAllow(_)
        | Reply::LinkAllowManage(_)
        | Reply::LinkAllowFollow(_)
        | Reply::LinkDisallowFollow(_)
        | Reply::LinkDisallow(_)
        | Reply::LinkQueryMethod(_)
        | Reply::LinkChangeMethod(_)
        | Reply::LinkProfiles(_)
        | Reply::FollowStartMethod(_)
        | Reply::FollowStatusMethod(_)
        | Reply::FollowUpdate(_)
        | Reply::FollowStop(_)
        | Reply::TailscaleFileList(_)
        | Reply::TailscaleFileTake(_)
        | Reply::TailscaleFileDelete(_)
        | Reply::TailscaleFileSend(_)
        | Reply::TailscaleFileCancel(_)
        | Reply::TailscalePingMethod(_) => (),
        Reply::TailscaleStatusMethod(list) => {
            list.iter_mut().for_each(|s| redact_tailscale(s, level));
        }
        Reply::TailscaleLoginMethod(status) | Reply::TailscaleSetExitNodeMethod(status) => {
            redact_tailscale(status, level);
        }
    }
}

/// Reduces an event for an account: a component's error message is replaced
/// by its category, since protocol errors can quote credentials. Deliberately
/// exhaustive: a new event must decide whether it carries such text.
///
/// Accounts below `destructive` (`level`) also get the queries of URLs in
/// warnings and log messages hidden, as in rule-set states.
fn redact_event(update: &mut Update, level: OperationLevel) {
    if let Update::Event(notice) = update {
        redact_event_data(&mut notice.event, level);
    }
}

/// [`redact_event`] for an event alone, also those of `insight.timeline`.
fn redact_event_data(event: &mut Event, level: OperationLevel) {
    let hide_queries = rank(level) < rank(OperationLevel::Destructive);
    match event {
        Event::UpdateChanged(status) => {
            status.path = None;
            status.error = status.error.as_deref().map(hide_queries_in);
        }
        Event::StateProblem(p) if hide_queries => hide_queries_opt(&mut p.error),
        Event::ConfigProblem(p) if hide_queries => match p {
            crate::ConfigProblem::FilesNotReloaded { error }
            | crate::ConfigProblem::ExpiryFailed { error } => *error = hide_queries_in(error),
            crate::ConfigProblem::ProfileFallback {
                error,
                remove_error,
                ..
            } => {
                hide_queries_opt(error);
                hide_queries_opt(remove_error);
            }
            crate::ConfigProblem::ConversionSkipped { .. }
            | crate::ConfigProblem::DeviceDiffers { .. }
            | crate::ConfigProblem::ServiceDeviceKept { .. } => (),
        },
        Event::ResourceProblem(p) => match p {
            // Download errors can quote a redirect's location.
            crate::ResourceProblem::ServiceCatalogFailed {
                category, error, ..
            } => {
                *error = serde_json::to_value(*category)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_default();
            }
            crate::ResourceProblem::ServiceCatalogUrl { url, error } if hide_queries => {
                *url = hide_queries_in(url);
                *error = hide_queries_in(error);
            }
            crate::ResourceProblem::CacheUnusable { error, .. } if hide_queries => {
                hide_queries_opt(error);
            }
            _ => (),
        },
        Event::RoutingProblem(crate::RoutingProblem::UdpFailed {
            category, error, ..
        }) => *error = category.clone(),
        Event::SystemProblem(p) if hide_queries => match p {
            crate::SystemProblem::LeftoverFailed { error, .. }
            | crate::SystemProblem::SystemProxyFailed { error }
            | crate::SystemProblem::SystemProxyRestoreFailed { error }
            | crate::SystemProblem::BypassRoutesFailed { error }
            | crate::SystemProblem::BlockWhenDownFailed { error }
            | crate::SystemProblem::RedemptionRoutesFailed { error }
            | crate::SystemProblem::BatchIoDisabled { error, .. } => {
                *error = hide_queries_in(error);
            }
            crate::SystemProblem::LeftoverReverted { .. }
            | crate::SystemProblem::PfReferenceKept
            | crate::SystemProblem::RoutingLoop { .. } => (),
        },
        Event::ControlProblem(p) if hide_queries => match p {
            crate::ControlProblem::HttpFailed { error, .. }
            | crate::ControlProblem::UnixUserUnknown { error, .. }
            | crate::ControlProblem::CertificateKept { error, .. } => {
                *error = hide_queries_in(error);
            }
            crate::ControlProblem::Plaintext { .. } => (),
        },
        Event::OverlayAdded(overlay)
        | Event::OverlayRemoved(overlay)
        | Event::OverlayExpired(overlay)
            if hide_queries =>
        {
            hide_overlay_queries(&mut overlay.ops)
        }
        Event::OverlayInvalidated(invalidation) if hide_queries => {
            hide_overlay_queries(&mut invalidation.overlay.ops)
        }
        Event::ObservationAdded(o) | Event::ObservationCleared(o) if hide_queries => {
            hide_portal_query(o);
        }
        Event::AttentionRaised(item) | Event::AttentionUpdated(item) => {
            redact_attention(&mut item.kind, level);
        }
        Event::ConclusionStarted(c) | Event::ConclusionUpdated(c) => redact_conclusion(c, level),
        Event::ConclusionEnded(e) => redact_conclusion(&mut e.conclusion, level),
        Event::Log(entry) => redact_log_entry(entry, level),
        Event::ComponentError(error) => error.message = error.category.clone(),
        Event::TailscaleStatus(status) => {
            redact_error(&mut status.error);
            if !sees_login_url(level) {
                status.login_url = None;
            }
        }
        // Download errors can quote a redirect's location.
        Event::SubscriptionFailed(failure) => {
            failure.error = hide_queries_in(&failure.error);
        }
        Event::RuleSetFailed(failure) => {
            failure.error = serde_json::to_value(failure.category)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default();
        }
        Event::FlowOpened(_)
        | Event::FlowClosed(_)
        | Event::FlowRejected(_)
        | Event::ProfileChanged(_)
        | Event::ProfileListChanged(_)
        | Event::ConfigApplied(_)
        | Event::ComponentRebuilt(_)
        | Event::SelectorChanged(_)
        | Event::GroupSwitched(_)
        | Event::LatencyTested(_)
        | Event::RuleSetUpdated(_)
        | Event::SubscriptionUpdated(_)
        | Event::ManagedFailed(_)
        | Event::ManagedPending(_)
        | Event::OverlayAdded(_)
        | Event::OverlayRemoved(_)
        | Event::OverlayExpired(_)
        | Event::OverlayInvalidated(_)
        | Event::StateProblem(_)
        | Event::ConfigProblem(_)
        | Event::RoutingProblem(_)
        | Event::SystemProblem(_)
        | Event::ControlProblem(_)
        | Event::RoutesChanged(_)
        | Event::FakeipChanged(_)
        | Event::SocketFailed(_)
        | Event::SystemResumed(_)
        | Event::NetworkChanged(_)
        | Event::NetworkNamed(_)
        | Event::ObservationAdded(_)
        | Event::ObservationCleared(_)
        | Event::MemoryReclaimed(_)
        | Event::InsightFindingStarted(_)
        | Event::InsightFindingEnded(_)
        | Event::AttentionResolved(_)
        | Event::TaildropReceived(_)
        | Event::TaildropSending(_)
        | Event::Traffic(_)
        | Event::TrafficTotal(_)
        | Event::ModeChanged(_)
        | Event::AgentChanges(_)
        | Event::LinkChanged(_)
        | Event::LinkViewed(_)
        | Event::FollowChanged(_)
        | Event::CaptureChanged(_)
        | Event::Lifecycle(_) => (),
    }
}

/// A log line, and the event it logs as that event alone would be.
fn redact_log_entry(entry: &mut crate::types::LogEntry, level: OperationLevel) {
    if rank(level) < rank(OperationLevel::Destructive) {
        entry.message = hide_queries_in(&entry.message);
    }
    if let Some(event) = entry.event.as_deref_mut() {
        redact_event_data(event, level);
    }
}

/// Keeps only the category of a Tailscale endpoint's error (the part before
/// the first colon), as for component errors. Whoever has the
/// login URL can approve the node into a tailnet of their own, so only
/// accounts that may change the state get it.
fn sees_login_url(level: OperationLevel) -> bool {
    rank(level) >= rank(OperationLevel::ModifyState)
}

/// The login pages of an attention item, as those of its conclusion.
fn redact_attention(kind: &mut crate::types::AttentionKind, level: OperationLevel) {
    use crate::types::AttentionKind;
    match kind {
        AttentionKind::CaptivePortal(portal) if rank(level) < rank(OperationLevel::Destructive) => {
            hide_queries_opt(&mut portal.portal);
        }
        AttentionKind::TailscaleNeedsLogin(tailscale)
        | AttentionKind::TailscaleNeedsApproval(tailscale)
            if !sees_login_url(level) =>
        {
            tailscale.login_url = None;
        }
        _ => {}
    }
}

/// A conclusion's login pages: the portal's without its query, Tailscale's
/// only for those who may see it.
fn redact_conclusion(conclusion: &mut crate::types::Conclusion, level: OperationLevel) {
    if rank(level) < rank(OperationLevel::Destructive)
        && let Some(portal) = conclusion.args.get_mut("portal")
    {
        *portal = hide_queries_in(portal);
    }
    if !sees_login_url(level) {
        conclusion.args.remove("login_url");
    }
}

/// A captive portal's address can carry the device's hardware address or
/// a session token in its query.
fn hide_portal_query(observation: &mut crate::types::PathObservation) {
    if let crate::types::PathFact::CaptivePortal {
        portal: Some(portal),
    } = &mut observation.fact
    {
        *portal = hide_queries_in(portal);
    }
}

fn redact_tailscale(status: &mut crate::types::TailscaleStatus, level: OperationLevel) {
    redact_error(&mut status.error);
    if !sees_login_url(level) {
        status.login_url = None;
    }
}

fn hide_queries_opt(text: &mut Option<String>) {
    if let Some(text) = text {
        *text = hide_queries_in(text);
    }
}

fn redact_error(error: &mut Option<String>) {
    if let Some(error) = error
        && let Some((category, _)) = error.split_once(':')
    {
        *error = category.to_owned();
    }
}

/// The system users accepted on the control socket, shared with the server
/// so it can be changed while running.
///
/// When users other than the daemon's own are allowed, the server opens the
/// socket file (0666) and its directory (0711) to everyone and relies on the
/// peer credential check alone; otherwise they stay 0600 and 0700. On
/// Windows the named pipe's access list names them.
///
/// It can also allow whoever is logged in at the console
/// ([`LocalUsers::with_console_user`]), looked up again for every connection
/// so a switch of user is followed.
#[derive(Clone)]
pub struct LocalUsers {
    uids: Arc<RwLock<BTreeSet<UserId>>>,
    changed: Arc<watch::Sender<()>>,
    console: Option<fn() -> Option<UserId>>,
}
impl std::fmt::Debug for LocalUsers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalUsers")
            .field("uids", &self.uids)
            .field("console", &self.console.is_some())
            .finish()
    }
}

impl LocalUsers {
    /// Allows exactly these user IDs.
    pub fn new(uids: impl IntoIterator<Item = UserId>) -> Self {
        Self {
            uids: Arc::new(RwLock::new(uids.into_iter().collect())),
            changed: Arc::new(watch::channel(()).0),
            console: None,
        }
    }
    /// Also allows the user logged in at the console ([`console_user`]).
    #[must_use]
    pub fn with_console_user(self) -> Self {
        self.with_console(console_user)
    }
    pub(crate) fn with_console(mut self, lookup: fn() -> Option<UserId>) -> Self {
        self.console = Some(lookup);
        self
    }
    /// Whether the console user is allowed besides the listed ones.
    pub fn allows_console_user(&self) -> bool {
        self.console.is_some()
    }
    /// Only the effective user of this process.
    pub fn current() -> Self {
        Self::new([current_user()])
    }
    /// Replaces the allowed user IDs. Connections already accepted stay.
    pub fn set(&self, uids: impl IntoIterator<Item = UserId>) {
        let uids: BTreeSet<UserId> = uids.into_iter().collect();
        let mut current = self.uids.write().unwrap();
        if *current != uids {
            *current = uids;
            drop(current);
            self.changed.send_replace(());
        }
    }
    /// Whether `uid` may connect.
    pub fn allows(&self, uid: &UserId) -> bool {
        self.uids.read().unwrap().contains(uid)
            || self
                .console
                .is_some_and(|lookup| lookup().as_ref() == Some(uid))
    }
    /// The listed users besides the one this process runs as.
    pub(crate) fn others(&self) -> Vec<UserId> {
        let me = current_user();
        let mut others: Vec<UserId> = self.uids.read().unwrap().iter().cloned().collect();
        others.retain(|user| *user != me);
        others
    }
    /// Whether anyone besides the effective user may be allowed.
    #[cfg(unix)]
    pub(crate) fn shared(&self) -> bool {
        self.console.is_some() || !self.others().is_empty()
    }
    pub(crate) fn watch(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }
}
impl Default for LocalUsers {
    fn default() -> Self {
        Self::current()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Apply, ConfigInput, Empty};

    fn apply(actor: Option<&str>) -> Request {
        Request::ConfigApply(Apply {
            input: ConfigInput::Config("{}".into()),
            base_generation: 1,
            base_dir: None,
            connection_policy: None,
            actor: actor.map(Into::into),
            account: Some("forged".into()),
        })
    }

    #[test]
    fn levels_and_actor() {
        let reader = Caller {
            actor: Some("phone".into()),
            max_level: OperationLevel::ReadOnly,
        };
        let mut request = apply(Some("someone else"));
        let error = reader.authorize(&mut request, None, None).unwrap_err();
        assert_eq!(error.code, ErrorCode::Forbidden as i32);
        assert!(error.message.contains("modify_state"), "{error:?}");
        let named = serde_json::json!("agent\n");
        assert_eq!(
            reader
                .authorize(&mut Request::StateGet(Empty {}), Some(&named), None)
                .unwrap(),
            Requester::default()
        );

        let admin = Caller {
            actor: Some("admin".into()),
            max_level: OperationLevel::Destructive,
        };
        let mut request = apply(Some("someone else"));
        let requester = admin.authorize(&mut request, Some(&named), None).unwrap();
        assert_eq!(requester.actor.as_deref(), Some("admin"));
        assert_eq!(requester.account.as_deref(), Some("admin"));
        let Request::ConfigApply(apply) = request else {
            unreachable!()
        };
        assert_eq!(apply.actor.as_deref(), Some("admin"));
        assert_eq!(apply.account.as_deref(), Some("admin"));

        let mut request = self::apply(Some("cli"));
        let requester = Caller::local()
            .authorize(&mut request, Some(&named), None)
            .unwrap();
        assert_eq!(requester.actor.as_deref(), Some("cli"), "its own first");
        let Request::ConfigApply(apply) = request else {
            unreachable!()
        };
        assert_eq!(apply.actor.as_deref(), Some("cli"));
        assert_eq!(apply.account, None, "only the server sets it");

        // The name beside the parameters serves every other change.
        let mut request = self::apply(None);
        Caller::local()
            .authorize(&mut request, Some(&named), None)
            .unwrap();
        let Request::ConfigApply(apply) = request else {
            unreachable!()
        };
        assert_eq!(apply.actor.as_deref(), Some("agent"));
        let mut request = Request::StandbySet(crate::types::Standby { standby: true });
        let requester = Caller::local()
            .authorize(&mut request, Some(&named), None)
            .unwrap();
        assert_eq!(requester.actor.as_deref(), Some("agent"));
        assert_eq!(requester.account, None);
    }

    #[test]
    fn accounts_get_redacted_file_text_and_error_categories() {
        let view = crate::types::ConfigView {
            generation: 1,
            config: serde_json::json!({}),
            file: crate::types::FileLayer {
                    profile: None,
                config: serde_json::json!({}),
                path: Some("/c.jsonc".into()),
                from_file: true,
                text: Some(
                    "{\"control\": {\"accounts\": [{\"username\": \"a\", \"password_hash\": \"$argon2id$secret\"}]}} // kept\n"
                        .into(),
                ),
            },
            overlays: Vec::new(),
            rule_blocks: Vec::new(),
            rule_comments: Vec::new(),
            managed_sections: Vec::new(),
            subscriptions: Default::default(),
            conversion_report: None,
        };
        let mut reply = Reply::ConfigGet(crate::types::ConfigPage::new(view, 0));
        redact(&mut reply, OperationLevel::Destructive);
        let text = reply.encode("config.get").unwrap()["text"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(
            !text.contains("secret") && text.contains("// kept"),
            "{text}"
        );

        let mut update = Update::Event(crate::Notice {
            generation: 1,
            actor: None,
            account: None,
            event: Event::ComponentError(crate::ComponentError {
                tag: "proxy".into(),
                message: "said: password hunter2".into(),
                details: None,
                category: "protocol".into(),
                target: None,
            }),
        });
        redact_event(&mut update, OperationLevel::Destructive);
        let Update::Event(notice) = update else {
            unreachable!()
        };
        assert!(matches!(notice.event, Event::ComponentError(e) if e.message == "protocol"));

        // A log line's event is redacted as the event alone, in `log`
        // events and in `logs.read`.
        let failure = || crate::RuleSetFailure {
            tag: "geo".into(),
            category: crate::RuleSetErrorKind::Redirect,
            error: "redirect to 'https://x.test/?token=hunter2': bad".into(),
            details: None,
            fallback: crate::RuleSetFallback::Cached,
            next_attempt_ms: None,
        };
        let entry = crate::types::LogEntry {
            seq: 1,
            time_ms: 0,
            level: crate::types::LogLevel::Warn,
            message: "rule set 'geo' from https://x.test/?token=hunter2".into(),
            event: Some(Box::new(Event::RuleSetFailed(failure()))),
        };
        let leaks = |entry: &crate::types::LogEntry| {
            serde_json::to_string(entry).unwrap().contains("hunter2")
        };
        let mut update = Update::Event(crate::Notice {
            generation: 1,
            actor: None,
            account: None,
            event: Event::Log(entry.clone()),
        });
        redact_event(&mut update, OperationLevel::ModifyState);
        let Update::Event(crate::Notice {
            event: Event::Log(logged),
            ..
        }) = update
        else {
            unreachable!()
        };
        assert!(!leaks(&logged), "{logged:?}");
        let mut reply = Reply::LogsRead(crate::types::LogList {
            entries: vec![entry],
            level: crate::types::LogLevel::Info,
            capacity: 1,
        });
        redact(&mut reply, OperationLevel::ModifyState);
        let Reply::LogsRead(list) = reply else {
            unreachable!()
        };
        assert!(!leaks(&list.entries[0]), "{:?}", list.entries[0]);

        let mut update = Update::Event(crate::Notice {
            generation: 1,
            actor: None,
            account: None,
            event: Event::RuleSetFailed(crate::RuleSetFailure {
                tag: "geo".into(),
                category: crate::RuleSetErrorKind::Redirect,
                error: "redirect to 'https://x.test/?token=hunter2': bad".into(),
                details: None,
                fallback: crate::RuleSetFallback::Cached,
                next_attempt_ms: Some(1),
            }),
        });
        redact_event(&mut update, OperationLevel::Destructive);
        let Update::Event(notice) = update else {
            unreachable!()
        };
        assert!(matches!(notice.event, Event::RuleSetFailed(f) if f.error == "redirect"));
    }

    #[test]
    fn read_only_accounts_get_no_login_url() {
        let status = || {
            serde_json::from_value::<crate::types::TailscaleStatus>(serde_json::json!({
                "name": "ts", "state": "needs_login",
                "login_url": "https://login.example/a/123", "error": "control: refused by x",
                "peers": []
            }))
            .unwrap()
        };
        for (level, shown) in [
            (OperationLevel::ReadOnly, false),
            (OperationLevel::TestTraffic, false),
            (OperationLevel::ModifyState, true),
            (OperationLevel::Destructive, true),
        ] {
            let mut reply = Reply::TailscaleStatusMethod(vec![status()]);
            redact(&mut reply, level);
            let Reply::TailscaleStatusMethod(list) = reply else {
                unreachable!()
            };
            assert_eq!(list[0].login_url.is_some(), shown, "{level:?}");
            assert_eq!(list[0].error.as_deref(), Some("control"));
            let update = crate::types::TailscaleStatusUpdate::between(None, &status()).unwrap();
            let mut event = Update::Event(crate::Notice {
                generation: 1,
                actor: None,
                account: None,
                event: Event::TailscaleStatus(update),
            });
            redact_event(&mut event, level);
            let Update::Event(notice) = event else {
                unreachable!()
            };
            assert!(
                matches!(notice.event, Event::TailscaleStatus(u) if u.login_url.is_some() == shown)
            );
            let mut kind = serde_json::from_value(serde_json::json!({
                "kind": "tailscale_needs_login",
                "data": {"endpoint": "ts", "login_url": "https://login.example/a/123"}
            }))
            .unwrap();
            redact_attention(&mut kind, level);
            let kind = serde_json::to_string(&kind).unwrap();
            assert_eq!(kind.contains("login.example"), shown, "{level:?}");
        }
    }

    #[test]
    fn accounts_below_destructive_get_rule_set_urls_without_queries() {
        assert_eq!(
            hide_query("https://r.test/a.srs?token=x#f"),
            "https://r.test/a.srs?(redacted)"
        );
        assert_eq!(hide_query("https://r.test/a.srs#f"), "https://r.test/a.srs");
        assert_eq!(hide_query("http://r.test/a"), "http://r.test/a");
        assert_eq!(
            hide_queries_in(
                "not updated (redirect to 'https://r.test/b?k=1': x); see http://a.test/?q"
            ),
            "not updated (redirect to 'https://r.test/b?(redacted)': x); see http://a.test/?(redacted)"
        );
        let list = || {
            serde_json::from_value::<Vec<crate::types::RuleSetStatus>>(serde_json::json!([
                {"name": "geo", "type": "remote", "format": "binary",
                 "source": "https://r.test/geo.srs?token=secret", "entries": 1,
                 "error": "redirect to 'https://r.test/x?token=secret': bad"},
                {"name": "local", "type": "local", "format": "source", "source": "a?b.json", "entries": 1},
            ]))
            .unwrap()
        };
        let mut reply = Reply::RuleSetList(list());
        redact(&mut reply, OperationLevel::ModifyState);
        let Reply::RuleSetList(hidden) = reply else {
            unreachable!()
        };
        assert_eq!(hidden[0].source, "https://r.test/geo.srs?(redacted)");
        assert!(!hidden[0].error.as_deref().unwrap().contains("secret"));
        assert_eq!(hidden[1].source, "a?b.json");
        let mut reply = Reply::RuleSetList(list());
        redact(&mut reply, OperationLevel::Destructive);
        let Reply::RuleSetList(kept) = reply else {
            unreachable!()
        };
        assert_eq!(kept[0].source, "https://r.test/geo.srs?token=secret");
        let mut warning = Update::Event(crate::Notice {
            generation: 1,
            actor: None,
            account: None,
            event: Event::ConfigProblem(crate::ConfigProblem::FilesNotReloaded {
                error: "redirect to 'https://r.test/x?t=s'".into(),
            }),
        });
        redact_event(&mut warning, OperationLevel::ReadOnly);
        let Update::Event(notice) = warning else {
            unreachable!()
        };
        assert!(matches!(notice.event,
            Event::ConfigProblem(crate::ConfigProblem::FilesNotReloaded { error }) if !error.contains("t=s")));
    }

    #[test]
    fn level_mapping_preserves_order() {
        let levels = [
            AccessLevel::ReadOnly,
            AccessLevel::TestTraffic,
            AccessLevel::ModifyState,
            AccessLevel::Destructive,
        ];
        for pair in levels.windows(2) {
            assert!(rank(operation_level(pair[0])) < rank(operation_level(pair[1])));
        }
    }

    #[cfg(unix)]
    #[test]
    fn local_users_notify_changes() {
        let users = LocalUsers::new([1]);
        let mut watch = users.watch();
        assert!(users.allows(&1) && !users.allows(&2));
        users.set([1]);
        assert!(!watch.has_changed().unwrap());
        users.set([1, 2]);
        assert!(watch.has_changed().unwrap());
        watch.mark_unchanged();
        assert!(users.allows(&2));
    }

    #[cfg(unix)]
    #[test]
    fn the_console_user_is_looked_up_for_every_connection() {
        static CONSOLE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(501);
        fn lookup() -> Option<u32> {
            Some(CONSOLE.load(std::sync::atomic::Ordering::SeqCst)).filter(|&u| u != 0)
        }
        let plain = LocalUsers::new([0]);
        assert!(!plain.allows(&501) && !plain.allows_console_user());
        let users = LocalUsers::new([0]).with_console(lookup);
        assert!(users.allows_console_user() && users.shared());
        assert!(users.allows(&501) && users.allows(&0) && !users.allows(&502));
        // Another user switches in.
        CONSOLE.store(502, std::sync::atomic::Ordering::SeqCst);
        assert!(users.allows(&502) && !users.allows(&501));
        // Nobody logged in: only the listed users.
        CONSOLE.store(0, std::sync::atomic::Ordering::SeqCst);
        assert!(!users.allows(&502) && users.allows(&0));
        // Replacing the list keeps the console user allowed.
        CONSOLE.store(501, std::sync::atomic::Ordering::SeqCst);
        users.set([0, 7]);
        assert!(users.allows(&501) && users.allows(&7));
    }
}
