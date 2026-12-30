//! Routes that send traffic into the TUN interface (`auto_route`).
use crate::{Iface, Tun, error::Error, route_set::RouteSet, sys};
use ipnet::IpNet;
use std::collections::{BTreeSet, HashSet};

/// Reads the configured routes currently present on this interface.
pub fn present_routes(tun: &Tun, wanted: &[IpNet]) -> std::io::Result<Vec<IpNet>> {
    if crate::interface_index(tun.name()) != Some(tun.index()) {
        return Ok(Vec::new());
    }
    let mut present = Vec::new();
    for v6 in [false, true] {
        if wanted.iter().any(|net| matches!(net, IpNet::V6(_)) == v6) {
            let routes = sys::interface_routes(tun.index(), v6)?;
            present.extend(wanted.iter().copied().filter(|net| routes.contains(net)));
        }
    }
    Ok(present)
}

/// Routes from a [`RouteSet`] installed with the TUN interface as their
/// exit.
///
/// The routes are more specific than the default route rather than
/// replacing it, and they go away by themselves when the interface does
/// (including when the process is killed), so nothing here is journaled.
/// Dropping an `AutoRoute` removes its routes while the interface stays.
///
/// - **macOS**: `RTM_ADD`/`RTM_DELETE` on a `PF_ROUTE` socket, with the
///   interface's link address as the gateway.
/// - **Linux**: rtnetlink routes in the main table with the interface as the
///   output device, marked with Rivulet's routing protocol number (114).
/// - **Windows**: on-link routes of the interface.
///
/// Adding a route fails with [`Error::Conflict`] when the same prefix is
/// already routed through another interface; a route that already goes
/// through this interface counts as installed. Removing a route leaves it
/// alone unless it goes through this interface.
#[derive(Debug)]
pub struct AutoRoute {
    iface: Iface,
    socket: sys::RouteSocket,
    installed: BTreeSet<IpNet>,
}

impl AutoRoute {
    /// Installs `routes` through `tun`. Needs root.
    ///
    /// If one route fails, those installed before it are removed again.
    pub fn install(tun: &Tun, routes: &RouteSet) -> Result<Self, Error> {
        let mut this = Self {
            iface: Iface::of(tun),
            socket: sys::RouteSocket::open().map_err(Error::at("open a routing socket"))?,
            installed: BTreeSet::new(),
        };
        // On failure, dropping `this` removes what was added.
        this.update(routes)?;
        Ok(this)
    }

    /// Changes the installed routes to `routes`, adding the new prefixes
    /// before removing the old ones so traffic never falls back to the
    /// default route in between. Prefixes in both sets are not touched.
    ///
    /// On failure [`AutoRoute::routes`] reports what is installed. Windows
    /// rolls back a failed batch of additions. Other changes stay in place.
    pub fn update(&mut self, routes: &RouteSet) -> Result<(), Error> {
        // After a failed update `installed` need not be a minimal set, so
        // compare prefixes directly rather than through `RouteSet::diff`.
        let wanted: BTreeSet<IpNet> = routes.nets().iter().copied().collect();
        let missing: Vec<IpNet> = wanted.difference(&self.installed).copied().collect();
        self.add_missing(&missing)?;
        let stale: Vec<IpNet> = self.installed.difference(&wanted).copied().collect();
        for net in stale {
            self.socket
                .delete(&self.iface, net)
                .map_err(Error::at("delete a route"))?;
            self.installed.remove(&net);
        }
        Ok(())
    }

    fn add_missing(&mut self, missing: &[IpNet]) -> Result<(), Error> {
        #[cfg(windows)]
        crate::route_batch::add(
            &mut self.socket,
            self.iface.index,
            missing,
            &mut self.installed,
        )?;
        #[cfg(not(windows))]
        for &net in missing {
            self.socket.add(&self.iface, net)?;
            self.installed.insert(net);
        }
        Ok(())
    }

    /// Adds back installed routes that were removed from outside, such as
    /// with `route delete`; [`AutoRoute::update`] only compares with what it
    /// installed itself.
    pub fn reinstate(&mut self) -> Result<(), Error> {
        let mut missing = Vec::new();
        for v6 in [false, true] {
            let ours: Vec<IpNet> = self
                .installed
                .iter()
                .copied()
                .filter(|net| matches!(net, IpNet::V6(_)) == v6)
                .collect();
            if ours.is_empty() {
                continue;
            }
            let present: HashSet<_> = sys::interface_routes(self.iface.index, v6)
                .map_err(Error::at("read the interface's routes"))?
                .into_iter()
                .collect();
            missing.extend(ours.into_iter().filter(|net| !present.contains(net)));
        }
        self.add_missing(&missing)
    }

    /// Takes over routes another process installed through `tun` and
    /// handed over with [`AutoRoute::ticket`], without touching them.
    pub fn adopt(tun: &Tun, ticket: &crate::RoutesTicket) -> Result<Self, Error> {
        if ticket.interface != tun.name() {
            return Err(Error::InvalidConfig(format!(
                "the routes handed over go through {}, not {}",
                ticket.interface,
                tun.name()
            )));
        }
        Ok(Self {
            iface: Iface::of(tun),
            socket: sys::RouteSocket::open().map_err(Error::at("open a routing socket"))?,
            installed: ticket.routes.iter().copied().collect(),
        })
    }

    /// Describes the installed routes for another process to adopt.
    pub fn ticket(&self) -> crate::RoutesTicket {
        crate::RoutesTicket {
            interface: self.iface.name.clone(),
            routes: self.routes(),
        }
    }

    /// Lets go of the routes without removing them, once another process
    /// adopted them.
    pub fn disarm(mut self) {
        self.installed.clear();
    }

    /// The prefixes currently installed, in ascending order.
    pub fn routes(&self) -> Vec<IpNet> {
        self.installed.iter().copied().collect()
    }

    /// Name of the interface the routes go through.
    pub fn interface(&self) -> &str {
        &self.iface.name
    }

    /// Removes every route, reporting the first failure. Dropping does the
    /// same but ignores failures.
    pub fn remove(mut self) -> Result<(), Error> {
        self.update(&RouteSet::empty())
    }
}

impl Drop for AutoRoute {
    fn drop(&mut self) {
        for net in std::mem::take(&mut self.installed) {
            let _ = self.socket.delete(&self.iface, net);
        }
    }
}
