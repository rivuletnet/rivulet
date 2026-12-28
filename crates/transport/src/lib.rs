//! System socket dialing, egress policy, TLS layering, carriers to proxy
//! servers (dial, TLS and transport assembled from shared settings), the
//! WebSocket and HTTPUpgrade transports, lazy
//! transport handshakes, multiplexed session reuse, sing-box's multiplexing
//! (smux, yamux, h2mux), UDP carried on streams (sing-box's UDP over TCP,
//! Xray's XUDP on Mux.Cool frames), listening sockets shared across inbound
//! reloads, the handshake plumbing of TCP inbounds and (on Linux) relaying
//! between kernel sockets with `splice`, and UDP sockets that move several
//! datagrams per system call.
#![deny(missing_docs)]
#![cfg_attr(target_vendor = "apple", allow(unsafe_code))]

pub mod batch_udp;
pub mod carrier;
mod dial;
mod egress;
pub mod exchange;
mod forgotten;
pub mod framer;
pub mod handshake;
mod http1;
mod http2;
pub mod http3;
pub mod httpupgrade;
pub mod icmp;
mod ifaddrs;
pub mod lazy;
pub mod listener;
pub mod mtu;
pub mod mux;
pub mod muxcool;
pub mod obfs;
mod own;
pub mod pool;
pub mod quic;
mod raw;
pub mod settings;
#[cfg(target_os = "linux")]
pub mod splice;
mod tcp;
pub mod tcp_info;
pub mod tls;
pub mod tunnel;
mod udp;
pub mod uot;
pub mod ws;

pub use dial::{DialOptions, RESOLUTION_DELAY, SystemDialer, connect_resolved};
pub use egress::{
    ClampHook, EgressPolicy, NetworkWatch, ProtectSocket, ReachHook, RuntimeEgress, RuntimeState,
    SocketFailure, SocketWarning,
};
pub use listener::{Listener, bind_udp};
pub use own::{OwnPort, OwnProtocol, is_own};

use rivulet_core::error::{FlowError, FlowErrorKind};
use std::io;

fn io_error(error: io::Error) -> FlowError {
    let kind = match error.kind() {
        io::ErrorKind::ConnectionRefused => FlowErrorKind::Refused,
        io::ErrorKind::TimedOut => FlowErrorKind::Timeout,
        _ => FlowErrorKind::Io,
    };
    FlowError::new(kind, error)
}

fn cancelled() -> FlowError {
    FlowError::new(FlowErrorKind::Cancelled, "component closed")
}

/// The addresses of the machine's interfaces.
pub fn local_addresses() -> Vec<std::net::IpAddr> {
    ifaddrs::interface_addresses()
        .map(|addresses| addresses.iter().map(|e| e.ip.to_canonical()).collect())
        .unwrap_or_default()
}

/// The IP addresses of the machine's interfaces, and whether each is one of
/// a tunnel or of a network within the machine, as for containers.
pub fn interface_addresses() -> Vec<(std::net::IpAddr, bool)> {
    ifaddrs::interface_addresses()
        .unwrap_or_default()
        .into_iter()
        .map(|entry| {
            let inner = entry.tunnel || ifaddrs::within(&entry.interface);
            (entry.ip.to_canonical(), inner)
        })
        .collect()
}

/// The interface that has this address.
pub fn interface_of(ip: std::net::IpAddr) -> Option<String> {
    let ip = ip.to_canonical();
    ifaddrs::interface_addresses()
        .ok()?
        .into_iter()
        .find(|entry| entry.up && entry.ip.to_canonical() == ip)
        .map(|entry| entry.interface)
}

/// Whether the IP address belongs to one of the machine's interfaces.
pub fn is_local_address(ip: std::net::IpAddr) -> bool {
    let ip = ip.to_canonical();
    ifaddrs::interface_addresses()
        .is_ok_and(|addresses| addresses.iter().any(|entry| entry.ip.to_canonical() == ip))
}
