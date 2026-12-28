//! Network insight: what finished flows took, aggregated per network,
//! registrable domain, outbound, address family and transport (`insight.*`).
use super::{Network, TimingStage};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A stage of setting up a flow that the aggregates keep a histogram of;
/// the same stages as a flow's `timing`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InsightStage {
    /// Resolving the node's or a direct destination's name (`resolve_ms`).
    Resolve,
    /// Connecting to the node or direct destination (`connect_ms`).
    Connect,
    /// TLS with the node (`tls_ms`).
    Tls,
    /// One round trip to the node (`node_rtt_ms`).
    NodeRtt,
    /// The node reaching the destination (`site_ms`).
    Site,
    /// From admission to the first data from the destination
    /// (`first_download_ms`).
    FirstDownload,
    /// From a request to its answer: from the last data sent to the first
    /// received after it, each time. Only in findings and exports.
    Answer,
}

/// What the flows of an aggregate went to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InsightSubjectKind {
    /// Historical aggregate. `insight.services` prefixes bare dotted IDs and IDs starting with `service:` with `service:` for history and flow queries. `insight.export` keeps the original ID.
    Service,
    /// A registrable domain. `name` is the domain.
    Domain,
    /// Flows without a registrable domain, including bare addresses.
    NoDomain,
    /// Everything of a network beyond the 50 aggregates with the most
    /// flows in a five-minute interval; no outbound, family or transport.
    Other,
    /// Questions to a DNS server. `name` is its tag. Only in findings and
    /// exports.
    Server,
}

/// The address family of the address a flow connected to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InsightFamily {
    /// IPv4.
    Ipv4,
    /// IPv6.
    Ipv6,
}

/// What one aggregate is kept for. Every field but `network` and `kind`
/// may be missing: `name` for flows without a domain, the family when the
/// address is not known (a name the node resolved), and all three of
/// `outbound`, `family` and `transport` for `other`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct InsightKey {
    /// The network identifier (see `daemon.info`).
    pub network: String,
    /// What the flows went to.
    pub kind: InsightSubjectKind,
    /// The registrable domain or historical service ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The leaf outbound the flows went through: a node or `direct`, never
    /// a group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outbound: Option<String>,
    /// The address family of the destination.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family: Option<InsightFamily>,
    /// TCP or UDP.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<Network>,
}

/// Failed flows in one stage.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InsightFailures {
    /// The stage the flows failed in.
    pub stage: TimingStage,
    /// How many.
    pub flows: u64,
}

/// Failed flows in one stage, as a weight: older flows of the reference
/// count less.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightFailureWeight {
    /// The stage the flows failed in.
    pub stage: TimingStage,
    /// Their weight.
    pub flows: f64,
}

/// What is usual for a stage: the aggregate's history. Left out with fewer
/// than 20 samples.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightReference {
    /// The weight of the samples it comes from (older ones count less).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub samples: Option<f64>,
    /// The 10th percentile in milliseconds: with `p90_ms`, the usual
    /// range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p10_ms: Option<f64>,
    /// The median in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub median_ms: Option<f64>,
    /// The 90th percentile in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p90_ms: Option<f64>,
}

/// One stage of an aggregate: quantiles from its histogram.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightStageSummary {
    /// The stage.
    pub stage: InsightStage,
    /// Flows that had the stage.
    pub samples: u64,
    /// The median in milliseconds.
    pub median_ms: f64,
    /// The 90th percentile in milliseconds.
    pub p90_ms: f64,
    /// The reference to compare with, as it is now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<InsightReference>,
}

/// Counts of an aggregate over some time.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightCounts {
    /// Flows that ended.
    pub flows: u64,
    /// Flows that failed.
    pub failed: u64,
    /// Failed flows by the stage they failed in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failures: Vec<InsightFailures>,
    /// Bytes sent.
    pub uploaded_bytes: u64,
    /// Bytes received.
    pub downloaded_bytes: u64,
}

/// `insight.services`: which network.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InsightServicesQuery {
    /// A network identifier; the current network when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
}

/// One aggregate of `insight.services`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightRow {
    /// What it is kept for.
    pub key: InsightKey,
    /// The registrable domain for a domain row. Absent for historical service IDs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    /// What to call its site, as [`super::SiteKey::name`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_name: Option<String>,
    /// Its counts.
    pub counts: InsightCounts,
    /// Failed flows over flows, 0 to 1.
    pub failure_rate: f64,
    /// The failure rate of its reference, when there is enough history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_failure_rate: Option<f64>,
    /// Stages with samples, in the order of a flow.
    pub stages: Vec<InsightStageSummary>,
    /// What is inferred of it now (see `insight.findings`); empty when it
    /// is as usual or cannot be judged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub states: Vec<InsightState>,
    /// The stages that are slower than usual.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slower_stages: Vec<InsightStage>,
}

/// Recent application hosts for one subject, across all its paths.
/// A bounded sample from memory, never reconstructed from a catalog.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightSite {
    /// Subject kind and name match the keys in this report.
    pub kind: InsightSubjectKind,
    /// The observed registrable domain.
    pub name: String,
    /// Distinct observed hosts, most recent first.
    pub hosts: Vec<String>,
    /// Registrable domain of a recent application flow that received data.
    /// The icon request rechecks this evidence on the current network.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_domain: Option<String>,
}

/// Recent application activity for one observed host on the selected network.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightActivity {
    /// Full host name as observed, normalized for comparison.
    pub domain: String,
    /// The domain used for flow filtering and aggregation.
    pub registrable_domain: String,
    /// Last observed activity in Unix milliseconds.
    pub last_active_ms: u64,
    /// resolving, routing, connecting, active, closed, failed or rejected.
    pub state: String,
    /// Measured routing including routing DNS. Failed attempts carry the stage instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing_ms: Option<f64>,
    /// Completed connection to the node or direct destination, not total request latency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connect_ms: Option<f64>,
    /// The outbound reused a session and did not open a fresh connection.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reused: bool,
    /// Stage at which this attempt failed. Absent on refusals and non-failures.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<TimingStage>,
    /// What to call the site, as [`super::SiteKey::name`], on its own host
    /// or `www.`. Never a search hint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_name: Option<String>,
}

/// The aggregates of the last 15 minutes on a network.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightServices {
    /// The network, when one was asked for or the device is on one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
    /// Start of the first five-minute interval included (Unix
    /// milliseconds).
    pub since_ms: u64,
    /// When the answer was made.
    pub until_ms: u64,
    /// One row per aggregate, by subject, then outbound.
    pub rows: Vec<InsightRow>,
    /// Where the sites of `rows` go now, by the rules and choices in effect:
    /// the current one of `insight.site`. Those no flow in memory tells of
    /// are left out, and all of them for another network than the current.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ways: Vec<InsightWay>,
    /// Evidence from retained flows, independent of the aggregate counts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sites: Vec<InsightSite>,
    /// Recent hosts in effective activity order, independent of rows and sites.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub activity: Vec<InsightActivity>,
    /// The bounded activity sample omitted hosts.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub activity_truncated: bool,
}

/// Where a site goes now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InsightWay {
    /// The registrable domain, as [`InsightRow::domain`].
    pub domain: String,
    /// The outbound its next flow takes.
    pub outbound: String,
}

/// `insight.history`: a domain, an outbound or both.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InsightHistoryQuery {
    /// A network identifier; the current network when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
    /// Pass `key.name` from `insight.services` verbatim. A bare domain selects only domain aggregates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    /// A leaf outbound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outbound: Option<String>,
    /// Only intervals starting at or after this (Unix milliseconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<u64>,
    /// Only intervals starting before this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
}

/// One five-minute interval of a series.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightPoint {
    /// Start of the interval (Unix milliseconds).
    pub start_ms: u64,
    /// Its counts.
    pub counts: InsightCounts,
    /// Stages with samples.
    pub stages: Vec<InsightStageSummary>,
    /// The usual failure rate, as it is now; none with too few flows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_reference: Option<InsightFailureReference>,
    /// The interval failed clearly more than usual: at least 5 of at least
    /// 20 flows, 3 times the usual rate and one in ten.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub failing_more: bool,
}

/// A usual failure rate.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightFailureReference {
    /// Failed flows over flows, 0 to 1.
    pub rate: f64,
}

/// A series of five-minute intervals with flows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightSeries {
    /// The outbound, for the series of one subject split by outbound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outbound: Option<String>,
    /// Oldest first; intervals without flows are left out.
    pub points: Vec<InsightPoint>,
}

/// The five-minute series of a subject or outbound on a network, for up
/// to 48 hours.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightHistory {
    /// The network.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
    /// For a subject alone, one series per outbound; otherwise one series
    /// of everything matching.
    pub series: Vec<InsightSeries>,
}

/// Where an export page continues.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InsightExportCursor {
    /// After the five-minute intervals of this hour (Unix milliseconds of
    /// its start).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hour_ms: Option<u64>,
    /// After this many aggregates of the reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_keys: Option<u32>,
}

/// `insight.export`: which page.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InsightExportQuery {
    /// The `next` of the previous page; the first page when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<InsightExportCursor>,
}

/// A histogram: counts of the buckets from `first_bucket` on (see
/// `bucket_bounds_ms`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightHistogram {
    /// The stage.
    pub stage: InsightStage,
    /// The first bucket with samples.
    pub first_bucket: u32,
    /// Counts from it to the last bucket with samples; the reference's
    /// are weights with older samples counting less.
    pub counts: Vec<f64>,
}

/// One aggregate of a five-minute interval.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightExportEntry {
    /// What it is kept for.
    pub key: InsightKey,
    /// Its counts.
    pub counts: InsightCounts,
    /// Histograms of the stages with samples.
    pub histograms: Vec<InsightHistogram>,
}

/// A five-minute interval.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightExportSlot {
    /// Start (Unix milliseconds).
    pub start_ms: u64,
    /// Its aggregates.
    pub entries: Vec<InsightExportEntry>,
    /// What the DNS servers answered.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lookups: Vec<InsightExportLookups>,
}

/// The questions a DNS server got on a network in an interval; answers
/// from the cache are not among them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightExportLookups {
    /// The network.
    pub network: String,
    /// The DNS server's tag.
    pub server: String,
    /// The outbound the questions left through, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outbound: Option<String>,
    /// Questions.
    pub asked: u64,
    /// Those it did not answer, or could not find out.
    pub failed: u64,
    /// The first bucket of `counts` (see `bucket_bounds_ms`).
    pub first_bucket: u32,
    /// How long the answers took.
    pub counts: Vec<u64>,
}

/// The flows, failures and histograms of one aggregate in the hour being
/// collected.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightExportHistograms {
    /// What it is kept for.
    pub key: InsightKey,
    /// Flows that ended.
    #[serde(default)]
    pub flows: f64,
    /// Failed flows by the stage they failed in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failures: Vec<InsightFailureWeight>,
    /// Histograms of the stages with samples.
    pub histograms: Vec<InsightHistogram>,
    /// TCP segments of the flows that ended.
    #[serde(default)]
    pub segments: f64,
    /// Those of them that were lost or out of order.
    #[serde(default)]
    pub lost: f64,
}

/// The hour still being collected for the reference.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightExportHour {
    /// The local hour: hours since 1970-01-01 00:00 local time.
    pub local_hour: i64,
    /// Its aggregates.
    pub entries: Vec<InsightExportHistograms>,
}

/// What is still in memory: the running five-minute interval and hour.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightExportCurrent {
    /// The running five-minute interval and those not saved yet.
    pub slots: Vec<InsightExportSlot>,
    /// The running hour and those not merged into the reference yet.
    pub hours: Vec<InsightExportHour>,
}

/// One aggregate of the reference. Everything is a weight: older flows
/// count less.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightExportKey {
    /// When it last had samples (Unix milliseconds).
    pub last_ms: u64,
    /// The aggregate.
    #[serde(flatten)]
    pub usual: InsightExportHistograms,
}

/// A page of the aggregates as they are kept: the first page has what is
/// in memory and the bucket bounds, the following ones the saved
/// five-minute intervals an hour at a time, then the reference.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightExport {
    /// Bounds of the histogram buckets in milliseconds: bucket `i` holds
    /// durations from `bucket_bounds_ms[i]` up to `bucket_bounds_ms[i +
    /// 1]`, the last one also longer ones (first page only).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bucket_bounds_ms: Vec<f64>,
    /// What is in memory (first page only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<InsightExportCurrent>,
    /// Saved five-minute intervals.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slots: Vec<InsightExportSlot>,
    /// Aggregates of the reference.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reference: Vec<InsightExportKey>,
    /// Where the next page starts; none after the last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<InsightExportCursor>,
}

/// `insight.incidents`: compact evidence kept independently of the timeline.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InsightIncidentsQuery {
    /// Include incidents last observed at or after this Unix millisecond.
    /// Defaults to the full retention window. Counts cover the whole incident.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<u64>,
    /// Only incidents observed on this network.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
}

/// TUN dropped a returning connection. No subsequent observation proves
/// recovery, even when no further alerts arrived.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RoutingLoopIncident {
    /// First alert in this incident, in Unix milliseconds.
    pub first_ms: u64,
    /// Last alert, not an end time.
    pub last_ms: u64,
    /// Rate-limited alerts, not packets, connections or affected applications.
    pub alerts: u64,
    /// Opaque network identifier, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_id: Option<String>,
    /// TUN inbound tag.
    pub inbound: String,
    /// TCP, UDP or ICMP.
    pub transport: String,
    /// Action taken on traffic returning to the TUN.
    pub action: IncidentAction,
    /// Recovery evidence, independent of the last alert time.
    pub recovery: IncidentRecovery,
}

/// What the kernel did in response.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum IncidentAction {
    /// The returning traffic was discarded to interrupt the loop.
    Dropped,
}

/// Whether later evidence confirmed recovery.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum IncidentRecovery {
    /// No independent confirmation is available.
    Unconfirmed,
}

/// Up to 256 incident summaries over seven days, most recent first.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct InsightIncidents {
    /// Effective lower bound for the last alert, not a promise of coverage.
    pub since_ms: u64,
    /// When the query was evaluated, in Unix milliseconds.
    pub as_of_ms: u64,
    /// The capacity limit discarded evidence in this period before network filtering.
    pub truncated: bool,
    /// Alerts on the same network, inbound and transport up to 60 seconds apart.
    pub routing_loops: Vec<RoutingLoopIncident>,
}

/// `insight.timeline`: a time range of the last hour, optionally of one
/// network.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InsightTimelineQuery {
    /// Only events sent at or after this (Unix milliseconds); an hour ago
    /// when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<u64>,
    /// Only events sent before this; now when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
    /// Only events sent on this network, and its `network_changed` events
    /// in either direction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
}

/// An event kept for the timeline.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct TimelineEntry {
    /// When it was sent (Unix milliseconds).
    pub at_ms: u64,
    /// The network the device was on then, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_id: Option<String>,
    /// Who asked for the change the event is about, as the event said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    /// The account logged in over HTTP that asked for it, as the event said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// The paired device it was changed from, by its `id` in `link.status`;
    /// `actor` is then what that device is called here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_device: Option<String>,
    /// The event as it was sent. A conclusion is one entry, its
    /// `conclusion_started` (with what it last said), whatever its
    /// `conclusion_updated` and `conclusion_ended` events were; one that
    /// started before the range is its `conclusion_ended`.
    pub event: crate::Event,
    /// What the user is told of it: the apps leave out `record_only`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<super::ConclusionLevel>,
    /// For a conclusion that ended: when.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_ms: Option<u64>,
    /// For a conclusion that ended: why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<super::ConclusionEnd>,
}

/// The occasional events of a time range, oldest first.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct InsightTimeline {
    /// The range: from (Unix milliseconds).
    pub since_ms: u64,
    /// Up to.
    pub until_ms: u64,
    /// The events.
    pub entries: Vec<TimelineEntry>,
}

/// What is wrong with a part of the network: an inference from what real
/// connections showed, compared with what is usual.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InsightState {
    /// Connections or answers take clearly longer than usual.
    Slower,
    /// Connections fail, or get no answer, that usually do.
    FailingMore,
    /// Connections lose clearly more than usual.
    Lossy,
}

/// The part of the network a finding is about: the largest that explains
/// what went wrong while others did well at the same moments.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InsightCauseKind {
    /// The network the device is on: nothing that goes through it does
    /// well.
    LocalNetwork,
    /// The DNS servers of that network.
    Dns,
    /// All that goes through one outbound: the node, or connecting
    /// directly.
    Outbound,
    /// One domain.
    Service,
}

/// Why a finding ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InsightEnd {
    /// What was affected does well again.
    Recovered,
    /// Nothing was seen of it any more.
    NoSamples,
    /// It turned out to be part of a larger trouble, which has a finding of
    /// its own.
    Superseded,
}

/// The part of the network a finding is about.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InsightCause {
    /// Which part.
    pub kind: InsightCauseKind,
    /// The outbound, for `outbound`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outbound: Option<String>,
    /// The registrable domain, for `service`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    /// What to call that site, as [`super::SiteKey::name`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_name: Option<String>,
    /// Nothing else was seen to do well meanwhile, so that what lies before
    /// this part, such as the local network, may be the reason too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unsure: bool,
    /// The key of what to call this part in the text table
    /// (`apps/text.toml`) when its name alone says too much: an outbound
    /// that cannot be told from the local network.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// A slower stage of an aggregate: its median and the reference it is
/// compared with.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightSlowStage {
    /// The stage.
    pub stage: InsightStage,
    /// Times it was seen.
    pub samples: u64,
    /// The median in milliseconds.
    pub median_ms: f64,
    /// The reference median.
    pub reference_median_ms: f64,
    /// The reference 90th percentile.
    pub reference_p90_ms: f64,
    /// In `insight_finding_started` of a finding blamed on a local network
    /// other than cellular: the reference median of the same aggregate on
    /// cellular data, when there is enough of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cellular_median_ms: Option<f64>,
}

/// The evidence of one aggregate in a finding.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightEvidence {
    /// The aggregate.
    pub key: InsightKey,
    /// What to call its site, as [`super::SiteKey::name`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_name: Option<String>,
    /// What is inferred of it.
    pub states: Vec<InsightState>,
    /// The first time something was wrong with it (Unix milliseconds), of
    /// the last two minutes.
    pub since_ms: u64,
    /// What was seen of it since, of the last two minutes: once a second
    /// and connection.
    pub flows: u64,
    /// Those that failed or got no answer, by stage.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failures: Vec<InsightFailures>,
    /// Failed flows over flows.
    pub failure_rate: f64,
    /// The reference failure rate, when there is enough history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_failure_rate: Option<f64>,
    /// Those that lost more than usual.
    #[serde(default)]
    pub lossy: u64,
    /// The share of what they sent and received that was lost or out of
    /// order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loss_rate: Option<f64>,
    /// Its slower stages.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slower: Vec<InsightSlowStage>,
}

/// An event of the timeline close to when a finding started: a possible
/// cause.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InsightCauseEvent {
    /// When it was sent (Unix milliseconds); see `insight.timeline`.
    pub at_ms: u64,
    /// Which event.
    pub kind: crate::EventKind,
}

/// An inference: a part of a network that does worse than usual.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightFinding {
    /// The network.
    pub network: String,
    /// What is wrong with it, the most common first.
    pub states: Vec<InsightState>,
    /// The part. Absent only in records of earlier versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<InsightCause>,
    /// Since when (Unix milliseconds): the first time something was wrong.
    pub since_ms: u64,
    /// Inclusive start of the stretch the evidence is of.
    pub window_start_ms: u64,
    /// Exclusive end of it: right after the last time something was wrong,
    /// also of one that ended, which shows only later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_end_ms: Option<u64>,
    /// Why it ended, for `insight_finding_ended`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended: Option<InsightEnd>,
    /// The slower stages over all its aggregates.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slower_stages: Vec<InsightStage>,
    /// The stages its failed flows failed in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failure_stages: Vec<TimingStage>,
    /// The aggregates and their evidence.
    pub evidence: Vec<InsightEvidence>,
    /// Events of the timeline from two minutes before `since_ms` until
    /// then: possible causes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<InsightCauseEvent>,
}

/// `insight.findings`: which network.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InsightFindingsQuery {
    /// A network identifier; the current network when omitted. Only that
    /// one has findings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
}

/// What is inferred now.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightFindings {
    /// When it was judged (Unix milliseconds).
    pub at_ms: u64,
    /// The findings, those too short to have been announced yet too.
    pub findings: Vec<InsightFinding>,
}

/// `insight.outbounds`: which network.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InsightOutboundsQuery {
    /// A network identifier; the current network when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
}

/// Flows an outbound carried: those that ended over the last 15 minutes
/// and those still open.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InsightCarried {
    /// Flows, ended and open.
    pub flows: u64,
    /// Of them, still open.
    pub open: u64,
    /// Bytes sent: in full for ended flows, so far for open ones.
    pub up_bytes: u64,
    /// Bytes received.
    pub down_bytes: u64,
}

/// Where an outbound's round trip to its node comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InsightRttSource {
    /// Mostly measured on reused sessions (HTTP/2 PING, QUIC).
    Session,
    /// Mostly the time new connections took to connect.
    Connect,
}

/// A stage of an outbound over the last 15 minutes, all subjects merged,
/// with the reference of the same subjects merged.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightOutboundStage {
    /// Flows that had it.
    pub samples: u64,
    /// The median in milliseconds.
    pub median_ms: f64,
    /// The 90th percentile.
    pub p90_ms: f64,
    /// The reference, when there is enough history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<InsightReference>,
}

/// What one group, as the rules chose it, sent through an outbound.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InsightOutboundRoute {
    /// The group the rule chose (or the mode's), outermost; none when the
    /// rule chose the outbound itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Its TCP flows.
    pub tcp: InsightCarried,
    /// Its UDP flows.
    pub udp: InsightCarried,
}

/// An outbound flows went through over the last 15 minutes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightOutbound {
    /// The outbound (the node a group resolved to).
    pub outbound: String,
    /// TCP flows.
    pub tcp: InsightCarried,
    /// UDP flows.
    pub udp: InsightCarried,
    /// By the group they came through, most bytes first.
    pub routes: Vec<InsightOutboundRoute>,
    /// The round trip to the node; none when no flow reported one (a
    /// direct outbound, a WireGuard or Tailscale endpoint).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_rtt: Option<InsightOutboundStage>,
    /// Where the round trip comes from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtt_source: Option<InsightRttSource>,
    /// Connecting: to the node, or to the destination when direct.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connect: Option<InsightOutboundStage>,
    /// What `insight.findings` puts on this outbound as the cause.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub states: Vec<InsightState>,
    /// Flows of the window that ended, across all subjects.
    #[serde(default)]
    pub ended: u64,
    /// Of them, those that failed.
    #[serde(default)]
    pub failed: u64,
    /// The usual failure rate of the same subjects; none with too few
    /// flows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_failure_rate: Option<f64>,
}

/// The outbounds of a network over the last 15 minutes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightOutbounds {
    /// When (Unix milliseconds).
    pub at_ms: u64,
    /// The network; none when the device is on none it recognized.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
    /// Most bytes first.
    pub outbounds: Vec<InsightOutbound>,
}

/// How many times something was tried and how many of them succeeded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InsightAttempts {
    /// Tries: flows through the node, or speed tests of it.
    pub attempts: u64,
    /// Of them, those that succeeded: a flow that did not fail resolving
    /// the node, connecting or in TLS with it; a test without an error.
    pub succeeded: u64,
}

/// The spread of a stage's durations.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightSpread {
    /// Flows or tests that had the stage.
    pub samples: u64,
    /// The median in milliseconds.
    pub median_ms: f64,
    /// The 90th percentile.
    pub p90_ms: f64,
}

/// What was slow at a node's slow local hours.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InsightSlowCause {
    /// The network it was used on, on more days than the node itself:
    /// such as broadband in the evening.
    LocalNetwork,
    /// The node or the way to it.
    Node,
}

/// Adjacent local hours at which a node or the network it was used on was
/// slow on two or more of the last 7 local days, as `insight.problems` tells,
/// and the node's round trip (connecting, for a node without one) longer than
/// over all hours.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightSlowHours {
    /// The first local hour, 0–23.
    pub start_hour: u8,
    /// Hours in the run, past midnight when `start_hour + hours` exceeds 24.
    pub hours: u8,
    /// Samples in the run.
    pub samples: u64,
    /// The median of the run in milliseconds.
    pub median_ms: f64,
    /// The median over all hours.
    pub usual_ms: f64,
    /// What it is put down to.
    pub cause: InsightSlowCause,
}

/// What a node's last 7 local days say about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InsightNodeVerdictKind {
    /// Tried on at least 3 days, at least 6 times, never succeeded, while
    /// another node of its subscription (or of a group it is in)
    /// succeeded on the same network the same day, on a network without
    /// a captive portal.
    LongFailing,
    /// The same on some networks only; it succeeded on another.
    FailingOnNetwork,
}

/// A network a node failed on, and the evidence there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InsightNodeFailedOn {
    /// A network identifier.
    pub network: String,
    /// Local days it was tried there while another node succeeded.
    pub days: u32,
    /// Tries on those days, none successful.
    pub attempts: u64,
}

/// What a node's last 7 local days say about it, with the evidence.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InsightNodeVerdict {
    /// What it says.
    pub kind: InsightNodeVerdictKind,
    /// Local days counted as evidence: tried while another node succeeded
    /// on the same network.
    pub days: u32,
    /// Tries on those days, none successful.
    pub attempts: u64,
    /// The networks it failed on.
    pub networks: Vec<InsightNodeFailedOn>,
}

/// `insight.nodes`: which nodes, over how many local days.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InsightNodesQuery {
    /// A network identifier; all networks when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
    /// A subscription: only its nodes, those without data too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription: Option<String>,
    /// Local days up to today, 1–35; 7 when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub days: Option<u32>,
}

/// A node's record over the days asked for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightNodeProfile {
    /// The outbound by its current name.
    pub outbound: String,
    /// Its subscription, for a subscription node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription: Option<String>,
    /// Real flows through it.
    pub flows: InsightAttempts,
    /// Speed tests of it, by automatic groups or by hand.
    pub tests: InsightAttempts,
    /// The round trip to the node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_rtt: Option<InsightSpread>,
    /// Connecting to the node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connect: Option<InsightSpread>,
    /// Its slow local hours over the last 7 days.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slow_hours: Vec<InsightSlowHours>,
    /// What the last 7 days say about it, on every network.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<InsightNodeVerdict>,
}

/// A step that removes a subscription's nodes that failed for a week,
/// by their names in the source: preview it with `subscription.preview`
/// and append it to the subscription's `process`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InsightNodeSuggestion {
    /// The subscription.
    pub subscription: String,
    /// `{"exclude": "^(?:<name>|…)$"}`.
    pub step: rivulet_config::subscriptions::ProcessStep,
    /// The nodes it removes, by their current names.
    pub nodes: Vec<String>,
}

/// Nodes' records (`insight.nodes`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightNodes {
    /// When the query ran.
    pub at_ms: u64,
    /// The first local day counted, `YYYY-MM-DD`.
    pub since_day: String,
    /// The last, today.
    pub until_day: String,
    /// Nodes with flows or tests over the days (and, for a subscription,
    /// its nodes without), most tries first.
    pub nodes: Vec<InsightNodeProfile>,
    /// For each subscription with nodes that failed for a week.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suggestions: Vec<InsightNodeSuggestion>,
    /// Some of what was read is incomplete: hours with flows or tests on
    /// networks beyond what an hour keeps, or renames of nodes dropped
    /// from before some of it, which may leave rows under old names.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub incomplete: bool,
}

/// `insight.node`: which node, where, over how many local days.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InsightNodeQuery {
    /// The outbound by its current name.
    pub outbound: String,
    /// A network identifier; all networks when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
    /// Local days up to today, 1–35; 7 when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub days: Option<u32>,
}

/// A node on a local day.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightNodeDay {
    /// `YYYY-MM-DD`.
    pub day: String,
    /// Real flows through it.
    pub flows: InsightAttempts,
    /// Speed tests of it.
    pub tests: InsightAttempts,
    /// The round trip to the node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_rtt: Option<InsightSpread>,
    /// Connecting to the node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connect: Option<InsightSpread>,
    /// The latency the speed tests measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_latency: Option<InsightSpread>,
}

/// A node at a local hour of the day over the last 7 days.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightNodeHour {
    /// 0–23.
    pub hour: u8,
    /// Samples of the round trip (or of connecting, see `hour_stage`).
    pub samples: u64,
    /// The median in milliseconds, with samples.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub median_ms: Option<f64>,
    /// The 90th percentile, with samples.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p90_ms: Option<f64>,
}

/// A node by day and by hour.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightNodeSeries {
    /// Every local day asked for, oldest first.
    pub days: Vec<InsightNodeDay>,
    /// The 24 local hours.
    pub hours: Vec<InsightNodeHour>,
    /// The slow local hours.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slow_hours: Vec<InsightSlowHours>,
}

/// A node on one network.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightNodeNetwork {
    /// A network identifier.
    pub network: String,
    /// Its days and hours there.
    #[serde(flatten)]
    pub series: InsightNodeSeries,
}

/// One node's record (`insight.node`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightNode {
    /// When the query ran.
    pub at_ms: u64,
    /// The outbound by its current name.
    pub outbound: String,
    /// Its subscription, for a subscription node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription: Option<String>,
    /// What `hours` measure: `node_rtt`, or `connect` for a node without
    /// a round trip.
    pub hour_stage: InsightStage,
    /// The networks asked for together.
    #[serde(flatten)]
    pub series: InsightNodeSeries,
    /// Each network with flows or tests, most tries first.
    pub networks: Vec<InsightNodeNetwork>,
    /// What the last 7 days say about it, on every network.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<InsightNodeVerdict>,
    /// Some of what was read is incomplete: hours with flows or tests on
    /// networks beyond what an hour keeps, or renames of nodes dropped
    /// from before some of it, which may leave rows under old names.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub incomplete: bool,
}

/// `insight.networks`: over which period.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InsightNetworksQuery {
    /// The start, 7 days before `until_ms` when omitted; at most 35 days
    /// before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<u64>,
    /// The end, now when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
}

/// A node's round trip on a network against the other networks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightPairedNode {
    /// The outbound by its current name.
    pub outbound: String,
    /// The median here over the median on the other networks together.
    pub ratio: f64,
    /// Round trips on this network.
    pub samples: u64,
    /// Their median in milliseconds.
    pub median_ms: f64,
    /// Round trips on the other networks.
    pub others_samples: u64,
    /// Their median in milliseconds.
    pub others_median_ms: f64,
}

/// The nodes used both on a network and on others, at least 20 round
/// trips on each side.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightPaired {
    /// The median of the nodes' ratios.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub median_ratio: Option<f64>,
    /// Most samples first.
    pub nodes: Vec<InsightPairedNode>,
}

/// What a network's comparison says about it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InsightNetworkVerdict {
    /// At least 2 common nodes, and at least 2 in 3 of them 1.5 times as
    /// slow here and 30 ms more.
    Slower {
        /// Common nodes.
        nodes: u32,
        /// Of them, slower here.
        slower: u32,
    },
    /// Failing through nodes clearly more than on the other networks
    /// together, by the same rule as a finding of failing more.
    FailingMore {
        /// Flows through nodes that failed to resolve the node, connect or in TLS.
        failed: u64,
        /// Flows through nodes.
        flows: u64,
        /// The rate on the other networks.
        others_rate: f64,
    },
}

/// A lasting conclusion the daemon keeps about a network.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum InsightNetworkConclusion {
    /// IPv6 destinations fail while IPv4 works.
    Ipv6Unreachable,
    /// QUIC goes unanswered while TCP works.
    QuicUnreachable,
    /// Large packets are lost.
    MtuBlackhole,
    /// A login page comes first.
    CaptivePortal,
}

/// A network over the period.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightNetworkSummary {
    /// A network identifier; `network.list` has its name.
    pub network: String,
    /// Its kind, when the daemon remembers the network.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<super::NetworkKind>,
    /// Local days with flows.
    pub days: u32,
    /// Hours with flows, of the last 8 days of the period (older
    /// days are kept by the day).
    pub hours: u32,
    /// Flows through every outbound.
    pub flows: u64,
    /// Bytes sent.
    pub uploaded_bytes: u64,
    /// Bytes received.
    pub downloaded_bytes: u64,
    /// Connecting directly; a fact only, as it mixes sites.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_connect: Option<InsightSpread>,
    /// Flows through nodes.
    pub node_flows: u64,
    /// Of them, those failing to resolve the node, connect or in TLS.
    pub node_failed: u64,
    /// The same nodes here and on the other networks.
    pub paired: InsightPaired,
    /// What the comparison says about the network.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub verdicts: Vec<InsightNetworkVerdict>,
    /// The lasting conclusions about it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conclusions: Vec<InsightNetworkConclusion>,
}

/// Networks side by side (`insight.networks`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightNetworks {
    /// When the query ran.
    pub at_ms: u64,
    /// The start of the period.
    pub since_ms: u64,
    /// Its end.
    pub until_ms: u64,
    /// The current network first, then most flows first.
    pub networks: Vec<InsightNetworkSummary>,
    /// Some of what was read is incomplete: hours with flows or tests on
    /// networks beyond what an hour keeps, or renames of nodes dropped
    /// from before some of it, which may leave rows under old names.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub incomplete: bool,
}

/// `insight.apps`: where and over which period.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InsightAppsQuery {
    /// Include the per-hour or per-day series for exactly this app.
    /// Does not narrow the comparison group or totals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// A network identifier; all networks when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<String>,
    /// The start, 24 hours before `until_ms` when omitted; at most 35
    /// days before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<u64>,
    /// The end, now when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
}

/// An app or another origin failing clearly more than the other flows on
/// a network, by the rule of a finding of failing more.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct InsightAppFailingMore {
    /// A network identifier.
    pub network: String,
    /// Its failed flows there.
    pub failed: u64,
    /// Its flows there.
    pub flows: u64,
    /// The failed flows of the other origins there together, those of
    /// the kernel itself excepted.
    pub others_failed: u64,
    /// Their flows.
    pub others_flows: u64,
}

/// An app's flows over the period.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightApp {
    /// The app: the outermost bundle identifier on macOS, the package
    /// name on Android, the executable's name otherwise, as `Flow.app`.
    pub app: String,
    /// Its flows.
    #[serde(flatten)]
    pub counts: InsightCounts,
    /// The networks it fails clearly more on than the other apps.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failing_more: Vec<InsightAppFailingMore>,
}

/// A nonempty bucket at the precision actually retained on disk.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightAppPoint {
    /// Beginning of the bucket in Unix milliseconds.
    pub start_ms: u64,
    /// True for a compacted local day, false for an hour.
    pub daily: bool,
    /// Only connections of the requested application and network scope.
    pub counts: InsightCounts,
}

/// Flows by app (`insight.apps`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightApps {
    /// Requested application's oldest-first nonempty buckets, absent on
    /// platforms without application identity or when no app was requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series: Option<Vec<InsightAppPoint>>,
    /// When the query ran.
    pub at_ms: u64,
    /// The start of the period.
    pub since_ms: u64,
    /// Its end.
    pub until_ms: u64,
    /// The platform tells which app opened a flow; on iOS it does not,
    /// and the rest is empty.
    pub supported: bool,
    /// Why not, when not supported: `process_platform_unsupported`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Each app, most bytes first.
    pub apps: Vec<InsightApp>,
    /// Flows of apps beyond the rows an hour keeps, together.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other: Option<InsightCounts>,
    /// Flows of no app: system processes (those whose process was not
    /// found among them) and other devices; the kernel's own are not
    /// counted.
    pub unknown: InsightCounts,
    /// Some hours are incomplete: flows on networks beyond what an hour
    /// keeps were not counted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub incomplete: bool,
}

/// `insight.origins`: where, over which period and which origins.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InsightOriginsQuery {
    /// A network identifier; all networks when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_id: Option<String>,
    /// Only origins of this kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<super::FlowOriginKind>,
    /// The start, 24 hours before `until_ms` when omitted; at most 35
    /// days before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<u64>,
    /// The end, now when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
    /// Origins listed at most, the rest counted in `other` (20).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// Also the sites each origin went to.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sites: bool,
}

/// An origin's flows over the period.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightOrigin {
    /// The kind of origin.
    pub kind: super::FlowOriginKind,
    /// What flows of the kind are grouped by, as `FlowOrigin.key`.
    pub key: String,
    /// The name the platform shows for an `app`, as `FlowOrigin.name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Its flows.
    #[serde(flatten)]
    pub counts: InsightCounts,
    /// The networks it fails clearly more on than the other origins
    /// there; the kernel's own flows are not compared with.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failing_more: Vec<InsightAppFailingMore>,
    /// With `sites`: where its flows went, most bytes first. An hour keeps
    /// a bounded number of pairs of an origin and a site; what is beyond
    /// it is missing here and only in `counts`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sites: Vec<super::InsightOriginSite>,
}

/// Flows by origin (`insight.origins`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightOrigins {
    /// When the query ran.
    pub at_ms: u64,
    /// The start of the period.
    pub since_ms: u64,
    /// Its end.
    pub until_ms: u64,
    /// The platform tells who opened a flow; on iOS it does not, and the
    /// rest is empty.
    pub supported: bool,
    /// Why not, when not supported: `process_platform_unsupported`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The origins with the most bytes, most first, up to the limit.
    pub origins: Vec<InsightOrigin>,
    /// The rest together: origins beyond the limit, and those beyond the
    /// rows an hour keeps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other: Option<InsightCounts>,
    /// Some hours are incomplete: flows on networks beyond what an hour
    /// keeps were not counted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub incomplete: bool,
}

/// `insight.targets`: where, over which period and which targets.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InsightTargetsQuery {
    /// A network identifier; all networks when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_id: Option<String>,
    /// Only targets of this kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<super::FlowTargetKind>,
    /// Only this target, by its key (`FlowTarget.key`), with its flows by
    /// outbound in `outbounds`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// The start, 24 hours before `until_ms` when omitted; at most 35
    /// days before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<u64>,
    /// The end, now when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
    /// Targets listed at most, the rest counted in `other` (20).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// A target's flows over the period.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightTarget {
    /// The kind of target.
    pub kind: super::FlowTargetKind,
    /// What flows of the kind are grouped by, as `FlowTarget.key`.
    pub key: String,
    /// Its flows.
    #[serde(flatten)]
    pub counts: InsightCounts,
}

/// A target's flows through one outbound, with the stage that belongs to
/// the target: the node reaching it through a node, connecting to it
/// directly.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightTargetOutbound {
    /// The outbound under its current name; absent for flows whose node
    /// was replaced while they ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outbound: Option<String>,
    /// Its flows.
    #[serde(flatten)]
    pub counts: InsightCounts,
    /// The stage's times, when it had any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<InsightSpread>,
    /// Flows that failed in the stage: the node not reaching the target,
    /// or not connecting to it directly.
    pub stage_failed: u64,
    /// The share of the flows that reached the stage and failed in it,
    /// from 0 to 1; absent when none reached it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage_failure_rate: Option<f64>,
}

/// Flows by target (`insight.targets`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsightTargets {
    /// When the query ran.
    pub at_ms: u64,
    /// The start of the period.
    pub since_ms: u64,
    /// Its end.
    pub until_ms: u64,
    /// The targets with the most bytes, most first, up to the limit.
    pub targets: Vec<InsightTarget>,
    /// The rest together: targets beyond the limit, and those an hour
    /// gave up for others.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub other: Option<InsightCounts>,
    /// With `target`: its flows by outbound, most flows first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outbounds: Option<Vec<InsightTargetOutbound>>,
    /// Some of what was read is incomplete: hours with flows on networks
    /// beyond what an hour keeps, or renames of nodes dropped from before
    /// some of it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub incomplete: bool,
}

/// A kind of private value a diagnostic report keeps as it is or replaces
/// with a code, the same code for the same value throughout the report.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ReportCategory {
    /// IP addresses, ports, gateways, subnets and the servers of nodes;
    /// a code keeps the family and whether the address is private.
    Addresses,
    /// Host names, registrable domains and server names of TLS.
    Domains,
    /// Network identifiers, names and Wi-Fi names; the kind stays.
    Networks,
    /// Names of nodes, groups and subscriptions; the protocol stays.
    Nodes,
    /// Historical service IDs. Domains require the domains option.
    Services,
    /// App identifiers and process names (paths never appear).
    Apps,
}

impl ReportCategory {
    /// Every category, in order.
    pub const ALL: [ReportCategory; 6] = [
        Self::Addresses,
        Self::Domains,
        Self::Networks,
        Self::Nodes,
        Self::Services,
        Self::Apps,
    ];
    /// Kept unless asked otherwise: nodes, services and apps.
    pub fn kept_by_default(self) -> bool {
        matches!(self, Self::Nodes | Self::Services | Self::Apps)
    }
}

/// `insight.report`: the period and what to keep, or where to go on.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InsightReportQuery {
    /// The start, an hour before `until_ms` when omitted; at most 35 days
    /// before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<u64>,
    /// The end, now when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
    /// The categories kept as they are; the others are replaced by codes.
    /// Nodes, services and apps when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep: Option<Vec<ReportCategory>>,
    /// The `next` of the page before; the report's period and categories
    /// come from it, and the other fields must be omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<InsightReportCursor>,
}

/// Where the next page of a report starts. It holds the report's key for
/// its codes, which is dropped with the last page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InsightReportCursor {
    /// The key of the report's codes (hexadecimal).
    pub key: String,
    /// When the report was asked for.
    pub at_ms: u64,
    /// The period: from.
    pub since_ms: u64,
    /// Up to.
    pub until_ms: u64,
    /// The categories kept.
    pub keep: Vec<ReportCategory>,
    /// The part of the report to go on with.
    pub part: u32,
    /// Records of that part already sent.
    pub sent: u64,
    /// Flows of the period left out before the newest ones kept.
    pub flows_skipped: u64,
}

/// A page of a diagnostic report: lines of JSON, each a record with a
/// `kind`, the first page starting with the `report` record.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct InsightReport {
    /// The lines, without line ends.
    pub lines: Vec<String>,
    /// Where the next page starts; absent on the last page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<InsightReportCursor>,
}

/// An observed registrable domain, never a caller-supplied URL.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InsightIconQuery {
    /// Canonical registrable domain reported in InsightSite::icon_domain.
    pub service: String,
}

/// A cached or newly fetched site icon.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct InsightIcon {
    /// The registrable domain for which the kernel checked recent traffic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    /// The same registrable domain as service.
    pub domain: String,
    /// Base64-encoded image. Absent when the site has no usable icon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// Unix milliseconds of the image's last successful validation (valid 200 or 304).
    /// Cache hits and failed refreshes preserve this time. Absent without an image
    /// or on older kernels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified_ms: Option<u64>,
}

/// A single snapshot of closed user flows. The session archive is independent
/// of this short window and always ends at the same upper bound.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InsightReviewQuery {
    /// Inclusive Unix milliseconds, defaulting to the last 15 minutes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_ms: Option<u64>,
    /// Exclusive Unix milliseconds, defaulting to now inclusive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_ms: Option<u64>,
}

/// Evidence for a short retrospective, without attributing a cause.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct InsightReview {
    /// Effective inclusive lower bound of the detailed query.
    pub since_ms: u64,
    /// Effective exclusive upper bound of both queries.
    pub until_ms: u64,
    /// Closed user flows seen, excluding policy refusals and kernel traffic.
    pub closed: u64,
    /// Of these, how many ended with an error.
    pub failed: u64,
    /// Earliest observed user flow end, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_ms: Option<u64>,
    /// Latest observed user flow end, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_ms: Option<u64>,
    /// Some records could not be read or were beyond the processing limit.
    pub partial: bool,
    /// Number of clusters before limiting the reply.
    pub burst_count: u64,
    /// Latest clusters first. Temporal proximity alone does not link flows.
    pub bursts: Vec<ReviewBurst>,
    /// Compact session failures retained independently for up to seven days.
    pub history: Vec<SessionFailures>,
    /// Older session summaries were evicted within the retention period.
    pub history_truncated: bool,
}

/// Consecutive errors on an exact session. No host, process or error text.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct SessionFailures {
    /// Exact session number and establishment time.
    pub session: super::FlowSessionKey,
    /// First error end in Unix milliseconds.
    pub first_ms: u64,
    /// Last error end in Unix milliseconds.
    pub last_ms: u64,
    /// Number of flows ending in error.
    pub failed: u64,
}

/// Errors close in time and their controls from the same snapshot.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ReviewBurst {
    /// First error end in Unix milliseconds.
    pub first_ms: u64,
    /// Last error end in Unix milliseconds.
    pub last_ms: u64,
    /// Number of flows ending in error.
    pub failed: u64,
    /// Most frequent known session among failures, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<super::FlowSessionKey>,
    /// Leaf outbound of that session, or of the first failure without one.
    pub outbound: String,
    /// Failures in the cluster on that exact session.
    pub linked: u64,
    /// Failures in the cluster without a recorded session.
    pub unlinked: u64,
    /// Inclusive/exclusive comparison bounds, clipped to the query.
    pub since_ms: u64,
    /// Exclusive end in Unix milliseconds.
    pub until_ms: u64,
    /// Disjoint counts of closed flows in the comparison window.
    pub peers: Vec<ReviewPeer>,
    /// Session observations for the exact session in that window.
    pub signals: Vec<super::SessionObservation>,
    /// Network transitions during the comparison window.
    pub changes: Vec<ReviewChange>,
    /// Earliest observed downstream on a new session of this outlet after the burst.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_download: Option<ReviewDownload>,
    /// Bounded examples from the cluster, ordered by end time.
    pub examples: Vec<ReviewFlow>,
}

/// A comparison uses the actual leaf outbound and the entire session key.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReviewScope {
    /// The selected session.
    Session,
    /// Another known session on the same outbound.
    OtherSession,
    /// The same outbound without a recorded session.
    NoSession,
    /// A different leaf outbound.
    OtherOutbound,
}

/// These counts concern flows ending inside the comparison interval.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ReviewPeer {
    /// Which closed flows these counts describe.
    pub scope: ReviewScope,
    /// Number of flow ends, including administrative closures.
    pub closed: u64,
    /// Number of flows ending in error.
    pub failed: u64,
    /// Number of normal completions.
    pub completed: u64,
    /// First downstream byte also observed in the interval, regardless of outcome.
    pub downloaded: u64,
}

/// Reference into the detailed flow records.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ReviewFlow {
    /// Flow identifier in the original kernel run.
    pub id: u64,
    /// Time admitted in Unix milliseconds.
    pub started_ms: u64,
    /// Time closed in Unix milliseconds.
    pub ended_ms: u64,
    /// Leaf outbound label.
    pub outbound: String,
    /// Exact session number and establishment time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<super::FlowSessionKey>,
    /// Stage at which the flow failed, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<TimingStage>,
    /// Observed application or process name, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// Registrable domain or observed host, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    /// What to call its site, as [`super::SiteKey::name`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_name: Option<String>,
}

/// A measured downstream byte, not an assertion of recovery.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ReviewDownload {
    /// Flow identifier in the original kernel run.
    pub id: u64,
    /// Observation time in Unix milliseconds.
    pub at_ms: u64,
    /// Exact session number and establishment time.
    pub session: super::FlowSessionKey,
}

/// A change observed locally, without copying network names.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ReviewChange {
    /// Observation time in Unix milliseconds.
    pub at_ms: u64,
    /// What prompted the network update.
    pub change: super::NetworkChangeKind,
}
