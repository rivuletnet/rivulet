//! Host routes with an MTU of 1280 on macOS, for destinations on a path that
//! loses large packets.
//!
//! macOS takes the MSS a TCP connection advertises in its SYN from the
//! route to the peer: a socket option set before connecting cannot lower
//! it. A host route to the destination with an MTU of 1280 makes the SYN
//! advertise 1240 (IPv4) or 1220 (IPv6), so the peer's segments fit. The
//! route is scoped to the egress interface, the one Rivulet's sockets are
//! bound to (`IP_BOUND_IF`), and goes through the gateway of that
//! interface's default route.
//!
//! Such a route is on a physical interface and outlives the process, so,
//! like [`EgressRoutes`](crate::EgressRoutes), each one is recorded in the
//! change journal before it is added and carries Rivulet's marker
//! (`RTF_PROTO1`); only marked routes are deleted. At most [`CAPACITY`]
//! exist at once (the least recently used goes first), and one not used
//! for [`IDLE`] is deleted when the routes are next looked at.
use crate::{
    error::Error,
    journal::{Change, EntryId, Journal},
    monitor::DefaultInterface,
};
use std::time::Instant;
use std::{collections::HashMap, fmt, net::IpAddr, time::Duration};

/// The MTU of the routes.
pub const MTU: u32 = 1280;
/// Routes kept at most.
pub const CAPACITY: usize = 256;
/// A route not used for this long is deleted.
pub const IDLE: Duration = Duration::from_secs(600);

#[derive(Debug)]
struct Installed {
    id: EntryId,
    index: u32,
    used: Instant,
}

/// Host routes with an MTU of 1280. Dropping it removes them.
pub struct MtuRoutes {
    journal: Journal,
    installed: HashMap<IpAddr, Installed>,
}

impl fmt::Debug for MtuRoutes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MtuRoutes")
            .field("installed", &self.installed)
            .finish()
    }
}

impl MtuRoutes {
    /// Starts with no routes.
    pub fn new(journal: &Journal) -> Self {
        Self {
            journal: journal.clone(),
            installed: HashMap::new(),
        }
    }

    /// How many routes exist.
    pub fn len(&self) -> usize {
        self.installed.len()
    }

    /// Whether no route exists.
    pub fn is_empty(&self) -> bool {
        self.installed.is_empty()
    }

    /// Makes sure connections to `destination` through `interface` (the
    /// default interface of its family) fit an MTU of 1280. Returns whether
    /// a route of Rivulet's is in place: not when a route to the host
    /// exists already (the system's, such as a neighbour's). Needs root.
    /// Does nothing outside macOS.
    pub fn add(
        &mut self,
        destination: IpAddr,
        interface: &DefaultInterface,
    ) -> Result<bool, Error> {
        if !cfg!(target_os = "macos") {
            return Ok(false);
        }
        let now = Instant::now();
        self.expire(now)?;
        if let Some(route) = self.installed.get_mut(&destination) {
            if route.index == interface.index {
                route.used = now;
                return Ok(true);
            }
            self.remove(destination)?;
        }
        if self.installed.len() >= CAPACITY
            && let Some(oldest) = self
                .installed
                .iter()
                .min_by_key(|(_, r)| r.used)
                .map(|(ip, _)| *ip)
        {
            self.remove(oldest)?;
        }
        let id = self.journal.record(Change::MtuRoute {
            destination,
            interface: interface.name.clone(),
        })?;
        let gateway = interface
            .gateway
            .filter(|g| g.is_ipv6() == destination.is_ipv6());
        match crate::sys::add_mtu_route(destination, interface.index, &interface.name, gateway, MTU)
        {
            Ok(true) => {
                self.installed.insert(
                    destination,
                    Installed {
                        id,
                        index: interface.index,
                        used: now,
                    },
                );
                Ok(true)
            }
            Ok(false) => {
                self.journal.forget(id)?;
                Ok(false)
            }
            Err(err) => {
                let _ = self.journal.forget(id);
                Err(Error::sys("add a host route with an MTU", err))
            }
        }
    }

    /// Deletes the route to `destination`, if Rivulet added one.
    pub fn remove(&mut self, destination: IpAddr) -> Result<(), Error> {
        let Some(route) = self.installed.remove(&destination) else {
            return Ok(());
        };
        crate::sys::delete_mtu_route(destination, route.index)
            .map_err(Error::at("delete a host route with an MTU"))?;
        self.journal.forget(route.id)
    }

    /// Deletes the routes not used for [`IDLE`].
    pub fn expire(&mut self, now: Instant) -> Result<(), Error> {
        let idle: Vec<IpAddr> = self
            .installed
            .iter()
            .filter(|(_, r)| now.duration_since(r.used) >= IDLE)
            .map(|(ip, _)| *ip)
            .collect();
        for ip in idle {
            self.remove(ip)?;
        }
        Ok(())
    }

    /// Deletes every route, reporting the first failure after trying them
    /// all. Dropping does the same but ignores failures.
    pub fn clear(&mut self) -> Result<(), Error> {
        let mut first = None;
        let all: Vec<IpAddr> = self.installed.keys().copied().collect();
        for ip in all {
            if let Err(e) = self.remove(ip) {
                // Left in the journal: the next cleanup tries again.
                self.installed.remove(&ip);
                first.get_or_insert(e);
            }
        }
        first.map_or(Ok(()), Err)
    }
}

impl Drop for MtuRoutes {
    fn drop(&mut self) {
        let _ = self.clear();
    }
}
