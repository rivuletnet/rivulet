//! Trojan client over the shared TLS carrier and optional sing-box mux.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod outbound;
mod settings;
mod udp;
mod wire;

pub use outbound::TrojanFactory;
