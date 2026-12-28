//! Events for things that went wrong or worked differently than asked, by
//! area: the state directory, the configuration, downloaded resources,
//! routing, the system and the control interface. Each carries its objects,
//! errors and numbers as fields, for clients to word; the log line beside
//! it keeps an English sentence.
use crate::events::RuleSetErrorKind;
use rivulet_core::reason::Reason;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A file in the state directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StateStore {
    /// Selector choices and other runtime state.
    RuntimeState,
    /// The configuration history.
    ConfigHistory,
    /// Temporary modifications.
    Overlays,
    /// The traffic of the last 48 hours.
    TrafficHistory,
    /// How often each rule matched.
    RuleHits,
    /// The insight aggregates.
    Insight,
    /// The timeline of the last hour.
    Timeline,
    /// Conclusions about networks.
    NetworkConclusions,
    /// The key that network identifiers derive from.
    NetworkKey,
    /// The names given to networks and the Wi-Fi names reported for them.
    NetworkNames,
    /// Latency results.
    LatencyResults,
    /// The FakeIP mapping.
    FakeipMapping,
    /// When a node subscription is retried.
    SubscriptionRetry,
    /// When a remote rule set is retried.
    RuleSetRetry,
    /// When the service catalog is retried.
    ServiceCatalogRetry,
    /// The managed configuration's status.
    ManagedStatus,
    /// The problems that hold, for notifications.
    Attention,
}

/// What went wrong with a state file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StateProblemKind {
    /// It could not be read or decoded; its content is ignored.
    Unreadable,
    /// It is in a format version this build does not read; its content is
    /// ignored.
    UnsupportedVersion,
    /// It could not be written.
    SaveFailed,
}

/// A file in the state directory could not be read or written.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StateProblem {
    /// Which file.
    pub store: StateStore,
    /// What went wrong.
    pub problem: StateProblemKind,
    /// The error, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// For `unsupported_version`: the file's format version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u64>,
    /// The rule set or subscription the file belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The temporary modification, when only one entry is affected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<u64>,
}

impl StateProblem {
    fn new(store: StateStore, problem: StateProblemKind, error: Option<String>) -> Self {
        Self {
            store,
            problem,
            error,
            version: None,
            name: None,
            entry: None,
        }
    }
    /// `store` could not be read; its content is ignored.
    pub fn unreadable(store: StateStore, error: impl ToString) -> Self {
        Self::new(store, StateProblemKind::Unreadable, Some(error.to_string()))
    }
    /// `store` is in format `version`, which this build does not read.
    pub fn unsupported_version(store: StateStore, version: u64) -> Self {
        Self {
            version: Some(version),
            ..Self::new(store, StateProblemKind::UnsupportedVersion, None)
        }
    }
    /// `store` could not be written.
    pub fn save_failed(store: StateStore, error: impl ToString) -> Self {
        Self::new(store, StateProblemKind::SaveFailed, Some(error.to_string()))
    }
    /// `store` could not be written, without an error to report.
    pub fn not_saved(store: StateStore) -> Self {
        Self::new(store, StateProblemKind::SaveFailed, None)
    }
    /// The same, for the rule set or subscription `name`.
    pub fn named(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }
    /// The same, for the temporary modification `entry` only.
    pub fn entry(mut self, entry: u64) -> Self {
        self.entry = Some(entry);
        self
    }
}

/// Why the saved profile selection was not used.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProfileFallbackCause {
    /// The selection file could not be decoded.
    Unreadable,
    /// It names a profile with an invalid name.
    InvalidName,
    /// The profile it names no longer exists.
    Missing,
}

/// Something about the configuration did not go as asked.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConfigProblem {
    /// Local files the configuration reads changed but could not be read
    /// again; the previous version stays.
    FilesNotReloaded {
        /// The error.
        error: String,
    },
    /// Expired temporary modifications could not be removed yet; retried.
    ExpiryFailed {
        /// The error.
        error: String,
    },
    /// The saved profile selection was not used: the kernel started with
    /// the default profile.
    ProfileFallback {
        /// Why.
        cause: ProfileFallbackCause,
        /// The profile it names, for `missing`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        profile: Option<String>,
        /// The error, for `unreadable`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        /// Why the selection file could not be removed, when it could not.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remove_error: Option<String>,
    },
    /// A profile was left out of the conversion to the current format: it
    /// is not valid JSONC.
    ConversionSkipped {
        /// The profile.
        profile: String,
    },
    /// The conversion kept the selected profile's device settings; those of
    /// another profile differ and were not kept.
    DeviceDiffers {
        /// The profile whose device settings were not kept.
        profile: String,
        /// The selected profile.
        selected: String,
    },
    /// The conversion kept the service's device settings over those of a
    /// profile.
    ServiceDeviceKept {
        /// The profile whose device settings were not kept.
        profile: String,
    },
}

/// A resource that keeps a cached copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CachedResource {
    /// A remote rule set.
    RuleSet,
    /// The service catalog.
    ServiceCatalog,
}

/// Something about a rule set, a node subscription or the service catalog.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ResourceProblem {
    /// A mihomo rule set loaded only in part.
    RulesSkipped {
        /// Rule-set tag.
        name: String,
        /// Entries recognized.
        recognized: u64,
        /// Entries skipped, by reason or unsupported rule type.
        skipped: BTreeMap<String, u64>,
        /// Occurrences of the ignored `no-resolve` flag.
        #[serde(default)]
        no_resolve: u64,
    },
    /// A node subscription skipped nodes for one reason.
    NodesSkipped {
        /// Subscription tag.
        name: String,
        /// Why.
        cause: rivulet_config::subscriptions::SkipReason,
        /// How many.
        count: u64,
        /// A credential-free example.
        example: String,
    },
    /// A cached copy could not be used; a full copy is downloaded.
    CacheUnusable {
        /// Whose cache.
        resource: CachedResource,
        /// The rule set's tag.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// The error, when there is one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        /// Why, as a reason code.
        reason: Reason,
    },
    /// A rule set whose cache could not be used was downloaded again in
    /// full.
    CacheRestored {
        /// Rule-set tag.
        name: String,
        /// Why the cache could not be used.
        reason: Reason,
    },
    /// The service catalog could not be updated; the next attempt is
    /// scheduled. Sent once per distinct failure.
    ServiceCatalogFailed {
        /// What kind of failure.
        category: RuleSetErrorKind,
        /// What failed, for people. Accounts logged in over HTTP get the
        /// category's name instead.
        error: String,
        /// The failure's reason code.
        reason: Reason,
        /// When the next attempt is due (Unix milliseconds).
        next_attempt_ms: u64,
    },
    /// The configured service catalog URL is not usable; the catalog is not
    /// downloaded.
    ServiceCatalogUrl {
        /// The URL.
        url: String,
        /// What is wrong with it.
        error: String,
    },
}

/// Something about routing a flow or a datagram.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RoutingProblem {
    /// A new flow was refused: every flow slot is in use. At most one every
    /// ten seconds.
    FlowLimit {
        /// The number of slots.
        limit: u64,
    },
    /// A name the routing rules needed resolved could not be resolved. Once
    /// for a name until it has an answer; none for one that is blocked or
    /// does not exist.
    ResolveFailed {
        /// The name.
        name: String,
        /// The error's category, such as `timeout`.
        category: String,
        /// Why, as a reason code.
        reason: Reason,
    },
    /// Datagrams were dropped: the outbound chosen for them does not carry
    /// UDP.
    UdpUnsupported {
        /// The outbound.
        outbound: String,
        /// Where they were going.
        destination: String,
    },
    /// Datagrams were dropped: their route cannot carry them.
    UdpFailed {
        /// Where they were going.
        destination: String,
        /// The error's category, such as `unsupported`.
        category: String,
        /// The error. Accounts logged in over HTTP get the category instead.
        error: String,
    },
    /// A request of the kernel's own, such as a download, failed by its
    /// route and is tried once more directly.
    DirectRetry {
        /// The request, as `config.facts` names it, such as
        /// `rule_sets.ads.url`.
        request: String,
        /// The failure's reason code, such as `download.connect`.
        cause: String,
    },
    /// The current network's DNS answered with an address of the tunnel or
    /// of FakeIP; the answer was refused.
    DnsSelfAnswer {
        /// The address it answered.
        address: String,
    },
}

/// A system change of the kernel's that did not go as asked, or I/O that
/// changed how it works.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SystemProblem {
    /// A system change left by a process that did not stop cleanly was
    /// undone at startup.
    LeftoverReverted {
        /// The change.
        change: String,
    },
    /// A system change left by a process that did not stop cleanly could
    /// not be undone; `rivulet cleanup` tries again.
    LeftoverFailed {
        /// The change.
        change: String,
        /// The error.
        error: String,
    },
    /// A pf enable reference may remain until the machine restarts.
    PfReferenceKept,
    /// The system proxy asked for could not be set.
    SystemProxyFailed {
        /// The error.
        error: String,
    },
    /// The system proxy could not be set back as it was.
    SystemProxyRestoreFailed {
        /// The error.
        error: String,
    },
    /// The routes that keep the kernel's own traffic out of the TUN could
    /// not be set.
    BypassRoutesFailed {
        /// The error.
        error: String,
    },
    /// The rules of `tun.block_when_down` could not be changed, or that
    /// setting has no effect here.
    BlockWhenDownFailed {
        /// The error.
        error: String,
    },
    /// The routes kept for FakeIP addresses of an earlier network could not
    /// be changed; those addresses are let go.
    RedemptionRoutesFailed {
        /// The error.
        error: String,
    },
    /// A socket gave up batched I/O after a permanent error and now moves
    /// one packet per call.
    BatchIoDisabled {
        /// Which socket.
        socket: rivulet_core::component::BatchSocket,
        /// The TUN interface, for `tun`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interface: Option<String>,
        /// The call that failed, such as `sendmsg_x`.
        operation: String,
        /// The error.
        error: String,
    },
    /// A connection of the kernel's own came back through a TUN inbound:
    /// routes and socket binding disagree. Dropped; at most one a minute.
    RoutingLoop {
        /// The TUN inbound.
        inbound: String,
        /// `tcp` or `udp`.
        network: String,
        /// Its source address.
        source: String,
        /// Its destination address.
        destination: String,
    },
}

/// Something about the control interface.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ControlProblem {
    /// The HTTP port could not be opened as configured.
    HttpFailed {
        /// The error.
        error: String,
        /// Whether the port open before stays.
        kept: bool,
    },
    /// A local user allowed on the control socket does not exist.
    UnixUserUnknown {
        /// The user's name.
        user: String,
        /// The error.
        error: String,
    },
    /// The HTTP port's certificate could not be loaded; the current one
    /// stays.
    CertificateKept {
        /// The port's address.
        listen: String,
        /// The error.
        error: String,
    },
    /// The HTTP port is reachable from other machines without TLS:
    /// passwords and session cookies travel in the clear.
    Plaintext {
        /// The port's address.
        listen: String,
    },
}

/// A network interface on a default route.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RouteInterface {
    /// Its name, such as `en0`.
    pub name: String,
    /// The gateway, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway: Option<String>,
}

/// What changed about the default routes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RoutesChangeKind {
    /// The default interface or gateway changed.
    Interface,
    /// The default interface's addresses changed.
    Address,
    /// The embedder reported a change itself.
    Reported,
}

/// The default routes changed: the DNS cache was flushed and pooled
/// connections replaced.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RoutesChange {
    /// What changed.
    pub change: RoutesChangeKind,
    /// The default interface before, for `interface`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<RouteInterface>,
    /// The default interface now; absent when there is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<RouteInterface>,
    /// For `address`: the addresses before.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub previous_addresses: Vec<String>,
    /// For `address`: the addresses now.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub addresses: Vec<String>,
    /// For `address`: whether there was a global IPv6 address before.
    #[serde(default)]
    pub previous_global_ipv6: bool,
    /// For `address`: whether there is one now.
    #[serde(default)]
    pub global_ipv6: bool,
    /// Flows closed because their interface went away.
    #[serde(default)]
    pub closed: u64,
}

// English sentences, for log lines and the command line.

fn snake<T: Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

impl std::fmt::Display for StateProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let store = snake(&self.store).replace('_', " ");
        let store = match (&self.name, self.entry) {
            (Some(name), _) => format!("{store} of '{name}'"),
            (None, Some(entry)) => format!("{store} entry {entry}"),
            (None, None) => store,
        };
        match self.problem {
            StateProblemKind::Unreadable => write!(f, "ignoring unreadable {store}")?,
            StateProblemKind::UnsupportedVersion => write!(
                f,
                "ignoring {store} in format {}",
                self.version.unwrap_or_default()
            )?,
            StateProblemKind::SaveFailed => write!(f, "failed to save the {store}")?,
        }
        match &self.error {
            Some(error) => write!(f, ": {error}"),
            None => Ok(()),
        }
    }
}

impl std::fmt::Display for ConfigProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::FilesNotReloaded { error } => write!(
                f,
                "local files not reloaded; keeping the previous version: {error}"
            ),
            Self::ExpiryFailed { error } => write!(
                f,
                "expired temporary modifications not removed yet; retrying: {error}"
            ),
            Self::ProfileFallback {
                cause,
                profile,
                error,
                remove_error,
            } => {
                match (cause, profile, error) {
                    (ProfileFallbackCause::Missing, Some(p), _) => {
                        write!(f, "saved profile '{p}' is missing")?
                    }
                    (ProfileFallbackCause::Unreadable, _, Some(e)) => {
                        write!(f, "cannot decode the saved profile selection: {e}")?
                    }
                    (cause, ..) => write!(f, "saved profile selection: {}", snake(cause))?,
                }
                write!(f, "; using the default profile")?;
                match remove_error {
                    Some(e) => write!(f, "; cannot remove the saved profile selection: {e}"),
                    None => Ok(()),
                }
            }
            Self::ConversionSkipped { profile } => write!(
                f,
                "cannot inspect profile '{profile}' for conversion: invalid JSONC"
            ),
            Self::DeviceDiffers { profile, selected } => write!(
                f,
                "device settings in profile '{profile}' differ from selected profile '{selected}'"
            ),
            Self::ServiceDeviceKept { profile } => write!(
                f,
                "service device settings take precedence over device settings in profile '{profile}'"
            ),
        }
    }
}

impl std::fmt::Display for ResourceProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RulesSkipped {
                name,
                recognized,
                skipped,
                no_resolve,
            } => {
                let reasons: Vec<_> = skipped.iter().map(|(r, n)| format!("{r}: {n}")).collect();
                write!(
                    f,
                    "rule set '{name}': recognized {recognized} entries; skipped {}",
                    reasons.join(", ")
                )?;
                if *no_resolve != 0 {
                    write!(f, "; ignored no-resolve: {no_resolve}")?;
                }
                Ok(())
            }
            Self::NodesSkipped {
                name,
                cause,
                count,
                example,
            } => write!(
                f,
                "subscription '{name}' skipped {count} nodes ({}, example: {example})",
                snake(cause)
            ),
            Self::CacheUnusable {
                resource,
                name,
                error,
                reason,
            } => {
                match name {
                    Some(name) => write!(f, "{} '{name}'", snake(resource).replace('_', " "))?,
                    None => write!(f, "{}", snake(resource).replace('_', " "))?,
                }
                write!(f, " cache unusable ({}", reason.code.as_str())?;
                if let Some(error) = error {
                    write!(f, ": {error}")?;
                }
                write!(f, "); downloading a full copy")
            }
            Self::CacheRestored { name, reason } => write!(
                f,
                "{}: restored rule set {name} from a full download",
                reason.code.as_str()
            ),
            Self::ServiceCatalogFailed {
                category,
                error,
                next_attempt_ms,
                ..
            } => write!(
                f,
                "service catalog update failed ({}): {error}; next attempt at {next_attempt_ms}",
                snake(category)
            ),
            Self::ServiceCatalogUrl { url, error } => {
                write!(f, "service catalog URL '{url}': {error}")
            }
        }
    }
}

impl std::fmt::Display for RoutingProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::FlowLimit { limit } => write!(
                f,
                "flow limit reached: refused a new flow, all {limit} slots are occupied"
            ),
            Self::ResolveFailed { name, category, .. } => {
                write!(f, "routing resolution of {name} failed: {category}")
            }
            Self::UdpUnsupported {
                outbound,
                destination,
            } => write!(
                f,
                "outbound '{outbound}' does not support UDP; dropping datagrams to {destination}"
            ),
            Self::UdpFailed {
                destination, error, ..
            } => write!(f, "{error}; dropping datagrams to {destination}"),
            Self::DirectRetry { request, cause } => {
                write!(f, "{request}: direct retry ({cause})")
            }
            Self::DnsSelfAnswer { address } => write!(
                f,
                "[dns.system_resolver_self_answer] platform DNS returned {address}"
            ),
        }
    }
}

impl std::fmt::Display for SystemProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LeftoverReverted { change } => {
                write!(f, "reverted a leftover system change: {change}")
            }
            Self::LeftoverFailed { change, error } => write!(
                f,
                "could not revert a leftover system change ({change}): {error}; run `rivulet cleanup`"
            ),
            Self::PfReferenceKept => {
                write!(
                    f,
                    "a pf enable reference may remain until the machine reboots"
                )
            }
            Self::SystemProxyFailed { error } => {
                write!(f, "cannot restore the requested system proxy: {error}")
            }
            Self::SystemProxyRestoreFailed { error } => {
                write!(f, "cannot restore the system proxy: {error}")
            }
            Self::BypassRoutesFailed { error } => write!(
                f,
                "cannot route Rivulet's own traffic around the TUN: {error}"
            ),
            Self::BlockWhenDownFailed { error } => {
                write!(f, "block_when_down is not in effect: {error}")
            }
            Self::RedemptionRoutesFailed { error } => write!(f, "{error}"),
            Self::BatchIoDisabled {
                socket,
                interface,
                operation,
                error,
            } => {
                match interface {
                    Some(i) => write!(f, "{} {i}", snake(socket))?,
                    None => write!(f, "{}", snake(socket))?,
                }
                write!(
                    f,
                    ": batched I/O disabled after {operation} failed ({error}); using per-packet I/O"
                )
            }
            Self::RoutingLoop {
                inbound,
                network,
                source,
                destination,
            } => write!(
                f,
                "routing loop: Rivulet's own {network} connection {source} -> {destination} came back \
                 through TUN inbound '{inbound}' and was dropped"
            ),
        }
    }
}

impl std::fmt::Display for ControlProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::HttpFailed { error, kept: true } => write!(f, "control: {error}"),
            Self::HttpFailed { error, kept: false } => {
                write!(f, "control: the HTTP port did not start: {error}")
            }
            Self::UnixUserUnknown { user, error } => write!(
                f,
                "control: cannot allow local user '{user}' on the control socket: {error}"
            ),
            Self::CertificateKept { listen, error } => write!(
                f,
                "control: HTTP port {listen}: {error}; keeping the current certificate"
            ),
            Self::Plaintext { listen } => write!(
                f,
                "control: the HTTP port {listen} is reachable from other machines without TLS; \
                 passwords and session cookies travel in the clear"
            ),
        }
    }
}

fn interface(i: Option<&RouteInterface>) -> String {
    match i {
        Some(RouteInterface {
            name,
            gateway: Some(gw),
        }) => format!("{name} via {gw}"),
        Some(i) => i.name.clone(),
        None => "none".into(),
    }
}

fn addresses(list: &[String], global_ipv6: bool) -> String {
    let mut parts = list.to_vec();
    if global_ipv6 {
        parts.push("global IPv6".into());
    }
    if parts.is_empty() {
        "no address".into()
    } else {
        parts.join(", ")
    }
}

impl std::fmt::Display for RoutesChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.change {
            RoutesChangeKind::Reported => write!(f, "network changed (reported by the embedder)")?,
            RoutesChangeKind::Interface => write!(
                f,
                "network changed: default interface {} -> {}",
                interface(self.previous.as_ref()),
                interface(self.current.as_ref())
            )?,
            RoutesChangeKind::Address => write!(
                f,
                "network changed: addresses of {} {} -> {}",
                interface(self.current.as_ref()),
                addresses(&self.previous_addresses, self.previous_global_ipv6),
                addresses(&self.addresses, self.global_ipv6)
            )?,
        }
        write!(f, "; DNS cache flushed, pooled connections replaced")?;
        if self.closed > 0 {
            write!(f, ", {} flows closed", self.closed)?;
        }
        Ok(())
    }
}
