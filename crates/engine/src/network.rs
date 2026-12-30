//! The system network as the engine sees it: the change journal, the egress
//! settings of Rivulet's own sockets, the FakeIP store, and the real default
//! interface while a TUN interface routes the system's traffic.
//!
//! While at least one TUN inbound has `auto_route` on, it holds a [`Lease`]:
//! the default route monitor runs, every outbound socket is bound to the real
//! default interface (and, on Linux, carries [`BYPASS_MARK`]), and the ports
//! of Rivulet's own sockets are registered so a flow that loops back through
//! the TUN interface is recognised. When the default route changes, new
//! sockets use the new interface, flows whose interface disappeared are
//! closed, the DNS cache is flushed and a warning event describes the change.
#[cfg_attr(target_os = "macos", path = "network/live_dns/macos.rs")]
#[cfg_attr(not(target_os = "macos"), path = "network/live_dns/files.rs")]
mod live_dns;

use crate::engine::Inner;
use live_dns::LiveDns;
use rivulet_control::FlowEndReason;
use rivulet_dns::FakeIpStore;
use rivulet_dns::{DomainServers, LinkServer, OsSource, SystemSource};
use rivulet_transport::{RuntimeEgress, RuntimeState};
use rivulet_tun::{
    DefaultInterface, DefaultRouteMonitor, DefaultRoutes, EgressRoutes, EgressTicket, Journal,
    MtuRoutes, OpenPort,
};
use std::{
    collections::HashMap,
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::Path,
    sync::{Arc, LazyLock, Mutex, PoisonError, RwLock, Weak},
};
use tokio::sync::{broadcast, mpsc};

/// Why the engine told its components to stop reusing connections; see
/// [`crate::Engine::network_changes`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NetworkChange {
    /// The default interface of a family changed, appeared or went away.
    Interface,
    /// The default interface kept, but its IPv4 addresses changed or a
    /// global IPv6 address appeared or went away.
    Address,
    /// The system woke from sleep.
    Resumed,
}

/// Firewall mark of Rivulet's own sockets on Linux while a TUN interface
/// routes traffic; `strict_route` lets packets carrying it through.
pub(crate) const BYPASS_MARK: u32 = 0x5256_4c54;

/// The OS name servers for the `system` DNS server. While a TUN inbound has
/// pointed the system resolver into its subnet, those addresses would lead
/// the server's own queries back to Rivulet, so they are skipped. macOS reads
/// the primary network services when the effective resolver lists only
/// Rivulet's addresses. Linux then uses the servers in effect before the change.
///
/// Process-wide, like the system resolver itself; the registry gives it to
/// the `system` server factory.
pub(crate) static SYSTEM_SOURCE: LazyLock<Arc<TunAwareSource>> =
    LazyLock::new(|| Arc::new(TunAwareSource::default()));

/// Name servers of single domains, by domain.
pub(crate) type Domains = Vec<(String, Vec<LinkServer>)>;

#[derive(Default)]
pub(crate) struct TunAwareSource {
    os: OsSource,
    replaced: RwLock<Option<Replaced>>,
    /// The servers of single domains, and how often they changed.
    domains: RwLock<(u64, Domains)>,
    live: LiveDns,
}

struct Replaced {
    /// Rivulet's own resolver addresses.
    own: Vec<IpAddr>,
    /// The servers before Rivulet's change.
    before: Vec<SocketAddr>,
}

impl TunAwareSource {
    /// Records that the system resolver now points at `own`. Reads the
    /// servers in effect first, so call it before making the change.
    pub fn replacing(&self, own: Vec<IpAddr>) {
        let before = self.nameservers().unwrap_or_default();
        self.adopt(own, before);
    }
    /// Sets the servers of single domains; whether they are others than before.
    #[cfg(any(target_os = "linux", test))]
    pub fn set_domains(&self, domains: Domains) -> bool {
        let mut current = self.domains.write().unwrap_or_else(PoisonError::into_inner);
        let changed = current.1 != domains;
        if changed {
            *current = (current.0 + 1, domains);
        }
        changed
    }
    /// What [`TunAwareSource::replacing`] recorded: Rivulet's addresses and
    /// the servers before, for a process taking over.
    pub fn recorded(&self) -> Option<(Vec<IpAddr>, Vec<SocketAddr>)> {
        self.replaced
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|r| (r.own.clone(), r.before.clone()))
    }
    /// Records the change another process made, as it recorded it.
    pub fn adopt(&self, own: Vec<IpAddr>, before: Vec<SocketAddr>) {
        let mut replaced = self
            .replaced
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        self.live.replaced();
        *replaced = Some(Replaced { own, before });
    }
    /// Records that Rivulet's change was undone.
    pub fn restored(&self) {
        *self
            .replaced
            .write()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }
}

impl SystemSource for TunAwareSource {
    fn version(&self) -> Option<u64> {
        let replaced = self.replaced.read().unwrap_or_else(PoisonError::into_inner);
        if replaced.is_some()
            && let Some(version) = self.live.version()
        {
            return Some(version);
        }
        drop(replaced);
        let domains = self
            .domains
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .0;
        self.os.version().map(|files| files.wrapping_add(domains))
    }
    fn domain_servers(&self) -> Vec<DomainServers> {
        let replaced = self.replaced.read().unwrap_or_else(PoisonError::into_inner);
        let own = replaced.as_ref().map_or(&[][..], |r| &r.own);
        let domains = self.domains.read().unwrap_or_else(PoisonError::into_inner);
        let others = |servers: &[LinkServer]| {
            servers
                .iter()
                .filter(|s| !own.contains(&s.address.ip()))
                .cloned()
                .collect()
        };
        domains
            .1
            .iter()
            .filter_map(|(domain, servers)| DomainServers::new(domain, others(servers)))
            .collect()
    }
    fn nameservers(&self) -> io::Result<Vec<SocketAddr>> {
        let replaced = self.replaced.read().unwrap_or_else(PoisonError::into_inner);
        let Some(replaced) = replaced.as_ref() else {
            return self.os.nameservers();
        };
        Ok(self.live.nameservers(&replaced.own, &replaced.before, || {
            let servers = self.os.nameservers()?;
            Ok(servers
                .into_iter()
                .filter(|s| !replaced.own.contains(&s.ip()))
                .collect())
        }))
    }
}

/// Shared by every snapshot.
pub(crate) struct Network {
    pub observations: Mutex<Option<(u64, Arc<crate::adaptation::PathState>)>>,
    /// Where the direct paths announce their observations, once the
    /// engine is up.
    pub announce_observations: std::sync::OnceLock<crate::adaptation::Announce>,
    /// What the platform last said about a captive portal on the network
    /// and its login page, for every direct path from then on.
    pub platform_captive: Mutex<Option<(bool, Option<String>)>>,
    /// The network the device is on, for `network_type` and `wifi_ssid`
    /// conditions: set when the network is read, before it is identified.
    pub joined: Arc<arc_swap::ArcSwapOption<rivulet_route::CurrentNetwork>>,
    pub socket_failure: Option<rivulet_transport::SocketFailure>,
    /// Egress settings of every socket the engine's dialers create.
    pub egress: Arc<RuntimeEgress>,
    /// The rules of `block_when_down`.
    pub blocker: crate::block::Blocker,
    /// FakeIP addresses handed out by `fakeip` servers.
    pub fakeip: Arc<FakeIpStore>,
    pub destination_pool: Arc<FakeIpStore>,
    /// Inferred prefixes also used by this network's DNS. Once capture
    /// stops, even a new lookup can send an application into such a prefix.
    pub upstream_ranges: Mutex<std::collections::BTreeSet<ipnet::IpNet>>,
    journal: Result<Journal, String>,
    /// The port paired devices connect to, where the firewall asks for a rule.
    open_port: Mutex<Option<(u16, OpenPort)>>,
    state: Mutex<State>,
    changes: mpsc::UnboundedSender<Option<DefaultRoutes>>,
    /// Every [`NetworkChange`], for subscribers outside the engine.
    pub announced: broadcast::Sender<NetworkChange>,
    /// A split DNS link can disappear without changing the default route.
    #[cfg(target_os = "linux")]
    pub recheck_dns: Arc<tokio::sync::Notify>,
    /// Scoped default routes another process handed over, adopted by the
    /// first lease.
    adopted_egress: Mutex<Option<EgressTicket>>,
    /// Set while handing over to another process: the scoped default
    /// routes do not change.
    frozen: std::sync::atomic::AtomicBool,
    /// The embedding platform reports the default routes
    /// ([`Network::report`]); no monitor ever reads them from the system.
    external: bool,
}

#[derive(Default)]
struct State {
    leases: usize,
    /// Sockets are bound without a lease too ([`Network::bind_sockets`]).
    bound: bool,
    /// Interfaces watched for loops ([`Network::watch_loops`]).
    loop_watches: usize,
    /// The monitor runs without a lease too ([`Network::watch_always`]).
    watching: bool,
    /// Sockets that follow network changes are open (see
    /// [`Network::follow_watchers`]): the monitor runs without a lease too.
    watched: bool,
    excluded: Vec<u32>,
    monitor: Option<DefaultRouteMonitor>,
    current: DefaultRoutes,
    /// The last [`Network::binding`], which most flows share.
    binding: Option<Arc<Binding>>,
    /// macOS: scoped default routes, so sockets bound to the default
    /// interface still reach everything.
    egress_routes: Option<EgressRoutes>,
    /// macOS: host routes with an MTU of 1280 for destinations on a path
    /// that loses large packets (see [`Network::clamp_with_routes`]).
    mtu_routes: Option<MtuRoutes>,
}

impl Network {
    /// Opens the change journal in `state_dir`, reverting what a previous
    /// run left behind. Returns the network, the receiver of default route
    /// changes for [`watch`], and messages worth a warning.
    ///
    /// With `inherited`, the lock of a journal another process hands over,
    /// that journal is taken over instead and nothing is reverted.
    ///
    /// With `platform`, the default routes the embedding platform reports
    /// at the start, the platform reports them from then on
    /// ([`Network::report`]).
    pub fn open(
        state_dir: &Path,
        inherited: Option<crate::upgrade::JournalLock>,
        platform: Option<DefaultRoutes>,
        block: Option<Arc<rivulet_tun::Block>>,
    ) -> (
        Self,
        mpsc::UnboundedReceiver<Option<DefaultRoutes>>,
        Vec<rivulet_control::SystemProblem>,
    ) {
        let mut warnings = Vec::new();
        let opened = match inherited {
            #[cfg(windows)]
            Some(_) => Journal::adopt(state_dir).map(|j| (j, Default::default())),
            #[cfg(unix)]
            Some(lock) => Journal::adopt(state_dir, lock).map(|j| (j, Default::default())),
            None => Journal::open(state_dir),
        };
        let journal = match opened {
            Ok((journal, report)) => {
                if report.pf_reference_kept {
                    warnings.push(rivulet_control::SystemProblem::PfReferenceKept);
                }
                for change in report.reverted {
                    warnings.push(rivulet_control::SystemProblem::LeftoverReverted { change });
                }
                // Those of a user who is not logged in follow the user.
                for failure in report.failed.into_iter().filter(|f| !f.user_away) {
                    warnings.push(rivulet_control::SystemProblem::LeftoverFailed {
                        change: failure.change,
                        error: failure.error.to_string(),
                    });
                }
                Ok(journal)
            }
            Err(e) => Err(e.to_string()),
        };
        let (changes, rx) = mpsc::unbounded_channel();
        let blocker = crate::block::Blocker::new(block);
        let egress = RuntimeEgress::default();
        egress.set(idle_egress(&blocker));
        let state = State {
            current: platform.clone().unwrap_or_default(),
            ..State::default()
        };
        (
            Self {
                egress: Arc::new(egress),
                blocker,
                fakeip: Arc::new(FakeIpStore::new()),
                destination_pool: Arc::new(FakeIpStore::destination_pool()),
                upstream_ranges: Mutex::default(),
                journal,
                observations: Mutex::default(),
                announce_observations: std::sync::OnceLock::new(),
                platform_captive: Mutex::default(),
                joined: Arc::default(),
                socket_failure: None,
                state: Mutex::new(state),
                changes,
                announced: broadcast::channel(8).0,
                #[cfg(target_os = "linux")]
                recheck_dns: Arc::default(),
                adopted_egress: Mutex::default(),
                open_port: Mutex::default(),
                frozen: std::sync::atomic::AtomicBool::new(false),
                external: platform.is_some(),
            },
            rx,
            warnings,
        )
    }

    /// Takes over from another process at once: reads the journal again
    /// and keeps its scoped default routes for the first lease.
    pub fn take_over(&self, egress: Option<EgressTicket>) -> Result<(), String> {
        // The Windows service always transfers its journal. If the lease
        // failed, the predecessor must remain responsible for cleanup.
        #[cfg(windows)]
        self.journal()?;
        if let Ok(journal) = &self.journal {
            journal.reload().map_err(|e| e.to_string())?;
        }
        *self
            .adopted_egress
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = egress;
        Ok(())
    }

    /// While handing over (`on`), the scoped default routes stay as they
    /// are. The MTU host routes go: the next process adds them again for
    /// the connections it makes.
    pub fn freeze(&self, on: bool) {
        self.frozen.store(on, std::sync::atomic::Ordering::SeqCst);
        if on {
            self.clear_mtu_routes();
        }
    }

    /// macOS, as root: lets the engine's dialers clamp connections to a
    /// destination with a host route that has an MTU of 1280
    /// ([`MtuRoutes`]), each scoped to the default interface of its family
    /// and recorded in the change journal. Without root, or elsewhere,
    /// nothing changes: Linux clamps each socket, and other systems only
    /// recognise a path that loses large packets.
    pub fn clamp_with_routes(self: &Arc<Self>) {
        if !cfg!(target_os = "macos")
            || self.external
            || self.journal.is_err()
            || !crate::os::privileged()
        {
            return;
        }
        let network = Arc::downgrade(self);
        self.egress.set_clamp_hook(Some(Arc::new(move |ip, on| {
            network
                .upgrade()
                .is_some_and(|network| network.mtu_route(ip, on))
        })));
    }

    /// Adds (`on`) or deletes the MTU host route to `ip`; whether one is in
    /// place afterwards.
    fn mtu_route(&self, ip: IpAddr, on: bool) -> bool {
        if self.frozen.load(std::sync::atomic::Ordering::SeqCst) {
            return false;
        }
        let Ok(journal) = &self.journal else {
            return false;
        };
        let mut state = self.lock();
        let interface = if ip.is_ipv6() {
            state.current.ipv6.clone()
        } else {
            state.current.ipv4.clone()
        };
        let routes = state
            .mtu_routes
            .get_or_insert_with(|| MtuRoutes::new(journal));
        if !on {
            let _ = routes.remove(ip);
            return false;
        }
        interface.is_some_and(|interface| routes.add(ip, &interface).unwrap_or(false))
    }

    /// Deletes every MTU host route: the network changed, the conclusion
    /// that asked for them went, or the engine stops or goes on standby.
    pub fn clear_mtu_routes(&self) {
        let routes = self.lock().mtu_routes.take();
        if let Some(mut routes) = routes {
            let _ = routes.clear();
        }
    }

    /// Lets other computers connect to `port` and to no other any more, while
    /// `running` still holds. Blocks.
    pub fn open_port(
        &self,
        port: Option<u16>,
        running: impl FnOnce() -> bool,
    ) -> Result<(), String> {
        let mut open = self.open_port.lock().unwrap();
        if open.as_ref().map(|(port, _)| *port) == port {
            return Ok(());
        }
        *open = None;
        if let Some(port) = port
            && running()
        {
            *open = OpenPort::new(self.journal()?, port)
                .map_err(|e| e.to_string())?
                .map(|rule| (port, rule));
        }
        Ok(())
    }

    /// The scoped default routes, for another process to adopt.
    pub fn egress_ticket(&self) -> Option<EgressTicket> {
        self.lock().egress_routes.as_ref().map(EgressRoutes::ticket)
    }

    /// Lets go of the scoped default routes without removing them, once
    /// another process adopted them.
    pub fn disarm(&self) {
        if let Some(routes) = self.lock().egress_routes.take() {
            routes.disarm();
        }
    }

    /// A duplicate of the journal's lock, for another process to adopt it.
    #[cfg(unix)]
    pub fn journal_lock(&self) -> Option<std::io::Result<rivulet_core::fd::OwnedFd>> {
        self.journal.as_ref().ok().map(Journal::hand_over)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether another process takes over the system changes.
    pub fn is_frozen(&self) -> bool {
        self.frozen.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The change journal, or why it is unavailable (another process holds
    /// the state directory).
    pub fn journal(&self) -> Result<&Journal, String> {
        self.journal.as_ref().map_err(Clone::clone)
    }

    /// Starts the default route monitor, or tells it which interfaces to
    /// ignore if it runs.
    fn ensure_monitor(&self, state: &mut State) -> Result<(), String> {
        if let Some(monitor) = &state.monitor {
            monitor.set_excluded(state.excluded.clone());
            return Ok(());
        }
        self.start_monitor(state)
    }

    /// The capture observer can rely on this subscription even when
    /// there is no TUN lease. A failed subscription still needs polling.
    pub(crate) fn watching_routes(&self) -> bool {
        let state = self.lock();
        state.watching && state.monitor.is_some()
    }

    /// Watches the default routes and the addresses of their interfaces
    /// for as long as the network lives, with or without a TUN interface,
    /// so pooled connections are replaced when the network changes. The
    /// monitor waits on the routing socket: it costs nothing while
    /// nothing changes.
    pub fn watch_always(&self) -> Result<(), String> {
        let mut state = self.lock();
        state.watching = true;
        self.ensure_monitor(&mut state)
    }

    /// Recognises Rivulet's own connections coming back through a TUN
    /// interface until the watch is dropped. Every interface needs it, not
    /// only one with a [`Lease`]: the system sends what is addressed to the
    /// interface's own subnet, and what routes set by hand lead there, into
    /// it, and an unbound socket's packets would come back without end.
    pub fn watch_loops(self: &Arc<Self>) -> LoopWatch {
        let mut state = self.lock();
        state.loop_watches += 1;
        self.egress.set(state.egress(&self.blocker));
        LoopWatch(Arc::downgrade(self))
    }

    /// Binds every socket to the default interface the platform reports, as
    /// a lease does, for as long as the network lives.
    pub fn bind_sockets(&self) {
        let mut state = self.lock();
        state.bound = true;
        self.egress.set(state.egress(&self.blocker));
    }

    /// Starts routing Rivulet's own traffic around the TUN interface
    /// `tun_index` until the lease is dropped. Needs root on Linux (the
    /// socket mark).
    pub fn acquire(self: &Arc<Self>, tun_index: u32) -> Result<Lease, String> {
        let mut state = self.lock();
        state.excluded.push(tun_index);
        if let Err(e) = self.ensure_monitor(&mut state) {
            state.excluded.retain(|i| *i != tun_index);
            return Err(e);
        }
        if cfg!(target_os = "macos") && state.egress_routes.is_none() {
            let adopted = self
                .adopted_egress
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            let mut routes = match adopted {
                Some(ticket) => EgressRoutes::adopt(self.journal()?, &ticket),
                None => EgressRoutes::new(self.journal()?),
            };
            if let Err(e) = routes.sync(&state.current) {
                state.excluded.retain(|i| *i != tun_index);
                if state.leases == 0 && !state.watching {
                    state.monitor = None;
                }
                return Err(format!(
                    "cannot route Rivulet's own traffic around the TUN: {e}"
                ));
            }
            state.egress_routes = Some(routes);
        }
        state.leases += 1;
        self.egress.set(state.egress(&self.blocker));
        Ok(Lease {
            network: Arc::downgrade(self),
            tun_index,
        })
    }

    /// The embedding platform reports new default routes.
    pub fn report(&self, routes: DefaultRoutes) {
        if self.external {
            let _ = self.changes.send(Some(routes));
        }
    }

    fn start_monitor(&self, state: &mut State) -> Result<(), String> {
        if self.external {
            // The platform reports the changes.
            return Ok(());
        }
        let changes = self.changes.clone();
        let reporter = self.socket_failure.clone();
        let monitor = DefaultRouteMonitor::observing_routes(
            state.excluded.clone(),
            move |routes| {
                let _ = changes.send(routes.cloned());
            },
            move || {
                if let Some(report) = &reporter {
                    report("tun.route_monitor");
                }
            },
        )
        .map_err(|e| format!("cannot watch the default route: {e}"))?;
        state.current = monitor.current();
        self.egress.set_gateway(ipv4_gateway(&state.current));
        state.monitor = Some(monitor);
        Ok(())
    }

    /// Lets sockets that follow the system's network (the engine's
    /// `DirectUdp`, such as Tailscale's direct paths) run the default route
    /// monitor while they are open, with or without a TUN inbound: each
    /// change bumps [`RuntimeEgress::network_changes`].
    pub fn follow_watchers(self: &Arc<Self>) {
        let network = Arc::downgrade(self);
        self.egress.set_watch_hook(Arc::new(move |on| {
            if let Some(network) = network.upgrade() {
                network.set_watched(on);
            }
        }));
    }

    fn set_watched(&self, on: bool) {
        let stopped = {
            let mut state = self.lock();
            state.watched = on;
            if on {
                if state.monitor.is_none() {
                    // Without a monitor the sockets just do not hear of
                    // changes; Tailscale's periodic checks still find them
                    // while traffic flows.
                    let _ = self.start_monitor(&mut state);
                }
                None
            } else if state.leases == 0 && !state.watching {
                state.monitor.take()
            } else {
                None
            }
        };
        // Joins the monitor thread outside the lock.
        drop(stopped);
    }

    /// The default routes as last read or reported.
    pub fn current_routes(&self) -> DefaultRoutes {
        self.lock().current.clone()
    }

    /// What new sockets are bound to; `None` when they are not bound.
    pub fn binding(&self) -> Option<Arc<Binding>> {
        let mut state = self.lock();
        if !state.binds() {
            return None;
        }
        let now = Binding {
            interface: state.current.interface().map(|i| (i.index, i.name.clone())),
            addresses: state.current.addresses.clone(),
        };
        if state.binding.as_deref() != Some(&now) {
            state.binding = Some(Arc::new(now));
        }
        state.binding.clone()
    }

    fn release(&self, tun_index: u32) {
        let monitor = {
            let mut state = self.lock();
            if let Some(at) = state.excluded.iter().position(|i| *i == tun_index) {
                state.excluded.remove(at);
            }
            state.leases = state.leases.saturating_sub(1);
            if (state.leases > 0 || state.watching)
                && let Some(monitor) = &state.monitor
            {
                monitor.set_excluded(state.excluded.clone());
            }
            if state.leases > 0 {
                return;
            }
            self.egress.set(state.egress(&self.blocker));
            let monitor = if state.watching || state.watched {
                None
            } else {
                if !self.external {
                    state.current = DefaultRoutes::default();
                }
                state.monitor.take()
            };
            (monitor, state.egress_routes.take())
        };
        // Joins the monitor thread and removes the routes outside the lock.
        drop(monitor);
    }

    /// Records new default routes; returns the previous ones and any
    /// failure to follow them, or `None` if no monitor runs any more (a
    /// late notification).
    fn update(&self, routes: DefaultRoutes) -> Option<(DefaultRoutes, Option<String>)> {
        self.egress.set_gateway(ipv4_gateway(&routes));
        self.egress.note_network_change();
        // Another network: what lost large packets may be gone with the old one.
        self.clear_mtu_routes();
        let mut state = self.lock();
        if !self.external {
            state.monitor.as_ref()?;
        }
        let frozen = self.frozen.load(std::sync::atomic::Ordering::SeqCst);
        let failure = state
            .egress_routes
            .as_mut()
            .filter(|_| !frozen)
            .and_then(|r| r.sync(&routes).err())
            .map(|e| e.to_string());
        let previous = std::mem::replace(&mut state.current, routes);
        if state.binds() {
            self.egress.set(state.egress(&self.blocker));
        }
        Some((previous, failure))
    }
}

impl State {
    /// Whether new sockets are bound to the default interface.
    fn binds(&self) -> bool {
        self.leases > 0 || self.bound
    }

    /// How new sockets leave: around the TUN interface while there is a
    /// lease.
    fn egress(&self, blocker: &crate::block::Blocker) -> RuntimeState {
        if self.binds() {
            return egress_for(&self.current);
        }
        RuntimeState {
            detect_loops: self.loop_watches > 0,
            ..idle_egress(blocker)
        }
    }
}

/// Keeps Rivulet's own sockets registered while alive
/// ([`Network::watch_loops`]).
#[derive(Debug)]
pub(crate) struct LoopWatch(Weak<Network>);

impl Drop for LoopWatch {
    fn drop(&mut self) {
        if let Some(network) = self.0.upgrade() {
            let mut state = network.lock();
            state.loop_watches -= 1;
            network.egress.set(state.egress(&network.blocker));
        }
    }
}

/// Keeps Rivulet's own traffic off a TUN interface while alive.
pub(crate) struct Lease {
    network: Weak<Network>,
    tun_index: u32,
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(network) = self.network.upgrade() {
            network.release(self.tun_index);
        }
    }
}

impl std::fmt::Debug for Lease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Lease")
            .field("tun_index", &self.tun_index)
            .finish()
    }
}

/// Without a TUN interface: marked all the same where the rules of a process
/// before this one may refuse what is not.
fn idle_egress(blocker: &crate::block::Blocker) -> RuntimeState {
    RuntimeState {
        mark: blocker.available().then_some(BYPASS_MARK),
        ..RuntimeState::default()
    }
}

fn egress_for(routes: &DefaultRoutes) -> RuntimeState {
    RuntimeState {
        interface: routes.interface().map(|i| i.name.clone()),
        mark: cfg!(target_os = "linux").then_some(BYPASS_MARK),
        detect_loops: true,
    }
}

/// The IPv4 default route's gateway, for port mapping.
fn ipv4_gateway(routes: &DefaultRoutes) -> Option<std::net::Ipv4Addr> {
    match routes.ipv4.as_ref()?.gateway? {
        std::net::IpAddr::V4(v4) => Some(v4),
        std::net::IpAddr::V6(_) => None,
    }
}

fn describe(interface: Option<&DefaultInterface>) -> Option<rivulet_control::RouteInterface> {
    interface.map(|i| rivulet_control::RouteInterface {
        name: i.name.clone(),
        gateway: i.gateway.map(|g| g.to_string()),
    })
}

/// What sockets were bound to when they were opened.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Binding {
    /// The default interface then, by index (zero where the platform does
    /// not know it) and name; `None` offline: the sockets are not bound.
    interface: Option<(u32, String)>,
    /// Its IPv4 addresses then.
    addresses: Vec<Ipv4Addr>,
}

impl Binding {
    /// Whether the interface no longer exists. `index_of` gives an
    /// interface's current index by name: one that went away and came back
    /// has a new index, and its sockets are gone too.
    fn vanished(&self, index_of: impl Fn(&str) -> Option<u32>) -> bool {
        self.interface
            .as_ref()
            .is_some_and(|(index, name)| *index != 0 && index_of(name) != Some(*index))
    }

    /// Whether the interface has none of its addresses any more: what was
    /// sent from them gets no answer, on this network or the next. Not if
    /// its addresses cannot be read.
    fn deserted(&self, addresses_of: impl Fn(&str) -> io::Result<Vec<Ipv4Addr>>) -> bool {
        let Some((_, name)) = &self.interface else {
            return false;
        };
        if self.addresses.is_empty() {
            return false;
        }
        addresses_of(name)
            .is_ok_and(|now| self.addresses.iter().all(|address| !now.contains(address)))
    }
}

/// How long an interface may be without its addresses before the flows on it
/// close: a cable moved or a lease renewed leaves them alone.
const DESERTED_FOR: std::time::Duration = std::time::Duration::from_secs(5);

/// Handles default route changes until the engine is gone.
pub(crate) async fn watch(
    engine: Weak<Inner>,
    mut changes: mpsc::UnboundedReceiver<Option<DefaultRoutes>>,
) {
    // What each flow had received when the network last changed.
    let mut settling: Option<(tokio::time::Instant, HashMap<u64, u64>)> = None;
    loop {
        let settled = settling.as_ref().map(|(at, _)| *at);
        let routes = tokio::select! {
            routes = changes.recv() => match routes {
                Some(routes) => routes,
                None => return,
            },
            () = tokio::time::sleep_until(settled.unwrap_or_else(tokio::time::Instant::now)),
                if settled.is_some() =>
            {
                let (Some(inner), Some((_, received))) = (engine.upgrade(), settling.take()) else {
                    return;
                };
                inner.close_deserted(&received);
                continue;
            }
        };
        let Some(inner) = engine.upgrade() else {
            return;
        };
        // A TUN route can disappear without a change of default route.
        inner.env.capture.recheck.notify_one();
        #[cfg(target_os = "linux")]
        inner.env.network.recheck_dns.notify_one();
        // A more specific route can conflict without changing the default interface.
        {
            let _control = inner.control.lock().await;
            inner.refresh_fake_ranges(&inner.snapshot.load());
        }
        inner.refresh_block(|blocker| blocker.refresh()).await;
        let Some(routes) = routes else { continue };
        // Waking from sleep often changes the network first.
        inner.power.check_clock_gap(&inner);
        let Some((previous, failure)) = inner.env.network.update(routes.clone()) else {
            inner.latency.path_changed();
            continue;
        };
        if let Some(failure) = failure {
            inner.publish(rivulet_control::Event::SystemProblem(
                rivulet_control::SystemProblem::BypassRoutesFailed { error: failure },
            ));
        }
        let received = inner.flows.received();
        if inner.network_changed(&previous, &routes) {
            settling = Some((tokio::time::Instant::now() + DESERTED_FOR, received));
        } else {
            // Even a route reading with no visible change advanced egress.
            inner.latency.path_changed();
        }
    }
}

/// How long the network stays unverified without a new reason.
pub(crate) const UNVERIFIED_FOR: std::time::Duration = std::time::Duration::from_secs(60);

impl Inner {
    /// The network may not lead where it seems (it just changed, or a
    /// connection through a proxy node failed): DNS answers are kept only
    /// briefly until a node is reached again ([`rivulet_dns::Cache::set_unverified`]).
    pub(crate) fn network_unverified(&self) {
        *self
            .unverified_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = std::time::Instant::now();
        if !self
            .unverified
            .swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            self.env.dns_cache.set_unverified(true);
        }
    }
    /// Without proxy flows nothing verifies the network: it counts as
    /// verified once [`UNVERIFIED_FOR`] passed without a new reason.
    pub(crate) fn expire_unverified(&self) {
        // A captive portal holds it until a node is reached.
        if !self.unverified.load(std::sync::atomic::Ordering::Relaxed)
            || self.env.network.direct_path().captive().is_some()
        {
            return;
        }
        let since = *self
            .unverified_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if since.elapsed() > UNVERIFIED_FOR {
            self.network_verified();
        }
    }
    /// A proxy node was reached: answers obtained meanwhile are dropped,
    /// and the auto groups in use probe if the network changed or the
    /// system woke since their last probe.
    pub(crate) fn network_verified(&self) {
        if self
            .unverified
            .swap(false, std::sync::atomic::Ordering::Relaxed)
        {
            self.env.dns_cache.set_unverified(false);
        }
        if self
            .probe_when_verified
            .swap(false, std::sync::atomic::Ordering::Relaxed)
        {
            self.probe_active_groups();
        }
    }
}

/// What changed between two readings of the default routes, if anything
/// that makes pooled connections suspect.
fn classify(previous: &DefaultRoutes, current: &DefaultRoutes) -> Option<NetworkChange> {
    // The name too: a platform may not know the index.
    fn index(r: &DefaultRoutes) -> [Option<(u32, &str, Option<IpAddr>)>; 2] {
        [r.ipv4.as_ref(), r.ipv6.as_ref()].map(|i| i.map(|i| (i.index, i.name.as_str(), i.gateway)))
    }
    if index(previous) != index(current) {
        Some(NetworkChange::Interface)
    } else if previous.addresses != current.addresses || previous.global_ipv6 != current.global_ipv6
    {
        Some(NetworkChange::Address)
    } else {
        None
    }
}

/// What there is to tell of a change: `None` when what a person knows the
/// routes by is as before, such as when the interface came back under another
/// index, or IPv6 got its route after IPv4.
fn told(
    previous: &DefaultRoutes,
    current: &DefaultRoutes,
    closed: u64,
) -> Option<rivulet_control::RoutesChange> {
    use rivulet_control::RoutesChangeKind;
    let [before, now] = [previous, current].map(|r| describe(r.interface()));
    let mut change = rivulet_control::RoutesChange {
        change: RoutesChangeKind::Interface,
        previous: before,
        current: now,
        previous_addresses: Vec::new(),
        addresses: Vec::new(),
        previous_global_ipv6: false,
        global_ipv6: false,
        closed,
    };
    if change.previous == change.current {
        let addresses = |r: &DefaultRoutes| r.addresses.iter().map(ToString::to_string).collect();
        change.change = RoutesChangeKind::Address;
        change.previous = None;
        change.previous_addresses = addresses(previous);
        change.addresses = addresses(current);
        change.previous_global_ipv6 = previous.global_ipv6;
        change.global_ipv6 = current.global_ipv6;
        if (&change.previous_addresses, change.previous_global_ipv6)
            == (&change.addresses, change.global_ipv6)
        {
            return None;
        }
    }
    Some(change)
}

impl Inner {
    /// Reacts to a change of the default routes or their interfaces'
    /// addresses, if it is one.
    fn network_changed(&self, previous: &DefaultRoutes, current: &DefaultRoutes) -> bool {
        let Some(change) = classify(previous, current) else {
            return false;
        };
        let back = previous.interface().is_none() && current.interface().is_some();
        let closed = self.flows.cancel(FlowEndReason::Closed, |f| {
            f.egress().is_some_and(|binding| {
                binding.vanished(rivulet_tun::interface_index)
                    // Opened offline, its packets went into the TUN
                    // interface, and still would: the next one starts anew.
                    || back
                        && binding.interface.is_none()
                        && f.network == rivulet_control::types::Network::Udp
                        && f.traffic.load().downloaded_bytes == 0
            })
        });
        self.refresh_connections(change);
        if let Some(change) = told(previous, current, closed as u64) {
            self.publish(rivulet_control::Event::RoutesChanged(change));
        }
        true
    }

    /// Closes the flows that wait for answers to addresses the machine does
    /// not have any more, so that their apps connect again instead of
    /// waiting too. `received` is what each had received when the network
    /// changed: what got something since goes on.
    fn close_deserted(&self, received: &HashMap<u64, u64>) {
        let mut known: Vec<(Arc<Binding>, bool)> = Vec::new();
        self.flows.cancel(FlowEndReason::Closed, |f| {
            let Some(binding) = f.egress() else {
                return false;
            };
            // Few bindings, many flows.
            let deserted = match known.iter().find(|(b, _)| Arc::ptr_eq(b, &binding)) {
                Some((_, deserted)) => *deserted,
                None => {
                    let deserted = binding.deserted(rivulet_tun::interface_ipv4);
                    known.push((binding, deserted));
                    deserted
                }
            };
            deserted
                && !f.roams()
                && received.get(&f.id) == Some(&f.traffic.load().downloaded_bytes)
        });
    }

    /// The network changed or the system woke: answers and connections kept
    /// from before may be wrong or dead. Flushes the DNS cache, resets the
    /// DNS servers' connections, tells every outbound and endpoint to stop
    /// reusing connections ([`rivulet_core::component::Dialer::network_changed`])
    /// and announces it on [`crate::Engine::network_changes`]. Flows already
    /// running are left alone here.
    pub(crate) fn refresh_connections(&self, change: NetworkChange) {
        SYSTEM_SOURCE.live.network_changed();
        // Sockets that follow the network (Tailscale's direct paths,
        // multiplexed sessions) see a new generation after a wake too; a
        // change the route monitor saw was counted when it was read.
        if change == NetworkChange::Resumed {
            self.env.network.egress.note_network_change();
        }
        // Before the network counts as unverified, so that verifying it
        // cannot come in between.
        self.probe_when_verified
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.latency.path_changed();
        self.env.dns_cache.flush();
        self.env.network.upstream_ranges.lock().unwrap().clear();
        self.network_unverified();
        if let Some(dns) = self.env.live_dns.get() {
            for server in dns.servers().values().chain(&dns.options().network_dns) {
                server.reset();
            }
        }
        let snapshot = self.snapshot.load_full();
        for instance in snapshot.components.values() {
            match &instance.role {
                crate::snapshot::Role::Outbound(dialer) => dialer.network_changed(),
                crate::snapshot::Role::Endpoint(endpoint) if change == NetworkChange::Resumed => {
                    endpoint.system_resumed()
                }
                crate::snapshot::Role::Endpoint(endpoint) => endpoint.network_changed(),
                _ => {}
            }
        }
        if change == NetworkChange::Resumed {
            // Expiry of temporary modifications and rule-set updates are
            // due by the wall clock; their timers may have slept through it.
            self.overlays_changed.notify_one();
            self.remotes_changed.notify_one();
        }
        self.record_diagnose_network_change(change);
        self.identify_network(Some(change));
        let _ = self.env.network.announced.send(change);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The service starts before anyone logs in, and the proxy settings it
    /// left belong to a user: nothing to report yet, and nothing to forget.
    #[cfg(windows)]
    #[test]
    fn a_proxy_left_behind_waits_for_its_user() {
        let dir = tempfile::tempdir().unwrap();
        let journal = dir.path().join("tun-journal.json");
        let settings = br#"{"manual":true,"server":"127.0.0.1:7890","bypass":null,"script":false,"script_url":null,"detect":false}"#;
        let left = serde_json::json!({
            "version": 1,
            "entries": [{
                "id": 1,
                "change": {"kind": "system_proxy", "services": [{
                    "service": "S-1-5-7",
                    "original": null,
                    "installed": settings.as_slice(),
                }]},
            }],
        });
        std::fs::write(&journal, left.to_string()).unwrap();
        let (network, _changes, problems) = Network::open(dir.path(), None, None, None);
        network.journal().unwrap();
        assert!(problems.is_empty(), "{problems:?}");
        assert!(
            std::fs::read_to_string(&journal)
                .unwrap()
                .contains("S-1-5-7")
        );
    }

    #[test]
    fn domains_never_lead_back_to_the_tun() {
        let source = TunAwareSource::default();
        let link = |address: &str| LinkServer {
            address: address.parse().unwrap(),
            interface: Some("wg0".into()),
        };
        let own = link("198.18.0.2:53");
        let corp = link("10.0.0.1:53");
        let domains = vec![
            ("corp.test".to_owned(), vec![own.clone(), corp.clone()]),
            ("own.test".to_owned(), vec![own.clone()]),
        ];
        let before = source.version();
        assert!(source.set_domains(domains.clone()));
        assert_ne!(source.version(), before);
        assert!(!source.set_domains(domains), "the same again");
        assert_eq!(source.domain_servers().len(), 2);
        source.adopt(vec![own.address.ip()], vec![]);
        assert_eq!(
            source.domain_servers(),
            [DomainServers::new("corp.test", vec![corp]).unwrap()]
        );
    }

    fn iface(index: u32, name: &str) -> DefaultInterface {
        DefaultInterface {
            index,
            name: name.into(),
            gateway: None,
        }
    }

    #[test]
    fn bindings_end_with_their_interface_or_its_addresses() {
        let on = |addresses: &[[u8; 4]]| Binding {
            interface: Some((4, "en0".into())),
            addresses: addresses.iter().map(|a| Ipv4Addr::from(*a)).collect(),
        };
        let binding = on(&[[10, 0, 0, 2], [10, 0, 0, 3]]);
        assert!(!binding.vanished(|_| Some(4)));
        // Gone, or back with another index.
        assert!(binding.vanished(|_| None));
        assert!(binding.vanished(|_| Some(9)));
        // One address is enough.
        assert!(!binding.deserted(|_| Ok(vec![[10, 0, 0, 3].into(), [10, 9, 9, 9].into()])));
        assert!(binding.deserted(|_| Ok(vec![[10, 9, 9, 9].into()])));
        assert!(binding.deserted(|_| Ok(Vec::new())));
        assert!(!binding.deserted(|_| Err(io::ErrorKind::PermissionDenied.into())));
        // Nothing is known of IPv6, nor offline.
        assert!(!on(&[]).deserted(|_| Ok(Vec::new())));
        let offline = Binding {
            interface: None,
            addresses: Vec::new(),
        };
        assert!(!offline.vanished(|_| None) && !offline.deserted(|_| Ok(Vec::new())));
    }

    #[test]
    fn changes_are_classified() {
        let routes = |index, addresses: &[&str], v6| DefaultRoutes {
            ipv4: Some(iface(index, "eth0")),
            ipv6: None,
            addresses: addresses.iter().map(|a| a.parse().unwrap()).collect(),
            global_ipv6: v6,
        };
        let a = routes(2, &["10.0.0.2"], false);
        assert_eq!(classify(&a, &a.clone()), None);
        assert_eq!(
            classify(&a, &routes(3, &["10.0.0.2"], false)),
            Some(NetworkChange::Interface)
        );
        assert_eq!(
            classify(&a, &routes(2, &["10.0.0.3"], false)),
            Some(NetworkChange::Address)
        );
        assert_eq!(
            classify(&a, &routes(2, &["10.0.0.2"], true)),
            Some(NetworkChange::Address)
        );
        assert_eq!(
            classify(&a, &DefaultRoutes::default()),
            Some(NetworkChange::Interface)
        );
        // Another gateway on the same interface is another network.
        let mut b = a.clone();
        b.ipv4.as_mut().unwrap().gateway = Some("10.0.0.1".parse().unwrap());
        assert_eq!(classify(&a, &b), Some(NetworkChange::Interface));
    }

    /// `wlan0 -> wlan0` tells nobody anything.
    #[test]
    fn a_change_is_told_by_what_differs() {
        use rivulet_control::RoutesChangeKind;
        let a = DefaultRoutes {
            ipv4: Some(iface(2, "wlan0")),
            ipv6: None,
            addresses: vec!["10.0.0.2".parse().unwrap()],
            global_ipv6: false,
        };
        // The interface came back under another index, or IPv6 got a route.
        let mut again = a.clone();
        again.ipv4 = Some(iface(5, "wlan0"));
        let mut both = a.clone();
        both.ipv6 = Some(iface(2, "wlan0"));
        for same in [&again, &both] {
            assert_eq!(classify(&a, same), Some(NetworkChange::Interface));
            assert_eq!(told(&a, same, 1), None);
        }
        both.global_ipv6 = true;
        let change = told(&a, &both, 0).unwrap();
        assert_eq!(change.change, RoutesChangeKind::Address);
        assert_eq!(change.addresses, ["10.0.0.2"]);
        assert!(!change.previous_global_ipv6 && change.global_ipv6);

        let mut gateway = a.clone();
        gateway.ipv4.as_mut().unwrap().gateway = Some("10.0.0.1".parse().unwrap());
        let change = told(&a, &gateway, 0).unwrap();
        assert_eq!(change.change, RoutesChangeKind::Interface);
        assert_eq!(change.current.unwrap().gateway.as_deref(), Some("10.0.0.1"));
        let gone = told(&a, &DefaultRoutes::default(), 3).unwrap();
        assert_eq!((gone.current, gone.closed), (None, 3));
    }

    #[test]
    fn egress_follows_the_default_interface() {
        let routes = DefaultRoutes {
            ipv4: None,
            ipv6: Some(iface(7, "en7")),
            ..DefaultRoutes::default()
        };
        let state = egress_for(&routes);
        assert_eq!(state.interface.as_deref(), Some("en7"));
        assert!(state.detect_loops);
        assert_eq!(state.mark.is_some(), cfg!(target_os = "linux"));
        assert_eq!(egress_for(&DefaultRoutes::default()).interface, None);
    }

    #[test]
    fn watchers_run_the_monitor_without_a_lease() {
        let dir = tempfile::tempdir().unwrap();
        let (network, _changes, _) = Network::open(dir.path(), None, None, None);
        let network = Arc::new(network);
        network.follow_watchers();
        assert!(network.lock().monitor.is_none());
        let watch = network.egress.watch();
        let second = network.egress.watch();
        assert!(
            network.lock().monitor.is_some(),
            "the first watcher starts it"
        );
        drop(watch);
        assert!(network.lock().monitor.is_some());
        // Changes are counted and reported even without a lease (pooled
        // connections are replaced), and nothing is rebound.
        let before = network.egress.network_changes();
        assert!(network.update(DefaultRoutes::default()).is_some());
        assert_eq!(network.egress.network_changes(), before + 1);
        assert_eq!(network.egress.get(), RuntimeState::default());
        drop(second);
        assert!(
            network.lock().monitor.is_none(),
            "the last watcher stops it"
        );
    }

    #[test]
    fn a_platform_reports_the_network() {
        let dir = tempfile::tempdir().unwrap();
        let wifi = DefaultRoutes {
            ipv4: Some(iface(0, "wlan0")),
            ..DefaultRoutes::default()
        };
        let (network, mut changes, _) = Network::open(dir.path(), None, Some(wifi.clone()), None);
        let network = Arc::new(network);
        network.follow_watchers();
        assert_eq!(network.lock().current, wifi, "the platform's at the start");
        // Nothing reads the system: watchers start no monitor.
        let watch = network.egress.watch();
        assert!(network.watch_always().is_ok());
        assert!(network.lock().monitor.is_none());
        drop(watch);
        let cellular = DefaultRoutes {
            ipv4: Some(iface(0, "rmnet_data0")),
            ..DefaultRoutes::default()
        };
        network.report(cellular.clone());
        assert_eq!(changes.try_recv().unwrap(), Some(cellular.clone()));
        let before = network.egress.network_changes();
        let (previous, failure) = network.update(cellular.clone()).unwrap();
        assert_eq!((previous, failure), (wifi.clone(), None));
        assert_eq!(network.egress.network_changes(), before + 1);
        // The name tells interfaces apart when the platform has no index.
        assert_eq!(classify(&wifi, &cellular), Some(NetworkChange::Interface));
        // Without a platform, reports are ignored.
        let (system, mut changes, _) = Network::open(dir.path(), None, None, None);
        system.report(cellular);
        assert!(changes.try_recv().is_err());
    }

    /// A VPN service whose routes are more specific than its default route
    /// needs its engine's sockets bound, on each network it moves to.
    #[test]
    fn sockets_follow_the_platform_when_bound() {
        let dir = tempfile::tempdir().unwrap();
        let on = |index, name| DefaultRoutes {
            ipv4: Some(iface(index, name)),
            ..DefaultRoutes::default()
        };
        let (network, _changes, _) = Network::open(dir.path(), None, Some(on(4, "en0")), None);
        let network = Arc::new(network);
        assert_eq!(network.egress.get().interface, None);
        network.bind_sockets();
        assert_eq!(network.egress.get().interface.as_deref(), Some("en0"));
        assert_eq!(
            network.binding().unwrap().interface,
            Some((4, "en0".into()))
        );
        // The TUN inbound comes and goes without unbinding them.
        drop(network.watch_loops());
        assert!(network.egress.get().detect_loops);
        network.update(on(2, "pdp_ip0")).unwrap();
        assert_eq!(network.egress.get().interface.as_deref(), Some("pdp_ip0"));
        network.update(DefaultRoutes::default()).unwrap();
        assert_eq!(network.egress.get().interface, None);
    }

    /// Without `auto_route` nothing binds sockets, but they are recognised
    /// when they come back.
    #[test]
    fn loops_are_watched_without_a_lease() {
        let dir = tempfile::tempdir().unwrap();
        let (network, _changes, _) = Network::open(dir.path(), None, None, None);
        let network = Arc::new(network);
        let watched = RuntimeState {
            detect_loops: true,
            ..RuntimeState::default()
        };
        let first = network.watch_loops();
        let second = network.watch_loops();
        assert_eq!(network.egress.get(), watched);
        drop(first);
        assert_eq!(network.egress.get(), watched);
        drop(second);
        assert_eq!(network.egress.get(), RuntimeState::default());
    }

    /// The rules of `block_when_down` let through only what is marked, so the
    /// mark is there with and without a TUN interface to watch.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_loop_watch_keeps_the_mark_the_block_needs() {
        let dir = tempfile::tempdir().unwrap();
        let block = Arc::new(rivulet_tun::Block::open().unwrap());
        let (network, _changes, _) = Network::open(dir.path(), None, None, Some(block));
        let network = Arc::new(network);
        let marked = |detect_loops| RuntimeState {
            mark: Some(BYPASS_MARK),
            detect_loops,
            ..RuntimeState::default()
        };
        assert_eq!(network.egress.get(), marked(false));
        let watch = network.watch_loops();
        assert_eq!(network.egress.get(), marked(true));
        drop(watch);
        assert_eq!(network.egress.get(), marked(false));
    }

    #[test]
    fn lease_binds_and_releases() {
        let dir = tempfile::tempdir().unwrap();
        let (network, _changes, warnings) = Network::open(dir.path(), None, None, None);
        assert!(warnings.is_empty());
        let network = Arc::new(network);
        assert!(network.journal().is_ok());
        assert_eq!(network.egress.get(), RuntimeState::default());
        // On Linux a lease only reads the routing table, which needs no
        // privileges and changes nothing. On macOS it adds a scoped route,
        // which only the VM tests may do.
        if !cfg!(target_os = "linux") {
            return;
        }
        let lease = network.acquire(u32::MAX).unwrap();
        let second = network.acquire(u32::MAX - 1).unwrap();
        assert!(network.egress.get().detect_loops);
        let expected = rivulet_tun::default_routes(&[]).unwrap();
        assert_eq!(
            network.egress.get().interface,
            expected.interface().map(|i| i.name.clone())
        );
        assert_eq!(
            network.binding().unwrap().interface,
            expected.interface().map(|i| (i.index, i.name.clone()))
        );
        drop(lease);
        assert!(network.egress.get().detect_loops);
        drop(second);
        assert_eq!(network.egress.get(), RuntimeState::default());
        assert!(network.binding().is_none());
        // A second engine on the same state directory gets no journal.
        let (other, _, _) = Network::open(dir.path(), None, None, None);
        assert!(other.journal().is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn system_source_skips_rivulets_resolver() {
        let dir = tempfile::tempdir().unwrap();
        let conf = dir.path().join("resolv.conf");
        std::fs::write(&conf, "nameserver 192.0.2.53\n").unwrap();
        let source = TunAwareSource {
            os: OsSource {
                path: conf.clone(),
                resolved_path: dir.path().join("absent"),
            },
            ..TunAwareSource::default()
        };
        let before: SocketAddr = "192.0.2.53:53".parse().unwrap();
        assert_eq!(source.nameservers().unwrap(), [before]);
        source.replacing(vec!["172.19.0.2".parse().unwrap()]);
        // The resolver now lists only Rivulet's address: use the old one.
        std::fs::write(&conf, "nameserver 172.19.0.2\n").unwrap();
        assert_eq!(source.nameservers().unwrap(), [before]);
        // Other servers next to Rivulet's are used as they are.
        std::fs::write(&conf, "nameserver 172.19.0.2\nnameserver 198.51.100.53\n").unwrap();
        assert_eq!(
            source.nameservers().unwrap(),
            ["198.51.100.53:53".parse::<SocketAddr>().unwrap()]
        );
        source.restored();
        assert_eq!(source.nameservers().unwrap().len(), 2);
    }
}
