//! Which interface the system's default route goes through, and when that
//! changes.
//!
//! With `auto_route`, Rivulet's own sockets must leave through the real
//! default interface rather than the TUN interface. The default routes are
//! read from the routing table (a `NET_RT_DUMP` sysctl on macOS, an rtnetlink
//! dump of the main table on Linux), skipping routes through excluded
//! interfaces (Rivulet's own TUN) and, on macOS, interface-scoped
//! (`RTF_IFSCOPE`) routes. The monitor re-reads them whenever the routing
//! socket (macOS), the rtnetlink link, address and route groups (Linux) or
//! the IP helper's change notifications (Windows) report a change, and calls back only when the result differs.
use crate::{error::Error, sys};
use std::{
    fmt,
    net::IpAddr,
    sync::{Arc, Mutex, PoisonError},
    thread::JoinHandle,
};

#[cfg_attr(unix, path = "monitor/unix.rs")]
#[cfg_attr(windows, path = "monitor/windows.rs")]
mod wait;

/// What ended a wait of the monitor's thread.
#[cfg_attr(windows, allow(dead_code))]
enum Wait {
    /// The monitor is gone.
    Stopped,
    /// Nothing worth looking at.
    Again,
    /// The change notifications broke and must be subscribed to again.
    Failed,
    /// Something may have changed.
    Changed,
}

/// An interface a default route goes through.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct DefaultInterface {
    /// Interface index.
    pub index: u32,
    /// Interface name, for example `en0` or `eth0`.
    pub name: String,
    /// The route's next hop, if it has one (a point-to-point link has none).
    pub gateway: Option<IpAddr>,
}

/// The default route of each address family, and the addresses of the
/// interfaces they go through.
#[derive(Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct DefaultRoutes {
    /// Where IPv4 traffic goes by default.
    pub ipv4: Option<DefaultInterface>,
    /// Where IPv6 traffic goes by default.
    pub ipv6: Option<DefaultInterface>,
    /// The IPv4 addresses of those interfaces, sorted: another address on
    /// the same interface is a network change too.
    pub addresses: Vec<std::net::Ipv4Addr>,
    /// Whether those interfaces have a global IPv6 address (one appearing
    /// or going away is a change; IPv6 addresses themselves are not
    /// compared, since temporary ones rotate on their own).
    pub global_ipv6: bool,
}

impl DefaultRoutes {
    /// The default interface: the IPv4 one if there is a default IPv4 route,
    /// otherwise the IPv6 one.
    pub fn interface(&self) -> Option<&DefaultInterface> {
        self.ipv4.as_ref().or(self.ipv6.as_ref())
    }

    /// Records the addresses of the interfaces, as the monitor would read
    /// them, for routes a platform reports.
    pub fn set_addresses(&mut self, addresses: &[IpAddr]) {
        self.addresses = addresses
            .iter()
            .filter_map(|ip| match ip {
                IpAddr::V4(v4) => Some(*v4),
                IpAddr::V6(_) => None,
            })
            .collect();
        self.addresses.sort();
        self.addresses.dedup();
        self.global_ipv6 = addresses
            .iter()
            .any(|ip| matches!(ip, IpAddr::V6(v6) if is_global_ipv6(v6)));
    }
}

/// Reads the current default routes once, ignoring routes through the
/// interfaces in `exclude`. Does not need root.
pub fn default_routes(exclude: &[u32]) -> Result<DefaultRoutes, Error> {
    let mut routes = sys::default_routes(exclude).map_err(Error::at("read the default routes"))?;
    let names: Vec<&str> = [routes.ipv4.as_ref(), routes.ipv6.as_ref()]
        .into_iter()
        .flatten()
        .map(|i| i.name.as_str())
        .collect();
    let (v4, v6) = crate::interface_addresses(&names);
    routes.addresses = v4;
    routes.global_ipv6 = v6.iter().any(is_global_ipv6);
    Ok(routes)
}

/// Not link-local, unique-local, loopback or unspecified.
fn is_global_ipv6(ip: &std::net::Ipv6Addr) -> bool {
    let first = ip.segments()[0];
    !(ip.is_loopback()
        || ip.is_unspecified()
        || first & 0xffc0 == 0xfe80
        || first & 0xfe00 == 0xfc00)
}

/// Watches the default routes on a background thread.
///
/// Dropping the monitor stops the thread.
pub struct DefaultRouteMonitor {
    shared: Arc<Shared>,
    /// Makes the thread re-read the routes, or end when it is dropped.
    wake: Option<wait::Wake>,
    thread: Option<JoinHandle<()>>,
}

struct Shared {
    current: Mutex<DefaultRoutes>,
    exclude: Mutex<Vec<u32>>,
}

impl fmt::Debug for DefaultRouteMonitor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DefaultRouteMonitor")
            .field("current", &self.current())
            .finish()
    }
}

impl DefaultRouteMonitor {
    /// Reads the default routes and starts watching them, calling
    /// `on_change` on the monitor's thread with the new routes each time
    /// they change. It is not called for the initial routes, which
    /// [`DefaultRouteMonitor::current`] returns. Does not need root.
    ///
    /// Routes through the interfaces in `exclude` (Rivulet's own TUN) are
    /// ignored.
    pub fn spawn<F>(exclude: Vec<u32>, on_change: F) -> Result<Self, Error>
    where
        F: FnMut(&DefaultRoutes) + Send + 'static,
    {
        Self::spawn_observed(exclude, on_change, || {})
    }

    /// Also reports when the kernel invalidates the route subscription.
    pub fn spawn_observed<F>(
        exclude: Vec<u32>,
        mut on_change: F,
        on_failure: impl FnMut() + Send + 'static,
    ) -> Result<Self, Error>
    where
        F: FnMut(&DefaultRoutes) + Send + 'static,
    {
        Self::observing_routes(
            exclude,
            move |routes| {
                if let Some(routes) = routes {
                    on_change(routes);
                }
            },
            on_failure,
        )
    }

    /// Reports default-route changes as `Some` and other route-table notifications as `None`.
    pub fn observing_routes<F>(
        exclude: Vec<u32>,
        on_change: F,
        on_failure: impl FnMut() + Send + 'static,
    ) -> Result<Self, Error>
    where
        F: FnMut(Option<&DefaultRoutes>) + Send + 'static,
    {
        // Subscribe before the first read so no change slips in between.
        let events = sys::RouteEvents::open().map_err(Error::at("open a routing socket"))?;
        let initial = default_routes(&exclude)?;
        let shared = Arc::new(Shared {
            current: Mutex::new(initial),
            exclude: Mutex::new(exclude),
        });
        let (waiter, wake) = wait::Waiter::new()?;
        let thread = std::thread::Builder::new()
            .name("rivulet-route-monitor".into())
            .spawn({
                let shared = shared.clone();
                move || run(events, waiter, &shared, on_change, on_failure)
            })
            .map_err(Error::at("spawn the route monitor thread"))?;
        Ok(Self {
            shared,
            wake: Some(wake),
            thread: Some(thread),
        })
    }

    /// The default routes as last read.
    pub fn current(&self) -> DefaultRoutes {
        lock(&self.shared.current).clone()
    }

    /// Replaces the interfaces whose routes are ignored and re-reads the
    /// routes, calling back if the result changes.
    pub fn set_excluded(&self, exclude: Vec<u32>) {
        *lock(&self.shared.exclude) = exclude;
        if let Some(wake) = self.wake.as_ref() {
            wake.wake();
        }
    }
}

impl Drop for DefaultRouteMonitor {
    fn drop(&mut self) {
        drop(self.wake.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn run<F>(
    events: sys::RouteEvents,
    mut waiter: wait::Waiter,
    shared: &Shared,
    mut on_change: F,
    mut on_failure: impl FnMut(),
) where
    F: FnMut(Option<&DefaultRoutes>),
{
    let mut events = Some(events);
    loop {
        match waiter.wait(events.as_mut()) {
            Wait::Stopped => return,
            Wait::Again => continue,
            Wait::Failed => {
                events = None;
                on_failure();
                continue;
            }
            Wait::Changed => {}
        }
        if events.is_none() {
            events = sys::RouteEvents::open().ok();
            if events.is_none() {
                continue;
            }
        }
        let exclude = lock(&shared.exclude).clone();
        let Ok(routes) = default_routes(&exclude) else {
            // Transient failure: try again on the next change.
            continue;
        };
        let changed = {
            let mut current = lock(&shared.current);
            if *current == routes {
                false
            } else {
                *current = routes.clone();
                true
            }
        };
        on_change(changed.then_some(&routes));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interface_prefers_ipv4() {
        let v4 = DefaultInterface {
            index: 2,
            name: "en0".into(),
            gateway: Some("192.0.2.1".parse().unwrap()),
        };
        let v6 = DefaultInterface {
            index: 3,
            name: "en1".into(),
            gateway: None,
        };
        let mut routes = DefaultRoutes {
            ipv4: Some(v4.clone()),
            ipv6: Some(v6.clone()),
            ..DefaultRoutes::default()
        };
        assert_eq!(routes.interface(), Some(&v4));
        routes.ipv4 = None;
        assert_eq!(routes.interface(), Some(&v6));
        assert_eq!(DefaultRoutes::default().interface(), None);
    }

    #[test]
    fn global_ipv6() {
        let g = |s: &str| is_global_ipv6(&s.parse().unwrap());
        assert!(g("2001:db8::1"));
        assert!(!g("fe80::1"));
        assert!(!g("fd00::1"));
        assert!(!g("::1"));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn reads_and_monitors_without_root() {
        // Reading the routing table and subscribing to its changes is
        // unprivileged on every platform; this does not change anything.
        let once = default_routes(&[]).unwrap();
        let monitor = DefaultRouteMonitor::spawn(Vec::new(), |_| {}).unwrap();
        assert_eq!(monitor.current(), once);
        monitor.set_excluded(vec![u32::MAX]);
        drop(monitor);
    }
}
