//! Typed wire view of a DNS query.
use super::{DiagnoseDnsCache, DnsOrigin};
use crate::Reason;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::net::IpAddr;

/// How one query was decided and answered.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct DnsExplanation {
    /// Route that determined the answer when DNS follows the destination.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<super::RouteOutcome>,
    /// Configuration generation that served this request.
    pub generation: u64,
    /// Fully qualified query name.
    pub name: String,
    /// Record type mnemonic.
    pub query_type: String,
    /// Consumer of the answer.
    pub origin: DnsOrigin,
    /// Policy applied before DNS rules.
    pub shortcut: Option<String>,
    /// Fixed-answer source.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hosts: Option<DnsHostsSource>,
    /// Rules evaluated in order.
    pub rules: Option<DnsRuleTrace>,
    /// Terminal action.
    pub selection: Option<DnsSelection>,
    /// Selected server and reachable group members.
    pub servers: Vec<DnsServerView>,
    /// How the selected server used the cache.
    pub cache: Option<DiagnoseDnsCache>,
    /// Group exchange, if one ran.
    pub group: Option<DnsGroupReport>,
    /// Returned records or failure.
    pub result: DnsAnswerView,
    /// Time spent on this query.
    pub elapsed_ms: u64,
    /// Effective setting that selected the answer outside rule evaluation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fact_key: Option<String>,
    /// Reason for the selection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
    /// Server that supplied the answer, including a winning group member.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer_server: Option<String>,
}

/// Origin of a fixed answer.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct DnsHostsSource {
    /// dns.hosts or system_hosts.
    pub source: String,
    /// One-based lines in the system hosts file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<usize>,
}

/// Evaluation of DNS rules for this domain.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct DnsRuleTrace {
    /// How overlapping default routes were compared.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inference_note: Option<String>,
    /// Rule evaluations in order.
    pub events: Vec<DnsRuleEvent>,
    /// Terminal DNS decision.
    pub decision: Option<DnsDecision>,
}

/// One evaluated DNS rule.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct DnsRuleEvent {
    /// Trace event kind.
    pub event: String,
    /// Zero-based rule index.
    pub rule: usize,
    /// Configured rule name.
    pub name: Option<String>,
    /// Matched, missed or skipped.
    pub result: String,
    /// Failed predicate or reason for skipping.
    pub reason: Option<String>,
    /// Matching entries in named rule sets.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rule_set_entries: Vec<DnsRuleEntry>,
}

/// A matching rule-set entry.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct DnsRuleEntry {
    /// Rule-set tag.
    #[serde(rename = "name")]
    pub tag: String,
    /// One-based source line.
    pub line: u64,
}

/// Terminal DNS rule selection.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct DnsDecision {
    /// Zero-based user rule index, absent for inferred rules and final.
    pub rule: Option<usize>,
    /// Stable configuration fact for an inferred rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inferred: Option<String>,
    /// Selected configured server or rejection.
    pub action: Option<DnsRuleAction>,
    /// Whether reverse-mapping candidates disagreed.
    pub candidates_disagreed: bool,
    /// Sniff outcome when applicable.
    pub sniff: Option<String>,
}

/// Terminal action of a DNS rule.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DnsRuleAction {
    /// Query this server.
    Server(String),
    /// Reject with this method.
    Reject(String),
}

/// Action selected for this query.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct DnsSelection {
    /// server, reject, detour, or none.
    pub action: String,
    /// Selected server tag.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// Previous hop that receives the unresolved node address.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detour: Option<String>,
    /// Rejection method.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
}

/// Description of a server on the query path.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct DnsServerView {
    /// Routing refusal or direct retry observed for the upstream transport.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_decision: Option<crate::Reason>,
    /// Server tag.
    #[serde(rename = "name")]
    pub tag: String,
    /// Configured DNS server kind.
    pub kind: String,
    /// Upstream address and port.
    pub address: Option<String>,
    /// Configured outbound.
    pub detour: Option<String>,
    /// Cache policy.
    pub cache: DnsCacheSettings,
    /// Client subnet sent upstream.
    pub client_subnet: Option<String>,
    /// Whether the upstream transport is encrypted.
    pub encrypted: bool,
    /// Outbound tag or direct.
    pub egress: String,
    /// Whether the local network can see the plaintext query.
    pub plaintext_direct: bool,
}

/// Effective cache policy of a DNS server.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct DnsCacheSettings {
    /// Store answers.
    pub enabled: bool,
    /// Minimum TTL in seconds.
    pub min_ttl: u32,
    /// Maximum TTL in seconds.
    pub max_ttl: Option<u32>,
    /// Serve expired answers during refresh.
    pub serve_stale: bool,
    /// Maximum time after expiry to serve a stale answer.
    pub max_stale_secs: u64,
}

/// Selection within a DNS server group.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct DnsGroupReport {
    /// Group tag.
    pub group: String,
    /// Member results in order.
    pub members: Vec<DnsGroupMember>,
    /// Fallback exchange.
    pub otherwise: Option<DnsGroupFallback>,
    /// Selection outcome.
    pub outcome: String,
    /// Selected member.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
}

/// Result of querying one member.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct DnsGroupMember {
    /// Member tag.
    pub server: String,
    /// Answer, failure, or cancelled.
    pub result: String,
    /// Response code.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rcode: Option<String>,
    /// Address records returned.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub addresses: Option<Vec<IpAddr>>,
    /// Result of the acceptance condition.
    pub accepted: Option<bool>,
    /// Failure reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Fallback exchange in a group.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct DnsGroupFallback {
    /// Fallback tag.
    pub server: String,
    /// Started concurrently with the members.
    pub speculative: bool,
    /// Used as the result of the group.
    pub used: bool,
    /// Fallback result.
    pub result: DnsMemberResult,
    /// Nested group decision.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<Box<DnsGroupReport>>,
}

/// One fallback response.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct DnsMemberResult {
    /// Answer, failure, or cancelled.
    pub result: String,
    /// Response code.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rcode: Option<String>,
    /// Returned addresses.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub addresses: Option<Vec<IpAddr>>,
    /// Result of the acceptance condition.
    pub accepted: Option<bool>,
    /// Failure reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Records returned to the caller.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct DnsAnswerView {
    /// Response code mnemonic.
    pub rcode: Option<String>,
    /// Addresses in the answer.
    pub addresses: Vec<IpAddr>,
    /// Minimum TTL as served, in seconds.
    pub ttl: Option<u32>,
    /// Failure or rejection.
    pub error: Option<String>,
    /// Machine-readable failure reason and parameters.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Reason>,
    /// Address provenance, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<DnsAnswerKind>,
}

/// Kind of records served.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DnsAnswerKind {
    /// Real address records.
    Real,
    /// Addresses allocated by the FakeIP server.
    FakeIp,
    /// Response had no address records.
    Empty,
}
