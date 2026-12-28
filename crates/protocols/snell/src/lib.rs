//! The Snell outbound: v4/v5 and v6 (`default`, `unshaped`, `unsafe-raw`),
//! TCP tunnels, UDP over TCP and serial connection reuse.
//!
//! This is a clean-room implementation written only from
//! `specs/snell.md` and black-box observation of the official server.
//! [`profile`], [`record`] and [`request`] are the wire format without I/O,
//! public so tools can check traffic against the official server record by
//! record.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod conn;
mod outbound;
mod pool;
pub mod profile;
pub mod record;
pub mod request;
mod settings;
mod tunnel;
mod udp;

#[cfg(test)]
mod tests;

pub use outbound::{SnellFactory, SnellOutbound, UDP_ANSWER_TIMEOUT};
pub use pool::{IDLE_TIMEOUT, MAX_IDLE};
pub use settings::{Mode, Server, Settings, Version};
pub use tunnel::{DRAIN_LIMIT, DRAIN_TIMEOUT, REQUEST_DELAY};
