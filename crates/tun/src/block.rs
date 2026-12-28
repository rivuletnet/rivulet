//! Refusing the traffic that would go into the TUN interface while nothing
//! serves it (`block_when_down`).
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod none;

#[cfg(any(target_os = "linux", target_os = "macos"))]
use crate::sys::block as system;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
use none as system;

use crate::route_set::RouteSet;
use std::{collections::BTreeSet, net::IpAddr};
pub use system::Block;
pub(crate) use system::own_interface;

/// What a [`Block`] refuses. Loopback, the local network and prefixes with
/// a route of their own stay reachable, but no name server on them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockRules {
    /// The TUN interfaces, through which everything may leave.
    pub tuns: BTreeSet<String>,
    /// Packets with this firewall mark may leave: Rivulet's own.
    pub bypass_mark: u32,
    /// The destinations that may leave through no other interface.
    pub captured: RouteSet,
    /// Name servers that may be asked over their interface: those of
    /// single domains, which are asked for no other names.
    pub resolvers: Vec<(String, IpAddr)>,
}
