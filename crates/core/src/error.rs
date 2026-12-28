//! Stable flow failure categories with diagnostic causes.
use std::{error::Error, fmt};
/// Machine-readable failure category. Existing categories retain their meaning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[non_exhaustive]
#[serde(rename_all = "snake_case")]
pub enum FlowErrorKind {
    /// Peer refused the connection.
    Refused,
    /// An operation exceeded its deadline.
    Timeout,
    /// Name resolution failed.
    Dns,
    /// Policy rejected the flow and the client gets an explicit refusal.
    Rejected,
    /// Policy dropped the flow: the client gets no answer at all. An inbound
    /// rejecting an offer with this kind sends nothing and keeps the
    /// connection until its handshake deadline, as if the destination did
    /// not respond; a datagram is discarded.
    Dropped,
    /// The peer's certificate failed chain, validity or name verification.
    Certificate,
    /// A proxy server refused this component's credentials (a username and
    /// password, a key). Unlike [`FlowErrorKind::Rejected`], which is
    /// policy, it is the component's own error: its configuration is wrong.
    /// An inbound passes it on as the refusal nearest in meaning that does
    /// not ask its own client for credentials (SOCKS5 "connection not
    /// allowed", HTTP 502).
    Auth,
    /// Peer or local protocol state was invalid.
    Protocol,
    /// Component cannot provide the requested operation.
    Unsupported,
    /// A cancellation token ended the operation.
    Cancelled,
    /// Underlying transport or device error.
    Io,
}
/// Classified failure preserving its source chain.
#[derive(Debug)]
pub struct FlowError {
    /// Stable category for metrics and events.
    pub kind: FlowErrorKind,
    cause: Box<dyn Error + Send + Sync>,
    reason: Option<Box<crate::reason::Reason>>,
    destination_reply: bool,
    policy_decision: bool,
}
impl FlowError {
    /// Classifies a diagnostic message or underlying error.
    pub fn new(kind: FlowErrorKind, cause: impl Into<Box<dyn Error + Send + Sync>>) -> Self {
        Self {
            kind,
            cause: cause.into(),
            reason: None,
            destination_reply: false,
            policy_decision: false,
        }
    }
    /// Attaches the localized diagnostic for a failure.
    pub fn with_reason(mut self, reason: crate::reason::Reason) -> Self {
        self.reason = Some(Box::new(reason));
        self
    }
    /// Machine-readable detail, when supplied by the failing component.
    pub fn reason(&self) -> Option<&crate::reason::Reason> {
        self.reason.as_deref()
    }
    /// Whether the DNS server blocks the name, as one that filters
    /// advertisements does: nothing failed, and nothing is to be made of it.
    pub fn blocked_by_dns(&self) -> bool {
        self.reason()
            .is_some_and(|r| r.code == crate::reason::ReasonCode::DnsBlocked)
    }
    /// Whether the name got its answer, though no address: the DNS server or
    /// a DNS rule blocks it, or there is no such name.
    pub fn no_such_place(&self) -> bool {
        self.kind == FlowErrorKind::Rejected
            || self.blocked_by_dns()
            || self.reason().is_some_and(|r| {
                r.code == crate::reason::ReasonCode::DnsResponseError
                    && r.params.get("rcode").is_some_and(|c| c == "nxdomain")
            })
    }
    /// Whether local routing policy ended this request.
    pub fn policy_denied(&self) -> bool {
        self.policy_decision
    }
    /// Marks a refusal produced by the local routing policy.
    pub fn with_policy_decision(mut self) -> Self {
        self.policy_decision = true;
        self
    }
    /// Marks a direct connect failure or a proxy reply about the requested destination.
    pub fn with_destination_reply(mut self) -> Self {
        self.destination_reply = true;
        self
    }

    /// A lower proxy's destination was this proxy's server.
    pub fn on_proxy_path(mut self) -> Self {
        self.destination_reply = false;
        self
    }

    /// Whether the failure is attributable to the requested destination.
    pub fn is_destination_reply(&self) -> bool {
        self.destination_reply
    }
}
impl fmt::Display for FlowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.cause)
    }
}
impl Error for FlowError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&*self.cause)
    }
}
