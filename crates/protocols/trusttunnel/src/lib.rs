//! TrustTunnel 1.0 outbound. TCP has one HTTP CONNECT stream per flow,
//! UDP and ICMP each share one lazily opened stream in the session.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod packets;
mod settings;
mod wire;

use http::{
    HeaderMap, HeaderValue, StatusCode,
    header::{PROXY_AUTHORIZATION, USER_AGENT},
    uri::Authority,
};
use rivulet_core::{
    addr::{DomainName, Target},
    component::{
        BoxFuture, BuildContext, BuildError, Capabilities, ComponentRef, Dialer, DirectUdp,
        FactValue, FileRef, OutboundFactory, SettingsError, SettingsFactory, UdpSupport,
        ValidatedSettings,
    },
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, Milestone, Network},
    path::PathSource,
    stream::Duplex,
};
use rivulet_transport::{
    carrier::Host,
    pool::{
        PoolOptions, Session, SessionConnector, SessionPool, SessionState, Strategy, UdpAddressing,
    },
    settings::tls::valid_pem,
    tunnel,
};
use settings::Settings;
use std::{
    num::NonZeroUsize,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{Mutex as AsyncMutex, watch},
    time,
};
use wire::Kind;

const CAPABILITIES: Capabilities = Capabilities {
    tcp: true,
    udp: UdpSupport::OverStream,
    multiplexed: true,
    requires_privilege: false,
};
const TIMEOUT: Duration = Duration::from_secs(30);
const PROBE_TIMEOUT: Duration = Duration::from_secs(7);

/// Registers the `trusttunnel` outbound.
#[derive(Debug, Default, Clone, Copy)]
pub struct TrustTunnelFactory;

impl SettingsFactory for TrustTunnelFactory {
    fn type_name(&self) -> &'static str {
        "trusttunnel"
    }

    fn validate(&self, value: &serde_json::Value) -> Result<ValidatedSettings, Vec<SettingsError>> {
        Ok(Box::new(Settings::parse(value)?))
    }

    fn capabilities(&self, _: &ValidatedSettings) -> Capabilities {
        CAPABILITIES
    }

    fn effective_fields(&self, settings: &ValidatedSettings) -> Vec<(&'static str, FactValue)> {
        let Some(s) = settings.downcast_ref::<Settings>() else {
            return Vec::new();
        };
        vec![
            ("server_port", FactValue::Number(s.server.port.into())),
            ("quic", FactValue::Flag(s.quic)),
        ]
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
        valid_pem(content)
            .then_some(())
            .ok_or_else(|| "invalid PEM certificate".into())
    }
}

impl OutboundFactory for TrustTunnelFactory {
    fn build(
        &self,
        settings: &ValidatedSettings,
        ctx: BuildContext,
    ) -> Result<Arc<dyn Dialer>, BuildError> {
        let settings = settings
            .downcast_ref::<Settings>()
            .ok_or("settings were not validated by the TrustTunnel factory")?;
        let transport =
            tunnel::Connector::new(&settings.server, &settings.tls, settings.quic, &ctx)?;
        let egress = ctx.direct_udp.filter(|_| settings.quic);
        let connector = Connector {
            transport,
            credentials: settings.credentials.clone(),
            config: Arc::new(packets::Config {
                buffers: ctx.pool,
                compact: ctx.compact,
                resolver: ctx.destination_resolver,
                strategy: ctx.strategy,
            }),
        };
        let connector = Arc::new(connector);
        let options = PoolOptions {
            max_sessions: NonZeroUsize::new(2).unwrap(),
            max_streams: NonZeroUsize::new(if ctx.compact { 64 } else { 256 }).unwrap(),
            idle_timeout: Duration::from_secs(25),
            strategy: Strategy::Fill,
        };
        // Endpoint 1.3.1 can lose an entire UDP reply when large TCP
        // responses compete on the same QUIC connection. Share a separate
        // on-demand connection among packet flows. H2 keeps a single pool.
        let packets = settings
            .quic
            .then(|| SessionPool::new(connector.clone(), options, &ctx.cancel));
        Ok(Arc::new(Outbound {
            sessions: SessionPool::new(connector, options, &ctx.cancel),
            packets,
            generation: Mutex::new(egress.as_ref().map_or(0, |e| e.generation())),
            egress,
        }))
    }
}

struct Outbound {
    sessions: SessionPool,
    packets: Option<SessionPool>,
    generation: Mutex<u64>,
    egress: Option<Arc<dyn DirectUdp>>,
}

impl Outbound {
    fn refresh(&self, force: bool) {
        let mut generation = self.generation.lock().unwrap();
        let current = self.egress.as_ref().map_or(0, |e| e.generation());
        for pool in [Some(&self.sessions), self.packets.as_ref()]
            .into_iter()
            .flatten()
        {
            if *generation != current {
                pool.network_changed();
            } else if force {
                pool.invalidate();
            }
        }
        *generation = current;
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
            self.sessions.open_stream(Some(flow), target).await
        })
    }

    fn open_datagrams<'a>(
        &'a self,
        flow: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async move {
            self.refresh(flow.retry);
            self.packets
                .as_ref()
                .unwrap_or(&self.sessions)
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
    transport: tunnel::Connector,
    credentials: HeaderValue,
    config: Arc<packets::Config>,
}

impl SessionConnector for Connector {
    fn connect(&self) -> BoxFuture<'_, Result<Arc<dyn Session>, FlowError>> {
        Box::pin(async move {
            let transport = self.transport.connect().await?;
            Ok(Arc::new(Tunnel {
                transport,
                credentials: self.credentials.clone(),
                config: self.config.clone(),
                udp: AsyncMutex::default(),
                icmp: AsyncMutex::default(),
                checking: AsyncMutex::new(()),
            }) as Arc<dyn Session>)
        })
    }
}

fn timed_out(error: time::error::Elapsed) -> FlowError {
    FlowError::new(FlowErrorKind::Timeout, error)
}

struct Tunnel {
    transport: tunnel::Session,
    credentials: HeaderValue,
    config: Arc<packets::Config>,
    udp: AsyncMutex<Option<Arc<packets::Dispatch>>>,
    icmp: AsyncMutex<Option<Arc<packets::Dispatch>>>,
    checking: AsyncMutex<()>,
}

impl Tunnel {
    fn authentication_failed(&self) -> FlowError {
        self.transport.close();
        FlowError::new(FlowErrorKind::Auth, "TrustTunnel authentication failed")
    }

    async fn request(&self, authority: &Authority, application: &str) -> Result<Duplex, FlowError> {
        let mut headers = HeaderMap::with_capacity(2);
        let mut agent = std::env::consts::OS.to_owned();
        if !application.is_empty() {
            agent.push(' ');
            agent.push_str(application);
        }
        headers.insert(
            USER_AGENT,
            HeaderValue::from_str(&agent).expect("ASCII user agent"),
        );
        headers.insert(PROXY_AUTHORIZATION, self.credentials.clone());
        let (response, stream) = match self.transport.connect_tunnel(authority, &headers).await {
            Ok(response) => response,
            // TrustTunnel sections 9.2 and 10 allow a connection-level
            // authentication challenge in place of HTTP status 407.
            Err(e) if self.transport.peer_error(&e) == Some(0x1f) => {
                return Err(self.authentication_failed());
            }
            Err(e) => return Err(e),
        };
        let status = response.status();
        match status {
            StatusCode::OK => Ok(stream),
            StatusCode::PROXY_AUTHENTICATION_REQUIRED | StatusCode::UNAUTHORIZED => {
                Err(self.authentication_failed())
            }
            _ => {
                let error = FlowError::new(
                    FlowErrorKind::Refused,
                    format!("TrustTunnel refused CONNECT ({})", status.as_u16()),
                );
                Err(if authority.port().is_some() {
                    error.with_destination_reply()
                } else {
                    error
                })
            }
        }
    }

    async fn connect(&self, authority: Authority, application: &str) -> Result<Duplex, FlowError> {
        // Only a stalled request probes. Concurrent callers share a single
        // health check and no background traffic keeps idle sessions alive.
        let probe = async {
            time::sleep(PROBE_TIMEOUT).await;
            if let Ok(_guard) = self.checking.try_lock() {
                let check = Authority::from_static("_check");
                let result = time::timeout(PROBE_TIMEOUT, self.request(&check, ""))
                    .await
                    .map_err(timed_out)
                    .and_then(|r| r);
                if let Err(e) = result {
                    self.transport.close();
                    return Err(e);
                }
            }
            std::future::pending().await
        };
        tokio::select! {
            result = time::timeout(TIMEOUT, self.request(&authority, application)) => result.map_err(timed_out)?,
            failure = probe => failure,
        }
    }
}

impl Session for Tunnel {
    fn open_stream<'a>(&'a self, target: &'a Target) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        self.open_stream_with_flow(None, target)
    }

    fn open_stream_with_flow<'a>(
        &'a self,
        flow: Option<&'a FlowContext>,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(async move {
            let address = match target {
                Target::Socket(addr) => addr.to_string(),
                Target::Domain(name, port) => format!("{}:{port}", name.as_str()),
            };
            let authority = Authority::try_from(address)
                .map_err(|e| FlowError::new(FlowErrorKind::Protocol, e))?;
            if let Some(flow) = flow {
                flow.reached(Milestone::Requested);
            }
            let stream = self.connect(authority, "Rivulet").await?;
            // The endpoint answers 200 once it connected to the target.
            if let Some(flow) = flow {
                flow.reached(Milestone::Confirmed);
            }
            Ok(stream)
        })
    }

    fn open_datagrams_with_flow<'a>(
        &'a self,
        flow: Option<&'a FlowContext>,
        _: &'a Target,
        _: UdpAddressing,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async move {
            let (kind, slot) = match flow.map(|f| f.network) {
                Some(Network::Icmp) => (Kind::Icmp, &self.icmp),
                Some(Network::Udp) | None => (Kind::Udp, &self.udp),
                _ => {
                    return Err(FlowError::new(
                        FlowErrorKind::Unsupported,
                        "TrustTunnel carries only UDP and ICMP datagrams",
                    ));
                }
            };
            let mut slot = slot.lock().await;
            if let Some(dispatch) = slot.as_ref()
                && let Some(session) = dispatch.open(flow)
            {
                return Ok(session);
            }
            let name = kind.authority();
            let stream = self.connect(Authority::from_static(name), name).await?;
            let dispatch = packets::Dispatch::start(kind, stream, self.config.clone());
            let session = dispatch.open(flow).ok_or_else(|| {
                FlowError::new(FlowErrorKind::Protocol, "TrustTunnel packet stream closed")
            })?;
            *slot = Some(dispatch);
            Ok(session)
        })
    }

    fn state(&self) -> watch::Receiver<SessionState> {
        self.transport.state()
    }

    fn path(&self) -> Option<Arc<dyn PathSource>> {
        self.transport.path()
    }

    fn rtt(&self) -> Option<Duration> {
        self.transport.rtt()
    }
}
