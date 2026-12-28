//! The Shadowsocks outbound: the 2022 methods (SIP022, with the identity
//! header extension for multi-user servers) and the AEAD methods (SIP004),
//! over TCP and UDP.
//!
//! [`tcp`] and [`udp`] are the wire formats without I/O, public (with
//! their `server` halves) so tools and tests can play the server.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod key;
mod outbound;
mod settings;
mod stream;
pub mod tcp;
pub mod udp;

#[cfg(test)]
mod tests;

pub use key::{Keys, Method};
pub use outbound::{ShadowsocksFactory, ShadowsocksOutbound};
pub use settings::{Plugin, Settings, V2RAY_DEFAULT_HOST, V2rayPlugin};
pub use stream::REQUEST_DELAY;
