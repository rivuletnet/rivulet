//! Tsubasa v2. IP packets and optional reliable TCP streams share a
//! session per active outbound. The wire format is specified at
//! <https://github.com/AFK-in-RL/tsubasa/blob/v314.03/PROTOCOL.md>.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod coding;
mod control;
mod crypto;
mod frame;
mod look;
mod mtu;
mod outbound;
mod settings;
mod streams;
mod tcp;
mod tunnel;

pub use outbound::TsubasaFactory;

#[cfg(any(target_vendor = "apple", all(test, unix)))]
mod prepared;
#[cfg(target_vendor = "apple")]
pub use prepared::prepare;
