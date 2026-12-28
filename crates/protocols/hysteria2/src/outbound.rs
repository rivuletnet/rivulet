use crate::{
    auth, brutal,
    settings::{Congestion, Settings},
    socket, udp, wire,
};
use futures_util::{StreamExt, stream::FuturesUnordered};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    component::{
        BoxFuture, BuildContext, BuildError, Capabilities, ComponentRef, Dialer, DirectUdp,
        FileRef, OutboundFactory, ResolveStrategy, Resolver, SettingsError, SettingsFactory,
        UdpSupport, ValidatedSettings,
    },
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, Milestone},
    stream::Duplex,
};
use rivulet_tls::{ServerName, crypto};
use rivulet_transport::{
    carrier::{ATTEMPT_DELAY, Host, Server},
    http3,
    pool::{
        PEER_LIMIT, PoolOptions, Session, SessionConnector, SessionPool, SessionState, Strategy,
        UdpAddressing,
    },
    quic::{Client, Connection, Peer, TransportConfig},
    settings::tls::valid_pem,
};
use std::{
    net::{IpAddr, SocketAddr},
    num::NonZeroUsize,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::watch, time};

const CAPABILITIES: Capabilities = Capabilities {
    tcp: true,
    udp: UdpSupport::Native,
    multiplexed: true,
    requires_privilege: false,
};
const AUTH_TIMEOUT: Duration = Duration::from_secs(10);

/// Registers the Hysteria2 outbound.
#[derive(Debug, Clone, Copy, Default)]
pub struct Hysteria2Factory;

impl SettingsFactory for Hysteria2Factory {
    fn type_name(&self) -> &'static str {
        "hysteria2"
    }

    fn validate(&self, value: &serde_json::Value) -> Result<ValidatedSettings, Vec<SettingsError>> {
        Ok(Box::new(Settings::from_json(value)?))
    }

    fn capabilities(&self, _: &ValidatedSettings) -> Capabilities {
        CAPABILITIES
    }

    fn references(&self, _: &ValidatedSettings) -> Vec<ComponentRef> {
        Vec::new()
    }

    fn server_name(&self, settings: &ValidatedSettings) -> Option<DomainName> {
        match &settings.downcast_ref::<Settings>()?.server.host {
            Host::Domain(name) => Some(name.clone()),
            Host::Ip(_) => None,
        }
    }

    fn files(&self, settings: &ValidatedSettings) -> Vec<FileRef> {
        settings
            .downcast_ref::<Settings>()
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

impl OutboundFactory for Hysteria2Factory {
    fn build(
        &self,
        settings: &ValidatedSettings,
        ctx: BuildContext,
    ) -> Result<Arc<dyn Dialer>, BuildError> {
        let settings = settings
            .downcast_ref::<Settings>()
            .ok_or("settings were not validated by the Hysteria2 factory")?;
        let egress = ctx.direct_udp.ok_or("Hysteria2 needs direct UDP sockets")?;
        let tls = settings.tls.quic_config(ctx.base_dir.as_deref())?;
        let connector = Connector {
            egress: egress.clone(),
            resolver: ctx.node_resolver,
            strategy: ctx.strategy,
            server: settings.server.clone(),
            name: settings.tls.server_name(&settings.server.host_text()),
            tls: tls.build()?,
            ports: settings.ports.clone(),
            interval: settings.hop_interval,
            key: settings.salamander.clone(),
            password: settings.password.clone(),
            upload: settings.upload,
            download: settings.download,
            congestion: settings.congestion,
            buffers: ctx.pool,
        };
        let sessions = SessionPool::new(
            Arc::new(connector),
            PoolOptions {
                max_sessions: NonZeroUsize::MIN,
                max_streams: PEER_LIMIT,
                idle_timeout: Duration::from_secs(25),
                strategy: Strategy::Fill,
            },
            &ctx.cancel,
        );
        Ok(Arc::new(Outbound {
            generation: Mutex::new(egress.generation()),
            egress,
            sessions,
        }))
    }
}

struct Outbound {
    generation: Mutex<u64>,
    egress: Arc<dyn DirectUdp>,
    sessions: SessionPool,
}

impl Outbound {
    fn refresh(&self, force: bool) {
        let mut generation = self.generation.lock().unwrap();
        let current = self.egress.generation();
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
        &CAPABILITIES
    }

    fn connect<'a>(
        &'a self,
        flow: &'a FlowContext,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(async move {
            self.refresh(flow.retry);
            let stream = self.sessions.open_stream(Some(flow), target).await?;
            // The server answers once it connected to the target.
            flow.reached(Milestone::Confirmed);
            Ok(stream)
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

    fn network_changed(&self) {
        self.refresh(true);
    }
}

struct Connector {
    egress: Arc<dyn DirectUdp>,
    resolver: Arc<dyn Resolver>,
    strategy: ResolveStrategy,
    server: Server,
    name: ServerName,
    tls: rivulet_tls::quic::ClientConfig,
    ports: Arc<[u16]>,
    interval: Duration,
    key: Option<Arc<zeroize::Zeroizing<String>>>,
    password: http::HeaderValue,
    upload: Option<u64>,
    download: u64,
    congestion: Congestion,
    buffers: BufPool,
}

impl Connector {
    async fn connect_at(&self, ip: IpAddr) -> Result<Authenticated, FlowError> {
        let index = crypto::random_u64() as usize % self.ports.len();
        let address = SocketAddr::new(ip, self.ports[index]);
        let mut transport = TransportConfig::default();
        transport.smooth_datagrams(true);
        // Keep a quiet tunnel warm between requests. The pool still retires
        // unused sessions independently of transport traffic.
        transport.keep_alive_interval(Some(Duration::from_secs(10)));
        let ordinary = self.congestion.factory();
        let rate = self
            .upload
            .map(|_| Arc::new(brutal::Rate::new(ordinary.clone())));
        transport.congestion_controller_factory(match &rate {
            Some(rate) => rate.clone(),
            None => ordinary,
        });
        let mut client =
            Client::new(self.egress.clone(), self.tls.clone(), transport).with_combined_driver();
        if self.ports.len() > 1 || self.key.is_some() {
            client = client.with_socket_layer(Arc::new(socket::Layer {
                peer: address,
                ports: self.ports.clone(),
                interval: self.interval,
                key: self.key.clone(),
            }));
        }
        let connection = client
            .connect(&Peer {
                address,
                name: self.name.clone(),
            })
            .await?;
        let mut http = http3::Client::new(&connection).await?;
        let request = auth::request(self.password.clone(), self.download);
        let negotiated = auth::response(http.request_headers(request).await?)?;
        if let Some(rate) = rate {
            rate.negotiate(self.upload, negotiated.receive_rate);
        }
        Ok(Authenticated::new(
            connection,
            http,
            negotiated.udp,
            self.buffers.clone(),
        ))
    }
}

impl SessionConnector for Connector {
    fn connect(&self) -> BoxFuture<'_, Result<Arc<dyn Session>, FlowError>> {
        Box::pin(async move {
            let ips = match &self.server.host {
                Host::Ip(ip) => vec![*ip],
                Host::Domain(name) => self.resolver.resolve(name, self.strategy).await?,
            };
            let mut attempts = FuturesUnordered::new();
            for (index, ip) in ips.into_iter().enumerate() {
                attempts.push(async move {
                    if index != 0 {
                        time::sleep(ATTEMPT_DELAY.saturating_mul(index as u32)).await;
                    }
                    time::timeout(AUTH_TIMEOUT, self.connect_at(ip))
                        .await
                        .map_err(|_| {
                            FlowError::new(
                                FlowErrorKind::Timeout,
                                "Hysteria2 connection or authentication timed out",
                            )
                        })?
                });
            }
            let mut first_error = None;
            while let Some(attempt) = attempts.next().await {
                match attempt {
                    Ok(session) => return Ok(Arc::new(session) as Arc<dyn Session>),
                    Err(error) if error.kind == FlowErrorKind::Auth => return Err(error),
                    Err(error) => {
                        first_error.get_or_insert(error);
                    }
                }
            }
            Err(first_error.unwrap_or_else(|| {
                FlowError::new(FlowErrorKind::Dns, "no address for the Hysteria2 server")
            }))
        })
    }
}

struct Authenticated {
    connection: Connection,
    _http: http3::Client,
    datagrams: Option<Arc<udp::Dispatch>>,
    buffers: BufPool,
    state: watch::Receiver<SessionState>,
    path: Arc<dyn rivulet_core::path::PathSource>,
}

impl Authenticated {
    fn new(connection: Connection, http: http3::Client, udp: bool, buffers: BufPool) -> Self {
        let datagrams = (udp && connection.max_datagram_size().is_some())
            .then(|| Arc::new(udp::Dispatch::new()));
        let worker = datagrams.clone();
        let transport = connection.clone();
        let (notify, state) = watch::channel(SessionState::Ready);
        tokio::spawn(async move {
            tokio::select! {
                _ = notify.closed() => {}
                () = async {
                    if let Some(worker) = worker {
                        worker.run(&transport).await;
                    } else {
                        transport.quinn().closed().await;
                    }
                } => { notify.send_replace(SessionState::Closed); }
            }
        });
        Self {
            path: connection.path(),
            connection,
            _http: http,
            datagrams,
            buffers,
            state,
        }
    }
}

impl Session for Authenticated {
    fn open_stream<'a>(&'a self, target: &'a Target) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(async move {
            let (mut send, mut recv) = self
                .connection
                .quinn()
                .open_bi()
                .await
                .map_err(|error| FlowError::new(FlowErrorKind::Protocol, error))?;
            send.write_all(&wire::tcp_request(target))
                .await
                .map_err(|error| FlowError::new(FlowErrorKind::Protocol, error))?;
            wire::tcp_response(&mut recv).await?;
            Ok(self
                .connection
                .adapt_stream(send, recv, self.buffers.clone()))
        })
    }

    fn rtt(&self) -> Option<Duration> {
        Some(self.connection.quinn().rtt())
    }

    fn path(&self) -> Option<Arc<dyn rivulet_core::path::PathSource>> {
        Some(self.path.clone())
    }

    fn open_datagrams<'a>(
        &'a self,
        _: &'a Target,
        _: UdpAddressing,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async move {
            self.datagrams
                .as_ref()
                .ok_or_else(|| {
                    FlowError::new(
                        FlowErrorKind::Unsupported,
                        "Hysteria2 server does not support UDP relay",
                    )
                })?
                .open(self.connection.clone(), self.buffers.clone())
        })
    }

    fn state(&self) -> watch::Receiver<SessionState> {
        self.state.clone()
    }
}
