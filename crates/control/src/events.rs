//! Filtered fan-out with bounded, independent subscriber queues.
use crate::Requester;
use crate::types::{
    Flow, GroupSwitch, HistorySource, LatencyResult, LogEntry, LogLevel, Network, Overlay, Rebuild,
    RouteSummary, Selection, SystemResume, TaildropReceived, TaildropSending,
    TailscaleStatusUpdate, TrafficPoint, TrafficSample,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    num::NonZeroUsize,
    sync::{Arc, LazyLock, Mutex, Weak},
};
use tokio::sync::{Notify, mpsc};

macro_rules! events {
    (
        $( $(#[$attr:meta])* $name:ident($payload:ty)),+ $(,)?
        ;
        $( $(#[$fattr:meta])* $filter:ident ),* $(,)?
    ) => {
        /// Categories accepted in subscription filters: one per event, plus
        /// filters on the level of `log` events.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
        #[serde(rename_all = "snake_case")]
        pub enum EventKind { $( $(#[$attr])* $name, )+ $( $(#[$fattr])* $filter ),* }
        impl EventKind {
            pub(crate) const ALL: &[Self] = &[$( Self::$name, )+ $( Self::$filter ),*];
        }
        /// Structured daemon event.
        #[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
        #[serde(tag = "kind", content = "data", rename_all = "snake_case")]
        pub enum Event { $( $(#[$attr])* $name($payload) ),+ }
        impl Event {
            /// Category used for subscription filtering.
            pub fn kind(&self) -> EventKind {
                match self { $(Self::$name(_) => EventKind::$name),+ }
            }
        }
    };
}

impl EventKind {
    /// The name of every kind and in a sentence what it is, for whoever
    /// types it.
    pub fn described() -> &'static [(String, String)] {
        static KINDS: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
            let schema = schemars::schema_for!(EventKind);
            let kinds = schema.get("oneOf").and_then(serde_json::Value::as_array);
            let described = |kind: &serde_json::Value| {
                let text = |field| kind[field].as_str().unwrap_or("").replace('\n', " ");
                let what = text("description");
                let mut first = what.split(". ").next().unwrap_or_default();
                // Not the part that sends to a method.
                let named =
                    |part: &str| part.split('`').skip(1).step_by(2).any(|t| t.contains('.'));
                while named(first) {
                    let ends = [", ", " (", ": ", " through "].map(|end| first.rfind(end));
                    first = &first[..ends.into_iter().flatten().max().unwrap_or(0)];
                }
                (
                    text("const"),
                    first.trim_end_matches(['.', ',', ':']).to_owned(),
                )
            };
            kinds.into_iter().flatten().map(described).collect()
        });
        &KINDS
    }

    /// Whether a subscription naming this kind receives `event`.
    pub fn admits(self, event: &Event) -> bool {
        let level = match self {
            Self::LogError => LogLevel::Error,
            Self::LogWarn => LogLevel::Warn,
            Self::LogInfo => LogLevel::Info,
            Self::LogDebug => LogLevel::Debug,
            kind => return kind == event.kind(),
        };
        matches!(event, Event::Log(entry) if entry.level <= level)
    }
    /// Whether an empty filter, which means "every kind", includes it. The
    /// high-volume `traffic` and `log` streams must be asked for by name.
    pub(crate) fn in_default(self) -> bool {
        !matches!(
            self,
            Self::Traffic
                | Self::TrafficTotal
                | Self::Log
                | Self::LogError
                | Self::LogWarn
                | Self::LogInfo
                | Self::LogDebug
        )
    }
}

/// Whether a subscription with `kinds` receives `event`.
fn accepts(kinds: &[EventKind], event: &Event) -> bool {
    if kinds.is_empty() {
        event.kind().in_default()
    } else {
        kinds.iter().any(|k| k.admits(event))
    }
}

/// Data carried when a flow ends.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct FlowEnd {
    /// Closed flow ID.
    pub id: u64,
    /// A datagram session of which refusals are all there is: `flows.list`
    /// has those and no record of the session itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub only_refused: bool,
    /// First-payload protocol observation, if routing requested it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sniff: Option<crate::types::ProtocolObservation>,
    /// Executable name, or Android package name, when identified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
    /// The application the flow came from: the Android package, the macOS
    /// bundle identifier of the outermost app, or the executable's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// Host name of the destination when one was known, as a flow's
    /// `domain` in `flows.list`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    /// The registrable domain of `domain`, as a flow's
    /// `registrable_domain`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registrable_domain: Option<String>,
    /// Historical service ID reported by older kernels only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    /// Who started the flow, as a flow's `origin` in `flows.list`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<crate::types::FlowOrigin>,
    /// Where the flow went, as a flow's `target` in `flows.list`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<crate::types::FlowTarget>,
    /// The network the flow was admitted on, as a flow's `network_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_id: Option<String>,
    /// Where `domain` came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain_source: Option<crate::types::DomainSource>,
    /// Routing outcome when the flow was established.
    pub route: RouteSummary,
    /// Payload bytes relayed from the client toward the destination.
    pub uploaded_bytes: u64,
    /// Payload bytes relayed from the destination back to the client.
    pub downloaded_bytes: u64,
    /// Why the flow ended.
    pub reason: FlowEndReason,
    /// Short description of the failure when `reason` is `error`, such as
    /// `remote download: connection reset`, or `app upload: connection
    /// reset` (the app reset its connection; only failures of the remote
    /// end set a `failed_stage`). Once something was received a reset is
    /// no failure: see `dropped` in the flow's `detail`. It never contains
    /// credentials or addresses beyond the flow's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
    /// How long each stage of setting up the flow took, as a flow's
    /// `timing` in `flows.list`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timing: Option<Box<crate::types::FlowTiming>>,
    /// What its transfer did once connected, as a flow's `transfer` in
    /// `flows.list`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transfer: Option<Box<crate::types::FlowTransfer>>,
    /// What the kernel saw of the flow, as a flow's `detail` in
    /// `flows.list`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<Box<crate::types::FlowDetail>>,
}
/// Why a flow ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum FlowEndReason {
    /// Both sides finished normally; for a datagram session, the client
    /// ended it.
    Completed,
    /// Reading from or writing to one side failed.
    Error,
    /// Nothing moved in either direction for the idle timeout.
    IdleTimeout,
    /// Closed on request through `flows.close`.
    Closed,
    /// A configuration change replaced a component the flow used, and the
    /// reload policy disconnected it (immediately or after draining).
    Reload,
    /// A selector the flow went through switched to another member, and the
    /// selector's connection policy disconnected it.
    SelectorChanged,
    /// The daemon stopped.
    Shutdown,
}
/// How a flow was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RejectMethod {
    /// The client got the inbound protocol's explicit refusal. Refusals by
    /// the flow limit and by a `block` outbound always use it.
    Default,
    /// The client got no answer (`reject` with `method: drop`).
    Drop,
}
/// What refused a flow or a datagram destination.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RejectCause {
    /// The routing policy: a `reject` rule, or no rule decided and there is
    /// no fallback (`no route`).
    Rule,
    /// The daemon's limit on concurrent flows.
    FlowLimit,
    /// The route led to a `block` outbound.
    Block,
    /// The route led to an outbound that cannot carry the flow, such as
    /// ICMP through a proxy protocol; a TUN client gets ICMP unreachable.
    Unsupported,
    /// A runtime observation of the path: QUIC through a path where it is
    /// unreachable; a TUN client gets ICMP port unreachable.
    Observation,
}
/// Data carried when a flow or a datagram destination is refused.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct FlowRejection {
    /// Flow ID; for a datagram destination, the session's.
    pub id: u64,
    /// Inbound tag.
    pub inbound: String,
    /// Source address.
    pub source: String,
    /// Refused destination.
    pub destination: String,
    /// First-payload protocol observation, if routing requested it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sniff: Option<crate::types::ProtocolObservation>,
    /// Executable name, or Android package name, when identified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
    /// The application the flow came from: the Android package, the macOS
    /// bundle identifier of the outermost app, or the executable's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// Host name of the destination when one was known, as a flow's
    /// `domain` in `flows.list`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    /// The registrable domain of `domain`, as a flow's
    /// `registrable_domain`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registrable_domain: Option<String>,
    /// Historical service ID reported by older kernels only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    /// Who started the flow, as a flow's `origin` in `flows.list`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<crate::types::FlowOrigin>,
    /// Where the flow went, as a flow's `target` in `flows.list`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<crate::types::FlowTarget>,
    /// Where `domain` came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain_source: Option<crate::types::DomainSource>,
    /// Flow transport.
    pub network: Network,
    /// What refused it, for programs; [`FlowRejection::reason`] says the
    /// same for people.
    pub cause: RejectCause,
    /// What refused it, for people, in one of these forms (by
    /// [`FlowRejection::cause`]):
    ///
    /// - `rule`: the `reject` routing rule, numbered from 1 as people count
    ///   (positions on the wire count from 0), such as `rule 2 (ads)`, `rule 3`
    ///   or `final`, or `no route` when no rule decided;
    /// - `flow_limit`: `flow limit reached`;
    /// - `block`: `block outbound '<tag>' (<route>)`, where
    ///   `<route>` is the rule and selector choices that led to it, such as
    ///   `block outbound 'ads-block' (rule 2 (ads), proxy selects ads-block)`.
    pub reason: String,
    /// Whether the client was answered.
    pub method: RejectMethod,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
}
/// Data carried when a temporary modification stops applying.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct OverlayInvalidation {
    /// The removed overlay.
    pub overlay: Overlay,
    /// Why it no longer applies, such as a component it modified that the
    /// configuration file no longer has.
    pub reason: String,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
}
/// Error attributed to a component.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ComponentError {
    /// Component tag.
    #[serde(rename = "name")]
    pub tag: String,
    /// Reason reported by the component. Accounts logged in over HTTP get
    /// the category instead, since protocol errors can quote credentials.
    pub message: String,
    /// The failure's category, such as `refused` or `io (address in use)`.
    #[serde(default)]
    pub category: String,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
    /// Where it was connecting to, such as `example.com:443`, when the
    /// failure was on the way to a destination.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

/// A step in the kernel's own life: the daemon or the embedded kernel
/// starting and stopping, an upgrade handing over, the daemon reloading its
/// file on SIGHUP, and what it can and cannot notice.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Lifecycle {
    /// The kernel started.
    Started {
        /// Version and build.
        build: String,
        /// The configuration generation it started with.
        generation: u64,
        /// The configuration file, for the daemon.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        config: Option<String>,
        /// The control socket's path, for the daemon.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        control_socket: Option<String>,
    },
    /// A signal asked the daemon to stop; open flows may finish first.
    Stopping {
        /// Such as `SIGTERM`.
        signal: String,
    },
    /// The embedded kernel stopped.
    Stopped,
    /// The daemon waits for open flows before stopping.
    Draining {
        /// Flows still open.
        open: u64,
        /// How long it waits at most, in seconds.
        timeout_s: u64,
    },
    /// The daemon closes the flows still open and stops.
    ClosingFlows {
        /// Flows still open.
        open: u64,
        /// Why now.
        cause: ClosingCause,
        /// The signal, when one asked.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signal: Option<String>,
    },
    /// A new process took over from this one's upgrade, or this one took
    /// over and admits connections.
    TookOver,
    /// After handing over to a new process, every flow left here finished.
    HandedOver,
    /// SIGHUP after handing over does nothing: the new process owns the
    /// configuration.
    ReloadIgnored,
    /// SIGHUP: the daemon reads its configuration file again.
    Reloading {
        /// The file.
        config: String,
    },
    /// The reloaded file is in effect.
    Reloaded {
        /// The generation it made.
        generation: u64,
    },
    /// The reloaded file is not in effect.
    ReloadFailed {
        /// What went wrong.
        cause: ReloadFailure,
        /// The error, for `read` and `apply`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        /// The file, for `read`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        config: Option<String>,
        /// The generation that stays in effect, when one does.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        keeping: Option<u64>,
    },
    /// An upgrade starts the new binary.
    UpgradeStarting {
        /// Its path.
        binary: String,
    },
    /// The new process is running.
    UpgradeSpawned {
        /// Its process ID.
        pid: u32,
    },
    /// The new process took over; this one finishes its flows.
    UpgradeTookOver {
        /// The new process.
        pid: u32,
        /// Its version and build.
        build: String,
        /// From starting it to taking over.
        elapsed_ms: u64,
        /// Flows this process still finishes.
        draining: u64,
        /// Of those, the ones through TUN.
        tun: u64,
        /// How long they may take, in seconds.
        drain_timeout_s: u64,
    },
    /// The upgrade failed; this process goes on.
    UpgradeFailed {
        /// What went wrong.
        error: String,
    },
    /// The control server stopped, which stops the daemon.
    ControlStopped {
        /// Why, when it failed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    /// The least severe level the log keeps changed.
    LogLevelChanged {
        /// Before.
        from: crate::types::LogLevel,
        /// Now.
        to: crate::types::LogLevel,
    },
    /// No sleep notifications: sleeps are noticed from the clocks.
    NoSleepNotification {
        /// Why.
        reason: String,
    },
    /// Network changes are only noticed through a TUN inbound.
    NetworkWatchLimited {
        /// Why the system's notifications are not available.
        error: String,
    },
    /// A TUN inbound handed over by the old process is not in the
    /// configuration any more.
    HandoverTunMissing {
        /// The inbound's tag.
        inbound: String,
    },
    /// The new process could not tell the old one it took over; both may
    /// run until the old one notices.
    HandoverUnconfirmed {
        /// The error.
        error: String,
    },
    /// An upgrade did not complete; this process goes on as before.
    UpgradeResumed,
    /// An update installed a binary this process cannot hand over to; the
    /// supervisor restarts on it instead.
    UpdateRestarting {
        /// Why the handover cannot happen.
        error: String,
    },
}

/// Why the daemon closes the flows still open.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClosingCause {
    /// The shutdown timeout ran out.
    Timeout,
    /// A second signal asked to stop now.
    Signal,
    /// After handing over, the drain timeout ran out.
    HandoverTimeout,
}

/// Why a reloaded configuration file is not in effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReloadFailure {
    /// The file could not be read.
    Read,
    /// The configuration is invalid; the lines before say where.
    Invalid,
    /// Applying it failed.
    Apply,
}

/// Data carried when a configuration generation becomes active.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ConfigChange {
    /// The generation now in effect.
    pub generation: u64,
    /// What made it, as its `config.history` entry records. Always sent;
    /// absent only from daemons that predate it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<HistorySource>,
    /// Who made it, as its `config.history` entry records: the actor a
    /// request named (an account logged in over HTTP is recorded as
    /// itself), `rollback to <generation>` for a rollback without one, or
    /// `expiry` when temporary modifications expired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    /// The account logged in over HTTP that made the change (through the
    /// panel), as well as `actor`; absent for local clients.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// The paired device it was changed from, by its `id` in `link.status`;
    /// `actor` is then what that device is called here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_device: Option<String>,
}

/// Data carried when the routing mode changes.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ModeChange {
    /// The mode now in effect.
    pub mode: String,
    /// The mode before.
    pub previous: String,
    /// Who changed it: the actor `mode.set` named (an account logged in
    /// over HTTP is recorded as itself).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    /// The account logged in over HTTP that made the change (through the
    /// panel), as well as `actor`; absent for local clients.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
}

/// What kind of failure kept a rule set from updating.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RuleSetErrorKind {
    /// The download did not finish within its deadline.
    Timeout,
    /// The URL's host is not a usable address, or the download outbound
    /// is not available.
    Address,
    /// The connection to the server (or through `download_detour`) failed.
    Connect,
    /// The TLS handshake with the server failed, certificate checks
    /// included.
    Tls,
    /// The server answered something that is not a usable HTTP response,
    /// or closed the connection early.
    Http,
    /// The server answered with a status other than 200 and 304.
    Status,
    /// A redirect without a usable location, or too many redirects.
    Redirect,
    /// The content exceeds the size limit (32 MiB).
    TooLarge,
    /// The content is not a valid rule set of its format.
    InvalidContent,
    /// A local rule-set file could not be read.
    Read,
    /// The cache file could not be written.
    Cache,
}

/// What a rule set that failed to update uses meanwhile.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RuleSetFallback {
    /// A remote rule set's cached copy.
    Cached,
    /// A local rule set's content as last loaded.
    Previous,
    /// Nothing: the rule set matches nothing until an update succeeds.
    Empty,
}

/// Data carried when a rule set could not be updated.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct RuleSetFailure {
    /// Rule-set tag.
    #[serde(rename = "name")]
    pub tag: String,
    /// What kind of failure, for programs.
    pub category: RuleSetErrorKind,
    /// What failed, for people, such as `HTTP 404`. Accounts logged in
    /// over HTTP get the category's name instead.
    pub error: String,
    /// What the rule set uses meanwhile.
    pub fallback: RuleSetFallback,
    /// When the next attempt is due (Unix milliseconds): the retry of a
    /// remote rule set. Absent for a local one, which is read again when
    /// its file changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_attempt_ms: Option<u64>,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
}

events! {
    /// An inferred FakeIP range changed or desktop redemptions started or ended.
    FakeipChanged(rivulet_core::reason::Reason),
    /// A new connection was established.
    FlowOpened(Box<Flow>),
    /// A tracked connection ended.
    FlowClosed(FlowEnd),
    /// A flow or a datagram destination was refused: by a `reject` rule,
    /// the flow limit or a `block` outbound.
    FlowRejected(FlowRejection),
    /// A new configuration generation became active, with what made it
    /// and who.
    ConfigApplied(ConfigChange),
    /// The current profile changed.
    ProfileChanged(crate::types::ProfileName),
    /// Refresh the list of configuration profiles.
    ProfileListChanged(crate::types::Empty),
    /// A component reported an error.
    ComponentError(ComponentError),
    /// The engine rebuilt a component for a reason outside its own
    /// configuration, such as a changed file it reads, a new base directory
    /// for its relative paths, a changed `dns.strategy` or a rebuilt
    /// dependency: once per component of each apply, rollback or reload of
    /// local files, with the reason `config.plan` lists under `rebuilt`.
    ComponentRebuilt(Rebuild),
    /// A selector changed its current member.
    SelectorChanged(Selection),
    /// An automatic group switched members.
    GroupSwitched(GroupSwitch),
    /// A latency test of one outbound ended, through `outbounds.test`.
    LatencyTested(LatencyResult),
    /// A named rule set's content changed and is in effect: a local file
    /// changed, or a remote rule set downloaded new content. The
    /// configuration generation stays the same.
    RuleSetUpdated(String),
    /// A rule set could not be updated: a remote one's download failed (its
    /// retry is scheduled), or a local file changed but could not be read
    /// or parsed. Sent once per distinct failure: a remote rule set failing
    /// the same way again sends none until it succeeds or fails otherwise.
    RuleSetFailed(RuleSetFailure),
    /// A node subscription's content changed.
    SubscriptionUpdated(crate::types::SubscriptionChange),
    /// A node subscription could not update.
    SubscriptionFailed(RuleSetFailure),
    /// The managed configuration could not update.
    ManagedFailed(crate::types::ManagedFailure),
    /// Traffic is refused while waiting for the first usable managed profile.
    ManagedPending(crate::types::ManagedPending),
    /// The routing mode changed (`mode.set` with another mode).
    ModeChanged(ModeChange),
    /// What coding agents and paired devices changed lately is not what it was: the whole list
    /// `agent.changes` returns.
    AgentChanges(Vec<crate::types::AgentChange>),
    /// The paired devices, one's state or the pairing code are not what they
    /// were: the whole of what `link.status` returns.
    LinkChanged(crate::types::LinkStatus),
    /// A paired device started looking at this one.
    LinkViewed(crate::types::LinkViewed),
    /// Following is not going as it did: what `follow.status` returns for
    /// the configuration in use.
    FollowChanged(Box<crate::types::FollowStatus>),
    /// Device capture changed, including changes observed in the system.
    CaptureChanged(Box<crate::types::CaptureChange>),
    /// A temporary modification was added; it is in effect from the
    /// `config_applied` generation announced just before.
    OverlayAdded(Overlay),
    /// A temporary modification was removed through `overlay.remove`.
    OverlayRemoved(Overlay),
    /// A temporary modification reached its expiry and was removed.
    OverlayExpired(Overlay),
    /// A temporary modification no longer applied on top of a change below
    /// it and was removed; the other ones stay.
    OverlayInvalidated(OverlayInvalidation),
    /// A file in the state directory could not be read or written. Also
    /// logged at level `warn`.
    StateProblem(crate::problems::StateProblem),
    /// Something about the configuration did not go as asked. Also logged
    /// at level `warn`.
    ConfigProblem(crate::problems::ConfigProblem),
    /// Something about a rule set, a node subscription or the service
    /// catalog. Also logged at level `warn`.
    ResourceProblem(crate::problems::ResourceProblem),
    /// Something about routing a flow or datagrams. Also logged at level
    /// `warn`.
    RoutingProblem(crate::problems::RoutingProblem),
    /// A system change that did not go as asked, or I/O that changed how it
    /// works. Also logged at level `warn`.
    SystemProblem(crate::problems::SystemProblem),
    /// Something about the control interface. Also logged at level `warn`.
    ControlProblem(crate::problems::ControlProblem),
    /// The default routes changed: the DNS cache was flushed and pooled
    /// connections replaced. Also logged at level `info`.
    RoutesChanged(crate::problems::RoutesChange),
    /// A local socket failed permanently. Its owner is recovering it.
    SocketFailed(rivulet_core::reason::Reason),
    /// This device's software update status or preference changed.
    UpdateChanged(Box<crate::types::AppUpdate>),
    /// The system woke from sleep: how long it slept and how the daemon
    /// noticed. Also logged at level `info`.
    SystemResumed(SystemResume),
    /// The daemon looked at the network again after a change of the default
    /// interface or its addresses, or a wake from sleep: the network before
    /// and now, sent once the network is known (see `daemon.info`'s
    /// `network_resolving`). Sent on every such change, also when the
    /// network stayed the same; `routes_changed` describes the change.
    NetworkChanged(crate::types::NetworkChanged),
    /// A network's display name changed without the network changing: the
    /// user named it or dropped its name, or its Wi-Fi name was reported
    /// or read. Carries the network as `daemon.info` and `network.list`
    /// give it. Not logged and not kept in the timeline.
    NetworkNamed(crate::types::NetworkIdentity),
    /// A runtime observation started (see `observations.list`), or an
    /// expired one held again on new evidence.
    ObservationAdded(crate::types::PathObservation),
    /// A runtime observation ended before its expiry: through
    /// `observations.clear`, or contrary evidence. Expiry sends none.
    ObservationCleared(crate::types::PathObservation),
    /// Memory was short and the daemon gave idle buffers back. Sent only
    /// when something was given back.
    MemoryReclaimed(crate::types::MemoryReclaim),
    /// An inference started (see `insight.findings`): aggregates turned
    /// worse than usual, or one keeps failing. Judged when a five-minute
    /// interval ends; carries the aggregates that just started, under
    /// their shared characteristics.
    InsightFindingStarted(crate::types::InsightFinding),
    /// An inference ended: its aggregates were not judged so twice in a
    /// row, or had too few flows to judge.
    InsightFindingEnded(crate::types::InsightFinding),
    /// A problem worth the user's attention started to hold (see
    /// `attention.list`). Sent once per item: an item read back after a
    /// restart is not announced again. Also logged at level `info`; not
    /// kept in the timeline.
    AttentionRaised(crate::types::AttentionItem),
    /// An item's data changed (such as more failures, or another stage):
    /// the same item, to replace without interrupting. At most once a
    /// minute per item while only its numbers change. Also logged at level
    /// `info`.
    AttentionUpdated(crate::types::AttentionItem),
    /// An item ended, with why. Also logged at level `info`.
    AttentionResolved(crate::types::AttentionResolution),
    /// A conclusion started to hold (see `conclusions.list`): once per
    /// conclusion of level `passing` and above (the ones only recorded are
    /// not announced). One restored for the network after a restart, or
    /// kept across a wake or an address change on the same network,
    /// continues the one announced before and is not announced again. Kept
    /// in the timeline.
    ConclusionStarted(crate::types::Conclusion),
    /// A conclusion's level, buttons or sentence changed: the same
    /// conclusion, to replace without interrupting. At most once a minute
    /// per conclusion while only its numbers change. Kept in the timeline.
    ConclusionUpdated(crate::types::Conclusion),
    /// A conclusion ended, with why: once for each start. Kept in the
    /// timeline.
    ConclusionEnded(crate::types::ConclusionEnded),
    /// A step in the kernel's own life: starting, stopping, an upgrade
    /// handing over, reloading on SIGHUP, the log level. Also logged.
    Lifecycle(Lifecycle),
    /// A Tailscale endpoint's state changed: login, this node, the exit
    /// node, the peers or their paths. Carries the top-level fields of
    /// `tailscale.status` whole and the peers as changes (see the type); at
    /// most one per endpoint per second. Traffic counters alone send none.
    TailscaleStatus(TailscaleStatusUpdate),
    /// A Tailscale endpoint received a file completely (Taildrop). Also
    /// logged at level `info`.
    TaildropReceived(TaildropReceived),
    /// An outgoing Taildrop transfer moved on: when it starts, at most once
    /// a second while sending, and once when it ends.
    TaildropSending(TaildropSending),
    /// Traffic of the last sampling second: in total, per outbound and per
    /// flow. Sent once per second, and only computed while someone
    /// subscribes to it by name.
    Traffic(TrafficSample),
    /// The `traffic` event's point alone: the last sampling second's bytes
    /// in total and per outbound, without the flows. For clients that only
    /// show the totals, such as a menu bar; per-flow data is only computed
    /// while someone subscribes to `traffic`. Sent once per second, and
    /// only to subscriptions naming it.
    TrafficTotal(TrafficPoint),
    /// A new log entry. Only sent to subscriptions naming `log` or one of
    /// the `log_<level>` filters.
    Log(LogEntry);
    /// Log entries of level `error`.
    LogError,
    /// Log entries of level `warn` and more severe.
    LogWarn,
    /// Log entries of level `info` and more severe.
    LogInfo,
    /// Log entries of level `debug` and more severe.
    LogDebug,
}

impl Event {
    /// `" by <actor>"` for a change someone makes whose data does not name
    /// them, to put behind its text.
    pub fn by(&self, actor: Option<&str>) -> String {
        match (self, actor) {
            (
                Event::SelectorChanged(_)
                | Event::ProfileChanged(_)
                | Event::ProfileListChanged(_)
                | Event::CaptureChanged(_)
                | Event::OverlayRemoved(_)
                | Event::ObservationCleared(_)
                | Event::NetworkNamed(_),
                Some(actor),
            ) => format!(" by {actor}"),
            _ => String::new(),
        }
    }
}

/// An event with the configuration generation in effect when it happened.
/// On the wire the generation sits beside the event's `kind` and `data`.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Notice {
    /// Configuration generation in effect when the event happened. For
    /// `config_applied`, it is the applied generation, and the events an
    /// apply causes (such as `component_rebuilt`) carry it too.
    pub generation: u64,
    /// Who asked for the change the event is about, when a request did: the
    /// name the client gave (an account logged in over HTTP is recorded as
    /// itself). The data of some events names it too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    /// The account logged in over HTTP that asked for it (through the
    /// panel), as well as `actor`; absent for local clients.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// What happened.
    #[serde(flatten)]
    pub event: Event,
}

/// Payload of an events.notification server notification.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
// One value per delivered event and never stored (queues hold
// `Arc<Notice>`), so its size does not matter.
#[allow(clippy::large_enum_variant)]
pub enum Update {
    /// Next matching event.
    Event(Notice),
    /// Matching events evicted before delivery.
    Lost(u64),
    /// Only of a subscription to another device: that device is reached, and
    /// what happens there from now on is told.
    There(DeviceThere),
    /// Only of a subscription to another device: that device is not reached,
    /// or does not let this one look at it any more. The subscription stays
    /// and goes on trying by itself.
    Away(DeviceAway),
}

/// Another device whose events are subscribed to is there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DeviceThere {
    /// Something may have happened that is not told: what is shown is to be
    /// fetched, as at first. Otherwise nothing was missed.
    pub missed: bool,
}

/// Another device whose events are subscribed to is away.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct DeviceAway {
    /// Why.
    pub message: String,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
}

/// Interface through which a connection obtains its filtered event queue.
pub trait EventSource: Send + Sync + 'static {
    /// Starts receiving future matching events.
    fn subscribe(&self, kinds: &[EventKind]) -> EventSubscription;
}

#[derive(Debug, Default)]
struct Pending {
    lost: u64,
    /// Bytes charged on insertion, returned on delivery or eviction.
    events: VecDeque<(Arc<Notice>, usize)>,
    bytes: usize,
}
impl Pending {
    fn pop(&mut self) -> Option<Arc<Notice>> {
        let (notice, size) = self.events.pop_front()?;
        self.bytes -= size;
        Some(notice)
    }
    fn next(&mut self) -> Option<Update> {
        if self.lost > 0 {
            return Some(Update::Lost(std::mem::take(&mut self.lost)));
        }
        Some(Update::Event(Arc::unwrap_or_clone(self.pop()?)))
    }
}
#[derive(Debug)]
struct Queue {
    kinds: Vec<EventKind>,
    /// Device subscriptions have their own wire budget. Ordinary clients
    /// use the estimated memory budget below.
    json_limit: Option<usize>,
    ready: Notify,
    pending: Mutex<Pending>,
}
impl Queue {
    /// Evict the oldest events until the new one fits both limits.
    fn push(&self, notice: &Arc<Notice>, cost: Cost, capacity: usize) {
        let (most, size) = match self.json_limit {
            Some(limit) => (limit, cost.json),
            None => (crate::DEFAULT_REPLY_LIMIT, cost.memory),
        };
        let mut pending = self.pending.lock().unwrap();
        while !pending.events.is_empty()
            && (pending.events.len() >= capacity || size > most - pending.bytes)
        {
            pending.pop();
            pending.lost = pending.lost.saturating_add(1);
        }
        if size > most {
            pending.lost = pending.lost.saturating_add(1);
        } else {
            pending.bytes += size;
            pending.events.push_back((notice.clone(), size));
        }
        self.ready.notify_one();
    }
}

#[derive(Clone, Copy, Debug)]
struct Cost {
    json: usize,
    memory: usize,
}

impl Cost {
    fn of(notice: &Notice) -> Self {
        // JSON accounts for variable data, but a sparse traffic sample
        // can retain much more in the vector alone (including unused slots).
        let json = json_size(notice);
        let flows = match &notice.event {
            Event::Traffic(sample) => {
                sample.flows.capacity() * size_of::<crate::types::FlowTraffic>()
            }
            _ => 0,
        };
        Self {
            json,
            memory: size_of::<Notice>()
                .saturating_add(flows)
                .saturating_add(json),
        }
    }
}

/// What `notice` takes as JSON.
fn json_size(notice: &Notice) -> usize {
    #[cfg(test)]
    tests::COUNTS.set(tests::COUNTS.get() + 1);
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self.0.saturating_add(bytes.len());
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    match serde_json::to_writer(&mut count, notice) {
        Ok(()) => count.0,
        Err(_) => usize::MAX,
    }
}

/// A subscriber's bounded queue. Dropping it releases its queued events.
#[derive(Debug)]
pub struct EventSubscription(Feed);
#[derive(Debug)]
enum Feed {
    Hub(Arc<Queue>),
    Elsewhere(mpsc::Receiver<Update>),
}
impl EventSubscription {
    /// One whose updates are sent to it. The sender waits until the last one
    /// was taken, and is closed when the subscription ends.
    pub fn fed() -> (mpsc::Sender<Update>, Self) {
        let (sender, receiver) = mpsc::channel(1);
        (sender, Self(Feed::Elsewhere(receiver)))
    }
    /// Waits for a loss report or an event. Cancel-safe.
    pub async fn recv(&mut self) -> Update {
        let queue = match &mut self.0 {
            Feed::Hub(queue) => queue,
            Feed::Elsewhere(updates) => {
                return match updates.recv().await {
                    Some(update) => update,
                    None => std::future::pending().await,
                };
            }
        };
        loop {
            if let Some(update) = queue.pending.lock().unwrap().next() {
                return update;
            }
            queue.ready.notified().await;
        }
    }
    /// Waits until there is something to [`Self::take`].
    pub async fn ready(&mut self) {
        let Feed::Hub(queue) = &self.0 else {
            return std::future::pending().await;
        };
        loop {
            {
                let pending = queue.pending.lock().unwrap();
                if pending.lost > 0 || !pending.events.is_empty() {
                    return;
                }
            }
            queue.ready.notified().await;
        }
    }
    /// What waits in the hub's queue, if anything does.
    pub fn take(&mut self) -> Option<Update> {
        match &self.0 {
            Feed::Hub(queue) => queue.pending.lock().unwrap().next(),
            Feed::Elsewhere(_) => None,
        }
    }
}

#[derive(Debug, Default)]
struct Subscribers {
    queues: Vec<Weak<Queue>>,
    /// New subscribers joining during cold start also receive this state.
    managed_pending: Option<(Arc<Notice>, Cost)>,
}

/// Event source that evicts oldest entries without waiting for consumer progress.
#[derive(Debug)]
pub struct EventHub {
    capacity: NonZeroUsize,
    subscribers: Mutex<Subscribers>,
    subscribed: Notify,
}
impl EventHub {
    /// Creates a hub with the specified event count per subscriber. Ordinary
    /// queues also budget one default reply's worth of estimated bytes.
    pub fn new(capacity: NonZeroUsize) -> Self {
        Self {
            capacity,
            subscribers: Mutex::default(),
            subscribed: Notify::new(),
        }
    }
    /// Resolves after the next subscription starts, or at once if one
    /// started since the previous call returned. Meant for a single
    /// publisher that stops computing an event nobody wants
    /// ([`EventHub::wants`]) and must learn when someone does again.
    pub async fn subscribed(&self) {
        self.subscribed.notified().await;
    }
    /// Enqueues an event, stamped with `generation` and whoever asks for
    /// what the calling task does ([`Requester`]), for matching
    /// subscribers without awaiting socket I/O.
    pub fn publish(&self, generation: u64, event: Event) {
        let replay = matches!(event, Event::ManagedPending(_));
        if !replay && !self.wants(event.kind()) {
            return;
        }
        let Requester { actor, account, .. } = Requester::current();
        let notice = Arc::new(Notice {
            generation,
            actor,
            account,
            event,
        });
        // Count once outside the subscribers lock, including for a notice
        // replayed to clients arriving later. Enqueue in one common order.
        let cost = Cost::of(&notice);
        let mut subscribers = self.subscribers.lock().unwrap();
        if replay {
            subscribers.managed_pending = Some((notice.clone(), cost));
        }
        subscribers.queues.retain(|weak| {
            let Some(queue) = weak.upgrade() else {
                return false;
            };
            if accepts(&queue.kinds, &notice.event) {
                queue.push(&notice, cost, self.capacity.get());
            }
            true
        });
    }
    /// Clears the startup state once a provider profile is in effect or
    /// the source is removed.
    pub fn clear_managed_pending(&self) {
        self.subscribers.lock().unwrap().managed_pending = None;
    }

    /// Whether any current subscription receives events of `kind`, so a
    /// publisher can skip building events nobody receives.
    pub fn wants(&self, kind: EventKind) -> bool {
        self.subscribers.lock().unwrap().queues.iter().any(|weak| {
            weak.upgrade().is_some_and(|q| {
                if q.kinds.is_empty() {
                    kind.in_default()
                } else {
                    q.kinds.contains(&kind)
                        || (kind == EventKind::Log
                            && q.kinds.iter().any(|k| {
                                matches!(
                                    k,
                                    EventKind::LogError
                                        | EventKind::LogWarn
                                        | EventKind::LogInfo
                                        | EventKind::LogDebug
                                )
                            }))
                }
            })
        })
    }
}
impl EventSource for EventHub {
    fn subscribe(&self, kinds: &[EventKind]) -> EventSubscription {
        self.queue(kinds, None)
    }
}
impl EventHub {
    /// [`EventSource::subscribe`] for a subscriber that may take them slowly
    /// or not at all: what waits takes `most` bytes at most, as JSON.
    pub fn subscribe_within(&self, kinds: &[EventKind], most: usize) -> EventSubscription {
        self.queue(kinds, Some(most))
    }
    fn queue(&self, kinds: &[EventKind], most: Option<usize>) -> EventSubscription {
        let queue = Arc::new(Queue {
            kinds: kinds.to_vec(),
            json_limit: most,
            pending: Mutex::default(),
            ready: Notify::new(),
        });
        let mut subscribers = self.subscribers.lock().unwrap();
        if let Some((notice, cost)) = &subscribers.managed_pending
            && accepts(kinds, &notice.event)
        {
            queue.push(notice, *cost, self.capacity.get());
        }
        subscribers.queues.retain(|q| q.strong_count() > 0);
        subscribers.queues.push(Arc::downgrade(&queue));
        drop(subscribers);
        self.subscribed.notify_one();
        EventSubscription(Feed::Hub(queue))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        pub(super) static COUNTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[test]
    fn slow_traffic_readers_lose_only_the_oldest_samples_and_resume() {
        let hub = EventHub::new(NonZeroUsize::new(1024).unwrap());
        let kinds = &[EventKind::Traffic];
        let mut slow = hub.subscribe(kinds);
        let mut fast = hub.subscribe(kinds);
        let mut device = hub.subscribe_within(kinds, 1 << 20);
        let flow: crate::types::FlowTraffic = serde_json::from_str(
            r#"{"id":1,"uploaded_bytes":2,"downloaded_bytes":3,"upload_rate":4,"download_rate":5}"#,
        )
        .unwrap();
        let limit = crate::DEFAULT_REPLY_LIMIT;
        let slots = limit / 3 / size_of_val(&flow);
        let sample = |capacity| {
            let mut flows = Vec::with_capacity(capacity);
            flows.resize(512, flow.clone());
            Event::Traffic(TrafficSample {
                point: TrafficPoint::default(),
                flows,
            })
        };
        let take = |sub: &mut EventSubscription| {
            let Some(Update::Event(notice)) = sub.take() else {
                panic!()
            };
            notice.generation
        };
        COUNTS.set(0);
        hub.publish(0, Event::RuleSetUpdated("unused".into()));
        for generation in 1..=8 {
            hub.publish(generation, sample(slots));
            let Feed::Hub(queue) = &slow.0 else { panic!() };
            let pending = queue.pending.lock().unwrap();
            assert!(pending.bytes <= limit);
            assert!(pending.bytes >= pending.events.len() * slots * size_of_val(&flow));
            drop(pending);
            assert_eq!(take(&mut fast), generation);
        }
        assert_eq!(COUNTS.get(), 8, "one size computation per matching notice");
        assert!(matches!(slow.take(), Some(Update::Lost(6))));
        assert_eq!([take(&mut slow), take(&mut slow)], [7, 8]);
        assert!(slow.take().is_none());
        for generation in 1..=8 {
            assert_eq!(take(&mut device), generation);
        }
        // One oversized vector cannot stay queued. A client can refresh
        // its state after the loss report and keep the same subscription.
        hub.publish(9, sample(slots * 4));
        assert!(matches!(slow.take(), Some(Update::Lost(1))));
        hub.publish(10, sample(slots));
        assert_eq!(take(&mut slow), 10);
        let Feed::Hub(queue) = &slow.0 else { panic!() };
        assert_eq!(queue.pending.lock().unwrap().bytes, 0);
    }

    #[test]
    fn who_takes_nothing_holds_no_more_than_allowed() {
        let hub = EventHub::new(NonZeroUsize::new(1000).unwrap());
        let mut slow = hub.subscribe_within(&[EventKind::RuleSetUpdated], 4096);
        for _ in 0..500 {
            hub.publish(1, Event::RuleSetUpdated("x".repeat(100)));
        }
        let Feed::Hub(queue) = &slow.0 else { panic!() };
        assert!(queue.pending.lock().unwrap().bytes <= 4096);
        let Some(Update::Lost(lost)) = slow.take() else {
            panic!("nothing lost")
        };
        let rest = std::iter::from_fn(|| slow.take()).count();
        assert_eq!(lost as usize + rest, 500);
        assert!(rest > 10, "{rest}");
        // One that has no room at all is lost alone.
        hub.publish(1, Event::RuleSetUpdated("y".into()));
        hub.publish(1, Event::RuleSetUpdated("x".repeat(5000)));
        assert!(matches!(slow.take(), Some(Update::Lost(2))));
        assert!(slow.take().is_none());
    }

    #[test]
    fn high_volume_kinds_must_be_named() {
        let point = Event::TrafficTotal(TrafficPoint::default());
        assert!(!accepts(&[], &point));
        assert!(!accepts(&[EventKind::Traffic], &point));
        assert!(accepts(&[EventKind::TrafficTotal], &point));
        let mode = Event::ModeChanged(ModeChange {
            mode: "global".into(),
            previous: "rule".into(),
            actor: None,
            account: None,
        });
        assert!(accepts(&[], &mode));
    }
}
