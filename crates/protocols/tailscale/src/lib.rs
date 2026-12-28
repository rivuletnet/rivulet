//! A Tailscale node: Noise, the ts2021 control client, DERP and WireGuard.
//!
//! A [`Node`] registers with a control server (Tailscale's or Headscale),
//! keeps the network map current, and exchanges WireGuard packets with
//! peers over direct UDP paths it finds with STUN and disco, or through DERP
//! relays: IP packets in, IP packets out. The
//! [`endpoint`] puts a node and a userspace TCP/IP stack behind the engine's
//! endpoint interface, with MagicDNS, the destinations it claims and the
//! tailnet's ACL. Every connection to the control server and DERP goes
//! through the injected [`Dialer`](rivulet_core::component::Dialer); the
//! direct UDP sockets come from a
//! [`DirectUdp`](rivulet_core::component::DirectUdp) instead.
pub mod control;
#[cfg(test)]
#[path = "../../../core/tests/support/damage.rs"]
mod damage;
mod derp;
/// The Noise handshakes, shared with WireGuard.
use rivulet_wireguard::noise;
mod dial;
mod disco;
pub mod endpoint;
pub mod exit;
mod filter;
mod folder;
#[cfg(test)]
mod hostile;
pub mod key;
mod magicdns;
mod magicsock;
mod masq;
pub mod netmap;
pub mod node;
#[cfg(test)]
mod official_sample;
mod path;
mod peerapi;
mod ping;
mod portmap;
mod send;
pub mod settings;
pub mod state;
mod stun;
pub mod tailcfg;
mod taildrop;
mod wireguard;

pub use control::ControlUrl;
pub use endpoint::TailscaleFactory;
pub use node::{Login, Node, NodeConfig, Status};
use rivulet_core::error::FlowError;
/// Taildrop's file names: which are valid, and the next one when a name
/// is taken (`a.txt`, `a (1).txt`, `a (2).txt`).
pub use taildrop::{next_name as taildrop_next_name, valid_name as taildrop_valid_name};

/// Why a Tailscale operation failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The settings are invalid.
    #[error("configuration: {0}")]
    Config(String),
    /// The dialer could not connect.
    #[error(transparent)]
    Connect(#[from] FlowError),
    /// A connection failed.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// The control server refused or sent something unexpected.
    #[error("control: {0}")]
    Control(String),
    /// The control server answered a request with an HTTP error.
    #[error("control: {what}: HTTP {status}: {message}")]
    Status {
        /// The request.
        what: String,
        /// The HTTP status.
        status: u16,
        /// The start of the response body.
        message: String,
        /// How long the server asked to wait (`Retry-After`), if it did.
        retry_after: Option<std::time::Duration>,
    },
    /// The HTTP/2 session with the control server failed.
    #[error("control HTTP/2: {0}")]
    Http2(#[from] h2::Error),
    /// A message did not decode.
    #[error("JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// A response of the control server did not decode.
    #[error("control: {what}: cannot read {path}: {source}")]
    Decode {
        /// The request, such as `/machine/map`.
        what: String,
        /// Where in the response decoding failed, such as
        /// `Peers[3].Hostinfo`, or `the response` at the top level.
        path: String,
        /// What was wrong there.
        source: serde_json::Error,
    },
    /// A DERP server refused or sent something unexpected.
    #[error("DERP: {0}")]
    Derp(String),
    /// The state directory could not be read or written.
    #[error("state directory: {0}")]
    State(String),
}
