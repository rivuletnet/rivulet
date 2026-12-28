//! What a period's traffic was, by site, outbound and network
//! (`insight.overview`, `insight.sites`, `insight.site` and
//! `insight.outbound_usage`).
//!
//! Every method takes the same period: `since_ms` to `until_ms`, the last
//! 24 hours when omitted, at most 35 days. The last 8 days are read by the
//! hour and the days before them by the local day, so the ends move out to
//! whole hours or days; each answer says the period it covers.
use super::{ConclusionObject, FlowOriginKind, InsightCounts};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A site flows go to, which is not the page someone opened: a registrable
/// domain, together with those that only carry what its pages load. Flows,
/// statistics and problems all name a site this way.
#[derive(
    Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
pub struct SiteKey {
    /// The registrable domain (`youtube.com` also for `googlevideo.com`).
    /// What `flows.list` takes as `filter.service`, and where the site's
    /// icon comes from.
    pub key: String,
    /// What the site calls itself on its home page, once that was read for
    /// its icon; show `key` without one. The site can write what it likes
    /// there, so a name another site has too comes with the domain:
    /// `YouTube (example.org)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// A part of the way from the device to a site.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum InsightLeg {
    /// The device to its router: Wi-Fi or a cable.
    Router,
    /// The router to the internet: the broadband line, or the carrier.
    Broadband,
    /// The device to the node.
    Node,
    /// The node to the site, or the device to the site on a direct
    /// connection.
    Site,
    /// The site working on its first answer.
    Processing,
    /// Looking a name up before setting out: the site's, or the node's.
    Dns,
}

/// A number inside a flattened struct. serde_json keeps numbers as text when
/// `arbitrary_precision` is on, as it is wherever `rivulet-config` is built
/// in, and an `f64` does not read those behind a `flatten`.
fn number<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<f64>, D::Error> {
    Ok(Option::<serde_json::Number>::deserialize(de)?.and_then(|n| n.as_f64()))
}

/// A time now, compared with what is usual. A median over fewer than 20
/// samples is not given; what a problem is about needs 5, as many as it was
/// judged on, and the router 3.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightMeasure {
    /// The samples behind `now_ms`, or those there are when that is too
    /// few.
    pub samples: u64,
    /// There are enough samples; without, `now_ms` is absent.
    pub enough: bool,
    /// The median in milliseconds.
    #[serde(
        default,
        deserialize_with = "number",
        skip_serializing_if = "Option::is_none"
    )]
    pub now_ms: Option<f64>,
    /// Where the samples start: the latest stretch of the period that has
    /// enough of them (Unix milliseconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_ms: Option<u64>,
    /// The usual median; absent while too little is known.
    #[serde(
        default,
        deserialize_with = "number",
        skip_serializing_if = "Option::is_none"
    )]
    pub usual_ms: Option<f64>,
    /// The lower end of the usual range, the 10th percentile.
    #[serde(
        default,
        deserialize_with = "number",
        skip_serializing_if = "Option::is_none"
    )]
    pub usual_low_ms: Option<f64>,
    /// The upper end of the usual range, the 90th percentile.
    #[serde(
        default,
        deserialize_with = "number",
        skip_serializing_if = "Option::is_none"
    )]
    pub usual_high_ms: Option<f64>,
}

/// One part of the way and its time. Each is a median of its own, so the
/// parts do not add up to the response time exactly.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightSegment {
    /// Which part.
    pub leg: InsightLeg,
    /// Its time.
    #[serde(flatten)]
    pub time: InsightMeasure,
}

/// How a site, an outbound or an app is doing: what a problem running now
/// says of it, nothing else.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InsightCondition {
    /// No problem running now affects it.
    #[default]
    Fine,
    /// Slower than usual.
    Slow,
    /// It fails more than usual, or cannot be reached.
    Failing,
}

/// Whether the time to the router is known.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InsightRouterState {
    /// Measured: `time` holds it, once there are enough samples.
    Measured,
    /// Nothing was measured yet on this network.
    #[default]
    NotMeasured,
    /// The network has no router to ask, such as a cellular one.
    NoRouter,
    /// The router does not answer pings.
    NoAnswer,
    /// This platform does not let the kernel ping, or tell it the router.
    Unsupported,
}

/// The time to the router of the current network, measured along with
/// other measurements and never on a schedule of its own.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightRouter {
    /// Whether it is known.
    pub state: InsightRouterState,
    /// The latest answer's time in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_ms: Option<f64>,
    /// When it was measured last (Unix milliseconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<u64>,
    /// The latest answers against the usual ones on this network.
    #[serde(default)]
    pub time: InsightMeasure,
}

/// `insight.overview`: which network and period, and in how many bars.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InsightOverviewQuery {
    /// A network identifier; all networks when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_id: Option<String>,
    /// The start, 24 hours before `until_ms` when omitted; at most 35
    /// days before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<u64>,
    /// The end, now when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
    /// At most this many bars (96 when omitted, 400 at most). A bar is a
    /// whole number of minutes, quarter hours or hours, whatever is kept
    /// of the period.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bars: Option<u32>,
}

/// Bytes through one outbound.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InsightOutboundBytes {
    /// The outbound's tag.
    pub outbound: String,
    /// Bytes sent.
    pub uploaded_bytes: u64,
    /// Bytes received.
    pub downloaded_bytes: u64,
}

/// One bar of the overview.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InsightBar {
    /// Its start (Unix milliseconds).
    pub start_ms: u64,
    /// Its length.
    pub duration_ms: u64,
    /// Bytes sent during it.
    pub uploaded_bytes: u64,
    /// Bytes received during it.
    pub downloaded_bytes: u64,
    /// The same by outbound, most bytes first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outbounds: Vec<InsightOutboundBytes>,
}

/// A period at a glance (`insight.overview`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightOverview {
    /// When the query ran.
    pub at_ms: u64,
    /// The start of the period.
    pub since_ms: u64,
    /// Its end.
    pub until_ms: u64,
    /// Bytes sent, all bars together.
    pub uploaded_bytes: u64,
    /// Bytes received.
    pub downloaded_bytes: u64,
    /// The bars, oldest first, without gaps. Bytes count when they were
    /// moved. On one network, a stretch in which the device changed
    /// networks counts for the one it was on longest.
    pub bars: Vec<InsightBar>,
    /// Flows that ended in the period.
    pub flows: u64,
    /// Sites it went to.
    pub sites: u64,
    /// Apps that opened them; absent where the platform does not tell
    /// (iOS).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apps: Option<u64>,
    /// Outbounds it used.
    pub outbounds: u64,
    /// Flows that ended at or after this are still kept one by one for
    /// `flows.list`; for a period that ends before, show no way to them.
    pub flows_kept_since_ms: u64,
    /// The router of the current network.
    #[serde(default)]
    pub router: InsightRouter,
    /// Some of what was read is incomplete: an hour had more networks,
    /// sites or outbounds than it keeps.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub incomplete: bool,
}

/// `insight.sites`: which network and period, through what.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InsightSitesQuery {
    /// A network identifier; all networks when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_id: Option<String>,
    /// Only what went through this outbound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outbound: Option<String>,
    /// The start, 24 hours before `until_ms` when omitted; at most 35
    /// days before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<u64>,
    /// The end, now when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
    /// Sites listed at most, the rest counted in `other` (100).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// A site over the period.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightSiteUsage {
    /// Which site.
    pub site: SiteKey,
    /// How it is doing now.
    pub condition: InsightCondition,
    /// The running problem behind `condition` (`InsightProblem.id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<u64>,
    /// Its flows.
    #[serde(flatten)]
    pub counts: InsightCounts,
    /// The outbound its latest flows went through.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outbound: Option<String>,
    /// From opening a connection to the first data from the site, through
    /// `outbound`.
    pub response: InsightMeasure,
}

/// Sites over a period (`insight.sites`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightSites {
    /// When the query ran.
    pub at_ms: u64,
    /// The start of the period.
    pub since_ms: u64,
    /// Its end.
    pub until_ms: u64,
    /// The sites: failing and slow ones first, then by bytes.
    pub sites: Vec<InsightSiteUsage>,
    /// Sites before `limit` applied.
    pub total: u64,
    /// The rest together: sites beyond the limit, and flows to anything
    /// that is not a site or that an hour gave up for others.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other: Option<InsightCounts>,
    /// Some of what was read is incomplete.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub incomplete: bool,
}

/// `insight.site`: which site, network and period.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InsightSiteQuery {
    /// A site's `key`, or any domain, which stands for its site.
    pub site: String,
    /// A network identifier; all networks when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_id: Option<String>,
    /// The start, 24 hours before `until_ms` when omitted; at most 35
    /// days before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<u64>,
    /// The end, now when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
}

/// A site through one outbound.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightSiteOutbound {
    /// The outbound's tag.
    pub outbound: String,
    /// The site's next flow goes through it, as far as its latest ones tell.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub current: bool,
    /// The site's flows through it over the period.
    #[serde(flatten)]
    pub counts: InsightCounts,
    /// The whole way through it: from opening a connection to the first
    /// data from the site. Without enough samples, test it with
    /// `outbounds.test` and `test_url`; the test's `resolve`, `connect`
    /// and `handshake` together cover the same stretch.
    pub response: InsightMeasure,
    /// Its parts, in order; a part never sampled is left out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub segments: Vec<InsightSegment>,
    /// Whether it carries UDP, and with it QUIC; absent when the kernel
    /// cannot tell without trying.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub udp: Option<bool>,
    /// How the outbound itself is doing now.
    pub condition: InsightCondition,
}

/// Bytes one app moved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InsightAppBytes {
    /// The kind of origin.
    pub kind: FlowOriginKind,
    /// As `FlowOrigin.key`.
    pub key: String,
    /// The name the platform shows, as `FlowOrigin.name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Flows that ended; 0 in a problem, whose bytes are counted by the
    /// minute they moved in.
    pub flows: u64,
    /// Bytes sent.
    pub uploaded_bytes: u64,
    /// Bytes received.
    pub downloaded_bytes: u64,
}

/// One site in detail (`insight.site`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightSiteDetail {
    /// When the query ran.
    pub at_ms: u64,
    /// The start of the period.
    pub since_ms: u64,
    /// Its end.
    pub until_ms: u64,
    /// The site as `insight.sites` lists it.
    pub usage: InsightSiteUsage,
    /// The domains that were taken together, most bytes first.
    pub domains: Vec<String>,
    /// The part that is slower than usual, when a running problem or the
    /// parts' own times establish one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slow_in: Option<InsightLeg>,
    /// The site through each outbound it could go through: the current
    /// one first, then those it used, then the other members of the group
    /// that carries it.
    pub outbounds: Vec<InsightSiteOutbound>,
    /// The group whose choice carries the site, for changing it as a
    /// whole; absent when a rule names the outbound itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// What to hand `outbounds.test` as `url` to measure an outbound that
    /// has too few samples. Test the current outbound along with it, so
    /// both numbers come from the same moment.
    pub test_url: String,
    /// The same as a target of `diagnose.run`: the site itself or its
    /// `www`, whichever it was gone to last. Where neither was, the host of
    /// the site that answered last, as far as flows are kept.
    #[serde(default)]
    pub test_target: String,
    /// The apps that went there, most bytes first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub apps: Vec<InsightAppBytes>,
}

/// A site one app went to (`insight.origins` with `sites`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightOriginSite {
    /// Which site.
    pub site: SiteKey,
    /// How the site is doing now.
    pub condition: InsightCondition,
    /// Flows that ended.
    pub flows: u64,
    /// Bytes sent.
    pub uploaded_bytes: u64,
    /// Bytes received.
    pub downloaded_bytes: u64,
}

/// `insight.outbound_usage`: which network, period and outbound.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InsightOutboundUsageQuery {
    /// A network identifier; all networks when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_id: Option<String>,
    /// Only this outbound, with its `curve`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outbound: Option<String>,
    /// The start, 24 hours before `until_ms` when omitted; at most 35
    /// days before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<u64>,
    /// The end, now when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
}

/// A point of a curve of times.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightCurvePoint {
    /// Its start (Unix milliseconds).
    pub start_ms: u64,
    /// Its length.
    pub duration_ms: u64,
    /// The median in milliseconds; absent without samples, which breaks
    /// the line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub median_ms: Option<f64>,
}

/// Times over a period with the usual range behind them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightCurve {
    /// The part of the way it measures.
    pub leg: InsightLeg,
    /// The outbound it was measured through; absent for the router.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outbound: Option<String>,
    /// The points, oldest first, without gaps.
    pub points: Vec<InsightCurvePoint>,
    /// The usual median.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usual_ms: Option<f64>,
    /// The lower end of the usual range, the 10th percentile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usual_low_ms: Option<f64>,
    /// The upper end of the usual range, the 90th percentile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usual_high_ms: Option<f64>,
}

/// An outbound over the period.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightOutboundUse {
    /// Its tag.
    pub outbound: String,
    /// It goes out without a node: `time` is the time to connect to
    /// destinations.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub direct: bool,
    /// How it is doing now.
    pub condition: InsightCondition,
    /// The running problem behind `condition`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<u64>,
    /// Its flows.
    #[serde(flatten)]
    pub counts: InsightCounts,
    /// One round trip to the node.
    pub time: InsightMeasure,
    /// Sites that went through it.
    pub sites: u64,
    /// Whether it carries UDP; absent when the kernel cannot tell without
    /// trying.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub udp: Option<bool>,
}

/// Outbounds over a period (`insight.outbound_usage`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightOutboundUsage {
    /// When the query ran.
    pub at_ms: u64,
    /// The start of the period.
    pub since_ms: u64,
    /// Its end.
    pub until_ms: u64,
    /// The outbounds that carried flows, failing and slow ones first, then
    /// by bytes.
    pub outbounds: Vec<InsightOutboundUse>,
    /// With `outbound`: its times over the period, by five minutes within
    /// the last 48 hours for a period of up to a day, otherwise by the
    /// hour or the local day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub curve: Option<InsightCurve>,
    /// Some of what was read is incomplete.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub incomplete: bool,
}

/// What a problem says happened.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum InsightProblemKind {
    /// Slower than usual. Has a curve and measures.
    Slow,
    /// Fails more than usual, or does not work at all.
    Failing,
    /// An automatic group changed to another member because the one it
    /// used failed.
    Switched,
    /// IPv6 is unreachable on the network while IPv4 works.
    Ipv6Unreachable,
    /// QUIC goes unanswered on the network while TCP works.
    QuicUnreachable,
    /// The network loses large packets.
    MtuBlackhole,
    /// The network sent everything to a login page first.
    CaptivePortal,
    /// The network's DNS answered with destinations that cannot be
    /// reached.
    SuspectDns,
    /// The network's DNS servers answer later than usual.
    DnsSlow,
    /// The network's DNS servers do not answer.
    DnsFailing,
    /// Another program changed the device's proxy or routes.
    CaptureExternal,
}

/// Something measured while a problem ran, for the numbers side by side.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightProblemMeasure {
    /// The part of the way.
    pub leg: InsightLeg,
    /// The outbound it was measured through; absent for the router.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outbound: Option<String>,
    /// It was clearly slower than usual.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub slow: bool,
    /// The time while the problem ran, and the usual one.
    #[serde(flatten)]
    pub time: InsightMeasure,
}

/// A site during a problem.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightProblemSite {
    /// Which site.
    pub site: SiteKey,
    /// What the problem did to it; `fine` for one that was merely in use,
    /// as listed for the kinds that slow nothing down.
    pub condition: InsightCondition,
    /// Flows that ended while the problem ran.
    pub flows: u64,
    /// Of them, those that failed.
    pub failed: u64,
    /// Its response time then, against the usual one.
    pub response: InsightMeasure,
}

/// One outbound's flows to a failing site.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InsightProblemOutbound {
    /// The outbound's tag.
    pub outbound: String,
    /// Flows that ended while the problem ran.
    pub flows: u64,
    /// Of them, those that failed.
    pub failed: u64,
}

/// A group's change of member.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InsightSwitch {
    /// The group.
    pub group: String,
    /// The member it used.
    pub from: String,
    /// The member it uses now.
    pub to: String,
    /// The key of the reason in the text table (`apps/text.toml`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The failures in a row that led to it, when it counted them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failures: Option<u32>,
}

/// Something with the same cause that a problem took in instead of
/// counting as one of its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InsightProblemPart {
    /// What it says.
    pub kind: InsightProblemKind,
    /// What it is about.
    pub object: ConclusionObject,
    /// What to call it when it is a site, as [`SiteKey::name`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_name: Option<String>,
    /// When it started (Unix milliseconds).
    pub started_ms: u64,
    /// When it ended; absent while it holds, and for one that outlived the
    /// problem and went on as one of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_ms: Option<u64>,
}

/// A problem, running or past.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightProblem {
    /// Its number, for `insight.problem`; stays the same as long as it is
    /// kept.
    pub id: u64,
    /// What happened.
    pub kind: InsightProblemKind,
    /// The key of its sentence in the text table (`apps/text.toml`), where
    /// `{subject}` is the object's name. Absent only in records of earlier
    /// versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// How much the user is told of it, as for a conclusion. One only
    /// recorded has weak evidence for its cause: it marks its site, and
    /// belongs in a list of everything rather than in front of the user.
    pub level: super::ConclusionLevel,
    /// What it happened to: a network, a node, a group, a site or the
    /// device.
    pub object: ConclusionObject,
    /// The object as a site, when it is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site: Option<SiteKey>,
    /// The network the device was on (see `network.list`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_id: Option<String>,
    /// When it started (Unix milliseconds).
    pub started_ms: u64,
    /// When the device came to the network, if that was at most two minutes
    /// before the problem started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_changed_ms: Option<u64>,
    /// When it was last seen to be wrong. It lasted from `started_ms` to
    /// here: once it is over, and so far while it runs, for until it shows
    /// again it may be over.
    pub last_ms: u64,
    /// When it ended, which is `last_ms`; absent while it runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_ms: Option<u64>,
    /// Why it ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<super::ConclusionEnd>,
    /// The larger trouble that explained it, for one that ended as
    /// `superseded`; absent when that is no problem itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<InsightProblemPart>,
    /// The part of the way it lies in; absent while the evidence does not
    /// tell, and nothing should then be claimed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slow_in: Option<InsightLeg>,
    /// The numbers side by side: the router, a direct connection and
    /// nodes, as far as each was measured.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub measures: Vec<InsightProblemMeasure>,
    /// For a failing site: each outbound it was tried through.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outbounds: Vec<InsightProblemOutbound>,
    /// The sites it affected, or those in use then, at most 8: the worst
    /// first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sites: Vec<InsightProblemSite>,
    /// All there are to list in `sites`, also those not listed.
    pub sites_total: u64,
    /// The sites it affected: not those that were only in use then.
    #[serde(default)]
    pub sites_affected: u64,
    /// The apps that moved the most then, at most 4.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub apps: Vec<InsightAppBytes>,
    /// Bytes sent while it ran.
    pub uploaded_bytes: u64,
    /// Bytes received while it ran.
    pub downloaded_bytes: u64,
    /// What the kernel did about it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<super::ConclusionAction>,
    /// For `switched`, and for a failing node its group left: the change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub switch: Option<InsightSwitch>,
    /// What else it took in: the same cause seen from elsewhere.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<InsightProblemPart>,
}

/// `insight.problems`: which network and period.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InsightProblemsQuery {
    /// A network identifier; all networks when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_id: Option<String>,
    /// Only problems that ran at or after this (Unix milliseconds); 35
    /// days ago when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<u64>,
    /// Only problems that started before this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
}

/// Problems, running and past (`insight.problems`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightProblems {
    /// When the query ran.
    pub at_ms: u64,
    /// The running ones first, then the past ones, each the latest first.
    pub problems: Vec<InsightProblem>,
    /// The oldest were dropped to keep the number bounded: before this,
    /// the list may be incomplete.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub complete_since_ms: Option<u64>,
}

/// `insight.problem`: which one.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InsightProblemQuery {
    /// Its number.
    pub id: u64,
}

/// One problem in detail (`insight.problem`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightProblemDetail {
    /// The problem as `insight.problems` lists it.
    pub problem: InsightProblem,
    /// The times of what it is about, from up to 35 minutes before it to
    /// 30 minutes after; absent for kinds without one, or when too little
    /// was measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub curve: Option<InsightCurve>,
    /// The flows that ended while it ran and are still kept one by one:
    /// list them with `flows.list`, scope `closed` and this period.
    /// Absent when none of the period is kept any more, and there is
    /// nothing to open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flows: Option<u64>,
}
