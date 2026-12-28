//! MASQUE CONNECT-IP over HTTP/2 or HTTP/3 with a private userspace IP stack.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod capsule;
mod link;
mod outbound;
mod settings;

pub use outbound::MasqueFactory;
