use crate::own::{OwnPort, OwnProtocol};
use rivulet_core::fd::{AsFd, BorrowedFd};
use rustix::io::Errno;
use socket2::{Domain, Protocol, Socket, TcpKeepalive, Type};
use std::{
    fmt, io,
    net::SocketAddr,
    sync::{
        Arc, Mutex, PoisonError, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

/// Egress settings that change while sockets are being created, such as the
/// real default interface Rivulet's own traffic must leave through while a
/// TUN interface routes everything else.
///
/// Every policy holding the same [`RuntimeEgress`] picks up a change for the
/// sockets it creates afterwards; existing sockets keep what they had.
///
/// It also carries the changes of the system's network (default routes and
/// interfaces) to long-lived sockets: whoever watches the network calls
/// [`RuntimeEgress::note_network_change`], and sockets that care hold a
/// [`NetworkWatch`] so the watching runs while they live.
#[derive(Default)]
pub struct RuntimeEgress {
    state: RwLock<RuntimeState>,
    network_changes: AtomicU64,
    watch: Mutex<Watch>,
    /// The IPv4 default route's gateway, while the network is watched.
    gateway: RwLock<Option<std::net::Ipv4Addr>>,
    clamp: RwLock<Option<ClampHook>>,
    /// The TCP connections made under it.
    pub(crate) connections: Arc<crate::forgotten::Connections>,
}

/// Makes connections to an address from now on fit a path MTU of 1280
/// (`true`) where the socket itself cannot (macOS: a host route with that
/// MTU), or lets them use the full size again (`false`). Returns whether
/// connections to the address are clamped afterwards.
pub type ClampHook = Arc<dyn Fn(std::net::IpAddr, bool) -> bool + Send + Sync>;

/// Called with `true` when the first [`NetworkWatch`] appears and `false`
/// when the last one goes.
pub type WatchHook = Arc<dyn Fn(bool) + Send + Sync>;

#[derive(Default)]
struct Watch {
    watchers: usize,
    hook: Option<WatchHook>,
}

impl fmt::Debug for RuntimeEgress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuntimeEgress")
            .field("state", &self.get())
            .field("network_changes", &self.network_changes())
            .finish_non_exhaustive()
    }
}

/// Keeps the system's network watched (see [`RuntimeEgress::watch`]) until
/// dropped.
pub struct NetworkWatch(Arc<RuntimeEgress>);

impl fmt::Debug for NetworkWatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NetworkWatch")
    }
}

impl Drop for NetworkWatch {
    fn drop(&mut self) {
        let mut watch = self.0.watch.lock().unwrap_or_else(PoisonError::into_inner);
        watch.watchers = watch.watchers.saturating_sub(1);
        if watch.watchers == 0
            && let Some(hook) = &watch.hook
        {
            hook(false);
        }
    }
}

/// The current values of a [`RuntimeEgress`].
#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
pub struct RuntimeState {
    /// Interface to bind when the policy names none itself.
    pub interface: Option<String>,
    /// Linux packet mark to set when the policy sets none itself.
    pub mark: Option<u32>,
    /// Register the ports of new sockets so a TUN inbound can recognise
    /// them coming back (see [`is_own`](crate::is_own)).
    pub detect_loops: bool,
}

impl RuntimeEgress {
    /// Replaces the state for sockets created from now on.
    pub fn set(&self, state: RuntimeState) {
        *self.state.write().unwrap_or_else(PoisonError::into_inner) = state;
    }
    /// The current state.
    pub fn get(&self) -> RuntimeState {
        self.state
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
    /// Records that the system's network changed.
    pub fn note_network_change(&self) {
        self.network_changes.fetch_add(1, Ordering::Relaxed);
    }
    /// How many network changes were recorded.
    pub fn network_changes(&self) -> u64 {
        self.network_changes.load(Ordering::Relaxed)
    }
    /// Records the IPv4 default route's gateway (from the default route
    /// monitor), for [`DirectUdp::gateway`](rivulet_core::component::DirectUdp::gateway).
    pub fn set_gateway(&self, gateway: Option<std::net::Ipv4Addr>) {
        *self.gateway.write().unwrap_or_else(PoisonError::into_inner) = gateway;
    }
    /// The IPv4 default route's gateway, when known.
    pub fn gateway(&self) -> Option<std::net::Ipv4Addr> {
        *self.gateway.read().unwrap_or_else(PoisonError::into_inner)
    }
    /// Sets or removes what clamps connections where sockets cannot be
    /// clamped themselves (see [`crate::mtu`]).
    pub fn set_clamp_hook(&self, hook: Option<ClampHook>) {
        crate::mtu::set_clamp_routes(hook.is_some());
        *self.clamp.write().unwrap_or_else(PoisonError::into_inner) = hook;
    }
    /// Asks the clamp hook to clamp connections to `ip`, or to stop;
    /// returns whether they are clamped (false without a hook).
    pub fn clamp(&self, ip: std::net::IpAddr, on: bool) -> bool {
        let hook = self
            .clamp
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        hook.is_some_and(|hook| hook(ip, on))
    }
    /// Sets what starts and stops watching the network. It is called with
    /// the watch lock held and must not create or drop a [`NetworkWatch`].
    pub fn set_watch_hook(&self, hook: WatchHook) {
        let mut watch = self.watch.lock().unwrap_or_else(PoisonError::into_inner);
        if watch.watchers > 0 {
            hook(true);
        }
        watch.hook = Some(hook);
    }
    /// Asks for the network to be watched while the result lives.
    pub fn watch(self: &Arc<Self>) -> NetworkWatch {
        let mut watch = self.watch.lock().unwrap_or_else(PoisonError::into_inner);
        watch.watchers += 1;
        if watch.watchers == 1
            && let Some(hook) = &watch.hook
        {
            hook(true);
        }
        NetworkWatch(self.clone())
    }
}

/// Called with a live, unconnected socket. Return an error to abort dialing.
pub type ProtectSocket = Arc<dyn Fn(BorrowedFd<'_>) -> io::Result<()> + Send + Sync>;

/// Told of an address a dialer reaches with a socket of its own: before each
/// TCP connection attempt, and when the system refuses to send a datagram.
/// A system that keeps an app off the local network drops the first without
/// a word (the attempt only times out, often after the client gave up) and
/// refuses the second. It must not block.
pub type ReachHook = Arc<dyn Fn(SocketAddr) + Send + Sync>;

/// Tells the engine that opened the socket that a transport gave up
/// batched I/O.
pub type SocketWarning = Arc<dyn Fn(rivulet_core::component::BatchFallback) + Send + Sync>;

/// Publishes one recovery event for an invalidated socket generation.
pub type SocketFailure = Arc<dyn Fn(&'static str) + Send + Sync>;

/// Per-socket settings applied before bind or connect.
#[derive(Clone)]
pub struct EgressPolicy {
    /// Reports endpoint-owned paths separately from the flows carried in them.
    pub observe_peer: Option<rivulet_core::component::ObservePeer>,
    /// Outgoing interface name.
    pub interface: Option<String>,
    /// Linux packet mark for policy routing.
    #[cfg(target_os = "linux")]
    pub mark: Option<u32>,
    /// Optional platform VPN protection hook.
    pub protect: Option<ProtectSocket>,
    /// Optional hook for what the policy's dialers reach ([`ReachHook`]).
    pub reach: Option<ReachHook>,
    /// Optional sink for transports using this policy that give up batched
    /// I/O.
    pub warn: Option<SocketWarning>,
    /// Receives permanent socket failures.
    pub failure: Option<SocketFailure>,
    /// Settings that change at runtime; the static `interface` and `mark`
    /// take precedence over them.
    pub runtime: Option<Arc<RuntimeEgress>>,
    /// Disable Nagle's algorithm. Enabled by default.
    pub tcp_nodelay: bool,
    /// TCP idle time before keepalive probes.
    pub keepalive: Option<Duration>,
    /// Requested kernel send buffer size in bytes.
    pub send_buffer: Option<usize>,
    /// Requested kernel receive buffer size in bytes.
    pub recv_buffer: Option<usize>,
}

impl Default for EgressPolicy {
    fn default() -> Self {
        Self {
            interface: None,
            #[cfg(target_os = "linux")]
            mark: None,
            protect: None,
            reach: None,
            warn: None,
            failure: None,
            runtime: None,
            observe_peer: None,
            tcp_nodelay: true,
            keepalive: None,
            send_buffer: None,
            recv_buffer: None,
        }
    }
}

impl fmt::Debug for EgressPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut fields = f.debug_struct("EgressPolicy");
        #[cfg(target_os = "linux")]
        fields.field("mark", &self.mark);
        fields
            .field("interface", &self.interface)
            .field("protect", &self.protect.is_some())
            .field("runtime", &self.runtime.as_ref().map(|r| r.get()))
            .field("tcp_nodelay", &self.tcp_nodelay)
            .field("keepalive", &self.keepalive)
            .field("send_buffer", &self.send_buffer)
            .field("recv_buffer", &self.recv_buffer)
            .finish()
    }
}

impl EgressPolicy {
    /// Creates a socket under the policy. With a runtime state that detects
    /// loops, the socket is also bound to an ephemeral port and the port is
    /// registered for as long as the returned guard lives.
    ///
    /// The runtime interface is not bound for a loopback `peer`: loopback
    /// traffic never enters a TUN interface, and a socket bound to a physical
    /// interface cannot reach it.
    pub(crate) fn socket(
        &self,
        domain: Domain,
        protocol: Protocol,
        peer: Option<std::net::IpAddr>,
    ) -> io::Result<Option<(Socket, Option<OwnPort>)>> {
        self.socket_on(domain, protocol, peer, 0)
    }

    /// Whether a socket for a loopback peer differs from one for any other
    /// peer: the runtime interface would be bound now, which
    /// [`EgressPolicy::socket`] leaves out for loopback. A socket created
    /// without knowing its peers (a UDP session's) then cannot reach
    /// loopback.
    pub(crate) fn binds_runtime_interface(&self, runtime: &RuntimeState) -> bool {
        self.interface.is_none() && runtime.interface.is_some()
    }

    /// [`EgressPolicy::socket`], binding `port` when it binds.
    fn socket_on(
        &self,
        domain: Domain,
        protocol: Protocol,
        peer: Option<std::net::IpAddr>,
        port: u16,
    ) -> io::Result<Option<(Socket, Option<OwnPort>)>> {
        let mut runtime = self.runtime.as_ref().map(|r| r.get()).unwrap_or_default();
        let loopback = peer.is_some_and(|p| p.is_loopback());
        if loopback {
            runtime.interface = None;
        }
        let made = self.socket_in(domain, protocol, port, &runtime)?;
        #[cfg(windows)]
        if loopback
            && protocol == Protocol::TCP
            && let Some((socket, _)) = &made
        {
            rivulet_windows::socket::fail_at_first_refusal(socket.as_fd())?;
        }
        Ok(made)
    }

    pub(crate) fn socket_in(
        &self,
        domain: Domain,
        protocol: Protocol,
        port: u16,
        runtime: &RuntimeState,
    ) -> io::Result<Option<(Socket, Option<OwnPort>)>> {
        let Some(socket) = self.socket_with(domain, protocol, runtime)? else {
            return Ok(None);
        };
        let own = if runtime.detect_loops {
            let any: SocketAddr = if domain == Domain::IPV6 {
                socket.set_only_v6(true)?;
                ([0u16; 8], port).into()
            } else {
                ([0u8; 4], port).into()
            };
            socket.bind(&any.into())?;
            let local = socket
                .local_addr()?
                .as_socket()
                .ok_or_else(|| io::Error::from(io::ErrorKind::AddrNotAvailable))?;
            let kind = if protocol == Protocol::TCP {
                OwnProtocol::Tcp
            } else {
                OwnProtocol::Udp
            };
            Some(OwnPort::register(kind, local))
        } else {
            None
        };
        Ok(Some((socket, own)))
    }

    /// A UDP socket of one family under the policy, bound to `port` (0 for
    /// an ephemeral one) of the wildcard address, and its loop registration
    /// (when the runtime state detects loops) to keep with it. `None` when
    /// the system lacks the family.
    pub fn udp_socket(
        &self,
        ipv6: bool,
        port: u16,
    ) -> io::Result<Option<(std::net::UdpSocket, Option<OwnPort>)>> {
        self.bound_udp(ipv6, port, None)
    }

    fn bound_udp(
        &self,
        ipv6: bool,
        port: u16,
        peer: Option<std::net::IpAddr>,
    ) -> io::Result<Option<(std::net::UdpSocket, Option<OwnPort>)>> {
        let domain = if ipv6 { Domain::IPV6 } else { Domain::IPV4 };
        let Some((socket, own)) = self.socket_on(domain, Protocol::UDP, peer, port)? else {
            return Ok(None);
        };
        if own.is_none() {
            // Not bound yet: only loop detection binds first.
            let any: SocketAddr = if ipv6 {
                socket.set_only_v6(true)?;
                ([0u16; 8], port).into()
            } else {
                ([0u8; 4], port).into()
            };
            socket.bind(&any.into())?;
        }
        Ok(Some((socket.into(), own)))
    }

    pub(crate) fn socket_with(
        &self,
        domain: Domain,
        protocol: Protocol,
        runtime: &RuntimeState,
    ) -> io::Result<Option<Socket>> {
        let tcp = protocol == Protocol::TCP;
        // Only socket creation can signal an unavailable family. Policy and
        // protection failures must propagate, even if they use the same errno.
        let socket = match Socket::new(
            domain,
            if tcp { Type::STREAM } else { Type::DGRAM },
            Some(protocol),
        ) {
            Err(e) if Errno::from_io_error(&e) == Some(Errno::AFNOSUPPORT) => return Ok(None),
            result => result?,
        };
        self.configure(socket, domain, tcp, runtime).map(Some)
    }

    /// An ICMP socket of one family under the policy (bound to the real
    /// interface, marked, protected), for echo requests: an unprivileged
    /// datagram socket where the system allows it, a raw one otherwise
    /// (which needs root). Returns it and whether it is raw; `None` when
    /// the system lacks the family.
    pub(crate) fn icmp_socket(&self, ipv6: bool) -> io::Result<Option<(Socket, bool)>> {
        let (domain, protocol) = if ipv6 {
            (Domain::IPV6, Protocol::ICMPV6)
        } else {
            (Domain::IPV4, Protocol::ICMPV4)
        };
        let (socket, raw) = match Socket::new(domain, Type::DGRAM, Some(protocol)) {
            Ok(socket) => (socket, false),
            Err(e) if Errno::from_io_error(&e) == Some(Errno::AFNOSUPPORT) => return Ok(None),
            // Linux allows datagram ICMP sockets only to the groups in
            // `net.ipv4.ping_group_range`; root can open a raw one. Windows
            // only has raw ones, for administrators.
            Err(e) if needs_raw_icmp(&e) => (Socket::new(domain, Type::RAW, Some(protocol))?, true),
            Err(e) => return Err(e),
        };
        let runtime = self.runtime.as_ref().map(|r| r.get()).unwrap_or_default();
        Ok(Some((
            self.configure(socket, domain, false, &runtime)?,
            raw,
        )))
    }

    /// The interface and mark new sockets get now: sockets opened under
    /// the same binding are interchangeable.
    pub(crate) fn binding(&self) -> (Option<String>, Option<u32>) {
        let runtime = self.runtime.as_ref().map(|r| r.get()).unwrap_or_default();
        let interface = self.interface.clone().or(runtime.interface);
        #[cfg(target_os = "linux")]
        let mark = self.mark.or(runtime.mark);
        #[cfg(not(target_os = "linux"))]
        let mark = runtime.mark;
        (interface, mark)
    }

    /// A raw socket for IP `protocol` under the policy (needs root, or
    /// `CAP_NET_RAW` on Linux). `None` when the system lacks the family.
    pub(crate) fn raw_socket(&self, ipv6: bool, protocol: u8) -> io::Result<Option<Socket>> {
        let domain = if ipv6 { Domain::IPV6 } else { Domain::IPV4 };
        let socket = match Socket::new(domain, Type::RAW, Some(Protocol::from(i32::from(protocol))))
        {
            Ok(socket) => socket,
            Err(e) if Errno::from_io_error(&e) == Some(Errno::AFNOSUPPORT) => return Ok(None),
            Err(e) => return Err(e),
        };
        let runtime = self.runtime.as_ref().map(|r| r.get()).unwrap_or_default();
        Ok(Some(self.configure(socket, domain, false, &runtime)?))
    }

    /// Applies the policy to a new socket.
    #[cfg_attr(not(any(target_vendor = "apple", windows)), allow(unused_variables))]
    fn configure(
        &self,
        socket: Socket,
        domain: Domain,
        tcp: bool,
        runtime: &RuntimeState,
    ) -> io::Result<Socket> {
        socket.set_nonblocking(true)?;
        if let Some(name) = self.interface.as_ref().or(runtime.interface.as_ref()) {
            if name.is_empty() || name.as_bytes().contains(&0) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "invalid interface name",
                ));
            }
            #[cfg(target_os = "linux")]
            socket.bind_device(Some(name.as_bytes()))?;
            #[cfg(target_vendor = "apple")]
            {
                let name = std::ffi::CString::new(name.as_str())?;
                // SAFETY: name is a live NUL-terminated string for this call.
                let index = unsafe { libc::if_nametoindex(name.as_ptr()) };
                let index =
                    std::num::NonZeroU32::new(index).ok_or_else(io::Error::last_os_error)?;
                if domain == Domain::IPV4 {
                    socket.bind_device_by_index_v4(Some(index))?;
                } else {
                    socket.bind_device_by_index_v6(Some(index))?;
                }
            }
            #[cfg(windows)]
            {
                let index = rivulet_windows::net::index_of(name)
                    .ok_or_else(|| io::Error::from(Errno::NETDOWN))?;
                rivulet_windows::socket::bind_interface(
                    socket.as_fd(),
                    domain == Domain::IPV6,
                    index,
                )?;
            }
            #[cfg(not(any(target_os = "linux", target_vendor = "apple", windows)))]
            return Err(io::ErrorKind::Unsupported.into());
        }
        #[cfg(target_os = "linux")]
        if let Some(mark) = self.mark.or(runtime.mark) {
            socket.set_mark(mark)?;
        }
        #[cfg(windows)]
        if !tcp {
            rivulet_windows::socket::ignore_unreachable_peers(socket.as_fd())?;
        }
        if tcp {
            socket.set_tcp_nodelay(self.tcp_nodelay)?;
            if let Some(time) = self.keepalive {
                socket.set_tcp_keepalive(&TcpKeepalive::new().with_time(time))?;
            }
        }
        if let Some(size) = self.send_buffer {
            socket.set_send_buffer_size(size)?;
        }
        if let Some(size) = self.recv_buffer {
            socket.set_recv_buffer_size(size)?;
        }
        if let Some(protect) = &self.protect {
            protect(socket.as_fd())?;
        }
        Ok(socket)
    }
}

/// Whether opening a datagram ICMP socket failed because only a raw one
/// will do.
fn needs_raw_icmp(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::PermissionDenied
        || (cfg!(windows)
            && matches!(
                Errno::from_io_error(error),
                Some(Errno::PROTONOSUPPORT | Errno::PROTOTYPE | Errno::SOCKTNOSUPPORT)
            ))
}

impl rivulet_core::component::DirectUdp for EgressPolicy {
    fn observe_peer(
        &self,
        target: &rivulet_core::addr::Target,
        purpose: &'static str,
    ) -> Option<rivulet_core::component::PeerObservation> {
        self.observe_peer.as_ref()?(target, purpose)
    }
    fn bind(
        &self,
        ipv6: bool,
        port: u16,
    ) -> io::Result<Option<rivulet_core::component::DirectSocket>> {
        let Some((socket, own)) = self.udp_socket(ipv6, port)? else {
            return Ok(None);
        };
        Ok(Some(self.guard_udp(socket, own)))
    }
    fn bind_for_peer(
        &self,
        peer: SocketAddr,
    ) -> io::Result<Option<rivulet_core::component::DirectSocket>> {
        Ok(self
            .bound_udp(peer.is_ipv6(), 0, Some(peer.ip()))?
            .map(|(socket, own)| self.guard_udp(socket, own)))
    }
    fn socket_failed(&self, role: &'static str) {
        if let Some(failure) = &self.failure {
            failure(role);
        }
    }
    fn batch_disabled(&self, fallback: rivulet_core::component::BatchFallback) {
        if let Some(warn) = &self.warn {
            warn(fallback);
        }
    }
    fn generation(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::hash::DefaultHasher::new();
        self.runtime
            .as_ref()
            .map(|r| (r.get(), r.network_changes()))
            .hash(&mut hasher);
        hasher.finish()
    }
    fn gateway(&self) -> Option<std::net::Ipv4Addr> {
        self.runtime.as_ref().and_then(|r| r.gateway())
    }
    fn protect(&self, socket: BorrowedFd<'_>) -> io::Result<()> {
        match &self.protect {
            Some(protect) => protect(socket),
            None => Ok(()),
        }
    }
    fn local_addresses(&self) -> Vec<std::net::IpAddr> {
        let runtime = self.runtime.as_ref().map(|r| r.get()).unwrap_or_default();
        // Sockets bound to an interface reach only its networks.
        let only = self.interface.as_ref().or(runtime.interface.as_ref());
        let mut addresses: Vec<std::net::IpAddr> = crate::ifaddrs::interface_addresses()
            .unwrap_or_default()
            .into_iter()
            .filter(|a| a.up && !a.loopback && crate::ifaddrs::reachable(a.ip))
            .filter(|a| only.is_none_or(|name| *name == a.interface))
            .map(|a| a.ip)
            .collect();
        addresses.sort();
        addresses.dedup();
        addresses
    }
}

impl EgressPolicy {
    fn guard_udp(
        &self,
        socket: std::net::UdpSocket,
        own: Option<OwnPort>,
    ) -> rivulet_core::component::DirectSocket {
        let watch = self.runtime.as_ref().map(RuntimeEgress::watch);
        rivulet_core::component::DirectSocket {
            socket,
            guard: Some(Box::new((own, watch))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loopback() -> String {
        #[cfg(windows)]
        return rivulet_windows::net::name_of(1).unwrap();
        #[cfg(target_vendor = "apple")]
        return "lo0".to_owned();
        #[cfg(target_os = "linux")]
        return "lo".to_owned();
    }

    #[test]
    fn applies_socket_options_before_protection() {
        let policy = EgressPolicy {
            interface: Some(loopback()),
            keepalive: Some(Duration::from_secs(42)),
            send_buffer: Some(16384),
            recv_buffer: Some(16384),
            protect: Some(Arc::new(|fd| {
                let socket = socket2::SockRef::from(&fd);
                assert!(socket.peer_addr().is_err());
                assert!(socket.tcp_nodelay()?);
                assert!(socket.keepalive()?);
                #[cfg(unix)]
                assert_eq!(socket.tcp_keepalive_time()?, Duration::from_secs(42));
                assert!(socket.send_buffer_size()? >= 16384 && socket.recv_buffer_size()? >= 16384);
                #[cfg(target_vendor = "apple")]
                assert!(socket.device_index_v4()?.is_some());
                #[cfg(target_os = "linux")]
                assert_eq!(socket.device()?.as_deref(), Some(b"lo".as_slice()));
                Ok(())
            })),
            ..Default::default()
        };
        policy
            .socket(Domain::IPV4, Protocol::TCP, None)
            .unwrap()
            .unwrap();
    }

    #[test]
    fn direct_sockets_take_a_port_and_follow_changes() {
        use rivulet_core::component::DirectUdp;
        use std::sync::atomic::AtomicUsize;
        let runtime = Arc::new(RuntimeEgress::default());
        let running = Arc::new(AtomicUsize::new(0));
        let seen = running.clone();
        runtime.set_watch_hook(Arc::new(move |on| {
            if on {
                seen.fetch_add(1, Ordering::SeqCst);
            } else {
                seen.fetch_sub(1, Ordering::SeqCst);
            }
        }));
        let policy = EgressPolicy {
            runtime: Some(runtime.clone()),
            ..Default::default()
        };
        let port = std::net::UdpSocket::bind("0.0.0.0:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let bound = policy.bind(false, port).unwrap().unwrap();
        assert_eq!(bound.socket.local_addr().unwrap().port(), port);
        assert_eq!(running.load(Ordering::SeqCst), 1, "watched while open");
        let generation = policy.generation();
        runtime.note_network_change();
        assert_ne!(policy.generation(), generation);
        drop(bound);
        assert_eq!(running.load(Ordering::SeqCst), 0);
        // With loop detection the fixed port is the one registered.
        runtime.set(RuntimeState {
            detect_loops: true,
            ..RuntimeState::default()
        });
        let bound = policy.bind(false, port).unwrap().unwrap();
        assert_eq!(bound.socket.local_addr().unwrap().port(), port);
        assert!(crate::is_own(
            OwnProtocol::Udp,
            SocketAddr::from(([10, 0, 0, 1], port))
        ));
        assert!(policy.local_addresses().iter().all(|ip| !ip.is_loopback()));
    }

    #[test]
    fn runtime_state_applies_to_new_sockets() {
        let runtime = Arc::new(RuntimeEgress::default());
        let policy = EgressPolicy {
            runtime: Some(runtime.clone()),
            ..Default::default()
        };
        let (socket, own) = policy
            .socket(Domain::IPV4, Protocol::UDP, None)
            .unwrap()
            .unwrap();
        assert!(own.is_none());
        // Windows has no address at all to report before the bind.
        assert!(
            socket
                .local_addr()
                .ok()
                .and_then(|a| a.as_socket())
                .is_none_or(|a| a.port() == 0)
        );
        runtime.set(RuntimeState {
            interface: Some(loopback()),
            mark: None,
            detect_loops: true,
        });
        let (socket, own) = policy
            .socket(Domain::IPV4, Protocol::UDP, None)
            .unwrap()
            .unwrap();
        let local = socket.local_addr().unwrap().as_socket().unwrap();
        assert_ne!(local.port(), 0);
        assert!(own.is_some());
        let seen = SocketAddr::from(([172, 19, 0, 1], local.port()));
        assert!(crate::is_own(OwnProtocol::Udp, seen));
        #[cfg(target_vendor = "apple")]
        assert!(socket.device_index_v4().unwrap().is_some());
        #[cfg(target_os = "linux")]
        assert_eq!(socket.device().unwrap().as_deref(), Some(b"lo".as_slice()));
        drop(own);
        assert!(!crate::is_own(OwnProtocol::Udp, seen));
        // Loopback peers are never bound to the interface.
        let (socket, _) = policy
            .socket(Domain::IPV4, Protocol::TCP, Some([127, 0, 0, 1].into()))
            .unwrap()
            .unwrap();
        #[cfg(target_vendor = "apple")]
        assert!(socket.device_index_v4().unwrap().is_none());
        #[cfg(target_os = "linux")]
        assert!(socket.device().unwrap().is_none());
        drop(socket);
        runtime.set(RuntimeState::default());
        let (_, own) = policy
            .socket(Domain::IPV4, Protocol::UDP, None)
            .unwrap()
            .unwrap();
        assert!(own.is_none());
    }
}
