//! A dial-only IP stack shared by the flows of one Tsubasa tunnel.
#[cfg(not(target_os = "ios"))]
use crate::crypto::Psk;
use crate::{
    frame::MTU,
    settings::{Addresses, Carrier, Settings},
    tunnel,
};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    cancel::CancellationToken,
    component::{
        BoxFuture, BuildContext, BuildError, Capabilities, ComponentRef, Dialer, DirectUdp,
        FactValue, OutboundFactory, ResolveStrategy, Resolver, SettingsError, SettingsFactory,
        UdpSupport, ValidatedSettings,
    },
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::FlowContext,
    stream::Duplex,
};
use rivulet_netstack::{
    bridge,
    resolve::{Resolve, ResolvingSend},
    stack::{ChannelStack, StackConfig, StackHandle},
};
use rivulet_transport::{
    carrier::Host,
    pool::{
        PEER_LIMIT, PoolOptions, Session, SessionConnector, SessionPool, SessionState, Strategy,
        UdpAddressing,
    },
};
use std::{
    net::{IpAddr, SocketAddr},
    num::NonZeroUsize,
    sync::{Arc, LazyLock},
    time::Duration,
};
use tokio::sync::{Notify, mpsc, oneshot, watch};

const CAPABILITIES: Capabilities = Capabilities {
    tcp: true,
    udp: UdpSupport::Native,
    multiplexed: true,
    requires_privilege: false,
};

/// Registers the `tsubasa` outbound.
#[derive(Debug, Default, Clone, Copy)]
pub struct TsubasaFactory;

impl SettingsFactory for TsubasaFactory {
    fn type_name(&self) -> &'static str {
        "tsubasa"
    }

    fn validate(&self, value: &serde_json::Value) -> Result<ValidatedSettings, Vec<SettingsError>> {
        Ok(Box::new(Arc::new(Settings::from_json(value)?)))
    }

    fn capabilities(&self, _: &ValidatedSettings) -> Capabilities {
        CAPABILITIES
    }

    fn effective_fields(&self, settings: &ValidatedSettings) -> Vec<(&'static str, FactValue)> {
        let Some(s) = settings.downcast_ref::<Arc<Settings>>() else {
            return Vec::new();
        };
        vec![
            ("server_port", FactValue::Number(s.server.port.into())),
            ("address", FactValue::Text(s.address.to_string())),
            ("fec", FactValue::Flag(s.fec)),
            ("obfs", FactValue::Flag(s.obfs)),
            ("paths", FactValue::Number(s.paths.into())),
            ("pq", FactValue::Flag(s.pq)),
            (
                "streams",
                s.streams
                    .map_or_else(|| FactValue::Text("auto".into()), FactValue::Flag),
            ),
            (
                "transport",
                FactValue::Text(
                    if matches!(s.carrier, Carrier::Tcp(_)) {
                        "faketcp"
                    } else {
                        "udp"
                    }
                    .into(),
                ),
            ),
        ]
    }

    fn references(&self, _: &ValidatedSettings) -> Vec<ComponentRef> {
        Vec::new()
    }

    fn server_domains(&self, settings: &ValidatedSettings) -> Vec<(String, DomainName)> {
        let Some(s) = settings.downcast_ref::<Arc<Settings>>() else {
            return Vec::new();
        };
        self.server_name(settings)
            .map(|name| ("server".into(), name))
            .into_iter()
            .chain(
                s.also
                    .iter()
                    .enumerate()
                    .filter_map(|(i, address)| match address {
                        Target::Domain(name, _) => Some((format!("also/{i}"), name.clone())),
                        Target::Socket(_) => None,
                    }),
            )
            .collect()
    }

    fn server_name(&self, settings: &ValidatedSettings) -> Option<DomainName> {
        match &settings.downcast_ref::<Arc<Settings>>()?.server.host {
            Host::Domain(name) => Some(name.clone()),
            Host::Ip(_) => None,
        }
    }
}

impl OutboundFactory for TsubasaFactory {
    fn build(
        &self,
        settings: &ValidatedSettings,
        ctx: BuildContext,
    ) -> Result<Arc<dyn Dialer>, BuildError> {
        let settings = settings
            .downcast_ref::<Arc<Settings>>()
            .ok_or("settings were not validated by the Tsubasa factory")?;
        if ctx.detoured {
            return Err("Tsubasa does not support detour".into());
        }
        if matches!(settings.carrier, Carrier::Tcp(_)) && ctx.direct_dialer.is_none() {
            return Err("Tsubasa TCP needs a protected direct dialer".into());
        }
        let network = Arc::new(Notify::new());
        let connector = Connector {
            network: network.clone(),
            direct: ctx.direct_dialer,
            #[cfg(target_os = "ios")]
            base_dir: ctx.base_dir,
            #[cfg(not(target_os = "ios"))]
            key: Arc::default(),
            settings: settings.clone(),
            egress: ctx.direct_udp.ok_or("Tsubasa needs direct UDP sockets")?,
            node_resolver: ctx.node_resolver,
            strategy: ctx.strategy,
            pool: ctx.pool,
            compact: ctx.compact,
            cancel: ctx.cancel.clone(),
        };
        let sessions = SessionPool::new(
            Arc::new(connector),
            PoolOptions {
                max_sessions: NonZeroUsize::MIN,
                max_streams: PEER_LIMIT,
                idle_timeout: Duration::from_secs(60),
                strategy: Strategy::Fill,
            },
            &ctx.cancel,
        );
        Ok(Arc::new(Outbound {
            network,
            local: settings.address,
            sessions,
            resolver: ctx.destination_resolver,
            strategy: ctx.strategy,
            cancel: ctx.cancel,
        }))
    }
}

struct Outbound {
    network: Arc<Notify>,
    local: Addresses,
    sessions: SessionPool,
    resolver: Arc<dyn Resolver>,
    strategy: ResolveStrategy,
    cancel: CancellationToken,
}

fn no_destination() -> FlowError {
    FlowError::new(
        FlowErrorKind::Unsupported,
        "no destination matches the Tsubasa tunnel address families",
    )
}

fn cancelled() -> FlowError {
    FlowError::new(FlowErrorKind::Cancelled, "Tsubasa closed")
}

// The engine advances DirectUdp::generation on route changes and wake.
// The tunnel rebinds in place. Replacing the session here would leave two
// stacks using the same address and independent ephemeral port tables.
impl Dialer for Outbound {
    fn network_changed(&self) {
        // Wake a download even if no application write or timer is due.
        self.network.notify_waiters();
    }

    fn capabilities(&self) -> &Capabilities {
        &CAPABILITIES
    }

    fn connect<'a>(
        &'a self,
        flow: &'a FlowContext,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(async move {
            let (ips, port) = match target {
                Target::Socket(addr) => (vec![addr.ip()], addr.port()),
                Target::Domain(name, port) => {
                    let lookup =
                        self.resolver
                            .resolve_traced(name, self.strategy, flow.lookup_trace());
                    let ips = self
                        .cancel
                        .run_until_cancelled(flow.resolving(lookup))
                        .await
                        .ok_or_else(cancelled)??;
                    (ips, *port)
                }
            };
            let mut last = None;
            for ip in ips
                .into_iter()
                .filter(|ip| self.local.source(*ip).is_some())
            {
                let addr = SocketAddr::new(ip, port);
                match self
                    .sessions
                    .open_stream(Some(flow), &Target::Socket(addr))
                    .await
                {
                    Ok(stream) => {
                        flow.remote(addr);
                        return Ok(stream);
                    }
                    Err(error) => last = Some(error),
                }
            }
            Err(last.unwrap_or_else(no_destination))
        })
    }

    fn open_datagrams<'a>(
        &'a self,
        flow: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async move {
            let session = self
                .sessions
                .open_datagrams(Some(flow), flow.original_target(), UdpAddressing::PerPacket)
                .await?;
            let (resolver, strategy, cancel) =
                (self.resolver.clone(), self.strategy, self.cancel.clone());
            let trace = flow.lookup_trace();
            let local = self.local;
            let resolve: Resolve = Arc::new(move |name| {
                let (resolver, trace, cancel) = (resolver.clone(), trace.clone(), cancel.clone());
                Box::pin(async move {
                    let lookup = resolver.resolve_traced(&name, strategy, trace);
                    cancel
                        .run_until_cancelled(lookup)
                        .await
                        .ok_or_else(cancelled)??
                        .into_iter()
                        .find(|ip| local.source(*ip).is_some())
                        .ok_or_else(no_destination)
                })
            });
            Ok(DatagramSession {
                recv: session.recv,
                send: Box::pin(ResolvingSend::new(session.send, resolve)),
            })
        })
    }
}

struct Connector {
    network: Arc<Notify>,
    #[cfg(target_os = "ios")]
    base_dir: Option<std::path::PathBuf>,
    #[cfg(not(target_os = "ios"))]
    key: Arc<std::sync::OnceLock<Arc<tunnel::Keys>>>,
    direct: Option<Arc<dyn Dialer>>,
    settings: Arc<Settings>,
    egress: Arc<dyn DirectUdp>,
    node_resolver: Arc<dyn Resolver>,
    strategy: ResolveStrategy,
    pool: BufPool,
    compact: bool,
    cancel: CancellationToken,
}

impl Connector {
    // The VPN extension cannot allocate the 64 MiB Argon2 arena. A missing
    // app-prepared key should fail just this node, before creating the stack.
    #[cfg(target_os = "ios")]
    async fn psk(&self) -> Result<Arc<tunnel::Keys>, FlowError> {
        let missing = || {
            FlowError::new(
                FlowErrorKind::Auth,
                "Open Rivulet to prepare this Tsubasa node",
            )
        };
        let base = self.base_dir.clone().ok_or_else(missing)?;
        let settings = self.settings.clone();
        tokio::task::spawn_blocking(move || {
            tunnel::Keys::new(&settings, |password| crate::prepared::load(&base, password))
        })
        .await
        .map_err(|_| missing())?
        .map(Arc::new)
        .map_err(|_| missing())
    }

    // Concurrent group probes share one memory budget. Retain the key for the
    // lifetime of this outbound, including idle tunnel teardown and reconnects.
    #[cfg(not(target_os = "ios"))]
    async fn psk(&self) -> Result<Arc<tunnel::Keys>, FlowError> {
        static DERIVING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
        if let Some(key) = self.key.get() {
            return Ok(key.clone());
        }
        let permit = DERIVING.acquire().await.map_err(|_| cancelled())?;
        let cache = self.key.clone();
        let settings = self.settings.clone();
        tokio::task::spawn_blocking(move || {
            // Keep the permit even if the dial is cancelled.
            let _permit = permit;
            if let Some(key) = cache.get() {
                return Ok(key.clone());
            }
            let key = Arc::new(
                tunnel::Keys::new(&settings, Psk::derive)
                    .map_err(|_| FlowError::new(FlowErrorKind::Io, "Tsubasa key setup failed"))?,
            );
            Ok(cache.get_or_init(|| key).clone())
        })
        .await
        .map_err(|_| cancelled())?
    }
}

impl SessionConnector for Connector {
    fn connect(&self) -> BoxFuture<'_, Result<Arc<dyn Session>, FlowError>> {
        Box::pin(async move {
            let psk = self
                .cancel
                .run_until_cancelled(self.psk())
                .await
                .ok_or_else(cancelled)??;
            let capacity = if self.compact { 128 } else { 1024 };
            let (to_tunnel, outgoing) = mpsc::channel(capacity);
            let (incoming, from_tunnel) = mpsc::channel(capacity);
            let link = tunnel::Link {
                settings: self.settings.clone(),
                egress: self.egress.clone(),
                direct: self.direct.clone(),
                resolver: self.node_resolver.clone(),
                strategy: self.strategy,
                streams: None,
                outgoing: tunnel::Source::Stack(outgoing),
                incoming,
            };
            let (streams, run) = self
                .cancel
                .run_until_cancelled(link.prepare(psk, self.pool.clone(), self.network.clone()))
                .await
                .ok_or_else(cancelled)?
                .map_err(|e| {
                    FlowError::new(
                        match e.kind() {
                            std::io::ErrorKind::Unsupported => FlowErrorKind::Unsupported,
                            std::io::ErrorKind::TimedOut => FlowErrorKind::Timeout,
                            _ => FlowErrorKind::Io,
                        },
                        e,
                    )
                })?;
            let packets = Packets {
                local: self.settings.address,
                pool: self.pool.clone(),
                compact: self.compact,
                to_tunnel,
                from_tunnel,
            };
            let session = Tunnel::start(streams, packets, self.cancel.child_token(), run);
            Ok(Arc::new(session) as Arc<dyn Session>)
        })
    }
}

// A stack can serve any destination. Only feed it packets addressed to
// this tunnel, including fragments the stack itself will reassemble.
impl bridge::Hooks for Addresses {
    fn inbound(&self, packet: Vec<u8>, _: &mpsc::Sender<Vec<u8>>) -> Option<Vec<u8>> {
        self.accepts(&packet).then_some(packet)
    }
}

struct Packets {
    local: Addresses,
    pool: BufPool,
    compact: bool,
    to_tunnel: mpsc::Sender<Vec<u8>>,
    from_tunnel: mpsc::Receiver<Vec<u8>>,
}

type IpStack = LazyLock<StackHandle, Box<dyn FnOnce() -> StackHandle + Send + Sync>>;

impl Packets {
    fn prepare(mut self) -> (IpStack, impl Future<Output = ()>) {
        let (start, mut requested) = oneshot::channel();
        let pool = self.pool.clone();
        let capacity = self.to_tunnel.max_capacity();
        // Publish the driver and its handle together, without an await where
        // cancelling the first bind could strand other users of the stack.
        let handle = IpStack::new(Box::new(move || {
            let channel = bridge::channel_config(MTU).with_capacity(capacity);
            let mut config = StackConfig::default().with_pool(pool);
            if self.compact {
                config = config.with_compact_tunnel_memory();
            } else {
                // IP packets share the outer path with parity and feedback.
                // Bursty senders can miss each other in the stack's short
                // activity sample. Bound individual grants as well.
                config.tcp.recv_buffer_total = config.tcp.recv_buffer_total.min(4 << 20);
                config.tcp.recv_buffer_max = config.tcp.recv_buffer_max.min(1280 << 10);
            }
            config.tcp.segment_mtu = Some(crate::frame::TCP_MTU);
            let (stack, port) = ChannelStack::new(channel, config);
            let handle = stack.handle();
            let _ = start.send((stack, port));
            handle
        }));
        let run = async move {
            // Before the first bind there is no recipient for unsolicited IP.
            let ready = loop {
                tokio::select! {
                    biased;
                    result = &mut requested => break result,
                    packet = self.from_tunnel.recv() => if packet.is_none() { return },
                }
            };
            let Ok((stack, port)) = ready else { return };
            let hooks = self.local;
            tokio::select! {
                biased;
                () = stack.run(|at| tokio::time::sleep_until(at.into())) => {}
                () = bridge::run(port, self.from_tunnel, self.to_tunnel, &hooks, self.pool) => {}
            }
        };
        (handle, run)
    }
}

struct Tunnel {
    streams: Option<crate::streams::Handle>,
    handle: IpStack,
    local: Addresses,
    state: watch::Receiver<SessionState>,
    cancel: CancellationToken,
}

impl Tunnel {
    fn start(
        streams: Option<crate::streams::Handle>,
        packets: Packets,
        cancel: CancellationToken,
        run: impl Future<Output = ()> + Send + 'static,
    ) -> Self {
        let (notify, state) = watch::channel(SessionState::Ready);
        let local = packets.local;
        let (handle, ip) = packets.prepare();
        if streams.is_none() {
            LazyLock::force(&handle);
        }
        let session = Self {
            streams,
            handle,
            local,
            state,
            cancel: cancel.clone(),
        };
        tokio::spawn(async move {
            let _guard = cancel.clone().drop_guard();
            tokio::select! {
                biased;
                () = cancel.cancelled() => {}
                () = ip => {}
                () = run => {}
            }
            notify.send_replace(SessionState::Closed);
        });
        session
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Session for Tunnel {
    fn open_stream<'a>(&'a self, target: &'a Target) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(async move {
            let Target::Socket(remote) = target else {
                return Err(no_destination());
            };
            let local = self.local.source(remote.ip()).ok_or_else(no_destination)?;
            if let Some(streams) = &self.streams {
                return streams.connect(*remote).await;
            }
            self.handle
                .connect_tcp(SocketAddr::new(local, 0), *remote)
                .await
        })
    }

    fn open_datagrams<'a>(
        &'a self,
        _: &'a Target,
        _: UdpAddressing,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async move {
            if self.cancel.is_cancelled() {
                return Err(cancelled());
            }
            let v4 = IpAddr::V4(self.local.v4);
            match self.local.v6 {
                Some(v6) => self.handle.bind_udp(&[v4, v6.into()], 0).await,
                None => self.handle.bind_udp(&[v4], 0).await,
            }
        })
    }

    fn state(&self) -> watch::Receiver<SessionState> {
        self.state.clone()
    }
}

#[cfg(test)]
mod tests;
