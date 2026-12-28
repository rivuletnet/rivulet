//! Naive HTTP/3 sessions. A confirmed CONNECT precedes any application
//! bytes. Each target has an independent response and padding negotiation.
mod padded;

use crate::{
    Settings,
    outbound::capabilities,
    padding::{self, PaddingType},
    session, tunnel,
};
use http::{HeaderMap, HeaderValue, header::PROXY_AUTHORIZATION};
use rivulet_core::{
    addr::Target,
    buf::BufPool,
    cancel::CancellationToken,
    component::{
        BoxFuture, BuildContext, BuildError, Capabilities, Dialer, DirectUdp, ResolveStrategy,
        Resolver,
    },
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::FlowContext,
    path::PathSource,
    stream::Duplex,
};
use rivulet_tls::{ChromeProfile, ServerName};
use rivulet_transport::{
    carrier::{Host, Server},
    http3,
    pool::{PoolOptions, Session, SessionConnector, SessionPool, SessionState, Strategy},
    quic::{Client, Connection, TransportConfig},
    settings::UdpOverTcp,
};
use std::{
    num::NonZeroUsize,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::watch;

pub(super) fn build(settings: Settings, ctx: BuildContext) -> Result<Arc<dyn Dialer>, BuildError> {
    if ctx.detoured {
        return Err("Naive HTTP/3 does not support detour".into());
    }
    let egress = ctx
        .direct_udp
        .ok_or("Naive HTTP/3 needs direct UDP sockets")?;
    let mut tls = rivulet_tls::quic::ClientConfig::builder(ChromeProfile::v154());
    if let Some(pem) = settings.certificates(ctx.base_dir.as_deref())? {
        tls = tls.add_ca_pem(&pem)?;
    }
    let name = settings
        .server_name
        .parse()
        .map(ServerName::Ip)
        .unwrap_or_else(|_| ServerName::Dns(settings.server_name));
    let host = match settings.server {
        crate::Server::Domain(name) => Host::Domain(name),
        crate::Server::Ip(ip) => Host::Ip(ip),
    };
    let authorization = settings
        .credentials
        .map(|(user, password)| {
            let mut header = HeaderValue::from_str(&session::basic(&user, &password))?;
            header.set_sensitive(true);
            Ok::<_, http::header::InvalidHeaderValue>(header)
        })
        .transpose()?;
    let mut transport = TransportConfig::default();
    let (stream, connection): (u32, u32) = if ctx.compact { (2, 4) } else { (6, 15) };
    transport
        .max_concurrent_bidi_streams(0u32.into())
        .stream_receive_window((stream << 20).into())
        .receive_window((connection << 20).into());
    let connector = Connector {
        client: Client::new(egress.clone(), tls.build()?, transport).with_combined_driver(),
        server: Server {
            host,
            port: settings.server_port,
        },
        name,
        resolver: ctx.node_resolver,
        strategy: ctx.strategy,
        authorization,
        buffers: ctx.pool.clone(),
    };
    let sessions = SessionPool::new(
        Arc::new(connector),
        PoolOptions {
            max_sessions: NonZeroUsize::new(2).unwrap(),
            max_streams: NonZeroUsize::new(100).unwrap(),
            idle_timeout: Duration::from_secs(25),
            strategy: Strategy::Fill,
        },
        &ctx.cancel,
    );
    Ok(Arc::new(Outbound {
        capabilities: capabilities(settings.udp_over_tcp.is_some()),
        buffers: ctx.pool,
        uot: settings.udp_over_tcp,
        network: Mutex::new(Network {
            generation: egress.generation(),
            opening: CancellationToken::new(),
        }),
        egress,
        sessions,
    }))
}

struct Outbound {
    capabilities: Capabilities,
    buffers: BufPool,
    uot: Option<UdpOverTcp>,
    network: Mutex<Network>,
    egress: Arc<dyn DirectUdp>,
    sessions: SessionPool,
}

struct Network {
    generation: u64,
    opening: CancellationToken,
}

impl Outbound {
    // Invalidation retires existing sessions without disrupting traffic.
    // Cancel pending opens, too, so a dead path cannot occupy a pool slot.
    fn refresh(&self, force: bool) -> CancellationToken {
        let mut network = self.network.lock().unwrap();
        let current = self.egress.generation();
        if force || network.generation != current {
            self.sessions.network_changed();
            network.opening.cancel();
            network.opening = CancellationToken::new();
            network.generation = current;
        }
        network.opening.clone()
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
            let network = self.refresh(false);
            let open = async {
                if flow.retry {
                    self.sessions
                        .open_stream_on_new_session(Some(flow), target)
                        .await
                } else {
                    self.sessions.open_stream(Some(flow), target).await
                }
            };
            tokio::select! {
                biased;
                _ = network.cancelled() => Err(FlowError::new(FlowErrorKind::Cancelled, "network changed during HTTP/3 CONNECT")),
                // Include waiting for control-stream credit and response
                // headers even when a peer keeps the QUIC session alive.
                result = tokio::time::timeout(Duration::from_secs(15), open) => result.map_err(|_| {
                    FlowError::new(FlowErrorKind::Timeout, "Naive HTTP/3 CONNECT timed out")
                })?,
            }
        })
    }

    fn open_datagrams<'a>(
        &'a self,
        flow: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async move {
            let uot = self.uot.ok_or_else(|| {
                FlowError::new(
                    FlowErrorKind::Unsupported,
                    "Naive UDP requires udp_over_tcp",
                )
            })?;
            Ok(uot.session(
                self.connect(flow, &uot.target()).await?,
                self.buffers.clone(),
            ))
        })
    }

    fn network_changed(&self) {
        self.refresh(true);
    }
}

struct Connector {
    client: Client,
    server: Server,
    name: ServerName,
    resolver: Arc<dyn Resolver>,
    strategy: ResolveStrategy,
    authorization: Option<HeaderValue>,
    buffers: BufPool,
}

impl SessionConnector for Connector {
    fn connect(&self) -> BoxFuture<'_, Result<Arc<dyn Session>, FlowError>> {
        Box::pin(async move {
            let connection = self
                .client
                .connect_server(
                    &self.server,
                    &self.name,
                    self.resolver.as_ref(),
                    self.strategy,
                )
                .await?;
            let http = http3::Client::traced(&connection).await?;
            Ok(Arc::new(TunnelSession {
                path: connection.path(),
                connection,
                http,
                authorization: self.authorization.clone(),
                buffers: self.buffers.clone(),
            }) as Arc<dyn Session>)
        })
    }
}

struct TunnelSession {
    path: Arc<dyn PathSource>,
    connection: Connection,
    http: http3::Client,
    authorization: Option<HeaderValue>,
    buffers: BufPool,
}

impl Session for TunnelSession {
    fn trace(&self) -> Option<&rivulet_core::session::SessionTrace> {
        self.http.trace()
    }
    fn retired(&self) {
        use rivulet_core::session::{SessionPhase, SessionProtocol, SessionSignal};
        if let Some(trace) = self.trace() {
            trace.note(
                SessionProtocol::Http3,
                SessionPhase::Draining,
                SessionSignal::Retired,
                None,
                None,
                None,
            );
        }
    }
    fn state(&self) -> watch::Receiver<SessionState> {
        self.http.state()
    }
    fn path(&self) -> Option<Arc<dyn PathSource>> {
        Some(self.path.clone())
    }
    fn rtt(&self) -> Option<Duration> {
        Some(self.connection.quinn().rtt())
    }
    fn open_stream<'a>(&'a self, target: &'a Target) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(async move {
            let authority = session::authority(target)
                .parse()
                .map_err(|error| FlowError::new(FlowErrorKind::Protocol, error))?;
            let mut headers = HeaderMap::new();
            headers.insert(
                "padding",
                HeaderValue::from_str(&padding::header_value()).expect("printable padding"),
            );
            headers.insert(
                "padding-type-request",
                HeaderValue::from_static(padding::TYPE_REQUEST),
            );
            if let Some(value) = &self.authorization {
                headers.insert(PROXY_AUTHORIZATION, value.clone());
            }
            let (response, body) = self
                .http
                .connect_tunnel(&authority, &headers, self.buffers.clone())
                .await?;
            let headers = response.headers();
            let negotiation = padding::negotiate_fields(
                headers
                    .get_all("padding-type-reply")
                    .iter()
                    .map(|value| value.to_str().unwrap_or("")),
                headers.contains_key("padding"),
            );
            match tunnel::check_response(&response.status().as_u16(), negotiation)
                .map_err(tunnel::response_error)?
            {
                PaddingType::None => Ok(body),
                PaddingType::Variant1 => Ok(padded::duplex(body, self.buffers.clone())),
            }
        })
    }
}
