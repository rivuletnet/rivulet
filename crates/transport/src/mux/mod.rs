//! sing-box's multiplexing: smux v1, yamux and h2mux sessions inside one
//! protocol connection, with sing-box's preface, padding, stream requests and
//! UDP streams.
//!
//! A protocol with a `multiplex` setting builds a [`MuxClient`] from it and
//! a [`Connect`] that opens one protocol connection to [`destination`]
//! (`sp.mux.sing-box.arpa:444`), which a sing-box server takes as a
//! multiplexed session. [`MuxClient::connect`] and
//! [`MuxClient::open_datagrams`] then open streams on pooled sessions,
//! shared out as sing-box's documentation describes (see
//! [`settings::multiplex`](crate::settings::multiplex)).
//!
//! Sessions open no round trip ahead of data: a stream's request goes out
//! with its first write, and the server's status is read with the first
//! read. A refused stream fails its first read with an error that
//! [`lazy::is_rejection`](crate::lazy::is_rejection) recognises.
//!
//! The server side ([`server`]) exists for tests until an inbound takes
//! multiplexed connections; configurations cannot enable it.
mod engine;
mod h2mux;
pub mod server;
mod sing;

pub use sing::StreamRequest;

use crate::{
    io_error,
    pool::{Session, SessionConnector, SessionPool, SessionState, UdpAddressing},
    settings::{Multiplex, MultiplexProtocol},
};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    cancel::CancellationToken,
    component::{BoxFuture, DirectUdp},
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::FlowContext,
    path::{PathSource, Throttled},
    stream::Duplex,
};
use std::{
    fmt, io,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::watch;

/// The destination a protocol connects to for a multiplexed session.
pub const DESTINATION: &str = "sp.mux.sing-box.arpa";
/// The port of [`DESTINATION`].
pub const DESTINATION_PORT: u16 = 444;
/// How long a session without streams is kept: below the 30 seconds after
/// which sing-box's h2mux server closes an idle connection.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(20);

/// The most bytes a stream's prefix (its request) takes.
pub(crate) const MAX_PREFIX: usize = 2 + rivulet_core::addr::wire::MAX_LEN;

/// [`DESTINATION`] and [`DESTINATION_PORT`] as a target.
pub fn destination() -> Target {
    Target::Domain(
        DomainName::new(DESTINATION).expect("valid name"),
        DESTINATION_PORT,
    )
}

/// Whether `target` asks for a multiplexed session.
pub fn is_destination(target: &Target) -> bool {
    matches!(target, Target::Domain(name, DESTINATION_PORT) if name.as_str() == DESTINATION)
}

/// A failure every half of a session reports.
#[derive(Clone, Debug)]
pub(crate) struct Failure {
    kind: io::ErrorKind,
    message: Arc<str>,
}

impl Failure {
    pub(crate) fn new(kind: io::ErrorKind, message: &str) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub(crate) fn from_io(error: &io::Error) -> Self {
        Self {
            kind: error.kind(),
            message: error.to_string().into(),
        }
    }

    pub(crate) fn error(&self) -> io::Error {
        io::Error::new(self.kind, self.message.to_string())
    }
}

/// Opens the protocol connection a session runs in.
pub trait Connect: Send + Sync + 'static {
    /// Connects the protocol to [`destination`]. Dropping the future must
    /// cancel the attempt.
    fn connect(&self) -> BoxFuture<'_, Result<Connected, FlowError>>;
}

/// A protocol connection for a session.
pub struct Connected {
    /// The connection.
    pub stream: Duplex,
    /// The path it runs over, if the dial handed one over (see
    /// [`FlowContext::capturing_path`]).
    pub path: Option<Arc<dyn PathSource>>,
}

impl std::fmt::Debug for Connected {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connected")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl From<Duplex> for Connected {
    fn from(stream: Duplex) -> Self {
        Connected { stream, path: None }
    }
}

/// Multiplexed streams over pooled sessions of one protocol.
pub struct MuxClient {
    pool: SessionPool,
    /// What tells of network changes: sessions dialed before one are
    /// retired.
    network: Option<Arc<dyn DirectUdp>>,
    generation: AtomicU64,
}

impl fmt::Debug for MuxClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MuxClient")
            .field("pool", &self.pool)
            .finish_non_exhaustive()
    }
}

impl MuxClient {
    /// Pools sessions opened with `connect` as `settings` says. `network`
    /// (the build context's `direct_udp`) tells of network changes, after
    /// which new streams go to new sessions; `cancel` ends the pool.
    pub fn new(
        settings: &Multiplex,
        connect: Arc<dyn Connect>,
        pool: BufPool,
        network: Option<Arc<dyn DirectUdp>>,
        cancel: &CancellationToken,
    ) -> Self {
        let connector = Arc::new(Connector {
            connect,
            protocol: settings.protocol,
            padding: settings.padding,
            pool,
        });
        let generation = network.as_ref().map_or(0, |n| n.generation());
        Self {
            pool: SessionPool::new(connector, settings.pool_options(IDLE_TIMEOUT), cancel),
            network,
            generation: AtomicU64::new(generation),
        }
    }

    /// Retires the sessions after a network change.
    fn follow_network(&self) {
        if let Some(network) = &self.network {
            let now = network.generation();
            if self.generation.swap(now, Ordering::Relaxed) != now {
                self.pool.network_changed();
            }
        }
    }

    /// Opens a TCP stream to `target` for `flow`.
    pub async fn connect(&self, flow: &FlowContext, target: &Target) -> Result<Duplex, FlowError> {
        self.follow_network();
        self.pool.open_stream(Some(flow), target).await
    }

    /// Opens a TCP stream to `target` on a session connected for it, for a
    /// retry after a pooled session failed.
    pub async fn connect_on_new_session(
        &self,
        flow: &FlowContext,
        target: &Target,
    ) -> Result<Duplex, FlowError> {
        self.follow_network();
        self.pool
            .open_stream_on_new_session(Some(flow), target)
            .await
    }

    /// Opens a UDP stream to `target`. With
    /// [`UdpAddressing::PerPacket`] (what sing-box's client uses) every
    /// packet carries its peer and `target` only names the stream.
    pub async fn open_datagrams(
        &self,
        flow: &FlowContext,
        target: &Target,
        addressing: UdpAddressing,
    ) -> Result<DatagramSession, FlowError> {
        self.follow_network();
        self.pool
            .open_datagrams(Some(flow), target, addressing)
            .await
    }

    /// New streams go to new sessions, existing ones finish where they are.
    pub fn network_changed(&self) {
        self.pool.network_changed();
    }

    /// Stops opening streams.
    pub fn close(&self) {
        self.pool.close();
    }
}

struct Connector {
    connect: Arc<dyn Connect>,
    protocol: MultiplexProtocol,
    padding: bool,
    pool: BufPool,
}

impl SessionConnector for Connector {
    fn connect(&self) -> BoxFuture<'_, Result<Arc<dyn Session>, FlowError>> {
        Box::pin(async move {
            let lower = self.connect.connect().await?;
            let mut session =
                client_session(lower.stream, self.protocol, self.padding, self.pool.clone())
                    .await
                    .map_err(io_error)?;
            session.path = lower.path.map(|path| Throttled::new(path) as _);
            Ok(Arc::new(session) as Arc<dyn Session>)
        })
    }
}

enum Backend {
    Engine(engine::Engine),
    H2(h2mux::Client),
}

/// One client session.
pub(crate) struct MuxSession {
    backend: Backend,
    state: watch::Receiver<SessionState>,
    pool: BufPool,
    /// The protocol connection's path, read at most once a second.
    path: Option<Arc<dyn PathSource>>,
}

/// Starts a client session over `lower`, the protocol connection.
pub(crate) async fn client_session(
    lower: Duplex,
    protocol: MultiplexProtocol,
    padding: bool,
    pool: BufPool,
) -> io::Result<MuxSession> {
    let number = match protocol {
        MultiplexProtocol::Smux => sing::SMUX,
        MultiplexProtocol::Yamux => sing::YAMUX,
        MultiplexProtocol::H2mux => sing::H2MUX,
    };
    let framed = sing::framing(
        lower,
        Some(sing::preface(number, padding)),
        padding,
        None,
        pool.clone(),
    );
    let backend = match protocol {
        MultiplexProtocol::Smux => Backend::Engine(engine::Engine::new(
            engine::Kind::Smux,
            true,
            framed,
            pool.clone(),
        )),
        MultiplexProtocol::Yamux => Backend::Engine(engine::Engine::new(
            engine::Kind::Yamux,
            true,
            framed,
            pool.clone(),
        )),
        MultiplexProtocol::H2mux => {
            Backend::H2(h2mux::Client::handshake(framed, pool.clone()).await?)
        }
    };
    let state = match &backend {
        Backend::Engine(e) => e.state(),
        Backend::H2(h) => h.state(),
    };
    Ok(MuxSession {
        backend,
        state,
        pool,
        path: None,
    })
}

impl MuxSession {
    async fn raw(&self, prefix: Vec<u8>) -> Result<Duplex, FlowError> {
        match &self.backend {
            Backend::Engine(e) => e.open(Some(prefix)),
            Backend::H2(h) => h.open(Some(prefix)).await,
        }
        .map_err(|e| FlowError::new(FlowErrorKind::Io, e))
    }
}

impl Session for MuxSession {
    fn open_stream<'a>(&'a self, target: &'a Target) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(async move {
            let raw = self.raw(sing::stream_request(target, None)).await?;
            Ok(Duplex {
                recv: Box::pin(sing::StatusRecv::new(raw.recv)),
                send: raw.send,
            })
        })
    }

    fn open_datagrams<'a>(
        &'a self,
        target: &'a Target,
        addressing: UdpAddressing,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async move {
            let raw = self
                .raw(sing::stream_request(target, Some(addressing)))
                .await?;
            let recv = Box::pin(sing::StatusRecv::new(raw.recv));
            Ok(DatagramSession {
                recv: Box::pin(sing::PacketRecv::new(
                    recv,
                    addressing,
                    target.clone(),
                    self.pool.clone(),
                )),
                send: Box::pin(sing::PacketSend::new(
                    raw.send,
                    addressing,
                    self.pool.clone(),
                )),
            })
        })
    }

    fn state(&self) -> watch::Receiver<SessionState> {
        self.state.clone()
    }

    fn path(&self) -> Option<Arc<dyn PathSource>> {
        self.path.clone()
    }
}

#[cfg(test)]
mod tests;
