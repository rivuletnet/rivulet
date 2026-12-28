//! Carriers: byte streams to a proxy server that already went through TLS and
//! the transport. A protocol writes its own header on a carrier and never
//! sees what is underneath.
//!
//! [`assemble`] builds the connector from an outbound's settings: dial the
//! server through the outbound's dialer (the system dialer or a `detour`),
//! then TLS, then the transport's [`StreamLayer`]. Multiplexed transports
//! (gRPC, HTTP/2) implement [`CarrierConnector`] themselves over a session
//! pool whose sessions come from the same dial and TLS steps.
use crate::{
    cancelled,
    settings::{Tls, Transport},
};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    cancel::CancellationToken,
    component::{
        BoxFuture, BuildContext, BuildError, Dialer, ResolveStrategy, Resolver, SettingsError,
    },
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, Milestone, Network},
    generation::Generation,
    stream::Duplex,
    tag::Tag,
};
use rivulet_tls::{ClientConfig, ServerName};
use std::{
    fmt,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::{task::JoinSet, time::Instant};

/// Delay before the next address is tried while earlier attempts are
/// still pending (Chromium's and Naive's 250 ms).
pub const ATTEMPT_DELAY: Duration = Duration::from_millis(250);

/// Static properties of the carriers a connector makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CarrierInfo {
    /// Carriers share one connection to the server (gRPC, HTTP/2).
    pub multiplexed: bool,
    /// Each direction can end on its own (TCP's half-close). WebSocket
    /// cannot: a close frame ends both.
    pub half_close: bool,
}

/// One byte stream to the proxy server.
pub struct Carrier {
    /// The stream.
    pub stream: Duplex,
    /// The application protocol TLS negotiated, if any.
    pub alpn: Option<Vec<u8>>,
    /// The local address of the socket underneath, when known.
    pub local_addr: Option<SocketAddr>,
    /// Header space every layer of the carrier needs in each chunk sent
    /// (the stream's [`headroom`](rivulet_core::stream::SendStream::headroom)
    /// when it was made).
    pub headroom: usize,
    /// The connector's properties.
    pub info: CarrierInfo,
}

impl fmt::Debug for Carrier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Carrier")
            .field("alpn", &self.alpn)
            .field("local_addr", &self.local_addr)
            .field("headroom", &self.headroom)
            .field("info", &self.info)
            .finish_non_exhaustive()
    }
}

/// Makes carriers to one server with one set of settings.
pub trait CarrierConnector: Send + Sync + 'static {
    /// The properties of every carrier this connector makes.
    fn info(&self) -> CarrierInfo;
    /// Retire cached sessions after a network change. Live streams drain.
    fn network_changed(&self) {}
    /// Connects a carrier on behalf of `flow`. Connection failures (TCP,
    /// TLS, a multiplexed transport's session) are reported here; a
    /// transport with a lazy handshake (see [`crate::lazy`]) reports its
    /// rejection from the carrier's first read or write instead. Dropping
    /// the future cancels the attempt.
    fn connect<'a>(&'a self, flow: &'a FlowContext) -> BoxFuture<'a, Result<Carrier, FlowError>>;
}

/// A transport that adds one handshake and framing to each carrier
/// (WebSocket, HTTPUpgrade, or an inner protocol encryption layer).
pub trait StreamLayer: Send + Sync + 'static {
    /// The carriers' properties over a carrier with `below`'s.
    fn info(&self, below: CarrierInfo) -> CarrierInfo;
    /// Retires layer-specific state without interrupting live streams.
    fn network_changed(&self) {}
    /// Wraps a new carrier from the lower layer.
    fn wrap<'a>(&'a self, below: Carrier) -> BoxFuture<'a, Result<Carrier, FlowError>>;
}

/// The host of a configured server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Host {
    /// A host name, resolved with the outbound's resolver.
    Domain(DomainName),
    /// A literal address.
    Ip(IpAddr),
}

/// A configured proxy server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    /// Where to connect.
    pub host: Host,
    /// The TCP port.
    pub port: u16,
}

impl Server {
    /// Parses `server` (an IP address, possibly in brackets, or a host
    /// name) with `port`.
    pub fn parse(server: &str, port: u16) -> Result<Self, &'static str> {
        let host = server.trim_start_matches('[').trim_end_matches(']');
        let host = match host.parse::<IpAddr>() {
            Ok(ip) => Host::Ip(ip),
            Err(_) => Host::Domain(DomainName::new(host)?),
        };
        Ok(Self { host, port })
    }

    /// The host as text, without brackets: the default TLS server name.
    pub fn host_text(&self) -> String {
        match &self.host {
            Host::Domain(name) => name.as_str().to_owned(),
            Host::Ip(ip) => ip.to_string(),
        }
    }

    /// The server as a target.
    pub fn target(&self) -> Target {
        match &self.host {
            Host::Ip(ip) => Target::Socket(SocketAddr::new(*ip, self.port)),
            Host::Domain(name) => Target::Domain(name.clone(), self.port),
        }
    }

    /// A flow for connections made on no particular flow's behalf, such as
    /// a pool's sessions, under the outbound's `tag`.
    pub fn flow(&self, tag: Tag) -> FlowContext {
        FlowContext::new(
            Network::Tcp,
            tag,
            SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
            self.target(),
            Generation::default(),
        )
    }
}

/// Dials `server` through `dialer`: the addresses in `strategy` order, a
/// new attempt every [`ATTEMPT_DELAY`] while earlier ones are pending, and
/// the first connection wins; then [`connect_persistently`]'s repeated
/// attempts while none answers.
pub async fn dial(
    dialer: &Arc<dyn Dialer>,
    resolver: &Arc<dyn Resolver>,
    strategy: ResolveStrategy,
    server: &Server,
    flow: &FlowContext,
) -> Result<Duplex, FlowError> {
    let addrs = match &server.host {
        Host::Ip(ip) => vec![*ip],
        Host::Domain(name) => flow.resolving(resolver.resolve(name, strategy)).await?,
    };
    let targets: Vec<Target> = addrs
        .into_iter()
        .map(|ip| Target::Socket(SocketAddr::new(ip, server.port)))
        .collect();
    if targets.is_empty() {
        return Err(FlowError::new(
            FlowErrorKind::Dns,
            "no address for the server",
        ));
    }
    connect_persistently(dialer, flow, &targets).await
}

/// Delay before the first repeated attempt once every target is being
/// tried and none connected: a SYN may have been lost.
pub const BACKUP_DELAY: Duration = Duration::from_millis(250);
/// After that, another attempt starts this often while none connects (the
/// path is down for a while), so one starts soon after it is back.
pub const REPEAT_DELAY: Duration = Duration::from_millis(500);
/// Most attempts in flight; the oldest gives way.
pub const MAX_ATTEMPTS: usize = 8;

/// Connects to the first of `targets` that answers: one after another
/// every [`ATTEMPT_DELAY`] while earlier attempts are pending, then, while
/// none answers, a new attempt (to the targets in turn) after
/// [`BACKUP_DELAY`] and every [`REPEAT_DELAY`], at most [`MAX_ATTEMPTS`]
/// at once. A lost SYN or a path that was down costs a fraction of a
/// second instead of the TCP retransmission timeout. For servers without a
/// browser to resemble; Naive dials like Chromium instead.
pub async fn connect_persistently(
    dialer: &Arc<dyn Dialer>,
    flow: &FlowContext,
    targets: &[Target],
) -> Result<Duplex, FlowError> {
    let Some(first) = targets.first() else {
        return Err(FlowError::new(
            FlowErrorKind::Dns,
            "no address for the server",
        ));
    };
    let mut next = targets.iter().skip(1);
    let mut again = targets.iter().cycle();
    let mut attempts = JoinSet::new();
    let mut pending = std::collections::VecDeque::new();
    let mut last = None;
    let mut spawn = |attempts: &mut JoinSet<_>, target: &Target| {
        let dialer = dialer.clone();
        let flow = flow.clone();
        let target = target.clone();
        pending.push_back(attempts.spawn(async move { dialer.connect(&flow, &target).await }));
        while pending.len() > MAX_ATTEMPTS {
            pending.pop_front().expect("nonempty").abort();
        }
    };
    spawn(&mut attempts, first);
    let mut repeat_at = Instant::now() + ATTEMPT_DELAY.min(BACKUP_DELAY);
    loop {
        tokio::select! {
            result = attempts.join_next() => match result {
                Some(Ok(Ok(stream))) => return Ok(stream),
                Some(Ok(Err(e))) => {
                    last = Some(e.on_proxy_path());
                    if let Some(target) = next.next() {
                        spawn(&mut attempts, target);
                    } else if attempts.is_empty() {
                        break;
                    }
                }
                Some(Err(e)) if e.is_cancelled() => {}
                Some(Err(e)) => return Err(FlowError::new(FlowErrorKind::Io, e)),
                None => break,
            },
            _ = tokio::time::sleep_until(repeat_at) => {
                if let Some(target) = next.next() {
                    spawn(&mut attempts, target);
                    repeat_at = Instant::now() + ATTEMPT_DELAY;
                } else {
                    spawn(&mut attempts, again.next().expect("cycle"));
                    repeat_at = Instant::now() + REPEAT_DELAY;
                }
            }
        }
    }
    Err(last.unwrap_or_else(|| FlowError::new(FlowErrorKind::Io, "all connection attempts failed")))
}

/// TLS over the dialed stream.
#[derive(Debug)]
pub struct TlsLayer {
    /// The client configuration, with the transport's ALPN.
    pub config: ClientConfig,
    /// The name to verify and send.
    pub name: ServerName,
}

/// Dials the server and adds TLS when configured: the carrier of an
/// outbound without a transport, and the bottom of every other.
pub struct Base {
    server: Server,
    dialer: Arc<dyn Dialer>,
    resolver: Arc<dyn Resolver>,
    strategy: ResolveStrategy,
    tls: Option<TlsLayer>,
    pool: BufPool,
    cancel: CancellationToken,
}

impl fmt::Debug for Base {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Base")
            .field("server", &self.server)
            .field("tls", &self.tls.as_ref().map(|t| &t.name))
            .finish_non_exhaustive()
    }
}

impl Base {
    /// Connects to `server` with the dialer, resolver, strategy, buffers
    /// and lifetime of `ctx`.
    pub fn new(server: Server, tls: Option<TlsLayer>, ctx: &BuildContext) -> Self {
        Self {
            server,
            dialer: ctx.dialer.clone(),
            resolver: ctx.resolver.clone(),
            strategy: ctx.strategy,
            tls,
            pool: ctx.pool.clone(),
            cancel: ctx.cancel.clone(),
        }
    }

    /// The configured server.
    pub fn server(&self) -> &Server {
        &self.server
    }

    async fn dial(&self, flow: &FlowContext) -> Result<Duplex, FlowError> {
        dial(
            &self.dialer,
            &self.resolver,
            self.strategy,
            &self.server,
            flow,
        )
        .await
    }

    /// Dials a TCP carrier with TLS 1.3 and independent directional handoffs.
    pub async fn connect_with_handoff(
        &self,
        flow: &FlowContext,
    ) -> Result<(crate::tls::Handoff, Option<SocketAddr>), FlowError> {
        let tls = self.tls.as_ref().ok_or_else(|| {
            FlowError::new(FlowErrorKind::Protocol, "stream handoff requires TLS")
        })?;
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => Err(cancelled()),
            result = async {
                let stream = self.dial(flow).await?;
                let local = stream.send.local_addr();
                let stream = crate::tls::connect_with_handoff(
                    stream, &tls.config, &tls.name, self.pool.clone(), flow,
                ).await?;
                flow.reached(Milestone::Secured);
                Ok((stream, local))
            } => result,
        }
    }

    async fn open(&self, flow: &FlowContext) -> Result<Carrier, FlowError> {
        let stream = self.dial(flow).await?;
        let local_addr = stream.send.local_addr();
        let (stream, alpn) = match &self.tls {
            Some(tls) => {
                let (stream, handshake) = crate::tls::connect_for(
                    stream,
                    &tls.config,
                    &tls.name,
                    self.pool.clone(),
                    Some(flow),
                )
                .await?;
                flow.reached(Milestone::Secured);
                (stream, handshake.alpn)
            }
            None => (stream, None),
        };
        Ok(Carrier {
            headroom: stream.send.headroom(),
            stream,
            alpn,
            local_addr,
            info: self.info(),
        })
    }
}

impl CarrierConnector for Base {
    fn info(&self) -> CarrierInfo {
        CarrierInfo {
            multiplexed: false,
            half_close: true,
        }
    }
    fn connect<'a>(&'a self, flow: &'a FlowContext) -> BoxFuture<'a, Result<Carrier, FlowError>> {
        Box::pin(async move {
            tokio::select! {
                biased;
                _ = self.cancel.cancelled() => Err(cancelled()),
                result = self.open(flow) => result,
            }
        })
    }
}

/// A [`StreamLayer`] over another connector.
pub struct Layered {
    below: Arc<dyn CarrierConnector>,
    layer: Arc<dyn StreamLayer>,
}

impl Layered {
    /// Wraps every carrier of `below` with `layer`.
    pub fn new(below: Arc<dyn CarrierConnector>, layer: Arc<dyn StreamLayer>) -> Self {
        Self { below, layer }
    }
}

impl fmt::Debug for Layered {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Layered").finish_non_exhaustive()
    }
}

impl CarrierConnector for Layered {
    fn network_changed(&self) {
        self.below.network_changed();
        self.layer.network_changed();
    }
    fn info(&self) -> CarrierInfo {
        self.layer.info(self.below.info())
    }
    fn connect<'a>(&'a self, flow: &'a FlowContext) -> BoxFuture<'a, Result<Carrier, FlowError>> {
        Box::pin(async move {
            let carrier = self.below.connect(flow).await?;
            self.layer.wrap(carrier).await
        })
    }
}

/// Parses and validates a transport with the selected TLS settings.
pub fn parse_transport(
    value: &serde_json::Value,
    tls: Option<&Tls>,
    path: &str,
    errors: &mut Vec<SettingsError>,
) -> Option<Transport> {
    let transport = Transport::parse(value, path, errors)?;
    let problems = check(tls, Some(&transport), path);
    let valid = problems.is_empty();
    errors.extend(problems);
    valid.then_some(transport)
}

/// Validation of the combination of an outbound's `tls` and `transport`
/// beyond each field alone. `transport_path` is the field's JSON Pointer.
pub fn check(
    tls: Option<&Tls>,
    transport: Option<&Transport>,
    transport_path: &str,
) -> Vec<SettingsError> {
    let mut errors = Vec::new();
    let Some(transport) = transport else {
        return errors;
    };
    let name = transport.type_name();
    if tls.is_some_and(|tls| tls.reality.is_some())
        && !matches!(transport, Transport::Grpc(_) | Transport::Xhttp(_))
    {
        errors.push(crate::settings::error(
            transport_path,
            "REALITY supports only gRPC or XHTTP with a transport",
        ));
    } else if transport.requires_tls() && tls.is_none() {
        errors.push(crate::settings::error(
            transport_path,
            format!("the `{name}` transport requires TLS"),
        ));
    }
    errors
}

/// What an outbound's carriers are made of.
#[derive(Debug)]
pub struct Assembly<'a> {
    /// The proxy server.
    pub server: Server,
    /// TLS, when on.
    pub tls: Option<&'a Tls>,
    /// Extra trusted CAs in PEM, from [`Tls::certificates`].
    pub extra_ca: Option<&'a [u8]>,
    /// The ALPN list for TLS without a transport, which the protocol
    /// decides; a transport sets its own ([`Transport::alpn`]).
    pub alpn: &'a [&'a [u8]],
    /// The transport, when configured.
    pub transport: Option<&'a Transport>,
}

/// Builds the connector for validated settings: dial, then TLS, then the
/// transport. Settings that passed [`check`] always build.
pub fn assemble(
    assembly: Assembly<'_>,
    ctx: &BuildContext,
) -> Result<Arc<dyn CarrierConnector>, BuildError> {
    let alpn: &[&[u8]] = match assembly.transport {
        Some(transport) => transport.alpn(),
        None => assembly.alpn,
    };
    let tls = match assembly.tls {
        Some(tls) => Some(TlsLayer {
            config: tls.client_config(assembly.extra_ca, alpn)?,
            name: tls.server_name(&assembly.server.host_text()),
        }),
        None => None,
    };
    let secure = assembly.tls.is_some();
    let name = crate::http1::default_name(
        assembly.tls.and_then(|t| t.server_name.as_deref()),
        &assembly.server,
    );
    let port = assembly.server.port;
    let base = Arc::new(Base::new(assembly.server.clone(), tls, ctx));
    let layer: Arc<dyn StreamLayer> = match assembly.transport {
        None => return Ok(base),
        Some(Transport::WebSocket(ws)) => Arc::new(crate::ws::WebSocketLayer::new(
            ws,
            &name,
            port,
            secure,
            ctx.pool.clone(),
        )),
        Some(Transport::HttpUpgrade(upgrade)) => {
            Arc::new(crate::httpupgrade::HttpUpgradeLayer::new(
                upgrade,
                &name,
                port,
                secure,
                ctx.pool.clone(),
            ))
        }
        Some(Transport::Xhttp(_) | Transport::Grpc(_) | Transport::Http(_)) => {
            return Ok(Arc::new(crate::http2::Connector::new(
                base, &assembly, &name, ctx,
            )));
        }
    };
    Ok(Arc::new(Layered::new(base, layer)))
}
