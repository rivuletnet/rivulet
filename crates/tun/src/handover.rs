//! Handing the interface and the system changes made for it to another
//! process, for an upgrade without a network change.
//!
//! The process giving them up describes each object with a *ticket*:
//! serializable facts, plus the descriptors that must stay open, which it
//! sends to the new process (over a Unix socket with `SCM_RIGHTS`). The new
//! process adopts them from the tickets without changing anything in the
//! system. Until the new process confirms, the old one keeps everything
//! armed, so a failed upgrade leaves it working unchanged; once it has
//! confirmed, the old one *disarms* each object: dropping it no longer
//! undoes anything.
//!
//! Descriptors keep alive what the kernel would undo when the last one
//! closes: the TUN interface (and the routes through it), Linux's owned
//! nftables table, and the journal's lock. The macOS DNS setting is a
//! configd session key, tied to the old process's session, which cannot be
//! passed on: the new process adds its own key under the other of two
//! service IDs, so both resolvers are in place until the old one goes (see
//! [`SystemDns::adopt`](crate::SystemDns::adopt)).
use serde::{Deserialize, Serialize};

/// What another process needs to adopt a [`Tun`](crate::Tun). The queue
/// descriptors travel alongside, in queue order.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TunTicket {
    pub(crate) name: String,
    pub(crate) index: u32,
    pub(crate) mtu: usize,
    pub(crate) headroom: usize,
    #[serde(default)]
    pub(crate) vnet_hdr: bool,
    #[serde(default)]
    pub(crate) offload: OffloadTicket,
}

impl TunTicket {
    /// The interface's name.
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// The offload negotiated when the device was opened.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct OffloadTicket {
    pub(crate) checksum: bool,
    pub(crate) tcp_gso: bool,
    pub(crate) udp_gso: bool,
    pub(crate) max_packet: usize,
}

/// The routes an [`AutoRoute`](crate::AutoRoute) installed.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RoutesTicket {
    pub(crate) interface: String,
    pub(crate) routes: Vec<ipnet::IpNet>,
}

/// What a [`StrictRoute`](crate::StrictRoute) holds: the journaled rules.
/// On Linux the netlink socket that owns the nftables table travels
/// alongside.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct StrictTicket {
    #[cfg(windows)]
    pub(crate) windows: Option<(bool, bool)>,
    pub(crate) rules: Vec<(crate::journal::EntryId, crate::journal::RuleSpec)>,
    pub(crate) table: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) macos: Option<(crate::journal::EntryId, crate::journal::MacStrictState)>,
}

/// How a [`SystemDns`](crate::SystemDns) holds the setting.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct DnsTicket(pub(crate) DnsHeld);

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "mechanism", rename_all = "snake_case")]
pub(crate) enum DnsHeld {
    /// A macOS session key under service ID number `slot`.
    SessionKey { slot: u8 },
    /// Settings on the interface: systemd-resolved's, or Windows's.
    Resolved { interface: String },
    /// The rewritten `resolv.conf` and its journal entry.
    ResolvConf {
        id: crate::journal::EntryId,
        path: std::path::PathBuf,
        original: crate::journal::FileBackup,
        /// The contents before the rewrite.
        previous: Option<Vec<u8>>,
    },
}

/// The scoped default routes an [`EgressRoutes`](crate::EgressRoutes)
/// added (macOS).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct EgressTicket {
    pub(crate) installed: Vec<crate::egress_routes::Installed>,
}

/// Keeps a disarmed system DNS setting in place until it is dropped: on
/// macOS the old process's session key, which goes away when this is
/// dropped (or the process exits). Holds nothing elsewhere.
#[derive(Debug)]
pub struct DnsHold {
    #[allow(dead_code)] // Held for its drop.
    pub(crate) inner: Option<crate::sys::DnsHold>,
}
