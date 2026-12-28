//! The kernel's conclusions about networks, nodes, sites and the device: one
//! view over the runtime observations, the inferences and the attention table
//! (`conclusions.list` and the `conclusion_*` events). The original methods
//! and events stay; the apps and the CLI read this view.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// What the user is told of a conclusion or an event, lowest first. The
/// kernel decides it; the apps only draw by it.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ConclusionLevel {
    /// Weak evidence, no action or internal state: only in
    /// `conclusions.list` with `all`, the CLI's `--all` and reports.
    RecordOnly,
    /// Not a problem: a change of network, configuration, mode or node the
    /// timeline shows.
    Passing,
    /// The kernel changed how it connects and the experience is back: a
    /// neutral mark on the home page's layer, no notification.
    Handled,
    /// Nothing for the user to do, but it explains what they feel. Not
    /// notified by default; the apps' settings can turn it on.
    TellsWhy,
    /// One action of the user's solves it: notified by default.
    NeedsYou,
}

impl ConclusionLevel {
    /// Whether the apps notify of it unless the user turned that off.
    pub fn notifies_by_default(self) -> bool {
        self == Self::NeedsYou
    }
}

/// What a conclusion says.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ConclusionKind {
    /// IPv6 is unreachable on the path while IPv4 works.
    Ipv6Unreachable,
    /// QUIC goes unanswered on the path while TCP to port 443 works.
    QuicUnreachable,
    /// The path loses large packets.
    MtuBlackhole,
    /// The network sends everything to a login page first.
    CaptivePortal,
    /// The network's DNS answered names with destinations that cannot be
    /// reached directly; one per network, however many names.
    SuspectDns,
    /// A proxy node chosen by the user stopped working while the network
    /// works.
    NodeDown,
    /// Every member of an automatic group fails.
    GroupDown,
    /// The local network is slower or loses more than usual, whatever goes
    /// through it.
    LocalNetworkSlow,
    /// The local network fails flows whatever way they take.
    LocalNetworkFailing,
    /// The DNS servers of the local network answer later than usual.
    DnsSlow,
    /// The DNS servers of the local network do not answer.
    DnsFailing,
    /// A site fails more often than usual while others get through.
    ServiceDown,
    /// A node the user chose is slower, loses packets or fails more often
    /// than usual.
    NodeSlow,
    /// An inference that something is slower than usual, without a cause
    /// that warrants more.
    Slower,
    /// An inference that something fails more often than usual, without a
    /// cause that warrants more.
    FailingMore,
    /// Another program changed the device's capture.
    CaptureExternal,
    /// A node subscription expires within 3 days.
    SubscriptionExpiring,
    /// A node subscription expired.
    SubscriptionExpired,
    /// A node subscription has 10% of its traffic left or less.
    SubscriptionQuotaLow,
    /// A node subscription used up its traffic.
    SubscriptionUsedUp,
    /// A rule set matches nothing until an update succeeds.
    RuleSetEmpty,
    /// A Tailscale endpoint needs a user to log in.
    TailscaleNeedsLogin,
    /// A Tailscale endpoint waits for an admin to approve it.
    TailscaleNeedsApproval,
    /// The managed configuration could not update.
    ManagedFailed,
    /// New flows keep being refused: every flow slot is in use.
    FlowLimit,
    /// State files keep failing to be written.
    StateNotSaved,
    /// A paired device looks at this one.
    DeviceViewing,
    /// A change of a paired device was not confirmed and stays, as it could
    /// not be taken back.
    ChangeLeft,
}

impl ConclusionKind {
    /// Every kind, for the checks and the text table.
    pub const ALL: [Self; 28] = [
        Self::Ipv6Unreachable,
        Self::QuicUnreachable,
        Self::MtuBlackhole,
        Self::CaptivePortal,
        Self::SuspectDns,
        Self::NodeDown,
        Self::GroupDown,
        Self::LocalNetworkSlow,
        Self::LocalNetworkFailing,
        Self::DnsSlow,
        Self::DnsFailing,
        Self::ServiceDown,
        Self::NodeSlow,
        Self::Slower,
        Self::FailingMore,
        Self::CaptureExternal,
        Self::SubscriptionExpiring,
        Self::SubscriptionExpired,
        Self::SubscriptionQuotaLow,
        Self::SubscriptionUsedUp,
        Self::RuleSetEmpty,
        Self::TailscaleNeedsLogin,
        Self::TailscaleNeedsApproval,
        Self::ManagedFailed,
        Self::FlowLimit,
        Self::StateNotSaved,
        Self::DeviceViewing,
        Self::ChangeLeft,
    ];

    /// The kind's name on the wire.
    pub fn name(self) -> &'static str {
        match self {
            Self::Ipv6Unreachable => "ipv6_unreachable",
            Self::QuicUnreachable => "quic_unreachable",
            Self::MtuBlackhole => "mtu_blackhole",
            Self::CaptivePortal => "captive_portal",
            Self::SuspectDns => "suspect_dns",
            Self::NodeDown => "node_down",
            Self::GroupDown => "group_down",
            Self::LocalNetworkSlow => "local_network_slow",
            Self::LocalNetworkFailing => "local_network_failing",
            Self::DnsSlow => "dns_slow",
            Self::DnsFailing => "dns_failing",
            Self::ServiceDown => "service_down",
            Self::NodeSlow => "node_slow",
            Self::Slower => "slower",
            Self::FailingMore => "failing_more",
            Self::CaptureExternal => "capture_external",
            Self::SubscriptionExpiring => "subscription_expiring",
            Self::SubscriptionExpired => "subscription_expired",
            Self::SubscriptionQuotaLow => "subscription_quota_low",
            Self::SubscriptionUsedUp => "subscription_used_up",
            Self::RuleSetEmpty => "rule_set_empty",
            Self::TailscaleNeedsLogin => "tailscale_needs_login",
            Self::TailscaleNeedsApproval => "tailscale_needs_approval",
            Self::ManagedFailed => "managed_failed",
            Self::FlowLimit => "flow_limit",
            Self::StateNotSaved => "state_not_saved",
            Self::DeviceViewing => "device_viewing",
            Self::ChangeLeft => "change_left",
        }
    }
}

/// What kind of thing a conclusion is about.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ConclusionObjectKind {
    /// A network, by its identifier (see `network.list`).
    Network,
    /// A proxy node, by its outbound tag.
    Node,
    /// A group, by its outbound tag.
    Group,
    /// A site, by its registrable domain.
    Site,
    /// An application, by its identity.
    App,
    /// The device: its capture, its configuration, who looks at it.
    Device,
    /// A node subscription, by its tag.
    Subscription,
    /// A rule set, by its tag.
    RuleSet,
    /// An endpoint (Tailscale, WireGuard), by its tag.
    Endpoint,
}

impl ConclusionObjectKind {
    /// Every kind, for the text table.
    pub const ALL: [Self; 9] = [
        Self::Network,
        Self::Node,
        Self::Group,
        Self::Site,
        Self::App,
        Self::Device,
        Self::Subscription,
        Self::RuleSet,
        Self::Endpoint,
    ];

    /// The kind's name on the wire.
    pub fn name(self) -> &'static str {
        match self {
            Self::Network => "network",
            Self::Node => "node",
            Self::Group => "group",
            Self::Site => "site",
            Self::App => "app",
            Self::Device => "device",
            Self::Subscription => "subscription",
            Self::RuleSet => "rule_set",
            Self::Endpoint => "endpoint",
        }
    }
}

/// What a conclusion is about.
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
pub struct ConclusionObject {
    /// Which kind of thing.
    pub kind: ConclusionObjectKind,
    /// Which one: a network identifier, an outbound or other tag, a
    /// registrable domain; `capture`, `system_proxy`, `tun`, the managed
    /// profile's host or the `id` of a paired device for the device. Empty for a network before it is
    /// identified.
    pub name: String,
}

/// What a conclusion depends on, which decides what it is remembered by.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConclusionScope {
    /// One Wi-Fi or wired network.
    LocalNetwork,
    /// A cellular carrier, wherever the device attaches: learned from two
    /// or more access networks of the carrier.
    Carrier,
    /// A cellular carrier at one access network (where it attaches to the
    /// carrier's core network).
    Access,
    /// One running instance of a proxy node.
    NodeInstance,
    /// The device and its configuration.
    Device,
    /// A name, for a short while.
    Name,
}

/// What the kernel does about a conclusion.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConclusionAction {
    /// Connections on the path dial IPv4 only (direct), or hand the name
    /// to the node.
    DialIpv4,
    /// QUIC on the path is refused at once, so clients fall back to TCP.
    RefuseQuic,
    /// TCP connections on the path fit a path MTU of 1280.
    ClampSegments,
    /// Names the network's DNS answered suspiciously are routed again
    /// without that answer.
    Reroute,
    /// Connections to the login page go direct.
    PortalDirect,
}

impl ConclusionAction {
    /// Every action, for the text table.
    pub const ALL: [Self; 5] = [
        Self::DialIpv4,
        Self::RefuseQuic,
        Self::ClampSegments,
        Self::Reroute,
        Self::PortalDirect,
    ];

    /// The action's name on the wire.
    pub fn name(self) -> &'static str {
        match self {
            Self::DialIpv4 => "dial_ipv4",
            Self::RefuseQuic => "refuse_quic",
            Self::ClampSegments => "clamp_segments",
            Self::Reroute => "reroute",
            Self::PortalDirect => "portal_direct",
        }
    }
}

/// A button the apps show with a conclusion. The kernel names it; its
/// words and what it does are the apps'.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConclusionButton {
    /// Opens the group's or the node's choice of members.
    OpenGroup,
    /// Opens the login page: the portal's (`args.portal`) or Tailscale's
    /// (`args.login_url`).
    Login,
    /// Goes direct for a while (`captive.bypass`).
    TemporaryDirect,
    /// Puts the capture back.
    RestoreCapture,
    /// Opens the rule set.
    OpenRuleSet,
    /// Tries the managed update again.
    RetryManaged,
    /// Opens the node subscription.
    OpenSubscription,
    /// Opens the page of the paired device (`args.device`).
    OpenDevice,
    /// Shows the change a paired device made (`args.change`).
    OpenChange,
}

impl ConclusionButton {
    /// Every button, for the text table.
    pub const ALL: [Self; 9] = [
        Self::OpenGroup,
        Self::Login,
        Self::TemporaryDirect,
        Self::RestoreCapture,
        Self::OpenRuleSet,
        Self::RetryManaged,
        Self::OpenSubscription,
        Self::OpenDevice,
        Self::OpenChange,
    ];

    /// The button's name on the wire.
    pub fn name(self) -> &'static str {
        match self {
            Self::OpenGroup => "open_group",
            Self::Login => "login",
            Self::TemporaryDirect => "temporary_direct",
            Self::RestoreCapture => "restore_capture",
            Self::OpenRuleSet => "open_rule_set",
            Self::RetryManaged => "retry_managed",
            Self::OpenSubscription => "open_subscription",
            Self::OpenDevice => "open_device",
            Self::OpenChange => "open_change",
        }
    }
}

/// What a conclusion rests on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ConclusionEvidence {
    /// Pieces of evidence: failures, stalls, names, flows, as the kind
    /// counts them.
    pub count: u64,
    /// When the first came (Unix milliseconds).
    pub first_ms: u64,
    /// When the latest came.
    pub last_ms: u64,
}

/// A conclusion that holds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Conclusion {
    /// The kind and the object, such as `ipv6_unreachable:network:1f2e…`:
    /// one conclusion per key at a time.
    pub key: String,
    /// What it says.
    pub kind: ConclusionKind,
    /// What it is about.
    pub object: ConclusionObject,
    /// What the user is told.
    pub level: ConclusionLevel,
    /// What it depends on.
    pub scope: ConclusionScope,
    /// What it rests on.
    pub evidence: ConclusionEvidence,
    /// What the kernel does about it, if anything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<ConclusionAction>,
    /// The buttons the apps show with it, the first the main one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub buttons: Vec<ConclusionButton>,
    /// The key of its sentence in the text table (`apps/text.toml`).
    pub text: String,
    /// The sentence's named values: names, stages, numbers. For a site,
    /// `site_name` is what to call it, when that is not its domain.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub args: BTreeMap<String, String>,
    /// When it started (Unix milliseconds).
    pub since_ms: u64,
    /// Kept for its scope and restored from an earlier visit.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub remembered: bool,
    /// Restored without being confirmed here yet: the next suitable
    /// connection checks it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recheck: bool,
    /// It was told before and came back: within ten minutes of ending, or
    /// within a day and a half for one that tells why. Shown without a
    /// notification that interrupts.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quiet: bool,
}

/// Why a conclusion ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConclusionEnd {
    /// A fact contradicted it: a shadow attempt, a connection or an answer
    /// that got through.
    Overturned,
    /// What it is about works again.
    Recovered,
    /// It held for a while only, and that is over.
    Expired,
    /// The user cleared it.
    Cleared,
    /// The device left the network (or the cellular access) it is about.
    Left,
    /// The user chose something else, or nothing used it for a while.
    NotInUse,
    /// A configuration change replaced or removed what it is about.
    Replaced,
    /// A larger cause explains it, or another conclusion took its place.
    Superseded,
    /// Nothing tells any more whether it holds: nothing was seen of it, or
    /// what it was judged on is gone.
    NoSamples,
}

/// A conclusion that ended.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConclusionEnded {
    /// The conclusion as it last held.
    #[serde(flatten)]
    pub conclusion: Conclusion,
    /// Why it ended.
    pub ended: ConclusionEnd,
    /// When it was last seen to hold (Unix milliseconds): what shows that
    /// it is over comes after that. For one that expired, its expiry.
    pub ended_ms: u64,
}

/// `conclusions.list`: which conclusions.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConclusionsQuery {
    /// Also the ones only recorded (level `record_only`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all: bool,
}
