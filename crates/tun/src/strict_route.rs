//! Keeping traffic from bypassing the TUN interface (`strict_route`).
use crate::{Iface, Tun, error::Error, journal::Journal, route_set::Families, sys};

/// What [`StrictRoute`] blocks.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
#[non_exhaustive]
pub struct StrictRouteConfig {
    /// The families routed into the TUN interface. Every other family is
    /// made unreachable, so it cannot leak around the TUN.
    pub families: Families,
    /// Packets with this firewall mark are exempt from both blocks, so
    /// Rivulet's own marked sockets keep working. `None` exempts nothing.
    pub bypass_mark: Option<u32>,
}

impl StrictRouteConfig {
    /// Blocks the families missing from `families`, exempting nothing.
    pub fn new(families: Families) -> Self {
        Self {
            families,
            bypass_mark: None,
        }
    }
}

/// Blocks traffic that would bypass the TUN interface.
///
/// - Families missing from [`StrictRouteConfig::families`] get an
///   `unreachable` policy routing rule (priority 9000, below the main table's
///   32766 and above the local table's 0, so loopback keeps working). Rules do
///   not undo themselves, so each goes through the change journal first.
/// - DNS (TCP and UDP port 53) leaving through any other interface is
///   rejected by an nftables table `inet rivulet` created with the `owner`
///   flag: the kernel deletes it when the netlink socket that created it
///   closes, so it never outlives the process. Needs Linux 5.12.
///
/// macOS journals split default reject routes for missing families and a
/// pf anchor for TCP and UDP destination port 53. The pf rule skips root
/// sockets, and the reject routes leave interface-scoped routing available.
///
/// Windows filters outgoing connections in a dynamic session of the
/// filtering platform, which ends with the process. The own executable, and
/// what the link needs in a missing family, are exempt.
///
/// Dropping a `StrictRoute` removes both.
#[derive(Debug)]
pub struct StrictRoute {
    inner: sys::Strict,
}

impl StrictRoute {
    /// Installs the blocks for `tun`. Needs root.
    pub fn install(
        tun: &Tun,
        config: &StrictRouteConfig,
        journal: &Journal,
    ) -> Result<Self, Error> {
        check(config)?;
        Ok(Self {
            inner: sys::Strict::install(&Iface::of(tun), config, journal)?,
        })
    }

    /// Changes the blocks to `config` without a moment where traffic is not
    /// blocked: new rules first, the DNS rules replaced in one transaction,
    /// old rules last. Used on reload.
    pub fn update(&mut self, tun: &Tun, config: &StrictRouteConfig) -> Result<(), Error> {
        check(config)?;
        self.inner.update(&Iface::of(tun), config)
    }

    /// Takes over the blocks another process installed for `tun` and
    /// handed over with [`StrictRoute::ticket`]: the journaled rules (in
    /// `journal`, adopted from the same process) and an ownership descriptor
    /// (netlink socket on Linux, machine-wide lock on macOS).
    pub fn adopt(
        tun: &Tun,
        ticket: &crate::StrictTicket,
        table: Option<rivulet_core::fd::OwnedFd>,
        journal: &Journal,
    ) -> Result<Self, Error> {
        Ok(Self {
            inner: sys::Strict::adopt(&Iface::of(tun), ticket, table, journal)?,
        })
    }

    /// Describes the blocks for another process to adopt, with a
    /// duplicate of the ownership descriptor.
    pub fn ticket(
        &self,
    ) -> std::io::Result<(crate::StrictTicket, Option<rivulet_core::fd::OwnedFd>)> {
        self.inner.ticket()
    }

    /// Lets go of the blocks without removing them, once another process
    /// adopted them. The nftables table stays as long as the adopted
    /// socket is open.
    pub fn disarm(self) {
        self.inner.disarm();
    }

    /// Removes the blocks, reporting failures. Dropping does the same but
    /// ignores them.
    pub fn remove(mut self) -> Result<(), Error> {
        self.inner.remove()
    }
}

fn check(config: &StrictRouteConfig) -> Result<(), Error> {
    if !config.families.ipv4 && !config.families.ipv6 {
        return Err(Error::InvalidConfig(
            "strict_route needs at least one family routed into the TUN interface".into(),
        ));
    }
    Ok(())
}
