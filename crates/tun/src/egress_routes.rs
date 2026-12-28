//! Interface-scoped default routes for Rivulet's own sockets on macOS.
//!
//! Rivulet's sockets avoid the TUN interface by binding the real default
//! interface (`IP_BOUND_IF`). macOS then looks routes up scoped to that
//! interface: an unscoped route through another interface, such as the
//! TUN's `0.0.0.0/1`, does not count, and the primary interface often has no
//! scoped default route of its own (configd adds one only for secondary
//! services). Without one, every bound socket fails with "network is
//! unreachable" once the TUN routes are in place. [`EgressRoutes`] adds the
//! missing scoped default route through the interface's gateway.
//!
//! Such a route is on a physical interface and outlives the process, so it
//! goes through the change journal and carries Rivulet's marker
//! (`RTF_PROTO1`); only marked routes are ever deleted. A scoped default
//! route that already exists is left alone. On Linux, binding a device
//! (`SO_BINDTODEVICE`) already restricts the lookup to that device's routes,
//! so nothing is needed there.
use crate::{
    error::Error,
    journal::{Change, EntryId, Journal},
    monitor::DefaultRoutes,
};
use std::{fmt, net::IpAddr};

/// One scoped default route Rivulet added.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Installed {
    id: EntryId,
    v6: bool,
    index: u32,
    name: String,
    gateway: Option<IpAddr>,
}

/// Scoped default routes for the current default interfaces. Dropping it
/// removes them.
pub struct EgressRoutes {
    journal: Journal,
    installed: Vec<Installed>,
}

impl fmt::Debug for EgressRoutes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EgressRoutes")
            .field("installed", &self.installed)
            .finish()
    }
}

impl EgressRoutes {
    /// Starts with no routes.
    pub fn new(journal: &Journal) -> Self {
        Self {
            journal: journal.clone(),
            installed: Vec::new(),
        }
    }

    /// Takes over the routes another process added and handed over with
    /// [`EgressRoutes::ticket`], recorded in `journal` (adopted from the
    /// same process), without touching them.
    pub fn adopt(journal: &Journal, ticket: &crate::EgressTicket) -> Self {
        Self {
            journal: journal.clone(),
            installed: ticket.installed.clone(),
        }
    }

    /// Describes the routes for another process to adopt.
    pub fn ticket(&self) -> crate::EgressTicket {
        crate::EgressTicket {
            installed: self.installed.clone(),
        }
    }

    /// Lets go of the routes without removing them or their journal
    /// entries, once another process adopted them.
    pub fn disarm(mut self) {
        self.installed.clear();
    }

    /// Makes sure each default interface in `routes` has a scoped default
    /// route, and removes the ones Rivulet added for interfaces that are no
    /// longer the default. Needs root. Does nothing outside macOS.
    pub fn sync(&mut self, routes: &DefaultRoutes) -> Result<(), Error> {
        if !cfg!(target_os = "macos") {
            return Ok(());
        }
        let wanted: Vec<(bool, u32, String, Option<IpAddr>)> =
            [(false, routes.ipv4.as_ref()), (true, routes.ipv6.as_ref())]
                .into_iter()
                .filter_map(|(v6, i)| i.map(|i| (v6, i.index, i.name.clone(), i.gateway)))
                .collect();
        let stale: Vec<Installed> = self
            .installed
            .iter()
            .filter(|i| {
                !wanted
                    .iter()
                    .any(|w| *w == (i.v6, i.index, i.name.clone(), i.gateway))
            })
            .cloned()
            .collect();
        for route in stale {
            crate::sys::delete_scoped_default(route.index, route.v6)
                .map_err(Error::at("delete a scoped default route"))?;
            self.installed.retain(|i| i.id != route.id);
            self.journal.forget(route.id)?;
        }
        for (v6, index, name, gateway) in wanted {
            if self
                .installed
                .iter()
                .any(|i| i.v6 == v6 && i.index == index)
            {
                continue;
            }
            let id = self.journal.record(Change::ScopedDefault {
                v6,
                interface: name.clone(),
            })?;
            match crate::sys::add_scoped_default(index, &name, gateway, v6) {
                Ok(true) => self.installed.push(Installed {
                    id,
                    v6,
                    index,
                    name,
                    gateway,
                }),
                // One exists already (configd's): not Rivulet's to manage.
                Ok(false) => self.journal.forget(id)?,
                Err(err) => {
                    let _ = self.journal.forget(id);
                    return Err(Error::sys("add a scoped default route", err));
                }
            }
        }
        Ok(())
    }

    /// Removes every route Rivulet added, reporting the first failure.
    /// Dropping does the same but ignores failures.
    pub fn clear(&mut self) -> Result<(), Error> {
        self.sync(&DefaultRoutes::default())
    }
}

impl Drop for EgressRoutes {
    fn drop(&mut self) {
        let _ = self.clear();
    }
}
