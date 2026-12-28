//! Port mapping on the home router, so peers can reach the direct UDP socket
//! from outside even through a NAT that would not let them: NAT-PMP (RFC
//! 6886), PCP (RFC 6887) and UPnP IGD, as Tailscale's `net/portmapper`
//! (Copyright (c) Tailscale Inc & contributors, BSD-3-Clause) does it.
//!
//! - **Probe** (with each netcheck): to the default route's gateway (a
//!   private IPv4 address), a NAT-PMP external address request, a PCP
//!   announce and SSDP searches (to the gateway and to the multicast
//!   group), answers read for 250 ms. A service seen in the last ten minutes
//!   is not asked again. Unlike Go's client, SSDP answers are still taken
//!   for 2.5 s (routers may wait up to the search's MX of 2 s); a late one
//!   makes the node probe again.
//! - **Mapping** (when the endpoints are determined): PCP when only PCP was
//!   seen recently, else NAT-PMP (asking for the external address too),
//!   for two hours, renewed after one; no answer within 250 ms, or no
//!   NAT-PMP or PCP seen in a probe of the last five seconds, falls back to
//!   UPnP: the root device of each SSDP answer (pointed at the gateway),
//!   its WAN connection service (WANIPConnection 2 and 1, WANPPPConnection,
//!   the `dslforum` ones; the connected one with a public address first),
//!   `AddAnyPortMapping` or `AddPortMapping` (again without a lease when the
//!   router only takes permanent ones).
//! - The external address and port become a `portmapped` endpoint. A new
//!   gateway, local address or port releases the mapping (NAT-PMP and PCP
//!   with a zero lifetime, UPnP with `DeletePortMapping`); a network change
//!   forgets it; an epoch going back (the router restarted) drops it.
use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use rivulet_core::{
    addr::Target,
    buf::BufPool,
    component::{Dialer, DirectUdp},
    flow::{FlowContext, Network},
    generation::Generation,
    tag::Tag,
};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4},
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::net::UdpSocket;

/// The engine's direct outbound, for UPnP's HTTP to the router.
pub(crate) type LanDialer = Arc<RwLock<Arc<dyn Dialer>>>;

const PXP_PORT: u16 = 5351;
const SSDP_PORT: u16 = 1900;
const SSDP_GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 250);
/// How long the router has to answer NAT-PMP, PCP and SSDP.
const SERVICE_TIMEOUT: Duration = Duration::from_millis(250);
/// How long SSDP answers are still taken after that: the search's MX of
/// 2 s, and a little.
const LATE_SSDP: Duration = Duration::from_millis(2500);
/// A service seen this recently is taken to be there still.
const TRUST_SEEN: Duration = Duration::from_secs(600);
/// The mapping lifetime asked for, as RFC 6886 recommends.
const LIFETIME_SECS: u32 = 7200;
/// Making a mapping takes at most this long.
const CREATE_TIMEOUT: Duration = Duration::from_secs(5);
/// Fetching a UPnP root device takes at most this long.
const UPNP_TIMEOUT: Duration = Duration::from_secs(3);
/// The description routers show for the mapping.
const DESCRIPTION: &str = "tailscale-portmap";

const PMP_VERSION: u8 = 0;
const PMP_OP_PUBLIC: u8 = 0;
const PMP_OP_MAP_UDP: u8 = 1;
const PCP_VERSION: u8 = 2;
const PCP_OP_ANNOUNCE: u8 = 0;
const PCP_OP_MAP: u8 = 1;
const OP_REPLY: u8 = 0x80;
const PCP_UDP: u8 = 17;

const SSDP_ALL: &[u8] = b"M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nST: ssdp:all\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\n\r\n";
const SSDP_IGD: &[u8] = b"M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nST: urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\n\r\n";

/// The WAN connection services, in the order they are preferred.
const UPNP_SERVICES: [&str; 5] = [
    "urn:schemas-upnp-org:service:WANIPConnection:2",
    "urn:schemas-upnp-org:service:WANIPConnection:1",
    "urn:schemas-upnp-org:service:WANPPPConnection:1",
    "urn:dslforum-org:service:WANPPPConnection:1",
    "urn:dslforum-org:service:WANIPConnection:1",
];

/// Which port mapping services answered a probe.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ProbeResult {
    pub(crate) upnp: bool,
    pub(crate) pmp: bool,
    pub(crate) pcp: bool,
}

/// A UPnP service that can map ports.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Service {
    kind: String,
    /// Where its control URL points.
    host: SocketAddr,
    path: String,
}

#[derive(Clone, Debug)]
enum Kind {
    Pmp { epoch: u32 },
    Pcp { epoch: u32, nonce: [u8; 12] },
    Upnp { service: Service },
}

#[derive(Clone, Debug)]
struct Mapping {
    kind: Kind,
    gateway: Ipv4Addr,
    internal: SocketAddrV4,
    external: SocketAddrV4,
    renew_after: Instant,
    good_until: Instant,
}

impl Mapping {
    fn name(&self) -> &'static str {
        match self.kind {
            Kind::Pmp { .. } => "nat-pmp",
            Kind::Pcp { .. } => "pcp",
            Kind::Upnp { .. } => "upnp",
        }
    }
}

/// An SSDP answer.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Ssdp {
    usn: String,
    location: String,
    server: String,
}

#[derive(Default)]
struct State {
    gateway: Option<Ipv4Addr>,
    my_ip: Option<Ipv4Addr>,
    local_port: u16,
    mapping: Option<Mapping>,
    pmp_public: Option<(Ipv4Addr, Instant)>,
    pmp_epoch: u32,
    pcp_seen: Option<Instant>,
    pcp_epoch: u32,
    upnp_seen: Option<Instant>,
    upnp: Vec<Ssdp>,
    last_probe: Option<Instant>,
    creating: bool,
    closed: bool,
}

impl State {
    fn recent(at: Option<Instant>, now: Instant) -> bool {
        at.is_some_and(|at| now.duration_since(at) < TRUST_SEEN)
    }
    fn saw_pmp(&self, now: Instant) -> bool {
        Self::recent(self.pmp_public.map(|p| p.1), now)
    }
    fn saw_pcp(&self, now: Instant) -> bool {
        Self::recent(self.pcp_seen, now)
    }
    fn saw_upnp(&self, now: Instant) -> bool {
        Self::recent(self.upnp_seen, now)
    }
    /// Forgets the mapping and what was seen; the caller releases the
    /// mapping it returns, when it should.
    fn invalidate(&mut self) -> Option<Mapping> {
        self.pmp_public = None;
        self.pmp_epoch = 0;
        self.pcp_seen = None;
        self.pcp_epoch = 0;
        self.upnp_seen = None;
        self.upnp.clear();
        self.mapping.take()
    }
}

/// The port mapper of one node's direct socket.
pub(crate) struct PortMapper {
    binder: Arc<dyn DirectUdp>,
    lan: Option<LanDialer>,
    tag: Tag,
    pool: BufPool,
    state: Mutex<State>,
    /// A new mapping (or none any more) since the last look.
    changed: AtomicBool,
    /// Wakes the data task when `changed` is set.
    wake: tokio::sync::Notify,
    /// The control server turned UPnP off (`debug-disable-upnp`).
    disable_upnp: AtomicBool,
    /// The gateway and ports to use instead, for tests.
    test: Option<(Ipv4Addr, u16, u16)>,
}

impl std::fmt::Debug for PortMapper {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PortMapper").finish_non_exhaustive()
    }
}

impl PortMapper {
    pub(crate) fn new(binder: Arc<dyn DirectUdp>, lan: Option<LanDialer>, tag: Tag) -> Arc<Self> {
        Arc::new(Self {
            binder,
            lan,
            tag,
            pool: BufPool::new(1 << 16),
            state: Mutex::default(),
            changed: AtomicBool::new(false),
            wake: tokio::sync::Notify::new(),
            disable_upnp: AtomicBool::new(false),
            test: None,
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn ports(&self) -> (u16, u16) {
        self.test.map_or((PXP_PORT, SSDP_PORT), |t| (t.1, t.2))
    }

    /// Leaves UPnP out, as the node capability `debug-disable-upnp` asks.
    pub(crate) fn set_disable_upnp(&self, disable: bool) {
        self.disable_upnp.store(disable, Ordering::Relaxed);
    }

    /// Whether the mapping changed since the last call.
    pub(crate) fn take_changed(&self) -> bool {
        self.changed.swap(false, Ordering::Relaxed)
    }

    /// Notes a change and wakes whoever waits in [`PortMapper::changed`].
    fn mark_changed(&self) {
        self.changed.store(true, Ordering::Relaxed);
        self.wake.notify_one();
    }

    /// Waits until the mapping may have changed (see
    /// [`PortMapper::take_changed`]), so the data task need not look for it
    /// on a timer. A change made while nobody waited ends the next wait at
    /// once.
    pub(crate) async fn changed(&self) {
        self.wake.notified().await;
    }

    /// Maps `port` from now on (the direct socket's IPv4 port).
    pub(crate) fn set_local_port(self: &Arc<Self>, port: u16) {
        let old = {
            let mut state = self.lock();
            if state.local_port == port {
                return;
            }
            state.local_port = port;
            state.invalidate()
        };
        self.release(old);
    }

    /// The network changed: the mapping and what was seen are forgotten
    /// (the router may be another one).
    pub(crate) fn network_changed(&self) {
        let mut state = self.lock();
        if state.invalidate().is_some() {
            self.mark_changed();
        }
    }

    /// Releases the mapping for good.
    pub(crate) fn close(self: &Arc<Self>) {
        let old = {
            let mut state = self.lock();
            state.closed = true;
            state.invalidate()
        };
        self.release(old);
    }

    /// The mapping's external address when there is a valid one; starts
    /// making one when there is none or it is due for renewal (Go's
    /// `GetCachedMappingOrStartCreatingOne`).
    pub(crate) fn mapped(self: &Arc<Self>) -> Option<SocketAddr> {
        let now = Instant::now();
        let mut state = self.lock();
        let current = state
            .mapping
            .as_ref()
            .filter(|m| now < m.good_until)
            .map(|m| (SocketAddr::V4(m.external), now >= m.renew_after));
        let start = current.is_none_or(|(_, due)| due);
        if start && !state.creating && !state.closed && state.local_port != 0 {
            state.creating = true;
            let mapper = self.clone();
            tokio::spawn(async move {
                let before = mapper
                    .lock()
                    .mapping
                    .as_ref()
                    .map(|m| SocketAddr::V4(m.external));
                let made = tokio::time::timeout(CREATE_TIMEOUT, mapper.create())
                    .await
                    .unwrap_or(None);
                let mut state = mapper.lock();
                state.creating = false;
                if made.is_some() && made != before {
                    mapper.mark_changed();
                }
            });
        }
        current.map(|c| c.0)
    }

    /// The protocol of the valid mapping: `nat-pmp`, `pcp` or `upnp`.
    pub(crate) fn kind(&self) -> Option<&'static str> {
        let now = Instant::now();
        let state = self.lock();
        let mapping = state.mapping.as_ref().filter(|m| now < m.good_until)?;
        Some(mapping.name())
    }

    /// The gateway (a private IPv4 address) and this machine's address
    /// towards it. A change releases the mapping.
    fn gateway_and_ip(self: &Arc<Self>) -> Option<(Ipv4Addr, Ipv4Addr)> {
        let found = match self.test {
            Some((gateway, _, _)) => Some((gateway, Ipv4Addr::LOCALHOST)),
            None => self
                .binder
                .gateway()
                .filter(Ipv4Addr::is_private)
                .and_then(|gw| {
                    let bound = self.binder.bind(false, 0).ok()??;
                    bound.socket.connect((gw, PXP_PORT)).ok()?;
                    match bound.socket.local_addr().ok()?.ip() {
                        IpAddr::V4(ip) if !ip.is_unspecified() => Some((gw, ip)),
                        _ => None,
                    }
                }),
        };
        let old = {
            let mut state = self.lock();
            let (gw, ip) = (found.map(|f| f.0), found.map(|f| f.1));
            if state.gateway != gw || state.my_ip != ip {
                state.gateway = gw;
                state.my_ip = ip;
                state.invalidate()
            } else {
                None
            }
        };
        self.release(old);
        found
    }

    /// A UDP socket towards the router, with what keeps it registered.
    fn socket(&self) -> io::Result<(UdpSocket, Option<Box<dyn std::any::Any + Send + Sync>>)> {
        if self.test.is_some() {
            let socket = rivulet_transport::bind_udp((Ipv4Addr::LOCALHOST, 0).into())?;
            return Ok((UdpSocket::from_std(socket)?, None));
        }
        let bound = self
            .binder
            .bind(false, 0)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "no IPv4 socket"))?;
        bound.socket.set_nonblocking(true)?;
        Ok((UdpSocket::from_std(bound.socket)?, bound.guard))
    }

    /// Asks which services the router has (Go's `Probe`).
    pub(crate) async fn probe(self: &Arc<Self>) -> Option<ProbeResult> {
        let (gw, my_ip) = self.gateway_and_ip()?;
        let (pxp_port, ssdp_port) = self.ports();
        let pxp = SocketAddr::from((gw, pxp_port));
        let (socket, guard) = self.socket().ok()?;
        let now = Instant::now();
        let mut result = ProbeResult::default();
        {
            let state = self.lock();
            result.pmp = state.saw_pmp(now);
            result.pcp = state.saw_pcp(now);
            result.upnp = state.saw_upnp(now);
        }
        if !result.pmp {
            let _ = socket.send_to(&[PMP_VERSION, PMP_OP_PUBLIC], pxp).await;
        }
        if !result.pcp {
            let _ = socket.send_to(&pcp_announce(my_ip), pxp).await;
        }
        let no_upnp = self.disable_upnp.load(Ordering::Relaxed);
        if no_upnp {
            // Taken as seen, so the loop below does not wait for it.
            result.upnp = true;
        }
        let searched = !result.upnp;
        if searched {
            let _ = socket.send_to(SSDP_ALL, (gw, ssdp_port)).await;
            if self.test.is_none() {
                let _ = socket.send_to(SSDP_ALL, (SSDP_GROUP, ssdp_port)).await;
                let _ = socket.send_to(SSDP_IGD, (SSDP_GROUP, ssdp_port)).await;
            }
        }
        let mut found = Vec::new();
        let mut pcp_heard = false;
        let deadline = tokio::time::Instant::now() + SERVICE_TIMEOUT;
        let mut buf = [0u8; 1500];
        while !(pcp_heard && result.pmp && result.upnp) {
            let Ok(Ok((n, from))) =
                tokio::time::timeout_at(deadline, socket.recv_from(&mut buf)).await
            else {
                break;
            };
            let packet = &buf[..n];
            if contains(packet, b":InternetGatewayDevice:") {
                if let Some(ssdp) = parse_ssdp(packet) {
                    result.upnp = true;
                    if found.len() < 10 {
                        found.push(ssdp);
                    }
                }
                continue;
            }
            if from != pxp || n < 2 {
                continue;
            }
            match packet[0] {
                PCP_VERSION => {
                    let Some(response) = PcpResponse::parse(packet) else {
                        continue;
                    };
                    if response.op != OP_REPLY | PCP_OP_ANNOUNCE {
                        continue;
                    }
                    pcp_heard = true;
                    let mut state = self.lock();
                    if let Some(Mapping {
                        kind: Kind::Pcp { epoch, .. },
                        ..
                    }) = &state.mapping
                        && response.epoch != 0
                        && response.epoch < *epoch
                    {
                        state.mapping = None;
                    }
                    state.pcp_seen = Some(Instant::now());
                    state.pcp_epoch = response.epoch;
                    result.pcp = response.result == 0;
                }
                PMP_VERSION => {
                    let Some(response) = PmpResponse::parse(packet) else {
                        continue;
                    };
                    if response.op != OP_REPLY | PMP_OP_PUBLIC || response.result != 0 {
                        continue;
                    }
                    result.pmp = true;
                    let mut state = self.lock();
                    if let Some(Mapping {
                        kind: Kind::Pmp { epoch },
                        ..
                    }) = &state.mapping
                        && response.epoch != 0
                        && response.epoch < *epoch
                    {
                        state.mapping = None;
                    }
                    state.pmp_public = response.public.map(|ip| (ip, Instant::now()));
                    state.pmp_epoch = response.epoch;
                }
                _ => {}
            }
        }
        result.upnp &= !no_upnp;
        self.lock().last_probe = Some(Instant::now());
        if !found.is_empty() {
            self.saw_upnp_devices(found);
        } else if searched {
            // Routers may wait up to the search's MX (2 s) before they
            // answer (miniupnpd does, at random); Go's client misses those
            // answers. Keep listening, and probe again once one arrives.
            let mapper = self.clone();
            tokio::spawn(async move {
                let _guard = guard;
                let deadline = tokio::time::Instant::now() + LATE_SSDP;
                let mut buf = [0u8; 1500];
                while let Ok(Ok((n, _))) =
                    tokio::time::timeout_at(deadline, socket.recv_from(&mut buf)).await
                {
                    let packet = &buf[..n];
                    if contains(packet, b":InternetGatewayDevice:")
                        && let Some(ssdp) = parse_ssdp(packet)
                    {
                        tracing::debug!(location = %ssdp.location, "late UPnP answer");
                        mapper.saw_upnp_devices(vec![ssdp]);
                        mapper.mark_changed();
                        return;
                    }
                }
            });
        }
        Some(result)
    }

    /// Records the UPnP devices that answered a search.
    fn saw_upnp_devices(&self, mut found: Vec<Ssdp>) {
        found.sort_by(|a, b| b.usn.cmp(&a.usn).then(a.location.cmp(&b.location)));
        found.dedup_by(|a, b| a.location == b.location && a.server == b.server);
        let mut state = self.lock();
        state.upnp_seen = Some(Instant::now());
        state.upnp = found;
    }

    /// Makes or renews the mapping (Go's `createOrGetMapping`); answers the
    /// external address.
    async fn create(self: &Arc<Self>) -> Option<SocketAddr> {
        let (gw, my_ip) = self.gateway_and_ip()?;
        let (pxp_port, _) = self.ports();
        let pxp = SocketAddr::from((gw, pxp_port));
        let now = Instant::now();
        let (local_port, prev, have_pmp, have_pcp, public, nonce, recent_probe) = {
            let state = self.lock();
            if let Some(m) = &state.mapping
                && now < m.renew_after
            {
                return Some(SocketAddr::V4(m.external));
            }
            let nonce = match &state.mapping {
                Some(Mapping {
                    kind: Kind::Pcp { nonce, .. },
                    ..
                }) => *nonce,
                _ => {
                    let mut nonce = [0; 12];
                    rivulet_tls::crypto::random(&mut nonce);
                    nonce
                }
            };
            (
                state.local_port,
                state.mapping.as_ref().map_or(0, |m| m.external.port()),
                state.saw_pmp(now),
                state.saw_pcp(now),
                state.pmp_public.map(|p| p.0),
                nonce,
                state
                    .last_probe
                    .is_some_and(|at| now.duration_since(at) < Duration::from_secs(5)),
            )
        };
        if local_port == 0 {
            return None;
        }
        let internal = SocketAddrV4::new(my_ip, local_port);
        if recent_probe && !have_pmp && !have_pcp {
            return self.upnp(gw, internal, prev).await;
        }
        let (socket, _guard) = self.socket().ok()?;
        let prefer_pcp = !have_pmp && have_pcp;
        if prefer_pcp {
            let request = pcp_map(
                my_ip,
                local_port,
                prev,
                LIFETIME_SECS,
                Ipv4Addr::UNSPECIFIED,
                &nonce,
            );
            socket.send_to(&request, pxp).await.ok()?;
        } else {
            if public.is_none() {
                socket
                    .send_to(&[PMP_VERSION, PMP_OP_PUBLIC], pxp)
                    .await
                    .ok()?;
            }
            socket
                .send_to(&pmp_map(local_port, prev, LIFETIME_SECS), pxp)
                .await
                .ok()?;
        }
        let mut external_ip = public;
        let mut port: Option<(u16, u32, u32)> = None;
        let deadline = tokio::time::Instant::now() + SERVICE_TIMEOUT;
        let mut buf = [0u8; 1500];
        loop {
            let Ok(Ok((n, from))) =
                tokio::time::timeout_at(deadline, socket.recv_from(&mut buf)).await
            else {
                tracing::debug!("no NAT-PMP or PCP answer; trying UPnP");
                return self.upnp(gw, internal, prev).await;
            };
            if from != pxp || n < 2 {
                continue;
            }
            let packet = &buf[..n];
            match packet[0] {
                PMP_VERSION => {
                    let Some(response) = PmpResponse::parse(packet) else {
                        continue;
                    };
                    if response.result != 0 {
                        tracing::debug!(result = response.result, "NAT-PMP refused the mapping");
                        return None;
                    }
                    if response.op == OP_REPLY | PMP_OP_PUBLIC {
                        external_ip = response.public;
                    } else if response.op == OP_REPLY | PMP_OP_MAP_UDP {
                        port = Some((response.external_port, response.lifetime, response.epoch));
                    }
                }
                PCP_VERSION => {
                    if n < 60 || packet[24..36] != nonce {
                        continue;
                    }
                    let mapped = parse_pcp_map(packet)?;
                    let lifetime = Duration::from_secs(u64::from(mapped.lifetime));
                    let mapping = Mapping {
                        kind: Kind::Pcp {
                            epoch: mapped.epoch,
                            nonce,
                        },
                        gateway: gw,
                        internal,
                        external: mapped.external,
                        renew_after: now + lifetime / 2,
                        good_until: now + lifetime,
                    };
                    return Some(self.store(mapping));
                }
                _ => {}
            }
            if let (Some(ip), Some((external_port, lifetime, epoch))) = (external_ip, port) {
                let lifetime = Duration::from_secs(u64::from(lifetime));
                let mapping = Mapping {
                    kind: Kind::Pmp { epoch },
                    gateway: gw,
                    internal,
                    external: SocketAddrV4::new(ip, external_port),
                    renew_after: now + lifetime / 2,
                    good_until: now + lifetime,
                };
                return Some(self.store(mapping));
            }
        }
    }

    fn store(&self, mapping: Mapping) -> SocketAddr {
        tracing::info!(kind = mapping.name(), external = %mapping.external, "port mapped on the router");
        let external = SocketAddr::V4(mapping.external);
        self.lock().mapping = Some(mapping);
        external
    }

    /// Maps the port with UPnP (Go's `getUPnPPortMapping`).
    async fn upnp(
        self: &Arc<Self>,
        gw: Ipv4Addr,
        internal: SocketAddrV4,
        prev: u16,
    ) -> Option<SocketAddr> {
        if self.disable_upnp.load(Ordering::Relaxed) {
            return None;
        }
        let (old, metas) = {
            let state = self.lock();
            let old = match &state.mapping {
                Some(Mapping {
                    kind: Kind::Upnp { service },
                    ..
                }) => Some(service.clone()),
                _ => None,
            };
            (old, state.upnp.clone())
        };
        let mut candidates: Vec<Vec<Service>> = Vec::new();
        if let Some(service) = old {
            candidates.push(vec![service]);
        }
        for meta in metas {
            match self.root_device(gw, &meta.location).await {
                Ok(services) if !services.is_empty() => candidates.push(services),
                Ok(_) => {
                    tracing::debug!(location = %meta.location, "UPnP device without a WAN connection service")
                }
                Err(error) => {
                    tracing::debug!(location = %meta.location, %error, "UPnP device not usable")
                }
            }
        }
        for services in candidates {
            let Some((service, known_ip)) = self.select(&services).await else {
                continue;
            };
            let external_ip = match known_ip {
                Some(ip) => ip,
                None => match self.external_ip(&service).await {
                    Some(ip) => ip,
                    None => continue,
                },
            };
            if external_ip.is_unspecified() || external_ip.is_loopback() {
                tracing::debug!(%external_ip, "UPnP gave an unusable external address");
                continue;
            }
            let port = match self
                .add_mapping(&service, prev, internal, LIFETIME_SECS)
                .await
            {
                Err(Some(402 | 725)) => self.add_mapping(&service, prev, internal, 0).await,
                other => other,
            };
            let Ok(port) = port else { continue };
            let now = Instant::now();
            let lifetime = Duration::from_secs(u64::from(LIFETIME_SECS));
            let mapping = Mapping {
                kind: Kind::Upnp { service },
                gateway: gw,
                internal,
                external: SocketAddrV4::new(external_ip, port),
                renew_after: now + lifetime / 2,
                good_until: now + lifetime,
            };
            return Some(self.store(mapping));
        }
        None
    }

    /// The WAN connection services of the root device at `location`, its
    /// host pointed at the gateway (which may answer from another address).
    async fn root_device(&self, gw: Ipv4Addr, location: &str) -> io::Result<Vec<Service>> {
        let (host, path) = split_url(location)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "bad location"))?;
        let host = SocketAddr::new(IpAddr::V4(gw), host.port());
        let (status, body) =
            tokio::time::timeout(UPNP_TIMEOUT, self.http(host, "GET", &path, None, ""))
                .await
                .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
        if status != 200 {
            return Err(io::Error::other(format!("HTTP {status}")));
        }
        Ok(parse_services(&body, host, &path))
    }

    /// The service to use among `services`, and its external address when
    /// already asked (Go's `selectBestService`).
    async fn select(&self, services: &[Service]) -> Option<(Service, Option<Ipv4Addr>)> {
        match services {
            [] => return None,
            [one] => return Some((one.clone(), None)),
            _ => {}
        }
        let mut connected = Vec::new();
        for service in services {
            let Ok(body) = self.soap(service, "GetStatusInfo", &[]).await else {
                continue;
            };
            let status = element(&body, "NewConnectionStatus").unwrap_or_default();
            if status != "Connected" && status != "Up" {
                continue;
            }
            let ip = self.external_ip(service).await;
            if let Some(ip) = ip
                && !ip.is_private()
            {
                return Some((service.clone(), Some(ip)));
            }
            connected.push((service.clone(), ip));
        }
        if let Some(found) = connected.iter().find(|(_, ip)| ip.is_some()) {
            return Some(found.clone());
        }
        connected
            .into_iter()
            .next()
            .or_else(|| Some((services[0].clone(), None)))
    }

    async fn external_ip(&self, service: &Service) -> Option<Ipv4Addr> {
        let body = self.soap(service, "GetExternalIPAddress", &[]).await.ok()?;
        element(&body, "NewExternalIPAddress")?.trim().parse().ok()
    }

    /// Adds the mapping: `AddAnyPortMapping` on WANIPConnection 2 (the
    /// router picks a free port), `AddPortMapping` elsewhere. `Err` carries
    /// the UPnP error code, when there is one.
    async fn add_mapping(
        &self,
        service: &Service,
        prev: u16,
        internal: SocketAddrV4,
        lease: u32,
    ) -> Result<u16, Option<u32>> {
        let external = if prev >= 1024 {
            prev
        } else {
            1024 + (rivulet_tls::crypto::random_u64() % (65535 - 1024)) as u16
        };
        let (external_s, internal_port, client, lease_s) = (
            external.to_string(),
            internal.port().to_string(),
            internal.ip().to_string(),
            lease.to_string(),
        );
        let args = [
            ("NewRemoteHost", ""),
            ("NewExternalPort", external_s.as_str()),
            ("NewProtocol", "UDP"),
            ("NewInternalPort", internal_port.as_str()),
            ("NewInternalClient", client.as_str()),
            ("NewEnabled", "1"),
            ("NewPortMappingDescription", DESCRIPTION),
            ("NewLeaseDuration", lease_s.as_str()),
        ];
        let any = service.kind == UPNP_SERVICES[0];
        let action = if any {
            "AddAnyPortMapping"
        } else {
            "AddPortMapping"
        };
        match self.soap(service, action, &args).await {
            Ok(body) if any => element(&body, "NewReservedPort")
                .and_then(|p| p.trim().parse().ok())
                .ok_or(None),
            Ok(_) => Ok(external),
            Err(code) => {
                tracing::debug!(action, ?code, "UPnP refused the mapping");
                Err(code)
            }
        }
    }

    /// Calls a SOAP action; `Err` carries the UPnP error code when the
    /// router sent one.
    async fn soap(
        &self,
        service: &Service,
        action: &str,
        args: &[(&str, &str)],
    ) -> Result<String, Option<u32>> {
        let mut body = format!(
            "<?xml version=\"1.0\"?>\r\n<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><u:{action} xmlns:u=\"{}\">",
            service.kind
        );
        for (name, value) in args {
            body.push_str(&format!("<{name}>{}</{name}>", xml_escape(value)));
        }
        body.push_str(&format!("</u:{action}></s:Body></s:Envelope>\r\n"));
        let soap_action = format!("\"{}#{action}\"", service.kind);
        let reply = tokio::time::timeout(
            UPNP_TIMEOUT,
            self.http(
                service.host,
                "POST",
                &service.path,
                Some(&soap_action),
                &body,
            ),
        )
        .await;
        match reply {
            Ok(Ok((200, text))) => Ok(text),
            Ok(Ok((_, text))) => {
                Err(element(&text, "errorCode").and_then(|c| c.trim().parse().ok()))
            }
            _ => Err(None),
        }
    }

    /// One HTTP/1.1 request to the router.
    async fn http(
        &self,
        host: SocketAddr,
        method: &str,
        path: &str,
        soap_action: Option<&str>,
        body: &str,
    ) -> io::Result<(u16, String)> {
        let io: Box<dyn Io> = match &self.lan {
            Some(lan) if self.test.is_none() => {
                let dialer = lan.read().unwrap_or_else(|e| e.into_inner()).clone();
                let ctx = FlowContext::new(
                    Network::Tcp,
                    self.tag.clone(),
                    SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
                    Target::Socket(host),
                    Generation::default(),
                );
                let stream = dialer
                    .connect(&ctx, &Target::Socket(host))
                    .await
                    .map_err(|e| io::Error::other(e.to_string()))?;
                Box::new(rivulet_core::compat::into_tokio(stream, self.pool.clone()))
            }
            _ => Box::new(tokio::net::TcpStream::connect(host).await?),
        };
        let (mut sender, connection) =
            hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(io))
                .await
                .map_err(io::Error::other)?;
        tokio::spawn(async move {
            let _ = connection.await;
        });
        let mut request = http::Request::builder()
            .method(method)
            .uri(path)
            .header(http::header::HOST, host.to_string())
            .header(http::header::CONNECTION, "close");
        if let Some(action) = soap_action {
            request = request
                .header(http::header::CONTENT_TYPE, "text/xml; charset=\"utf-8\"")
                .header("SOAPAction", action);
        }
        let request = request
            .body(Full::new(Bytes::from(body.to_owned())))
            .map_err(io::Error::other)?;
        let response = sender
            .send_request(request)
            .await
            .map_err(io::Error::other)?;
        let status = response.status().as_u16();
        let bytes = http_body_util::Limited::new(response.into_body(), 256 << 10)
            .collect()
            .await
            .map_err(io::Error::other)?
            .to_bytes();
        Ok((status, String::from_utf8_lossy(&bytes).into_owned()))
    }

    /// Releases `mapping` on the router, in the background.
    fn release(self: &Arc<Self>, mapping: Option<Mapping>) {
        let Some(mapping) = mapping else { return };
        self.mark_changed();
        let mapper = self.clone();
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        handle.spawn(async move {
            let (pxp_port, _) = mapper.ports();
            let pxp = SocketAddr::from((mapping.gateway, pxp_port));
            match &mapping.kind {
                Kind::Pmp { .. } => {
                    if let Ok((socket, _guard)) = mapper.socket() {
                        let _ = socket
                            .send_to(&pmp_map(mapping.internal.port(), mapping.external.port(), 0), pxp)
                            .await;
                    }
                }
                Kind::Pcp { nonce, .. } => {
                    if let Ok((socket, _guard)) = mapper.socket() {
                        let request = pcp_map(
                            *mapping.internal.ip(),
                            mapping.internal.port(),
                            0,
                            0,
                            Ipv4Addr::UNSPECIFIED,
                            nonce,
                        );
                        let _ = socket.send_to(&request, pxp).await;
                    }
                }
                Kind::Upnp { service } => {
                    let port = mapping.external.port().to_string();
                    let _ = mapper
                        .soap(
                            service,
                            "DeletePortMapping",
                            &[("NewRemoteHost", ""), ("NewExternalPort", &port), ("NewProtocol", "UDP")],
                        )
                        .await;
                }
            }
            tracing::debug!(kind = mapping.name(), external = %mapping.external, "port mapping released");
        });
    }
}

trait Io: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> Io for T {}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// A NAT-PMP UDP mapping request.
fn pmp_map(local: u16, prev: u16, lifetime: u32) -> [u8; 12] {
    let mut packet = [0; 12];
    packet[1] = PMP_OP_MAP_UDP;
    packet[4..6].copy_from_slice(&local.to_be_bytes());
    packet[6..8].copy_from_slice(&prev.to_be_bytes());
    packet[8..12].copy_from_slice(&lifetime.to_be_bytes());
    packet
}

#[derive(Debug, PartialEq, Eq)]
struct PmpResponse {
    op: u8,
    result: u16,
    epoch: u32,
    public: Option<Ipv4Addr>,
    external_port: u16,
    lifetime: u32,
}

impl PmpResponse {
    fn parse(packet: &[u8]) -> Option<Self> {
        if packet.len() < 12 || packet[0] != PMP_VERSION {
            return None;
        }
        let mut response = Self {
            op: packet[1],
            result: u16::from_be_bytes([packet[2], packet[3]]),
            epoch: u32::from_be_bytes(packet[4..8].try_into().ok()?),
            public: None,
            external_port: 0,
            lifetime: 0,
        };
        if response.op == OP_REPLY | PMP_OP_MAP_UDP {
            if packet.len() != 16 {
                return None;
            }
            response.external_port = u16::from_be_bytes([packet[10], packet[11]]);
            response.lifetime = u32::from_be_bytes(packet[12..16].try_into().ok()?);
        } else if response.op == OP_REPLY | PMP_OP_PUBLIC {
            if packet.len() != 12 {
                return None;
            }
            let ip = Ipv4Addr::new(packet[8], packet[9], packet[10], packet[11]);
            response.public = (!ip.is_unspecified()).then_some(ip);
        }
        Some(response)
    }
}

/// A PCP announce request from `ip`.
fn pcp_announce(ip: Ipv4Addr) -> [u8; 24] {
    let mut packet = [0; 24];
    packet[0] = PCP_VERSION;
    packet[1] = PCP_OP_ANNOUNCE;
    packet[8..24].copy_from_slice(&ip.to_ipv6_mapped().octets());
    packet
}

/// A PCP MAP request for UDP.
fn pcp_map(
    ip: Ipv4Addr,
    local: u16,
    prev: u16,
    lifetime: u32,
    prev_external: Ipv4Addr,
    nonce: &[u8; 12],
) -> [u8; 60] {
    let mut packet = [0; 60];
    packet[0] = PCP_VERSION;
    packet[1] = PCP_OP_MAP;
    packet[4..8].copy_from_slice(&lifetime.to_be_bytes());
    packet[8..24].copy_from_slice(&ip.to_ipv6_mapped().octets());
    packet[24..36].copy_from_slice(nonce);
    packet[36] = PCP_UDP;
    packet[40..42].copy_from_slice(&local.to_be_bytes());
    packet[42..44].copy_from_slice(&prev.to_be_bytes());
    packet[44..60].copy_from_slice(&prev_external.to_ipv6_mapped().octets());
    packet
}

#[derive(Debug, PartialEq, Eq)]
struct PcpResponse {
    op: u8,
    result: u8,
    lifetime: u32,
    epoch: u32,
}

impl PcpResponse {
    fn parse(packet: &[u8]) -> Option<Self> {
        (packet.len() >= 24 && packet[0] == PCP_VERSION).then(|| Self {
            op: packet[1],
            result: packet[3],
            lifetime: u32::from_be_bytes(packet[4..8].try_into().expect("4 bytes")),
            epoch: u32::from_be_bytes(packet[8..12].try_into().expect("4 bytes")),
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
struct PcpMapped {
    external: SocketAddrV4,
    lifetime: u32,
    epoch: u32,
}

fn parse_pcp_map(packet: &[u8]) -> Option<PcpMapped> {
    let header = PcpResponse::parse(packet)?;
    if packet.len() < 60 || header.op != OP_REPLY | PCP_OP_MAP || header.result != 0 {
        tracing::debug!(result = header.result, "PCP refused the mapping");
        return None;
    }
    let port = u16::from_be_bytes([packet[42], packet[43]]);
    let ip: [u8; 16] = packet[44..60].try_into().ok()?;
    let ip = std::net::Ipv6Addr::from(ip).to_ipv4_mapped()?;
    Some(PcpMapped {
        external: SocketAddrV4::new(ip, port),
        lifetime: header.lifetime,
        epoch: header.epoch,
    })
}

/// An SSDP answer's headers.
fn parse_ssdp(packet: &[u8]) -> Option<Ssdp> {
    let text = std::str::from_utf8(packet).ok()?;
    let mut lines = text.split("\r\n");
    if !lines.next()?.starts_with("HTTP/1.1 200") {
        return None;
    }
    let mut ssdp = Ssdp {
        usn: String::new(),
        location: String::new(),
        server: String::new(),
    };
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim().to_owned();
        match name.trim().to_ascii_lowercase().as_str() {
            "location" => ssdp.location = value,
            "server" => ssdp.server = value,
            "usn" => ssdp.usn = value,
            _ => {}
        }
    }
    (!ssdp.location.is_empty()).then_some(ssdp)
}

/// The host and path of an `http://` URL whose host is an IPv4 address.
fn split_url(url: &str) -> Option<(SocketAddr, String)> {
    let rest = url.strip_prefix("http://")?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let host = match authority.parse::<SocketAddr>() {
        Ok(addr) => addr,
        Err(_) => SocketAddr::new(authority.parse::<IpAddr>().ok()?, 80),
    };
    Some((host, path.to_owned()))
}

/// The local name of an XML tag (without its namespace prefix).
fn local_name(tag: &str) -> &str {
    let name = tag
        .split(|c: char| c.is_whitespace() || c == '/' || c == '>')
        .next()
        .unwrap_or("");
    name.rsplit(':').next().unwrap_or(name)
}

/// The text of every element named `name` (any prefix), in order. Enough
/// for device descriptions and SOAP answers, which do not nest an element
/// in one of the same name.
fn elements<'a>(xml: &'a str, name: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(start) = xml[at..].find('<').map(|i| at + i) {
        let Some(end) = xml[start..].find('>').map(|i| start + i) else {
            break;
        };
        let tag = &xml[start + 1..end];
        at = end + 1;
        if tag.starts_with('/')
            || tag.starts_with('?')
            || tag.starts_with('!')
            || tag.ends_with('/')
        {
            continue;
        }
        if local_name(tag) != name {
            continue;
        }
        // The matching end tag: `</prefix:name>` or `</name>`.
        let mut search = at;
        loop {
            // Without an end tag none follows for a later start tag either.
            let Some(close) = xml[search..].find("</").map(|i| search + i) else {
                return out;
            };
            let Some(close_end) = xml[close..].find('>').map(|i| close + i) else {
                return out;
            };
            if local_name(&xml[close + 2..close_end]) == name {
                out.push(&xml[at..close]);
                at = close_end + 1;
                break;
            }
            search = close_end + 1;
        }
    }
    out
}

fn element<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    elements(xml, name).into_iter().next()
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn xml_unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// The WAN connection services a device description lists, in
/// [`UPNP_SERVICES`] order, their control URLs resolved against the
/// description's (or `URLBase`).
fn parse_services(xml: &str, host: SocketAddr, location_path: &str) -> Vec<Service> {
    let base = element(xml, "URLBase").and_then(|b| split_url(b.trim()));
    let mut found: Vec<Service> = Vec::new();
    for block in elements(xml, "service") {
        let Some(kind) = element(block, "serviceType").map(|t| t.trim().to_owned()) else {
            continue;
        };
        if !UPNP_SERVICES.contains(&kind.as_str()) {
            continue;
        }
        let Some(control) = element(block, "controlURL").map(|c| xml_unescape(c.trim())) else {
            continue;
        };
        let (control_host, path) = if let Some((h, p)) = split_url(&control) {
            (SocketAddr::new(host.ip(), h.port()), p)
        } else if control.starts_with('/') {
            (
                base.as_ref()
                    .map_or(host, |b| SocketAddr::new(host.ip(), b.0.port())),
                control,
            )
        } else {
            let dir = base
                .as_ref()
                .map(|b| b.1.clone())
                .unwrap_or_else(|| location_path.to_owned());
            let dir = &dir[..dir.rfind('/').map_or(0, |i| i + 1)];
            (
                host,
                format!("{}{control}", if dir.is_empty() { "/" } else { dir }),
            )
        };
        found.push(Service {
            kind,
            host: control_host,
            path,
        });
    }
    found.sort_by_key(|s| UPNP_SERVICES.iter().position(|k| *k == s.kind));
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::component::DirectSocket;

    #[test]
    fn a_description_without_ends_is_read_once() {
        let xml = "<service></x>".repeat(20_000);
        let started = std::time::Instant::now();
        assert!(parse_services(&xml, ([192, 168, 1, 1], 80).into(), "/").is_empty());
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    /// The gateway of a network the user happens to be in.
    #[test]
    fn damaged_answers_of_a_gateway_are_refused_or_read() {
        let mut damage = crate::damage::Damage::new(10);
        let mut pcp = vec![0; 60];
        pcp[..2].copy_from_slice(&[PCP_VERSION, OP_REPLY | PCP_OP_MAP]);
        pcp[54..60].copy_from_slice(&[0xff, 0xff, 198, 51, 100, 7]);
        let pmp = [
            0, 0x81, 0, 0, 0, 0, 0, 9, 0xa2, 0xa9, 0xc3, 0x50, 0, 0, 0x1c, 0x20,
        ];
        let ssdp =
            b"HTTP/1.1 200 OK\r\nUSN: uuid:x\r\nLOCATION: http://10.0.0.1:5000/a.xml\r\n\r\n";
        let xml = "<root><URLBase>http://10.0.0.1:5000/</URLBase><service><serviceType>\
                   urn:schemas-upnp-org:service:WANIPConnection:1</serviceType>\
                   <controlURL>/ctl</controlURL></service></root>";
        let host = ([10, 0, 0, 1], 5000).into();
        assert_eq!(parse_services(xml, host, "/a.xml").len(), 1);
        for _ in 0..5000 {
            PmpResponse::parse(&damage.of(&pmp));
            parse_pcp_map(&damage.of(&pcp));
            if let Some(ssdp) = parse_ssdp(&damage.of(ssdp)) {
                split_url(&ssdp.location);
            }
            let xml = damage.of(xml.as_bytes());
            parse_services(&String::from_utf8_lossy(&xml), host, "/a.xml");
        }
    }

    #[test]
    fn wire_formats() {
        assert_eq!(
            pmp_map(41641, 0, 7200),
            [0, 1, 0, 0, 0xa2, 0xa9, 0, 0, 0, 0, 0x1c, 0x20]
        );
        let reply = [
            0, 0x81, 0, 0, 0, 0, 0, 9, 0xa2, 0xa9, 0xc3, 0x50, 0, 0, 0x1c, 0x20,
        ];
        assert_eq!(
            PmpResponse::parse(&reply),
            Some(PmpResponse {
                op: 0x81,
                result: 0,
                epoch: 9,
                public: None,
                external_port: 50000,
                lifetime: 7200
            })
        );
        let public = [0, 0x80, 0, 0, 0, 0, 0, 9, 198, 51, 100, 7];
        assert_eq!(
            PmpResponse::parse(&public).unwrap().public,
            Some(Ipv4Addr::new(198, 51, 100, 7))
        );
        assert!(PmpResponse::parse(&public[..11]).is_none());
        let announce = pcp_announce(Ipv4Addr::new(10, 0, 0, 2));
        assert_eq!(&announce[..2], &[2, 0]);
        assert_eq!(&announce[18..24], &[0xff, 0xff, 10, 0, 0, 2]);
        let nonce = [7; 12];
        let mut map = pcp_map(
            Ipv4Addr::new(10, 0, 0, 2),
            41641,
            0,
            7200,
            Ipv4Addr::UNSPECIFIED,
            &nonce,
        );
        assert_eq!(map[36], 17);
        // The router's answer: reply bit, lifetime, epoch, the external port
        // and address.
        map[1] = 0x81;
        map[8..12].copy_from_slice(&5u32.to_be_bytes());
        map[42..44].copy_from_slice(&50001u16.to_be_bytes());
        map[44..60].copy_from_slice(&Ipv4Addr::new(198, 51, 100, 7).to_ipv6_mapped().octets());
        assert_eq!(
            parse_pcp_map(&map),
            Some(PcpMapped {
                external: "198.51.100.7:50001".parse().unwrap(),
                lifetime: 7200,
                epoch: 5
            })
        );
        map[3] = 2;
        assert!(parse_pcp_map(&map).is_none(), "not authorized");
    }

    #[test]
    fn ssdp_and_descriptions() {
        let answer = b"HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=120\r\nST: urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\nUSN: uuid:x::urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\nLOCATION: http://10.0.0.1:5000/rootDesc.xml\r\nSERVER: Debian/13 UPnP/1.1 MiniUPnPd/2.3.9\r\n\r\n";
        let ssdp = parse_ssdp(answer).unwrap();
        assert_eq!(ssdp.location, "http://10.0.0.1:5000/rootDesc.xml");
        assert!(ssdp.server.contains("MiniUPnPd"));
        assert!(parse_ssdp(b"NOTIFY * HTTP/1.1\r\n\r\n").is_none());
        let host: SocketAddr = "10.0.0.1:5000".parse().unwrap();
        let xml = r#"<?xml version="1.0"?><root xmlns="urn:schemas-upnp-org:device-1-0"><device>
            <serviceList><service><serviceType>urn:schemas-upnp-org:service:Layer3Forwarding:1</serviceType><controlURL>/L3F</controlURL></service></serviceList>
            <deviceList><device><deviceList><device><serviceList>
              <service><serviceType>urn:schemas-upnp-org:service:WANIPConnection:1</serviceType><controlURL>/ctl/IPConn</controlURL></service>
              <service><serviceType>urn:schemas-upnp-org:service:WANIPConnection:2</serviceType><controlURL>ctl/IPConn2?a=1&amp;b=2</controlURL></service>
            </serviceList></device></deviceList></device></deviceList></device></root>"#;
        let services = parse_services(xml, host, "/rootDesc.xml");
        assert_eq!(services.len(), 2);
        assert_eq!(services[0].kind, UPNP_SERVICES[0], "version 2 first");
        assert_eq!(services[0].path, "/ctl/IPConn2?a=1&b=2");
        assert_eq!(services[1].path, "/ctl/IPConn");
        let soap = r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><u:GetExternalIPAddressResponse xmlns:u="x"><NewExternalIPAddress>198.51.100.7</NewExternalIPAddress></u:GetExternalIPAddressResponse></s:Body></s:Envelope>"#;
        assert_eq!(element(soap, "NewExternalIPAddress"), Some("198.51.100.7"));
        let fault = r#"<s:Envelope><s:Body><s:Fault><detail><UPnPError xmlns="urn:schemas-upnp-org:control-1-0"><errorCode>725</errorCode></UPnPError></detail></s:Fault></s:Body></s:Envelope>"#;
        assert_eq!(element(fault, "errorCode"), Some("725"));
        assert_eq!(
            split_url("http://10.0.0.1/desc"),
            Some(("10.0.0.1:80".parse().unwrap(), "/desc".into()))
        );
    }

    struct NoSockets;
    impl DirectUdp for NoSockets {
        fn bind(&self, _: bool, _: u16) -> io::Result<Option<DirectSocket>> {
            Ok(None)
        }
    }

    fn mapper(pxp: u16, ssdp: u16) -> Arc<PortMapper> {
        Arc::new(PortMapper {
            binder: Arc::new(NoSockets),
            lan: None,
            tag: Tag::new("ts").unwrap(),
            pool: BufPool::new(1 << 16),
            state: Mutex::default(),
            changed: AtomicBool::new(false),
            wake: tokio::sync::Notify::new(),
            disable_upnp: AtomicBool::new(false),
            test: Some((Ipv4Addr::LOCALHOST, pxp, ssdp)),
        })
    }

    /// A NAT-PMP router on loopback (or a PCP one with `pcp`), mapping to
    /// 198.51.100.7:50000; answers how many requests it saw.
    fn pxp_router(pcp: bool) -> (u16, Arc<Mutex<Vec<Vec<u8>>>>) {
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 1500];
            while let Ok((n, from)) = socket.recv_from(&mut buf) {
                let request = buf[..n].to_vec();
                log.lock().unwrap().push(request.clone());
                let reply: Vec<u8> = match (request[0], request[1], pcp) {
                    (0, 0, false) => vec![0, 0x80, 0, 0, 0, 0, 0, 3, 198, 51, 100, 7],
                    (0, 1, false) => {
                        let mut r = vec![0, 0x81, 0, 0, 0, 0, 0, 3];
                        r.extend_from_slice(&request[4..6]);
                        r.extend_from_slice(&50000u16.to_be_bytes());
                        r.extend_from_slice(&request[8..12]);
                        r
                    }
                    (2, 0, true) => {
                        let mut r = request.clone();
                        r[1] = 0x80;
                        r[8..12].copy_from_slice(&3u32.to_be_bytes());
                        r
                    }
                    (2, 1, true) => {
                        let mut r = request.clone();
                        r[1] = 0x81;
                        r[8..12].copy_from_slice(&3u32.to_be_bytes());
                        r[42..44].copy_from_slice(&50000u16.to_be_bytes());
                        r[44..60].copy_from_slice(
                            &Ipv4Addr::new(198, 51, 100, 7).to_ipv6_mapped().octets(),
                        );
                        r
                    }
                    // Unsupported version or opcode.
                    (v, op, _) => vec![v, op | 0x80, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0],
                };
                let _ = socket.send_to(&reply, from);
            }
        });
        (port, seen)
    }

    async fn wait_mapped(mapper: &Arc<PortMapper>) -> Option<SocketAddr> {
        for _ in 0..100 {
            if let Some(found) = mapper.mapped() {
                return Some(found);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        None
    }

    #[tokio::test]
    async fn nat_pmp_and_pcp() {
        for pcp in [false, true] {
            let (port, seen) = pxp_router(pcp);
            let mapper = mapper(port, 9);
            mapper.set_local_port(41641);
            let probed = mapper.probe().await.unwrap();
            assert_eq!(
                (probed.pmp, probed.pcp, probed.upnp),
                (!pcp, pcp, false),
                "pcp={pcp}"
            );
            assert_eq!(
                wait_mapped(&mapper).await,
                Some("198.51.100.7:50000".parse().unwrap())
            );
            assert!(mapper.take_changed());
            let requests = seen.lock().unwrap().clone();
            let map = requests.iter().find(|r| r[1] == 1).expect("a map request");
            if pcp {
                assert_eq!(
                    u32::from_be_bytes(map[4..8].try_into().unwrap()),
                    LIFETIME_SECS
                );
                assert_eq!(u16::from_be_bytes([map[40], map[41]]), 41641);
            } else {
                assert_eq!(u16::from_be_bytes([map[4], map[5]]), 41641);
            }
            // Another local port releases the mapping (zero lifetime).
            mapper.set_local_port(41642);
            tokio::time::sleep(Duration::from_millis(100)).await;
            let requests = seen.lock().unwrap().clone();
            let release = requests.last().unwrap();
            let lifetime = if pcp { &release[4..8] } else { &release[8..12] };
            assert_eq!(lifetime, &[0, 0, 0, 0], "pcp={pcp}");
        }
    }

    /// A UPnP router on loopback: an SSDP responder and an HTTP server
    /// with a description and a WANIPConnection:1 that maps any port.
    async fn upnp_router(delay: Duration) -> (u16, Arc<Mutex<Vec<String>>>) {
        let http = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http_port = http.local_addr().unwrap().port();
        let ssdp = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let ssdp_port = ssdp.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut buf = [0u8; 1500];
            while let Ok((_, from)) = ssdp.recv_from(&mut buf).await {
                tokio::time::sleep(delay).await;
                let answer = format!(
                    "HTTP/1.1 200 OK\r\nST: urn:schemas-upnp-org:device:InternetGatewayDevice:1\r\nUSN: uuid:1\r\nLOCATION: http://192.0.2.1:{http_port}/rootDesc.xml\r\nSERVER: test\r\n\r\n"
                );
                let _ = ssdp.send_to(answer.as_bytes(), from).await;
            }
        });
        let actions = Arc::new(Mutex::new(Vec::new()));
        let log = actions.clone();
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            while let Ok((mut stream, _)) = http.accept().await {
                let log = log.clone();
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut buf = [0u8; 4096];
                    loop {
                        let n = stream.read(&mut buf).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        request.extend_from_slice(&buf[..n]);
                        let text = String::from_utf8_lossy(&request);
                        if let Some(head) = text.find("\r\n\r\n") {
                            let len = text[..head]
                                .lines()
                                .find_map(|l| {
                                    l.to_ascii_lowercase()
                                        .strip_prefix("content-length:")
                                        .map(|v| v.trim().parse::<usize>().unwrap())
                                })
                                .unwrap_or(0);
                            if request.len() >= head + 4 + len {
                                break;
                            }
                        }
                    }
                    let text = String::from_utf8_lossy(&request).into_owned();
                    let body = if text.starts_with("GET") {
                        "<root><device><serviceList><service><serviceType>urn:schemas-upnp-org:service:WANIPConnection:1</serviceType><controlURL>/ctl/IPConn</controlURL></service></serviceList></device></root>".to_owned()
                    } else {
                        let action = text
                            .split("#")
                            .nth(1)
                            .and_then(|a| a.split('"').next())
                            .unwrap_or("")
                            .to_owned();
                        log.lock().unwrap().push(action.clone());
                        match action.as_str() {
                            "GetExternalIPAddress" => "<u:R><NewExternalIPAddress>198.51.100.7</NewExternalIPAddress></u:R>".to_owned(),
                            _ => "<u:R/>".to_owned(),
                        }
                    };
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(reply.as_bytes()).await;
                });
            }
        });
        // NAT-PMP and PCP go nowhere: an unused port.
        (ssdp_port, actions)
    }

    #[tokio::test]
    async fn upnp() {
        let (ssdp_port, actions) = upnp_router(Duration::ZERO).await;
        let silent = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let mapper = mapper(silent.local_addr().unwrap().port(), ssdp_port);
        mapper.set_local_port(41641);
        let probed = mapper.probe().await.unwrap();
        assert_eq!((probed.pmp, probed.pcp, probed.upnp), (false, false, true));
        let mapped = wait_mapped(&mapper).await.expect("a UPnP mapping");
        assert_eq!(mapped.ip(), IpAddr::V4(Ipv4Addr::new(198, 51, 100, 7)));
        assert!(mapped.port() >= 1024);
        assert_eq!(
            *actions.lock().unwrap(),
            ["GetExternalIPAddress", "AddPortMapping"]
        );
        mapper.close();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            actions.lock().unwrap().last().map(String::as_str),
            Some("DeletePortMapping")
        );
    }

    /// An SSDP answer after the probe's 250 ms still finds the router.
    #[tokio::test]
    async fn late_upnp_answer() {
        let (ssdp_port, actions) = upnp_router(Duration::from_millis(600)).await;
        let silent = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let mapper = mapper(silent.local_addr().unwrap().port(), ssdp_port);
        mapper.set_local_port(41641);
        assert!(!mapper.probe().await.unwrap().upnp);
        let started = Instant::now();
        while !mapper.take_changed() {
            assert!(
                started.elapsed() < LATE_SSDP,
                "the late answer was not taken"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // What the node does then: probe again (UPnP now known) and map.
        assert!(mapper.probe().await.unwrap().upnp);
        assert!(wait_mapped(&mapper).await.is_some());
        assert_eq!(
            actions.lock().unwrap().last().map(String::as_str),
            Some("AddPortMapping")
        );
    }
}
