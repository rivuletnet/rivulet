//! The other systems only have the servers in effect: those beside Rivulet's
//! resolver, or else the ones before it.
use std::{
    io,
    net::{IpAddr, SocketAddr},
};

/// Nothing tells more about the network's DNS servers than what is in effect.
#[derive(Default)]
pub(super) struct LiveDns;

impl LiveDns {
    /// The version of what is in effect counts.
    pub fn version(&self) -> Option<u64> {
        None
    }

    pub fn replaced(&self) {}

    pub fn network_changed(&self) {}

    /// The servers in effect without Rivulet's `_own`, which `others` reads,
    /// or those `before` its change.
    pub fn nameservers(
        &self,
        _own: &[IpAddr],
        before: &[SocketAddr],
        others: impl FnOnce() -> io::Result<Vec<SocketAddr>>,
    ) -> Vec<SocketAddr> {
        let kept = others().unwrap_or_default();
        if kept.is_empty() {
            before.to_vec()
        } else {
            kept
        }
    }
}
