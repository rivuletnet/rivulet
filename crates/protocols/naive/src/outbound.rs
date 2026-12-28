//! The `naive` outbound: tunnel slot rotation, the preamble schedule, the
//! negotiation cache and the once-a-minute cleanup of idle tunnels and
//! sessions (net/tools/naive/naive_proxy.cc).
use crate::{
    h2::conn::{Shared, Windows},
    padding::PaddingType,
    session::{self, AcceptGate, Connector, OPEN, Open, OpenOptions},
    settings::{Server, Settings},
    tunnel::Activity,
};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    cancel::CancellationToken,
    component::{
        BoxFuture, BuildContext, BuildError, Capabilities, ComponentRef, Dialer, FileRef,
        OutboundFactory, ResolveStrategy, Resolver, SettingsError, SettingsFactory, UdpSupport,
        ValidatedSettings,
    },
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, Milestone, Network},
    generation::Generation,
    stream::{Duplex, RecvStream, SendStream},
    tag::Tag,
};
use rivulet_tls::{ChromeProfile, ClientConfig, ServerName};
use rivulet_transport::pool::{ConnectPolicy, PEER_LIMIT, PoolOptions, SessionPool, Strategy};
use std::{
    collections::HashMap,
    fmt,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    num::NonZeroUsize,
    pin::Pin,
    sync::{Arc, Mutex, Once, Weak, atomic::AtomicBool},
    time::Duration,
};
use tokio::time::{Instant, interval_at};

/// Lifetime of a tunnel slot before new tunnels use new sessions
/// (`tunnel_timeout`, desktop default).
pub const TUNNEL_ROTATION: Duration = Duration::from_secs(1800);
/// A tunnel without writes for longer than this is closed (`idle_timeout`).
pub const TUNNEL_IDLE: Duration = Duration::from_secs(600);
/// Idle limit of tunnels from a rotated slot (a tenth of `idle_timeout`).
pub const ROTATED_TUNNEL_IDLE: Duration = Duration::from_secs(60);
/// Period of the cleanup that closes idle tunnels and sessions (`kIdleCheckPeriod`).
pub const CLEANUP_PERIOD: Duration = Duration::from_secs(60);
/// How often a refused request is retried on another session.
const RETRIES: usize = 2;

/// UDP only with UDP over TCP, in a tunnel of its own.
pub(crate) fn capabilities(udp_over_tcp: bool) -> Capabilities {
    Capabilities {
        tcp: true,
        udp: if udp_over_tcp {
            UdpSupport::OverStream
        } else {
            UdpSupport::None
        },
        multiplexed: true,
        requires_privilege: false,
    }
}

/// Negotiated padding per server, shared by all instances of one factory so
/// it survives reloads like the official client's per-process cache.
type Cache = Arc<Mutex<HashMap<String, PaddingType>>>;

/// Registers the `naive` outbound type.
#[derive(Debug, Default)]
pub struct NaiveFactory {
    cache: Cache,
}

impl NaiveFactory {
    /// Creates a factory with an empty negotiation cache.
    pub fn new() -> Self {
        Self::default()
    }
}

impl SettingsFactory for NaiveFactory {
    fn type_name(&self) -> &'static str {
        "naive"
    }
    fn validate(
        &self,
        settings: &serde_json::Value,
    ) -> Result<ValidatedSettings, Vec<SettingsError>> {
        Ok(Box::new(Settings::from_json(settings)?))
    }
    fn capabilities(&self, settings: &ValidatedSettings) -> Capabilities {
        capabilities(
            settings
                .downcast_ref::<Settings>()
                .is_some_and(|s| s.udp_over_tcp.is_some()),
        )
    }
    fn references(&self, _: &ValidatedSettings) -> Vec<ComponentRef> {
        Vec::new()
    }
    fn effective_fields(
        &self,
        settings: &ValidatedSettings,
    ) -> Vec<(&'static str, rivulet_core::component::FactValue)> {
        use rivulet_core::component::FactValue;
        let Some(s) = settings.downcast_ref::<Settings>() else {
            return Vec::new();
        };
        let port = s.server_port;
        vec![("server_port", FactValue::Number(port.into()))]
    }
    fn server_name(&self, settings: &ValidatedSettings) -> Option<DomainName> {
        match &settings.downcast_ref::<Settings>()?.server {
            Server::Domain(name) => Some(name.clone()),
            Server::Ip(_) => None,
        }
    }
    /// Accepts `tls.certificate_path` only when it holds PEM certificates.
    fn check_file(&self, _: &ValidatedSettings, _: &FileRef, content: &[u8]) -> Result<(), String> {
        if crate::settings::valid_pem(content) {
            Ok(())
        } else {
            Err("invalid PEM certificate".into())
        }
    }
    /// `tls.certificate_path`, as configured.
    fn files(&self, settings: &ValidatedSettings) -> Vec<FileRef> {
        settings
            .downcast_ref::<Settings>()
            .and_then(|s| s.certificate_path.clone())
            .map(|file| FileRef {
                file,
                path: "/tls/certificate_path".into(),
            })
            .into_iter()
            .collect()
    }
}

impl OutboundFactory for NaiveFactory {
    fn build(
        &self,
        settings: &ValidatedSettings,
        ctx: BuildContext,
    ) -> Result<Arc<dyn Dialer>, BuildError> {
        let settings = settings
            .downcast_ref::<Settings>()
            .ok_or("settings were not validated by the naive factory")?
            .clone();
        if settings.quic {
            return crate::h3::build(settings, ctx);
        }
        Ok(Arc::new(NaiveOutbound::new(
            settings,
            ctx,
            self.cache.clone(),
        )?))
    }
}

// Slot rotation state read by the cleanup tick.
#[derive(Debug)]
struct Rotation {
    deadline: Option<Instant>,
    epoch: u64,
}

/// Everything sessions and the cleanup need; holds no session pool.
pub(crate) struct Core {
    settings: Settings,
    tls: ClientConfig,
    server_name: ServerName,
    dialer: Arc<dyn Dialer>,
    detoured: bool,
    resolver: Arc<dyn Resolver>,
    /// Address families and their order for the server's name
    /// (`dns.strategy`); attempts follow that order.
    strategy: ResolveStrategy,
    pub(crate) pool: BufPool,
    /// The receive windows sessions advertise: the official client's, or
    /// small ones under a memory limit ([`BuildContext::compact`]).
    windows: Windows,
    tag: Tag,
    pub(crate) auth: Option<String>,
    pub(crate) cache: Cache,
    pub(crate) cache_key: String,
    /// Reference point of the cleanup schedule and activity clocks.
    pub(crate) origin: Instant,
    rotation: Mutex<Rotation>,
    tunnels: Mutex<Vec<Weak<Activity>>>,
    sessions: Mutex<Vec<Weak<Shared>>>,
}

impl fmt::Debug for Core {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Core")
            .field("server", &self.settings.server)
            .field("server_port", &self.settings.server_port)
            .finish_non_exhaustive()
    }
}

/// Browser identity of the preamble, per platform (Chromium 154's reduced
/// user agent and client hints).
fn platform() -> (&'static str, &'static str, &'static str) {
    if cfg!(target_os = "macos") || cfg!(target_os = "ios") {
        (
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/154.0.0.0 Safari/537.36",
            "?0",
            "\"macOS\"",
        )
    } else if cfg!(target_os = "windows") {
        (
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/154.0.0.0 Safari/537.36",
            "?0",
            "\"Windows\"",
        )
    } else if cfg!(target_os = "android") {
        (
            "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/154.0.0.0 Mobile Safari/537.36",
            "?1",
            "\"Android\"",
        )
    } else {
        (
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/154.0.0.0 Safari/537.36",
            "?0",
            "\"Linux\"",
        )
    }
}

impl Core {
    /// Headers of the root page GET, in the official order.
    pub(crate) fn preamble_headers(&self) -> Vec<(String, String)> {
        let (ua, mobile, platform) = platform();
        [
            (":method", "GET"),
            (":authority", &self.settings.authority()),
            (":scheme", "https"),
            (":path", "/"),
            (
                "sec-ch-ua",
                "\"Chromium\";v=\"154\", \"Google Chrome\";v=\"154\", \"Not A(Brand\";v=\"99\"",
            ),
            ("sec-ch-ua-mobile", mobile),
            ("sec-ch-ua-platform", platform),
            ("upgrade-insecure-requests", "1"),
            ("user-agent", ua),
            (
                "accept",
                "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8,application/signed-exchange;v=b3;q=0.7",
            ),
            ("sec-fetch-site", "none"),
            ("sec-fetch-mode", "navigate"),
            ("sec-fetch-user", "?1"),
            ("sec-fetch-dest", "document"),
            ("accept-encoding", "gzip, deflate, br, zstd"),
            ("accept-language", "en-US,en;q=0.9"),
            ("priority", "u=0, i"),
        ]
        .into_iter()
        .map(|(n, v)| (n.to_owned(), v.to_owned()))
        .collect()
    }

    pub(crate) fn cached_padding(&self) -> Option<PaddingType> {
        self.cache.lock().unwrap().get(&self.cache_key).copied()
    }

    pub(crate) fn store_padding(&self, kind: PaddingType) {
        self.cache
            .lock()
            .unwrap()
            .insert(self.cache_key.clone(), kind);
    }

    pub(crate) fn local_addr(&self) -> Option<SocketAddr> {
        None
    }

    pub(crate) fn register_tunnel(&self, activity: &Arc<Activity>) {
        let mut tunnels = self.tunnels.lock().unwrap();
        tunnels.retain(|t| t.strong_count() > 0);
        tunnels.push(Arc::downgrade(activity));
    }

    // The server itself, the destination of the preamble GET.
    pub(crate) fn preamble_target(&self) -> Target {
        match &self.settings.server {
            Server::Ip(ip) => Target::Socket(SocketAddr::new(*ip, self.settings.server_port)),
            Server::Domain(name) => Target::Domain(name.clone(), self.settings.server_port),
        }
    }

    fn flow(&self) -> FlowContext {
        FlowContext::new(
            Network::Tcp,
            self.tag.clone(),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
            self.preamble_target(),
            Generation::default(),
        )
    }

    async fn dial(&self, flow: &FlowContext) -> Result<Duplex, FlowError> {
        let result = match &self.settings.server {
            Server::Domain(name) if !self.detoured => {
                rivulet_transport::connect_resolved(
                    self.resolver.as_ref(),
                    name,
                    self.settings.server_port,
                    self.strategy,
                    self.dialer.as_ref(),
                    flow,
                )
                .await
            }
            _ => self.dialer.connect(flow, &self.preamble_target()).await,
        };
        result.map_err(FlowError::on_proxy_path)
    }

    /// Dials the server, completes TLS with the Chrome profile and starts HTTP/2.
    /// Dials the server and completes TLS with h2, sending nothing more.
    /// The flag makes dropping the connection close TCP with a FIN (see
    /// [`session::CloseOnDrop`]).
    pub(crate) async fn establish_session(
        &self,
        flow: Option<FlowContext>,
    ) -> Result<
        (
            session::Halves,
            Arc<AtomicBool>,
            Option<Arc<dyn rivulet_core::path::PathSource>>,
        ),
        FlowError,
    > {
        // The connection belongs to the session, so its path goes to every
        // flow the session carries, not to the flow that dialed it.
        let (flow, dial) = flow.unwrap_or_else(|| self.flow()).capturing_path();
        let mut stream = self.dial(&flow).await?;
        let discard = Arc::new(AtomicBool::new(false));
        stream.send = Box::pin(session::CloseOnDrop::new(stream.send, discard.clone()));
        let (stream, handshake) = rivulet_transport::tls::connect_for(
            stream,
            &self.tls,
            &self.server_name,
            self.pool.clone(),
            Some(&flow),
        )
        .await?;
        flow.reached(Milestone::Secured);
        if handshake.alpn.as_deref() != Some(b"h2".as_slice()) {
            return Err(FlowError::new(
                FlowErrorKind::Unsupported,
                "the server did not negotiate HTTP/2 (HTTP/1.1 Naive is not supported)",
            ));
        }
        let path = dial
            .path
            .get()
            .map(|path| rivulet_core::path::Throttled::new(path) as _);
        Ok(((stream.recv, stream.send), discard, path))
    }

    /// Starts HTTP/2 on an established connection: the preface goes out now.
    pub(crate) fn start_session(
        &self,
        recv: Pin<Box<dyn RecvStream>>,
        send: Pin<Box<dyn SendStream>>,
    ) -> Arc<Shared> {
        let shared = Shared::new(recv, send, self.pool.clone(), self.windows);
        let mut sessions = self.sessions.lock().unwrap();
        sessions.retain(|s| s.strong_count() > 0);
        sessions.push(Arc::downgrade(&shared));
        shared
    }

    // One cleanup tick (`CleanUpIdleConnections`): idle tunnels first, then
    // every session left without streams.
    fn cleanup(&self) {
        let now = Instant::now();
        let (epoch, deadline) = {
            let r = self.rotation.lock().unwrap();
            (r.epoch, r.deadline)
        };
        let tunnels: Vec<_> = {
            let mut t = self.tunnels.lock().unwrap();
            t.retain(|a| a.strong_count() > 0);
            t.iter().filter_map(Weak::upgrade).collect()
        };
        for tunnel in tunnels {
            let limit = if tunnel.epoch != epoch || deadline.is_some_and(|d| now > d) {
                ROTATED_TUNNEL_IDLE
            } else {
                TUNNEL_IDLE
            };
            if now - tunnel.last_write() > limit {
                tunnel.time_out();
            }
        }
        let sessions: Vec<_> = {
            let mut s = self.sessions.lock().unwrap();
            s.retain(|c| c.strong_count() > 0 && !c.upgrade().is_some_and(|c| c.is_closed()));
            s.iter().filter_map(Weak::upgrade).collect()
        };
        for session in sessions {
            session.close_if_idle();
        }
    }
}

/// The `naive` outbound dialer.
pub struct NaiveOutbound {
    capabilities: Capabilities,
    core: Arc<Core>,
    pool: Mutex<Arc<SessionPool>>,
    accept_gate: Arc<tokio::sync::Mutex<()>>,
    cancel: CancellationToken,
    cleaner: Once,
}

impl fmt::Debug for NaiveOutbound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NaiveOutbound")
            .field("core", &self.core)
            .finish_non_exhaustive()
    }
}

// Requests race their own connections, as Chromium's connect jobs do,
// within naive's socket pool limits (`naive_proxy_bin.cc`: 255 and 256 times
// `kExpectedMaxUsers` 8 for a group and for the proxy chain).
fn new_pool(core: &Arc<Core>, cancel: &CancellationToken) -> SessionPool {
    SessionPool::with_policy(
        Arc::new(Connector(core.clone())),
        pool_options(),
        ConnectPolicy::PerRequest {
            per_target: NonZeroUsize::new(255 * 8).expect("nonzero"),
            total: NonZeroUsize::new(256 * 8).expect("nonzero"),
        },
        cancel,
    )
}

fn pool_options() -> PoolOptions {
    PoolOptions {
        // Unused: the connect policy admits requests instead.
        max_sessions: NonZeroUsize::new(16).expect("nonzero"),
        max_streams: PEER_LIMIT,
        // The cleanup tick closes idle sessions; this is only a backstop.
        idle_timeout: 2 * CLEANUP_PERIOD,
        strategy: Strategy::Fill,
    }
}

impl NaiveOutbound {
    /// Builds an outbound from validated settings; `cache` is shared between
    /// instances (normally the factory's).
    pub(crate) fn new(
        settings: Settings,
        ctx: BuildContext,
        cache: Cache,
    ) -> Result<Self, BuildError> {
        let mut tls = ClientConfig::builder(ChromeProfile::v154());
        if let Some(pem) = settings.certificates(ctx.base_dir.as_deref())? {
            tls = tls.add_ca_pem(&pem)?;
        }
        let server_name = match settings.server_name.parse::<IpAddr>() {
            Ok(ip) => ServerName::Ip(ip),
            Err(_) => ServerName::Dns(settings.server_name.clone()),
        };
        let auth = settings
            .credentials
            .as_ref()
            .map(|(u, p)| session::basic(u, p));
        // Keyed by the address actually dialed as well as the authority:
        // two outbounds may share a server name and port yet reach different
        // servers, and one server's negotiation must not decide the other's.
        let dialed = match &settings.server {
            Server::Domain(name) => name.as_str().to_owned(),
            Server::Ip(ip) => ip.to_string(),
        };
        let cache_key = format!("https://{} via {dialed}", settings.authority());
        let core = Arc::new(Core {
            tls: tls.build()?,
            server_name,
            dialer: ctx.dialer.clone(),
            detoured: ctx.detoured,
            resolver: ctx.node_resolver.clone(),
            strategy: ctx.strategy,
            pool: ctx.pool.clone(),
            windows: if ctx.compact {
                Windows::COMPACT
            } else {
                Windows::OFFICIAL
            },
            tag: ctx
                .tag
                .clone()
                .unwrap_or_else(|| Tag::new("naive").expect("valid tag")),
            auth,
            cache,
            cache_key,
            origin: Instant::now(),
            rotation: Mutex::new(Rotation {
                deadline: None,
                epoch: 0,
            }),
            tunnels: Mutex::default(),
            sessions: Mutex::default(),
            settings,
        });
        let pool = Arc::new(new_pool(&core, &ctx.cancel));
        Ok(Self {
            capabilities: capabilities(core.settings.udp_over_tcp.is_some()),
            core,
            pool: Mutex::new(pool),
            accept_gate: Arc::default(),
            cancel: ctx.cancel.clone(),
            cleaner: Once::new(),
        })
    }

    // The cleanup runs every minute from construction, like the official
    // timer from process start. It starts with the first flow because
    // construction may happen outside a runtime.
    fn ensure_cleaner(&self) {
        self.cleaner.call_once(|| {
            let core = Arc::downgrade(&self.core);
            let cancel = self.cancel.clone();
            let first = self.core.origin + CLEANUP_PERIOD;
            tokio::spawn(async move {
                let mut ticks = interval_at(first, CLEANUP_PERIOD);
                ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                loop {
                    tokio::select! {
                        _ = cancel.cancelled() => return,
                        _ = ticks.tick() => {}
                    }
                    let Some(core) = core.upgrade() else { return };
                    core.cleanup();
                }
            });
        });
    }

    // `NaiveProxy::DoAcceptComplete`: the first tunnel of a slot, and the
    // first after the slot expired, wait for the preamble on new sessions;
    // the others send it alongside.
    fn accept(&self) -> (Open, Arc<SessionPool>, u64) {
        let mut pool = self.pool.lock().unwrap();
        let mut r = self.core.rotation.lock().unwrap();
        let now = Instant::now();
        let preamble = match r.deadline {
            None => {
                r.deadline = Some(now + TUNNEL_ROTATION);
                Open::Cold
            }
            Some(deadline) if now > deadline => {
                r.epoch += 1;
                r.deadline = Some(now + TUNNEL_ROTATION);
                let fresh = Arc::new(new_pool(&self.core, &self.cancel));
                std::mem::replace(&mut *pool, fresh).close();
                Open::Cold
            }
            Some(_) => Open::Tunnel,
        };
        (preamble, pool.clone(), r.epoch)
    }

    async fn open(&self, ctx: &FlowContext, target: &Target) -> Result<Duplex, FlowError> {
        // A sweep has its own deadline and leaves no idle session. Don't
        // start a permanent minute timer on every node it visits.
        if ctx.retain_session {
            self.ensure_cleaner();
        }
        // `NaiveProxy::DoAcceptComplete` runs one connection at a time, and
        // a cold slot's GET holds the loop until it completes.
        let held = self.accept_gate.clone().lock_owned().await;
        let (mut open, pool, epoch) = self.accept();
        let gate: Option<AcceptGate> = match open {
            Open::Cold => Some(Arc::new(Mutex::new(Some(held)))),
            _ => {
                drop(held);
                self.preamble_alongside(&pool, ctx, epoch);
                None
            }
        };
        let mut retries = 0;
        // The engine's retry after a failed connect goes on a new session.
        let fresh = ctx.retry;
        loop {
            let options = OpenOptions {
                open: open.clone(),
                flow: ctx.clone(),
                epoch,
                gate: gate.clone(),
            };
            let opening = if fresh {
                OPEN.scope(options, pool.open_stream_on_new_session(Some(ctx), target))
                    .await
            } else {
                OPEN.scope(options, pool.open_stream(Some(ctx), target))
                    .await
            };
            match opening {
                Err(e) if session::is_refused(&e) && retries < RETRIES => {
                    retries += 1;
                    if let Some(gate) = &gate {
                        gate.lock().unwrap().take();
                    }
                    open = Open::Tunnel;
                    self.preamble_alongside(&pool, ctx, epoch);
                }
                result => return result,
            }
        }
    }

    /// New tunnels from now on use new sessions; tunnels on the current
    /// ones go on, and sessions without tunnels close.
    fn refresh(&self) {
        self.pool.lock().unwrap().network_changed();
        let sessions: Vec<_> = {
            let mut s = self.core.sessions.lock().unwrap();
            s.retain(|c| c.strong_count() > 0);
            s.iter().filter_map(Weak::upgrade).collect()
        };
        for session in sessions {
            if !session.close_if_idle() {
                session.abandon();
            }
        }
    }

    // `PreambleGetter::StartOne`: the GET is a request of its own, started
    // before the CONNECT's. Without a usable session each makes its own
    // connection; the one that is ready first carries both and the other is
    // dropped after TLS (`HttpProxyConnectJob::DoSpdyProxyCreateStream`).
    fn preamble_alongside(&self, pool: &Arc<SessionPool>, ctx: &FlowContext, epoch: u64) {
        let options = OpenOptions {
            open: Open::Preamble,
            flow: ctx.clone(),
            epoch,
            gate: None,
        };
        let (pool, target) = (pool.clone(), self.core.preamble_target());
        // A parallel GET belongs to the probe too, but must not report its
        // timing to the CONNECT flow.
        let probe = (!ctx.retain_session).then(|| {
            let mut flow = self.core.flow();
            flow.latency_probe = true;
            flow.retain_session = false;
            flow
        });
        let mut job = Box::pin(OPEN.scope(options, async move {
            // Preamble failures do not affect the tunnel.
            let _ = pool.open_stream(probe.as_ref(), &target).await;
        }));
        // Poll once here so that the GET takes its pool slot, and starts its
        // connection if it needs one, before the CONNECT does.
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        if job.as_mut().poll(&mut cx).is_pending() {
            tokio::spawn(job);
        }
    }
}

impl Dialer for NaiveOutbound {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }
    fn connect<'a>(
        &'a self,
        ctx: &'a FlowContext,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(self.open(ctx, target))
    }
    fn network_changed(&self) {
        self.refresh();
    }
    /// With `udp_over_tcp`, a tunnel to sing-box's special destination
    /// carries the session ([`rivulet_transport::uot`]); the tunnel is an
    /// ordinary one, padding and Fast Open included.
    fn open_datagrams<'a>(
        &'a self,
        ctx: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async move {
            let Some(uot) = self.core.settings.udp_over_tcp else {
                return Err(FlowError::new(
                    FlowErrorKind::Unsupported,
                    "the naive outbound carries UDP only with udp_over_tcp",
                ));
            };
            let tunnel = self.open(ctx, &uot.target()).await?;
            Ok(uot.session(tunnel, self.core.pool.clone()))
        })
    }
}
