//! Immutable routing and DNS policies with on-demand facts and optional explanation traces.
#![deny(missing_docs)]
#![forbid(unsafe_code)]

mod compile;
mod eval;
mod index;
mod json;
mod lan;
mod mihomo;
mod mrs;
mod pattern;
mod psl;
mod set;
mod shadow;
mod tailnet;
mod trie;
pub use tailnet::{InferenceFact, TailnetRule, tailnet_key};
mod srs;
pub use compile::{Diagnostic, Level, Table, WeakTable};
pub use eval::{
    Answer, Candidate, CandidateCheck, CandidateOutcomes, ClaimLookup, CurrentNetwork, Decision,
    DomainFact, DomainSource, Evaluation, Facts, LAN_DIRECT, LAN_RESOLVER, Need, ProcessIdentity,
    ProcessObservation, ProtocolSniff, Resolution, RuleSetEntry, RuleSettlement, Settlement,
    SniffOutcome, Step, Trace, TraceEvent, UnknownReason,
};
pub use psl::{listed_tld, public_suffix, registrable_domain, site_domain};
pub use set::{EntryHit, ImportReport, LIMIT as MAX_RULE_SET_BYTES, RuleSet, RuleSetItems};
pub use shadow::{Shadowed, shadowed};

/// Invalid rule-set input or policy construction error, including its location.
#[derive(Debug)]
pub struct Error {
    message: String,
    too_large: bool,
}
impl Error {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            too_large: false,
        }
    }
    fn too_large(message: String) -> Self {
        Self {
            message,
            too_large: true,
        }
    }
    fn at(self, path: impl std::fmt::Display) -> Self {
        Self {
            message: format!("{path}: {}", self.message),
            ..self
        }
    }
    /// Whether the input may be fine but takes more memory than it may.
    pub fn is_too_large(&self) -> bool {
        self.too_large
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Error {}
/// Result of parsing, compiling or supplying a missing fact.
pub type Result<T> = std::result::Result<T, Error>;
