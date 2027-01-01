//! Shared outbound QUIC. Quinn drives the endpoint and streams;
//! BoringSSL supplies TLS and packet protection.
#[cfg(target_os = "macos")]
mod apple;
mod crypto;
mod runtime;
mod socket;

pub use quinn::{AsyncUdpSocket, Connecting, TransportConfig, congestion};
pub use socket::SocketLayer;

/// Receive credit for proxies carrying TCP over QUIC streams. A single
/// download on a 200 Mbit/s, 180 ms path needs 4.5 MB in flight, plus
/// headroom for MAX_STREAM_DATA. Bound all streams together, including
/// on compact clients. These grants do not allocate buffers up front.
pub fn stream_transport(compact: bool) -> TransportConfig {
    let (stream, connection): (u32, u32) = if compact { (2, 4) } else { (6, 15) };
    let mut transport = TransportConfig::default();
    transport
        .stream_receive_window((stream << 20).into())
        .receive_window((connection << 20).into());
    transport
}

/// Number of times QUIC has fallen back from Apple's batch UDP APIs in this process.
pub fn udp_batch_fallbacks() -> u64 {
    #[cfg(target_os = "macos")]
    {
        apple::fallbacks()
    }
    #[cfg(not(target_os = "macos"))]
    {
        0
    }
}

use crate::{
    carrier::{ATTEMPT_DELAY, Host, MAX_ATTEMPTS, Server},
    io_error,
    pool::{PoolOptions, Session, SessionConnector, SessionPool, SessionState},
};
use bytes::Bytes;
use futures_util::{StreamExt, stream::FuturesUnordered};
use quinn::{
    ClientConfig, ConnectionError, Endpoint, EndpointConfig, RecvStream, SendStream, TokioRuntime,
};
use rivulet_core::{
    addr::Target,
    buf::BufPool,
    cancel::CancellationToken,
    compat,
    component::{BoxFuture, DirectUdp, ResolveStrategy, Resolver},
    error::{FlowError, FlowErrorKind},
    path::{PathKind, PathReading, PathSource, Segments, Throttled},
    stream::{Duplex, RelayGroup},
};
use rivulet_tls::{ServerName, quic};
use std::{
    fmt, io,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    sync::watch,
};

/// Information negotiated by BoringSSL at the QUIC handshake.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handshake {
    /// Selected application protocol, such as `h3`.
    pub alpn: Option<Vec<u8>>,
    /// Whether the server accepted a session ticket.
    pub resumed: bool,
}

/// A resolved QUIC destination, including its certificate identity.
#[derive(Clone, Debug)]
pub struct Peer {
    /// The remote UDP address.
    pub address: SocketAddr,
    /// The name or IP the peer's certificate must match.
    pub name: ServerName,
}

/// Creates an independent Tokio-driven UDP endpoint per QUIC connection.
#[derive(Clone)]
pub struct Client {
    egress: Arc<dyn DirectUdp>,
    endpoint: EndpointConfig,
    tls: quic::ClientConfig,
    transport: Arc<TransportConfig>,
    layer: Option<Arc<dyn SocketLayer>>,
    combined_driver: bool,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuicClient")
            .field("wraps_socket", &self.layer.is_some())
            .finish_non_exhaustive()
    }
}

impl Client {
    /// Uses the given egress and TLS policy and a Quinn transport config.
    /// Protocol factories can pass the direct UDP provider from their build context.
    /// Set its congestion controller factory to replace the default controller.
    pub fn new(
        egress: Arc<dyn DirectUdp>,
        tls: quic::ClientConfig,
        transport: TransportConfig,
    ) -> Self {
        let mut endpoint = EndpointConfig::new(Arc::new(crypto::ResetKey::new()));
        endpoint.supported_versions(vec![1]);
        Self {
            egress,
            endpoint,
            tls,
            transport: Arc::new(transport),
            layer: None,
            combined_driver: false,
        }
    }

    /// Installs a socket wrapper on each newly created endpoint.
    pub fn with_socket_layer(mut self, layer: Arc<dyn SocketLayer>) -> Self {
        self.layer = Some(layer);
        self
    }

    /// Polls the endpoint, its connection and participating stream relays in one task.
    pub fn with_combined_driver(mut self) -> Self {
        self.combined_driver = true;
        self
    }

    /// Starts a handshake on a Tokio runtime, returning the pending connection
    /// and its bound local socket address. Callers using Quinn's 0-RTT API
    /// must restrict early data to operations safe to replay.
    pub fn start(&self, peer: &Peer) -> Result<(Connecting, SocketAddr), FlowError> {
        self.start_on(peer, self.runtime().0)
    }

    fn runtime(&self) -> (Arc<dyn quinn::Runtime>, Option<RelayGroup>) {
        if self.combined_driver {
            let runtime = runtime::ClientRuntime::new();
            let group = runtime.group.clone();
            (Arc::new(runtime), Some(group))
        } else {
            (Arc::new(TokioRuntime), None)
        }
    }

    fn start_on(
        &self,
        peer: &Peer,
        runtime: Arc<dyn quinn::Runtime>,
    ) -> Result<(Connecting, SocketAddr), FlowError> {
        let socket = self
            .egress
            .bind_for_peer(peer.address)
            .map_err(io_error)?
            .ok_or_else(|| {
                FlowError::new(
                    FlowErrorKind::Unsupported,
                    "QUIC UDP address family unavailable",
                )
            })?;
        if cfg!(any(target_os = "macos", target_os = "linux"))
            && !self
                .layer
                .as_ref()
                .is_some_and(|layer| layer.changes_peer())
        {
            socket.socket.connect(peer.address).map_err(io_error)?;
        }
        let socket: Arc<dyn AsyncUdpSocket> =
            Arc::new(socket::Socket::new(socket, self.egress.clone()).map_err(io_error)?);
        let socket = match &self.layer {
            Some(layer) => layer.wrap(socket).map_err(io_error)?,
            None => socket,
        };
        let endpoint =
            Endpoint::new_with_abstract_socket(self.endpoint.clone(), None, socket, runtime)
                .map_err(io_error)?;
        let local_addr = endpoint.local_addr().map_err(io_error)?;
        let name = match &peer.name {
            ServerName::Dns(name) => name.clone(),
            ServerName::Ip(ip) => ip.to_string(),
        };
        let mut config = ClientConfig::new(Arc::new(crypto::ClientCrypto {
            tls: self.tls.clone(),
            port: peer.address.port(),
        }));
        config.transport_config(self.transport.clone());
        let connection = endpoint
            .connect_with(config, peer.address, &name)
            .map_err(|error| FlowError::new(FlowErrorKind::Protocol, error))?;
        Ok((connection, local_addr))
    }

    /// Resolve a configured proxy and race its QUIC handshakes in address
    /// preference order. A failed attempt starts the next immediately.
    /// Losing handshakes live in this future, so cancellation, success and
    /// timeout all release them without detached tasks.
    pub async fn connect_server(
        &self,
        server: &Server,
        name: &ServerName,
        resolver: &dyn Resolver,
        strategy: ResolveStrategy,
    ) -> Result<Connection, FlowError> {
        use std::time::Duration;
        use tokio::time::timeout;
        let run = async {
            let addresses = match &server.host {
                Host::Ip(ip) => vec![*ip],
                Host::Domain(domain) => resolver.resolve(domain, strategy).await?,
            };
            race_addresses(
                addresses,
                "no address for the QUIC server",
                |ip| async move {
                    self.connect(&Peer {
                        address: SocketAddr::new(ip, server.port),
                        name: name.clone(),
                    })
                    .await
                },
            )
            .await
        };
        timeout(Duration::from_secs(10), run)
            .await
            .map_err(|_| FlowError::new(FlowErrorKind::Timeout, "QUIC handshake timed out"))?
    }

    /// Completes the TLS handshake before returning the connection.
    pub async fn connect(&self, peer: &Peer) -> Result<Connection, FlowError> {
        let (runtime, group) = self.runtime();
        let (connecting, local_addr) = self.start_on(peer, runtime)?;
        let inner = connecting.await.map_err(connection_error)?;
        Ok(Connection {
            inner,
            local_addr,
            group,
        })
    }
}

/// Race QUIC handshakes in resolver order, including protocol authentication
/// when required. Each failure frees a slot immediately. Authentication
/// rejection ends the entire race. The caller sets per-attempt or overall
/// timeouts and dropping the race cancels every outstanding attempt.
pub async fn race_addresses<T, F>(
    addresses: Vec<IpAddr>,
    no_address: &'static str,
    mut connect: impl FnMut(IpAddr) -> F,
) -> Result<T, FlowError>
where
    F: Future<Output = Result<T, FlowError>>,
{
    let mut addresses = addresses.into_iter();
    let mut attempts = FuturesUnordered::new();
    let mut first = None;
    loop {
        if attempts.len() < MAX_ATTEMPTS
            && let Some(ip) = addresses.next()
        {
            attempts.push(connect(ip));
        }
        tokio::select! {
            biased;
            result = attempts.next() => match result {
                Some(Ok(connection)) => return Ok(connection),
                Some(Err(error)) if error.kind == FlowErrorKind::Auth => return Err(error),
                Some(Err(error)) => { first.get_or_insert(error); }
                None => return Err(first.unwrap_or_else(|| FlowError::new(FlowErrorKind::Dns, no_address))),
            },
            _ = tokio::time::sleep(ATTEMPT_DELAY), if addresses.len() > 0 && attempts.len() < MAX_ATTEMPTS => {}
        }
    }
}

fn connection_error(error: ConnectionError) -> FlowError {
    let kind = match &error {
        ConnectionError::TimedOut => FlowErrorKind::Timeout,
        ConnectionError::TransportError(error)
            if matches!(u64::from(error.code), 0x12a..=0x12e | 0x130) =>
        {
            FlowErrorKind::Certificate
        }
        _ => FlowErrorKind::Protocol,
    };
    FlowError::new(kind, error)
}

/// Quinn's path counters of one connection. It holds the connection, so a
/// flow drops it when it ends (as it drops its streams).
#[derive(Debug)]
struct QuicPath {
    connection: quinn::Connection,
    /// Sent and lost packets at the last reading.
    last: Mutex<(u64, u64)>,
}

impl PathSource for QuicPath {
    fn read(&self) -> Option<PathReading> {
        let path = self.connection.stats().path;
        let mut last = self.last.lock().unwrap();
        let sent = path.sent_packets.saturating_sub(last.0);
        let lost = path.lost_packets.saturating_sub(last.1);
        *last = (path.sent_packets, path.lost_packets);
        Some(PathReading {
            kind: PathKind::Quic,
            rtt: Some(path.rtt),
            min_rtt: Some(path.min_rtt),
            recv_rtt: None,
            inbound: None,
            outbound: Some(Segments {
                segments: sent,
                marked: lost,
            }),
        })
    }
    fn remote(&self) -> Option<std::net::SocketAddr> {
        Some(self.connection.remote_address())
    }
    fn rtt(&self) -> Option<std::time::Duration> {
        Some(self.connection.stats().path.rtt)
    }
}

/// An established QUIC connection, which can multiplex streams and datagrams.
#[derive(Clone, Debug)]
pub struct Connection {
    group: Option<RelayGroup>,
    inner: quinn::Connection,
    local_addr: SocketAddr,
}

impl Connection {
    /// The bound UDP address, including its per-connection port.
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Quinn's connection for protocol-specific (for example HTTP/3)
    /// stream handling and key exporters.
    pub fn quinn(&self) -> &quinn::Connection {
        &self.inner
    }

    /// The connection's path, for a session to give to each flow it
    /// carries. Make it once per connection: its counts are what changed
    /// since it was last read, and it is read at most once a second.
    pub fn path(&self) -> Arc<dyn PathSource> {
        Throttled::new(Arc::new(QuicPath {
            connection: self.inner.clone(),
            last: Mutex::default(),
        }))
    }

    /// Opens a bidirectional stream in the kernel's chunk-based I/O.
    pub async fn open_stream(&self, buffers: BufPool) -> Result<Duplex, FlowError> {
        let (send, recv) = self.inner.open_bi().await.map_err(connection_error)?;
        Ok(self.adapt_stream(send, recv, buffers))
    }

    /// Adapts a bidirectional stream after a protocol has exchanged its headers.
    pub fn adapt_stream(&self, send: SendStream, recv: RecvStream, buffers: BufPool) -> Duplex {
        compat::from_tokio_grouped(
            Bidi { send, recv },
            buffers,
            Some(self.local_addr),
            self.group.clone(),
        )
    }

    /// Maximum application datagram size for the current path and peer.
    pub fn max_datagram_size(&self) -> Option<usize> {
        self.inner.max_datagram_size()
    }

    /// Waits for space to queue a QUIC datagram. The peer need not receive it.
    pub async fn send_datagram(&self, payload: Bytes) -> Result<(), quinn::SendDatagramError> {
        self.inner.send_datagram_wait(payload).await
    }

    /// Receives the next application datagram. Protocols should have one
    /// reader per connection and perform any session dispatch themselves.
    pub async fn read_datagram(&self) -> Result<Bytes, quinn::ConnectionError> {
        self.inner.read_datagram().await
    }
}

struct Bidi {
    send: SendStream,
    recv: RecvStream,
}
impl AsyncRead for Bidi {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.recv).poll_read(cx, buf)
    }
}
impl AsyncWrite for Bidi {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        AsyncWrite::poll_write(Pin::new(&mut self.send), cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.send).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.send).poll_shutdown(cx)
    }
}

/// A session pool for raw bidirectional QUIC streams to one peer.
/// Protocols needing per-connection authentication, unidirectional streams
/// or datagram dispatch can instead build a protocol pool on top of `Client`.
pub struct Pool {
    sessions: SessionPool,
    target: Target,
    network: Arc<dyn DirectUdp>,
    generation: Mutex<u64>,
}

impl fmt::Debug for Pool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuicPool")
            .field("sessions", &self.sessions)
            .field("target", &self.target)
            .finish_non_exhaustive()
    }
}

impl Pool {
    /// Creates a pool with the shared admission and retirement policies.
    pub fn new(
        client: Client,
        peer: Peer,
        buffers: BufPool,
        options: PoolOptions,
        cancel: &CancellationToken,
    ) -> Self {
        let target = Target::Socket(peer.address);
        let network = client.egress.clone();
        let generation = Mutex::new(network.generation());
        let sessions = SessionPool::new(
            Arc::new(PoolConnector {
                client,
                peer,
                buffers,
            }),
            options,
            cancel,
        );
        Self {
            sessions,
            target,
            network,
            generation,
        }
    }

    /// Opens a new bidirectional stream, reusing a connection with room.
    pub async fn open_stream(&self) -> Result<Duplex, FlowError> {
        {
            let mut seen = self.generation.lock().unwrap();
            let current = self.network.generation();
            if *seen != current {
                self.sessions.network_changed();
                *seen = current;
            }
        }
        self.sessions.open_stream(None, &self.target).await
    }

    /// Retires the current generation on a network change or wake.
    /// Previously opened streams retain their connection until they finish.
    pub fn invalidate(&self) {
        let mut seen = self.generation.lock().unwrap();
        let current = self.network.generation();
        self.sessions.network_changed();
        *seen = current;
    }
}

struct PoolConnector {
    client: Client,
    peer: Peer,
    buffers: BufPool,
}

impl SessionConnector for PoolConnector {
    fn connect(&self) -> BoxFuture<'_, Result<Arc<dyn Session>, FlowError>> {
        Box::pin(async move {
            let connection = self.client.connect(&self.peer).await?;
            let (notify, state) = watch::channel(SessionState::Ready);
            let inner = connection.inner.clone();
            tokio::spawn(async move {
                tokio::select! {
                    _ = notify.closed() => {}
                    _ = inner.closed() => { notify.send_replace(SessionState::Closed); }
                }
            });
            Ok(Arc::new(PoolSession {
                path: connection.path(),
                connection,
                buffers: self.buffers.clone(),
                state,
            }) as Arc<dyn Session>)
        })
    }
}

struct PoolSession {
    connection: Connection,
    buffers: BufPool,
    state: watch::Receiver<SessionState>,
    path: Arc<dyn PathSource>,
}

impl Session for PoolSession {
    fn open_stream<'a>(&'a self, _: &'a Target) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(self.connection.open_stream(self.buffers.clone()))
    }

    fn state(&self) -> watch::Receiver<SessionState> {
        self.state.clone()
    }

    fn rtt(&self) -> Option<std::time::Duration> {
        Some(self.connection.inner.rtt())
    }

    fn path(&self) -> Option<Arc<dyn PathSource>> {
        Some(self.path.clone())
    }
}

#[cfg(test)]
mod tests;
