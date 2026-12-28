//! The Naive outbound over HTTP/2, matching the official naive client on the
//! wire: a self-written HTTP/2 client (frames, settings, priorities, flow
//! control and HPACK as Chromium produces them), the browser-like preamble,
//! CONNECT with padding negotiation and Fast Open, and variant-1 padding.
//!
//! The HTTP/2 behaviour follows `specs/naive-h2.md`. Optional HTTP/3
//! CONNECT uses the same authentication and padding with the shared QUIC stack.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod h2;
mod h3;
mod outbound;
mod padding;
mod rand;
mod session;
mod settings;
mod tunnel;

#[cfg(test)]
mod testing;
#[cfg(test)]
mod tests;

pub use outbound::{
    CLEANUP_PERIOD, NaiveFactory, NaiveOutbound, ROTATED_TUNNEL_IDLE, TUNNEL_IDLE, TUNNEL_ROTATION,
};
pub use padding::PaddingType;
pub use settings::{Server, Settings};
