//! VMess AEAD client with shared transport, sing-box mux, command 2 UDP
//! and XUDP. Legacy MD5 authentication is deliberately unsupported.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod handshake;
mod outbound;
mod record;
mod settings;
mod udp;

pub use outbound::VmessFactory;
