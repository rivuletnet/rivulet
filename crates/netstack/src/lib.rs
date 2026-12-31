//! Userspace TCP/IP stack in both directions: packets to streams and streams to packets.
//!
//! The stack reads batches of IP packets from a
//! [`PacketQueue`](rivulet_core::packet::PacketQueue) on a dedicated thread
//! and turns new flows into offers for the engine. This crate provides:
//!
//! - [`checksum`]: the Internet checksum with SIMD kernels and incremental
//!   updates;
//! - [`wire`]: zero-copy parsing and in-place building of IPv4, IPv6, TCP,
//!   UDP and ICMP;
//! - [`mem`]: an in-memory packet device pair with impairment injection, for
//!   tests;
//! - [`udp`]: UDP session tracking that produces
//!   [`DatagramOffer`](rivulet_core::offer::DatagramOffer)s;
//! - [`tcp`]: TCP connections, both the ones the application opens through
//!   the device (they become
//!   [`StreamOffer`](rivulet_core::offer::StreamOffer)s) and the ones the
//!   stack opens itself;
//! - [`stack`]: the single-thread event loop driving both, and
//!   [`StackHandle`](stack::StackHandle) for opening connections and binding
//!   UDP ports on it, also as a [`Dialer`](rivulet_core::component::Dialer);
//! - [`channel`]: a packet device whose other end is code, for running the
//!   stack over a tunnel such as WireGuard;
//! - [`handoff`]: the queues between that thread and async tasks.
#![deny(missing_docs)]
// Only the SIMD kernels in `checksum` use `unsafe`; every block has a SAFETY
// comment.
#![allow(unsafe_code)]

#[cfg(feature = "bridge")]
pub mod bridge;
pub mod channel;
pub mod checksum;
mod frag;
pub mod handoff;
pub mod mem;
mod poller;
mod readiness;
pub mod resolve;
mod rng;
pub mod stack;
pub mod tcp;
pub mod udp;
mod udp_bind;
pub mod wire;
