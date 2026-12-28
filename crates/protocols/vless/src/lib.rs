//! VLESS outbound with TCP, length-prefixed UDP or XUDP, and optional
//! VLESS Encryption, TLS, shared carriers and sing-box multiplexing.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod encryption;
mod outbound;
mod settings;
mod udp;
mod vision;
mod wire;

pub use outbound::VlessFactory;
