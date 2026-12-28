//! Problems worth the user's attention (`attention.list` and the
//! `attention_*` events): the kernel keeps the ones that hold now, and the
//! apps turn them into notifications.
use super::{InsightStage, TimingStage};
use crate::RuleSetErrorKind;
use rivulet_core::reason::Reason;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// How much an item interrupts, lowest first. The apps map it to how a
/// notification interrupts.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum AttentionLevel {
    /// What the inferences found, for whoever looks.
    Diagnosis,
    /// Nothing is wrong, but the user should know: the apps notify of it by
    /// default, without a sound, whatever its `conclusion_level`.
    Notice,
    /// Something that will stop working, said ahead.
    HeadsUp,
    /// Needs the user, not right now.
    NeedsAction,
    /// Connections fail now and the user can do something about it.
    Connectivity,
}

/// A proxy node in use stopped working while the network works.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AttentionNodeDown {
    /// The node's outbound tag.
    pub outbound: String,
    /// The manual group it is chosen in; absent when a rule names the node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// The stage most of the failures failed in.
    pub stage: TimingStage,
    /// Failures counted in the last minute.
    pub failures: u32,
    /// From the first to the last failure counted.
    pub window_ms: u64,
}

/// Every member of an automatic group failed its probe and real
/// connections through the group fail, while the network works.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AttentionGroupDown {
    /// The group's outbound tag.
    pub group: String,
    /// Members in its last probe round.
    pub members: u32,
    /// Of them, the ones that failed.
    pub failed_members: u32,
}

/// The local network is slow or loses packets: nothing that goes through
/// it does well.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AttentionLocalNetworkSlow {
    /// The network identifier (see `daemon.info`).
    pub network: String,
    /// The stage slower in the most aggregates; absent when the network
    /// loses packets and nothing slower was measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<InsightStage>,
    /// Its median over those aggregates, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub median_ms: Option<u64>,
    /// The usual median of the same aggregates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_median_ms: Option<u64>,
    /// On Wi-Fi: the usual median of the same aggregates on cellular data,
    /// when it is clearly better (by the criterion of slower: under two
    /// thirds and 30 milliseconds less).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cellular_median_ms: Option<u64>,
    /// The share of what was sent and received that was lost or out of
    /// order, 0 to 1, when that is what is wrong.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loss_rate: Option<f64>,
}

/// The DNS servers of the local network answer later than usual, while the
/// rest of it does well.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AttentionDnsSlow {
    /// The network identifier.
    pub network: String,
    /// The servers' tags.
    pub servers: Vec<String>,
    /// The median of their answers, in milliseconds.
    pub median_ms: u64,
    /// The usual median.
    pub reference_median_ms: u64,
}

/// The DNS servers of the local network do not answer, while the rest of it
/// does well.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AttentionDnsFailing {
    /// The network identifier.
    pub network: String,
    /// The servers' tags.
    pub servers: Vec<String>,
    /// Questions without an answer over questions.
    pub failure_rate: f64,
}

/// A node the user chose (in a manual group, or named by a rule) is slower,
/// loses packets or fails more often than usual.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AttentionNodeSlow {
    /// The network identifier.
    pub network: String,
    /// The node's outbound tag.
    pub outbound: String,
    /// The manual group it is chosen in; absent when a rule names the node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// What is inferred, the most common first.
    pub states: Vec<super::InsightState>,
    /// Nothing else was in use meanwhile that did well: the local network
    /// may be the reason too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unsure: bool,
    /// The stage slower in the most aggregates, when slower.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<InsightStage>,
    /// Its median over those aggregates, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub median_ms: Option<u64>,
    /// The usual median of the same aggregates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_median_ms: Option<u64>,
    /// Failed flows over flows, when failing more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_rate: Option<f64>,
    /// The share of what was sent and received that was lost or out of
    /// order, 0 to 1, when lossy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loss_rate: Option<f64>,
}

/// The local network fails flows whatever way they take.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AttentionLocalNetworkFailing {
    /// The network identifier.
    pub network: String,
    /// Failed flows over flows of the aggregates failing more.
    pub failure_rate: f64,
}

/// New flows keep being refused: every flow slot is in use.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AttentionFlowLimit {
    /// The number of slots.
    pub limit: u64,
}

/// Files in the state directory keep failing to be written.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AttentionStateNotSaved {
    /// The files, in the order they first failed.
    pub stores: Vec<crate::StateStore>,
}

/// A paired device looks at this one, or did a moment ago.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AttentionDeviceViewing {
    /// The device's `id`, for its page.
    pub device: String,
    /// What it is called here.
    pub name: String,
    /// Who asked on that device, as the client there named itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewer: Option<String>,
    /// When it last looked (Unix milliseconds), once that is a minute ago;
    /// absent while it goes on looking.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub looked_ms: Option<u64>,
}

/// A change a paired device made here was not confirmed, and could not be
/// taken back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AttentionChangeLeft {
    /// The device's `id`.
    pub device: String,
    /// What it is called here.
    pub name: String,
    /// The change's `id` in `agent.changes`, which says all of it.
    pub change: u64,
    /// How many route rules it changed, for good or for a while; a temporary
    /// modification it removed counts as one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules: Option<u32>,
    /// The groups it chose a member of.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<String>,
    /// The configuration it put to use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

/// Flows to a domain fail more often than usual, while others get through.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AttentionServiceDown {
    /// The network identifier.
    pub network: String,
    /// The registrable domain, or a historical service ID.
    pub service: String,
    /// What to call the site, as [`super::SiteKey::name`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_name: Option<String>,
    /// The outbounds it fails through.
    pub outbounds: Vec<String>,
    /// Failed flows over flows through them.
    pub failure_rate: f64,
}

/// A way of capturing the device's traffic.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AttentionCaptureWay {
    /// The system proxy.
    SystemProxy,
    /// The TUN inbound.
    Tun,
}

/// Another program changed the system proxy or the TUN routes away from
/// Rivulet, and it stayed so for 5 seconds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AttentionCaptureExternal {
    /// Which way of capturing.
    pub which: AttentionCaptureWay,
}

/// A node subscription expires within 3 days, or expired, by what its
/// provider reported.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AttentionSubscriptionExpiry {
    /// The subscription.
    pub subscription: String,
    /// When it expires or expired (Unix milliseconds).
    pub expire_ms: u64,
    /// It is the provider the whole configuration follows, not a node
    /// subscription in it: `subscription` is what that calls it, else its host.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub managed: bool,
}

/// A node subscription has 10% of its traffic left or less, or none, by
/// what its provider reported.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AttentionSubscriptionQuota {
    /// The subscription.
    pub subscription: String,
    /// Uploaded and downloaded bytes.
    pub used_bytes: u64,
    /// The quota in bytes.
    pub total_bytes: u64,
    /// It is the provider the whole configuration follows, not a node
    /// subscription in it: `subscription` is what that calls it, else its host.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub managed: bool,
}

/// A rule set could not be updated and has no content meanwhile: it
/// matches nothing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AttentionRuleSetEmpty {
    /// The rule set.
    pub rule_set: String,
    /// What kind of failure.
    pub category: RuleSetErrorKind,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Reason>,
}

/// A Tailscale endpoint needs a user to log in, or an admin to approve
/// it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AttentionTailscale {
    /// The endpoint.
    pub endpoint: String,
    /// Where to log in, for `tailscale_needs_login`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_url: Option<String>,
}

/// The managed configuration could not update; the last one stays in
/// effect.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AttentionManagedFailed {
    /// The host the profile is downloaded from.
    pub host: String,
    /// What kind of failure.
    pub category: RuleSetErrorKind,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Reason>,
}

/// The network the device is on sends everything to a login page first.
/// Its buttons log in (when the login page is known) and go direct for a
/// while (`captive.bypass`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AttentionCaptivePortal {
    /// The login page, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub portal: Option<String>,
}

/// What an item is about, with its data: names, stages and numbers, no
/// sentences. The apps write the sentences and pick the buttons by kind.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum AttentionKind {
    /// A proxy node in use stopped working while the network works.
    NodeDown(AttentionNodeDown),
    /// Every member of an automatic group fails while the network works.
    GroupDown(AttentionGroupDown),
    /// The local network is slower than usual. Tells why
    /// (`conclusion_level`): not notified by default.
    LocalNetworkSlow(AttentionLocalNetworkSlow),
    /// The local network fails more flows than usual. Tells why.
    LocalNetworkFailing(AttentionLocalNetworkFailing),
    /// The DNS servers of the local network answer late. Tells why.
    DnsSlow(AttentionDnsSlow),
    /// The DNS servers of the local network do not answer. Tells why.
    DnsFailing(AttentionDnsFailing),
    /// Failures to a domain that usually works.
    ServiceDown(AttentionServiceDown),
    /// A node the user chose is slower or fails more often than usual.
    NodeSlow(Box<AttentionNodeSlow>),
    /// Another program changed the device's capture.
    CaptureExternal(AttentionCaptureExternal),
    /// A node subscription expires within 3 days.
    SubscriptionExpiring(AttentionSubscriptionExpiry),
    /// A node subscription expired.
    SubscriptionExpired(AttentionSubscriptionExpiry),
    /// A node subscription has 10% of its traffic left or less.
    SubscriptionQuotaLow(AttentionSubscriptionQuota),
    /// A node subscription used up its traffic.
    SubscriptionUsedUp(AttentionSubscriptionQuota),
    /// A rule set matches nothing until an update succeeds.
    RuleSetEmpty(AttentionRuleSetEmpty),
    /// A Tailscale endpoint needs a user to log in.
    TailscaleNeedsLogin(AttentionTailscale),
    /// A Tailscale endpoint waits for an admin to approve it.
    TailscaleNeedsApproval(AttentionTailscale),
    /// The managed configuration could not update.
    ManagedFailed(AttentionManagedFailed),
    /// The network the device is on has a captive portal. The systems
    /// notify of it themselves.
    CaptivePortal(AttentionCaptivePortal),
    /// New flows kept being refused for 5 minutes: every flow slot is in
    /// use. Tells why.
    FlowLimit(AttentionFlowLimit),
    /// State files kept failing to be written for 5 minutes. Tells why.
    StateNotSaved(AttentionStateNotSaved),
    /// A paired device looks at this one, or did within the last five
    /// minutes. A notice: nothing is wrong.
    DeviceViewing(AttentionDeviceViewing),
    /// A change a paired device made here was not confirmed, and taking it
    /// back kept failing: it stays until somebody undoes it, for a day at
    /// most.
    ChangeLeft(AttentionChangeLeft),
}

impl AttentionKind {
    /// The kind's name, the first part of an item's key.
    pub fn name(&self) -> &'static str {
        match self {
            Self::NodeDown(_) => "node_down",
            Self::GroupDown(_) => "group_down",
            Self::LocalNetworkSlow(_) => "local_network_slow",
            Self::LocalNetworkFailing(_) => "local_network_failing",
            Self::DnsSlow(_) => "dns_slow",
            Self::DnsFailing(_) => "dns_failing",
            Self::ServiceDown(_) => "service_down",
            Self::NodeSlow(_) => "node_slow",
            Self::CaptureExternal(_) => "capture_external",
            Self::SubscriptionExpiring(_) => "subscription_expiring",
            Self::SubscriptionExpired(_) => "subscription_expired",
            Self::SubscriptionQuotaLow(_) => "subscription_quota_low",
            Self::SubscriptionUsedUp(_) => "subscription_used_up",
            Self::RuleSetEmpty(_) => "rule_set_empty",
            Self::TailscaleNeedsLogin(_) => "tailscale_needs_login",
            Self::TailscaleNeedsApproval(_) => "tailscale_needs_approval",
            Self::ManagedFailed(_) => "managed_failed",
            Self::CaptivePortal(_) => "captive_portal",
            Self::FlowLimit(_) => "flow_limit",
            Self::StateNotSaved(_) => "state_not_saved",
            Self::DeviceViewing(_) => "device_viewing",
            Self::ChangeLeft(_) => "change_left",
        }
    }
    /// What the item is about, the second part of its key: a node, group,
    /// network, service, subscription, rule set or endpoint;
    /// `system_proxy` or `tun`; the managed profile's host; `direct` for
    /// the captive portal on the direct path; `flows` for the flow limit;
    /// `state` for the state files; a paired device's `id`.
    pub fn object(&self) -> &str {
        match self {
            Self::NodeDown(n) => &n.outbound,
            Self::GroupDown(g) => &g.group,
            Self::LocalNetworkSlow(l) => &l.network,
            Self::LocalNetworkFailing(l) => &l.network,
            Self::DnsSlow(d) => &d.network,
            Self::DnsFailing(d) => &d.network,
            Self::ServiceDown(s) => &s.service,
            Self::NodeSlow(n) => &n.outbound,
            Self::CaptureExternal(c) => match c.which {
                AttentionCaptureWay::SystemProxy => "system_proxy",
                AttentionCaptureWay::Tun => "tun",
            },
            Self::SubscriptionExpiring(s) | Self::SubscriptionExpired(s) => &s.subscription,
            Self::SubscriptionQuotaLow(s) | Self::SubscriptionUsedUp(s) => &s.subscription,
            Self::RuleSetEmpty(r) => &r.rule_set,
            Self::TailscaleNeedsLogin(t) | Self::TailscaleNeedsApproval(t) => &t.endpoint,
            Self::ManagedFailed(m) => &m.host,
            Self::CaptivePortal(_) => "direct",
            Self::FlowLimit(_) => "flows",
            Self::StateNotSaved(_) => "state",
            Self::DeviceViewing(v) => &v.device,
            Self::ChangeLeft(c) => &c.device,
        }
    }
    /// The key of the item of this kind and object, such as
    /// `node_down:hk`.
    pub fn key(&self) -> String {
        format!("{}:{}", self.name(), self.object())
    }
}

/// A problem that holds now.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AttentionItem {
    /// The kind and the object, such as `node_down:hk`: one item per key.
    /// Notifications use it as their identifier.
    pub key: String,
    /// How much it interrupts.
    pub level: AttentionLevel,
    /// What the user is told of it: the apps notify of `needs_you` by default
    /// and of `tells_why` only when the user turned that on. An item of level
    /// `notice` they notify of by default too.
    pub conclusion_level: super::ConclusionLevel,
    /// The buttons the apps show with it, the first the main one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub buttons: Vec<super::ConclusionButton>,
    /// When it started to hold (Unix milliseconds).
    pub since_ms: u64,
    /// When `attention_updated` last announced new data; `since_ms` before
    /// any.
    pub updated_ms: u64,
    /// It was told before and came back: within ten minutes of ending, or
    /// within a day and a half for one that tells why. That a subscription is
    /// near an expiry and that it has passed are each told once, however much
    /// later the item comes back.
    /// The apps show it without a notification that interrupts.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quiet: bool,
    /// The key of its sentence in the text table (`apps/text.toml`), filled
    /// from `data`; its conclusion has the same.
    pub text: String,
    /// What it is about.
    #[serde(flatten)]
    pub kind: AttentionKind,
}

/// Why an item ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AttentionEnd {
    /// What it is about works again: the node connects, the inference
    /// ended, the subscription was renewed, the update succeeded, the
    /// endpoint runs, the capture or the network is back as it was.
    Recovered,
    /// The user chose something else, turned the capture off, nothing used
    /// it for 15 minutes, or the device stopped looking.
    NotInUse,
    /// A configuration change replaced or removed what it is about.
    Replaced,
    /// A larger cause explains it (a captive portal, the local network, a
    /// node, a subscription expired or used up), or another item about the
    /// same object took its place (such as `subscription_expired` after
    /// `subscription_expiring`).
    Superseded,
    /// Nothing tells any more whether it holds: nothing was seen of it, the
    /// data it was judged on is gone, or more items held than the table
    /// keeps. Records of earlier versions have `cleared` for this and for
    /// `superseded`.
    #[serde(alias = "cleared")]
    NoSamples,
}

/// Data carried when an item ends.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AttentionResolution {
    /// The item's key.
    pub key: String,
    /// When it started to hold, as its `since_ms`.
    pub since_ms: u64,
    /// Why it ended.
    pub ended: AttentionEnd,
    /// When it was last seen to be wrong (Unix milliseconds): what shows
    /// that it is over comes after that.
    pub ended_ms: u64,
    /// The key of its sentence in the text table (`apps/text.toml`), filled
    /// from `data`.
    pub text: String,
    /// What it was about, with its last data.
    #[serde(flatten)]
    pub kind: AttentionKind,
}
