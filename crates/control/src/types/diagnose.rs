//! Destination diagnostics for the running daemon.
use super::{
    CaptureActual, CaptureSettings, CaptureStatus, DnsOrigin, InsightSiteOutbound, LatencySegments,
};
use crate::RejectMethod;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::net::IpAddr;

/// A destination to diagnose through the active configuration.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DiagnoseRequest {
    /// Domain or IP literal, optionally with a port (default 443).
    pub target: String,
    /// Transport to look up in the route policy.
    #[serde(default)]
    /// Transport supplied to the policy.
    pub network: DiagnoseNetwork,
    /// Inbound tag to supply to DNS and routing rules.
    #[serde(default)]
    /// Simulated inbound, when supplied.
    pub inbound: Option<String>,
}

/// Transport to diagnose.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiagnoseNetwork {
    /// Open a byte stream through the selected outbound.
    #[default]
    Tcp,
    /// Inspect datagram support.
    Udp,
}

/// Results in execution order, pinned to one configuration generation.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Diagnosis {
    /// Configuration generation.
    pub generation: u64,
    /// Normalized destination with its port.
    pub target: String,
    /// Transport supplied to the policy.
    pub network: DiagnoseNetwork,
    /// Simulated inbound, when supplied.
    pub inbound: Option<String>,
    /// Desired and observed device capture.
    pub capture: DiagnoseStep<CaptureStatus>,
    /// Route-origin DNS lookup.
    pub dns: DiagnoseStep<DiagnoseDns>,
    /// Route preview and selected outbound.
    pub route: DiagnoseStep<DiagnoseRoute>,
    /// Connectivity or capability of that outbound.
    pub probe: DiagnoseStep<DiagnoseProbe>,
    /// Related events, oldest first.
    pub events: DiagnoseStep<Vec<DiagnoseEvent>>,
}

/// A timed step, including partial results when available.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct DiagnoseStep<T> {
    /// Time spent in the step, in milliseconds.
    pub elapsed_ms: u64,
    /// Time spent in the step, in microseconds, when reported by the daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elapsed_us: Option<u64>,
    /// Why the step did not run, when skipped.
    pub skipped: Option<String>,
    /// Stable details accompanying the skip reason.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub skip_details: Option<rivulet_core::reason::Reason>,
    /// Conditions under which the result was obtained.
    pub assumptions: Vec<String>,
    /// The same notes, in order, with stable reasons and substitution values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assumption_details: Option<Vec<DiagnoseAssumption>>,
    /// What the step found, including any partial result.
    pub result: Option<T>,
    /// Why the step failed, when applicable.
    pub failure: Option<DiagnoseFailure>,
}

/// A condition under which a diagnostic result was obtained.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct DiagnoseAssumption {
    /// Human-readable note.
    pub message: String,
    /// Stable reason and substitution values.
    #[serde(flatten)]
    pub details: rivulet_core::reason::Reason,
}

/// Failure category and human-readable cause.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct DiagnoseFailure {
    /// Machine-readable category.
    pub class: DiagnoseFailureClass,
    /// Human-readable description.
    pub message: String,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
}

/// Stable category of a failed step.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiagnoseFailureClass {
    /// The device capture state could not be determined.
    CaptureUnknown,
    /// Observed capture differs from the desired switches.
    CaptureMismatch,
    /// Resolution failed.
    Dns,
    /// Resolution produced no usable addresses.
    NoAddresses,
    /// The address lookup deadline elapsed.
    Timeout,
    /// DNS or route policy refused the target.
    Rejected,
    /// No route was selected.
    NoRoute,
    /// The route did not resolve to a usable outbound.
    OutboundUnavailable,
    /// The outbound does not carry the requested transport.
    Unsupported,
    /// Could not open a connection to the proxy node.
    ConnectNode,
    /// Proxy negotiation or target TLS failed.
    Handshake,
    /// The destination connection failed.
    ConnectTarget,
}

/// Route-origin address lookup, in configured address-family order.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct DiagnoseDns {
    /// The lookup origin, route.
    pub origin: DnsOrigin,
    /// Usable addresses in lookup order.
    pub addresses: Vec<IpAddr>,
    /// Per-family outcomes in strategy order.
    pub queries: Vec<DiagnoseDnsQuery>,
}

/// Explanation for one of A or AAAA.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct DiagnoseDnsQuery {
    /// DNS record type mnemonic.
    pub query_type: String,
    /// Fixed-answer source, in the same format as dns.query.
    pub hosts: Option<Value>,
    /// Rule evaluation trace, in the same format as dns.query.
    pub rules: Option<Value>,
    /// Tag selected by the DNS policy.
    pub server: Option<String>,
    /// Upstream that returned the answer when a group chose it. Cached
    /// answers may only identify the selected group.
    pub answer_server: Option<String>,
    /// All DNS server tags involved in the explanation, including group members.
    pub servers: Vec<String>,
    /// How the answer was obtained from the cache.
    pub cache: Option<DiagnoseDnsCache>,
    /// DNS response code mnemonic, if a reply arrived.
    pub rcode: Option<String>,
    /// Usable addresses in lookup order.
    pub addresses: Vec<IpAddr>,
    /// Why the step failed, when applicable.
    pub failure: Option<DiagnoseFailure>,
}

/// Cache status of one DNS answer.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiagnoseDnsCache {
    /// Served from a fresh cache entry.
    Hit,
    /// Queried the upstream server.
    Miss,
    /// Served from an expired cache entry.
    Stale,
    /// Joined an in-flight upstream query.
    Merged,
}

/// Route policy result, with the trace used by route.explain.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct DiagnoseRoute {
    /// Matched rule index (zero-based), or null for the fallback.
    pub rule: Option<usize>,
    /// Configured name of the matched rule.
    pub rule_name: Option<String>,
    /// Tag of the selected dialing member.
    pub outbound: Option<String>,
    /// From the route action through the selected group members to the dialer.
    pub chain: Vec<String>,
    /// Response selected by a reject action.
    pub reject: Option<RejectMethod>,
    /// Rule evaluation, including matched rule-set entries when available.
    pub trace: Value,
}

/// The actual stream opened by the probe, or the datagram capability check.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct DiagnoseProbe {
    /// Whether the outbound opened a byte stream.
    pub tcp_connected: bool,
    /// Whether target TLS completed and passed verification.
    pub tls_handshake: bool,
    /// Whether the selected dialer can carry datagrams, when tested.
    pub udp_supported: Option<bool>,
    /// Completed connection stages, in the latency test format.
    pub segments: Option<LatencySegments>,
    /// What the probe took, as `insight.site` tells of the way through an
    /// outbound: `response` is the time to the target's first answer, or to
    /// a connection where nothing is asked of it, the lookup of the `dns`
    /// step included. Only for a TCP probe that got through.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub way: Option<InsightSiteOutbound>,
}

/// Related runtime activity kept by this daemon.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct DiagnoseEvent {
    /// Unix time in milliseconds.
    pub at_ms: u64,
    /// Configuration generation.
    pub generation: u64,
    /// What occurred.
    pub kind: DiagnoseEventKind,
    /// Associated component tags.
    #[serde(rename = "names")]
    pub tags: Vec<String>,
    /// Associated DNS name, if applicable.
    #[serde(rename = "domain")]
    pub name: Option<String>,
    /// Human-readable description.
    pub message: String,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
    /// Structured switches and mismatch for a capture change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture: Option<DiagnoseCaptureChange>,
}

/// Desired and observed capture when a retained capture change occurred.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct DiagnoseCaptureChange {
    /// Requested capture.
    pub desired: CaptureSettings,
    /// Observed capture.
    pub actual: CaptureActual,
    /// Why the desired capture could not be confirmed, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mismatch: Option<rivulet_core::reason::Reason>,
}

/// The kinds of retained activity relevant to a diagnosis.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiagnoseEventKind {
    /// A component reported an error.
    ComponentError,
    /// A component was rebuilt.
    ComponentRebuilt,
    /// A manual selector changed members.
    SelectorChanged,
    /// An automatic group changed members.
    GroupSwitched,
    /// An outbound latency test completed.
    LatencyTested,
    /// A route-origin DNS lookup failed.
    DnsFailed,
    /// The network changed or the system resumed.
    NetworkChanged,
    /// Desired or observed device capture changed.
    #[schemars(extend("x-swift-static-value" = true))]
    CaptureChanged,
}
