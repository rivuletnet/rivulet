//! TUIC v5 outbound over the shared QUIC transport.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod outbound;
mod settings;
mod udp;
mod wire;

pub use outbound::TuicFactory;
