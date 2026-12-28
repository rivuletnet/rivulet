//! Wire representations of configuration changes and engine state.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

mod app_update;
pub use app_update::*;
mod dns;
pub use dns::*;
mod facts;
pub use facts::*;
mod history;
pub use history::*;
mod pages;
pub use pages::*;

mod diagnose;
pub use diagnose::*;
mod capture;
pub use capture::*;

mod latency;
pub use latency::*;
mod insight;
pub use insight::*;
mod link;
pub use link::*;
mod usage;
pub use usage::*;
mod agent;
pub use agent::*;
mod attention;
pub use attention::*;
mod conclusion;
pub use conclusion::*;

/// An empty named parameter or result object.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Empty {}

/// Current path for a runtime network observation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ObservationPath {
    /// Direct connections on one network epoch.
    Direct {
        /// Changes when the underlying network changes.
        network: u64,
    },
    /// One configuration instance of a named proxy.
    Node {
        /// Outbound tag.
        tag: String,
        /// Live instance identity.
        instance: u64,
    },
}

/// Evidence for a temporary change to connection behavior.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PathFact {
    /// Different IPv6 destinations failed while IPv4 worked.
    Ipv6Unreachable,
    /// A current-network DNS answer selected an unreachable direct destination.
    SuspectDns {
        /// Normalized name.
        name: String,
    },
    /// QUIC handshakes to different destinations went unanswered while
    /// TCP to port 443 worked.
    QuicUnreachable,
    /// TLS handshakes to different destinations stalled after the TCP
    /// handshake, and connections with segments fit for a path MTU of 1280
    /// got through: the path loses large packets. TCP connections on the
    /// path are clamped where the platform allows it.
    MtuBlackhole,
    /// The network sends everything to a login page first (a captive
    /// portal). Only on the direct path. Connections to the portal's host
    /// go direct instead of through a node, and node failures do not count
    /// against automatic groups, until a node is reached.
    CaptivePortal {
        /// The login page, when known: where the network redirected plain
        /// HTTP, or the address its DNS answered every name with.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        portal: Option<String>,
    },
}

/// An observation on one path.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct PathObservation {
    /// Process-local identifier accepted by observations.clear.
    pub id: u64,
    /// Path on which the evidence was collected.
    pub path: ObservationPath,
    /// Observed condition.
    pub fact: PathFact,
    /// Number of supporting observations.
    pub evidence: u64,
    /// Start of the observation, in Unix milliseconds: for a lasting one,
    /// when the path first gave the evidence.
    pub started_ms: u64,
    /// Expiration, in Unix milliseconds. Absent for lasting observations,
    /// which hold until a fact overturns them: the direct path's
    /// `ipv6_unreachable`, every `quic_unreachable`, every `mtu_blackhole`
    /// and `captive_portal`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_ms: Option<u64>,
    /// Restored from an earlier visit of the same network.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub remembered: bool,
    /// For `ipv6_unreachable`, `quic_unreachable` and `mtu_blackhole`:
    /// when evidence last came, in Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_evidence_ms: Option<u64>,
    /// For a lasting observation: from when the next matching connection
    /// is shadowed by an attempt of the kernel's own (IPv6 for
    /// `ipv6_unreachable`, QUIC for `quic_unreachable`, an unclamped TCP
    /// connection for `mtu_blackhole`), in Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_shadow_ms: Option<u64>,
    /// For the direct path: the network it is on, once identified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_id: Option<String>,
    /// Restored without being confirmed on this cellular access yet: the next
    /// suitable connection is shadowed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recheck: bool,
    /// In `observation_added`: restored for the network while it was in
    /// effect when the kernel last stopped there, so it continues the
    /// conclusion announced then rather than starting one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub continued: bool,
    /// In `observation_cleared`: why it ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<ConclusionEnd>,
}

/// Identifies one runtime observation.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ObservationId {
    /// Identifier from observations.list.
    pub id: u64,
}

/// Identity of the local executable, printed by `rivulet version --json`.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct BuildInfo {
    /// Software version.
    pub version: String,
    /// Build identifier, with the same meaning as in `daemon.info`.
    pub build: String,
    /// Handover protocol version.
    pub handover_version: u32,
}

/// Daemon identity and supported features.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct DaemonInfo {
    /// Seconds remaining to redeem cached FakeIP addresses after desktop capture is disabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fakeip_grace_remaining_s: Option<u64>,
    /// The active profile, when it is a file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<ProfileLocation>,
    /// Where the daemon keeps its files; absent from older daemons and for
    /// whoever may only look.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locations: Option<Box<DaemonLocations>>,
    /// Daemon software version.
    pub version: String,
    /// Identifies the build, so a client can tell that the daemon was
    /// replaced by another build: the version, the commit it was built
    /// from and `.dirty` when the work tree had uncommitted changes, such
    /// as `0.0.0+3f2a9c1b7e44.dirty`; or what the build set in
    /// `RIVULET_BUILD`. Only compare it for equality. Tailscale endpoints
    /// report the same string as their client version.
    #[serde(default)]
    pub build: String,
    /// Handover protocol version, when this daemon exposes live upgrades.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handover_version: Option<u32>,
    /// When the daemon started, in Unix milliseconds. Reloads,
    /// configuration changes and upgrades (`daemon.upgrade`) keep it; a
    /// restart (also by `rivulet supervise`) sets it anew.
    #[serde(default)]
    pub started_at_ms: u64,
    /// Since when it has been serving, in Unix milliseconds: its start, or
    /// the end of its last standby. Absent on standby.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_since_ms: Option<u64>,
    /// The daemon's process ID. An upgrade changes it.
    #[serde(default)]
    pub pid: u32,
    /// The process this one took over from with an upgrade, while it is
    /// still finishing its connections.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<PreviousProcess>,
    /// Active configuration generation.
    pub generation: u64,
    /// Features enabled in this daemon.
    pub features: Vec<String>,
    /// Addresses each running inbound accepts clients on, with configured
    /// port 0 resolved to the port actually bound.
    #[serde(default)]
    pub listeners: Vec<Listener>,
    /// Temporary modifications in effect.
    #[serde(default)]
    pub overlays: OverlaySummary,
    /// Optional status reported by older kernels only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_catalog: Option<ServiceCatalogStatus>,
    /// The network the device is on; absent while offline, while the
    /// daemon does not follow the system's network, or while it is still
    /// identifying the network ([`DaemonInfo::network_resolving`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<NetworkIdentity>,
    /// The network changed and the default gateway's hardware address is
    /// not in the neighbor table yet: the daemon reads it again a few
    /// seconds later, then settles on the gateway, subnet and name servers
    /// if it is still missing. Flows admitted meanwhile carry no
    /// `network_id`; `network_changed` is sent once the network is known.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub network_resolving: bool,
    /// Whether the daemon is on standby (`standby.set`): no inbound
    /// listens, no endpoint runs and nothing captures traffic.
    #[serde(default)]
    pub standby: bool,
    /// Whether `tun.block_when_down` protects this device; absent with the
    /// setting off or the TUN inbound not in use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_when_down: Option<BlockWhenDown>,
}

/// What `tun.block_when_down` does at the moment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BlockWhenDown {
    /// The state.
    pub state: BlockWhenDownState,
    /// Why, when not `ready`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
}

/// The states of [`BlockWhenDown`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BlockWhenDownState {
    /// Traffic goes through the TUN interface and would be refused without
    /// it.
    Ready,
    /// The TUN interface is not up: traffic is refused. Turning the setting
    /// or the capture off lifts it.
    Blocking,
    /// The setting has no effect: traffic goes out directly when the daemon
    /// is down.
    Unavailable,
}

/// A network the device is on, recognised again on every later visit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NetworkIdentity {
    /// Stable identifier of the network on this device: a keyed hash of
    /// its kind and of facts that stay the same on every visit (the
    /// gateway's hardware address, or the Wi-Fi name with the gateway and
    /// subnet, or else the gateway, subnet and name servers), as 16
    /// hexadecimal digits. The key is random per device, so identifiers
    /// mean nothing on another device; every cellular network shares one.
    pub id: String,
    /// What kind of network it is.
    pub kind: NetworkKind,
    /// A name for people, the first there is of: the name the user gave
    /// it (`network.set_name`), its Wi-Fi name, or the kind and the
    /// gateway, such as `Wi-Fi · 192.168.1.1`, `Ethernet · 192.168.1.1`
    /// or `Cellular` (another kind of interface by its name, such as
    /// `utun4`). `name_source` tells which; clients that show their own
    /// words for the kind build a derived name from `kind` and `gateway`.
    /// Only kept on this device.
    pub name: String,
    /// Where `name` comes from.
    #[serde(default)]
    pub name_source: NetworkNameSource,
    /// The Wi-Fi name, when known: given by the platform (iOS), read by
    /// the daemon (Linux) or reported by an app (`network.report_wifi_name`),
    /// and remembered from the last visit. Shown, and matched by
    /// `wifi_ssid` conditions; not part of the identifier except on iOS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wifi_name: Option<String>,
    /// The default gateway: IPv4's, or IPv6's on an IPv6-only network.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway: Option<String>,
}

/// The kind of a network, by its interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NetworkKind {
    /// Wi-Fi.
    Wifi,
    /// Wired Ethernet.
    Wired,
    /// Cellular data.
    Cellular,
    /// Anything else, such as another VPN's interface.
    Other,
}

/// Where a network's display name comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NetworkNameSource {
    /// The user named it (`network.set_name`).
    User,
    /// Its Wi-Fi name.
    Wifi,
    /// Its kind and gateway.
    #[default]
    Derived,
}

/// `network.set_name`: name a network, or drop its name.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NetworkNaming {
    /// The network's identifier (`id`), or `current` for the network the
    /// device is on.
    pub network: String,
    /// The name, at most 64 characters; empty or `null` drops the name the
    /// user gave, and the network is named as before.
    #[serde(default)]
    pub name: Option<String>,
}

/// `network.report_wifi_name`: the Wi-Fi name an app read for the network
/// the device is on (macOS with location permission, Android). Only for
/// display: the network's identifier stays the same.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WifiNameReport {
    /// The identifier of the network the app read it on; it must be the
    /// current network, and a Wi-Fi one.
    pub network: String,
    /// The Wi-Fi name; `null` or empty when the app cannot read it (any
    /// more), which forgets the one remembered.
    #[serde(default)]
    pub wifi_name: Option<String>,
}

/// Payload of the `network_changed` event: sent once the network after a
/// change is known, which may be a few seconds after the change when the
/// daemon waits for the gateway's entry in the neighbor table.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct NetworkChanged {
    /// The identifier of the network before; absent when the device was
    /// offline or the network was not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
    /// The network now; absent when the device is offline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<NetworkIdentity>,
    /// What changed.
    pub change: NetworkChangeKind,
}

/// What made the daemon look at the network again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NetworkChangeKind {
    /// The daemon started and the network was only known after a while
    /// (see `daemon.info`'s `network_resolving`); a network known at once
    /// at the start is not announced.
    Started,
    /// The default interface or gateway of a family changed, appeared or
    /// went away.
    Interface,
    /// The default interface kept, but its IPv4 addresses changed or a
    /// global IPv6 address appeared or went away.
    Address,
    /// The system woke from sleep on another network than before it
    /// slept; a wake on the same network is not announced.
    Resumed,
}

/// Download status of the retired automatic catalog, for older kernels.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct ServiceCatalogStatus {
    /// Where it is downloaded from.
    pub source: String,
    /// The release of the catalog in use (its tag); absent while none is
    /// in use or when the download did not name one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Service tables in the catalog in use; zero while none is.
    #[serde(default)]
    pub services: u64,
    /// Distinct domain names in them.
    #[serde(default)]
    pub domains: u64,
    /// When the catalog in use was downloaded (Unix milliseconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at_ms: Option<u64>,
    /// When it was last checked (Unix milliseconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_at_ms: Option<u64>,
    /// What the last check gave.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<RuleSetResult>,
    /// Why the last check failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The failure category of the last check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<crate::RuleSetErrorKind>,
    /// The next check (Unix milliseconds); absent while one runs or when
    /// the daemon does not download the catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_update_ms: Option<u64>,
    /// Stable reason and substitution values of a failed check, or of a
    /// cached catalog that had to be downloaded again.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
}

/// A process finishing its connections after an upgrade handed its work
/// to this one.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct PreviousProcess {
    /// Its process ID.
    pub pid: u32,
    /// Its connections and UDP sessions through TUN, whose packets this
    /// process passes on to it.
    pub tun_flows: u64,
    /// Packets passed on so far.
    pub passed_packets: u64,
}

/// Parameters of `daemon.upgrade`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpgradeRequest {
    /// The `rivulet` executable to run: by default the file the daemon
    /// was started from (which a new build may have replaced). It must
    /// belong to root or to the daemon's user and not be writable by
    /// others.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary: Option<String>,
    /// Seconds the old process keeps finishing its connections; those
    /// still open then are closed. 600 by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drain_timeout_s: Option<u64>,
    /// Seconds the new process has to start and be ready; the old one goes
    /// on unchanged if it is not. 60 by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready_timeout_s: Option<u64>,
}

/// Result of `daemon.upgrade`, sent by the old process once the new one
/// admits every new connection.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct UpgradeResult {
    /// The old process.
    pub old_pid: u32,
    /// The new process.
    pub new_pid: u32,
    /// The old build.
    pub old_build: String,
    /// The new build.
    pub new_build: String,
    /// Milliseconds from the request until the new process admitted
    /// connections.
    pub elapsed_ms: u64,
    /// Connections and sessions the old process is finishing.
    pub draining_flows: u64,
    /// Of those, the ones through TUN.
    pub tun_flows: u64,
    /// Seconds the old process keeps them at most.
    pub drain_timeout_s: u64,
}

/// Parameters of `daemon.update`: install an authenticated service kernel,
/// then upgrade to it or restart.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateRequest {
    /// On Linux, the ready package path, checked against the signed release.
    /// On macOS, the app bundle's kernel, authenticated by its signature
    /// or the signed release.
    pub binary: String,
    /// Allow a restart on incompatible handover versions on Linux.
    /// On macOS, restart instead of attempting a handover.
    #[serde(default)]
    pub restart: bool,
    /// As for `daemon.upgrade`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drain_timeout_s: Option<u64>,
    /// As for `daemon.upgrade`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready_timeout_s: Option<u64>,
}

/// Result of `daemon.update`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct UpdateResult {
    /// Where the new kernel was installed: the service's program.
    pub installed: String,
    /// The successful handover. On Linux, absent with restart false means a restart is required.
    pub upgrade: Option<UpgradeResult>,
    /// Whether the service restarts on the new kernel: the answer comes
    /// before the restart, which ends this connection.
    pub restart: bool,
}

/// How many temporary modifications are in effect and when the next expires.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct OverlaySummary {
    /// Temporary modifications in effect.
    pub count: u64,
    /// Earliest expiry among them in Unix milliseconds; absent when none
    /// expires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_expiry_ms: Option<u64>,
}

/// Where one inbound or endpoint accepts clients.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Listener {
    /// Configuration namespace: `inbound` or `endpoint`.
    pub kind: String,
    /// Component tag.
    #[serde(rename = "name")]
    pub tag: String,
    /// Configured `type`, such as `socks` or `dns`.
    pub protocol: String,
    /// Bound socket addresses. Empty for a component without a listening
    /// socket.
    pub addresses: Vec<String>,
}

/// The configuration of a generation and the layers it is made of, whose
/// JSON text `config.get` returns in pages.
///
/// The configuration in effect is the configuration file layer with every
/// temporary modification stacked on top, in the order they were added.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ConfigView {
    /// The generation.
    pub generation: u64,
    /// Complete configuration in effect in it.
    pub config: Value,
    /// The configuration file layer.
    pub file: FileLayer,
    /// Temporary modifications in effect, in stacking order.
    pub overlays: Vec<Overlay>,
    /// The blocks the author wrote the rules of `config` in, in their order;
    /// left out when they are one without a comment above or below. This
    /// and `rule_comments` need the source text, which is not kept for
    /// earlier generations of a configuration that did not come from a file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rule_blocks: Vec<RuleBlock>,
    /// The comments of single rules of `config`, for those that have one, in
    /// the order of the rules.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rule_comments: Vec<RuleComment>,
    /// Top-level sections supplied by the managed source currently in effect;
    /// not kept with earlier generations.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub managed_sections: Vec<String>,
    /// The nodes each subscription has, by its name, when the request names a
    /// configuration; `state.get` has those of the one in use.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub subscriptions: BTreeMap<String, Vec<SubscriptionNode>>,
    /// How the source file was converted, for a conversion generation.
    /// Without credentials.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversion_report: Option<rivulet_config::import::Report>,
}

/// Rules written together, up to the first of the next block: a blank line
/// or a comment between two rules begins another. Where a blank line sets
/// off every rule, only comments do.
///
/// Comments come without their marks, separate ones with an empty line
/// between them. A rule turned off by commenting it out is not one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RuleBlock {
    /// Zero-based position of its first rule in `config.rules`.
    pub first: u64,
    /// Whether to leave space above it: a blank line sets it off from the
    /// block before.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub spaced: bool,
    /// What is written above its first rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub above: Option<String>,
    /// What is written below its last rule, set off from the next block.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub below: Option<String>,
}

/// The comment of one rule.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RuleComment {
    /// Zero-based position in `config.rules`.
    pub index: u64,
    /// All of it, which `replace_rule` changes: `beside` and, for the only
    /// rule of a block, what is above and below that.
    pub text: String,
    /// The part written on the last line of the rule or within its braces,
    /// which no block shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beside: Option<String>,
}

/// The files and directories a running daemon uses.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct DaemonLocations {
    /// The configuration file in use; absent when the daemon has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_file: Option<String>,
    /// Holds the device settings, runtime state and configuration history.
    pub state_dir: String,
    /// Holds data that can be downloaded again.
    pub cache_dir: String,
}

/// The selected configuration and the base for relative paths in its file.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ProfileLocation {
    /// Profile name.
    pub name: String,
    /// File on the daemon's device; only its name for whoever may only look.
    pub path: String,
    /// Directory used to resolve relative paths when applying this file;
    /// absent for whoever may only look.
    pub base_dir: Option<String>,
}

/// A named configuration stored on this device.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ProfileInfo {
    /// Display name and identifier.
    pub name: String,
    /// Whether the daemon is using this file.
    pub current: bool,
    /// Whether this is the file the daemon was started with. It can be
    /// renamed, but not deleted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub startup: bool,
    /// Managed provider URL, when configured.
    pub source: Option<String>,
    /// The address of the provider it followed whole before its routing was
    /// made its own, while its nodes still come from there:
    /// `config.hand_back` follows it again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Last accepted provider update, in Unix milliseconds.
    pub updated_at_ms: Option<u64>,
    /// When the provider last answered, in Unix milliseconds, whether it had
    /// anything new or not; absent when the latest check failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_at_ms: Option<u64>,
    /// File modification time, in Unix milliseconds.
    pub modified_at_ms: Option<u64>,
    /// The configuration of a paired device it follows, when it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follows: Option<FollowSource>,
}

/// Identifies one configuration file.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProfileName {
    /// Profile name.
    pub name: String,
}

/// Which configuration a request is about.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProfileQuery {
    /// Its name, as `profile.list` gives it; the one in use when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

/// Select a stored configuration.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProfileSelection {
    /// Profile to activate.
    pub name: String,
    /// Actor to record in configuration history.
    pub actor: Option<String>,
    /// The HTTP account that makes the change, set by the server; requests
    /// cannot set it.
    #[serde(skip)]
    #[schemars(skip)]
    pub account: Option<String>,
}

/// Create a configuration from an address, from text or from a file already
/// stored on this device.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewProfile {
    /// New name. Only one from an address can do without: it is then called
    /// what the provider calls it, or after its host, with a number when that
    /// is taken.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Complete JSONC text.
    pub config: Option<String>,
    /// Name of the configuration to copy, comments and all. A copy of one
    /// that follows another device has all it amounts to and follows
    /// nothing. Defaults to the current one when config and url are absent.
    pub from: Option<String>,
    /// A provider's address, downloaded before anything is created. A
    /// configuration with rules then follows it as a whole; for a list of
    /// nodes it is an ordinary one with a subscription to them. When there is
    /// a configuration from this address, that one is updated instead,
    /// whatever `name` says; `from` copies one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// User agent for the address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_agent: Option<String>,
    /// Whether to switch to it as well. When that fails, nothing is created.
    #[serde(default)]
    pub select: bool,
    /// Whether an app's first use makes it. It takes the place of the one
    /// made so before, which is deleted when it is still as it was made and
    /// not in use any more. A name that is taken gets a number.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub first_use: bool,
    /// Who makes the change, recorded in the history of a switch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    /// The HTTP account that makes the change, set by the server; requests
    /// cannot set it.
    #[serde(skip)]
    #[schemars(skip)]
    pub account: Option<String>,
}

/// What `profile.create` made.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct CreatedProfile {
    /// Its name.
    pub name: String,
    /// There was one from this address already. That one was updated, and
    /// none was made.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub existing: bool,
}

/// Rename a stored configuration.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RenameProfile {
    /// Existing name.
    pub name: String,
    /// Replacement name.
    pub new_name: String,
}

/// Replace an inactive configuration file.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WriteProfile {
    /// Local socket only. Require this lowercase SHA-256 digest of the
    /// original UTF-8 file, including comments and whitespace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_sha256: Option<String>,
    /// Profile to edit.
    pub name: String,
    /// Complete JSONC text.
    pub config: String,
}

/// Status of the configured provider profile.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ManagedStatus {
    /// Most recent direct retry or routing refusal for this component.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_decision: Option<crate::Reason>,
    /// Configured provider URL.
    pub source: String,
    /// What the provider calls the configuration, else a name from its
    /// address; `subscription` of the attention items about its expiry and
    /// traffic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Usage and expiry, when the provider reports them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub userinfo: Option<rivulet_config::subscriptions::UserInfo>,
    /// How long before `userinfo.expire` the kernel raises `subscription_expiring`, in
    /// milliseconds; a client that reminds while the kernel does not run reads it here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expiring_ms: Option<u64>,
    /// How often the provider is asked: as the configuration says, else as
    /// the provider does, else the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_interval_ms: Option<u64>,
    /// Last completed check, in Unix milliseconds.
    pub checked_at_ms: Option<u64>,
    /// Last accepted content change, in Unix milliseconds.
    pub updated_at_ms: Option<u64>,
    /// Format of the accepted profile.
    pub format: Option<rivulet_config::import::Format>,
    /// Conversion report of the accepted profile.
    pub report: Option<rivulet_config::import::Report>,
    /// Failure from the latest check, if any.
    pub failure: Option<ManagedFailure>,
    /// Why traffic is refused while no usable provider configuration is in effect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<ManagedPending>,
    /// The provider's current configuration is not used because the user
    /// went back to an earlier one. The next one it sends is used again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub held: bool,
}

/// Traffic is refused while the engine waits for a usable provider profile.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ManagedPending {
    /// Why traffic is refused.
    pub reason: String,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
}

/// A failed managed profile check.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ManagedFailure {
    /// Failure category for programs.
    pub category: crate::RuleSetErrorKind,
    /// What failed.
    pub error: String,
    /// When the next attempt is scheduled, in Unix milliseconds.
    pub next_attempt_ms: u64,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
}

/// Parameters for writing the current provider sections to the local file,
/// which from then on has them as its own. The provider's nodes keep coming
/// from its address where a subscription can read them; `config.plan` with
/// `target: takeover` tells beforehand.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Takeover {
    /// The configuration to change, as `profile.list` names it; the one in
    /// use when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Ordered JSONC patch source, applied to these sections in the same
    /// change: the first change made to a provider's rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = rivulet_config::patch_source_schema)]
    pub patch: Option<String>,
    /// Temporary modifications this change makes lasting, by id: they end
    /// with it. One that is no longer there is let pass, and another
    /// configuration than the one in use has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replaces_overlays: Vec<u64>,
    /// Optionally require the generation the caller inspected.
    pub base_generation: Option<u64>,
    /// Operator to record in configuration history.
    pub actor: Option<String>,
    /// The HTTP account that makes the change, set by the server; requests
    /// cannot set it.
    #[serde(skip)]
    #[schemars(skip)]
    pub account: Option<String>,
    /// What happens to flows that use replaced components or that the
    /// changed rules send another way; the engine keeps them by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_policy: Option<ConnectionPolicy>,
}

/// Parameters for following a provider whole again, after its sections were
/// written to the local file. The changes made to them since are dropped;
/// `config.rollback` brings them back. A `config.write` that leaves nothing
/// of them does the same by itself.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HandBack {
    /// The configuration to change, one with a `provider` in `profile.list`;
    /// the one in use when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Optionally require the generation the caller inspected.
    pub base_generation: Option<u64>,
    /// Operator to record in configuration history.
    pub actor: Option<String>,
    /// The HTTP account that makes the change, set by the server; requests
    /// cannot set it.
    #[serde(skip)]
    #[schemars(skip)]
    pub account: Option<String>,
}

/// Provider information retained with a managed configuration generation.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ManagedRevision {
    /// The local `managed` source settings.
    pub source: Value,
    /// Format of the accepted profile, if there was one.
    pub format: Option<rivulet_config::import::Format>,
    /// Conversion report of the accepted profile.
    pub report: Option<rivulet_config::import::Report>,
    /// When the profile was accepted, in Unix milliseconds.
    pub updated_at_ms: Option<u64>,
}

/// The bottom configuration layer: what the configuration file says.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct FileLayer {
    /// The profile this file is, as `profile.list` names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Complete configuration of this layer.
    pub config: Value,
    /// The current profile file, which `config.write` edits. Absent when the configuration only came through
    /// the control interface; `config.write` is then unavailable. Only the
    /// file's name for whoever may only look.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Whether this layer is the content last read from or written to
    /// `path`. False after `config.apply` with a patch, and without a path;
    /// `config.write` then refuses until the file is applied again.
    pub from_file: bool,
    /// The file's text when `from_file`: as last read or written, with its
    /// comments and layout. Accounts logged in over HTTP get it with
    /// password hashes hidden.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// One temporary modification: patch operations stacked on top of the
/// configuration file, never written to it.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Overlay {
    /// Identifier, unique for the daemon's state directory.
    pub id: u64,
    /// The patch operations, as given to `overlay.add` (a JSON array of
    /// `upsert`, `remove`, `rename`, `set` and rule operations).
    pub ops: Value,
    /// Components the operations modified, renamed or removed when the overlay was
    /// added. Each must still exist below the overlay, or it is invalidated.
    #[serde(default)]
    pub requires: Vec<OverlayTarget>,
    /// Who added it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    /// The account logged in over HTTP that made the change (through the
    /// panel), as well as `actor`; absent for local clients.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// Free-form description supplied when it was added.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// When it was added, in Unix milliseconds.
    pub created_at_ms: u64,
    /// When it expires, in Unix milliseconds; absent when it lasts until
    /// removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<u64>,
    /// The policy it was added with, which its expiry follows too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_policy: Option<ConnectionPolicy>,
}

/// A configured component by kind and tag.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ComponentRef {
    /// Configuration namespace, as in `state.get`, such as `outbound`.
    pub kind: String,
    /// Component tag.
    #[serde(rename = "name")]
    pub tag: String,
}

/// `overlay.add` parameters.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NewOverlay {
    /// Existing overlays to end in this generation, before applying the
    /// patch. If any is missing or the patch fails, nothing changes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replaces_overlays: Vec<u64>,
    /// Ordered JSONC patch source, as for `config.plan`. A component
    /// `remove` must name an existing component. Managed source operations
    /// apply only to the file layer.
    #[schemars(transform = rivulet_config::patch_source_schema)]
    pub patch: String,
    /// Lifetime in milliseconds from now; omitted, the overlay lasts until
    /// removed. Expiry is by wall-clock time and survives restarts.
    #[serde(default)]
    pub expires_in_ms: Option<u64>,
    /// Free-form description kept with the overlay.
    #[serde(default)]
    pub note: Option<String>,
    /// Who adds it, recorded in the overlay and the history.
    #[serde(default)]
    pub actor: Option<String>,
    /// The HTTP account that makes the change, set by the server; requests
    /// cannot set it.
    #[serde(skip)]
    #[schemars(skip)]
    pub account: Option<String>,
    /// When given, the generation in effect must be this one.
    #[serde(default)]
    pub base_generation: Option<u64>,
    /// What happens to flows that use replaced components or that the
    /// changed rules send another way; the engine keeps them by default.
    #[serde(default)]
    pub connection_policy: Option<ConnectionPolicy>,
}

/// `overlay.add` result.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct OverlayAdded {
    /// The new overlay's identifier.
    pub id: u64,
    /// Generation that includes it.
    pub generation: u64,
    /// When it expires, in Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<u64>,
}

/// `overlay.remove` parameters.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoveOverlay {
    /// Overlay to remove.
    pub id: u64,
    /// Who removes it, recorded in the history.
    #[serde(default)]
    pub actor: Option<String>,
    /// The HTTP account that makes the change, set by the server; requests
    /// cannot set it.
    #[serde(skip)]
    #[schemars(skip)]
    pub account: Option<String>,
    /// What happens to flows that use replaced components or that the
    /// changed rules send another way; what the overlay was added with
    /// when omitted.
    #[serde(default)]
    pub connection_policy: Option<ConnectionPolicy>,
}

/// `config.write` parameters: edit the configuration file, or replace its
/// text, and apply it. Exactly one of `patch` and `config` is given.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WritePatch {
    /// The configuration to change, as `profile.list` names it; the one in
    /// use when omitted. Another one is only checked and
    /// written: nothing that runs changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Require this exact file path from config.get, even across restarts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_path: Option<String>,
    /// Local socket only. Require this lowercase SHA-256 digest of the
    /// original UTF-8 file, including comments and whitespace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_sha256: Option<String>,
    /// Ordered JSONC patch source, applied to the configuration file's text in place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(transform = rivulet_config::patch_source_schema)]
    pub patch: Option<String>,
    /// The configuration file's complete new text, written as given,
    /// comments and layout included, after the same checks as
    /// `config.plan` (preview it there with `target: write`). Like a patch,
    /// it is refused when the file changed since it was last read or the
    /// configuration in effect is not the file's content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<String>,
    /// Temporary modifications this change makes lasting, by id: they end
    /// with it. One that is no longer there is let pass, and another
    /// configuration than the one in use has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replaces_overlays: Vec<u64>,
    /// When given, the generation in effect must be this one.
    #[serde(default)]
    pub base_generation: Option<u64>,
    /// Who makes the change, recorded in the history.
    #[serde(default)]
    pub actor: Option<String>,
    /// The HTTP account that makes the change, set by the server; requests
    /// cannot set it.
    #[serde(skip)]
    #[schemars(skip)]
    pub account: Option<String>,
    /// What happens to flows that use replaced components or that the
    /// changed rules send another way; the engine keeps them by default.
    #[serde(default)]
    pub connection_policy: Option<ConnectionPolicy>,
}

/// Complete JSONC source or ordered JSONC patch source, including original coordinates.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConfigInput {
    /// Full replacement configuration.
    Config(String),
    /// Ordered rivulet-config patch operations. Applied with
    /// `config.apply`, they change the configuration file layer in memory
    /// only; `config.write` writes them to the file.
    Patch(#[schemars(transform = rivulet_config::patch_source_schema)] String),
}
impl ConfigInput {
    /// Whether it is a patch written as `[]`, which changes nothing.
    pub fn is_empty(&self) -> bool {
        matches!(self, Self::Patch(patch) if patch.trim() == "[]")
    }
}

/// `config.plan` parameters: the configuration or patch to preview. An
/// account that may not change the configuration can only give an empty
/// patch, which describes the configuration as it is.
///
/// On the wire this is the [`ConfigInput`] object with an optional
/// `base_dir` beside it, such as `{"config": "…", "base_dir": "/etc/rivulet"}`.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct PlanRequest {
    /// Proposed change.
    #[serde(flatten)]
    pub input: ConfigInput,
    /// Absolute directory that relative paths of a full configuration (rule
    /// sets and files components read, such as a certificate) are resolved
    /// against, normally the directory of the configuration file. Omitted, the directory of the generation in
    /// effect is used; a patch always uses that one, and so does a preview
    /// with `target: write`, as `config.write` does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_dir: Option<String>,
    /// How the change is applied; omitted, as `config.apply` applies it.
    /// `overlay` and `takeover` only with a patch; `write` also with a complete
    /// configuration, previewing `config.write` of that text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<PlanTarget>,
    /// Which effective settings the preview lists; none when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facts: Option<PlanFacts>,
    /// Whether a `write` preview carries the file's new content.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub file: bool,
    /// The configuration to change, as `profile.list` names it; the one in
    /// use when omitted. For another one, only with `target: write` or
    /// `takeover`; no flows are affected, and neither effective settings nor
    /// DNS checks are listed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}
/// Which effective settings `config.plan` lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PlanFacts {
    /// The ones that differ from those in effect.
    Changed,
    /// All of them.
    All,
}
/// Which change `config.plan` previews.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PlanTarget {
    /// Adding the patch as a temporary modification (`overlay.add`).
    Overlay,
    /// Editing the configuration file with the patch, or replacing its
    /// text with the complete configuration, and applying it
    /// (`config.write`), including the checks on the file.
    Write,
    /// Making the provider's sections this file's own and applying the
    /// patch to them (`config.takeover`). An empty patch only does the
    /// former.
    Takeover,
}
/// Strict decoding of [`PlanRequest`]: unknown fields and a missing or
/// doubled input are errors.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanWire {
    #[serde(default)]
    config: Option<String>,
    #[serde(default)]
    patch: Option<String>,
    #[serde(default)]
    base_dir: Option<String>,
    #[serde(default)]
    target: Option<PlanTarget>,
    #[serde(default)]
    facts: Option<PlanFacts>,
    #[serde(default)]
    file: bool,
    #[serde(default)]
    profile: Option<String>,
}
impl<'de> Deserialize<'de> for PlanRequest {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        Self::try_from(PlanWire::deserialize(de)?).map_err(serde::de::Error::custom)
    }
}
impl TryFrom<PlanWire> for PlanRequest {
    type Error = &'static str;
    fn try_from(w: PlanWire) -> Result<Self, Self::Error> {
        let input = match (w.config, w.patch) {
            (Some(config), None) => ConfigInput::Config(config),
            (None, Some(patch)) => ConfigInput::Patch(patch),
            _ => return Err("expected exactly one of config and patch"),
        };
        match (w.target, &input) {
            (Some(PlanTarget::Overlay), ConfigInput::Config(_)) => {
                return Err("target overlay applies to a patch");
            }
            (Some(PlanTarget::Takeover), ConfigInput::Config(_)) => {
                return Err("target takeover applies to a patch");
            }
            // config.write keeps the directory of the generation in effect.
            (Some(PlanTarget::Write | PlanTarget::Takeover), _) if w.base_dir.is_some() => {
                return Err("base_dir does not apply to target write or takeover");
            }
            _ => {}
        }
        Ok(Self {
            input,
            base_dir: w.base_dir,
            target: w.target,
            facts: w.facts,
            file: w.file,
            profile: w.profile,
        })
    }
}
impl From<ConfigInput> for PlanRequest {
    fn from(input: ConfigInput) -> Self {
        Self {
            input,
            base_dir: None,
            target: None,
            facts: None,
            file: false,
            profile: None,
        }
    }
}

/// Preview, including the impact on live flows.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Preview {
    /// Generation on which this preview was based.
    pub base_generation: u64,
    /// Dependency-aware diff produced by rivulet-config.
    #[serde(deserialize_with = "crate::plan::deserialize")]
    #[schemars(with = "crate::plan::PlanWire")]
    pub diff: rivulet_config::Plan,
    /// Effective settings and their provenance for this candidate, as `facts`
    /// of the request asks.
    #[serde(default)]
    pub facts: Vec<ConfigFact>,
    /// How many settings `facts: changed` leaves out because they stay as
    /// they are.
    #[serde(default)]
    pub facts_unchanged: u64,
    /// How many settings asked for are left out because the reply would not
    /// fit in a message.
    #[serde(default)]
    pub facts_omitted: u64,
    /// Number of active flows using affected components, including those
    /// in `rebuilt`.
    pub affected_flows: u64,
    /// Components the engine also rebuilds although the diff does not list
    /// them, such as every `direct` outbound when `dns.strategy` changes.
    #[serde(default)]
    pub rebuilt: Vec<Rebuild>,
    /// The engine's static DNS checks for the candidate configuration: the
    /// dependency graph with its cycles, the leak report and hints. An opaque
    /// record like `route.explain`; absent when the engine has none, or when
    /// they do not fit in a message.
    #[serde(default)]
    pub dns: Option<Value>,
    /// Temporary modifications that would no longer apply on top of the
    /// change and would be removed.
    #[serde(default)]
    pub invalidated: Vec<Invalidation>,
    /// The configuration file's new content, for a `write` preview that asks
    /// for it; absent when it does not fit in a message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// Non-fatal findings about route and DNS rules of the candidate, such
    /// as a rule an earlier rule always matches first, as `rivulet config check`
    /// reports them.
    #[serde(default)]
    pub findings: Vec<RuleFinding>,
    /// What becomes of the provider's nodes, for a preview with
    /// `target: takeover`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub takeover: Option<TakeoverNodes>,
}

/// The provider's nodes once its rules are this device's own.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TakeoverNodes {
    /// The subscription they keep coming from.
    pub subscription: Option<String>,
    /// How many are written into the file, where nothing updates them any
    /// more.
    pub fixed_nodes: u64,
}

/// A temporary modification that no longer applies.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Invalidation {
    /// Overlay identifier.
    pub id: u64,
    /// Why it no longer applies.
    pub reason: String,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
}

/// A component rebuilt for a reason outside its own configuration.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Rebuild {
    /// Configuration namespace, as in `state.get`.
    pub kind: String,
    /// Component tag.
    #[serde(rename = "name")]
    pub tag: String,
    /// Why it is rebuilt.
    pub reason: String,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
}

/// A component addressed by a portable overlay.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct OverlayTarget {
    /// Collection in the shared profile.
    pub section: rivulet_config::ComponentSection,
    /// Name within the collection.
    pub name: String,
}

/// What made a configuration generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HistorySource {
    /// A legacy profile was split into portable policy and device settings.
    Conversion,
    /// `device.set`: this machine's device settings changed.
    Device,
    /// The daemon started for the first time, without a retained
    /// generation; the diff is from an empty configuration. A start with
    /// what the last retained generation had (configuration file,
    /// temporary modifications, device settings, base directory and managed
    /// source) records nothing and keeps its generation.
    Startup,
    /// The daemon started with something that differs from the last
    /// retained generation; the diff and `changed` are against that
    /// generation.
    StartupChanged,
    /// `config.apply`: a configuration file read again (also on `SIGHUP`)
    /// or a patch applied in memory.
    Apply,
    /// `config.write`: a patch written to the configuration file.
    Write,
    /// Activated a different configuration file.
    ProfileSwitch,
    /// `config.rollback`.
    Rollback,
    /// A managed profile was updated.
    ManagedUpdate,
    /// The managed profile was written to the local configuration file.
    Takeover,
    /// The configuration follows its provider again: `config.hand_back`, or
    /// a write after which nothing of the user's own was left in the routing.
    HandBack,
    /// A followed configuration changed on the device it comes from.
    FollowUpdate,
    /// `overlay.add`.
    OverlayAdded,
    /// `overlay.remove`.
    OverlayRemoved,
    /// Temporary modifications reached their expiry.
    OverlayExpired,
}

/// Policy for the connections a change affects: those using replaced
/// components, and those the changed rules send another way.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionPolicy {
    /// Keep established connections.
    Preserve,
    /// Cancel affected connections.
    Disconnect,
    /// Wait for affected connections to finish.
    Drain,
}

/// Apply a full configuration or patch against a known snapshot.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Apply {
    /// Required optimistic concurrency precondition.
    pub base_generation: u64,
    /// Proposed change.
    pub input: ConfigInput,
    /// Omission delegates the policy to the engine.
    #[serde(default)]
    pub connection_policy: Option<ConnectionPolicy>,
    /// Omission leaves the actor unspecified.
    #[serde(default)]
    pub actor: Option<String>,
    /// The HTTP account that makes the change, set by the server; requests
    /// cannot set it.
    #[serde(skip)]
    #[schemars(skip)]
    pub account: Option<String>,
    /// Absolute directory that relative rule-set paths of a full
    /// configuration are resolved against, normally the directory of the
    /// configuration file. Omitted, the directory of the generation in
    /// effect is used; a patch always uses that one.
    #[serde(default)]
    pub base_dir: Option<String>,
}

/// Go back to what a configuration file held before.
///
/// The file is written, and applied as a new generation when it is in use;
/// the temporary modifications in effect stay and are stacked on top of it.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Rollback {
    /// The configuration to change, as `profile.list` names it. Omitted, it
    /// is the one that `generation` was, which is in use afterwards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Which one to go back to, as `config.history` lists them for the same
    /// `profile`.
    pub generation: u64,
    /// When given, the generation in effect must be this one: to take back
    /// a change only while nothing else changed since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_generation: Option<u64>,
    /// What happens to connections using replaced components. Omission
    /// delegates the policy to the engine, as for `config.apply`.
    #[serde(default)]
    pub connection_policy: Option<ConnectionPolicy>,
    /// Who rolls back, as recorded in the history. Omitted, the engine
    /// records `rollback to <generation>`.
    #[serde(default)]
    pub actor: Option<String>,
    /// The HTTP account that makes the change, set by the server; requests
    /// cannot set it.
    #[serde(skip)]
    #[schemars(skip)]
    pub account: Option<String>,
}

/// A configuration generation.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Version {
    /// Generation number.
    pub generation: u64,
}

/// Runtime state of components and routing decisions.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct RuntimeState {
    /// Current routing mode.
    pub mode: String,
    /// Group tag to selected member tag.
    pub selectors: BTreeMap<String, String>,
    /// Status of each component in the active snapshot. A subscription's
    /// node is in `subscriptions`, and here only when it is not `active`.
    pub components: Vec<ComponentStatus>,
    /// The nodes of each subscription, in processed order. A subscription is
    /// not a group: only what `groups` has can be selected or routed to.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub subscriptions: BTreeMap<String, Vec<SubscriptionNode>>,
    /// Manual and automatic outbound groups, by tag.
    #[serde(default)]
    pub groups: BTreeMap<String, GroupStatus>,
    /// The last latency test of each outbound and endpoint tested since it
    /// was configured, by tag; kept across restarts and dropped with the
    /// outbound.
    #[serde(default)]
    pub latency: BTreeMap<String, LatencyResult>,
    /// The modes `mode.set` can switch to, in display order: the default
    /// `rule`, then `global` and `direct` when rules mention them or one is
    /// current, then the other modes rules mention (route and DNS rules)
    /// or the current one, by name.
    #[serde(default)]
    pub modes: Vec<String>,
}

impl RuntimeState {
    /// Lists every member of every group by its name.
    pub fn expand(&mut self) {
        for group in self.groups.values_mut() {
            let mut members = Vec::new();
            let mut own = std::mem::take(&mut group.members).into_iter();
            let mut taken = 0;
            for whole in std::mem::take(&mut group.subscriptions) {
                members.extend(own.by_ref().take(whole.at.saturating_sub(taken) as usize));
                taken = whole.at;
                let nodes = self.subscriptions.get(&whole.name);
                members.extend(nodes.into_iter().flatten().map(|node| node.name.clone()));
            }
            members.extend(own);
            group.members = members;
        }
    }
}

/// A node a subscription brought. Its definition is not in `config.get`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SubscriptionNode {
    /// Its name here, as groups and rules use it.
    pub name: String,
    /// What the processed subscription calls it, when that is neither `name`
    /// nor what follows the subscription's name and a slash in it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Its protocol.
    pub protocol: String,
    /// It leaves its server's certificate unchecked.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub insecure: bool,
}

/// A subscription all of whose nodes are members of a group.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WholeSubscription {
    /// The subscription, a key of `subscriptions`.
    pub name: String,
    /// How many of `members` come before its nodes.
    pub at: u64,
}

/// How an outbound group chooses its members.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GroupKind {
    /// Manual selection.
    Selector,
    /// Lowest measured latency.
    Urltest,
    /// First usable member in configuration order.
    Fallback,
}

/// Current state of an outbound group.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct GroupStatus {
    /// Selection strategy.
    pub kind: GroupKind,
    /// Whether selector.select is accepted.
    pub manual: bool,
    /// Available members, in configuration order, without the nodes of those
    /// in `subscriptions`.
    pub members: Vec<String>,
    /// The subscriptions all of whose nodes are members, in processed order,
    /// and where among `members` they are.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subscriptions: Vec<WholeSubscription>,
    /// Current stream member.
    pub tcp: Option<String>,
    /// Current datagram member, when supported.
    pub udp: Option<String>,
    /// Completion time of the last probe round, in Unix milliseconds.
    pub last_probe_ms: Option<u64>,
    /// Traffic has used the automatic group within its idle timeout.
    pub in_use: bool,
}

/// What caused an automatic group to switch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GroupSwitchReason {
    /// A regular, manual or network-change probe.
    Probe,
    /// A probe after a real connection failed on the way to a node.
    Failure,
    /// A previously failed, higher-priority fallback member recovered.
    Recovered,
}

/// An automatic group's selection changed.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct GroupSwitch {
    /// Group tag.
    pub group: String,
    /// Member used before the switch.
    pub previous: Option<String>,
    /// Member selected by the switch.
    pub member: Option<String>,
    /// Why the group switched.
    pub reason: GroupSwitchReason,
    /// Which selection changed (TCP or UDP).
    pub network: Network,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
}

/// State of one configured component.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ComponentStatus {
    /// Most recent direct retry or routing refusal for this component.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_decision: Option<crate::Reason>,
    /// Configuration namespace.
    pub kind: String,
    /// Stable name within the namespace.
    #[serde(rename = "name")]
    pub tag: String,
    /// Component's current operational status.
    pub status: String,
    /// For a WireGuard endpoint with sockets of its own: the UDP port they
    /// are bound to, the one the system chose when `listen_port` is 0.
    /// Omitted for other components, through a `detour`, and while no
    /// socket is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listen_port: Option<u16>,
    /// For a WireGuard endpoint: each configured peer, by public key.
    /// Refreshed at most once a second; changes of it alone send no event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peers: Option<Vec<EndpointPeer>>,
}

/// A peer of a WireGuard endpoint, with the fields of [`TailscalePeer`]
/// that WireGuard itself knows.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct EndpointPeer {
    /// The peer's public key (base64).
    pub public_key: String,
    /// WireGuard bytes received from the peer and accepted since the
    /// endpoint started.
    pub rx_bytes: u64,
    /// WireGuard bytes sent to the peer since the endpoint started.
    pub tx_bytes: u64,
    /// When the latest handshake with the peer completed (Unix
    /// milliseconds); omitted until one has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_handshake_ms: Option<u64>,
    /// Whether that handshake was less than 180 seconds ago: within the
    /// lifetime of a WireGuard session, so the peer can still be talking.
    pub online: bool,
}

/// Change a selector's active member.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    /// Selector group tag.
    pub group: String,
    /// Member tag.
    pub member: String,
    /// For `selector.select`: what happens to flows through the previous
    /// member; the selector's configured `connection_policy` when omitted.
    /// Never set in `selector_changed` events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_policy: Option<ConnectionPolicy>,
    /// Only in `selector_changed` events: the saved member that is missing,
    /// which the kernel replaced with the group's default. It is selected
    /// again once it is back, unless another one was selected since.
    /// Ignored in `selector.select`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced: Option<String>,
}

/// Set the runtime routing mode.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Mode {
    /// Routing mode name.
    pub mode: String,
    /// Who changes it, as `mode_changed` reports it. Accounts logged in
    /// over HTTP are recorded as themselves, whatever this says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    /// The HTTP account that makes the change, set by the server; requests
    /// cannot set it.
    #[serde(skip)]
    #[schemars(skip)]
    pub account: Option<String>,
}

/// A connection initiated by a configured kernel component.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct KernelRoute {
    /// Configuration fact identifying the component and traffic purpose.
    pub key: String,
    /// Traffic class of this connection.
    pub class: String,
    /// Direct retry or terminal policy decision, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<crate::Reason>,
}

/// Routing outcome recorded for an established flow.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct RouteSummary {
    /// Temporary adaptations applied before establishing this connection.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub adaptations: Vec<crate::Reason>,
    /// Origin for a kernel-initiated connection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel: Option<Box<KernelRoute>>,
    /// Non-explicit or inapplicable settings encountered during this routing decision.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fact_keys: Vec<String>,
    /// Selected outbound tag.
    pub outbound: String,
    /// Short explanation of the selected route.
    pub reason: String,
    /// Selector choices on the way from the rule's target to `outbound`,
    /// outermost first: `proxy` choosing `asia`, then `asia` choosing
    /// `naive-tokyo`. Empty when no selector was passed (or for a
    /// datagram session, before its first destination was routed).
    #[serde(default)]
    pub selectors: Vec<SelectorChoice>,
}

/// One selector passed while routing: the group and the member it chose.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SelectorChoice {
    /// Why this transport uses a different member from the TCP selection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<crate::Reason>,
    /// Selector tag.
    pub group: String,
    /// Member the selector chose.
    pub member: String,
}

/// Where the host name shown for a flow came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub enum DomainSource {
    /// The inbound was given the name, such as a SOCKS or HTTP CONNECT
    /// request for a domain.
    #[serde(rename = "request")]
    Request,
    /// The destination was a FakeIP address handed out for the name.
    #[serde(rename = "fakeip")]
    FakeIp,
    /// The DNS reverse mapping recorded the name for the destination
    /// address (answers to hijacked queries). Several names may share an
    /// address; the one shown is the most recently recorded name still
    /// within its TTL.
    #[serde(rename = "reverse")]
    Reverse,
    /// The TLS server name or HTTP `Host` read from the client's first
    /// bytes, either by routing or from the first data the relay already
    /// moved through the daemon.
    #[serde(rename = "sniff")]
    Sniff,
}

/// Transport of a tracked flow.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Network {
    /// Stream transport.
    Tcp,
    /// Datagram transport.
    Udp,
    /// ICMP or ICMPv6 echo (ping).
    Icmp,
    /// Another IP protocol (GRE, ESP, ...); the destination's port is its
    /// protocol number.
    Ip,
}

/// Where a tracked flow is in its life.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlowState {
    /// Routed; the outbound is still connecting and the client waits.
    Connecting,
    /// Established and relaying.
    #[default]
    Established,
    /// A `reject` rule with `method: drop` matched: the client gets no
    /// answer and the connection is held until the inbound's handshake
    /// deadline.
    Dropped,
    /// Ended; only in the recently closed flows.
    Closed,
    /// Refused; only in the recently rejected flows.
    Rejected,
}

/// Active flow at observation time.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Flow {
    /// Engine-assigned flow identifier.
    pub id: u64,
    /// Snapshot used when establishing the flow.
    pub generation: u64,
    /// Inbound tag.
    pub inbound: String,
    /// Source address.
    pub source: String,
    /// Destination address.
    pub destination: String,
    /// Flow transport.
    pub network: Network,
    /// Host name of the destination when one is known, with
    /// [`Flow::domain_source`]. Equals the host of `destination` for
    /// `request` and `fakeip`; for a numeric `destination`, it is only
    /// shown, the flow still connects to the address. A name read from the
    /// first data is learned after `flow_opened`; the next `traffic` event
    /// carries it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    /// The registrable domain of [`Flow::domain`] by the public suffix
    /// list (as `domain.registrable` gives it): absent without a domain or
    /// when the domain is a public suffix itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registrable_domain: Option<String>,
    /// Historical service selector as in `insight.services` (`key.name`). New flows use [`Flow::registrable_domain`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    /// The identifier of the network the device was on when the flow was
    /// admitted, as `daemon.info`'s `network.id`; absent while offline or
    /// while the daemon does not follow the system's network.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_id: Option<String>,
    /// Destination family used by the insight sample of a closed flow.
    /// Absent for an unknown family and for older records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination_family: Option<InsightFamily>,
    /// Where [`Flow::domain`] came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain_source: Option<DomainSource>,
    /// First-payload protocol observation, if routing requested it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sniff: Option<ProtocolObservation>,
    /// Executable name, or Android package name, when identified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
    /// The application the flow came from: the Android package, the macOS
    /// bundle identifier of the outermost app, or the executable's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// Who started the flow. Absent from older kernels and records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<FlowOrigin>,
    /// Where the flow goes, for grouping. Absent from older kernels and
    /// records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<FlowTarget>,
    /// Initial routing decision.
    pub route: RouteSummary,
    /// Connecting, established or dropped.
    #[serde(default)]
    pub state: FlowState,
    /// Payload bytes relayed from the client toward the destination so far.
    #[serde(default)]
    pub uploaded_bytes: u64,
    /// Payload bytes relayed from the destination back to the client so far.
    #[serde(default)]
    pub downloaded_bytes: u64,
    /// Upload speed in bytes per second over the last sampling second; zero
    /// until the flow has been sampled once.
    #[serde(default)]
    pub upload_rate: u64,
    /// Download speed in bytes per second over the last sampling second.
    #[serde(default)]
    pub download_rate: u64,
    /// When the flow was admitted (Unix milliseconds).
    #[serde(default)]
    pub started_ms: u64,
    /// When a closed flow ended or a rejected one was refused (Unix
    /// milliseconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_ms: Option<u64>,
    /// How a closed flow ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<FlowEndInfo>,
    /// Why a rejected flow was refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejection: Option<FlowRefusal>,
    /// How long each stage of setting up the flow took, as far as it got.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timing: Option<Box<FlowTiming>>,
    /// What its transfer did once connected, so far: bulk transfer rates
    /// and stalls; absent without either.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transfer: Option<Box<FlowTransfer>>,
    /// What the kernel saw of the flow while setting it up and relaying
    /// it; absent when it saw none of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<Box<FlowDetail>>,
}

/// What the kernel saw of a flow while setting it up and relaying it. Each
/// part is absent when the kernel could not see it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FlowDetail {
    /// The socket address the flow's connection reached: the destination's
    /// for a direct or endpoint flow, the node server's for a proxied one,
    /// the session's when it went over an existing session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    /// The process ID of the flow's owner (macOS, Linux).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// The user the owner runs as (macOS, Linux).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<u32>,
    /// The full path of the owner's executable (macOS, Linux).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_path: Option<String>,
    /// What the client's first data said: TLS or QUIC ClientHello, or a
    /// plaintext HTTP request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handshake: Option<FlowHandshake>,
    /// The outbound session, including the flow opening it when known.
    /// See timing.reused for whether it already existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<FlowSession>,
    /// Which side ended a closed flow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_by: Option<ClosedBy>,
    /// How one side dropped a flow that had received something, such as
    /// `app upload: connection reset` or `remote download: connection
    /// reset`. Browsers and servers reset connections they are done with,
    /// so the flow counts as `completed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dropped: Option<String>,
    /// The reason for `dropped`, separately from the flow's successful end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dropped_reason: Option<rivulet_core::reason::Reason>,
    /// Bytes per interval from five seconds after the flow started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate: Option<RateCurve>,
    /// Where the flow's name and addresses came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dns: Option<FlowDns>,
}

/// What the client's first data said.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FlowHandshake {
    /// The server name of a TLS or QUIC ClientHello.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sni: Option<String>,
    /// The application protocols the ClientHello offered, in its order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alpn: Vec<String>,
    /// The `Host` header of a plaintext HTTP request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// The ClientHello came in QUIC Initial packets.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quic: bool,
}

/// A session carrying this flow, whether new or reused.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FlowSession {
    /// The session's number, unique within the kernel's run; flows on the
    /// same session share it.
    pub id: u64,
    /// When the session was established (Unix milliseconds).
    pub established_ms: u64,
    /// Flows the session carried when this one started, this one included.
    pub flows: u32,
}

/// Which side ended a flow.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClosedBy {
    /// The application finished first (or ended its datagram session).
    Client,
    /// The destination or the node finished first.
    Remote,
    /// Nothing moved for the idle timeout.
    Idle,
    /// Reading or writing one side failed.
    Error,
    /// The kernel ended it: a reload, a selector switch, `flows.close` or
    /// shutdown.
    Kernel,
}

/// A flow's traffic over time. Point `i` covers
/// `[start_ms + i * step_ms, start_ms + (i + 1) * step_ms)`. Points start
/// one second apart; when there would be more than 360, neighbours are
/// added together and the step doubles.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RateCurve {
    /// Start of the first point (Unix milliseconds).
    pub start_ms: u64,
    /// Length of each point.
    pub step_ms: u64,
    /// Bytes uploaded in each point.
    pub up: Vec<u64>,
    /// Bytes downloaded in each point.
    pub down: Vec<u64>,
}

/// Where a flow's name and addresses came from.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FlowDns {
    /// The application's query that got the FakeIP address the flow went
    /// to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fakeip: Option<FakeIpQuery>,
    /// The kernel's own lookups of the destination's name, one per
    /// address family.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lookups: Vec<DnsLookupFact>,
}

/// An application's DNS query answered with a FakeIP address.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FakeIpQuery {
    /// When the query was answered (Unix milliseconds).
    pub queried_ms: u64,
    /// The record type asked for: `A` or `AAAA`.
    pub query_type: String,
}

/// One lookup the kernel made for a flow's destination.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DnsLookupFact {
    /// The record type: `A` or `AAAA`.
    pub query_type: String,
    /// The DNS server that answered; absent for a fixed answer (`hosts`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// The addresses in the answer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub addresses: Vec<String>,
    /// The smallest TTL of the answer, in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl: Option<u32>,
    /// How long the lookup took.
    pub elapsed_ms: f64,
    /// Answered from the cache, fresh or stale.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cached: bool,
}

/// Who started a flow: the axis flows are grouped by besides [`FlowTarget`].
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct FlowOrigin {
    /// The kind of starter.
    pub kind: FlowOriginKind,
    /// What flows of the kind are grouped by: the app for `app` (the
    /// package or bundle identifier, else the executable's name), the
    /// process name for `system` (`unknown` when the platform found none),
    /// the purpose for `rivulet`, the source address for `device`, and
    /// `local` for `local`.
    pub key: String,
    /// The name the platform shows for an `app` (on macOS its bundle's
    /// display name), when the kernel read one; show `key` without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Kinds of [`FlowOrigin`], in the order the kernel decides them.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum FlowOriginKind {
    /// An application: an Android package, or any other identified local
    /// process that is not the system's.
    App,
    /// The operating system's own process: an executable under
    /// `/System/Library/`, `/usr/libexec/` or `/usr/sbin/`, or one running
    /// as root or a service user (below 500 on macOS, 1000 on Linux); also
    /// an Android UID without a single package, or a local flow whose
    /// process was not found.
    System,
    /// The kernel itself: Tailscale and WireGuard endpoints, icons,
    /// subscriptions, rule sets, tests, DNS and node connections.
    Rivulet,
    /// Another device, through a proxy inbound or an endpoint.
    Device,
    /// The device itself on a platform that names no process (the iOS
    /// network extension).
    Local,
}

/// Where a flow goes, for grouping.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct FlowTarget {
    /// The kind of destination.
    pub kind: FlowTargetKind,
    /// What flows of the kind are grouped by: the site for `domain` (the
    /// registrable domain by the ICANN section of the public suffix list,
    /// or the host when it is a public suffix itself), the peer's stable
    /// identifier for `peer`, `lan` for `lan`, the address for `address`.
    pub key: String,
    /// The full host name or the address, without the port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// A peer's name in its tailnet's network map.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The site of a `domain` target, when its domain counts with another
    /// one or the site's name is known; otherwise the site is `key` itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site: Option<SiteKey>,
}

/// Kinds of [`FlowTarget`].
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum FlowTargetKind {
    /// A host name is known.
    Domain,
    /// A peer of a Tailscale endpoint, by its address.
    Peer,
    /// A private, link-local, loopback or other local address.
    Lan,
    /// Any other address.
    Address,
}

/// What a flow's transfer did once connected, per direction, and the path
/// its connection ran over; a direction is absent without bulk transfer or
/// stalls, the path without a reading.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FlowTransfer {
    /// From the client toward the destination.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub up: Option<FlowTransferDirection>,
    /// From the destination back to the client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub down: Option<FlowTransferDirection>,
    /// The path of the flow's connection to the node, or to the
    /// destination for a direct flow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<FlowTransferPath>,
}

/// The path of a flow's connection as the system's TCP statistics or the
/// QUIC connection count it, read when the flow has moved 16 MiB in a
/// direction and when it ends. A field the platform does not count is
/// absent. Out-of-order arrivals are not a loss rate: one lost segment
/// puts those after it out of order until it is retransmitted.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FlowTransferPath {
    /// Where the reading comes from.
    pub source: FlowPathSource,
    /// The latest smoothed round trip, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtt_ms: Option<f64>,
    /// The smallest round trip seen: the path without a queue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_rtt_ms: Option<f64>,
    /// How much longer than `base_rtt_ms` the round trip was in the latest
    /// reading during bulk transfer: the queue in front of the flow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_ms: Option<f64>,
    /// Incoming data segments (QUIC: not counted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_segments: Option<u64>,
    /// Of them, those that arrived out of order (Apple counts bytes, here
    /// turned into segments).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_out_of_order: Option<u64>,
    /// Outgoing data segments (QUIC: packets).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_segments: Option<u64>,
    /// Of them, those retransmitted (QUIC: packets declared lost).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_retransmitted: Option<u64>,
}

/// What a flow's path reading comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlowPathSource {
    /// The flow's own TCP connection.
    Tcp,
    /// The flow's own QUIC connection.
    Quic,
    /// A connection the flow shares with others (an HTTP/2, QUIC or
    /// multiplexed session): its counts are those since the session was
    /// last read by any of its flows, at most once a second, so they add
    /// up per outbound but go to whichever flow read them.
    Session,
}

/// One direction of a flow's transfer. A bulk run is at least three
/// consecutive sampling seconds each moving at least 64 KiB, at least
/// 1 MiB in all. A stall is a pause of at least a second (or four round
/// trips) right after bulk transfer, not prompted by a new request from
/// the other side, after which bulk transfer resumed; see the command
/// reference for the exact rules.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FlowTransferDirection {
    /// Time spent in bulk runs, in milliseconds.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub bulk_ms: u64,
    /// The rate of the bulk runs in bits per second, leaving out each
    /// run's first and last second, which are partial.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_bps: Option<u64>,
    /// The fastest such second, in bits per second.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_bps: Option<u64>,
    /// Stalls.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub stalls: u32,
    /// Their total length in milliseconds.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub stall_ms: u64,
    /// Stalls the flow ended in: it was still stalled when the
    /// destination or the node failed it. Included in `stalls`.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub unrecovered: u32,
    /// The most recent sustained drop observed within one continuous
    /// transfer. It may have recovered. Its cause is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slowdown: Option<FlowRateDrop>,
}

/// An observed change in payload delivery on this flow, not a measurement
/// of link capacity. Both rates are from this direction of this flow.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FlowRateDrop {
    /// Rate over the stable intervals preceding the drop, in bits per second.
    pub before_bps: u64,
    /// Rate over the consecutive slower intervals, in bits per second.
    pub after_bps: u64,
    /// Total length of those slower intervals in milliseconds.
    pub duration_ms: u64,
}

fn is_zero_u64(n: &u64) -> bool {
    *n == 0
}

fn is_zero_f64(n: &f64) -> bool {
    *n == 0.0
}

fn is_zero_u32(n: &u32) -> bool {
    *n == 0
}

/// How long each stage of setting up a flow took, in milliseconds with
/// microsecond precision. A stage is absent when the flow did not get
/// there, the outbound does not report it, or it does not apply.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FlowTiming {
    /// The flow went over an existing connection or session to the node,
    /// so it has no resolution, connection or TLS stage.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reused: bool,
    /// Admission to the first outbound dial, including routing DNS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing_ms: Option<f64>,
    /// Time spent awaiting DNS during routing, included in routing_ms.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_dns_ms: Option<f64>,
    /// Resolving the name of the node or of a direct destination. Absent
    /// for an address or an answer the resolver had at hand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolve_ms: Option<f64>,
    /// Connecting to the node (TCP, or the QUIC handshake); for a direct
    /// flow, to the destination, which is one round trip to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connect_ms: Option<f64>,
    /// TLS to the node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_ms: Option<f64>,
    /// One round trip to the node: the TCP connection time of a new
    /// connection, the latest HTTP/2 PING of a reused Naive session, the
    /// QUIC estimate of a Hysteria2 connection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_rtt_ms: Option<f64>,
    /// The node reaching the destination. Measured when the node confirms
    /// the connection before data flows; otherwise estimated from the
    /// first answer to a TLS ClientHello or QUIC Initial, see
    /// [`FlowTiming::site_estimated`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_ms: Option<f64>,
    /// `site_ms` is the first download less the first upload and one round
    /// trip to the node: about the node's connection to the destination
    /// plus one round trip between them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub site_estimated: bool,
    /// The destination working on its answer to a TLS ClientHello or QUIC
    /// Initial: the wait for the answer less the round trips to the node
    /// and from there to the destination. Absent when those were not
    /// measured on their own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub processing_ms: Option<f64>,
    /// From admission until the outbound handed over its connection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff_ms: Option<f64>,
    /// From admission until the first data from the destination.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_download_ms: Option<f64>,
    /// Where that time went. The parts follow one another and add up to
    /// `first_download_ms`, or to `handoff_ms` while nothing arrived; to
    /// the last point reached when the outbound handed nothing over.
    #[serde(default, skip_serializing_if = "FlowWait::is_empty")]
    pub wait: FlowWait,
    /// Where most of the wait went, when the first data took a second or
    /// more. Absent when no part took half of it, as when the app itself
    /// let the connection wait.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slow_in: Option<InsightLeg>,
    /// The stage a failed flow failed in, by the last point it reached:
    /// `transfer` only once something was received. Absent when the app
    /// gave up, and for a name the DNS server blocks (`dns.blocked` in the
    /// flow's `end`), which is no failure.
    ///
    /// Whatever sums flows up counts hosts, not flows. A flow got through
    /// when it received something and has no stage here. A host is in
    /// trouble when, of its flows that began after the last one that got
    /// through, two have a stage here, or one if none ever got through. It
    /// was not reached, unless all of those say `transfer`. A site or an app
    /// fails when it has a host in trouble and nothing of it got through,
    /// an outbound when it has two; a site also when its own host (its key,
    /// or `www.` before it) is in trouble.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_stage: Option<TimingStage>,
}

/// The parts of the time until a flow's first data, in milliseconds. A part
/// that took none is absent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FlowWait {
    /// Choosing the way, without the lookups of it.
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub routing_ms: f64,
    /// Looking up the site for a rule or to connect, and the node.
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub dns_ms: f64,
    /// To the node and back: attempts that failed, connecting, TLS, and a
    /// round trip for each answer waited for. None for a direct flow.
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub node_ms: f64,
    /// Between the node and the site; for a direct flow, connecting to it.
    /// With the site's own work where that cannot be told apart.
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub site_ms: f64,
    /// The site working on its answer.
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub processing_ms: f64,
    /// Connected, before the app sent anything.
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub app_ms: f64,
}

impl FlowWait {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// A stage of setting up and using a flow.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TimingStage {
    /// Resolving the node's or destination's name.
    Resolve,
    /// Connecting to the node or direct destination.
    Connect,
    /// TLS or the protocol's handshake with the node.
    Tls,
    /// Waiting for the node to reach the destination.
    Confirm,
    /// Moving data after the outbound handed over its connection.
    Transfer,
}

/// How a closed flow ended, as its `flow_closed` event said.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct FlowEndInfo {
    /// Why it ended.
    pub reason: crate::FlowEndReason,
    /// Category of the failure when `reason` is `error`, such as
    /// `remote download: connection reset` or `connect: refused`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
}

/// Why a rejected flow was refused, as its `flow_rejected` event said.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct FlowRefusal {
    /// What refused it.
    pub cause: crate::RejectCause,
    /// What refused it, for people; see the `flow_rejected` event.
    pub reason: String,
    /// Whether the client was answered.
    pub method: crate::RejectMethod,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
}

/// Which flows `flows.list` reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlowScope {
    /// Flows being handled now, in ID order.
    #[default]
    Active,
    /// Recently closed flows, newest first. Includes flows whose outbound
    /// failed to connect.
    Closed,
    /// Recently refused flows and datagram destinations, newest first. A
    /// refused datagram destination carries its session's ID.
    Rejected,
}

pub use rivulet_core::session::{
    FlowSessionKey, SessionObservation, SessionPhase, SessionProtocol, SessionSignal,
};

/// Filter flows by matching every specified field.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct FlowFilter {
    /// Match a single flow, or any ID when omitted.
    pub id: Option<u64>,
    /// Match the recorded session number and establishment time before paging.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<FlowSessionKey>,
    /// Match an inbound tag, or any when omitted.
    pub inbound: Option<String>,
    /// Match an outbound tag, or any when omitted.
    pub outbound: Option<String>,
    /// Match a transport, or any when omitted.
    pub network: Option<Network>,
    /// Network on admission, independent of the transport or current network.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_id: Option<String>,
    /// Match an application (the flow's `app`), or any when omitted.
    pub app: Option<String>,
    /// Pass `key.name` from `insight.services` verbatim. Matches `service` when present, otherwise `registrable_domain`.
    /// The key of a site (`SiteKey.key`) matches all the site's domains.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    /// When true, require a recorded stall or sustained rate drop before paging.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transfer_issue: Option<bool>,
    /// Match the kind of the flow's `origin`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_kind: Option<FlowOriginKind>,
    /// Match the key of the flow's `origin`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_key: Option<String>,
    /// Match the key of the flow's `target`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_key: Option<String>,
}

/// The axis flows are grouped by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlowAxis {
    /// By [`Flow::origin`].
    #[default]
    Origin,
    /// By [`Flow::target`].
    Target,
}

/// Group the kept flows: the active ones, and the recently closed and
/// rejected ones `flows.list` keeps in memory.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct FlowGroupsQuery {
    /// The first level; the second level is the other axis.
    pub by: FlowAxis,
    /// Only flows admitted on this network.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network_id: Option<String>,
    /// Only flows that were open at or after this (Unix milliseconds).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<u64>,
    /// Only flows that started before this (Unix milliseconds).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
    /// Leave out the kernel's own flows (`origin.kind` `rivulet`); they
    /// are included by default.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub exclude_rivulet: bool,
    /// At most this many first-level groups, the most recent first;
    /// 500 by default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// Flows grouped by one axis, then by the other.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct FlowGroups {
    /// The axis of the first level.
    pub by: FlowAxis,
    /// The first-level groups, the most recent first.
    pub groups: Vec<FlowGroup>,
    /// First-level groups before `limit` applied.
    pub total: u64,
}

/// Flows of one origin or target; flows without the field (from older
/// records) are left out.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct FlowGroup {
    /// The group's origin, on the origin axis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<FlowOrigin>,
    /// The group's target, on the target axis; without `host`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<FlowTarget>,
    /// Flows: active, closed and rejected.
    pub flows: u64,
    /// Flows still active.
    #[serde(default)]
    pub active: u64,
    /// Closed flows that failed in a stage on the network's or the node's
    /// side (their `timing.failed_stage`).
    #[serde(default)]
    pub failed: u64,
    /// The hosts in trouble, by the rule told at `timing.failed_stage`: one
    /// tried many times is one.
    #[serde(default)]
    pub failed_hosts: u64,
    /// Rejected flows.
    #[serde(default)]
    pub rejected: u64,
    /// Payload bytes toward the destinations.
    #[serde(default)]
    pub uploaded_bytes: u64,
    /// Payload bytes back from the destinations.
    #[serde(default)]
    pub downloaded_bytes: u64,
    /// Upload speed of the active flows over the last sampling second.
    #[serde(default)]
    pub upload_rate: u64,
    /// Download speed of the active flows over the last sampling second.
    #[serde(default)]
    pub download_rate: u64,
    /// The latest start of an active flow, end of a closed one or refusal
    /// of a rejected one (Unix milliseconds).
    #[serde(default)]
    pub last_ms: u64,
    /// The outbound most of the group's routed flows went to (among
    /// equals, the one that moved the most bytes, then the first name);
    /// absent when every flow was rejected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outbound: Option<String>,
    /// How many other outbounds the group's routed flows went to.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub other_outbounds: u32,
    /// The second level, by the other axis, the most recent first; empty
    /// within a second level.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<FlowGroup>,
}

/// Read a page of active flows.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FlowPage {
    /// Skip this many matching entries. Defaults to zero.
    #[serde(default)]
    pub offset: u64,
    /// Maximum entries, defaulting to 100.
    #[serde(default = "page_size")]
    pub limit: u32,
    /// Defaults to all flows.
    #[serde(default)]
    pub filter: FlowFilter,
    /// Active flows by default; `flows.close` only accepts those.
    #[serde(default, skip_serializing_if = "is_active")]
    pub scope: FlowScope,
    /// Order of the entries before `offset` and `limit` apply; the scope's
    /// own order by default.
    #[serde(default, skip_serializing_if = "is_default_sort")]
    pub sort: FlowSort,
    /// Only closed flows that ended at or after this (Unix milliseconds).
    /// With `since_ms` or `until_ms`, closed flows also come from the
    /// state directory, which keeps those of the last hour, not only the
    /// most recent ones in memory. Only for the `closed` scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<u64>,
    /// Only closed flows that ended before this (Unix milliseconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
}
fn is_default_sort(sort: &FlowSort) -> bool {
    *sort == FlowSort::Default
}

/// How `flows.list` orders its entries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FlowSort {
    /// The scope's order: ID order for active flows, newest first for the
    /// others.
    #[default]
    Default,
    /// Fastest first by upload plus download speed over the last sampling
    /// second, ties in ID order. Only for active flows; the others no longer
    /// move data.
    Rate,
}
fn is_active(scope: &FlowScope) -> bool {
    *scope == FlowScope::Active
}

/// Change the least severe level the daemon keeps in its log.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetLogLevel {
    /// The new level; the one the daemon started with when omitted.
    #[serde(default)]
    pub level: Option<LogLevel>,
}

/// The log level after a change.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct LogLevelChange {
    /// Level kept from now on.
    pub level: LogLevel,
    /// Level kept before.
    pub previous: LogLevel,
    /// Level the daemon started with, which it returns to on restart.
    pub default: LogLevel,
}
fn page_size() -> u32 {
    100
}

/// Observations for the requested session, independent of flow pagination.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct FlowSessionTrace {
    /// The exact session filter applied to this window.
    pub session: FlowSessionKey,
    /// Inclusive start of the query in Unix milliseconds.
    pub since_ms: u64,
    /// Exclusive end of the query in Unix milliseconds.
    pub until_ms: u64,
    /// Oldest first. An empty list means no signal was recorded in the
    /// window, not that the session is healthy.
    pub events: Vec<SessionObservation>,
}

/// A page of matching flows.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct FlowList {
    /// Returned page.
    pub flows: Vec<Flow>,
    /// Total matches before pagination.
    pub total: u64,
    /// Session observations when querying closed flows by session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace: Option<FlowSessionTrace>,
}

/// Explicit close selection. The same pagination and filters apply as for listing.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CloseFlows {
    /// A single flow or explicit page of matches.
    pub selection: CloseSelection,
}

/// Scope of a destructive close operation.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CloseSelection {
    /// Exactly one flow.
    FlowId(u64),
    /// Matching flows within the supplied page.
    Page(Box<FlowPage>),
}

/// Number of flows closed.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Closed {
    /// Count of closed flows.
    pub closed: u64,
}

/// Describe the route for an address or existing flow.
///
/// On the wire the subject is one key, `destination` or `flow_id`, beside the
/// optional fields, such as `{"destination": "example.com:443", "network": "udp"}`.
#[derive(Clone, Debug, Serialize, JsonSchema)]
pub struct Explain {
    /// What to explain.
    #[serde(flatten)]
    pub subject: ExplainSubject,
    /// Transport of the hypothetical flow; defaults to `tcp`. Destinations only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<Network>,
    /// IP protocol number of the hypothetical flow, for `ip_protocol`
    /// conditions; defaults to that of `network` (6 for `tcp`, 17 for `udp`,
    /// 1 or 58 for `icmp`). Without `network`, it also sets the network:
    /// `ip` for a protocol other than those. Destinations only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ip_protocol: Option<u8>,
    /// Inbound tag the hypothetical flow arrives on, for `inbound`
    /// conditions; defaults to none. Destinations only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbound: Option<String>,
    /// Actually resolve the destination through DNS (origin `route`) when a
    /// rule needs its addresses. Without it the explanation stops at that
    /// rule and reports `pending: "resolve"`. Destinations only; the request
    /// then generates test traffic.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resolve: bool,
}
/// Strict decoding of [`Explain`]: unknown fields and a missing or doubled
/// subject are errors.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExplainWire {
    #[serde(default)]
    destination: Option<String>,
    #[serde(default)]
    flow_id: Option<u64>,
    #[serde(default)]
    network: Option<Network>,
    #[serde(default)]
    ip_protocol: Option<u8>,
    #[serde(default)]
    inbound: Option<String>,
    #[serde(default)]
    resolve: bool,
}
impl<'de> Deserialize<'de> for Explain {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        Self::try_from(ExplainWire::deserialize(de)?).map_err(serde::de::Error::custom)
    }
}
impl TryFrom<ExplainWire> for Explain {
    type Error = &'static str;
    fn try_from(w: ExplainWire) -> Result<Self, Self::Error> {
        let subject = match (w.destination, w.flow_id) {
            (Some(destination), None) => ExplainSubject::Destination(destination),
            (None, Some(id)) => ExplainSubject::FlowId(id),
            _ => return Err("expected exactly one of destination and flow_id"),
        };
        Ok(Self {
            subject,
            network: w.network,
            ip_protocol: w.ip_protocol,
            inbound: w.inbound,
            resolve: w.resolve,
        })
    }
}
impl From<ExplainSubject> for Explain {
    fn from(subject: ExplainSubject) -> Self {
        Self {
            subject,
            network: None,
            ip_protocol: None,
            inbound: None,
            resolve: false,
        }
    }
}

/// The subject of a route explanation.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExplainSubject {
    /// Destination address including port.
    Destination(String),
    /// Existing flow identifier.
    FlowId(u64),
}

/// DNS lookup using the active policy.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DnsQuery {
    /// Domain name to resolve.
    pub domain: String,
    /// Record type mnemonic such as `A`, `AAAA` or `TXT`; defaults to `A`.
    #[serde(default)]
    pub query_type: Option<String>,
    /// Why the query is made. Defaults to `hijack` for destination-based DNS
    /// and `route` for explicit DNS configurations.
    #[serde(default)]
    pub origin: Option<DnsOrigin>,
}

/// Origin of a DNS query, as matched by DNS rules.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DnsOrigin {
    /// A client query received by a DNS inbound or TUN.
    Hijack,
    /// A routing rule needs the destination's addresses.
    Route,
    /// An outbound needs its server's addresses.
    Outbound,
}

/// Memory of the shared buffer pool, which holds the data in transit.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct BufferPoolStats {
    /// Bytes of buffers holding data right now.
    pub used_bytes: u64,
    /// Bytes of free buffers kept for reuse. After a burst they are given
    /// back to the system once they have not been needed for a while,
    /// down to a small floor.
    pub idle_bytes: u64,
}

/// Optional detail for a traffic and resource sample.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StatsQuery {
    /// Estimate retained storage by component. Omitted during normal polling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<bool>,
}

/// Process-wide memory in bytes. The allocator and the page counts overlap.
/// A missing field means the platform cannot report it.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct ProcessMemory {
    /// Bytes in use according to the system allocator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allocator_used: Option<u64>,
    /// Unused allocator capacity, including pages that may no longer be resident.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allocator_free: Option<u64>,
    /// Dirty resident pages tagged as malloc regions on macOS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allocator_dirty: Option<u64>,
    /// Resident pages in recognized stack regions. Linux may label only the main stack.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack_resident: Option<u64>,
    /// Other dirty resident pages on macOS, including direct anonymous mappings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other_dirty: Option<u64>,
    /// Anonymous resident pages on Linux, including the heap and stacks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anonymous_resident: Option<u64>,
    /// Non-anonymous resident pages on Linux, including shared files and libraries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mapped_resident: Option<u64>,
    /// Pages reported swapped out, including compressed pages on macOS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swapped: Option<u64>,
}

/// Approximate bytes retained by selected data structures. These omit
/// allocator overhead and do not add up to the process footprint.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryEstimates {
    /// System accounting for the whole process, including the components below.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<ProcessMemory>,
    /// DNS answer cache and indexes.
    pub dns_answers: u64,
    /// IP to domain name mappings.
    pub dns_reverse: u64,
    /// FakeIP names and indexes.
    pub fakeip: u64,
    /// Currently configured rule sets.
    pub rule_sets: u64,
    /// Insight aggregates and traffic history.
    pub history: u64,
    /// Active and recent flow records.
    pub flow_records: u64,
    /// Tailscale endpoint data, excluding transport buffers.
    pub tailscale: u64,
}

/// Traffic and resource usage.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Stats {
    /// Process-wide switches from Apple QUIC UDP batching to individual datagrams.
    #[serde(default)]
    pub quic_udp_batch_fallbacks: u64,
    /// Process-wide switches from Apple utun batching to individual packets.
    #[serde(default)]
    pub utun_batch_fallbacks: u64,
    /// Local socket owner lookups attempted since startup.
    #[serde(default)]
    pub process_lookups: u64,
    /// Local socket owner lookups that failed or timed out since startup.
    #[serde(default)]
    pub process_lookup_failures: u64,
    /// Batches of the attribution of every flow to its process since
    /// startup, at most four a second.
    #[serde(default)]
    pub process_lookup_batches: u64,
    /// Bytes sent through the daemon.
    pub uploaded_bytes: u64,
    /// Bytes received through the daemon.
    pub downloaded_bytes: u64,
    /// Concurrent tracked flows, including those still connecting and those
    /// held after a `drop` rejection.
    pub active_flows: u64,
    /// How many of `active_flows` the kernel opened itself.
    #[serde(default)]
    pub own_flows: u64,
    /// Flows and datagram destinations refused with an explicit answer
    /// since the daemon started: by a `reject` rule, the flow limit or a
    /// `block` outbound (each also announced by a `flow_rejected` event).
    #[serde(default)]
    pub rejected_flows: u64,
    /// Idle flows closed to free a slot for a new flow at the admission limit.
    #[serde(default)]
    pub reclaimed_flows: u64,
    /// Flows and datagram destinations dropped by routing (`reject` with
    /// `method: drop`) without any answer since the daemon started.
    #[serde(default)]
    pub dropped_flows: u64,
    /// Flows refused because the outbound routing chose cannot carry them,
    /// such as ICMP through a proxy protocol, since the daemon started; also
    /// counted in `rejected_flows` (cause `unsupported`).
    #[serde(default)]
    pub unsupported_flows: u64,
    /// The daemon's memory in bytes: on macOS its physical footprint (what
    /// Activity Monitor shows), on Linux its resident set from
    /// `/proc/self/statm`; zero where it is not measured.
    pub resident_bytes: u64,
    /// Flows whose connection failed before any of their data was sent and
    /// that were tried once more on a new connection, since the daemon
    /// started (each also logged at `debug`).
    #[serde(default)]
    pub retried_flows: u64,
    /// Tasks alive in the daemon's runtime, for spotting leaks in long runs.
    #[serde(default)]
    pub tasks: u64,
    /// Estimated storage in bytes, only when requested and supported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_estimates: Option<MemoryEstimates>,
    /// The shared buffer pool's allocated capacity; absent from
    /// daemons that do not report it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buffer_pool: Option<BufferPoolStats>,
    /// Traffic and current flows per outbound, in tag order: each that
    /// carried traffic since the daemon started or has flows. Selectors
    /// count toward the member they chose.
    #[serde(default)]
    pub outbounds: Vec<OutboundStats>,
}

/// Traffic of one outbound since the daemon started.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct OutboundStats {
    /// Outbound tag.
    #[serde(rename = "name")]
    pub tag: String,
    /// Bytes sent through it.
    pub uploaded_bytes: u64,
    /// Bytes received through it.
    pub downloaded_bytes: u64,
    /// Flows using it now. A datagram session counts once for every
    /// outbound its destinations were routed to.
    pub active_flows: u64,
}

/// Upload and download byte counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TrafficBytes {
    /// Bytes from clients toward destinations.
    pub uploaded_bytes: u64,
    /// Bytes from destinations back to clients.
    pub downloaded_bytes: u64,
}
impl TrafficBytes {
    /// Whether both counts are zero.
    pub fn is_zero(&self) -> bool {
        self.uploaded_bytes == 0 && self.downloaded_bytes == 0
    }
    /// Adds `other` to these counts.
    pub fn add(&mut self, other: TrafficBytes) {
        self.uploaded_bytes = self.uploaded_bytes.saturating_add(other.uploaded_bytes);
        self.downloaded_bytes = self.downloaded_bytes.saturating_add(other.downloaded_bytes);
    }
}

/// Spacing of traffic samples.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TrafficResolution {
    /// One point per sampling second, kept for the last minute.
    #[default]
    Second,
    /// One point per minute (aligned to the clock), kept for the last hour.
    Minute,
    /// One point per quarter hour (aligned to the clock), kept for 48
    /// hours and across restarts. Summing the points from a local midnight
    /// gives that day's total in every time zone.
    QuarterHour,
    /// One point per hour (aligned to the clock), kept for 35 days and
    /// across restarts. For the traffic of the whole device over days; a
    /// local day sums whole hours only in time zones whose offset is whole
    /// hours. An hour the daemon did not run, or slept through for more
    /// than 48 hours, may have no point.
    Hour,
}

/// Read traffic samples.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrafficQuery {
    /// Spacing of the points; defaults to `second`.
    #[serde(default)]
    pub resolution: TrafficResolution,
    /// Only points starting at or after this time (Unix milliseconds).
    #[serde(default)]
    pub since_ms: Option<u64>,
    /// Only points starting before this time (Unix milliseconds).
    #[serde(default)]
    pub until_ms: Option<u64>,
}

/// Bytes in both directions by the actual leaf at the time of transfer.
/// Unclassified bytes (including older points) remain in the total.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TrafficSplit {
    /// Bytes transferred directly.
    pub direct: u64,
    /// Bytes transferred by a proxy node.
    pub proxy: u64,
    /// Bytes transferred by a mesh endpoint.
    pub mesh: u64,
}

impl TrafficSplit {
    /// Combine disjoint samples.
    pub fn add(&mut self, other: Self) {
        self.direct = self.direct.saturating_add(other.direct);
        self.proxy = self.proxy.saturating_add(other.proxy);
        self.mesh = self.mesh.saturating_add(other.mesh);
    }
}

/// Traffic during one interval.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TrafficPoint {
    /// Start of the interval (Unix milliseconds).
    pub time_ms: u64,
    /// Length of the interval in milliseconds; the speed is the byte counts
    /// divided by it. Equal to the resolution's spacing, except that a
    /// second point covers the time since the previous sample.
    pub interval_ms: u64,
    /// Bytes through every outbound.
    #[serde(flatten)]
    pub total: TrafficBytes,
    /// Bytes per outbound; outbounds without traffic are left out. A
    /// selector's traffic counts toward the member it chose.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub outbounds: BTreeMap<String, TrafficBytes>,
    /// Classified at transfer time, never inferred from current tag names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<TrafficSplit>,
    /// The fastest sampling second within the interval, bytes per second
    /// from destinations back to clients; a second point's own speed.
    /// Missing (zero) on points saved before it was counted.
    #[serde(default, skip_serializing_if = "zero_count")]
    pub peak_download_rate: u64,
    /// The fastest sampling second within the interval, bytes per second
    /// from clients toward destinations.
    #[serde(default, skip_serializing_if = "zero_count")]
    pub peak_upload_rate: u64,
    /// The interval is still running; its counts grow until it ends.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
}

/// Traffic samples, oldest first.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct TrafficHistory {
    /// Spacing of the points.
    pub resolution: TrafficResolution,
    /// Points in time order. The minute, quarter-hour and hour
    /// resolutions end with the running interval, marked `partial`.
    pub points: Vec<TrafficPoint>,
}

/// One chart minute, identified by its start as returned by traffic.history.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrafficMinuteQuery {
    /// Start of the minute in Unix milliseconds.
    pub time_ms: u64,
}

/// Bytes moved by one flow in this minute, not its lifetime counters.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TrafficContribution {
    /// Flow identifier, as in flows.list.
    pub id: u64,
    /// Configuration generation of the flow.
    pub generation: u64,
    /// Flow start in Unix milliseconds.
    pub started_ms: u64,
    /// Application that opened the flow, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// Registrable domain, or the original label for historical contributions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    /// Network on admission. Older handovers may have no attribution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_id: Option<String>,
    /// Actual outbound when all these bytes have one attributable leaf.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outbound: Option<String>,
    /// Traffic contributed to this interval.
    #[serde(flatten)]
    pub bytes: TrafficBytes,
}

/// One sampling interval within a chart minute. Never add it to the minute.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct TrafficSlice {
    /// Sampling start in Unix milliseconds.
    pub time_ms: u64,
    /// Actual sampling duration. Rates are deltas divided by this duration.
    pub interval_ms: u64,
    /// All bytes in this sample, including unattributed bytes.
    pub total: TrafficBytes,
    /// Retained contributors, with the same identities as the minute rows.
    pub flows: Vec<TrafficContribution>,
}

/// One atomic snapshot. Flow bytes plus other equal the minute's totals.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct TrafficMinute {
    /// Absent if the point is no longer in the history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub point: Option<TrafficPoint>,
    /// Contributions retained for this minute.
    pub flows: Vec<TrafficContribution>,
    /// Last sample of the running minute. Check its time before displaying live rates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest: Option<TrafficSlice>,
    /// Sample that produced the minute's download peak, when retained.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_peak: Option<TrafficSlice>,
    /// Sample that produced the minute's upload peak, when retained.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload_peak: Option<TrafficSlice>,
    /// Bytes without a retained contribution, including overflow.
    pub other: TrafficBytes,
    /// What to call the sites in `flows`, as [`SiteKey::name`], by their
    /// `service`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub site_names: BTreeMap<String, String>,
}

/// Payload of the `system_resumed` event.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SystemResume {
    /// How long the system slept, in milliseconds, measured by the clock
    /// that keeps running during sleep against the one that stops. At
    /// least 30 seconds; zero when the time is unknown (a continued
    /// process).
    pub slept_ms: u64,
    /// Sleeps shorter than 30 seconds since the previous `system_resumed`.
    /// They are not wakes: nothing is announced or refreshed for them.
    #[serde(default)]
    pub short_sleeps: u64,
    /// How the daemon noticed.
    pub detected_by: ResumeSource,
}

/// Payload of the `memory_reclaimed` event.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MemoryReclaim {
    /// Who said memory was short.
    pub source: MemoryPressureSource,
    /// Bytes of idle buffers given back.
    pub freed_bytes: u64,
}

/// Who reported that memory was short.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MemoryPressureSource {
    /// The operating system's memory pressure notification (macOS, iOS).
    System,
    /// The app embedding the daemon (iOS, Android).
    Platform,
}

/// How the daemon noticed that the system slept.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ResumeSource {
    /// The operating system's power notification: IOKit on macOS, logind's
    /// `PrepareForSleep` on Linux.
    Notification,
    /// Without a notification: the clock that keeps running during sleep
    /// moved ahead of the one that stops, noticed the next time the daemon
    /// woke up for something else.
    ClockGap,
    /// The daemon itself was stopped (`SIGSTOP`, a suspended job) and got
    /// `SIGCONT`: like a sleep, time passed that it did not see. How long
    /// is not known, so `slept_ms` is 0.
    Continued,
}

/// Payload of the `traffic` event, sent once per sampling second while
/// someone subscribes to it.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct TrafficSample {
    /// The second's point, as `traffic.history` returns it.
    pub point: TrafficPoint,
    /// Flows that moved payload during the second, in ID order; the others
    /// had zero speed.
    pub flows: Vec<FlowTraffic>,
}

/// Bytes and speed of one flow.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct FlowTraffic {
    /// Flow ID.
    pub id: u64,
    /// Payload bytes relayed toward the destination so far.
    pub uploaded_bytes: u64,
    /// Payload bytes relayed back to the client so far.
    pub downloaded_bytes: u64,
    /// Upload speed in bytes per second over the second.
    pub upload_rate: u64,
    /// Download speed in bytes per second over the second.
    pub download_rate: u64,
    /// A host name learned for the flow after `flow_opened` (from the
    /// first data the relay moved), present in the first `traffic` event
    /// after it was learned only; `flows.list` has it from then on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    /// The registrable domain of [`FlowTraffic::domain`], as a flow's
    /// `registrable_domain`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registrable_domain: Option<String>,
    /// Historical service ID reported by older kernels only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    /// First-payload protocol observation, if routing requested it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sniff: Option<ProtocolObservation>,
    /// Executable name, or Android package name, when identified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
    /// The application the flow came from: the Android package, the macOS
    /// bundle identifier of the outermost app, or the executable's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// Where [`FlowTraffic::domain`] came from (always `sniff` today).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain_source: Option<DomainSource>,
    /// The flow's origin, when it changed with `app` or `process`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<FlowOrigin>,
    /// The flow's target, when it changed with `domain`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<FlowTarget>,
    /// The flow's stages, in the first `traffic` event after its first
    /// download only; `flows.list` has them from then on, and
    /// `flow_closed` the final ones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timing: Option<Box<FlowTiming>>,
}

/// Severity of a log entry, most severe first.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    /// Failures.
    Error,
    /// Problems the daemon worked around.
    Warn,
    /// Lifecycle and configuration changes.
    #[default]
    Info,
    /// Every flow.
    Debug,
    /// Everything.
    Trace,
}
impl LogLevel {
    /// Lower-case name, as on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warn => "warn",
            Self::Info => "info",
            Self::Debug => "debug",
            Self::Trace => "trace",
        }
    }
}

/// One line of the daemon's log. Messages never contain credentials:
/// failures are reported by category, as in a `flow_closed` event's `error`.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct LogEntry {
    /// Position in the log, increasing by one per kept entry since the
    /// daemon started; a reader resuming after a known entry skips those
    /// at or below its number.
    pub seq: u64,
    /// When it was logged (Unix milliseconds).
    pub time_ms: u64,
    /// Severity.
    pub level: LogLevel,
    /// What happened.
    pub message: String,
    /// The event this line logs, as `events.subscribe` sends it, so a
    /// client can show the line from its fields rather than the message.
    /// Absent from lines that log no event. A `component_error` here
    /// carries the category as its `message`, like the line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<Box<crate::Event>>,
}

/// Read the most recent log entries.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LogQuery {
    /// Maximum entries, defaulting to 100.
    #[serde(default = "page_size")]
    pub limit: u32,
    /// Least severe level returned; defaults to every level kept.
    #[serde(default)]
    pub level: Option<LogLevel>,
    /// Only entries before this sequence number, to page back.
    #[serde(default)]
    pub before_seq: Option<u64>,
}
impl Default for LogQuery {
    fn default() -> Self {
        Self {
            limit: page_size(),
            level: None,
            before_seq: None,
        }
    }
}

/// Recent log entries, oldest first.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct LogList {
    /// The newest matching entries, oldest first.
    pub entries: Vec<LogEntry>,
    /// Least severe level the daemon keeps; less severe entries are never
    /// recorded.
    pub level: LogLevel,
    /// Entries the daemon keeps at most; older ones are dropped.
    pub capacity: u64,
}

/// Event subscription parameters. Resubscribing replaces the filter and queue on this connection.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Subscribe {
    /// Accepted kinds. An omitted or empty list accepts every kind except
    /// the high-volume `traffic` and `log`, which are only sent when named.
    /// `log` accepts log entries of every level the daemon keeps;
    /// `log_error`, `log_warn`, `log_info` and `log_debug` accept entries
    /// of that level and more severe ones.
    #[serde(default)]
    pub kinds: Vec<crate::EventKind>,
    /// What happens on this paired device instead, by its `id` or name: a
    /// connection is for one device. The kinds its pages show can be asked
    /// for, and without any named those of them that are not high-volume. It
    /// starts with `there`, or with `away` and why; the subscription then
    /// stays, and `there` tells when the device is reached again and whether
    /// anything was missed. For the local control socket only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
}

/// Which Tailscale endpoints `tailscale.status` reports.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct TailscaleQuery {
    /// Only this endpoint; every Tailscale endpoint when omitted.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "name")]
    pub tag: Option<String>,
}

/// Choose a Tailscale endpoint's exit node at runtime, over its
/// `exit_node` setting.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TailscaleSetExitNode {
    /// Endpoint tag.
    #[serde(rename = "name")]
    pub tag: String,
    /// The peer to use, by name or tailnet address as `exit_node` takes
    /// it; `null` drops the choice, and `exit_node` applies again (unless
    /// `off`).
    pub node: Option<String>,
    /// Use no exit node, whatever `exit_node` says (with `node` null).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
}

/// How `tailscale.ping` pings a peer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TailscalePingType {
    /// Disco, over the direct path and DERP at once: shows how the peer is
    /// reached.
    #[default]
    Disco,
    /// TSMP inside the WireGuard tunnel: shows the tunnel works.
    Tsmp,
    /// An ICMP echo inside the tunnel.
    Icmp,
    /// An HTTP request to the peer's peerAPI.
    Peerapi,
}

/// Ping a device of the tailnet once.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TailscalePing {
    /// Endpoint tag.
    #[serde(rename = "name")]
    pub tag: String,
    /// The device: MagicDNS name, device name or tailnet address (or an
    /// address of a subnet one routes).
    pub peer: String,
    /// How; `disco` when omitted.
    #[serde(default, rename = "type")]
    pub kind: TailscalePingType,
}

/// A ping's answer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TailscalePingResult {
    /// The MagicDNS name of the peer that answered.
    pub peer: String,
    /// The address pinged.
    pub ip: String,
    /// The tailnet address of the peer that answered (for an address of a
    /// subnet it routes, not the address pinged).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_ip: Option<String>,
    /// Round trip in milliseconds.
    pub latency_ms: f64,
    /// For disco: the peer's UDP address the pong came from, when direct.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_address: Option<String>,
    /// For disco: the DERP region (its code) the pong came over, when
    /// relayed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay: Option<String>,
    /// The peer's peerAPI port, when the answer tells it (TSMP, peerAPI).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peerapi_port: Option<u16>,
}

/// Ask a Tailscale endpoint to log in now.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TailscaleLogin {
    /// Endpoint tag.
    #[serde(rename = "name")]
    pub tag: String,
}

/// A file the client opened itself and passed along with the request: on
/// the local control socket, as a descriptor (`SCM_RIGHTS`) sent with the
/// request's bytes. The daemon never opens a path a caller names. Not part
/// of the JSON; requests that need one fail without it.
#[derive(Clone, Default)]
pub struct PassedFile(std::sync::Arc<std::sync::Mutex<Option<std::fs::File>>>);

impl PassedFile {
    /// Wraps an open file.
    pub fn new(file: std::fs::File) -> Self {
        Self(std::sync::Arc::new(std::sync::Mutex::new(Some(file))))
    }
    /// Takes the file, once.
    pub fn take(&self) -> Option<std::fs::File> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}

impl std::fmt::Debug for PassedFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let present = self.0.lock().unwrap_or_else(|e| e.into_inner()).is_some();
        f.debug_tuple("PassedFile").field(&present).finish()
    }
}

/// Which Tailscale endpoints `tailscale.file.list` lists.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct TaildropQuery {
    /// Only this endpoint; every Tailscale endpoint when omitted.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "name")]
    pub tag: Option<String>,
}

/// A received file waiting in an endpoint's inbox.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaildropFile {
    /// Endpoint tag.
    #[serde(rename = "name")]
    pub tag: String,
    /// File name.
    #[serde(rename = "filename")]
    pub name: String,
    /// Size in bytes.
    pub size: u64,
    /// When it arrived (Unix milliseconds).
    pub received_ms: u64,
}

/// A writable regular file passed with the local update.take request.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AppUpdateTake {
    /// The destination descriptor, carried outside JSON.
    #[serde(skip)]
    #[schemars(skip)]
    pub file: PassedFile,
}

/// Take a waiting file: the daemon copies it into the file passed with the
/// request (open for writing, at its current offset), then removes it from
/// the inbox.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TaildropTake {
    /// Endpoint tag; may be omitted when there is one Tailscale endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "name")]
    pub tag: Option<String>,
    /// The waiting file's name.
    #[serde(rename = "filename")]
    pub name: String,
    /// Where to copy it, passed with the request.
    #[serde(skip)]
    #[schemars(skip)]
    pub file: PassedFile,
}

/// What `tailscale.file.take` copied.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct TaildropTaken {
    /// Bytes copied.
    pub size: u64,
}

/// Remove a waiting file.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TaildropDelete {
    /// Endpoint tag; may be omitted when there is one Tailscale endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "name")]
    pub tag: Option<String>,
    /// The waiting file's name.
    #[serde(rename = "filename")]
    pub name: String,
}

/// Send the file passed with the request (open for reading, a regular
/// file) to a device. Answers once the transfer started; `taildrop_sending`
/// events follow it.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TaildropSend {
    /// Endpoint tag; may be omitted when there is one Tailscale endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "name")]
    pub tag: Option<String>,
    /// The device: a peer's `id`, MagicDNS name (whole or its first label),
    /// device name or tailnet address. It must be a `taildrop_target` in
    /// `tailscale.status`.
    pub target: String,
    /// The name the device saves it under.
    #[serde(rename = "filename")]
    pub name: String,
    /// The transfer's identifier in events, 1 to 64 letters, digits, `-`
    /// or `_`; the daemon picks one when omitted. A client that follows the
    /// transfer on another connection picks it, so no event comes before it
    /// knows the identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The file, passed with the request.
    #[serde(skip)]
    #[schemars(skip)]
    pub file: PassedFile,
}

/// A transfer `tailscale.file.send` started.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct TaildropSendStarted {
    /// Its identifier.
    pub id: String,
}

/// Cancel an outgoing transfer.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TaildropCancel {
    /// Endpoint tag; may be omitted when there is one Tailscale endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "name")]
    pub tag: Option<String>,
    /// The transfer.
    pub id: String,
}

/// Taildrop on a running Tailscale endpoint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaildropStatus {
    /// Whether the tailnet lets this device send and receive files (the
    /// control server's `file-sharing` capability).
    pub enabled: bool,
    /// Received files waiting in the inbox for a client to take them.
    pub waiting: u64,
    /// Whether received files go straight into `taildrop_directory`
    /// instead of the inbox.
    pub to_directory: bool,
}

/// The payload of `taildrop_received` events.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaildropReceived {
    /// Endpoint tag.
    #[serde(rename = "name")]
    pub tag: String,
    /// File name, after renaming to avoid a clash.
    #[serde(rename = "filename")]
    pub name: String,
    /// Size in bytes.
    pub size: u64,
    /// The sending device's name.
    pub from: String,
}

/// Where an outgoing transfer is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TaildropSendState {
    /// Bytes are moving.
    Sending,
    /// The device has the whole file.
    Done,
    /// It failed; see `error`.
    Failed,
    /// Cancelled with `tailscale.file.cancel`.
    Canceled,
}

/// The payload of `taildrop_sending` events.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TaildropSending {
    /// Endpoint tag.
    #[serde(rename = "name")]
    pub tag: String,
    /// Transfer identifier.
    pub id: String,
    /// The receiving device's name.
    pub target: String,
    /// File name.
    #[serde(rename = "filename")]
    pub name: String,
    /// File size in bytes.
    pub size: u64,
    /// Bytes the device has, counting what it kept from an earlier,
    /// interrupted attempt.
    pub sent: u64,
    /// Where the transfer is.
    pub state: TaildropSendState,
    /// Why it failed, when `state` is `failed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
}

/// Where a Tailscale endpoint stands with its control server.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TailscaleState {
    /// Connecting to the control server or registering; also after a
    /// failure, while waiting to retry (see `error`).
    Starting,
    /// A user must open `login_url` to approve this node.
    NeedsLogin,
    /// The node key is registered, but the tailnet requires an admin to
    /// approve new devices and has not yet. The node logs in by itself once
    /// approved; nothing is needed on this side.
    NeedsApproval,
    /// Logged in: the node key is registered and the network map is
    /// current.
    Running,
}

/// How packets to a peer travel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TailscalePath {
    /// No WireGuard session with the peer right now (nothing was sent
    /// lately, or the handshake has not completed).
    Idle,
    /// Through the peer's DERP relay region (`relay`).
    Relay,
    /// Directly over UDP, to `direct_address`.
    Direct,
}

/// The exit node this endpoint is set to use (`exit_node`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TailscaleExitNode {
    /// What `exit_node` says: a name or tailnet address.
    pub selector: String,
    /// The MagicDNS name of the peer it names, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<String>,
    /// Whether traffic for destinations outside the tailnet goes to it now.
    pub usable: bool,
    /// Why it cannot be used, when `usable` is false: no such peer, it
    /// offers no approved exit route, it is offline, or its key expired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// Whether local networks stay off it (`exit_node_allow_lan_access`).
    pub allow_lan_access: bool,
    /// Whether it was chosen with `tailscale.set_exit_node`, over the
    /// `exit_node` setting (kept across restarts until dropped).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub chosen: bool,
}

/// Port mapping on the router of the default route (NAT-PMP, PCP or UPnP),
/// which lets peers reach this node directly through its NAT.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TailscalePortMapping {
    /// Whether the router answered over UPnP.
    pub upnp: bool,
    /// Whether the router answered over NAT-PMP.
    pub nat_pmp: bool,
    /// Whether the router answered over PCP.
    pub pcp: bool,
    /// The protocol of the mapping held: `nat-pmp`, `pcp` or `upnp`;
    /// omitted while there is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    /// The mapping's external address (`ip:port`), which peers are told
    /// first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_address: Option<String>,
}

/// This node as the tailnet sees it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TailscaleNode {
    /// MagicDNS name, without the final dot, such as `laptop.example.ts.net`.
    pub name: String,
    /// Device name as registered.
    pub hostname: String,
    /// Tailnet addresses.
    pub addresses: Vec<String>,
    /// Login name of the owning user, when the server reports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// When the node key expires (Unix milliseconds); omitted for keys that
    /// do not expire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_expiry_ms: Option<u64>,
    /// Subnets this node offers to route (`advertise_routes`), as prefixes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub advertised_routes: Vec<String>,
    /// Whether this node offers itself as an exit node
    /// (`advertise_exit_node`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub advertises_exit_node: bool,
    /// The routes the control server approved for this node: subnets it
    /// routes for the tailnet, and `0.0.0.0/0` or `::/0` when it may serve
    /// as an exit node. Advertised routes missing here await an admin.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub approved_routes: Vec<String>,
}

/// A peer in the tailnet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TailscalePeer {
    /// Identifier that stays the same across renames and key changes; what
    /// `tailscale_status` events refer to peers by.
    pub id: String,
    /// MagicDNS name, without the final dot.
    pub name: String,
    /// Device name the peer reported.
    pub hostname: String,
    /// Operating system the peer reported, such as `linux` or `macOS`.
    #[serde(default)]
    pub os: String,
    /// Version of that operating system, as the peer reported it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_version: Option<String>,
    /// Version of the peer's Tailscale client, such as `1.78.1-t…`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Tailnet addresses.
    pub addresses: Vec<String>,
    /// Whether the peer is connected to the control server; omitted when
    /// the server does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub online: Option<bool>,
    /// When the peer was last connected (Unix milliseconds), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_ms: Option<u64>,
    /// When the peer's node key expires (Unix milliseconds); omitted for
    /// keys that do not expire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_expiry_ms: Option<u64>,
    /// How packets to the peer travel now.
    pub path: TailscalePath,
    /// The peer's DERP region (its code, such as `fra`), used when `path`
    /// is `relay`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay: Option<String>,
    /// The peer's UDP address (`ip:port`, IPv6 in brackets) packets go to,
    /// when `path` is `direct`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_address: Option<String>,
    /// The DERP region's name, such as `Frankfurt`, when the map gives one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_name: Option<String>,
    /// Round trip to the peer in milliseconds while `path` is not `idle`:
    /// the latest disco ping of the direct path, or over DERP for `relay`
    /// (every 5 seconds while in use). Changes of it alone send no event,
    /// as with the traffic counters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<f64>,
    /// WireGuard bytes received from the peer since this node started
    /// talking to it; omitted for peers never talked to. Refreshed once a
    /// second; changes of the counters alone send no event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rx_bytes: Option<u64>,
    /// WireGuard bytes sent to the peer, as `rx_bytes`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tx_bytes: Option<u64>,
    /// When the latest WireGuard handshake with the peer completed (Unix
    /// milliseconds). Sessions are renewed every two minutes while in use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_handshake_ms: Option<u64>,
    /// Whether that handshake was the hybrid post-quantum one (ML-KEM-768
    /// with X25519; both peers at capability version 152 or later).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub post_quantum: bool,
    /// Subnets the peer publishes and the control server approved, as
    /// prefixes (exit routes excluded).
    #[serde(default)]
    pub subnets: Vec<String>,
    /// Whether this node routes to `subnets` (`accept_routes`).
    pub subnets_accepted: bool,
    /// Whether the peer offers itself as an exit node.
    pub exit_node: bool,
    /// Whether this endpoint uses the peer as its exit node now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exit_node_in_use: bool,
    /// ACL tags.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Whether this node can send files to the peer (Taildrop): file
    /// sharing is on, the peer belongs to the same user (or the ACL makes
    /// it a target) and runs a peerAPI.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub taildrop_target: bool,
}

/// The state of one Tailscale endpoint. `tailscale_status` events carry it
/// with only the peers that changed (see [`TailscaleStatusUpdate`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TailscaleStatus {
    /// Last relay verification after system wake.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_relay: Option<crate::Reason>,
    /// Routing refusal or direct retry of a control or DERP request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_decision: Option<crate::Reason>,
    /// Endpoint tag.
    #[serde(rename = "name")]
    pub tag: String,
    /// Login state.
    pub state: TailscaleState,
    /// The URL to approve this node, while `state` is `needs_login`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_url: Option<String>,
    /// While `state` is `needs_login`: this device was logged in before, and
    /// the login no longer holds. Only then does the kernel ask for the user
    /// ([`AttentionKind::TailscaleNeedsLogin`]); one never logged in waits.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub login_lapsed: bool,
    /// The last failure (connecting, registering, the network map or the home
    /// relay), cleared once things work again. It reads `<category>:
    /// <detail>`, with the category one of `control`, `relay`, `state` and
    /// `config`; accounts logged in over HTTP get only the category, since
    /// details can quote server responses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// This node, once logged in and the network map arrived.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<Box<TailscaleNode>>,
    /// The tailnet's MagicDNS suffix, such as `example.ts.net`, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub magic_dns_suffix: Option<String>,
    /// The home DERP region's code, once chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_relay: Option<String>,
    /// The home DERP region's name, when the map gives one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_relay_name: Option<String>,
    /// The exit node in use: the one chosen with `tailscale.set_exit_node`,
    /// else the `exit_node` setting's; omitted when neither names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_node: Option<Box<TailscaleExitNode>>,
    /// What the `exit_node` setting says, when it names one (a choice made
    /// with `tailscale.set_exit_node` may override it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configured_exit_node: Option<String>,
    /// Whether `tailscale.set_exit_node` chose to use no exit node, over
    /// the setting.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exit_node_off: bool,
    /// Port mapping on the router, once probed (direct paths on, with a
    /// private IPv4 gateway).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port_mapping: Option<TailscalePortMapping>,
    /// Taildrop, once logged in and the network map arrived.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taildrop: Option<TaildropStatus>,
    /// Peers, sorted by name.
    #[serde(default)]
    pub peers: Vec<TailscalePeer>,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
}

/// The payload of `tailscale_status` events: an endpoint's state with
/// every field but the peers whole, and the peers as changes since the
/// endpoint's previous event.
///
/// To keep a copy current, subscribe first, then call `tailscale.status`,
/// then apply each event: take the top-level fields as they are; with
/// `complete`, replace the peer list with `peers`; otherwise replace or add
/// each peer of `peers` by `id` and drop the ones in `removed`. The first
/// event of an endpoint after the daemon starts it (again) is `complete`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TailscaleStatusUpdate {
    /// Last relay verification after system wake.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_relay: Option<crate::Reason>,
    /// Endpoint tag.
    #[serde(rename = "name")]
    pub tag: String,
    /// Login state.
    pub state: TailscaleState,
    /// As in `tailscale.status`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_url: Option<String>,
    /// As in `tailscale.status`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub login_lapsed: bool,
    /// As in `tailscale.status`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// As in `tailscale.status`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<Box<TailscaleNode>>,
    /// As in `tailscale.status`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub magic_dns_suffix: Option<String>,
    /// As in `tailscale.status`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_relay: Option<String>,
    /// As in `tailscale.status`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_relay_name: Option<String>,
    /// As in `tailscale.status`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_node: Option<Box<TailscaleExitNode>>,
    /// As in `tailscale.status`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configured_exit_node: Option<String>,
    /// As in `tailscale.status`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exit_node_off: bool,
    /// As in `tailscale.status`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port_mapping: Option<TailscalePortMapping>,
    /// As in `tailscale.status`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taildrop: Option<TaildropStatus>,
    /// Whether `peers` is the whole list rather than the changes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub complete: bool,
    /// Peers that are new or changed (any field but the traffic counters),
    /// sorted by name; every peer when `complete`.
    #[serde(default)]
    pub peers: Vec<TailscalePeer>,
    /// The `id`s of peers that left the network map.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
}

impl TailscaleStatusUpdate {
    /// The changes from `previous` (the state the last event described, or
    /// `None` for a complete event) to `current`. `None` when nothing but
    /// traffic counters changed.
    pub fn between(previous: Option<&TailscaleStatus>, current: &TailscaleStatus) -> Option<Self> {
        let mut update = Self {
            wake_relay: current.wake_relay.clone(),
            tag: current.tag.clone(),
            state: current.state,
            login_url: current.login_url.clone(),
            login_lapsed: current.login_lapsed,
            error: current.error.clone(),
            details: current.details.clone(),
            node: current.node.clone(),
            magic_dns_suffix: current.magic_dns_suffix.clone(),
            home_relay: current.home_relay.clone(),
            home_relay_name: current.home_relay_name.clone(),
            exit_node: current.exit_node.clone(),
            configured_exit_node: current.configured_exit_node.clone(),
            exit_node_off: current.exit_node_off,
            port_mapping: current.port_mapping.clone(),
            taildrop: current.taildrop.clone(),
            complete: previous.is_none(),
            peers: Vec::new(),
            removed: Vec::new(),
        };
        let Some(previous) = previous else {
            update.peers = current.peers.clone();
            return Some(update);
        };
        // Counters move with every packet and latency with every ping; they
        // alone are no news.
        let quiet = |p: &TailscalePeer| TailscalePeer {
            rx_bytes: None,
            tx_bytes: None,
            latency_ms: None,
            ..p.clone()
        };
        let before: std::collections::HashMap<&str, &TailscalePeer> =
            previous.peers.iter().map(|p| (p.id.as_str(), p)).collect();
        update.peers = current
            .peers
            .iter()
            .filter(|p| {
                before
                    .get(p.id.as_str())
                    .is_none_or(|old| quiet(old) != quiet(p))
            })
            .cloned()
            .collect();
        let now: std::collections::HashSet<&str> =
            current.peers.iter().map(|p| p.id.as_str()).collect();
        update.removed = previous
            .peers
            .iter()
            .filter(|p| !now.contains(p.id.as_str()))
            .map(|p| p.id.clone())
            .collect();
        let same_top = TailscaleStatus {
            peers: Vec::new(),
            ..previous.clone()
        } == TailscaleStatus {
            peers: Vec::new(),
            ..current.clone()
        };
        if same_top && update.peers.is_empty() && update.removed.is_empty() {
            return None;
        }
        Some(update)
    }
}

/// A request to update one node subscription.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubscriptionUpdate {
    /// Configured subscription tag.
    #[serde(rename = "name")]
    pub tag: String,
    /// The configuration it belongs to; the one in use when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

/// Text to import without applying it.
#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubscriptionParse {
    /// Clash YAML, sing-box JSON or share links.
    pub text: String,
    /// Optional processing steps to preview.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub process: Vec<rivulet_config::subscriptions::ProcessStep>,
}
impl std::fmt::Debug for SubscriptionParse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubscriptionParse").finish_non_exhaustive()
    }
}

/// Processing steps to try on a subscription's last loaded source content.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubscriptionPreview {
    /// Configured subscription tag.
    #[serde(rename = "name")]
    pub tag: String,
    /// Steps to try in order, starting from the original content.
    pub process: Vec<rivulet_config::subscriptions::ProcessStep>,
}

/// The effects of processing cached subscription content.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct SubscriptionPreviewResult {
    /// Effects of the previewed steps, in execution order.
    pub process: Vec<rivulet_config::subscriptions::ProcessEffect>,
}

/// Outbound configurations produced by parsing an import.
#[derive(Serialize, Deserialize, JsonSchema)]
pub struct SubscriptionImport {
    /// Accepted nodes, in processed order.
    #[serde(rename = "nodes")]
    pub outbounds: Vec<Value>,
    /// Rejected entries with a reason.
    pub skipped: Vec<rivulet_config::subscriptions::Skip>,
    /// Effects of the previewed steps, in execution order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub process: Vec<rivulet_config::subscriptions::ProcessEffect>,
}

impl std::fmt::Debug for SubscriptionImport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubscriptionImport")
            .field("count", &self.outbounds.len())
            .finish_non_exhaustive()
    }
}

/// Counts of subscription nodes skipped for one reason.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct SubscriptionSkipped {
    /// Why the nodes were skipped.
    pub reason: rivulet_config::subscriptions::SkipReason,
    /// Number of nodes skipped for this reason.
    pub count: usize,
    /// Credential-free example of the problem.
    pub example: String,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
}

/// The last usable content and update schedule for a node subscription.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct SubscriptionStatus {
    /// Most recent direct retry or routing refusal for this component.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_decision: Option<crate::Reason>,
    /// Subscription tag, also the automatic selector's tag.
    #[serde(rename = "name")]
    pub tag: String,
    /// Local file or HTTP download.
    #[serde(rename = "type")]
    pub kind: RuleSetType,
    /// Time when usable content last changed, in Unix milliseconds.
    pub updated_ms: Option<u64>,
    /// Time of the last update, in Unix milliseconds, whether it brought
    /// anything new or failed. A local file has none until it is read again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_ms: Option<u64>,
    /// Number of accepted nodes.
    pub nodes: usize,
    /// Rejected node counts by reason.
    pub skipped: Vec<SubscriptionSkipped>,
    /// Effects of the steps on the last usable content, in execution order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub process: Vec<rivulet_config::subscriptions::ProcessEffect>,
    /// Quota information sent by the server, when available.
    pub userinfo: Option<rivulet_config::subscriptions::UserInfo>,
    /// How often a remote one is downloaded: as the configuration says, else
    /// as the provider does, else the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_interval_ms: Option<u64>,
    /// Next scheduled update in Unix milliseconds, when scheduled.
    pub next_update_ms: Option<u64>,
    /// How long before `userinfo.expire` the kernel raises `subscription_expiring`, in
    /// milliseconds; a client that reminds while the kernel does not run reads it here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expiring_ms: Option<u64>,
    /// Category of the last failure, if the latest check failed.
    pub category: Option<crate::RuleSetErrorKind>,
    /// Description of the last failure, with URL queries hidden.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
}

/// Changes to the nodes in a refreshed subscription.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct SubscriptionChange {
    /// Subscription tag.
    #[serde(rename = "name")]
    pub tag: String,
    /// Number of newly available nodes.
    pub added: usize,
    /// Number of nodes no longer present.
    pub removed: usize,
    /// Number of nodes that changed display name.
    pub renamed: usize,
}

/// Which rule sets `rule_set.update` updates.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct RuleSetUpdate {
    /// Rule-set tags; every rule set when empty. Unknown tags fail with
    /// `not_found`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[serde(rename = "names")]
    pub tags: Vec<String>,
}

/// Where a rule set comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RuleSetType {
    /// A local file, reloaded when it changes.
    Local,
    /// A download, cached in the cache directory and updated on a schedule.
    Remote,
}

/// What the last update check of a remote rule set gave.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RuleSetResult {
    /// New content was downloaded and is in effect.
    Updated,
    /// The server confirmed the cached copy.
    NotModified,
    /// The download or its content failed (see `error`); the cached copy,
    /// if any, stays in effect.
    Failed,
}

fn zero_count(value: &u64) -> bool {
    *value == 0
}

/// The state of one rule set, as `rule_set.list` and `rule_set.update`
/// report it.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct RuleSetStatus {
    /// Most recent direct retry or routing refusal for this component.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_decision: Option<crate::Reason>,
    /// Rule-set tag.
    #[serde(rename = "name")]
    pub tag: String,
    /// Local file or download.
    #[serde(rename = "type")]
    pub kind: RuleSetType,
    /// `source`, `binary`, `mihomo-yaml`, `mihomo-text`, `mihomo-mrs` or `surge-domain`.
    pub format: String,
    /// The configured path of a local rule set, the URL of a remote one.
    pub source: String,
    /// The file the rules are read from: the local file (relative paths
    /// resolved), or the cache file of a remote rule set once it has one.
    /// Only its name for whoever may only look.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Entries (top-level rules) in effect; 0 for a remote rule set that
    /// has not been downloaded yet. A sing-box `.srs` usually has a single
    /// entry holding all its values; see `items`.
    pub entries: u64,
    /// How many values of each kind the entries hold together.
    #[serde(default)]
    pub items: RuleSetItems,
    /// Entries skipped by reason or unsupported mihomo rule type.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub skipped: BTreeMap<String, u64>,
    /// Occurrences of the ignored mihomo flag in recognized entries.
    #[serde(default, skip_serializing_if = "zero_count")]
    pub no_resolve: u64,
    /// When the content last changed (Unix milliseconds): the file's
    /// modification time for a local rule set, the last download that
    /// brought new content for a remote one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at_ms: Option<u64>,
    /// Remote only: when the server was last asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_at_ms: Option<u64>,
    /// Remote only: what the last check since the daemon started gave.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<RuleSetResult>,
    /// Remote only: why the last check failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Remote only: what kind of failure the last check was, as in
    /// `rule_set_failed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<crate::RuleSetErrorKind>,
    /// Remote only: when the next check is due (Unix milliseconds);
    /// omitted while one runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_update_ms: Option<u64>,
    /// Remote only: the configured `update_interval`, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_interval_ms: Option<u64>,
    /// Remote only: the outbound or endpoint downloads go through; direct
    /// when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_detour: Option<String>,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
}

/// Severity of a [`RuleFinding`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FindingLevel {
    /// The rule's scope is narrower than it may look.
    Hint,
    /// The rule can never match.
    Warning,
}

/// A non-fatal finding about one rule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RuleFinding {
    /// `route` or `dns`.
    pub policy: String,
    /// Zero-based rule index.
    pub rule: u64,
    /// The rule's `name`, if it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Severity.
    pub level: FindingLevel,
    /// What was found.
    pub message: String,
    /// For a rule an earlier rule always matches first: that rule's
    /// zero-based index. Reported only when it is certain from the
    /// conditions (rule-set contents included).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadowed_by: Option<u64>,
    /// The `name` of the rule in `shadowed_by`, if it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadowed_by_name: Option<String>,
}

/// How many values of each kind a rule set holds, over all its entries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RuleSetItems {
    /// Exact domains (`domain`).
    pub domain: u64,
    /// Domain suffixes (`domain_suffix`).
    pub domain_suffix: u64,
    /// Domain keywords (`domain_keyword`).
    pub domain_keyword: u64,
    /// Domain regular expressions (`domain_regex`).
    pub domain_regex: u64,
    /// Destination address ranges (`ip_cidr`).
    pub ip_cidr: u64,
    /// Source address ranges (`source_ip_cidr`).
    pub source_ip_cidr: u64,
}

/// `domain.registrable` parameters.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RegistrableRequest {
    /// Domain names in ASCII (Punycode for international ones), as
    /// connections show them; at most 1000.
    pub names: Vec<String>,
}

/// The registrable domain of one name, by the public suffix list the
/// kernel carries (the one Chromium ships, both its sections).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Registrable {
    /// The name as asked.
    pub name: String,
    /// The public suffix and the one label before it, such as
    /// `example.co.uk` for `www.example.co.uk`; absent when the name is a
    /// public suffix itself (`co.uk`, `github.io`) or not a domain name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registrable_domain: Option<String>,
    /// The public suffix (`co.uk`); absent when the name is not a domain
    /// name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_suffix: Option<String>,
}

/// `rule_set.match` parameters.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RuleSetMatchRequest {
    /// A domain name or an IP address (IPv6 with or without brackets).
    pub target: String,
}

/// The loaded rule sets a domain or address matches, and the entries.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct RuleSetMatch {
    /// The target as asked.
    pub target: String,
    /// Matching entries, by rule set in tag order and entry order.
    pub matches: Vec<RuleSetHit>,
    /// Rule sets that could not be searched, with why: a remote one not
    /// downloaded yet, or a file that changed or became unreadable since it
    /// was loaded.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unavailable: Vec<RuleSetUnavailable>,
}

/// An entry of a rule set that holds for the target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RuleSetHit {
    /// Rule-set tag.
    #[serde(rename = "name")]
    pub tag: String,
    /// Zero-based entry (top-level rule) index.
    pub entry: u64,
    /// One-based source line when the file is a mihomo provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    /// The field that matched: `domain`, `domain_suffix`,
    /// `domain_keyword`, `domain_regex`, `domain_wildcard` or `ip_cidr`.
    pub field: String,
    /// The value that matched, as the rule set has it; an address range as
    /// a prefix when it is one, otherwise `first-last`.
    pub value: String,
    /// The entry also has conditions on other facts (ports, network, an
    /// inverted part…), which were not evaluated: it matches only when
    /// they hold too.
    pub other_conditions: bool,
}

/// A rule set `rule_set.match` could not search.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RuleSetUnavailable {
    /// Rule-set tag.
    #[serde(rename = "name")]
    pub tag: String,
    /// Why.
    pub reason: String,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
}

/// Matches of the route rules, as `route.hits` returns them.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct RouteHits {
    /// One item per route rule, in configuration order.
    pub rules: Vec<RuleHit>,
    /// Counts for inferred rules, keyed by configuration fact.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub inferred: BTreeMap<String, HitCount>,
    /// Flows no rule matched, which went to `route.final`.
    #[serde(rename = "final")]
    pub fallback: HitCount,
}

/// How often a route rule matched.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RuleHit {
    /// Zero-based position in `route.rules`.
    pub index: u64,
    /// The rule's `name`, if it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Counts.
    #[serde(flatten)]
    pub count: HitCount,
}

/// Matches since the rule was added or since its conditions or where it
/// sends flows changed; for `final`, since its target changed. Another
/// name, comment or position does not begin it anew, nor does turning the
/// rule off and on, nor a restart. Rules with the same conditions and
/// target are told apart by their order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HitCount {
    /// Flows and datagram destinations routed by it.
    pub hits: u64,
    /// When it last matched (Unix milliseconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_hit_ms: Option<u64>,
    /// When counting began (Unix milliseconds): a rule without a match says
    /// little before it has been counted for a while.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<u64>,
}

/// What `route.preview` found: how the kept flows would be routed by the
/// candidate's route rules.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct RoutePreview {
    /// Generation the candidate was based on.
    pub base_generation: u64,
    /// Flows evaluated: the active ones and the recently closed and
    /// rejected ones the engine keeps, except those refused before routing
    /// (by the flow limit).
    pub flows: u64,
    /// The flows whose route differs (another outbound or endpoint, or a
    /// rejection instead of a route or the reverse), active ones first in
    /// ID order, then closed and rejected ones newest first.
    pub changed: Vec<RouteChange>,
}

/// What the first payload revealed while routing a flow.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProtocolObservation {
    /// Application protocol, absent when the data did not identify one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    /// Total sniffing time in milliseconds.
    pub elapsed_ms: u64,
}

/// A flow `route.preview` would route differently.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct RouteChange {
    /// Flow identifier, as `flows.list` reports it.
    pub flow: u64,
    /// Whether the flow is active, closed or was rejected.
    pub scope: FlowScope,
    /// Flow transport.
    pub network: Network,
    /// Destination address.
    pub destination: String,
    /// The host name shown for the flow, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    /// First-payload protocol observation, if routing requested it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sniff: Option<ProtocolObservation>,
    /// Executable name, or Android package name, when routing identified it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
    /// Under the rules in effect.
    pub before: RouteOutcome,
    /// Under the candidate's rules.
    pub after: RouteOutcome,
}

/// Which rule a preview evaluation chose and what it does.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RouteOutcome {
    /// Stable fact key of the matching inferred rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inferred: Option<String>,
    /// Zero-based index of the matching user rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<u64>,
    /// The matching rule's `name`, if it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The outbound or endpoint the rule (or `route.final`) names;
    /// absent for a rejection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outbound: Option<String>,
    /// How the flow is refused, for a rejection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reject: Option<crate::RejectMethod>,
    /// A rule asked for the destination's addresses and the flow had no
    /// resolution to reuse: the preview does not resolve, so that rule's IP
    /// conditions counted as not holding.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unresolved: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(id: &str, online: bool) -> TailscalePeer {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": format!("{id}.tailnet.example"), "hostname": id,
            "addresses": ["100.64.0.2"], "online": online, "path": "idle",
            "subnets_accepted": false, "exit_node": false
        }))
        .unwrap()
    }

    fn status(peers: Vec<TailscalePeer>) -> TailscaleStatus {
        serde_json::from_value(
            serde_json::json!({"name": "ts", "state": "running", "peers": peers}),
        )
        .unwrap()
    }

    #[test]
    fn tailscale_updates_carry_changed_peers() {
        let first = status(vec![peer("a", true), peer("b", true)]);
        let full = TailscaleStatusUpdate::between(None, &first).unwrap();
        assert!(full.complete && full.peers.len() == 2 && full.removed.is_empty());

        // Counters alone are no news.
        let mut counted = first.clone();
        counted.peers[0].rx_bytes = Some(10);
        assert_eq!(TailscaleStatusUpdate::between(Some(&first), &counted), None);

        // One peer changes, one leaves, one arrives.
        let mut next = status(vec![peer("a", false), peer("c", true)]);
        next.peers[0].rx_bytes = Some(10);
        let update = TailscaleStatusUpdate::between(Some(&counted), &next).unwrap();
        assert!(!update.complete);
        let ids: Vec<&str> = update.peers.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["a", "c"]);
        assert_eq!(update.removed, ["b"]);

        // A top-level change alone still sends an event, without peers.
        let mut failing = next.clone();
        failing.error = Some("relay: down".into());
        let update = TailscaleStatusUpdate::between(Some(&next), &failing).unwrap();
        assert!(update.peers.is_empty() && update.error.is_some());
        let value = serde_json::to_value(&update).unwrap();
        assert!(
            value.get("complete").is_none() && value.get("removed").is_none(),
            "{value}"
        );
    }
}
