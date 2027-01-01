use crate::{capsule::Routes, link::Link, settings::Settings};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    component::{
        BoxFuture, BuildContext, BuildError, Capabilities, ComponentRef, Dialer, DirectUdp,
        FileRef, OutboundFactory, ResolveStrategy, Resolver, SettingsError, SettingsFactory,
        ValidatedSettings,
    },
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, Network},
    path::PathSource,
    stream::Duplex,
    tag::Tag,
};
use rivulet_netstack::{
    channel::ChannelConfig,
    resolve::{Resolve, ResolvingSend},
    stack::{ChannelStack, StackConfig, StackDialer},
};
use rivulet_transport::{
    carrier::Host,
    pool::{
        PoolOptions, Session, SessionConnector, SessionPool, SessionState, Strategy, UdpAddressing,
    },
    settings::tls::valid_pem,
    tunnel,
};
use std::{
    net::{IpAddr, SocketAddr},
    num::NonZeroUsize,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::watch, task::JoinHandle, time::timeout};

/// Registers the MASQUE CONNECT-IP client.
#[derive(Debug, Clone, Copy, Default)]
pub struct MasqueFactory;

impl SettingsFactory for MasqueFactory {
    fn type_name(&self) -> &'static str {
        "masque"
    }

    fn validate(&self, value: &serde_json::Value) -> Result<ValidatedSettings, Vec<SettingsError>> {
        Ok(Box::new(Arc::new(Settings::from_json(value)?)))
    }

    fn capabilities(&self, settings: &ValidatedSettings) -> Capabilities {
        settings
            .downcast_ref::<Arc<Settings>>()
            .expect("validated MASQUE settings")
            .capabilities()
    }

    fn references(&self, _: &ValidatedSettings) -> Vec<ComponentRef> {
        Vec::new()
    }

    fn server_name(&self, settings: &ValidatedSettings) -> Option<DomainName> {
        match &settings.downcast_ref::<Arc<Settings>>()?.server.host {
            Host::Domain(name) => Some(name.clone()),
            Host::Ip(_) => None,
        }
    }

    fn files(&self, settings: &ValidatedSettings) -> Vec<FileRef> {
        settings
            .downcast_ref::<Arc<Settings>>()
            .and_then(|s| s.tls.file("/tls"))
            .into_iter()
            .collect()
    }

    fn check_file(&self, _: &ValidatedSettings, _: &FileRef, content: &[u8]) -> Result<(), String> {
        if valid_pem(content) {
            Ok(())
        } else {
            Err("invalid PEM certificate".into())
        }
    }
}

impl OutboundFactory for MasqueFactory {
    fn build(
        &self,
        settings: &ValidatedSettings,
        ctx: BuildContext,
    ) -> Result<Arc<dyn Dialer>, BuildError> {
        let s = settings
            .downcast_ref::<Arc<Settings>>()
            .ok_or("wrong MASQUE settings")?;
        let connector = Connector {
            http: tunnel::Connector::for_ip(&s.server, &s.tls, s.quic, &ctx)?,
            settings: s.clone(),
            buffers: ctx.pool,
            resolver: ctx.destination_resolver,
            strategy: ctx.strategy,
            compact: ctx.compact,
        };
        let sessions = SessionPool::new(
            Arc::new(connector),
            PoolOptions {
                max_sessions: NonZeroUsize::MIN,
                max_streams: NonZeroUsize::new(4096).unwrap(),
                idle_timeout: Duration::from_secs(60),
                strategy: Strategy::Fill,
            },
            &ctx.cancel,
        );
        Ok(Arc::new(Outbound {
            capabilities: s.capabilities(),
            generation: Mutex::new(ctx.direct_udp.as_ref().map(|d| d.generation())),
            egress: ctx.direct_udp,
            sessions,
        }))
    }
}

struct Outbound {
    capabilities: Capabilities,
    generation: Mutex<Option<u64>>,
    egress: Option<Arc<dyn DirectUdp>>,
    sessions: SessionPool,
}

impl Outbound {
    fn refresh(&self, force: bool) {
        let mut generation = self.generation.lock().unwrap();
        let current = self.egress.as_ref().map(|d| d.generation());
        if *generation != current {
            self.sessions.network_changed();
            *generation = current;
        } else if force {
            self.sessions.invalidate();
        }
    }
}

impl Dialer for Outbound {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    fn connect<'a>(
        &'a self,
        flow: &'a FlowContext,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(async move {
            self.refresh(flow.retry);
            self.sessions.open_stream(Some(flow), target).await
        })
    }

    fn open_datagrams<'a>(
        &'a self,
        flow: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async move {
            self.refresh(false);
            self.sessions
                .open_datagrams(Some(flow), flow.original_target(), UdpAddressing::PerPacket)
                .await
        })
    }

    fn carries_icmp(&self) -> bool {
        true
    }
    fn network_changed(&self) {
        self.refresh(true);
    }
}

struct Connector {
    http: tunnel::Connector,
    settings: Arc<Settings>,
    buffers: BufPool,
    resolver: Arc<dyn Resolver>,
    strategy: ResolveStrategy,
    compact: bool,
}

impl SessionConnector for Connector {
    fn connect(&self) -> BoxFuture<'_, Result<Arc<dyn Session>, FlowError>> {
        Box::pin(async move {
            let http = Arc::new(self.http.connect().await?);
            let link = timeout(
                Duration::from_secs(10),
                Link::open(&http, &self.settings, self.buffers.clone()),
            )
            .await
            .map_err(|_| {
                FlowError::new(FlowErrorKind::Timeout, "CONNECT-IP negotiation timed out")
            })??;
            let channel = ChannelConfig::default()
                .with_mtu(link.mtu)
                .with_capacity(if self.compact { 128 } else { 1024 });
            let mut config = StackConfig::default().with_pool(self.buffers.clone());
            if self.compact {
                config = config.with_compact_tunnel_memory();
            }
            let (stack, port) = ChannelStack::new(channel, config);
            let dialer = stack.handle().dialer(&link.locals);
            let locals = link.locals.clone();
            let routes = link.routes.subscribe();
            let (notify, state) = watch::channel(SessionState::Ready);
            let mut upstream = http.state();
            let transport = http.clone();
            let driver = tokio::spawn(async move {
                // GOAWAY forbids new HTTP requests. Every inner flow uses
                // the existing CONNECT-IP request, even after GOAWAY.
                tokio::select! {
                    _ = link.run(port) => {}
                    _ = stack.run(|at| tokio::time::sleep_until(at.into())) => {}
                    _ = upstream.wait_for(|state| *state == SessionState::Closed) => {}
                }
                notify.send_replace(SessionState::Closed);
                transport.close();
            });
            Ok(Arc::new(Tunnel {
                http,
                driver,
                state,
                dialer,
                locals,
                routes,
                strategy: self.strategy,
                resolver: self.resolver.clone(),
            }) as Arc<dyn Session>)
        })
    }
}

struct Tunnel {
    http: Arc<tunnel::Session>,
    driver: JoinHandle<()>,
    state: watch::Receiver<SessionState>,
    dialer: StackDialer,
    locals: Arc<[IpAddr]>,
    routes: watch::Receiver<Routes>,
    resolver: Arc<dyn Resolver>,
    strategy: ResolveStrategy,
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.driver.abort();
        self.http.close();
    }
}

fn no_route() -> FlowError {
    FlowError::new(
        FlowErrorKind::Unsupported,
        "no usable CONNECT-IP address or route for the destination",
    )
}

fn reachable(locals: &[IpAddr], routes: &Routes, ip: IpAddr, network: Network) -> bool {
    locals.iter().any(|l| l.is_ipv4() == ip.is_ipv4())
        && routes.allows(ip, network.ip_protocol(ip.is_ipv6()))
}

impl Tunnel {
    async fn dial(&self, flow: &FlowContext, target: &Target) -> Result<Duplex, FlowError> {
        let (ips, port) = match target {
            Target::Socket(a) => (vec![a.ip()], a.port()),
            Target::Domain(name, port) => (
                self.resolver
                    .resolve_traced(name, self.strategy, flow.lookup_trace())
                    .await?,
                *port,
            ),
        };
        let mut last = None;
        for ip in ips {
            if !reachable(&self.locals, &self.routes.borrow(), ip, Network::Tcp) {
                continue;
            }
            let addr = SocketAddr::new(ip, port);
            match self.dialer.connect(flow, &Target::Socket(addr)).await {
                Ok(stream) => {
                    flow.remote(addr);
                    return Ok(stream);
                }
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(no_route))
    }

    async fn datagrams(&self, flow: &FlowContext) -> Result<DatagramSession, FlowError> {
        let session = self.dialer.open_datagrams(flow).await?;
        let (resolver, strategy) = (self.resolver.clone(), self.strategy);
        let (locals, routes, network) = (self.locals.clone(), self.routes.clone(), flow.network);
        let trace = flow.lookup_trace();
        let resolve: Resolve = Arc::new(move |name| {
            let trace = trace.clone();
            let (resolver, locals, routes) = (resolver.clone(), locals.clone(), routes.clone());
            Box::pin(async move {
                resolver
                    .resolve_traced(&name, strategy, trace)
                    .await?
                    .into_iter()
                    .find(|ip| reachable(&locals, &routes.borrow(), *ip, network))
                    .ok_or_else(no_route)
            })
        });
        Ok(DatagramSession {
            recv: session.recv,
            send: Box::pin(ResolvingSend::new(session.send, resolve)),
        })
    }
}

impl Session for Tunnel {
    fn open_stream<'a>(&'a self, target: &'a Target) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(async move {
            let flow = FlowContext::new(
                Network::Tcp,
                Tag::new("masque").unwrap(),
                SocketAddr::new(self.locals[0], 0),
                target.clone(),
                Default::default(),
            );
            self.dial(&flow, target).await
        })
    }

    fn open_stream_with_flow<'a>(
        &'a self,
        flow: Option<&'a FlowContext>,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        match flow {
            Some(flow) => Box::pin(self.dial(flow, target)),
            None => self.open_stream(target),
        }
    }

    fn open_datagrams_with_flow<'a>(
        &'a self,
        flow: Option<&'a FlowContext>,
        _: &'a Target,
        _: UdpAddressing,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async move {
            let flow = flow.ok_or_else(|| {
                FlowError::new(FlowErrorKind::Protocol, "CONNECT-IP requires a packet flow")
            })?;
            self.datagrams(flow).await
        })
    }

    fn state(&self) -> watch::Receiver<SessionState> {
        self.state.clone()
    }
    fn path(&self) -> Option<Arc<dyn PathSource>> {
        self.http.path()
    }
    fn rtt(&self) -> Option<Duration> {
        self.http.rtt()
    }
}
