//! WireGuard shared by the protocols built on it (the Tailscale endpoint
//! and the WireGuard endpoint):
//!
//! - [`noise`]: the Noise handshakes (IKpsk2, Tailscale's hybrid
//!   post-quantum IKhfs+psk2, and IK, which Tailscale's control protocol
//!   uses too).
//! - [`Device`]: WireGuard without I/O: IP packets in, datagrams out and
//!   back, with sessions, cookies and the timers.
//! - [`bridge`]: the bridge between a userspace network stack and the task
//!   that runs the device, with software segmentation offload between
//!   them ([`offload`]) and ping answers ([`echo`]); and what a stack
//!   endpoint does with the flows peers open ([`inbound`], [`local`]).
//!
//! The protocols carry the datagrams (UDP, DERP) themselves.
#![deny(missing_docs)]

pub mod bridge;
mod device;
pub mod echo;
pub mod inbound;
pub mod key;
pub mod local;
pub mod noise;
mod offload;

pub use device::{
    Device, Output, PeerConfig, PeerStats, SESSION_LIFETIME, SendError, is_hybrid_retry,
    is_initiation,
};
pub use key::{PeerKey, PrivateKey, PublicKey};
