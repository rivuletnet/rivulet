//! Manual latency tests through outbounds (`outbounds.test`).
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Test outbounds now.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LatencyTest {
    /// Outbound and endpoint tags to test, in order. A selector stands for
    /// its members, recursively (nested selectors are expanded too), and
    /// each outbound is tested once even when several entries lead to it.
    /// Empty: the members of every selector.
    #[serde(default)]
    pub outbounds: Vec<String>,
    /// URL to request instead of the configured `latency_test.url`; `http`
    /// or `https`. The results of another URL are only answered: they do
    /// not become the outbounds' last results, are not announced and leave
    /// the groups alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Deadline of each test in milliseconds instead of the configured
    /// `latency_test.timeout`; 1 to 60000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

/// The outcome of testing one outbound: `cold_ms` when it succeeded,
/// `error` when it failed. Also the payload of `latency_tested` events and
/// the last results `state.get` reports.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LatencyResult {
    /// Outbound or endpoint tag.
    pub outbound: String,
    /// URL requested.
    pub url: String,
    /// When the test ended, in Unix milliseconds.
    pub tested_at_ms: u64,
    /// Milliseconds from the start of a new connection through the
    /// outbound (resolving the node's name included) to the response head
    /// of the first request: every handshake a new connection pays. The
    /// outbound reuses what it keeps (a Naive session, a pooled Snell
    /// connection). Present exactly when the test succeeded.
    #[serde(default, alias = "latency_ms", skip_serializing_if = "Option::is_none")]
    pub cold_ms: Option<u64>,
    /// The same measurement as `cold_ms`, in microseconds. May be absent
    /// in results recorded before microsecond timing was added.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cold_us: Option<u64>,
    /// Milliseconds of a second request on the same connection, sent right
    /// after the first response: one round trip through the node to the
    /// test address, the same for every protocol (mihomo's
    /// `unified-delay`). The figure to show by default. Absent when the
    /// test failed or the second request did not succeed in time (the
    /// test still succeeds with `cold_ms`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unified_ms: Option<u64>,
    /// The same measurement as `unified_ms`, in microseconds. May be absent
    /// in results recorded before microsecond timing was added.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unified_us: Option<u64>,
    /// Where the first request's time went, stage by stage. Present when
    /// the test got as far as connecting; a failed test has the stages
    /// that completed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub segments: Option<LatencySegments>,
    /// HTTP status of the response, when one arrived. A test succeeds with
    /// a 2xx or 3xx status (redirects are not followed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// Why the test failed. Present exactly when it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<LatencyError>,
}

/// The stages of a test's first request, in milliseconds, in order; each
/// is present once that stage completed. Together they make `cold_ms`
/// (each is rounded down on its own).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LatencySegments {
    /// Resolving the name this side looks up before connecting: the
    /// outbound's server name, or the test address's host for `direct`.
    /// 0 for an IP address or a cached answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolve_ms: Option<u64>,
    /// The same measurement as `resolve_ms`, in microseconds. May be absent
    /// in results recorded before microsecond timing was added.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolve_us: Option<u64>,
    /// Until the outbound handed over a connection to the test address.
    /// What that covers depends on the protocol: TCP to the node for Snell
    /// and `direct`; for Naive on a new session also TLS, HTTP/2 and, while
    /// the node's padding is unknown, the wait for the tunnel's answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connect_ms: Option<u64>,
    /// The same measurement as `connect_ms`, in microseconds. May be absent
    /// in results recorded before microsecond timing was added.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connect_us: Option<u64>,
    /// TLS with the test address; 0 for an `http` URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handshake_ms: Option<u64>,
    /// The same measurement as `handshake_ms`, in microseconds. May be absent
    /// in results recorded before microsecond timing was added.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handshake_us: Option<u64>,
    /// From sending the request to its response head.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_ms: Option<u64>,
    /// The same measurement as `request_ms`, in microseconds. May be absent
    /// in results recorded before microsecond timing was added.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_us: Option<u64>,
}

/// Why a latency test failed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LatencyError {
    /// The stage that failed.
    pub kind: LatencyErrorKind,
    /// Short description, such as `refused` or `HTTP 503`. It never
    /// contains credentials: outbound errors are given by category only.
    pub message: String,
    /// Stable reason and substitution values, when reported.
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub details: Option<rivulet_core::reason::Reason>,
}

/// The stage at which a latency test failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum LatencyErrorKind {
    /// No response head within the deadline.
    Timeout,
    /// The outbound could not open a connection to the test address: the
    /// node, or the address behind it, is unreachable or refused.
    /// Outbounds that only learn the tunnel's fate after sending (Naive
    /// opens its tunnel optimistically) may report that as `tls` or `http`
    /// instead.
    Connect,
    /// The TLS handshake with the test address failed, including
    /// certificate verification.
    Tls,
    /// The HTTP exchange failed: the connection closed or the response was
    /// not HTTP.
    Http,
    /// The response status was not 2xx or 3xx.
    Status,
    /// The outbound refuses every connection (`block`); nothing was sent.
    Blocked,
}
