//! The AnyTLS outbound, implemented from the protocol's public documents
//! (anytls-go's `docs/protocol.md`): TLS with the Chrome profile, the
//! password authentication, the session layer with its padding schemes,
//! serial reuse of idle sessions, version 2's open acknowledgments and
//! heartbeats, and UDP over sing-box's UDP over TCP version 2.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod frame;
mod outbound;
mod padding;
mod pool;
mod session;
mod settings;

#[cfg(test)]
mod testing;
#[cfg(test)]
mod tests;

pub use outbound::{AnyTlsFactory, AnyTlsOutbound};
pub use padding::{DEFAULT_SCHEME, Scheme};
pub use pool::IdleOptions;
pub use session::{AFTER_FIN, CONTROL_WRITE_TIMEOUT, OPEN_DELAY, SYNACK_TIMEOUT};
pub use settings::{DEFAULT_IDLE, Settings};
