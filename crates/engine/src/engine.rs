//! The engine handle, its options, errors and shared state.
use crate::{
    apply::{ControlState, initial_plan},
    dispatch::InboundSink,
    dns::{LiveDns, LiveHandler, LiveResolver},
    flows::{DecidedBy, FlowTable},
    layers::{self, Edit, FileLayer, Layers, Proposal},
    link::manage::Wants,
    registry::Registry,
    snapshot::{Instance, Role, Snapshot},
    state::{Revision, RuntimeStore, load_history},
};
use crate::{
    logs::LogRing,
    telemetry::{History, Ledger},
};
use arc_swap::ArcSwap;
use rivulet_config::rules::Origin;
use rivulet_config::{ComponentId, Config, Diagnostic, parse_config_with_device};
use rivulet_control::{
    ComponentError, Event, EventHub, EventKind, FlowEndReason, RpcError,
    types::{
        ConfigInput, ConfigView, ConnectionPolicy, HistoryEntry, HistorySource, LogLevel,
        LogLevelChange, LogList, LogQuery, NewOverlay, Overlay, OverlayAdded, OverlaySummary,
        PlanFacts, PlanRequest, PlanTarget, RemoveOverlay, Rollback, Selection, TrafficHistory,
        TrafficQuery, TrafficSample, WritePatch,
    },
};
use rivulet_core::reason::Reason;
use rivulet_core::{
    addr::DomainName,
    buf::BufPool,
    cancel::CancellationToken,
    component::{ComponentKind, Dialer, Handoff, ResolveStrategy, Resolver},
    error::FlowError,
    generation::Generation,
    tag::Tag,
};
use rivulet_dns::{Cache, CacheOptions, ReverseMap, ReverseOptions};
use rivulet_transport::{DialOptions, EgressPolicy, SystemDialer};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    error::Error,
    fmt, io,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::task::JoinHandle;

/// What a component that works is said to be.
pub(crate) const ACTIVE: &str = "active";

/// Settings fixed for the engine's lifetime.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct EngineOptions {
    /// Directory for runtime state and configuration history. Created if missing.
    pub state_dir: PathBuf,
    /// Directory for re-downloadable data: remote rule sets are downloaded
    /// into its `rule-sets` subdirectory. Created when first needed.
    pub cache_dir: PathBuf,
    /// Base for relative paths of the startup configuration (rule sets and
    /// files components read), normally the directory of the configuration
    /// file; the process working directory when unset. Later generations carry their own (see
    /// [`Engine::apply_from`]).
    pub config_dir: Option<PathBuf>,
    /// The configuration file the startup configuration was read from.
    /// With it, [`Engine::write_config`] edits that file; without it, the
    /// configuration can only change in memory and temporary modifications
    /// are the way to change it.
    pub config_file: Option<PathBuf>,
    /// Maximum flows being dispatched or relayed at once. The iOS shape
    /// reclaims an idle flow before refusing a new one.
    pub max_flows: usize,
    /// Deadline for an outbound to connect or open a datagram session.
    pub connect_timeout: Duration,
    /// Deadline for a resolution requested by a routing rule.
    pub resolve_timeout: Duration,
    /// A stream flow with no payload in either direction for this long is closed.
    pub tcp_idle_timeout: Duration,
    /// A datagram session (or one of its destinations) idle this long is closed.
    pub udp_idle_timeout: Duration,
    /// Time flows keep running under the `drain` policy before they are closed.
    pub drain_timeout: Duration,
    /// Following local rule sets, subscriptions, system hosts and component
    /// files: the system reports changes (kqueue, inotify), and where it
    /// cannot they are checked this often. `None` does not follow them.
    pub rule_set_poll_interval: Option<Duration>,
    /// Maximum wait for the first downloads of remote rule sets and
    /// subscriptions, at startup and on configuration apply. Resources
    /// without cached content or a previous failure share this deadline.
    /// After failure they stay empty until a background retry succeeds.
    pub rule_set_startup_wait: Duration,
    /// Extra CA certificates (PEM) trusted for rule-set and subscription
    /// downloads, on top of the Chrome root store.
    pub download_ca_pem: Option<Vec<u8>>,
    /// Retained configuration generations.
    pub history_limit: usize,
    /// Bytes managed by the shared buffer pool.
    pub buffer_pool_bytes: usize,
    /// Events buffered per control subscriber before the oldest are dropped.
    pub event_queue: NonZeroUsize,
    /// Limits of the DNS answer cache, which is kept across reloads.
    pub dns_cache: CacheOptions,
    /// Limits of the reverse mapping filled by DNS inbound answers.
    pub reverse_mapping: ReverseOptions,
    /// Least severe level kept in the log ([`Engine::logs`]) and sent as
    /// `log` events; less severe entries are not even formatted.
    pub log_level: LogLevel,
    /// Log entries kept; the oldest are dropped first.
    pub log_capacity: usize,
    /// Recently closed flows, and recently rejected flows, kept each for
    /// `flows.list`.
    pub recent_flows: usize,
    /// The kernel's own recently closed and rejected flows, kept each
    /// apart from [`EngineOptions::recent_flows`]. Nothing is kept when
    /// `recent_flows` is zero.
    pub recent_rivulet_flows: usize,
    /// Kept closed flows that keep their rate curve: those that moved the
    /// most bytes.
    pub recent_flow_curves: usize,
    /// Rows of targets an hour of the insight aggregates keeps, across all
    /// networks; a local day keeps twice as many.
    pub insight_target_rows: usize,
    /// How many of the latest things the connections showed are kept, to
    /// judge the network by.
    pub insight_votes: usize,
    /// Time between traffic samples: flow speeds, the points of
    /// `traffic.history` at its finest resolution and `traffic` events.
    /// The sampler only runs while traffic moves or someone subscribes to
    /// `traffic` events.
    pub sample_interval: Duration,
    /// Registers for the system's sleep notifications (IOKit on macOS,
    /// logind on Linux): state is saved before sleeping and
    /// `system_resumed` is published after waking. Without them, sleeps
    /// are only noticed from the clocks. Off by default; the daemon turns
    /// it on.
    pub sleep_notifications: bool,
    /// Watches the default routes and the addresses of their interfaces
    /// even without a TUN inbound, so pooled connections and the DNS cache
    /// are replaced when the network changes (a TUN inbound with
    /// `auto_route` watches them anyway). Off by default; the daemon turns
    /// it on.
    pub watch_network: bool,
    /// What `daemon.info` reports as `build`, so clients can tell builds
    /// apart; the engine's version by default.
    pub build: String,
    /// Descriptors and facts handed over by an engine in another process
    /// (an upgrade, see [`crate::upgrade`]): the listening sockets and TUN
    /// interfaces the inbounds take over, and the change journal, which is
    /// adopted instead of cleaned up.
    pub inherit: Option<crate::upgrade::InheritanceSlot>,
    /// Builds everything but starts no inbound until
    /// [`Engine::start_inbounds`] (or [`Engine::take_over`]), so nothing is
    /// admitted while another process still is.
    pub hold_inbounds: bool,
    /// Runs inside a platform's VPN service (an app embedding the engine):
    /// the `tun` inbound uses the platform's TUN interface and changes no
    /// routes or DNS, every socket the engine opens to reach the network is
    /// handed to the platform to protect, and the network is what the
    /// platform reports ([`Engine::platform_network_changed`]), never read
    /// from the system. Leave [`EngineOptions::watch_network`] and
    /// [`EngineOptions::sleep_notifications`] off with it.
    pub platform: Option<crate::platform::Platform>,
    /// The handle the system service keeps for `tun.block_when_down`.
    /// Without one that setting has no effect.
    pub block: Option<Arc<rivulet_tun::Block>>,
    /// A hard limit on the process's memory footprint, such as the one of an
    /// iOS network extension (about 50 MB): TUN and Tailscale stacks use the
    /// compact memory profile, and from [`crate::MEMORY_PRESSURE`] percent of
    /// it on, every traffic sample gives all the buffer pool's idle blocks
    /// back. Keep [`EngineOptions::buffer_pool_bytes`] well below it. `None`
    /// (the default): no limit, the full profile.
    pub memory_limit: Option<u64>,
    /// Use the iOS packet interface and relay settings.
    pub ios_shape: bool,
    /// The clock of the insight aggregates, their inferences and the
    /// timeline, in Unix milliseconds; the system clock when `None` (the
    /// default). For tests that move through intervals and hours.
    #[doc(hidden)]
    pub clock: Option<Clock>,
    /// How long the system slept since it booted, in nanoseconds (the
    /// clock that keeps running during sleep against the one that stops);
    /// the system's clocks when `None` (the default). For tests that sleep
    /// without sleeping.
    #[doc(hidden)]
    pub sleep_clock: Option<fn() -> Option<i128>>,
}
pub(crate) const DEFAULT_HISTORY_LIMIT: usize = 20;

/// A clock in Unix milliseconds (see [`EngineOptions::clock`]).
#[derive(Clone)]
pub struct Clock(pub Arc<dyn Fn() -> u64 + Send + Sync>);

impl std::fmt::Debug for Clock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Clock")
    }
}

impl EngineOptions {
    /// Apply the memory and packet interface settings of the iOS extension.
    pub fn apply_ios_shape(&mut self) {
        use rivulet_core::ios_shape;
        self.ios_shape = true;
        self.memory_limit = Some(ios_shape::MEMORY_LIMIT);
        self.buffer_pool_bytes = ios_shape::BUFFER_POOL;
        self.max_flows = ios_shape::MAX_FLOWS;
        self.apply_phone_shape();
    }

    /// Apply the record capacities of a phone.
    pub fn apply_phone_shape(&mut self) {
        self.recent_rivulet_flows = 300;
        self.recent_flow_curves = 50;
        self.insight_target_rows = crate::insight::rollups::TargetLimits::PHONE.hour;
        self.insight_votes = crate::insight::VOTES_MOBILE;
    }

    /// Defaults with the caller's state and cache directories.
    pub fn new(state_dir: impl Into<PathBuf>, cache_dir: impl Into<PathBuf>) -> Self {
        Self {
            state_dir: state_dir.into(),
            cache_dir: cache_dir.into(),
            config_dir: None,
            config_file: None,
            max_flows: 16_384,
            connect_timeout: Duration::from_secs(30),
            resolve_timeout: Duration::from_secs(10),
            tcp_idle_timeout: Duration::from_secs(600),
            udp_idle_timeout: Duration::from_secs(300),
            drain_timeout: Duration::from_secs(30),
            rule_set_poll_interval: Some(Duration::from_secs(5)),
            rule_set_startup_wait: Duration::from_secs(30),
            download_ca_pem: None,
            history_limit: DEFAULT_HISTORY_LIMIT,
            buffer_pool_bytes: 64 << 20,
            event_queue: NonZeroUsize::new(1024).unwrap(),
            dns_cache: CacheOptions::default(),
            reverse_mapping: ReverseOptions::default(),
            log_level: LogLevel::Info,
            log_capacity: 1000,
            sample_interval: Duration::from_secs(1),
            recent_flows: 500,
            recent_rivulet_flows: 1000,
            recent_flow_curves: 200,
            insight_target_rows: crate::insight::rollups::TargetLimits::DESKTOP.hour,
            insight_votes: crate::insight::VOTES,
            sleep_notifications: false,
            watch_network: false,
            build: env!("CARGO_PKG_VERSION").into(),
            inherit: None,
            hold_inbounds: false,
            block: None,
            platform: None,
            memory_limit: None,
            ios_shape: false,
            clock: None,
            sleep_clock: None,
        }
    }
}

/// What happens to flows using components that a change replaces.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FlowPolicy {
    /// Leave them running; replaced components live until their last flow ends.
    #[default]
    Keep,
    /// Cancel them immediately.
    Interrupt,
    /// Let them run, then cancel those still open after
    /// [`EngineOptions::drain_timeout`].
    Drain,
}
impl From<ConnectionPolicy> for FlowPolicy {
    fn from(p: ConnectionPolicy) -> Self {
        match p {
            ConnectionPolicy::Preserve => Self::Keep,
            ConnectionPolicy::Disconnect => Self::Interrupt,
            ConnectionPolicy::Drain => Self::Drain,
        }
    }
}

/// Failure of an engine operation. Failed changes leave everything running unchanged.
#[derive(Debug)]
#[non_exhaustive]
pub enum EngineError {
    /// The configuration or patch failed validation.
    Invalid(Vec<Diagnostic>),
    /// The request was based on another generation.
    Conflict {
        /// Generation currently in effect.
        current: u64,
    },
    /// A component could not be prepared.
    Prepare {
        /// Component that failed.
        component: ComponentId,
        /// Classified component failure, when available.
        reason: Option<rivulet_control::Reason>,
        /// Failure reported while building it.
        message: String,
    },
    /// Rule sets or policies could not be loaded or compiled.
    Policy(String),
    /// The addressed generation, selector, member or flow does not exist.
    NotFound(String),
    /// The request itself is malformed.
    InvalidRequest(String),
    /// The request failed for a classified reason.
    RequestFailure {
        /// Existing English description.
        message: String,
        /// Stable reason code and substitution values.
        reason: Reason,
    },
    /// The operation needs a part of the core that does not exist yet.
    Unsupported(String),
    /// The generation counter cannot advance.
    Exhausted,
    /// The configuration file changed since the engine last read or wrote
    /// it, or the configuration in effect is not its content, so it is not
    /// edited.
    FileChanged(String),
    /// The caller may not make this change, such as an account changing the
    /// `control` section.
    Forbidden(String),
    /// Persistent state could not be accessed.
    Io(io::Error),
    /// An upgrade failed; this process goes on as before.
    Upgrade(RpcError),
    /// A paired device was not reached or said no.
    Link(Box<RpcError>),
}
impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(d) => write!(f, "invalid configuration ({} diagnostics)", d.len()),
            Self::Conflict { current } => {
                write!(f, "generation conflict; current generation is {current}")
            }
            Self::Prepare {
                component, message, ..
            } => write!(
                f,
                "failed to prepare {:?} '{}': {message}",
                component.kind, component.tag
            ),
            Self::Policy(m) => write!(f, "failed to compile policies: {m}"),
            Self::NotFound(m) => write!(f, "not found: {m}"),
            Self::InvalidRequest(m) | Self::RequestFailure { message: m, .. } => {
                write!(f, "invalid request: {m}")
            }
            Self::Unsupported(m) => write!(f, "unsupported: {m}"),
            Self::FileChanged(m) | Self::Forbidden(m) => f.write_str(m),
            Self::Exhausted => f.write_str("configuration generation exhausted"),
            Self::Io(e) => write!(f, "state storage: {e}"),
            Self::Upgrade(e) => write!(f, "upgrade failed: {}", e.message),
            Self::Link(e) => f.write_str(&e.message),
        }
    }
}
impl From<io::Error> for EngineError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}
impl Error for EngineError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}
impl EngineError {
    /// Control-protocol representation.
    pub fn to_rpc(&self) -> RpcError {
        use rivulet_control::ErrorCode;
        match self {
            Self::Invalid(d) => RpcError::invalid_config(d),
            Self::Conflict { current } => RpcError::generation_conflict(*current),
            Self::Prepare {
                component,
                message,
                reason,
            } => {
                let mut error = RpcError {
                    data: Some(serde_json::json!({
                        "component": component,
                        "message": message,
                    })),
                    ..RpcError::new(ErrorCode::InvalidConfig, self.to_string())
                };
                if let Some(reason) = reason {
                    error = error.with_reason(reason.clone());
                }
                error
            }
            Self::Policy(_) => RpcError::new(ErrorCode::InvalidConfig, self.to_string()),
            Self::NotFound(_) => RpcError::new(ErrorCode::NotFound, self.to_string()),
            Self::InvalidRequest(_) => RpcError::new(ErrorCode::InvalidParams, self.to_string()),
            Self::RequestFailure { reason, .. } => {
                RpcError::new(ErrorCode::InvalidParams, self.to_string())
                    .with_reason(reason.clone())
            }
            Self::Unsupported(_) => RpcError::new(ErrorCode::Unsupported, self.to_string()),
            Self::FileChanged(_) => RpcError::new(ErrorCode::FileChanged, self.to_string()),
            Self::Forbidden(_) => RpcError::new(ErrorCode::Forbidden, self.to_string()),
            Self::Exhausted | Self::Io(_) => RpcError::new(ErrorCode::Internal, self.to_string()),
            Self::Upgrade(e) => e.clone(),
            Self::Link(e) => e.as_ref().clone(),
        }
    }
}

/// Whether a change may alter the `control` section: local callers may,
/// accounts logged in over HTTP may not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ControlGuard {
    Open,
    Locked,
}
impl ControlGuard {
    /// Only local readers receive the original bytes. Never compare a digest
    /// supplied by an HTTP account with secrets hidden from that account.
    pub(crate) fn check_source(
        self,
        expected: Option<&str>,
        original: Option<&str>,
    ) -> Result<(), EngineError> {
        let Some(expected) = expected else {
            return Ok(());
        };
        if self == Self::Locked {
            return Err(EngineError::Forbidden(
                "source digests require the local control socket".into(),
            ));
        }
        if let Some(text) = original {
            let digest = rivulet_tls::crypto::sha256(&[text.as_bytes()]);
            let actual: String = digest.iter().map(|b| format!("{b:02x}")).collect();
            if expected == actual {
                return Ok(());
            }
        }
        Err(EngineError::FileChanged(
            "the configuration changed since editing began".into(),
        ))
    }

    /// Refuses a locked change whose configuration in effect would have
    /// other `control` settings than the current one.
    pub(crate) fn check(self, current: &Snapshot, proposal: &Proposal) -> Result<(), EngineError> {
        self.check_config(&current.config, &proposal.config)
    }

    pub(crate) fn check_config(self, before: &Config, after: &Config) -> Result<(), EngineError> {
        if self == Self::Locked && before.control() != after.control() {
            return Err(EngineError::Forbidden(
                "the control section (accounts, local users, HTTP port) can only be changed \
                 through the configuration file or the local control socket"
                    .into(),
            ));
        }
        Ok(())
    }
}

/// Dependencies shared by every component build.
pub(crate) struct Env {
    /// Files that could not be moved aside on this start.
    pub read_only: Vec<PathBuf>,
    pub kernel_decisions: Mutex<std::collections::BTreeMap<String, Reason>>,
    pub engine: Arc<std::sync::OnceLock<Weak<Inner>>>,
    pub options: EngineOptions,
    pub registry: Registry,
    pub state: Arc<RuntimeStore>,
    pub pool: BufPool,
    /// DNS of the snapshot in effect, for components built in any snapshot.
    pub live_dns: Arc<LiveDns>,
    /// Resolver handed to components: the current DNS, origin `outbound`.
    pub node_resolver: Arc<dyn Resolver>,
    pub resolver: Arc<dyn Resolver>,
    /// Answers the DNS inbound with the current DNS.
    pub dns_handler: Arc<LiveHandler>,
    /// DNS answers, kept across snapshots and flushed per changed server.
    pub dns_cache: Cache,
    /// System hosts path, even when the current snapshot has it disabled.
    pub system_hosts_path: Option<PathBuf>,
    /// Debug logging for queries answered by either hosts source.
    pub hosts_log: rivulet_dns::HostsLog,
    /// Addresses seen in hijacked or fixed answers, back to the names queried.
    pub reverse: Arc<ReverseMap>,
    /// The change journal, the egress of Rivulet's own sockets and FakeIP.
    pub network: Arc<crate::network::Network>,
    pub capture: crate::capture::Capture,
    /// Publishes events for components without an engine handle.
    pub warnings: Arc<dyn Fn(Event) + Send + Sync>,
    pub socket_failure: rivulet_transport::SocketFailure,
    pub root: CancellationToken,
    pub next_instance: AtomicU64,
    /// Resources handed over by another process, by inbound tag, for the
    /// first instance of each.
    pub inherited: Mutex<HashMap<Tag, Handoff>>,
    /// The problems worth the user's attention.
    pub attention: Arc<crate::attention::Attention>,
    /// How often each rule matched, now and before.
    pub rule_hits: crate::hits::Book,
}
impl Env {
    pub fn can_save(&self, file: &str) -> bool {
        self.read_only.is_empty() || !self.read_only.contains(&self.options.state_dir.join(file))
    }

    /// What a flow remembers of the rules that decided on it.
    pub fn decided_by(&self, table: &rivulet_route::Table) -> DecidedBy {
        if self.options.memory_limit.is_some() {
            DecidedBy::InEffect(table.downgrade())
        } else {
            DecidedBy::Kept(table.clone())
        }
    }
    /// The effective address-family strategy of `config`.
    pub fn strategy(config: &Config) -> ResolveStrategy {
        config.dns().strategy.unwrap_or(ResolveStrategy::PreferIpv4)
    }
    /// The dialer of components without a detour, for `strategy`.
    pub fn base_dialer(&self, strategy: ResolveStrategy) -> Arc<dyn Dialer> {
        self.base_with_resolver(strategy, self.resolver.clone())
    }
    pub fn bootstrap_dialer(&self, strategy: ResolveStrategy) -> Arc<dyn Dialer> {
        self.base_with_resolver(
            strategy,
            Arc::new(LiveResolver {
                dns: self.live_dns.clone(),
                origin: Origin::Outbound,
                purpose: rivulet_core::flow::ResolvePurpose::DnsBootstrap,
            }),
        )
    }
    /// Dials through `interface`, whatever the default route is.
    pub fn interface_dialer(&self, interface: String) -> Arc<dyn Dialer> {
        let egress = EgressPolicy {
            interface: Some(interface),
            ..self.egress()
        };
        self.system_dialer(ResolveStrategy::PreferIpv4, self.resolver.clone(), egress)
    }
    fn base_with_resolver(
        &self,
        strategy: ResolveStrategy,
        resolver: Arc<dyn Resolver>,
    ) -> Arc<dyn Dialer> {
        self.system_dialer(strategy, resolver, self.egress())
    }
    fn system_dialer(
        &self,
        strategy: ResolveStrategy,
        resolver: Arc<dyn Resolver>,
        egress: EgressPolicy,
    ) -> Arc<dyn Dialer> {
        Arc::new(
            SystemDialer::new(
                resolver,
                self.pool.clone(),
                self.root.clone(),
                DialOptions {
                    strategy,
                    egress,
                    compact: self.options.memory_limit.is_some(),
                    ..DialOptions::default()
                },
            )
            .with_node_resolver(self.node_resolver.clone()),
        )
    }
    /// Socket policy of every socket the engine's components create: while a
    /// TUN inbound routes traffic, bound to the real default interface.
    /// Inside a platform's VPN service, every one is protected.
    pub fn egress(&self) -> EgressPolicy {
        EgressPolicy {
            runtime: Some(self.network.egress.clone()),
            protect: self.options.platform.as_ref().map(|p| p.protect.clone()),
            reach: self.options.platform.as_ref().and_then(|p| p.reach.clone()),
            warn: Some(self.batch_fallback()),
            failure: Some(self.socket_failure.clone()),
            ..EgressPolicy::default()
        }
    }
    /// Publishes a transport's giving up batched I/O.
    pub fn batch_fallback(&self) -> rivulet_transport::SocketWarning {
        let report = self.warnings.clone();
        Arc::new(move |f: rivulet_core::component::BatchFallback| {
            report(Event::SystemProblem(
                rivulet_control::SystemProblem::BatchIoDisabled {
                    socket: f.socket,
                    interface: f.interface,
                    operation: f.operation,
                    error: f.error,
                },
            ));
        })
    }
    /// What a TUN inbound needs from the engine.
    pub fn tun_env(&self) -> crate::tun::TunEnv {
        crate::tun::TunEnv {
            network: self.network.clone(),
            handler: self.dns_handler.clone(),
            pool: self.pool.clone(),
            warn: self.warnings.clone(),
            batch: self.batch_fallback(),
            platform: self.options.platform.as_ref().map(|p| p.tun.clone()),
            compact: self.options.memory_limit.is_some(),
            ios_shape: self.options.ios_shape,
        }
    }
}

/// Runs `daemon.upgrade` for the daemon: starts the new process and hands
/// over to it ([`Engine::set_upgrade_hook`]).
pub type UpgradeHook = Arc<
    dyn Fn(
            Engine,
            rivulet_control::types::UpgradeRequest,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<rivulet_control::types::UpgradeResult, RpcError>,
                    > + Send,
            >,
        > + Send
        + Sync,
>;

/// Runs `daemon.update` for the daemon: installs a new kernel as the
/// service's program, then upgrades or restarts ([`Engine::set_update_hook`]).
pub type UpdateHook = Arc<
    dyn Fn(
            Engine,
            rivulet_control::types::UpdateRequest,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<rivulet_control::types::UpdateResult, RpcError>,
                    > + Send,
            >,
        > + Send
        + Sync,
>;

/// Shared engine state.
pub(crate) struct Inner {
    pub env: Env,
    pub updates: Arc<crate::app_update::Updates>,
    /// When the engine started (Unix milliseconds); reloads keep it.
    pub started_at_ms: u64,
    /// When the last standby of this engine ended; 0 without one.
    pub resumed_at_ms: AtomicU64,
    pub snapshot: ArcSwap<Snapshot>,
    /// Serializes every change: apply, rollback, rule-set reloads, selections.
    pub control: tokio::sync::Mutex<ControlState>,
    pub flows: FlowTable,
    /// The device's key for network identifiers and the current network.
    pub(crate) networks: Arc<crate::fingerprint::Networks>,
    pub process_lookup: crate::process::ProcessLookup,
    pub events: Arc<EventHub>,
    pub(crate) diagnose_history: crate::diagnose::History,
    pub inbound_runs: Mutex<HashMap<u64, JoinHandle<()>>>,
    pub statuses: Mutex<HashMap<u64, String>>,
    pub admission: tokio::sync::Semaphore,
    /// Idle flows closed to free a slot at the admission limit.
    pub reclaimed: AtomicU64,
    /// Cleared by [`Engine::stop_accepting`]; no inbound starts afterwards.
    pub accepting: AtomicBool,
    pub(crate) inbounds_held: AtomicBool,
    /// The failure last published about `block_when_down`.
    pub(crate) block_problem: Mutex<Option<String>>,
    /// Flows and datagram destinations refused with an answer: by a routing
    /// rule, the flow limit or a `block` outbound.
    pub rejected: AtomicU64,
    /// Flows and datagram destinations dropped by routing without one.
    pub dropped: AtomicU64,
    /// Flows connected on a second try.
    pub retried: AtomicU64,
    /// Flows whose outbound did not connect (cancelled ones left out).
    pub connect_failed: AtomicU64,
    /// When a flow was last refused for the flow limit with a log line
    /// (Unix milliseconds), so a burst logs once every few seconds.
    pub limit_logged: AtomicU64,
    /// Names the rules could not have resolved, as was said once for each,
    /// until they are.
    pub unresolved: Mutex<HashSet<DomainName>>,
    /// Flows refused because their outbound cannot carry them (ICMP through
    /// a proxy protocol).
    pub unsupported: AtomicU64,
    /// The network changed, or connections through proxy nodes fail, and
    /// none succeeded since: DNS answers are provisional meanwhile.
    pub unverified: AtomicBool,
    /// When [`Inner::unverified`] was last set.
    pub unverified_at: Mutex<std::time::Instant>,
    /// The network changed or the system woke: the auto groups in use
    /// probe once the network is verified, not while DNS answers and
    /// connections are being set up again.
    pub probe_when_verified: AtomicBool,
    /// Traffic totals and history.
    pub ledger: Ledger,
    /// Network insight aggregates of finished flows.
    pub insight: Arc<crate::insight::Insight>,
    /// The finished flows and occasional events of the last hour.
    pub timeline: Arc<crate::timeline::Timeline>,
    /// See [`EngineOptions::clock`].
    clock: Option<Clock>,
    /// Publishes the observations of paths that start or end.
    pub announce_observations: crate::adaptation::Announce,
    /// What is concluded about each network, across visits.
    pub conclusions: Arc<crate::conclusions::Conclusions>,
    /// The conclusions that hold, over the observations, the attention
    /// table and the inferences.
    pub conclusion_view: crate::conclusions::View,
    /// The time to the current network's router.
    pub router: crate::router::Router,
    /// Recent log entries.
    pub logs: LogRing,
    /// Recently closed and rejected flows.
    pub recent: crate::flows::RecentFlows,
    pub icons: crate::icons::Icons,
    /// Routes a completed flow to the process owning the insight files.
    pub completions: crate::upgrade::Completions,
    /// Latency tests and the last result of each outbound.
    pub latency: crate::latency::Latency,
    /// What `agent.changes` lists, as last announced.
    pub agent_changes: Mutex<Vec<rivulet_control::types::AgentChange>>,
    /// Signalled whenever the overlays change, so their expiry is rescheduled.
    pub overlays_changed: Arc<tokio::sync::Notify>,
    /// Update state of the remote rule sets.
    pub remotes: Mutex<crate::remote::Remotes>,
    /// Signalled whenever the remote rule-set schedule changes.
    pub remotes_changed: Arc<tokio::sync::Notify>,
    /// When the configurations that are not in use are looked at.
    pub others: crate::profiles::Others,
    /// Set while the wall clock being set wakes the schedules that go by
    /// it (remote rule sets, overlay expiry); without it they look at
    /// least once a minute.
    pub clock_watched: AtomicBool,
    /// Chrome TLS contexts for HTTP downloads and probes.
    pub http_tls: crate::download::HttpTls,
    /// System sleep and wake.
    pub power: crate::power::Power,
    /// Signalled whenever a new snapshot is in effect, so file polling
    /// learns about new files.
    pub snapshot_changed: Arc<tokio::sync::Notify>,
    /// Gives the buffer pool's idle memory back after bursts.
    pub pool_keeper: crate::memory::PoolKeeper,
    /// Set once the engine handed over to a new process: it writes no
    /// state any more and its background schedules stop.
    pub retired: AtomicBool,
    /// Taken over from another process: the flows it still carries through
    /// TUN, whose packets are passed on to it.
    pub old_flows: Option<Arc<crate::tun_path::OldFlows>>,
    /// The process this one took over from, while it finishes its flows.
    pub previous: Mutex<Option<u32>>,
    /// The devices this one is paired with.
    pub link: Arc<crate::link::Links>,
    /// Runs `daemon.upgrade` (set by the daemon).
    pub upgrade_hook: std::sync::OnceLock<UpgradeHook>,
    pub update_hook: std::sync::OnceLock<UpdateHook>,
    pub weak: Weak<Inner>,
}

/// Who adds the captive portal's bypass, and its rule's name.
const CAPTIVE_ACTOR: &str = "captive portal";
/// How long the captive portal's bypass lasts.
const CAPTIVE_BYPASS: std::time::Duration = std::time::Duration::from_secs(600);

/// A running engine. Cloning shares it. Must be used inside a Tokio runtime.
#[derive(Clone)]
pub struct Engine {
    pub(crate) inner: Arc<Inner>,
}
impl fmt::Debug for Engine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Engine")
            .field("generation", &self.generation())
            .field("flows", &self.inner.flows.len())
            .finish_non_exhaustive()
    }
}

impl Engine {
    /// Validates and prepares `config`, restores runtime state and history
    /// from [`EngineOptions::state_dir`], then starts every inbound.
    ///
    /// Remote rule sets start from their cached copies in
    /// [`EngineOptions::cache_dir`] and are updated in the background;
    /// those without one are downloaded first, waiting at most
    /// [`EngineOptions::rule_set_startup_wait`], and start empty with a
    /// warning when that fails or takes longer.
    ///
    /// The first generation continues after the last retained one, so
    /// generations never repeat across restarts.
    pub async fn start(
        registry: Registry,
        options: EngineOptions,
        config: &str,
    ) -> Result<Self, EngineError> {
        Self::start_config(registry, options, Some(config)).await
    }

    /// Start from the selected profile or the original configuration file.
    pub async fn start_from_file(
        registry: Registry,
        options: EngineOptions,
    ) -> Result<Self, EngineError> {
        Self::start_config(registry, options, None).await
    }

    async fn start_config(
        mut registry: Registry,
        options: EngineOptions,
        initial: Option<&str>,
    ) -> Result<Self, EngineError> {
        use crate::profiles::StartupSelection;
        let inheritance = options.inherit.as_ref().and_then(|slot| slot.take());
        let mut recovery = crate::format::Recovery {
            takeover: inheritance.is_some(),
            ..Default::default()
        };
        crate::format::prepare(&options.state_dir, &mut recovery)?;
        crate::device::migrate(&options.state_dir)?;
        registry.platform_vpn = options.platform.as_ref().is_some_and(|platform| {
            platform.tun.available() || cfg!(any(target_os = "ios", target_os = "android"))
        });
        // Read the journal before applying any part of a remote change.
        let interrupted =
            match crate::link::journal::recover(&options.state_dir, options.config_file.as_deref())
            {
                Ok(found) => found,
                Err(e) => {
                    let message =
                        recovery.aside(&crate::link::journal::path(&options.state_dir), e)?;
                    recovery.warnings.push((LogLevel::Error, message));
                    None
                }
            };
        let (selection, path, profile_warning) = match crate::profiles::recover_selection(
            options.config_file.as_deref(),
            &mut recovery,
        )? {
            StartupSelection::Saved(selected, path) => (Some(selected), Some(path), None),
            StartupSelection::Anchor => (None, options.config_file.clone(), None),
            StartupSelection::Fallback(warning) => {
                (None, options.config_file.clone(), Some(warning))
            }
        };
        let conversion_warnings = if let Some(anchor) = options
            .config_file
            .as_deref()
            .filter(|_| initial.is_none() || selection.is_some())
        {
            crate::profiles::conversion::migrate(
                anchor,
                selection.as_ref().map(|s| s.name.as_str()),
                &options.state_dir,
                &registry,
                options.history_limit,
                &mut recovery,
            )?
        } else {
            vec![]
        };
        let text;
        let config = match (initial, &selection) {
            (Some(s), None) => s,
            _ => {
                let file = path.as_ref().ok_or_else(|| {
                    EngineError::InvalidRequest("missing configuration path".into())
                })?;
                text = std::fs::read_to_string(file).map_err(|e| {
                    EngineError::Io(io::Error::new(
                        e.kind(),
                        format!("cannot read {}: {e}", file.display()),
                    ))
                })?;
                &text
            }
        };
        let (started_at_ms, resumed_at_ms) = inheritance.as_ref().map_or_else(
            || (layers::now_ms(), 0),
            |i| (i.started_at_ms, i.resumed_at_ms),
        );
        let http_tls = crate::download::HttpTls::new(options.download_ca_pem.as_deref())?;
        let device = crate::device::read(&options.state_dir)?;
        let file_config = Arc::new(
            rivulet_config::parse_config_with_device(config, &device, &registry)
                .map_err(EngineError::Invalid)?,
        );
        let capture = crate::capture::Capture::default();
        let (store, mut state_warning) = RuntimeStore::load(&options.state_dir);
        let (mut history, mut history_warning) = load_history(&options.state_dir, &registry);
        let anchor = options.config_file.as_deref();
        let anchor = anchor.map(|file| crate::profiles::Catalog::new(file).unselected());
        let selection = selection.or(anchor);
        let epoch = selection.as_ref().and_then(|s| s.epoch);
        let mut loaded = layers::load(&options.state_dir, epoch);
        // A malformed individual overlay does not invalidate the whole file.
        recovery.problem(
            &options.state_dir,
            crate::state::STATE_FILE,
            state_warning.as_mut(),
        )?;
        recovery.problem(
            &options.state_dir,
            crate::state::HISTORY_FILE,
            history_warning.as_mut(),
        )?;
        recovery.problem(
            &options.state_dir,
            layers::OVERLAYS_FILE,
            loaded.warnings.iter_mut().find(|p| p.entry.is_none()),
        )?;
        if let Some(source) = file_config.follow() {
            crate::link::follow::prepare(&options.state_dir, source, &mut recovery)?;
        }
        let in_use = selection.as_ref().map(|s| s.name.as_str());
        let last_version = match in_use {
            Some(profile) => {
                crate::versions::Versions::new(&options.state_dir, &registry, options.history_limit)
                    .startup(profile, &mut recovery)?
            }
            None => 0,
        };
        let (traffic, traffic_warning) = History::load(&options.state_dir, layers::now_ms());
        let (rule_hits, hits_warning) =
            crate::hits::Book::load(&options.state_dir, inheritance.is_some());
        let (insight, insight_warning) =
            crate::insight::Insight::load(&options.state_dir, inheritance.is_some());
        insight.set_origins(crate::process::ProcessLookup::supported(
            options
                .platform
                .as_ref()
                .and_then(|p| p.find_package.as_ref()),
        ));
        insight.set_votes(options.insight_votes);
        insight.set_target_limits(crate::insight::rollups::TargetLimits::of_hour(
            options.insight_target_rows,
        ));
        let timeline = crate::timeline::Timeline::new(&options.state_dir, inheritance.is_some())
            .with_rivulet_cap(options.recent_rivulet_flows);
        let clock = options.clock.clone();
        let (mut conclusions, conclusions_warning) =
            crate::conclusions::Conclusions::load(&options.state_dir, layers::now_ms());
        let (latency, latency_warning) = crate::latency::Latency::load(&options.state_dir);
        let (attention, attention_warning) =
            crate::attention::Attention::load(&options.state_dir, options.clock.clone());
        let root = CancellationToken::new();
        let idle_limit = if options.ios_shape {
            rivulet_core::ios_shape::BUFFER_POOL_IDLE
        } else {
            options.buffer_pool_bytes
        };
        let pool = BufPool::with_limits(options.buffer_pool_bytes, idle_limit);
        let state = Arc::new(store);
        let live_dns = Arc::new(LiveDns::default());
        let events = Arc::new(EventHub::new(options.event_queue));
        let (journal, inherited, old_flows) = match inheritance {
            Some(i) => {
                if let Some((own, before)) = i.system_resolver {
                    crate::network::SYSTEM_SOURCE.adopt(own, before);
                }
                (i.journal, i.inbounds, Some(i.old))
            }
            None => (None, HashMap::new(), None),
        };
        let (mut network, network_changes, network_warnings) = crate::network::Network::open(
            &options.state_dir,
            journal,
            options.platform.as_ref().map(|p| p.network.routes.clone()),
            options.block.clone(),
        );
        if let Some(platform) = &options.platform {
            registry.use_system_source(platform.dns.clone());
            if platform.bind_sockets {
                network.bind_sockets();
            }
        }
        let (salt, salt_warning) = crate::fingerprint::load_salt(&options.state_dir);
        let (names, names_warning) =
            crate::network_names::NetworkNames::load(&options.state_dir, layers::now_ms());
        // Kept before under the identifier all cellular networks share.
        conclusions.drop_cellular_networks(|id| {
            names.kind(id) == Some(rivulet_control::types::NetworkKind::Cellular)
        });
        let networks = Arc::new(crate::fingerprint::Networks::new(
            salt,
            Arc::new(names),
            network.joined.clone(),
        ));
        // Components built before the engine exists warn through it once it
        // does.
        let engine_slot: Arc<std::sync::OnceLock<Weak<Inner>>> = Arc::default();
        let warnings: Arc<dyn Fn(Event) + Send + Sync> = {
            let slot = engine_slot.clone();
            Arc::new(move |event| {
                if let Some(inner) = slot.get().and_then(Weak::upgrade) {
                    inner.publish(event);
                }
            })
        };
        let hosts_log: rivulet_dns::HostsLog = {
            let slot = engine_slot.clone();
            Arc::new(move |query, source| {
                if let Some(inner) = slot.get().and_then(Weak::upgrade) {
                    inner.log(LogLevel::Debug, || {
                        format!(
                            "DNS {} {} answered by {source}",
                            query.question.name(),
                            query.question.query_type()
                        )
                    });
                }
            })
        };
        let socket_failure: rivulet_transport::SocketFailure = {
            let slot = engine_slot.clone();
            Arc::new(move |role| {
                if let Some(inner) = slot.get().and_then(Weak::upgrade) {
                    inner.socket_failed(role);
                }
            })
        };
        network.socket_failure = Some(socket_failure.clone());
        let env = Env {
            read_only: recovery.read_only,
            kernel_decisions: Mutex::default(),
            engine: engine_slot.clone(),
            socket_failure,
            network: Arc::new(network),
            capture,
            warnings,
            registry,
            pool,
            node_resolver: Arc::new(LiveResolver {
                dns: live_dns.clone(),
                purpose: rivulet_core::flow::ResolvePurpose::NodeServer,
                origin: Origin::Outbound,
            }),
            resolver: Arc::new(LiveResolver {
                purpose: rivulet_core::flow::ResolvePurpose::Destination,
                dns: live_dns.clone(),
                origin: Origin::Outbound,
            }),
            dns_handler: Arc::new(LiveHandler {
                dns: live_dns.clone(),
                state: state.clone(),
            }),
            live_dns,
            dns_cache: Cache::new(options.dns_cache),
            system_hosts_path: crate::dns::system_hosts_path(),
            hosts_log,
            reverse: Arc::new(ReverseMap::new(options.reverse_mapping)),
            state,
            root,
            next_instance: AtomicU64::new(1),
            inherited: Mutex::new(inherited),
            attention: Arc::new(attention),
            rule_hits,
            options,
        };
        env.network.follow_watchers();
        let base_dir = env.options.config_dir.clone();
        let device_generation = crate::device::generation(&device);

        let last = device_generation
            .max(history.last().map_or(0, |h| h.snapshot.generation))
            .max(last_version);
        if let Some(profile) = in_use {
            crate::history::assign(&mut history, profile);
        }
        let generation = Generation(last).next().ok_or(EngineError::Exhausted)?;
        let local = FileLayer::from_text(file_config.clone(), config);
        let mut file = local.clone();
        if file_config.managed().is_some() {
            let mut entry =
                crate::managed::Entry::load(file_config.clone(), None, &env.options.cache_dir)
                    .await;
            file = match FileLayer::with_managed(file, entry.clone(), &env.registry) {
                Ok(file) => file,
                Err(error) => {
                    entry.discard_cache(&error);
                    FileLayer::with_managed(local, entry, &env.registry)?
                }
            };
        }
        file = match file
            .clone()
            .load_follow(None, &env.options.state_dir, &env.registry)
        {
            Ok(file) => file,
            Err(error) => {
                let mut entry = crate::link::follow::Entry::load(
                    file_config.clone(),
                    None,
                    &env.options.state_dir,
                );
                entry.unusable(&error);
                file.with_follow(entry, &env.registry)?
            }
        };
        let mut layers = Layers {
            path,
            selection,
            file,
            overlays: Vec::new(),
            next_id: loaded.next_id,
        };
        let mut dirty = loaded.dropped;
        let from_elsewhere = layers.file.managed.is_some() || layers.file.follow.is_some();
        let cached_overlays =
            (from_elsewhere && !layers.file.provider_pending()).then(|| loaded.overlays.clone());
        let ended = loaded.renames.iter();
        env.state.move_selections(
            &ended
                .map(|(old, new)| (old.clone(), Some(new.clone())))
                .collect(),
            None,
        );
        let (effective, kept, mut invalidated) = layers.file.stack(loaded.overlays, &env.registry);
        let had_overlays = !kept.is_empty() && !Arc::ptr_eq(&effective, &layers.file.config);
        layers.overlays = kept;
        let started = env
            .initial(&effective, base_dir.as_deref(), generation, &layers)
            .await;
        let started = match started {
            // Temporary modifications must not keep the daemon from
            // starting: fall back to the configuration file alone.
            Err(e) if had_overlays => {
                let reason = format!("the configuration with it could not start: {e}");
                invalidated.extend(std::mem::take(&mut layers.overlays).into_iter().map(|o| {
                    rivulet_control::OverlayInvalidation {
                        overlay: o.wire,
                        reason: reason.clone(),
                        details: Some(Reason::overlay_start_failed()),
                    }
                }));
                env.initial(
                    &layers.file.config,
                    base_dir.as_deref(),
                    generation,
                    &layers,
                )
                .await
            }
            started => started,
        };
        let crate::apply::Initial {
            mut snapshot,
            rule_sets,
            refused,
            files,
            subscriptions,
        } = match (started, cached_overlays) {
            (Ok(started), _) => started,
            (Err(error), Some(overlays)) => {
                // The file is valid, but the cached profile no longer
                // builds on this device. Keep overlays for the next profile.
                if let Some(entry) = &mut layers.file.managed {
                    entry.discard_cache(&error);
                }
                if let Some(entry) = &mut layers.file.follow {
                    entry.unusable(&error);
                }
                layers.file.config = file_config;
                layers.overlays = overlays;
                invalidated.clear();
                env.initial(
                    &layers.file.config,
                    base_dir.as_deref(),
                    generation,
                    &layers,
                )
                .await?
            }
            (Err(error), None) => return Err(error),
        };
        dirty |= !invalidated.is_empty();
        // A start with what the last retained generation had continues it;
        // otherwise the start is a change from it.
        let startup = startup_change(
            history.last_mut(),
            &snapshot,
            &layers,
            device_generation,
            &env.registry,
        );
        if let StartupChange::Same(generation) = startup {
            snapshot.generation = generation;
        }
        env.live_dns.store(&snapshot.dns);
        let history: VecDeque<_> = history.into();
        let config = snapshot.config.clone();
        let snapshot = Arc::new(snapshot);
        env.rule_hits.adopt(&snapshot.rule_hits, layers::now_ms());
        let logs = LogRing::new(env.options.log_level, env.options.log_capacity);
        let recent_flows = env.options.recent_flows;
        let recent_rivulet_flows = env.options.recent_rivulet_flows;
        let recent_flow_curves = env.options.recent_flow_curves;
        let started_ms = env
            .options
            .clock
            .as_ref()
            .map_or_else(layers::now_ms, |clock| (clock.0)());
        let sample_interval = env.options.sample_interval;
        let max_flows = env
            .options
            .max_flows
            .min(tokio::sync::Semaphore::MAX_PERMITS);
        let pool_keeper =
            crate::memory::PoolKeeper::new(env.pool.clone(), env.options.memory_limit);
        let power = env.options.sleep_clock.map_or_else(
            crate::power::Power::default,
            crate::power::Power::with_clock,
        );
        let link = Arc::new(crate::link::Links::new(
            &env.options.state_dir,
            env.options.platform.is_some(),
        ));
        let icons = crate::icons::Icons::new(&env.options.state_dir);
        let inner = Arc::new_cyclic(|weak| Inner {
            updates: crate::app_update::Updates::new(
                &env.options.state_dir,
                weak.clone(),
                env.options.platform.is_some(),
            ),
            env,
            started_at_ms,
            resumed_at_ms: AtomicU64::new(resumed_at_ms),
            snapshot: ArcSwap::new(snapshot.clone()),
            control: tokio::sync::Mutex::new(ControlState {
                history,
                rule_sets,
                files,
                subscriptions,
                reload_failure: None,
                layers,
                agents: crate::agents::Records::default(),
            }),
            agent_changes: Mutex::default(),
            flows: FlowTable::default(),
            networks,
            process_lookup: crate::process::ProcessLookup::default(),
            events,
            diagnose_history: crate::diagnose::History::default(),
            inbound_runs: Mutex::default(),
            statuses: Mutex::default(),
            admission: tokio::sync::Semaphore::new(max_flows),
            reclaimed: AtomicU64::new(0),
            accepting: AtomicBool::new(true),
            inbounds_held: AtomicBool::new(true),
            block_problem: Mutex::default(),
            rejected: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            retried: AtomicU64::new(0),
            connect_failed: AtomicU64::new(0),
            limit_logged: AtomicU64::new(0),
            unresolved: Mutex::default(),
            unsupported: AtomicU64::new(0),
            unverified: AtomicBool::new(false),
            unverified_at: Mutex::new(std::time::Instant::now()),
            probe_when_verified: AtomicBool::new(false),
            ledger: Ledger::new(traffic, layers::now_ms(), sample_interval),
            insight: Arc::new(insight),
            timeline: Arc::new(timeline),
            clock,
            conclusions: Arc::new(conclusions),
            conclusion_view: crate::conclusions::View::default(),
            router: crate::router::Router::default(),
            logs,
            recent: crate::flows::RecentFlows::with_rivulet(
                recent_flows,
                recent_rivulet_flows,
                started_ms,
            )
            .with_curves(recent_flow_curves),
            icons,
            completions: crate::upgrade::Completions::default(),
            latency,
            overlays_changed: Arc::new(tokio::sync::Notify::new()),
            remotes: Mutex::default(),
            remotes_changed: Arc::new(tokio::sync::Notify::new()),
            others: crate::profiles::Others::new(),
            clock_watched: AtomicBool::new(false),
            http_tls,
            power,
            snapshot_changed: Arc::new(tokio::sync::Notify::new()),
            pool_keeper,
            retired: AtomicBool::new(false),
            old_flows,
            previous: Mutex::default(),
            link,
            upgrade_hook: std::sync::OnceLock::new(),
            update_hook: std::sync::OnceLock::new(),
            weak: weak.clone(),
            announce_observations: {
                let weak = weak.clone();
                Arc::new(move |event| {
                    if let Some(inner) = weak.upgrade() {
                        // The host routes the conclusion asked for go with
                        // it; connections that another conclusion still
                        // clamps add theirs again.
                        if let Event::ObservationCleared(o) = &event
                            && o.fact == rivulet_control::types::PathFact::MtuBlackhole
                        {
                            inner.env.network.clear_mtu_routes();
                        }
                        // A captive portal keeps the network unverified
                        // until a node is reached.
                        if let Event::ObservationAdded(o) = &event
                            && matches!(
                                o.fact,
                                rivulet_control::types::PathFact::CaptivePortal { .. }
                            )
                        {
                            inner.network_unverified();
                        }
                        // The bypass goes with the portal.
                        if let Event::ObservationCleared(o) = &event
                            && matches!(
                                o.fact,
                                rivulet_control::types::PathFact::CaptivePortal { .. }
                            )
                        {
                            let engine = Engine {
                                inner: inner.clone(),
                            };
                            tokio::spawn(async move { engine.end_captive_bypass().await });
                        }
                        inner.publish(event);
                    }
                })
            },
        });
        let _ = inner
            .env
            .network
            .announce_observations
            .set(inner.announce_observations.clone());
        inner.conclusions_seed();
        let _ = inner.conclusions.warn.set({
            let weak = Arc::downgrade(&inner);
            Arc::new(move |problem| {
                if let Some(inner) = weak.upgrade() {
                    inner.publish(Event::StateProblem(problem));
                }
            })
        });
        let _ = inner.env.attention.warn.set({
            let weak = Arc::downgrade(&inner);
            Arc::new(move |problem| {
                if let Some(inner) = weak.upgrade() {
                    inner.publish(Event::StateProblem(problem));
                }
            })
        });
        let _ = inner.networks.names.warn.set({
            let weak = Arc::downgrade(&inner);
            Arc::new(move |problem| {
                if let Some(inner) = weak.upgrade() {
                    inner.publish(Event::StateProblem(problem));
                }
            })
        });
        let state_problems = [
            state_warning,
            history_warning,
            traffic_warning,
            hits_warning,
            insight_warning,
            inner.timeline.incident_warning(),
            conclusions_warning,
            latency_warning,
            attention_warning,
            salt_warning,
            names_warning,
        ];
        for event in profile_warning
            .into_iter()
            .chain(conversion_warnings)
            .map(Event::ConfigProblem)
            .chain(
                state_problems
                    .into_iter()
                    .flatten()
                    .map(Event::StateProblem),
            )
            .chain(loaded.warnings.into_iter().map(Event::StateProblem))
            .chain(network_warnings.into_iter().map(Event::SystemProblem))
        {
            inner.publish(event);
        }
        for (level, message) in recovery.warnings {
            inner.log(level, || message);
        }
        inner.tell_interrupted(interrupted).await;
        let _ = engine_slot.set(Arc::downgrade(&inner));
        if inner.env.options.sleep_notifications {
            inner.power.start(Arc::downgrade(&inner));
        }
        if inner.env.options.watch_network {
            match inner.env.network.watch_always() {
                // The routes follow the default interface the monitor reads.
                Ok(()) => inner.env.network.clamp_with_routes(),
                Err(e) => inner.publish(Event::Lifecycle(
                    rivulet_control::Lifecycle::NetworkWatchLimited {
                        error: e.to_string(),
                    },
                )),
            }
        }
        // A process that hands over still has its own interface.
        #[cfg(target_os = "macos")]
        if inner.old_flows.is_none()
            && let Err(e) = crate::block::Blocker::avoid(&inner.env.network)
        {
            inner.report_block(Err(e));
        }
        inner.identify_network(None);
        tokio::spawn(crate::network::watch(
            Arc::downgrade(&inner),
            network_changes,
        ));
        #[cfg(target_os = "linux")]
        if inner.env.options.watch_network {
            tokio::spawn(crate::resolved::watch(Arc::downgrade(&inner)));
        }
        {
            let mut ctl = inner.control.lock().await;
            inner.announce_managed_pending(ctl.layers.file.managed.as_ref());
            if dirty {
                inner.persist_overlays(&ctl.layers);
            }
            let startup_invalidated = invalidated.clone();
            let (plan, source, known) = match startup {
                StartupChange::Same(_) => (None, HistorySource::Startup, vec![]),
                StartupChange::First => {
                    (Some(initial_plan(&config)), HistorySource::Startup, vec![])
                }
                StartupChange::Changed(plan, known) => {
                    (Some(plan), HistorySource::StartupChanged, known)
                }
            };
            if let Some(plan) = plan {
                inner.record_history_with(
                    &mut ctl,
                    &snapshot,
                    plan,
                    crate::apply::Origin {
                        actor: Some("startup".into()),
                        account: None,
                        source,
                        invalidated: startup_invalidated,
                    },
                    &known,
                );
            } else {
                // The last generation goes on, with the file as it is now.
                let before = snapshot.generation.0.saturating_sub(1);
                let profile = ctl.layers.profile().map(str::to_owned);
                let version = profile.as_ref().and_then(|profile| {
                    inner
                        .keep_version(profile, before, &ctl.layers.file, Default::default())
                        .map(|v| v.id)
                });
                if let Some(last) = ctl.history.back_mut()
                    && (last.version, &last.entry.profile) != (version, &profile)
                {
                    last.version = version;
                    last.entry.profile = profile;
                    inner.save_history(&ctl);
                }
            }
        }
        inner.announce_invalidated(invalidated);
        if let Some(status) = inner.managed_status().await
            && let Some(failure) = status.failure
        {
            inner.publish_download(
                Event::ManagedFailed(failure),
                status.updated_at_ms.is_some(),
            );
        }
        inner.reconcile_selectors(&snapshot);
        inner.reconcile_latency(None, &snapshot, &Default::default());
        inner.install_groups(None, &snapshot, &Default::default(), false, || {});
        for tag in snapshot.sets.keys() {
            inner.warn_partial_rule_set(tag, &snapshot.sets);
        }
        inner.note_refused(&config, &refused);
        inner.sync_remotes(
            &config,
            &inner.control.lock().await.rule_sets,
            Default::default(),
        );
        let first = crate::download::FirstDownload::new(inner.env.options.rule_set_startup_wait);
        // A stop can overtake the first network fetch, which otherwise
        // holds the platform's VPN and its serial queue for up to 30 s.
        // Never interrupt the startup transaction or serve with half a set.
        let downloads = async {
            tokio::join!(
                inner.await_missing_remotes(&config, first),
                inner.await_missing_subscriptions(first)
            );
        };
        if let Some(platform) = &inner.env.options.platform {
            tokio::select! {
                biased;
                () = platform.startup_cancel.cancelled() => {
                    let engine = Self { inner: inner.clone() };
                    engine.stop_accepting();
                    engine.shutdown();
                    return Err(EngineError::InvalidRequest("VPN start cancelled".into()));
                }
                () = downloads => {}
            }
        } else {
            downloads.await;
        }
        inner.announce_providers(&*inner.control.lock().await);
        drop(snapshot);
        // Resources handed over that no inbound took are closed, but a TUN
        // interface must be taken: the system's routes and DNS lead there.
        let left: Vec<Tag> = inner
            .env
            .inherited
            .lock()
            .unwrap()
            .drain()
            .filter_map(|(tag, r)| {
                r.downcast::<crate::tun::InheritedTun>()
                    .is_ok()
                    .then_some(tag)
            })
            .collect();
        if let Some(tag) = left.first() {
            inner.env.root.cancel();
            return Err(EngineError::InvalidRequest(format!(
                "TUN inbound '{tag}' is not in the configuration any more; an upgrade keeps \
                 the interface, so remove it with a restart"
            )));
        }
        let hold = inner.env.options.hold_inbounds;
        if !hold {
            inner.inbounds_held.store(false, Ordering::SeqCst);
            for instance in inner.snapshot.load_full().components.values() {
                inner.start_inbound(instance);
            }
            inner.sync_block();
        }
        inner.startup_capture().await;
        // The embedding platform owns its TUN until final stop. There are
        // no system routes or proxy settings for the engine to supervise.
        if inner.env.options.platform.is_none() {
            tokio::spawn(crate::capture::watch(Arc::downgrade(&inner)));
        }
        crate::apply::watch_clock(&inner);
        crate::link::start(&inner);
        crate::pressure::start(Arc::downgrade(&inner));
        inner.updates.restore();
        tokio::spawn(crate::remote::schedule(Arc::downgrade(&inner)));
        if let Some(period) = inner.env.options.rule_set_poll_interval {
            tokio::spawn(crate::apply::follow_files(Arc::downgrade(&inner), period));
        }
        tokio::spawn(sample(
            Arc::downgrade(&inner),
            inner.env.options.sample_interval,
        ));
        // Judge the states loaded from the last run against now: those of
        // a stale window end at load.
        inner.insight.tick(inner.now_ms());
        tokio::spawn(write_insight(Arc::downgrade(&inner)));
        tokio::spawn(write_problems(Arc::downgrade(&inner)));
        tokio::spawn(write_timeline(Arc::downgrade(&inner)));
        tokio::spawn(crate::apply::expire_overlays(
            Arc::downgrade(&inner),
            inner.overlays_changed.clone(),
            inner.env.root.clone(),
        ));
        Ok(Self { inner })
    }

    /// Sets what runs `daemon.upgrade`; only the first call counts.
    pub fn set_upgrade_hook(&self, hook: UpgradeHook) {
        let _ = self.inner.upgrade_hook.set(hook);
    }

    /// Sets what runs `daemon.update`; only the first call counts.
    pub fn set_update_hook(&self, hook: UpdateHook) {
        let _ = self.inner.update_hook.set(hook);
    }

    /// Records the process this one took over from, while it finishes
    /// its flows (`None` once it is gone), for `daemon.info`.
    pub fn set_previous_process(&self, pid: Option<u32>) {
        *self.inner.previous.lock().unwrap() = pid;
    }

    pub(crate) fn previous_process(&self) -> Option<rivulet_control::types::PreviousProcess> {
        let pid = (*self.inner.previous.lock().unwrap())?;
        let (tun_flows, passed) = self.old_flow_count().unwrap_or_default();
        Some(rivulet_control::types::PreviousProcess {
            pid,
            tun_flows: tun_flows as u64,
            passed_packets: passed,
        })
    }

    /// Starts every inbound and endpoint not running yet, for an engine
    /// started with [`EngineOptions::hold_inbounds`].
    pub fn start_inbounds(&self) {
        self.inner.inbounds_held.store(false, Ordering::SeqCst);
        self.inner.env.capture.recheck.notify_one();
        for instance in self.inner.snapshot.load_full().components.values() {
            self.inner.start_inbound(instance);
        }
        self.inner.sync_block();
    }

    /// Current configuration generation.
    pub fn generation(&self) -> u64 {
        self.inner.snapshot.load().generation.0
    }
    /// Snapshot in effect for new flows.
    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.inner.snapshot.load_full()
    }
    /// Event fan-out, for `rivulet_control::Server::serve`.
    pub fn events(&self) -> Arc<EventHub> {
        self.inner.events.clone()
    }
    /// Number of flows in the flow table.
    pub fn flow_count(&self) -> usize {
        self.inner.flows.len()
    }
    /// Application flows to drain before stopping the kernel's own transports.
    pub fn draining_flow_count(&self) -> usize {
        self.inner.flows.application_count()
    }
    /// Resolves once the admitted application flows have closed. Kernel
    /// transports, including an endpoint's own control connection, stay up.
    pub async fn drained(&self) {
        self.inner.flows.drained().await;
    }
    /// Previews a full configuration or patch against the current generation.
    /// Relative paths (rule sets and files components read) resolve against
    /// the current generation's base directory.
    pub async fn plan(
        &self,
        input: &ConfigInput,
    ) -> Result<rivulet_control::types::Preview, EngineError> {
        self.plan_with(input, None, None).await
    }
    /// [`Engine::plan`] with relative paths (rule sets and files components
    /// read) of a full configuration resolved against `base_dir`, which must
    /// be absolute.
    pub async fn plan_from(
        &self,
        input: &ConfigInput,
        base_dir: Option<&Path>,
    ) -> Result<rivulet_control::types::Preview, EngineError> {
        self.plan_with(input, base_dir, None).await
    }
    /// Previews a patch applied as `target` says: added as a temporary
    /// modification ([`Engine::add_overlay`]) or written to the
    /// configuration file ([`Engine::write_config`], including its checks of
    /// the file). The preview lists the temporary modifications that would
    /// stop applying and, for a write, the file's new content.
    pub async fn plan_patch(
        &self,
        patch: &str,
        target: PlanTarget,
    ) -> Result<rivulet_control::types::Preview, EngineError> {
        self.plan_with(&ConfigInput::Patch(patch.into()), None, Some(target))
            .await
    }
    /// A preview with everything it can carry.
    async fn plan_with(
        &self,
        input: &ConfigInput,
        base_dir: Option<&Path>,
        target: Option<PlanTarget>,
    ) -> Result<rivulet_control::types::Preview, EngineError> {
        self.inner
            .plan(&PlanRequest {
                input: input.clone(),
                base_dir: base_dir.map(|dir| dir.to_string_lossy().into_owned()),
                target,
                facts: Some(PlanFacts::All),
                file: true,
                profile: None,
            })
            .await
    }
    /// Runs one DNS query through the current snapshot's DNS and returns the
    /// explanation record of `dns.query`.
    pub async fn dns_query(
        &self,
        request: &rivulet_control::types::DnsQuery,
    ) -> Result<serde_json::Value, EngineError> {
        serde_json::to_value(self.inner.dns_query(request).await?)
            .map_err(|e| EngineError::Io(std::io::Error::other(e)))
    }
    /// Applies a full configuration or patch based on `base_generation`, and
    /// returns the new generation. `policy` defaults to [`FlowPolicy::Keep`].
    /// Relative paths (rule sets and files components read) resolve against
    /// the current generation's base directory.
    ///
    /// A full configuration replaces the configuration file layer and is
    /// taken to be the configuration file's content; a patch changes that
    /// layer in memory only, so [`Engine::write_config`] refuses until the
    /// file is applied again. The temporary modifications are stacked on
    /// the new layer; those that no longer apply are removed and announced.
    pub async fn apply(
        &self,
        base_generation: u64,
        input: &ConfigInput,
        policy: Option<FlowPolicy>,
        actor: Option<String>,
    ) -> Result<u64, EngineError> {
        self.apply_from(base_generation, input, None, policy, actor)
            .await
    }
    /// [`Engine::apply`] with relative paths (rule sets and files components
    /// read) of a full configuration resolved against `base_dir`, normally
    /// the directory of the configuration file. It must be absolute and is
    /// refused for a patch, which always keeps the current base. The new
    /// generation keeps the base for file reloads and rollbacks.
    pub async fn apply_from(
        &self,
        base_generation: u64,
        input: &ConfigInput,
        base_dir: Option<&Path>,
        policy: Option<FlowPolicy>,
        actor: Option<String>,
    ) -> Result<u64, EngineError> {
        self.apply_guarded(
            base_generation,
            input,
            base_dir,
            policy,
            actor.into(),
            ControlGuard::Open,
        )
        .await
    }
    pub(crate) async fn apply_guarded(
        &self,
        base_generation: u64,
        input: &ConfigInput,
        base_dir: Option<&Path>,
        policy: Option<FlowPolicy>,
        actor: crate::apply::Actor,
        guard: ControlGuard,
    ) -> Result<u64, EngineError> {
        let mut ctl = self.inner.control.lock().await;
        let current = self.inner.snapshot.load_full();
        let base_dir = base_for(&current, input, base_dir)?;
        // Validation comes first so a stale caller still learns about errors.
        let proposal = self.inner.propose(&ctl, &current, edit_for(input)).await?;
        check_generation(Some(base_generation), &current)?;
        guard.check(&current, &proposal)?;
        self.inner
            .commit(
                &mut ctl,
                proposal,
                base_dir,
                policy,
                actor,
                HistorySource::Apply,
            )
            .await
    }
    /// Re-applies a retained generation's configuration file layer as a new
    /// generation, with that generation's rule-set base directory, and
    /// writes it to the configuration file the generation came from. That
    /// file is in use then; when another one was, its temporary
    /// modifications go with it, and otherwise they stay and are stacked on
    /// the layer. An engine without a file changes in memory. `policy`
    /// defaults to [`FlowPolicy::Keep`], as for [`Engine::apply`].
    ///
    /// Refused with [`EngineError::FileChanged`] when the file holds
    /// something the engine has not seen.
    pub async fn rollback(
        &self,
        generation: u64,
        policy: Option<FlowPolicy>,
        actor: Option<String>,
    ) -> Result<u64, EngineError> {
        self.rollback_guarded(
            &Rollback {
                generation,
                ..Rollback::default()
            },
            policy,
            actor.into(),
            ControlGuard::Open,
        )
        .await
    }
    pub(crate) async fn rollback_guarded(
        &self,
        request: &Rollback,
        policy: Option<FlowPolicy>,
        mut actor: crate::apply::Actor,
        guard: ControlGuard,
    ) -> Result<u64, EngineError> {
        let (profile, generation) = (request.profile.as_deref(), request.generation);
        let inner = &self.inner;
        let mut ctl = inner.control.lock().await;
        actor
            .name
            .get_or_insert_with(|| format!("rollback to {generation}"));
        let other = inner.other(&ctl, profile)?;
        let crate::profiles::Past {
            profile: from,
            mut back,
            base_dir,
        } = inner.past(&ctl, profile, generation)?;
        if let Some(name) = other {
            let change = crate::profiles::Change {
                edit: Edit::Restore(back),
                base_path: None,
                base_sha256: None,
                base_generation: request.base_generation,
                source: HistorySource::Rollback,
                actor,
            };
            return inner.change_other(&mut ctl, &name, change, guard).await;
        }
        let current = inner.snapshot.load_full();
        check_generation(request.base_generation, &current)?;
        let mut base_dir = base_dir.or_else(|| current.base_dir.clone());
        let switches = from.filter(|name| ctl.layers.profile() != Some(name));
        if let Some(name) = &switches {
            (back.place, back.over) = inner.place(name, &current).await?;
            base_dir = inner.env.options.config_dir.clone();
        } else if ctl.layers.file.follow.is_none() {
            back.over = inner.replaceable(&ctl)?;
        }
        let proposal = inner.propose(&ctl, &current, Edit::Restore(back)).await?;
        guard.check(&current, &proposal)?;
        let source = HistorySource::Rollback;
        let generation = inner
            .commit(&mut ctl, proposal, base_dir, policy, actor, source)
            .await?;
        if let Some(name) = &switches {
            self.current_changed(name);
        }
        Ok(generation)
    }
    /// Edits the configuration file with a patch and applies it: the
    /// patch is applied to the file's text in place, keeping its comments
    /// and layout (see [`rivulet_config::edit_source`]), the result is
    /// validated and prepared together with the temporary modifications,
    /// the file is replaced atomically, and then the new generation takes
    /// effect. Returns the new generation.
    ///
    /// Refused with [`EngineError::Unsupported`] when the engine was not
    /// started from a file ([`EngineOptions::config_file`]), and with
    /// [`EngineError::FileChanged`] when the file changed since the engine
    /// last read or wrote it, or the configuration file layer in effect is
    /// not its content (after a patch applied with [`Engine::apply`]).
    /// Validation diagnostics locate the edited text. When the
    /// change cannot be prepared or the file cannot be written, neither the
    /// file nor the running configuration changes.
    pub async fn write_config(&self, request: &WritePatch) -> Result<u64, EngineError> {
        self.write_config_guarded(request, ControlGuard::Open).await
    }
    pub(crate) async fn write_config_guarded(
        &self,
        request: &WritePatch,
        guard: ControlGuard,
    ) -> Result<u64, EngineError> {
        let edit = write_edit(request)?;
        let mut ctl = self.inner.control.lock().await;
        if let Some(name) = self.inner.other(&ctl, request.profile.as_deref())? {
            let change = crate::profiles::Change {
                edit,
                base_path: request.base_path.as_deref(),
                base_sha256: request.base_sha256.as_deref(),
                base_generation: request.base_generation,
                source: HistorySource::Write,
                actor: crate::apply::Actor::new(&request.actor, &request.account),
            };
            return self
                .inner
                .change_other(&mut ctl, &name, change, guard)
                .await;
        }
        guard.check_source(
            request.base_sha256.as_deref(),
            ctl.layers.file.text.as_deref(),
        )?;
        if let Some(expected) = &request.base_path
            && ctl.layers.path.as_deref().and_then(Path::to_str) != Some(expected.as_str())
        {
            return Err(EngineError::FileChanged(
                "the active configuration path changed".into(),
            ));
        }
        let current = self.inner.snapshot.load_full();
        let layers = ctl.layers.without(&request.replaces_overlays);
        let proposal = self.inner.propose_on(&layers, &current, edit).await?;
        check_generation(request.base_generation, &current)?;
        guard.check(&current, &proposal)?;
        let base_dir = current.base_dir.clone();
        self.inner
            .commit(
                &mut ctl,
                proposal,
                base_dir,
                request.connection_policy.map(Into::into),
                crate::apply::Actor::new(&request.actor, &request.account),
                HistorySource::Write,
            )
            .await
    }
    /// Adds a temporary modification on top of the configuration in effect
    /// and applies the result as a new generation. Its patch is validated
    /// against the configuration in effect; a `remove` must name a component
    /// that exists. The components it modifies or removes must keep
    /// existing below it: when a later change to the layers below removes
    /// one, or the overlay's result no longer validates, it is removed with
    /// an `overlay_invalidated` event.
    pub async fn add_overlay(&self, request: &NewOverlay) -> Result<OverlayAdded, EngineError> {
        self.add_overlay_guarded(request, ControlGuard::Open).await
    }
    pub(crate) async fn add_overlay_guarded(
        &self,
        request: &NewOverlay,
        guard: ControlGuard,
    ) -> Result<OverlayAdded, EngineError> {
        let mut ctl = self.inner.control.lock().await;
        let current = self.inner.snapshot.load_full();
        let proposal = self
            .inner
            .propose(
                &ctl,
                &current,
                Edit::Add {
                    replaces: &request.replaces_overlays,
                    patch: &request.patch,
                    expires_in_ms: request.expires_in_ms,
                    note: request.note.clone(),
                    actor: request.actor.clone(),
                    account: request.account.clone(),
                    connection_policy: request.connection_policy,
                },
            )
            .await?;
        check_generation(request.base_generation, &current)?;
        guard.check(&current, &proposal)?;
        let added = proposal.added.clone().expect("an addition adds an overlay");
        let base_dir = current.base_dir.clone();
        let generation = self
            .inner
            .commit(
                &mut ctl,
                proposal,
                base_dir,
                request.connection_policy.map(Into::into),
                crate::apply::Actor::new(&request.actor, &request.account),
                HistorySource::OverlayAdded,
            )
            .await?;
        Ok(OverlayAdded {
            id: added.id,
            generation,
            expires_at_ms: added.expires_at_ms,
        })
    }
    /// Removes a temporary modification and applies the remaining layers as
    /// a new generation. Overlays above it that no longer apply are removed
    /// as well and announced.
    pub async fn remove_overlay(&self, request: &RemoveOverlay) -> Result<u64, EngineError> {
        self.remove_overlay_guarded(request, ControlGuard::Open)
            .await
    }
    pub(crate) async fn remove_overlay_guarded(
        &self,
        request: &RemoveOverlay,
        guard: ControlGuard,
    ) -> Result<u64, EngineError> {
        let mut ctl = self.inner.control.lock().await;
        let current = self.inner.snapshot.load_full();
        let ids = [request.id];
        let proposal = self
            .inner
            .propose(&ctl, &current, Edit::Remove(&ids))
            .await?;
        guard.check(&current, &proposal)?;
        let base_dir = current.base_dir.clone();
        let policy = request.connection_policy.map(Into::into);
        let policy = policy.or_else(|| ctl.layers.policy_of(&ids));
        self.inner
            .commit(
                &mut ctl,
                proposal,
                base_dir,
                policy,
                crate::apply::Actor::new(&request.actor, &request.account),
                HistorySource::OverlayRemoved,
            )
            .await
    }
    /// Sends every connection direct for ten minutes while the network
    /// has a captive portal, so that a login page's resources on other
    /// hosts load: a temporary modification inserting a first rule, removed
    /// early when the portal ends. While one is in effect, it is returned.
    pub async fn captive_bypass(&self) -> Result<OverlayAdded, EngineError> {
        self.captive_bypass_guarded(ControlGuard::Open).await
    }
    pub(crate) async fn captive_bypass_guarded(
        &self,
        guard: ControlGuard,
    ) -> Result<OverlayAdded, EngineError> {
        if self.inner.env.network.direct_path().captive().is_none() {
            return Err(EngineError::InvalidRequest(
                "the network has no captive portal".into(),
            ));
        }
        if let Some(existing) = self
            .overlays()
            .into_iter()
            .find(|o| o.actor.as_deref() == Some(CAPTIVE_ACTOR))
        {
            return Ok(OverlayAdded {
                id: existing.id,
                generation: self.generation(),
                expires_at_ms: existing.expires_at_ms,
            });
        }
        let patch = serde_json::json!([{
            "op": "insert_rule",
            "section": "rules",
            "before": 0,
            "value": {"name": CAPTIVE_ACTOR, "network": ["tcp", "udp"], "to": "direct"},
        }]);
        self.add_overlay_guarded(
            &NewOverlay {
                replaces_overlays: Vec::new(),
                patch: patch.to_string(),
                expires_in_ms: Some(CAPTIVE_BYPASS.as_millis() as u64),
                note: None,
                actor: Some(CAPTIVE_ACTOR.into()),
                account: None,
                base_generation: None,
                connection_policy: None,
            },
            guard,
        )
        .await
    }
    /// Removes the captive portal's bypass, if one is in effect.
    async fn end_captive_bypass(&self) {
        for overlay in self.overlays() {
            if overlay.actor.as_deref() != Some(CAPTIVE_ACTOR) {
                continue;
            }
            // Failing, it expires on its own within ten minutes.
            let _ = self
                .remove_overlay(&RemoveOverlay {
                    id: overlay.id,
                    actor: Some(CAPTIVE_ACTOR.into()),
                    account: None,
                    connection_policy: None,
                })
                .await;
        }
    }
    /// The temporary modifications in effect, in stacking order.
    pub fn overlays(&self) -> Vec<Overlay> {
        self.inner.snapshot.load().layers.overlays.clone()
    }
    /// The configuration in effect with the layers it is made of.
    pub fn config_view(&self) -> ConfigView {
        let snapshot = self.inner.snapshot.load();
        snapshot.layers.config_view(
            snapshot.generation.0,
            &snapshot.config,
            &self.inner.env.registry,
        )
    }
    /// How many temporary modifications are in effect and when the next
    /// expires.
    pub fn overlay_summary(&self) -> OverlaySummary {
        let snapshot = self.inner.snapshot.load();
        OverlaySummary {
            count: snapshot.layers.overlays.len() as u64,
            next_expiry_ms: snapshot
                .layers
                .overlays
                .iter()
                .filter_map(|o| o.expires_at_ms)
                .min(),
        }
    }
    /// What each retained generation changed, oldest first.
    pub async fn history(&self) -> Vec<HistoryEntry> {
        let ctl = self.inner.control.lock().await;
        let entries: Vec<&Revision> = ctl.history.iter().map(|h| &h.entry).collect();
        crate::history::list(&entries)
    }
    /// The retained generations, oldest first.
    pub async fn revisions(&self) -> Vec<Revision> {
        let ctl = self.inner.control.lock().await;
        ctl.history.iter().map(|h| h.entry.clone()).collect()
    }
    /// The configuration of a retained generation with the layers it was
    /// made of.
    pub async fn revision_view(&self, generation: u64) -> Result<ConfigView, EngineError> {
        self.version_view(None, generation).await
    }
    /// [`Self::revision_view`], or a version of the configuration `profile`.
    pub(crate) async fn version_view(
        &self,
        profile: Option<&str>,
        generation: u64,
    ) -> Result<ConfigView, EngineError> {
        let ctl = self.inner.control.lock().await;
        let current = ctl.layers.profile();
        if self.inner.snapshot.load().generation.0 == generation
            && (profile.is_none() || profile == current)
        {
            return Ok(self.config_view());
        }
        let retained = ctl.history.iter().find_map(|h| {
            let was = h.as_generation(generation, profile)?;
            Some((h, was))
        });
        let version = |name: Option<&str>| match name {
            Some(name) => self.inner.versions().view(name, generation),
            None => Ok(None),
        };
        // Named, the versions of that configuration are meant.
        let view = match version(profile)? {
            Some(view) => Some(view),
            None => match retained {
                Some((retained, was)) => {
                    let mut view = crate::history::view(&retained.entry);
                    view.generation = generation;
                    if let (Some(name), Some(id)) = (&was.profile, was.version) {
                        self.inner.versions().lay_out(&mut view, name, id);
                    }
                    Some(view)
                }
                None => version(current.filter(|_| profile.is_none()))?,
            },
        };
        view.ok_or_else(|| EngineError::NotFound(format!("generation {generation}")))
    }
    /// What each version of the configuration `profile` changed, oldest
    /// first.
    pub(crate) async fn versions_of(
        &self,
        profile: &str,
    ) -> Result<Vec<HistoryEntry>, EngineError> {
        let _ctl = self.inner.control.lock().await;
        self.inner.stored()?.history(profile)
    }
    /// Re-reads every local rule set and every file components use now, as
    /// following them does (see [`EngineOptions::rule_set_poll_interval`]): changed
    /// rule sets replace the tables, and components whose files changed are
    /// rebuilt, without a new generation. Returns whether anything changed.
    /// On failure everything stays as it was.
    pub async fn reload_files(&self) -> Result<bool, EngineError> {
        let mut ctl = self.inner.control.lock().await;
        self.inner.reload_files(&mut ctl).await
    }
    /// Chooses a selector member and applies the selector's switch policy to
    /// flows on other members.
    pub async fn select(&self, group: &str, member: &str) -> Result<(), EngineError> {
        self.select_with(group, member, None).await
    }
    /// [`Engine::select`] with `policy` for the flows on other members
    /// instead of the selector's configured one.
    pub async fn select_with(
        &self,
        group: &str,
        member: &str,
        policy: Option<FlowPolicy>,
    ) -> Result<(), EngineError> {
        let bad = |e: &str| EngineError::InvalidRequest(e.into());
        let group = Tag::new(group).map_err(bad)?;
        let member = Tag::new(member).map_err(bad)?;
        let mut ctl = self.inner.control.lock().await;
        self.inner.admit_device(&mut ctl, Wants::Member(&group))?;
        let watched = self.inner.watch_agent(&ctl);
        self.inner.choose(group, Some(member), policy)?;
        self.inner.agent_changed(&mut ctl, watched);
        Ok(())
    }
    /// Changes the routing mode used by `mode` conditions for new flows.
    pub async fn set_mode(&self, mode: &str) -> Result<(), EngineError> {
        self.set_mode_as(mode, None).await
    }
    /// [`Engine::set_mode`], announcing `actor` as who changed it.
    pub async fn set_mode_as(&self, mode: &str, actor: Option<String>) -> Result<(), EngineError> {
        self.set_mode_by(mode, actor.into()).await
    }
    pub(crate) async fn set_mode_by(
        &self,
        mode: &str,
        actor: crate::apply::Actor,
    ) -> Result<(), EngineError> {
        if mode.is_empty() {
            return Err(EngineError::InvalidRequest("empty mode".into()));
        }
        let mut ctl = self.inner.control.lock().await;
        let watched = self.inner.watch_agent(&ctl);
        if self.inner.change_mode(mode, actor) {
            self.inner.agent_changed(&mut ctl, watched);
        }
        Ok(())
    }
    /// Current routing mode.
    pub fn mode(&self) -> String {
        self.inner.env.state.mode()
    }
    /// Current TCP member of an outbound group.
    pub fn selected(&self, group: &str) -> Option<String> {
        let tag = Tag::new(group).ok()?;
        let snapshot = self.inner.snapshot.load();
        match &snapshot
            .components
            .get(&ComponentId {
                kind: ComponentKind::Outbound,
                tag,
            })?
            .role
        {
            Role::Selector(s) => s.current().map(|(tag, _)| tag.to_string()),
            Role::AutoGroup(g) => g.current(false, false).map(|(tag, _)| tag.to_string()),
            _ => None,
        }
    }
    /// Stops accepting new clients for good while every admitted flow
    /// continues: each inbound stops admission and closes its listening
    /// socket, so its port refuses connections, and no inbound starts again,
    /// not even after a later reload. This is the first step of a graceful
    /// shutdown; [`Engine::flow_count`] then tells when the flows are done,
    /// and [`Engine::shutdown`] ends the rest.
    pub fn stop_accepting(&self) {
        if self.is_accepting() {
            self.release_network();
        }
        for instance in self.inner.snapshot.load().components.values() {
            if let Role::Endpoint(endpoint) = &instance.role {
                endpoint.stop_listening();
            }
        }
    }
    /// Stop admission and restore the system network, but keep the endpoint
    /// transports alive to deliver farewells over the tailnet. Finish with
    /// [`Engine::stop_accepting`] after [`Engine::leave_links`].
    pub fn release_network(&self) {
        self.inner.accepting.store(false, Ordering::SeqCst);
        self.inner.stop_capture();
        let runs: Vec<_> = self.inner.inbound_runs.lock().unwrap().drain().collect();
        for (_, run) in runs {
            run.abort();
        }
        self.inner.statuses.lock().unwrap().clear();
        for instance in self.inner.snapshot.load().components.values() {
            if let Role::Inbound(inbound) = &instance.role {
                inbound.stop_listening();
            }
        }
        #[cfg(unix)]
        if let Some(platform) = &self.inner.env.options.platform {
            platform.tun.release();
        }
    }
    /// Whether the engine still accepts new clients.
    pub fn is_accepting(&self) -> bool {
        self.inner.accepting.load(Ordering::SeqCst)
    }
    /// Stops admission, takes a last traffic sample and saves the traffic
    /// history, then cancels every flow and releases all components.
    pub fn shutdown(&self) {
        self.inner.accepting.store(false, Ordering::SeqCst);
        self.inner.stop_capture();
        let runs: Vec<_> = self.inner.inbound_runs.lock().unwrap().drain().collect();
        for (_, run) in runs {
            run.abort();
        }
        self.inner.completions.finish_pending();
        // The history gets the traffic up to now before flows are cut.
        if !self.inner.is_retired()
            && let Err(e) = self.inner.ledger.close(
                &self.inner.flows,
                layers::now_ms(),
                &self.inner.env.options.state_dir,
            )
        {
            self.inner
                .save_failed(rivulet_control::StateStore::TrafficHistory, e);
        }
        if !self.inner.is_retired()
            && let Err(e) = self.inner.insight.close(self.inner.now_ms())
        {
            self.inner
                .save_failed(rivulet_control::StateStore::Insight, e);
        }
        self.inner.save_rule_hits();
        if !self.inner.is_retired()
            && let Err(e) = self.inner.timeline.close(self.inner.now_ms())
        {
            self.inner
                .save_failed(rivulet_control::StateStore::Timeline, e);
        }
        self.inner.power.stop();
        self.inner.env.network.clear_mtu_routes();
        self.inner.env.root.cancel();
        let _ = self.inner.env.network.open_port(None, || false);
        self.inner.env.live_dns.clear();
    }
    /// Receives every system wake from now on: after a sleep reported by
    /// the system's notification ([`EngineOptions::sleep_notifications`])
    /// or noticed from the clocks. Also published as `system_resumed`.
    pub fn resumes(
        &self,
    ) -> tokio::sync::broadcast::Receiver<rivulet_control::types::SystemResume> {
        self.inner.power.subscribe()
    }
    /// Receives every network change from now on (another default
    /// interface or address, or a wake from sleep), after the engine
    /// flushed the DNS cache and told its outbounds and endpoints to stop
    /// reusing connections. For components that keep connections of their
    /// own outside [`rivulet_core::component::Dialer::network_changed`].
    pub fn network_changes(
        &self,
    ) -> tokio::sync::broadcast::Receiver<crate::network::NetworkChange> {
        self.inner.env.network.announced.subscribe()
    }
    /// The platform's network changed ([`EngineOptions::platform`]): its
    /// name servers are used from now on, and a change of the default
    /// interface, gateway or addresses is handled like one the route
    /// monitor sees ([`Engine::network_changes`]). Ignored without a
    /// platform.
    pub fn platform_network_changed(&self, network: crate::platform::PlatformNetwork) {
        let Some(platform) = &self.inner.env.options.platform else {
            return;
        };
        self.inner
            .env
            .dns_cache
            .update_network(|| platform.dns.set(&network));
        *platform.prefixes.write().unwrap() = network.prefixes.clone();
        let previous = std::mem::replace(
            &mut *platform
                .current
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            network.clone(),
        );
        self.inner.updates.conditions_changed(&self.inner);
        if let Some(captive) = network.captive_portal {
            self.inner.platform_captive(captive, network.portal_url);
        }
        // Another network behind the same routes, which alone show no change.
        let another = previous.routes == network.routes
            && (previous.kind, &previous.wifi_name, previous.connection)
                != (network.kind, &network.wifi_name, network.connection);
        self.inner.env.network.report(network.routes);
        if another {
            self.inner.env.network.egress.note_network_change();
            self.inner
                .refresh_connections(crate::network::NetworkChange::Interface);
        } else if previous.dns_servers != network.dns_servers && self.inner.networks.awaits_dns() {
            self.inner
                .identify_network(Some(crate::network::NetworkChange::Address));
        }
    }
    /// The platform opened its TUN interface anew with other routes and the
    /// same addresses and MTU (Android, on another network): `fd` takes the
    /// place of the descriptor before it, and connections stay.
    #[cfg(unix)]
    pub fn platform_tun_replaced(&self, fd: std::os::fd::OwnedFd) -> Result<(), String> {
        let platform = self.inner.env.options.platform.as_ref();
        platform
            .ok_or("no platform runs this engine")?
            .tun
            .replace(fd)?;
        crate::capture::tun_resources(&self.snapshot()).try_for_each(|tun| tun.follow_platform())
    }
    /// The platform is about to sleep (Android's Doze): saves the state
    /// that is not saved on every change, like a system sleep notification
    /// ([`EngineOptions::sleep_notifications`]).
    /// Paired devices are told; the receiver hears when they were, for
    /// which a second is enough.
    pub fn platform_will_sleep(&self) -> std::sync::mpsc::Receiver<()> {
        self.inner.power.will_sleep(&self.inner)
    }
    /// The platform says memory is short (Android's `onTrimMemory`): the
    /// buffer pool gives back every idle block, its floor of 1 MiB
    /// included, as when the system's own notification says so.
    pub fn memory_pressure(&self) {
        self.inner
            .memory_pressure(rivulet_control::types::MemoryPressureSource::Platform);
    }
    /// The platform woke from sleep: connections kept across it are
    /// replaced and `system_resumed` is published ([`Engine::resumes`]).
    pub fn platform_did_wake(&self) {
        self.inner.power.woke(&self.inner);
    }
    /// Reports a network change the embedder noticed itself (for example
    /// an app that gets the system's path updates): handled like one the
    /// engine's own monitor sees ([`Engine::network_changes`]).
    pub fn report_network_change(&self) {
        self.inner.env.network.egress.note_network_change();
        self.inner
            .refresh_connections(crate::network::NetworkChange::Interface);
        self.inner
            .publish(Event::RoutesChanged(rivulet_control::RoutesChange {
                change: rivulet_control::RoutesChangeKind::Reported,
                previous: None,
                current: None,
                previous_addresses: Vec::new(),
                addresses: Vec::new(),
                previous_global_ipv6: false,
                global_ipv6: false,
                closed: 0,
            }));
    }
    /// Adds an entry to the log, such as the daemon's own lifecycle
    /// messages, and sends it to `log` subscribers. The message must not
    /// contain credentials.
    pub fn log(&self, level: LogLevel, message: impl Into<String>) {
        self.inner.log(level, || message.into());
    }
    /// Publishes a `control_problem` event and keeps it in the log.
    pub fn control_problem(&self, problem: rivulet_control::ControlProblem) {
        self.inner.publish(Event::ControlProblem(problem));
    }
    /// Publishes a step in the kernel's own life (a `lifecycle` event) and
    /// keeps it in the log.
    pub fn lifecycle(&self, step: rivulet_control::Lifecycle) {
        self.inner.publish(Event::Lifecycle(step));
    }
    /// Whether entries of `level` are kept ([`EngineOptions::log_level`],
    /// or the level [`Engine::set_log_level`] set).
    pub fn log_enabled(&self, level: LogLevel) -> bool {
        self.inner.logs.enabled(level)
    }
    /// Changes the least severe level kept in the log until the next change
    /// or restart; `None` returns to [`EngineOptions::log_level`].
    pub fn set_log_level(&self, level: Option<LogLevel>) -> LogLevelChange {
        let level = level.unwrap_or(self.inner.env.options.log_level);
        let previous = self.inner.logs.set_level(level);
        if previous != level {
            self.lifecycle(rivulet_control::Lifecycle::LogLevelChanged {
                from: previous,
                to: level,
            });
        }
        LogLevelChange {
            level,
            previous,
            default: self.inner.env.options.log_level,
        }
    }
    /// The most recent log entries matching `query`, oldest first.
    pub fn logs(&self, query: &LogQuery) -> LogList {
        self.inner.logs.read(query)
    }
    /// Traffic points of one resolution, oldest first.
    pub fn traffic_history(&self, query: &TrafficQuery) -> TrafficHistory {
        self.inner.ledger.history(query)
    }
}

/// The layer change `config.apply` makes with `input`.
pub(crate) fn edit_for(input: &ConfigInput) -> Edit<'_> {
    match input {
        ConfigInput::Config(text) => Edit::File { text },
        ConfigInput::Patch(text) => Edit::FilePatch(text),
    }
}

/// The change `config.write` makes to the file.
pub(crate) fn write_edit(request: &WritePatch) -> Result<Edit<'_>, EngineError> {
    match (&request.patch, &request.config) {
        (Some(patch), None) => Ok(Edit::Write(patch)),
        (None, Some(text)) => Ok(Edit::WriteText(text)),
        _ => Err(EngineError::InvalidRequest(
            "config.write takes either a patch or a complete configuration".into(),
        )),
    }
}

/// How the configuration a daemon starts with relates to the last retained
/// generation.
#[derive(Debug)]
enum StartupChange {
    /// Nothing is retained.
    First,
    /// The same generation (`crate::history::same`): the start continues it
    /// and records nothing.
    Same(Generation),
    /// Something differs; the plan is the change from that generation, and
    /// the layers are known changes it cannot show (device settings saved
    /// after it by a daemon that did not record them).
    Changed(
        rivulet_config::Plan,
        Vec<rivulet_control::types::HistoryLayer>,
    ),
}

fn startup_change(
    last: Option<&mut crate::state::Retained>,
    snapshot: &Snapshot,
    layers: &Layers,
    device_generation: u64,
    registry: &Registry,
) -> StartupChange {
    let Some(retained) = last else {
        return StartupChange::First;
    };
    let last = &retained.entry;
    let candidate = crate::apply::history_entry(
        snapshot,
        layers,
        unchanged(snapshot),
        crate::apply::Origin {
            actor: None,
            account: None,
            source: HistorySource::StartupChanged,
            invalidated: vec![],
        },
    );
    // A device settings file newer than the last generation was saved by a
    // daemon that gave `device.set` a generation without recording it.
    let unrecorded_device = device_generation > last.snapshot.generation;
    if !unrecorded_device && crate::history::same(retained, &candidate) {
        // A restart deserialized a second copy of the same document.
        let generation = Generation(last.snapshot.generation);
        retained.entry.snapshot.config = candidate.entry.snapshot.config;
        retained.entry.file_config = candidate.entry.file_config;
        return StartupChange::Same(generation);
    }
    // The previous configuration is read with its own device settings when
    // they were recorded. One this version no longer accepts shows no
    // itemized change; the history names the configuration as changed.
    let previous_device = retained
        .device
        .as_ref()
        .unwrap_or(snapshot.config.device())
        .to_string();
    let plan = match parse_config_with_device(
        &last.snapshot.config.to_string(),
        &previous_device,
        registry,
    ) {
        Ok(previous) => rivulet_config::diff(&previous, &snapshot.config),
        Err(_) => unchanged(snapshot),
    };
    let known = if unrecorded_device {
        vec![rivulet_control::types::HistoryLayer::Device]
    } else {
        vec![]
    };
    StartupChange::Changed(plan, known)
}

/// The plan of `snapshot` against itself: every component, none changed.
fn unchanged(snapshot: &Snapshot) -> rivulet_config::Plan {
    rivulet_config::diff(&snapshot.config, &snapshot.config)
}

/// Refuses a change based on a generation other than the current one.
pub(crate) fn check_generation(base: Option<u64>, current: &Snapshot) -> Result<(), EngineError> {
    match base {
        Some(base) if base != current.generation.0 => Err(EngineError::Conflict {
            current: current.generation.0,
        }),
        _ => Ok(()),
    }
}

/// The rule-set base directory for a change: `requested` (absolute, full
/// configurations only) or the current generation's.
pub(crate) fn base_for(
    current: &Snapshot,
    input: &ConfigInput,
    requested: Option<&Path>,
) -> Result<Option<PathBuf>, EngineError> {
    match (requested, input) {
        (None, _) => Ok(current.base_dir.clone()),
        (Some(_), ConfigInput::Patch(_)) => Err(EngineError::InvalidRequest(
            "base_dir applies to a full configuration; a patch keeps the current one".into(),
        )),
        (Some(dir), ConfigInput::Config(_)) if dir.is_absolute() => Ok(Some(dir.to_path_buf())),
        (Some(dir), ConfigInput::Config(_)) => Err(EngineError::InvalidRequest(format!(
            "base_dir must be absolute, got '{}'",
            dir.display()
        ))),
    }
}

impl Inner {
    /// Unix milliseconds by [`EngineOptions::clock`].
    pub(crate) fn now_ms(&self) -> u64 {
        match &self.clock {
            Some(clock) => (clock.0)(),
            None => layers::now_ms(),
        }
    }

    /// Whether [`EngineOptions::clock`] is set.
    pub(crate) fn clock_held(&self) -> bool {
        self.clock.is_some()
    }

    /// The timeline's events of `network` in `since..until` other than
    /// inferences: the possible causes of an inference.
    pub(crate) fn cause_events(
        &self,
        since_ms: u64,
        until_ms: u64,
        network: &str,
    ) -> Vec<rivulet_control::types::InsightCauseEvent> {
        let (lines, _) = self.timeline.read(since_ms, until_ms);
        let on = |id: Option<&str>| id == Some(network);
        lines
            .into_iter()
            .filter_map(|line| match line {
                crate::timeline::Line::Event(entry) => Some(entry),
                crate::timeline::Line::Flow { .. } | crate::timeline::Line::Session { .. } => None,
            })
            .filter(|entry| match &entry.event {
                Event::InsightFindingStarted(_) | Event::InsightFindingEnded(_) => false,
                Event::NetworkChanged(change) => {
                    on(change.previous.as_deref())
                        || on(change.network.as_ref().map(|n| n.id.as_str()))
                }
                _ => on(entry.network_id.as_deref()),
            })
            .map(|entry| rivulet_control::types::InsightCauseEvent {
                at_ms: entry.at_ms,
                kind: entry.event.kind(),
            })
            .collect()
    }

    pub(crate) fn publish_download(&self, event: Event, cached: bool) {
        let reason = match &event {
            Event::SubscriptionFailed(f) | Event::RuleSetFailed(f) => &f.details,
            Event::ManagedFailed(f) => &f.details,
            _ => unreachable!(),
        };
        if cached && reason.as_ref().is_some_and(crate::download::is_refusal) {
            // Clients still refresh the displayed status. The existing content
            // works, so this needs neither a warning nor an attention item.
            self.log(LogLevel::Info, || crate::logs::describe(&event));
            self.events
                .publish(self.snapshot.load().generation.0, event);
        } else {
            self.publish(event);
        }
    }

    /// Opening and closing a flow can build a full copy of its details.
    /// Only subscribers and debug logs consume these events. Still advance
    /// both time-based checks, just as publishing an unfollowed event does.
    pub(crate) fn publish_flow(&self, kind: EventKind, build: impl FnOnce() -> Event) {
        if self.logs.enabled(LogLevel::Debug) || self.events.wants(kind) {
            self.publish(build());
        } else {
            self.attention_tick();
            self.conclusions_tick();
        }
    }

    pub(crate) fn flow_opened(&self, entry: &crate::flows::FlowEntry) {
        self.publish_flow(EventKind::FlowOpened, || {
            Event::FlowOpened(Box::new(entry.to_wire()))
        });
    }

    /// Publishes `event` stamped with the generation in effect, and logs it.
    pub fn publish(&self, mut event: Event) {
        let snapshot = self.snapshot.load();
        let generation = snapshot.generation.0;
        if crate::tun::reroutes(&event) {
            snapshot.forget_refused();
        }
        drop(snapshot);
        let line = crate::logs::line(&event, |level| self.logs.enabled(level));
        self.record_diagnose_event(generation, &event);
        self.problems_event(&event);
        // The attention table follows the event once it is out, so that
        // what it announces comes after what caused it.
        let followed = crate::attention::follows(&event).then(|| event.clone());
        let conclusion = crate::conclusions::follows(&event).then(|| event.clone());
        self.link.heard(&event);
        if crate::timeline::kept(&event) {
            let network = self.networks.current().0;
            self.timeline.event(
                self.now_ms(),
                network.as_ref().map(|n| n.id.as_str()),
                &event,
            );
        }
        crate::sites::name_event(&mut event, &|site| self.site_name(site));
        self.events.publish(generation, event);
        if let Some((level, message, event)) = line {
            self.keep_line(level, message, Some(event));
        }
        match followed {
            Some(event) => self.attention_event(&event),
            None => self.attention_tick(),
        }
        // The conclusions follow last: what the attention table announced
        // for this event is in.
        match conclusion {
            Some(event) => self.conclusions_event(&event),
            None => self.conclusions_tick(),
        }
    }
    /// Keeps a log entry that logs no event and sends it to `log`
    /// subscribers. `message` is only called when `level` is kept.
    pub fn log(&self, level: LogLevel, message: impl FnOnce() -> String) {
        if !self.logs.enabled(level) {
            return;
        }
        self.keep_line(level, message(), None);
    }
    /// Keeps a log entry, with the event it logs, and sends it to `log`
    /// subscribers.
    /// Logs a change a request made that no event tells of.
    pub(crate) fn log_request(&self, message: &str) {
        let by = rivulet_control::Requester::current()
            .actor
            .map_or_else(String::new, |actor| format!(" by {actor}"));
        if self.logs.enabled(LogLevel::Info) {
            self.keep_line(LogLevel::Info, format!("{message}{by}"), None);
        }
    }

    fn keep_line(&self, level: LogLevel, message: String, event: Option<Event>) {
        if let Some(entry) = self.logs.push(level, layers::now_ms(), message, event) {
            let generation = self.snapshot.load().generation.0;
            let mut event = Event::Log(entry);
            crate::sites::name_event(&mut event, &|site| self.site_name(site));
            self.events.publish(generation, event);
        }
    }
    pub(crate) fn socket_failed(&self, role: &'static str) {
        self.publish(Event::SocketFailed(
            rivulet_core::reason::Reason::socket_defunct(role.into()),
        ));
    }

    /// Publishes that `store` could not be written.
    pub(crate) fn save_failed(&self, store: rivulet_control::StateStore, error: impl ToString) {
        self.publish(Event::StateProblem(
            rivulet_control::StateProblem::save_failed(store, error),
        ));
    }
    /// Reports a component's failure while `context` (such as the
    /// destination it was connecting to). The event carries the error's
    /// message; the log only its category, since protocol errors can quote
    /// credentials.
    pub fn component_error(&self, tag: &Tag, context: Option<String>, error: &FlowError) {
        let message = match &context {
            Some(context) => format!("{context}: {error}"),
            None => error.to_string(),
        };
        let kind = crate::logs::error_category(error);
        let generation = self.snapshot.load().generation.0;
        let error = ComponentError {
            tag: tag.to_string(),
            message,
            category: kind.clone(),
            details: Some(
                error
                    .reason()
                    .cloned()
                    .unwrap_or_else(|| crate::control::outbound_failure(error.kind)),
            ),
            target: context,
        };
        let logged = self.logs.enabled(LogLevel::Error).then(|| {
            crate::logs::component_error_line(
                &error.tag,
                error.target.clone(),
                &kind,
                error.details.clone(),
            )
        });
        let event = Event::ComponentError(error);
        self.record_diagnose_event(generation, &event);
        self.events.publish(generation, event);
        if let Some((line, logged)) = logged {
            self.keep_line(LogLevel::Error, line, Some(logged));
        }
    }
    /// Saves the traffic history, reporting a failure as a warning.
    pub fn save_traffic(&self) {
        if self.is_retired() {
            return;
        }
        if let Err(e) = self.ledger.save(&self.env.options.state_dir) {
            self.save_failed(rivulet_control::StateStore::TrafficHistory, e);
        }
    }
    /// Saves how often the rules matched, if they did since the last time.
    pub fn save_rule_hits(&self) {
        if let Err(e) = self.env.rule_hits.save(layers::now_ms()) {
            self.save_failed(rivulet_control::StateStore::RuleHits, e);
        }
    }
    /// Takes one traffic sample; sends it as a `traffic` event if anyone
    /// subscribes, and saves the history when a minute ended. Says whether
    /// the sampler may rest: nothing moved and nobody subscribes.
    fn sample(&self, now_ms: u64, elapsed_ms: u64) -> crate::telemetry::Next {
        // Per-flow data only for `traffic`; `traffic_total` needs the point.
        let flows = self.events.wants(EventKind::Traffic);
        let total = self.events.wants(EventKind::TrafficTotal);
        let wanted = flows || total;
        let sample = self.ledger.sample(&self.flows, now_ms, elapsed_ms, flows);
        self.pool_keeper.tick();
        if sample.minute_ended {
            self.save_traffic();
        }
        self.judge();
        let rest = !wanted
            && self
                .ledger
                .may_rest(&self.flows, &sample, || self.judging());
        if total {
            self.publish(Event::TrafficTotal(sample.point.clone()));
        }
        if flows {
            self.publish(Event::Traffic(TrafficSample {
                point: sample.point,
                flows: sample.flows,
            }));
        }
        if rest {
            crate::telemetry::Next::Rest
        } else {
            crate::telemetry::Next::Continue
        }
    }
    /// Records the sampling instants a resting sampler skipped.
    fn fill_samples(&self, ticks: u64) {
        if self.ledger.fill(ticks) {
            self.save_traffic();
        }
    }
    /// Whether the engine handed over to a new process.
    pub fn is_retired(&self) -> bool {
        self.retired.load(Ordering::SeqCst)
    }
    /// Marks the engine as handed over (or not any more, after a failed
    /// handover).
    pub fn retire(&self, on: bool) {
        self.retired.store(on, Ordering::SeqCst);
        self.env.capture.recheck.notify_one();
        // Background schedules look at the flag when they wake.
        self.overlays_changed.notify_one();
        self.remotes_changed.notify_one();
        self.updates.conditions_changed(self);
        self.networks.names.retire(on);
        self.link.retire(on);
    }
    pub fn persist_state(&self) {
        if self.is_retired() {
            return;
        }
        if self.env.can_save(crate::state::STATE_FILE)
            && let Err(e) = self.env.state.persist()
        {
            self.save_failed(rivulet_control::StateStore::RuntimeState, e);
        }
    }
    /// Brings the picks in line with the members of `snapshot`: one whose
    /// member is missing gives way to the group's default, and takes effect
    /// again when the member is back. Announces each change.
    pub fn reconcile_selectors(&self, snapshot: &Snapshot) {
        let selector = |group: &Tag| match snapshot.routable(group).map(|i| &i.role) {
            Some(Role::Selector(s)) => Some(s),
            _ => None,
        };
        let before = self.env.state.selection_facts();
        let changed = self
            .env
            .state
            .retain(|group, member| Some(selector(group)?.has_member(member)));
        if self.env.state.selection_facts() != before {
            self.persist_state();
        }
        for (group, member) in changed.reset {
            // Its place may already be taken by a pick that came back.
            if let Some((current, _)) = selector(&group).and_then(|s| s.current())
                && !changed
                    .restored
                    .iter()
                    .any(|(restored, _)| *restored == group)
            {
                self.publish(Event::SelectorChanged(Selection {
                    group: group.to_string(),
                    member: current.to_string(),
                    connection_policy: None,
                    replaced: Some(member.to_string()),
                }));
            }
        }
        for (group, member) in changed.restored {
            let selector = selector(&group).expect("retained group");
            self.switched(snapshot, selector, &member, None);
        }
    }
    /// Announces the member a selector uses from now on, and applies the
    /// policy to the flows that go through another.
    fn switched(
        &self,
        snapshot: &Snapshot,
        selector: &crate::selector::Selector,
        member: &Tag,
        policy: Option<FlowPolicy>,
    ) {
        let group = &selector.tag;
        self.publish(Event::SelectorChanged(Selection {
            group: group.to_string(),
            member: member.to_string(),
            connection_policy: None,
            replaced: None,
        }));
        snapshot.reset_routed_dns();
        let udp = selector.udp_member(selector.current().as_ref());
        self.enforce(
            policy.unwrap_or(selector.policy),
            FlowEndReason::SelectorChanged,
            |f| {
                let effective = if f.network == rivulet_control::types::Network::Udp {
                    udp.as_ref().map(|(tag, _)| tag).unwrap_or(member)
                } else {
                    member
                };
                f.uses_other_member(group, effective)
            },
        );
    }
    /// Sets the routing mode; whether it was another. The caller holds the
    /// change lock.
    pub(crate) fn change_mode(&self, mode: &str, actor: crate::apply::Actor) -> bool {
        let previous = self.env.state.mode();
        if previous == mode {
            return false;
        }
        self.env.state.set_mode(mode.into());
        let snapshot = self.snapshot.load();
        snapshot.dns.reset_confirmations();
        snapshot.reset_routed_dns();
        self.persist_state();
        self.publish(Event::ModeChanged(rivulet_control::ModeChange {
            mode: mode.into(),
            previous,
            actor: actor.name,
            account: actor.account,
        }));
        true
    }
    /// Chooses a selector's member, or leaves it to its default again. The
    /// caller holds the change lock.
    pub(crate) fn choose(
        &self,
        group: Tag,
        member: Option<Tag>,
        policy: Option<FlowPolicy>,
    ) -> Result<(), EngineError> {
        let snapshot = self.snapshot.load_full();
        let selector = match snapshot.routable(&group).map(|i| &i.role) {
            Some(Role::Selector(selector)) => selector,
            Some(Role::AutoGroup(_)) => {
                return Err(EngineError::InvalidRequest(format!(
                    "automatic group '{group}' does not accept manual selection"
                )));
            }
            _ => return Err(EngineError::NotFound(format!("selector '{group}'"))),
        };
        if let Some(member) = &member
            && !selector.has_member(member)
        {
            return Err(EngineError::NotFound(format!(
                "member '{member}' of selector '{group}'"
            )));
        }
        let previous = selector.current().map(|(tag, _)| tag);
        match &member {
            Some(member) => self.env.state.select(group.clone(), member.clone()),
            None => self.env.state.unselect(&group),
        }
        self.persist_state();
        let Some(member) = member.or_else(|| selector.current().map(|(tag, _)| tag)) else {
            return Ok(());
        };
        if previous.as_ref() == Some(&member) {
            self.publish(Event::SelectorChanged(Selection {
                group: group.to_string(),
                member: member.to_string(),
                connection_policy: None,
                replaced: None,
            }));
        } else {
            self.switched(&snapshot, selector, &member, policy);
        }
        Ok(())
    }
    /// Applies `policy` to the flows matching `which`, reporting `reason` for
    /// those it ends.
    pub fn enforce(
        &self,
        policy: FlowPolicy,
        reason: FlowEndReason,
        which: impl FnMut(&crate::flows::FlowEntry) -> bool,
    ) {
        match policy {
            FlowPolicy::Keep => {}
            FlowPolicy::Interrupt => {
                self.flows.cancel(reason, which);
            }
            FlowPolicy::Drain => {
                let flows: Vec<_> = self
                    .flows
                    .select(which)
                    .iter()
                    .map(Arc::downgrade)
                    .collect();
                let deadline = self.env.options.drain_timeout;
                tokio::spawn(async move {
                    tokio::time::sleep(deadline).await;
                    for flow in flows.iter().filter_map(Weak::upgrade) {
                        flow.close(reason);
                    }
                });
            }
        }
    }
    /// Starts admission for an inbound or endpoint instance not yet running.
    pub fn start_inbound(&self, instance: &Arc<Instance>) {
        let Some(inbound) = instance.inbound() else {
            return;
        };
        let mut runs = self.inbound_runs.lock().unwrap();
        if self.inbounds_held.load(Ordering::SeqCst)
            || !self.accepting.load(Ordering::SeqCst)
            || runs.contains_key(&instance.id)
        {
            return;
        }
        let sink = Arc::new(InboundSink::new(
            self.weak.clone(),
            Arc::downgrade(instance),
        ));
        let weak = self.weak.clone();
        let (id, tag) = (instance.id, instance.component.tag.clone());
        // An endpoint that reports its state publishes it while it runs.
        let forward = match &instance.role {
            Role::Endpoint(endpoint) if instance.protocol == crate::control::TAILSCALE => endpoint
                .status_changes()
                .map(|changes| (endpoint.clone(), changes)),
            _ => None,
        };
        let shared = match &instance.role {
            Role::Endpoint(endpoint) => endpoint.files().map(|files| files.events()),
            _ => None,
        };
        self.statuses.lock().unwrap().insert(id, "running".into());
        let status_weak = self.weak.clone();
        let status_tag = tag.clone();
        runs.insert(
            id,
            tokio::spawn(async move {
                let run = inbound.run(sink);
                let files = forward_files(status_weak.clone(), status_tag.clone(), shared);
                let result = match forward {
                    Some((endpoint, changes)) => tokio::select! {
                        result = run => result,
                        () = forward_status(status_weak, status_tag, endpoint, changes) => Ok(()),
                        () = files => Ok(()),
                    },
                    None => tokio::select! {
                        result = run => result,
                        () = files => Ok(()),
                    },
                };
                let Some(inner) = weak.upgrade() else { return };
                let status = match &result {
                    Ok(()) => "stopped".to_string(),
                    Err(e) => format!("failed: {e}"),
                };
                inner.statuses.lock().unwrap().insert(id, status);
                if let Err(e) = result {
                    inner.component_error(&tag, None, &e);
                }
            }),
        );
    }
    /// Stops admission by dropping the inbound's `run` future. Its lifetime
    /// token is cancelled later, when the instance itself is released.
    pub fn stop_inbound(&self, id: u64) {
        if let Some(run) = self.inbound_runs.lock().unwrap().remove(&id) {
            run.abort();
        }
        self.statuses.lock().unwrap().remove(&id);
    }
    pub fn status(&self, instance: &Instance) -> String {
        if instance.is_draining() {
            return "draining".into();
        }
        match instance.role {
            Role::Inbound(_) | Role::Endpoint(_) => self
                .statuses
                .lock()
                .unwrap()
                .get(&instance.id)
                .cloned()
                .unwrap_or_else(|| "stopped".into()),
            Role::Unavailable(_) => "unavailable".into(),
            _ => ACTIVE.into(),
        }
    }
    /// The layers after `edit` and the configuration in effect with them,
    /// validated against the factories. Nothing changes.
    pub async fn propose(
        &self,
        ctl: &ControlState,
        current: &Snapshot,
        edit: Edit<'_>,
    ) -> Result<Proposal, EngineError> {
        self.propose_on(&ctl.layers, current, edit).await
    }
    /// [`Self::propose`] on other layers than the ones in effect.
    pub async fn propose_on(
        &self,
        layers: &Layers,
        current: &Snapshot,
        edit: Edit<'_>,
    ) -> Result<Proposal, EngineError> {
        layers::propose(
            layers,
            &current.config,
            edit,
            &self.env.registry,
            (&self.env.options.state_dir, &self.env.options.cache_dir),
        )
        .await
    }
    /// Saves the overlays, reporting a failure as a warning.
    pub fn persist_overlays(&self, layers: &Layers) {
        if self.is_retired() {
            return;
        }
        if self.env.can_save(layers::OVERLAYS_FILE)
            && let Err(e) = layers::store(&self.env.options.state_dir, layers)
        {
            self.save_failed(rivulet_control::StateStore::Overlays, e);
        }
    }
    /// Announces each overlay that stopped applying.
    pub fn announce_invalidated(&self, invalidated: Vec<rivulet_control::OverlayInvalidation>) {
        for invalidation in invalidated {
            self.publish(Event::OverlayInvalidated(invalidation));
        }
    }
}

/// Publishes a Tailscale endpoint's state each time it changes, at most once
/// a second (changes in between merge into the next event): the first event
/// whole, later ones with the peers that changed since the last. Never
/// returns while the engine exists.
async fn forward_status(
    weak: Weak<Inner>,
    tag: rivulet_core::tag::Tag,
    endpoint: Arc<dyn rivulet_core::component::Endpoint>,
    mut changes: rivulet_core::component::StatusChanges,
) {
    let mut last: Option<rivulet_control::types::TailscaleStatus> = None;
    while std::future::poll_fn(|cx| changes.as_mut().poll_next(cx))
        .await
        .is_some()
    {
        let Some(inner) = weak.upgrade() else { return };
        if let Some(status) =
            crate::control::tailscale_status(&inner.env, tag.as_str(), endpoint.as_ref())
        {
            if let Some(update) =
                rivulet_control::types::TailscaleStatusUpdate::between(last.as_ref(), &status)
            {
                inner.publish(Event::TailscaleStatus(update));
            }
            inner.link.tailnet(last.as_ref(), &status);
            last = Some(status);
        }
        drop(inner);
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    std::future::pending::<()>().await;
}

/// Publishes an endpoint's file sharing events while it runs. Never
/// returns while the engine exists.
async fn forward_files(
    weak: Weak<Inner>,
    tag: rivulet_core::tag::Tag,
    events: Option<rivulet_core::share::ShareEvents>,
) {
    if let Some(mut events) = events {
        while let Some(event) = std::future::poll_fn(|cx| events.as_mut().poll_next(cx)).await {
            let Some(inner) = weak.upgrade() else { return };
            inner.publish(crate::control::share_event(tag.as_str(), event));
        }
    }
    std::future::pending::<()>().await;
}

/// Saves the insight aggregates whenever intervals change, and with them
/// how often the rules matched, until the engine stops.
async fn write_insight(weak: Weak<Inner>) {
    let Some((stop, insight)) = weak
        .upgrade()
        .map(|i| (i.env.root.clone(), i.insight.clone()))
    else {
        return;
    };
    loop {
        tokio::select! {
            () = stop.cancelled() => return,
            () = insight.wanted() => {}
        }
        let Some(inner) = weak.upgrade() else {
            return;
        };
        // Save what was counted, then see what is usual by now; both read
        // and write files.
        let work = inner.clone();
        drop(inner);
        let saved = tokio::task::spawn_blocking(move || {
            let saved = work.insight.flush(work.now_ms());
            work.save_rule_hits();
            work.insight
                .refresh_usual(work.networks.names.cellular().as_deref());
            saved
        })
        .await;
        let Some(inner) = weak.upgrade() else {
            return;
        };
        if let Ok(saved) = saved {
            if let Err(e) = saved {
                inner.save_failed(rivulet_control::StateStore::Insight, e);
            }
            for problem in inner.insight.take_problems() {
                inner.publish(Event::StateProblem(problem));
            }
        }
    }
}

/// Tells of what the judgements changed and keeps the record of problems up
/// with what holds, until the engine stops. One after the other, so that
/// nothing ends before it was told to start.
async fn write_problems(weak: Weak<Inner>) {
    let Some((stop, insight)) = weak
        .upgrade()
        .map(|i| (i.env.root.clone(), i.insight.clone()))
    else {
        return;
    };
    loop {
        tokio::select! {
            () = stop.cancelled() => return,
            () = insight.unsettled() => {}
        }
        let Some(inner) = weak.upgrade() else {
            return;
        };
        let _ = tokio::task::spawn_blocking(move || {
            if inner.insight.usual_is_stale() {
                let cellular = inner.networks.names.cellular();
                inner.insight.refresh_usual(cellular.as_deref());
            }
            inner.tell_judged();
            inner.settle_problems();
        })
        .await;
    }
}

/// Saves the timeline whenever a batch is handed over, until the engine
/// stops.
async fn write_timeline(weak: Weak<Inner>) {
    let Some((stop, timeline)) = weak
        .upgrade()
        .map(|i| (i.env.root.clone(), i.timeline.clone()))
    else {
        return;
    };
    loop {
        tokio::select! {
            () = stop.cancelled() => return,
            () = timeline.wanted() => {}
        }
        let writer = timeline.clone();
        let now = weak.upgrade().map_or_else(layers::now_ms, |i| i.now_ms());
        let result = tokio::task::spawn_blocking(move || writer.flush(now)).await;
        if let Ok(Err(e)) = result
            && let Some(inner) = weak.upgrade()
        {
            inner.save_failed(rivulet_control::StateStore::Timeline, e);
        }
    }
}

/// Samples traffic every `period` while the engine exists, resting while
/// nothing moves and nobody subscribes to `traffic` events. A rest with
/// idle buffers above the pool's floor wakes once, after
/// [`crate::memory::QUIET`], to give them back.
async fn sample(weak: Weak<Inner>, period: Duration) {
    let Some((stop, pulse, events, keeper)) = weak.upgrade().map(|i| {
        (
            i.env.root.clone(),
            i.ledger.pulse.clone(),
            i.events.clone(),
            i.pool_keeper.clone(),
        )
    }) else {
        return;
    };
    let sampler = crate::telemetry::every(
        period,
        layers::now_ms,
        |now_ms, elapsed_ms| match weak.upgrade() {
            Some(inner) => {
                inner.power.check_clock_gap(&inner);
                if inner.env.options.platform.is_some() {
                    inner.updates.schedule(&inner, now_ms);
                }
                inner.sample(now_ms, elapsed_ms)
            }
            None => crate::telemetry::Next::Stop,
        },
        |ticks| {
            if let Some(inner) = weak.upgrade() {
                inner.fill_samples(ticks);
            }
        },
        || {
            let (pulse, events, keeper) = (pulse.clone(), events.clone(), keeper.clone());
            async move {
                tokio::select! {
                    () = pulse.woken() => {}
                    () = crate::telemetry::traffic_requested(&events) => {}
                    () = keeper.rest() => {}
                }
            }
        },
    );
    tokio::select! {
        () = stop.cancelled() => {}
        () = sampler => {}
    }
}
