//! Pointing the system resolver at Rivulet's DNS server in the TUN subnet.
use crate::{Iface, Tun, error::Error, journal::Journal, sys};
use std::net::IpAddr;

/// Reads the current macOS default DNS servers, skipping `own`. If the
/// effective resolver only lists those addresses, consults the primary
/// network services' DNS settings instead.
#[cfg(target_os = "macos")]
pub fn system_dns_servers(own: &[IpAddr]) -> Result<Vec<std::net::SocketAddr>, Error> {
    sys::system_dns_servers(own)
}

/// Holds a macOS subscription that increments a DNS configuration version.
#[cfg(target_os = "macos")]
#[derive(Debug)]
pub struct DnsNotifications {
    _inner: sys::StoreNotifications,
}

#[cfg(target_os = "macos")]
impl DnsNotifications {
    /// Subscribes the version counter to configd's global and per-service DNS changes.
    pub fn subscribe(version: std::sync::Arc<std::sync::atomic::AtomicU64>) -> Result<Self, Error> {
        Ok(Self {
            _inner: sys::StoreNotifications::subscribe(version)?,
        })
    }
}

/// How the system DNS setting was made, which decides how it is undone.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[non_exhaustive]
pub enum DnsMechanism {
    /// macOS: a temporary (session) key
    /// `State:/Network/Service/<Rivulet's UUID>/DNS` in the SCDynamicStore,
    /// with an empty supplemental match domain so it is the default
    /// resolver. configd removes it when the process exits, however it
    /// exits.
    DynamicStoreSessionKey,
    /// Windows: the DNS servers of the TUN interface, and filters that keep
    /// the DNS client from asking those of other interfaces. Both go away
    /// with the process.
    Interface,
    /// Linux: systemd-resolved's per-link settings on the TUN interface
    /// (servers, the `~.` routing domain, default route). resolved drops them
    /// when the interface goes away.
    Resolved,
    /// Linux without systemd-resolved managing `/etc/resolv.conf`: the file
    /// is rewritten, and the original is kept in the change journal. Only
    /// this mechanism outlives a crash; the journal cleanup restores it.
    ResolvConf,
}

/// The system resolver pointed at DNS servers in the TUN subnet.
///
/// Dropping it restores the previous setting. The system DNS cache is
/// flushed after setting and after restoring (macOS: `dscacheutil
/// -flushcache` and `SIGHUP` to mDNSResponder; Linux with systemd-resolved:
/// `resolvectl flush-caches`).
#[derive(Debug)]
pub struct SystemDns {
    inner: sys::Dns,
}

impl SystemDns {
    /// Points the system resolver at `servers` through `tun`. Needs root.
    ///
    /// On Linux, systemd-resolved is used when `/etc/resolv.conf` is managed
    /// by it and the process is in the initial network namespace (where
    /// resolved runs); otherwise `/etc/resolv.conf` is rewritten through
    /// `journal`. macOS does not use the journal.
    pub fn set(tun: &Tun, servers: &[IpAddr], journal: &Journal) -> Result<Self, Error> {
        check(servers)?;
        Ok(Self {
            inner: sys::Dns::set(&Iface::of(tun), servers, journal)?,
        })
    }

    /// Verifies the published resolver scopes and restores a missing owned session key.
    #[cfg(target_os = "macos")]
    pub fn after_wake(
        &mut self,
        servers: &[IpAddr],
    ) -> Result<rivulet_core::reason::Reason, Error> {
        self.inner.after_wake(servers)
    }

    /// Replaces the servers in place, without a moment where the previous
    /// system setting is back.
    pub fn update(&mut self, servers: &[IpAddr]) -> Result<(), Error> {
        check(servers)?;
        self.inner.update(servers)
    }

    /// Takes over the setting another process made through `tun` and
    /// handed over with [`SystemDns::ticket`], pointing at `servers`.
    ///
    /// On Linux nothing changes in the system: resolved's settings belong
    /// to the interface, and the rewritten `resolv.conf` to the journal
    /// (adopted from the same process). On macOS the old process's session
    /// key cannot be passed on: this adds a key of its own under the other
    /// of Rivulet's two service IDs, so configd lists both resolvers, with
    /// the same servers, until the old process lets go of its key (dropping
    /// its [`DnsHold`](crate::DnsHold), or exiting).
    pub fn adopt(
        tun: &Tun,
        servers: &[IpAddr],
        journal: &Journal,
        ticket: &crate::DnsTicket,
    ) -> Result<Self, Error> {
        check(servers)?;
        Ok(Self {
            inner: sys::Dns::adopt(&Iface::of(tun), servers, journal, &ticket.0)?,
        })
    }

    /// Describes the setting for another process to adopt.
    pub fn ticket(&self) -> crate::DnsTicket {
        crate::DnsTicket(self.inner.ticket())
    }

    /// Lets go of the setting without restoring the previous one, once
    /// another process adopted it. What keeps it in place, if anything
    /// (macOS: the session key), stays until the returned hold is dropped.
    pub fn disarm(self) -> crate::DnsHold {
        crate::DnsHold {
            inner: self.inner.disarm(),
        }
    }

    /// Which mechanism holds the setting.
    pub fn mechanism(&self) -> DnsMechanism {
        self.inner.mechanism()
    }

    /// Restores the previous setting, reporting failures. Dropping does the
    /// same but ignores them.
    pub fn revert(mut self) -> Result<(), Error> {
        self.inner.revert()
    }
}

fn check(servers: &[IpAddr]) -> Result<(), Error> {
    if servers.is_empty() {
        return Err(Error::InvalidConfig(
            "system DNS needs at least one server".into(),
        ));
    }
    if let Some(bad) = servers
        .iter()
        .find(|a| a.is_unspecified() || a.is_multicast())
    {
        return Err(Error::InvalidConfig(format!(
            "{bad} cannot be a DNS server address"
        )));
    }
    Ok(())
}
