//! Hysteria2 outbound with QUIC streams and native datagrams.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod auth;
mod brutal;
mod outbound;
mod settings;
mod socket;
mod udp;
mod wire;

pub use outbound::Hysteria2Factory;
