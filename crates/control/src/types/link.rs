//! Paired devices, looking at one from another, and configurations followed
//! from one.
//!
//! One device is the host: it listens, and only while a device is paired or
//! pairing. The other, a guest such as a phone, dials it and never listens.
use rivulet_core::reason::Reason;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Names one paired device.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinkTarget {
    /// The device's `id`, or its name when only one has it.
    pub device: String,
}

/// This device's side of its pairings. Holds no secret.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LinkStatus {
    /// This device's own identifier: the SHA-256 fingerprint of its public
    /// key, in unpadded base64url. Absent until it first pairs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Where this device listens; absent while it does not, which is
    /// always so on phones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listener: Option<LinkListener>,
    /// The code `link.pair` made last, until the next one, `link.cancel_pairing`
    /// or ten minutes after it ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pairing: Option<LinkPairing>,
    /// The paired devices, in the order they were paired.
    pub devices: Vec<LinkedDevice>,
}

/// The port paired devices dial.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LinkListener {
    /// The port it listens on; absent while it cannot listen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Why it cannot listen now; it keeps trying.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<LinkProblem>,
}

/// What went wrong: a message in English and, with it, a stable reason.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LinkProblem {
    /// What went wrong.
    pub error: String,
    /// Stable reason and substitution values.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Reason>,
}

/// How long a new pairing code holds.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinkPair {
    /// Seconds the code holds: 300 by default, at most 600.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 30, max = 600))]
    pub ttl_s: Option<u32>,
}

/// A pairing code to show as a QR code. Whoever reads it first is paired, so
/// it is not logged and no other method returns it.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
pub struct LinkCode {
    /// The QR code's content, `rivulet://pair?…`.
    pub code: String,
    /// When it stops holding, in Unix milliseconds.
    pub expires_ms: u64,
}

impl std::fmt::Debug for LinkCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinkCode")
            .field("expires_ms", &self.expires_ms)
            .finish_non_exhaustive()
    }
}

/// How the pairing code made last is doing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LinkPairing {
    /// Whether it still holds, or how it ended.
    pub state: LinkPairingState,
    /// When it stops or stopped holding, in Unix milliseconds.
    pub expires_ms: u64,
    /// The `id` of the device that used it, when `state` is `paired`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// That device paired to follow a configuration, so 「允许跟随」 was
    /// turned on for it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub follow: bool,
}

/// States of a pairing code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LinkPairingState {
    /// It holds; no device used it yet.
    Waiting,
    /// A device used it.
    Paired,
    /// Its time ran out.
    Expired,
    /// Too many wrong codes were tried, so it was withdrawn.
    Locked,
}

/// Pair with the device that shows a code.
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinkJoin {
    /// The QR code's content.
    pub code: String,
    /// What to call this device on the other one; the system's name for it
    /// by default. Phones have to say it: their system does not tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// To follow a configuration of the other device: it turns on 「允许跟随」
    /// for this one as they pair. Only it can do so later.
    #[serde(default)]
    pub follow: bool,
}

impl std::fmt::Debug for LinkJoin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinkJoin")
            .field("name", &self.name)
            .field("follow", &self.follow)
            .finish_non_exhaustive()
    }
}

/// The device just paired with, and what can be followed there.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct LinkJoined {
    /// The device.
    pub device: LinkedDevice,
    /// Its configurations, as `link.profiles` lists them; none when it was
    /// not paired with to follow one.
    pub profiles: Vec<LinkProfile>,
}

/// Give a paired device another name on this one.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinkRename {
    /// The device's `id`, or its name when only one has it.
    pub device: String,
    /// The new name, which no other paired device may have; empty goes back
    /// to the name the device gave itself.
    pub name: String,
}

/// A device this one is paired with. Two computers that each entered the
/// other's code are paired both ways: such a device is listed twice, once as
/// `host` and once as `guest`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LinkedDevice {
    /// The fingerprint of its public key, in unpadded base64url.
    pub id: String,
    /// What it is called here.
    pub name: String,
    /// Its system.
    pub platform: LinkPlatform,
    /// What it is to this device.
    pub role: LinkRole,
    /// When it was paired, in Unix milliseconds.
    pub paired_at_ms: u64,
    /// Whether it can be reached, or how it was last seen leaving.
    pub state: LinkState,
    /// When it was last connected, in Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_ms: Option<u64>,
    /// How it is connected, or was last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<LinkPath>,
    /// Of a `guest`: the configuration of this device it follows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub follows: Option<String>,
    /// 「允许接入」: that it may look at this device; absent while it may
    /// not. The same for both roles of a device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<LinkAccess>,
    /// Whether it lets this device look at it, as it said last.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lets_look: bool,
    /// Whether it also lets this device change what `link.change` can, as it
    /// said last.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lets_manage: bool,
    /// A change made there from here is not confirmed yet. The connection may
    /// break meanwhile: it is made anew.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub confirming: bool,
    /// Of a `guest`: 「允许跟随」, that it may read this device's
    /// configurations, with their passwords.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub may_follow: bool,
}

/// What a paired device is to this one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LinkRole {
    /// It listens; this device dials it and can follow its configurations.
    Host,
    /// It dials this device, such as a phone.
    Guest,
}

/// The system a paired device runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LinkPlatform {
    /// An iPhone or iPad.
    Ios,
    /// Android.
    Android,
    /// A Mac.
    Macos,
    /// Linux.
    Linux,
    /// Windows.
    Windows,
}

/// Where a paired device stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LinkState {
    /// Connected now.
    Connected,
    /// Not connected, as is usual: it connects to check for changes and
    /// leaves again.
    Idle,
    /// It said it was going to sleep.
    Asleep,
    /// It said its kernel was stopping: on a phone, the VPN was turned off.
    Stopped,
    /// The connection was lost, or it cannot be reached, without it saying
    /// why: off, asleep or on another network cannot be told apart.
    Lost,
    /// It refuses this device: it was removed there. Only pairing again
    /// helps.
    Removed,
}

/// The way to a paired device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LinkPath {
    /// The local network.
    Lan,
    /// The tailnet, through a Tailscale endpoint.
    Tailnet,
}

/// Leave for a paired device to look at this one, until it is taken back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LinkAccess {
    /// It may also change what `link.change` can: 「管理」 rather than
    /// 「查看」.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub manage: bool,
    /// When it last looked at something since the kernel started, in Unix
    /// milliseconds; absent when it has not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewed_at_ms: Option<u64>,
}

/// Call a read-only method on a paired device.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinkQuery {
    /// The device's `id`, or its name when only one has it.
    pub device: String,
    /// The method, one of level `read_only` other than `events.subscribe`
    /// and those that ask another device themselves; also `profile.list` of
    /// a device this one may manage.
    pub method: String,
    /// The method's parameters.
    #[serde(default)]
    pub params: Value,
}

/// Change something on a paired device.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LinkChange {
    /// The device's `id`, or its name when only one has it.
    pub device: String,
    /// The method.
    pub method: String,
    /// The method's parameters. Of `config.write` only `patch` and
    /// `connection_policy` are for another device.
    #[serde(default)]
    pub params: Value,
    /// The generation the change is based on, as it was read there. It is
    /// refused when another one is in effect.
    pub base_generation: u64,
    /// Of `selector.select`, which it needs: the member seen in use, as
    /// `state.get` lists the groups' `tcp`. It is refused when another one
    /// is by then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_member: Option<String>,
}

/// A device started looking at this one. Announced once while it goes on
/// with pauses of less than five minutes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LinkViewed {
    /// The device's `id`.
    pub device: String,
    /// What it is called here.
    pub name: String,
    /// Who asked on that device, as the client there named itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewer: Option<String>,
}

/// A configuration of a host.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LinkProfile {
    /// Its name there.
    pub name: String,
    /// Whether the host uses it now.
    pub current: bool,
    /// When it last changed, in Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_at_ms: Option<u64>,
    /// The configuration of this device that follows it, if one does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub followed_by: Option<String>,
}

/// Follow a configuration of a host.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FollowStart {
    /// The host's `id`, or its name when only one has it.
    pub device: String,
    /// The configuration's name there.
    pub profile: String,
    /// The name of the new configuration here; the same as there by
    /// default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Also use it from now on, as `profile.switch` does.
    #[serde(default)]
    pub select: bool,
}

/// What a configuration of this device follows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FollowSource {
    /// The host's `id`.
    pub device: String,
    /// What the host is called here; absent when it is not paired any more.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    /// The configuration's name there.
    pub profile: String,
}

/// How following is going.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FollowStatus {
    /// The configuration of this device that follows.
    pub name: String,
    /// What it follows.
    pub source: FollowSource,
    /// Where it stands.
    pub state: FollowState,
    /// The version in effect; absent while `state` is `waiting`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<FollowVersion>,
    /// When the host last answered, in Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_at_ms: Option<u64>,
    /// Why the host's newest version is not in effect, in every state but
    /// `current`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<LinkProblem>,
    /// The version that was refused, when `state` is `refused`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<FollowVersion>,
    /// What was added on this device and is not in effect, with why. It
    /// stays in the file and comes back once the reason is gone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<FollowLeftOut>,
}

/// One version of a followed configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FollowVersion {
    /// Tells versions apart; compared, never shown.
    pub id: String,
    /// When it was written on the host, in Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_at_ms: Option<u64>,
    /// When this device received it, in Unix milliseconds.
    pub received_at_ms: u64,
}

/// States of a followed configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FollowState {
    /// No version arrived yet; traffic is refused until one does.
    Waiting,
    /// The version in effect is the host's, as of `checked_at_ms`.
    Current,
    /// The host cannot be reached; the last version stays in effect.
    Unreachable,
    /// The host's newest version cannot be used here; the last one stays in
    /// effect.
    Refused,
    /// The host does not let this device follow it, or not any more; the
    /// last version stays in effect.
    NotAllowed,
    /// The host has no configuration of that name any more; the last
    /// version stays in effect.
    Gone,
    /// The devices are not paired any more; the last version stays in
    /// effect.
    Unpaired,
}

/// Something added on this device that is not in effect.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FollowLeftOut {
    /// What it is.
    pub kind: FollowAdded,
    /// Its name.
    pub name: String,
    /// The group it should have been a member of, when `cause` is
    /// `group_gone`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Why it is not in effect.
    pub cause: FollowLeftOutCause,
}

/// What can be added to a followed configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FollowAdded {
    /// A node.
    Node,
    /// An endpoint.
    Endpoint,
    /// A subscription.
    Subscription,
}

/// Why something added on this device is not in effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FollowLeftOutCause {
    /// The host's configuration has something of that name, which is used.
    NameTaken,
    /// The host's configuration has no such group any more. The node, endpoint
    /// or subscription itself is in effect, and in its other groups.
    GroupGone,
    /// It does not work with the host's configuration, such as a `detour`
    /// through an outbound that is gone.
    Invalid,
}
