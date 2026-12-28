//! The daemon's recent log: a bounded ring of entries.
use rivulet_control::{
    Event, RejectMethod,
    types::{LogEntry, LogLevel, LogList, LogQuery, Network, Overlay},
};
use rivulet_core::error::{FlowError, FlowErrorKind};
use std::{
    collections::VecDeque,
    error::Error as _,
    sync::{
        Mutex,
        atomic::{AtomicU8, Ordering},
    },
};

/// Every level, most severe first.
const LEVELS: [LogLevel; 5] = [
    LogLevel::Error,
    LogLevel::Warn,
    LogLevel::Info,
    LogLevel::Debug,
    LogLevel::Trace,
];

/// Position of `level` in [`LEVELS`].
fn level_index(level: LogLevel) -> u8 {
    LEVELS.iter().position(|l| *l == level).unwrap_or(2) as u8
}

/// The level an event is logged at, if it is logged.
pub(crate) fn level_of(event: &Event) -> Option<LogLevel> {
    Some(match event {
        // Their observations and attention items are logged already.
        Event::FlowOpened(_)
        | Event::FlowClosed(_)
        | Event::FlowRejected(_)
        | Event::ConclusionStarted(_)
        | Event::ConclusionUpdated(_)
        | Event::ConclusionEnded(_)
        // Each change is logged as it is made.
        | Event::AgentChanges(_)
        | Event::LinkChanged(_) => LogLevel::Debug,
        // Still on the network it was: `routes_changed` says what changed.
        Event::NetworkChanged(change)
            if change.previous.is_some()
                && change.previous.as_ref() == change.network.as_ref().map(|n| &n.id) =>
        {
            LogLevel::Debug
        }
        Event::FollowChanged(status) => match status.state {
            rivulet_control::types::FollowState::Current
            | rivulet_control::types::FollowState::Unreachable => LogLevel::Info,
            _ => LogLevel::Warn,
        },
        Event::LinkViewed(_) => LogLevel::Info,
        Event::ProfileChanged(_)
        | Event::ProfileListChanged(_)
        | Event::ConfigApplied(_)
        | Event::ComponentRebuilt(_)
        | Event::SelectorChanged(_)
        | Event::GroupSwitched(_)
        | Event::LatencyTested(_)
        | Event::RuleSetUpdated(_)
        | Event::SubscriptionUpdated(_)
        | Event::OverlayAdded(_)
        | Event::OverlayRemoved(_)
        | Event::OverlayExpired(_)
        | Event::SystemResumed(_)
        | Event::NetworkChanged(_)
        | Event::RoutesChanged(_)
        | Event::ObservationAdded(_)
        | Event::ObservationCleared(_)
        | Event::MemoryReclaimed(_)
        | Event::InsightFindingStarted(_)
        | Event::InsightFindingEnded(_)
        | Event::AttentionRaised(_)
        | Event::AttentionUpdated(_)
        | Event::AttentionResolved(_)
        | Event::ModeChanged(_)
        | Event::FakeipChanged(_)
        | Event::CaptureChanged(_) => LogLevel::Info,
        // The final download outcome reports an access refusal once.
        Event::RoutingProblem(rivulet_control::RoutingProblem::DirectRetry { cause, .. })
            if matches!(cause.as_str(), "download.refused" | "download.not_found") => return None,
        Event::OverlayInvalidated(_)
        | Event::SocketFailed(_)
        | Event::StateProblem(_)
        | Event::ConfigProblem(_)
        | Event::ResourceProblem(_)
        | Event::RoutingProblem(_)
        | Event::SystemProblem(_)
        | Event::ControlProblem(_)
        | Event::RuleSetFailed(_)
        | Event::SubscriptionFailed(_)
        | Event::ManagedFailed(_)
        | Event::ManagedPending(_) => LogLevel::Warn,
        // Logged by the engine with the error's category only.
        // Names stay out of the log.
        Event::NetworkNamed(_) | Event::UpdateChanged(_) => return None,
        Event::ComponentError(_) | Event::Traffic(_) | Event::TrafficTotal(_) | Event::Log(_) => {
            return None;
        }
        Event::Lifecycle(step) => {
            use rivulet_control::Lifecycle as L;
            match step {
                L::ClosingFlows { .. }
                | L::HandoverTunMissing { .. }
                | L::HandoverUnconfirmed { .. }
                | L::UpgradeResumed
                | L::UpdateRestarting { .. } => LogLevel::Warn,
                L::ReloadFailed { .. } | L::UpgradeFailed { .. } | L::ControlStopped { .. } => {
                    LogLevel::Error
                }
                _ => LogLevel::Info,
            }
        }
        Event::TailscaleStatus(_) => LogLevel::Debug,
        Event::TaildropReceived(_) => LogLevel::Info,
        Event::TaildropSending(s) => match s.state {
            rivulet_control::types::TaildropSendState::Sending => LogLevel::Debug,
            rivulet_control::types::TaildropSendState::Failed => LogLevel::Warn,
            _ => LogLevel::Info,
        },
    })
}

/// How following a configuration of a paired device is going.
fn following(status: &rivulet_control::types::FollowStatus) -> String {
    let source = &status.source;
    let what = format!(
        "'{}' follows '{}' on '{}'",
        status.name,
        source.profile,
        source.device_name.as_deref().unwrap_or(&source.device)
    );
    match &status.problem {
        Some(problem) => format!("{what}: {}", problem.error),
        None => what,
    }
}

/// What an observation is about, without the name a DNS one is about.
fn observation(o: &rivulet_control::types::PathObservation) -> String {
    use rivulet_control::types::{ObservationPath, PathFact};
    let fact = match o.fact {
        PathFact::Ipv6Unreachable => "IPv6 unreachable",
        PathFact::SuspectDns { .. } => "suspect DNS answer",
        PathFact::QuicUnreachable => "QUIC unreachable",
        PathFact::MtuBlackhole => "large packets lost (MTU black hole)",
        PathFact::CaptivePortal { .. } => "captive portal (web login)",
    };
    match &o.path {
        ObservationPath::Direct { .. } => format!("{fact} on direct connections"),
        ObservationPath::Node { tag, .. } => format!("{fact} through '{tag}'"),
    }
}

/// An attention item's kind with its data, such as `node 'hk' fails: 4
/// failures in 12.0 s, mostly tls (group 'proxy')`.
fn attention(kind: &rivulet_control::types::AttentionKind) -> String {
    use rivulet_control::types::AttentionKind;
    match kind {
        AttentionKind::NodeDown(n) => format!(
            "node '{}' fails: {} failure{} in {}, mostly {}{}",
            n.outbound,
            n.failures,
            if n.failures == 1 { "" } else { "s" },
            seconds(n.window_ms),
            snake(n.stage),
            n.group
                .as_ref()
                .map(|g| format!(" (group '{g}')"))
                .unwrap_or_default()
        ),
        AttentionKind::GroupDown(g) => format!(
            "every member of group '{}' fails: {} of {} failed their probe",
            g.group, g.failed_members, g.members
        ),
        AttentionKind::LocalNetworkSlow(l) => format!(
            "the local network {} is worse than usual{}{}{}",
            l.network,
            match (l.stage, l.median_ms, l.reference_median_ms) {
                (Some(stage), Some(now), Some(usual)) => {
                    format!(": {} {now} ms, usually {usual} ms", snake(stage))
                }
                _ => String::new(),
            },
            l.cellular_median_ms
                .map(|c| format!(", {c} ms on cellular"))
                .unwrap_or_default(),
            l.loss_rate
                .map(|rate| format!(", {:.0}% lost", rate * 100.0))
                .unwrap_or_default()
        ),
        AttentionKind::DnsSlow(d) => format!(
            "DNS on the local network {} is slower: {} ms, usually {} ms ({})",
            d.network,
            d.median_ms,
            d.reference_median_ms,
            d.servers.join(", ")
        ),
        AttentionKind::DnsFailing(d) => format!(
            "DNS on the local network {} does not answer: {:.0}% failed ({})",
            d.network,
            d.failure_rate * 100.0,
            d.servers.join(", ")
        ),
        AttentionKind::LocalNetworkFailing(l) => format!(
            "the local network {} fails more: {:.0}% failed",
            l.network,
            l.failure_rate * 100.0
        ),
        AttentionKind::FlowLimit(f) => {
            format!("new flows keep being refused: all {} slots in use", f.limit)
        }
        AttentionKind::DeviceViewing(v) => format!(
            "'{}' {} this device{}",
            v.name,
            if v.looked_ms.is_some() {
                "looked a moment ago at"
            } else {
                "is looking at"
            },
            v.viewer
                .as_ref()
                .map(|viewer| format!(" ({viewer})"))
                .unwrap_or_default()
        ),
        AttentionKind::ChangeLeft(c) => format!(
            "a change '{}' made was not confirmed and could not be taken back",
            c.name
        ),
        AttentionKind::StateNotSaved(s) => format!(
            "state files keep failing to be written: {}",
            s.stores
                .iter()
                .map(|s| snake(*s))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        AttentionKind::ServiceDown(s) => format!(
            "flows to '{}' through {}: {:.0}% failed",
            s.service,
            s.outbounds
                .iter()
                .map(|o| format!("'{o}'"))
                .collect::<Vec<_>>()
                .join(", "),
            s.failure_rate * 100.0
        ),
        AttentionKind::CaptureExternal(c) => {
            format!(
                "another program changed the {}",
                snake(c.which).replace('_', " ")
            )
        }
        AttentionKind::SubscriptionExpiring(s) => format!(
            "subscription '{}' expires at {} ms",
            s.subscription, s.expire_ms
        ),
        AttentionKind::SubscriptionExpired(s) => format!(
            "subscription '{}' expired at {} ms",
            s.subscription, s.expire_ms
        ),
        AttentionKind::SubscriptionQuotaLow(q) => format!(
            "subscription '{}' has little traffic left: {} of {} bytes used",
            q.subscription, q.used_bytes, q.total_bytes
        ),
        AttentionKind::SubscriptionUsedUp(q) => format!(
            "subscription '{}' used up its traffic: {} of {} bytes",
            q.subscription, q.used_bytes, q.total_bytes
        ),
        AttentionKind::RuleSetEmpty(r) => format!(
            "rule set '{}' matches nothing until it updates ({})",
            r.rule_set,
            snake(r.category)
        ),
        AttentionKind::TailscaleNeedsLogin(t) => format!("'{}' needs a login", t.endpoint),
        AttentionKind::TailscaleNeedsApproval(t) => {
            format!("'{}' waits for an admin to approve it", t.endpoint)
        }
        AttentionKind::ManagedFailed(m) => format!(
            "the managed configuration from {} could not update ({})",
            m.host,
            snake(m.category)
        ),
        AttentionKind::CaptivePortal(_) => "the network needs a web login".into(),
        AttentionKind::NodeSlow(n) => format!(
            "node '{}'{} is {}{}",
            n.outbound,
            if n.unsure {
                " or the local network"
            } else {
                ""
            },
            n.states
                .iter()
                .map(|s| snake(*s).replace('_', " "))
                .collect::<Vec<_>>()
                .join(" and "),
            n.group
                .as_ref()
                .map(|g| format!(" (group '{g}')"))
                .unwrap_or_default()
        ),
    }
}

/// A finding in a line: what, of how many aggregates, the part to blame and
/// the stages.
fn finding(f: &rivulet_control::types::InsightFinding) -> String {
    use rivulet_control::types::InsightCauseKind;
    let states: Vec<String> = f
        .states
        .iter()
        .map(|s| snake(s).replace('_', " "))
        .collect();
    let mut text = format!(
        "{} on network {} ({} aggregate{})",
        states.join(" and "),
        f.network,
        f.evidence.len(),
        if f.evidence.len() == 1 { "" } else { "s" }
    );
    if let Some(cause) = &f.cause {
        text.push_str(&match cause.kind {
            InsightCauseKind::LocalNetwork => ", the local network".to_owned(),
            InsightCauseKind::Dns => ", its DNS".to_owned(),
            InsightCauseKind::Outbound => format!(
                ", through outbound '{}'",
                cause.outbound.as_deref().unwrap_or_default()
            ),
            InsightCauseKind::Service => {
                format!(", to {}", cause.service.as_deref().unwrap_or_default())
            }
        });
        if cause.unsure {
            text.push_str(" or more");
        }
    }
    if !f.slower_stages.is_empty() {
        let stages: Vec<String> = f.slower_stages.iter().map(snake).collect();
        text.push_str(&format!("; slower: {}", stages.join(", ")));
    }
    if !f.failure_stages.is_empty() {
        let stages: Vec<String> = f.failure_stages.iter().map(snake).collect();
        text.push_str(&format!("; failing in: {}", stages.join(", ")));
    }
    text
}

/// A lifecycle step's line, as the daemon wrote it before it was an event.
fn lifecycle(step: &rivulet_control::Lifecycle) -> String {
    use rivulet_control::{ClosingCause, Lifecycle as L, ReloadFailure};
    match step {
        L::Started {
            build,
            generation,
            config,
            control_socket,
        } => match (config, control_socket) {
            (Some(config), Some(socket)) => format!(
                "rivulet {build} started: generation {generation}, config {config}, control socket {socket}"
            ),
            _ => format!("rivulet {build} started: generation {generation}"),
        },
        L::Stopping { signal } => format!("{signal}: shutting down"),
        L::Stopped => "stopped".into(),
        L::Draining { open, timeout_s } => {
            format!("waiting for open flows: {open} open, timeout {timeout_s} s")
        }
        L::ClosingFlows {
            open,
            cause,
            signal,
        } => match cause {
            ClosingCause::Timeout => format!("shutdown timeout; closing {open} open flows"),
            ClosingCause::Signal => format!(
                "{}: closing {open} open flows now",
                signal.as_deref().unwrap_or("signal")
            ),
            ClosingCause::HandoverTimeout => {
                format!("handed over: drain timeout; closing {open} open flows")
            }
        },
        L::TookOver => "took over: admitting connections".into(),
        L::HandedOver => "handed over: every flow finished".into(),
        L::ReloadIgnored => "SIGHUP ignored: this process handed over to a new one".into(),
        L::Reloading { config } => format!("SIGHUP: reloading configuration {config}"),
        L::Reloaded { generation } => format!("reload applied: generation {generation}"),
        L::ReloadFailed {
            cause,
            error,
            config,
            keeping,
        } => {
            let error = error.as_deref().unwrap_or_default();
            let keeping = keeping.map_or(String::new(), |g| format!("; keeping generation {g}"));
            match cause {
                ReloadFailure::Read => format!(
                    "reload failed: cannot read {}: {error}",
                    config.as_deref().unwrap_or_default()
                ),
                ReloadFailure::Invalid => {
                    format!("reload failed: configuration is invalid{keeping}")
                }
                ReloadFailure::Apply => format!("reload failed: {error}{keeping}"),
            }
        }
        L::UpgradeStarting { binary } => format!("upgrade: starting {binary}"),
        L::UpgradeSpawned { pid } => format!("upgrade: process {pid} started"),
        L::UpgradeTookOver {
            pid,
            build,
            elapsed_ms,
            draining,
            tun,
            drain_timeout_s,
        } => format!(
            "upgrade: process {pid} ({build}) took over in {elapsed_ms} ms; \
             finishing {draining} flows ({tun} through TUN) for at most {drain_timeout_s} s"
        ),
        L::UpgradeFailed { error } => format!("upgrade failed: {error}"),
        L::ControlStopped { error } => match error {
            Some(error) => format!("control server failed: {error}"),
            None => "control server stopped".into(),
        },
        L::LogLevelChanged { from, to } => {
            format!(
                "log level changed from {} to {}",
                from.as_str(),
                to.as_str()
            )
        }
        L::NoSleepNotification { reason } => {
            format!("no sleep notification ({reason}); sleeps are noticed from the clocks")
        }
        L::NetworkWatchLimited { error } => {
            format!("network changes are only noticed with a TUN inbound: {error}")
        }
        L::HandoverTunMissing { inbound } => format!(
            "TUN inbound '{inbound}' was handed over but is not in the configuration any more"
        ),
        L::HandoverUnconfirmed { error } => format!("upgrade: {error}"),
        L::UpgradeResumed => "the upgrade failed; this process goes on as before".into(),
        L::UpdateRestarting { error } => format!("update: {error}; restarting instead"),
    }
}

/// `12.3 s`.
fn seconds(ms: u64) -> String {
    format!("{}.{} s", ms / 1000, ms % 1000 / 100)
}

fn network(n: Network) -> &'static str {
    match n {
        Network::Tcp => "tcp",
        Network::Udp => "udp",
        Network::Icmp => "icmp",
        Network::Ip => "ip",
    }
}

fn overlay(o: &Overlay) -> String {
    match &o.actor {
        Some(actor) => format!("temporary modification {} by {actor}", o.id),
        None => format!("temporary modification {}", o.id),
    }
}

/// A flow error reduced to what is safe to log: its category, such as
/// `timeout`, and the I/O error kind behind it, such as `io (address in
/// use)`. The messages are left out because protocol errors can quote
/// credentials.
pub(crate) fn error_category(error: &FlowError) -> String {
    let kind = serde_json::to_value(error.kind)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "error".into());
    let io = std::iter::successors(error.source(), |&e| e.source())
        .find_map(|e| e.downcast_ref::<std::io::Error>())
        .map(std::io::Error::kind);
    match io {
        Some(io) if error.kind == FlowErrorKind::Io || io != std::io::ErrorKind::Other => {
            format!("{kind} ({io})")
        }
        _ => kind,
    }
}

pub(crate) fn snake<T: serde::Serialize>(value: T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// The line `publish` keeps for `event`, if its level is kept: the level,
/// the message and the event the line carries.
pub(crate) fn line(
    event: &Event,
    enabled: impl Fn(LogLevel) -> bool,
) -> Option<(LogLevel, String, Event)> {
    level_of(event)
        .filter(|level| enabled(*level))
        .map(|level| {
            let actor = rivulet_control::Requester::current().actor;
            let message = describe(event) + &event.by(actor.as_deref());
            (level, message, event.clone())
        })
}

/// A component error's line and the event it carries: the category in
/// place of the message, since protocol errors can quote credentials.
pub(crate) fn component_error_line(
    tag: &str,
    target: Option<String>,
    category: &str,
    details: Option<rivulet_core::reason::Reason>,
) -> (String, Event) {
    let message = match &target {
        Some(target) => format!("{tag}: {target}: {category}"),
        None => format!("{tag}: {category}"),
    };
    let event = Event::ComponentError(rivulet_control::ComponentError {
        tag: tag.to_owned(),
        message: category.to_owned(),
        category: category.to_owned(),
        details,
        target,
    });
    (message, event)
}

/// The log message of an event [`level_of`] logs. Events carry tags,
/// addresses and error categories, never credentials.
pub(crate) fn describe(event: &Event) -> String {
    match event {
        Event::FlowOpened(f) => format!(
            "flow opened #{}: {} {} {} -> {} via {}",
            f.id,
            network(f.network),
            f.inbound,
            f.source,
            f.destination,
            f.route.outbound
        ),
        Event::FlowClosed(f) => {
            let mut text = format!(
                "flow closed #{} ({}) via {}: {} B up, {} B down",
                f.id,
                snake(f.reason),
                f.route.outbound,
                f.uploaded_bytes,
                f.downloaded_bytes
            );
            if let Some(error) = &f.error {
                text.push_str(&format!(", {error}"));
            }
            text
        }
        Event::FlowRejected(r) => format!(
            "flow {} #{}: {} {} {} -> {} by {}",
            match r.method {
                RejectMethod::Drop => "dropped",
                RejectMethod::Default => "rejected",
            },
            r.id,
            network(r.network),
            r.inbound,
            r.source,
            r.destination,
            r.reason
        ),
        // The identifier only: the Wi-Fi name stays out of the log.
        Event::NetworkChanged(n) => format!(
            "network {} ({}), was {}",
            n.network
                .as_ref()
                .map_or("offline".into(), |n| format!("{} {}", snake(n.kind), n.id)),
            snake(n.change),
            n.previous.as_deref().unwrap_or("offline")
        ),
        Event::ProfileChanged(p) => format!("current configuration profile: {}", p.name),
        Event::ProfileListChanged(_) => "configuration profile list changed".into(),
        Event::AgentChanges(_) => "changes by agents listed".into(),
        Event::LinkChanged(_) => "paired devices changed".into(),
        Event::LinkViewed(v) => format!(
            "'{}' is looking at this device{}",
            v.name,
            v.viewer
                .as_ref()
                .map_or_else(String::new, |viewer| format!(" ({viewer})"))
        ),
        Event::FollowChanged(status) => following(status),
        Event::ConfigApplied(v) => match &v.actor {
            Some(actor) => format!(
                "configuration generation {} applied by {actor}",
                v.generation
            ),
            None => format!("configuration generation {} applied", v.generation),
        },
        Event::CaptureChanged(change) if change.status.standby => format!(
            "device capture: {} (standing by)",
            crate::capture::ways(change.status.actual.system_proxy, change.status.actual.tun)
        ),
        Event::CaptureChanged(change) => format!(
            "device capture: desired {}, actual {}{}",
            crate::capture::ways(
                Some(change.status.desired.system_proxy),
                Some(change.status.desired.tun)
            ),
            crate::capture::ways(change.status.actual.system_proxy, change.status.actual.tun),
            change
                .status
                .reason
                .as_ref()
                .map_or(String::new(), |reason| format!(" ({reason})"))
        ),
        Event::ModeChanged(m) => match &m.actor {
            Some(actor) => format!("mode changed from {} to {} by {actor}", m.previous, m.mode),
            None => format!("mode changed from {} to {}", m.previous, m.mode),
        },
        Event::ComponentRebuilt(r) => format!(
            "{} '{}' rebuilt: {}",
            r.kind.replace('_', " "),
            r.tag,
            r.reason
        ),
        Event::SelectorChanged(s) => match &s.replaced {
            Some(old) => format!(
                "selector '{}': member '{old}' no longer exists; using default '{}'",
                s.group, s.member
            ),
            None => format!("selector {} selects {}", s.group, s.member),
        },
        Event::GroupSwitched(s) => format!(
            "group '{}' switched {:?} from {} to {} ({:?})",
            s.group,
            s.network,
            s.previous.as_deref().unwrap_or("-"),
            s.member.as_deref().unwrap_or("-"),
            s.reason
        ),
        Event::LatencyTested(r) => match (r.cold_ms, &r.error) {
            (Some(ms), _) => match r.unified_ms {
                Some(unified) => format!(
                    "latency of {}: {unified} ms, new connection {ms} ms ({})",
                    r.outbound, r.url
                ),
                None => format!(
                    "latency of {}: new connection {ms} ms ({})",
                    r.outbound, r.url
                ),
            },
            (None, Some(e)) => format!(
                "latency test of {} failed: {} ({})",
                r.outbound, e.message, r.url
            ),
            (None, None) => format!("latency test of {} ({})", r.outbound, r.url),
        },
        Event::SubscriptionUpdated(c) => format!(
            "subscription '{}' updated: {} added, {} removed, {} renamed",
            c.tag, c.added, c.removed, c.renamed
        ),
        Event::SubscriptionFailed(f) => format!(
            "subscription '{}' could not update ({}); retrying later",
            f.tag, f.error
        ),
        Event::ManagedPending(pending) => pending.reason.clone(),
        Event::ManagedFailed(f) => format!(
            "managed configuration could not update ({}); retrying later",
            f.error
        ),
        Event::RuleSetUpdated(tag) => format!("rule set {tag} updated"),
        Event::OverlayAdded(o) => format!("{} added", overlay(o)),
        Event::OverlayRemoved(o) => format!("{} removed", overlay(o)),
        Event::OverlayExpired(o) => format!("{} expired", overlay(o)),
        Event::OverlayInvalidated(i) => format!(
            "{} no longer applies and was removed: {}",
            overlay(&i.overlay),
            i.reason
        ),
        Event::FakeipChanged(reason) => format!(
            "{} {}",
            reason.code.as_str(),
            serde_json::json!(reason.params)
        ),
        Event::SocketFailed(reason) => format!(
            "recovering failed {} socket",
            reason
                .params
                .get("role")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("local")
        ),
        Event::StateProblem(p) => p.to_string(),
        Event::ConfigProblem(p) => p.to_string(),
        Event::ResourceProblem(p) => p.to_string(),
        Event::RoutingProblem(p) => p.to_string(),
        Event::SystemProblem(p) => p.to_string(),
        Event::ControlProblem(p) => p.to_string(),
        Event::RoutesChanged(c) => c.to_string(),
        Event::ObservationAdded(o) => format!("observation {} started: {}", o.id, observation(o)),
        Event::InsightFindingStarted(f) => format!("inferred: {}", finding(f)),
        Event::InsightFindingEnded(f) => format!(
            "no longer inferred ({}): {}",
            match f.ended {
                Some(rivulet_control::types::InsightEnd::NoSamples) =>
                    "insufficient evidence to judge",
                Some(rivulet_control::types::InsightEnd::Recovered) => "recovered",
                Some(rivulet_control::types::InsightEnd::Superseded) => "part of a larger one",
                None => "reason unknown",
            },
            finding(f)
        ),
        Event::ObservationCleared(o) => format!("observation {} cleared: {}", o.id, observation(o)),
        Event::AttentionRaised(item) => format!(
            "attention: {}{}",
            attention(&item.kind),
            if item.quiet {
                " (quiet: told before)"
            } else {
                ""
            }
        ),
        Event::AttentionUpdated(item) => format!("attention updated: {}", attention(&item.kind)),
        Event::ConclusionStarted(c) => {
            format!("conclusion {} started ({})", c.key, snake(c.level))
        }
        Event::ConclusionUpdated(c) => {
            format!("conclusion {} updated ({})", c.key, snake(c.level))
        }
        Event::ConclusionEnded(e) => format!(
            "conclusion {} ended ({})",
            e.conclusion.key,
            snake(e.ended).replace('_', " ")
        ),
        Event::AttentionResolved(r) => format!(
            "attention ended ({}): {}",
            snake(r.ended).replace('_', " "),
            attention(&r.kind)
        ),
        Event::MemoryReclaimed(m) => format!(
            "{} is short of memory; gave back {} KiB of idle buffers",
            match m.source {
                rivulet_control::types::MemoryPressureSource::System => "the system",
                rivulet_control::types::MemoryPressureSource::Platform => "the platform",
            },
            m.freed_bytes >> 10
        ),
        Event::SystemResumed(r) => format!(
            "system resumed after sleeping {} (noticed by {}){}",
            seconds(r.slept_ms),
            match r.detected_by {
                rivulet_control::types::ResumeSource::Notification => "the power notification",
                rivulet_control::types::ResumeSource::ClockGap => "a clock gap",
                rivulet_control::types::ResumeSource::Continued => "SIGCONT",
            },
            match r.short_sleeps {
                0 => String::new(),
                n => format!("; {n} shorter sleeps before"),
            }
        ),
        Event::ComponentError(e) => format!("{}: {}", e.tag, e.message),
        Event::RuleSetFailed(f) => match f.fallback {
            rivulet_control::RuleSetFallback::Cached => format!(
                "rule set '{}' not updated ({}); keeping the cached version, retrying later",
                f.tag, f.error
            ),
            rivulet_control::RuleSetFallback::Empty => format!(
                "rule set '{}' not updated ({}); it stays empty, retrying later",
                f.tag, f.error
            ),
            rivulet_control::RuleSetFallback::Previous => format!(
                "rule set '{}' not reloaded; keeping the previous version: {}",
                f.tag, f.error
            ),
        },
        Event::Lifecycle(step) => lifecycle(step),
        Event::UpdateChanged(_)
        | Event::Traffic(_)
        | Event::TrafficTotal(_)
        | Event::Log(_)
        | Event::NetworkNamed(_) => String::new(),
        Event::TailscaleStatus(s) => format!(
            "tailscale endpoint '{}': {}{}, {} peers {}{}",
            s.tag,
            serde_json::to_value(s.state)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default(),
            s.error
                .as_deref()
                .and_then(|e| e.split_once(':'))
                .map(|(category, _)| format!(" ({category} error)"))
                .unwrap_or_default(),
            s.peers.len(),
            if s.complete { "listed" } else { "changed" },
            if s.removed.is_empty() {
                String::new()
            } else {
                format!(", {} gone", s.removed.len())
            }
        ),
        Event::TaildropReceived(r) => format!(
            "tailscale endpoint '{}': received file '{}' ({} bytes) from {}",
            r.tag, r.name, r.size, r.from
        ),
        Event::TaildropSending(s) => {
            use rivulet_control::types::TaildropSendState as State;
            let what = format!(
                "tailscale endpoint '{}': file '{}' to {}",
                s.tag, s.name, s.target
            );
            match s.state {
                State::Sending => format!("{what}: {} of {} bytes sent", s.sent, s.size),
                State::Done => format!("{what}: sent ({} bytes)", s.size),
                State::Canceled => format!("{what}: canceled after {} bytes", s.sent),
                State::Failed => format!(
                    "{what}: failed after {} bytes: {}",
                    s.sent,
                    s.error.as_deref().unwrap_or("unknown error")
                ),
            }
        }
    }
}

/// Most recent log entries up to a capacity, of `level` and more severe.
#[derive(Debug)]
pub(crate) struct LogRing {
    /// The least severe level kept, as [`level_index`].
    level: AtomicU8,
    capacity: usize,
    entries: Mutex<Entries>,
}
#[derive(Debug, Default)]
struct Entries {
    next_seq: u64,
    kept: VecDeque<Kept>,
}

/// A kept entry. Its event is stored as JSON: an `Event` takes 600 bytes
/// whatever the variant, a full ring of them over half a megabyte, while
/// most events written out take a few dozen. The message is left out when
/// the event describes itself the same way.
#[derive(Debug)]
struct Kept {
    seq: u64,
    time_ms: u64,
    level: LogLevel,
    message: Option<Box<str>>,
    event: Option<Box<[u8]>>,
}

impl Kept {
    fn new(entry: &LogEntry) -> Self {
        let event = entry.event.as_deref().and_then(|e| {
            let json = serde_json::to_vec(e).ok()?;
            Some((json.into_boxed_slice(), describe(e) == entry.message))
        });
        let described = event.as_ref().is_some_and(|(_, same)| *same);
        Self {
            seq: entry.seq,
            time_ms: entry.time_ms,
            level: entry.level,
            message: (!described).then(|| entry.message.as_str().into()),
            event: event.map(|(json, _)| json),
        }
    }

    fn entry(&self) -> LogEntry {
        let event: Option<Event> = self
            .event
            .as_deref()
            .and_then(|json| serde_json::from_slice(json).ok());
        let message = match (&self.message, &event) {
            (Some(m), _) => m.to_string(),
            (None, Some(e)) => describe(e),
            (None, None) => String::new(),
        };
        LogEntry {
            seq: self.seq,
            time_ms: self.time_ms,
            level: self.level,
            message,
            event: event.map(Box::new),
        }
    }
}

impl LogRing {
    pub fn new(level: LogLevel, capacity: usize) -> Self {
        Self {
            level: AtomicU8::new(level_index(level)),
            capacity: capacity.max(1),
            entries: Mutex::new(Entries {
                next_seq: 1,
                kept: VecDeque::new(),
            }),
        }
    }
    /// Whether entries of `level` are kept, so callers can skip formatting.
    pub fn enabled(&self, level: LogLevel) -> bool {
        level_index(level) <= self.level.load(Ordering::Relaxed)
    }
    /// The least severe level kept.
    pub fn level(&self) -> LogLevel {
        LEVELS[usize::from(self.level.load(Ordering::Relaxed))]
    }
    /// Keeps `level` and more severe entries from now on; returns the
    /// previous level.
    pub fn set_level(&self, level: LogLevel) -> LogLevel {
        LEVELS[usize::from(self.level.swap(level_index(level), Ordering::Relaxed))]
    }
    /// Keeps an entry, dropping the oldest when full. Returns it unless its
    /// level is not kept.
    pub fn push(
        &self,
        level: LogLevel,
        time_ms: u64,
        message: String,
        event: Option<Event>,
    ) -> Option<LogEntry> {
        if !self.enabled(level) {
            return None;
        }
        let mut entries = self.entries.lock().unwrap();
        let entry = LogEntry {
            seq: entries.next_seq,
            time_ms,
            level,
            message,
            event: event.map(Box::new),
        };
        entries.next_seq += 1;
        if entries.kept.len() == self.capacity {
            entries.kept.pop_front();
        }
        entries.kept.push_back(Kept::new(&entry));
        Some(entry)
    }
    /// The newest `limit` entries logged from `since_ms` up to
    /// `until_ms` that log events, oldest first, for a diagnostic report;
    /// the entries of the range that log none, and those beyond `limit`.
    pub fn events(
        &self,
        since_ms: u64,
        until_ms: u64,
        limit: usize,
    ) -> (Vec<crate::report::LogLine>, u64, u64) {
        let entries = self.entries.lock().unwrap();
        let (mut lines, mut without, mut beyond) = (Vec::new(), 0, 0);
        for kept in entries.kept.iter().rev() {
            if !(since_ms..until_ms).contains(&kept.time_ms) {
                continue;
            }
            match &kept.event {
                None => without += 1,
                Some(_) if lines.len() == limit => beyond += 1,
                Some(event) => lines.push(crate::report::LogLine {
                    time_ms: kept.time_ms,
                    level: kept.level,
                    event: event.clone(),
                }),
            }
        }
        lines.reverse();
        (lines, without, beyond)
    }
    /// The newest entries matching `query`, oldest first.
    pub fn read(&self, query: &LogQuery) -> LogList {
        let entries = self.entries.lock().unwrap();
        let mut newest: Vec<LogEntry> = entries
            .kept
            .iter()
            .rev()
            .filter(|e| query.level.is_none_or(|l| e.level <= l))
            .filter(|e| query.before_seq.is_none_or(|s| e.seq < s))
            .take(query.limit as usize)
            .map(Kept::entry)
            .collect();
        newest.reverse();
        LogList {
            entries: newest,
            level: self.level(),
            capacity: self.capacity as u64,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_logged_by_category() {
        let refused = FlowError::new(FlowErrorKind::Refused, "proxy said: bad password hunter2");
        assert_eq!(error_category(&refused), "refused");
        let bind = FlowError::new(
            FlowErrorKind::Io,
            std::io::Error::new(std::io::ErrorKind::AddrInUse, "127.0.0.1:7890"),
        );
        assert_eq!(error_category(&bind), "io (address in use)");
    }

    #[test]
    fn staying_on_a_network_is_no_change_of_it() {
        let level = |previous: Option<&str>| {
            let event = serde_json::json!({"kind": "network_changed", "data": {
                "previous": previous, "change": "address",
                "network": {"id": "home", "kind": "wifi", "name": "Wi-Fi", "name_source": "derived"},
            }});
            level_of(&serde_json::from_value(event).unwrap())
        };
        assert_eq!(level(Some("home")), Some(LogLevel::Debug));
        assert_eq!(level(Some("office")), Some(LogLevel::Info));
        assert_eq!(level(None), Some(LogLevel::Info));
    }

    /// Every event kind, and a sample of each one the log keeps a line for:
    /// a new kind has to be placed here, and a logged one's line carries it.
    fn table() -> Vec<(&'static str, Option<serde_json::Value>)> {
        use serde_json::json;
        let overlay = json!({"id": 3, "actor": "App", "created_at_ms": 0, "ops": []});
        let finding = json!({"network": "n", "since_ms": 0, "window_start_ms": 0, "evidence": [],
            "states": ["slower"], "cause": {"kind": "outbound", "outbound": "tokyo"}, "slower_stages": ["connect"]});
        let observation = json!({"id": 4, "fact": {"kind": "ipv6_unreachable"},
            "path": {"kind": "node", "tag": "hk", "instance": 1}, "evidence": 2, "started_ms": 0});
        let route = json!({"outbound": "direct", "reason": "final", "selectors": []});
        let attention = json!({"key": "node_down:hk", "level": "connectivity",
            "conclusion_level": "needs_you", "buttons": ["open_group"], "since_ms": 1,
            "updated_ms": 1, "text": "conclusion.node_down", "kind": "node_down",
            "data": {"outbound": "hk", "group": "proxy", "stage": "tls", "failures": 4, "window_ms": 12000}});
        let conclusion = json!({"key": "ipv6_unreachable:network:n", "kind": "ipv6_unreachable",
            "object": {"kind": "network", "name": "n"}, "level": "handled",
            "scope": "local_network", "evidence": {"count": 2, "first_ms": 1, "last_ms": 2},
            "action": "dial_ipv4", "text": "conclusion.ipv6_unreachable", "since_ms": 1});
        vec![
            (
                "fakeip_changed",
                Some(json!({"code": "dns.fakeip_range_changed", "params": {}})),
            ),
            (
                "flow_opened",
                Some(
                    json!({"destination": "a:443", "downloaded_bytes": 0, "generation": 1, "id": 4,
                "inbound": "mixed-in", "network": "tcp", "route": route, "source": "b:1", "started_ms": 0,
                "state": "established", "uploaded_bytes": 0, "download_rate": 0, "upload_rate": 0}),
                ),
            ),
            (
                "flow_closed",
                Some(
                    json!({"downloaded_bytes": 1, "id": 4, "reason": "completed", "route": route, "uploaded_bytes": 1}),
                ),
            ),
            (
                "flow_rejected",
                Some(
                    json!({"id": 5, "inbound": "tun", "source": "b:1", "destination": "a:443",
                "network": "tcp", "cause": "rule", "reason": "rule 2", "method": "default"}),
                ),
            ),
            (
                "config_applied",
                Some(json!({"generation": 52, "source": "startup"})),
            ),
            ("profile_changed", Some(json!({"name": "home"}))),
            ("profile_list_changed", Some(json!({}))),
            ("agent_changes", Some(json!([]))),
            ("link_changed", Some(json!({"devices": []}))),
            (
                "link_viewed",
                Some(json!({"device": "k1", "name": "desk", "viewer": "rivulet flows list"})),
            ),
            (
                "follow_changed",
                Some(
                    json!({"name": "home", "state": "refused", "problem": {"error": "invalid"},
                "source": {"device": "k1", "device_name": "desk", "profile": "home"}}),
                ),
            ),
            // Logged by `component_error` itself, with the category as the message.
            ("component_error", None),
            (
                "component_rebuilt",
                Some(json!({"kind": "outbound", "name": "tokyo", "reason": "file changed"})),
            ),
            (
                "selector_changed",
                Some(json!({"group": "proxy", "member": "tokyo"})),
            ),
            (
                "group_switched",
                Some(
                    json!({"group": "auto", "network": "tcp", "previous": "sg", "member": "hk", "reason": "failure"}),
                ),
            ),
            (
                "latency_tested",
                Some(
                    json!({"outbound": "us", "url": "u", "tested_at_ms": 0, "error": {"kind": "timeout", "message": "timed out"}}),
                ),
            ),
            ("rule_set_updated", Some(json!("ads"))),
            (
                "rule_set_failed",
                Some(
                    json!({"name": "ads", "category": "connect", "error": "refused", "fallback": "cached"}),
                ),
            ),
            (
                "subscription_updated",
                Some(json!({"name": "air", "added": 1, "removed": 0, "renamed": 0})),
            ),
            (
                "subscription_failed",
                Some(
                    json!({"name": "air", "category": "status", "error": "HTTP 503", "fallback": "cached"}),
                ),
            ),
            (
                "managed_failed",
                Some(json!({"category": "timeout", "error": "timed out", "next_attempt_ms": 0})),
            ),
            (
                "managed_pending",
                Some(json!({"reason": "waiting for the network"})),
            ),
            (
                "mode_changed",
                Some(json!({"mode": "global", "previous": "rule", "actor": "App"})),
            ),
            (
                "capture_changed",
                Some(
                    json!({"external": false, "status": {"platform_controlled": false, "desired": {"system_proxy": false, "tun": true}, "actual": {"system_proxy": false, "tun": true}}}),
                ),
            ),
            ("overlay_added", Some(overlay.clone())),
            ("overlay_removed", Some(overlay.clone())),
            ("overlay_expired", Some(overlay.clone())),
            (
                "overlay_invalidated",
                Some(json!({"overlay": overlay, "reason": "gone"})),
            ),
            (
                "state_problem",
                Some(json!({"store": "timeline", "problem": "save_failed", "error": "disk full"})),
            ),
            (
                "config_problem",
                Some(json!({"kind": "files_not_reloaded", "error": "cannot read a.json"})),
            ),
            (
                "resource_problem",
                Some(
                    json!({"kind": "nodes_skipped", "name": "air", "cause": "unsupported_type",
                    "count": 2, "example": "type: wireguard"}),
                ),
            ),
            (
                "routing_problem",
                Some(json!({"kind": "flow_limit", "limit": 4096})),
            ),
            (
                "system_problem",
                Some(
                    json!({"kind": "batch_io_disabled", "socket": "tun", "interface": "utun4",
                    "operation": "sendmsg_x", "error": "ENOTSUP"}),
                ),
            ),
            (
                "control_problem",
                Some(json!({"kind": "plaintext", "listen": "0.0.0.0:9090"})),
            ),
            (
                "routes_changed",
                Some(json!({"change": "interface", "previous": {"name": "en0"},
                    "current": {"name": "en1", "gateway": "10.0.0.1"}})),
            ),
            (
                "socket_failed",
                Some(json!({"code": "socket.defunct", "params": {"role": "dns"}})),
            ),
            (
                "system_resumed",
                Some(json!({"slept_ms": 60000, "detected_by": "notification"})),
            ),
            (
                "network_changed",
                Some(
                    json!({"change": "interface", "network": {"id": "n", "kind": "wifi", "name": "家里"}}),
                ),
            ),
            ("observation_added", Some(observation.clone())),
            ("observation_cleared", Some(observation)),
            (
                "memory_reclaimed",
                Some(json!({"source": "system", "freed_bytes": 2048})),
            ),
            ("insight_finding_started", Some(finding.clone())),
            ("insight_finding_ended", Some(finding)),
            ("attention_raised", Some(attention.clone())),
            ("conclusion_started", Some(conclusion.clone())),
            ("conclusion_updated", Some(conclusion.clone())),
            (
                "conclusion_ended",
                Some({
                    let mut ended = conclusion.clone();
                    ended["ended"] = json!("left");
                    ended["ended_ms"] = json!(3);
                    ended
                }),
            ),
            ("attention_updated", Some(attention.clone())),
            (
                "attention_resolved",
                Some(
                    json!({"key": "node_down:hk", "since_ms": 1, "ended": "recovered",
                    "ended_ms": 2, "text": "conclusion.node_down", "kind": "node_down",
                    "data": attention["data"]}),
                ),
            ),
            (
                "lifecycle",
                Some(json!({"kind": "started", "build": "0.9.0", "generation": 52})),
            ),
            (
                "tailscale_status",
                Some(json!({"name": "ts", "state": "running", "peers": [], "complete": true})),
            ),
            (
                "taildrop_received",
                Some(json!({"name": "ts", "filename": "a.jpg", "size": 2, "from": "iphone"})),
            ),
            (
                "taildrop_sending",
                Some(
                    json!({"id": "1", "name": "ts", "filename": "a.pdf", "target": "mac",
                "sent": 4, "size": 4, "state": "done"}),
                ),
            ),
            // Not logged.
            ("network_named", None),
            ("update_changed", None),
            ("traffic", None),
            ("traffic_total", None),
            ("log", None),
        ]
    }

    #[test]
    fn logged_lines_carry_their_event() {
        let schema = serde_json::to_value(rivulet_control::protocol_schema()).unwrap();
        let mut kinds: Vec<String> = schema["$defs"]["EventKind"]["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v["const"].as_str().or_else(|| v["enum"][0].as_str()))
            .filter(|k| !k.starts_with("log_"))
            .map(str::to_owned)
            .collect();
        kinds.sort();
        let table = table();
        let mut listed: Vec<String> = table.iter().map(|(k, _)| (*k).to_owned()).collect();
        listed.sort();
        assert_eq!(listed, kinds, "every event kind is in the table");
        for (kind, sample) in table {
            let Some(data) = sample else { continue };
            let event: Event =
                serde_json::from_value(serde_json::json!({"kind": kind, "data": data}))
                    .unwrap_or_else(|e| panic!("{kind}: {e}"));
            let (_, message, logged) =
                line(&event, |_| true).unwrap_or_else(|| panic!("{kind} is not logged"));
            assert!(!message.is_empty(), "{kind}");
            assert_eq!(logged.kind(), event.kind());
            // The ring keeps it compactly and gives back the same event.
            let ring = LogRing::new(LogLevel::Trace, 1);
            ring.push(LogLevel::Info, 0, message, Some(logged));
            let read = ring.read(&LogQuery::default()).entries.remove(0);
            assert_eq!(read.message, describe(&event), "{kind}");
            assert_eq!(
                serde_json::to_value(read.event).unwrap(),
                serde_json::to_value(Some(&event)).unwrap(),
                "{kind}"
            );
        }
        let (message, logged) =
            component_error_line("us", Some("a.com:443".into()), "timeout", None);
        assert_eq!(message, "us: a.com:443: timeout");
        assert!(
            matches!(logged, Event::ComponentError(e) if e.message == "timeout" && e.target.as_deref() == Some("a.com:443"))
        );
    }

    /// The lifecycle lines read as the daemon wrote them before they were
    /// events.
    #[test]
    fn lifecycle_lines_keep_their_text() {
        use rivulet_control::{ClosingCause, Lifecycle as L, ReloadFailure};
        let line = |step| describe(&Event::Lifecycle(step));
        assert_eq!(
            line(L::Started {
                build: "0.9.0".into(),
                generation: 52,
                config: Some("/c.json".into()),
                control_socket: Some("/s".into())
            }),
            "rivulet 0.9.0 started: generation 52, config /c.json, control socket /s"
        );
        assert_eq!(
            line(L::Stopping {
                signal: "SIGTERM".into()
            }),
            "SIGTERM: shutting down"
        );
        assert_eq!(
            line(L::ClosingFlows {
                open: 3,
                cause: ClosingCause::Signal,
                signal: Some("SIGINT".into())
            }),
            "SIGINT: closing 3 open flows now"
        );
        assert_eq!(
            line(L::ReloadFailed {
                cause: ReloadFailure::Invalid,
                error: None,
                config: None,
                keeping: Some(51)
            }),
            "reload failed: configuration is invalid; keeping generation 51"
        );
        assert_eq!(
            line(L::ReloadFailed {
                cause: ReloadFailure::Read,
                error: Some("not found".into()),
                config: Some("/c.json".into()),
                keeping: None
            }),
            "reload failed: cannot read /c.json: not found"
        );
        assert_eq!(
            line(L::LogLevelChanged {
                from: LogLevel::Info,
                to: LogLevel::Debug
            }),
            "log level changed from info to debug"
        );
    }

    fn seqs(list: &LogList) -> Vec<u64> {
        list.entries.iter().map(|e| e.seq).collect()
    }

    #[test]
    fn keeps_the_newest_entries_of_enabled_levels() {
        let ring = LogRing::new(LogLevel::Info, 3);
        assert!(
            ring.push(LogLevel::Debug, 0, "skipped".into(), None)
                .is_none()
        );
        for (i, level) in [
            LogLevel::Info,
            LogLevel::Error,
            LogLevel::Warn,
            LogLevel::Info,
        ]
        .into_iter()
        .enumerate()
        {
            let entry = ring.push(level, i as u64, format!("m{i}"), None).unwrap();
            assert_eq!(entry.seq, i as u64 + 1, "only kept entries take a number");
        }
        let all = ring.read(&LogQuery::default());
        assert_eq!(seqs(&all), [2, 3, 4], "the oldest was dropped");
        assert_eq!((all.level, all.capacity), (LogLevel::Info, 3));
        let query = |limit, level, before_seq| LogQuery {
            limit,
            level,
            before_seq,
        };
        assert_eq!(seqs(&ring.read(&query(2, None, None))), [3, 4]);
        assert_eq!(
            seqs(&ring.read(&query(9, Some(LogLevel::Warn), None))),
            [2, 3]
        );
        assert_eq!(seqs(&ring.read(&query(9, None, Some(4)))), [2, 3]);
        assert!(ring.read(&query(0, None, None)).entries.is_empty());
        // The level can change while running.
        assert_eq!(ring.set_level(LogLevel::Debug), LogLevel::Info);
        assert!(
            ring.push(LogLevel::Debug, 9, "kept now".into(), None)
                .is_some()
        );
        assert_eq!(ring.read(&LogQuery::default()).level, LogLevel::Debug);
        assert_eq!(ring.set_level(LogLevel::Error), LogLevel::Debug);
        assert!(
            ring.push(LogLevel::Warn, 10, "skipped".into(), None)
                .is_none()
        );
    }
}
