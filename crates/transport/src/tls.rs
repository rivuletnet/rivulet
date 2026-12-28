//! Client TLS over arbitrary transports.
use rivulet_core::{
    buf::BufPool,
    compat,
    error::{FlowError, FlowErrorKind},
    flow::FlowContext,
    stream::Duplex,
};
use rivulet_tls::{ClientConfig, Error, HandoffStream, ServerName};

/// Properties negotiated with the peer during the handshake.
#[derive(Clone, Debug)]
pub struct Handshake {
    /// Selected application protocol, if one was negotiated.
    pub alpn: Option<Vec<u8>>,
    /// Negotiated TLS version.
    pub version: &'static str,
    /// Negotiated cipher suite.
    pub cipher: Option<&'static str>,
}

/// Verifies the peer and layers TLS over a stream. The Tokio compatibility
/// adapters copy between owned chunks and byte slices in both directions.
/// The returned stream reports the wrapped stream's
/// [`local_addr`](rivulet_core::stream::SendStream::local_addr).
pub async fn connect(
    stream: Duplex,
    config: &ClientConfig,
    name: &ServerName,
    pool: BufPool,
) -> Result<(Duplex, Handshake), FlowError> {
    connect_for(stream, config, name, pool, None).await
}

/// [`connect`] for a flow: a handshake over a system socket that stalls
/// the way a path losing large packets stalls it is reported to the flow's
/// [`StallObserver`](rivulet_core::flow::StallObserver) (see
/// [`crate::mtu`]).
pub async fn connect_for(
    stream: Duplex,
    config: &ClientConfig,
    name: &ServerName,
    pool: BufPool,
    flow: Option<&FlowContext>,
) -> Result<(Duplex, Handshake), FlowError> {
    let local = stream.send.local_addr();
    let watched = watched_socket(&stream, flow);
    // BoringSSL writes one record at a time and flushes when it waits;
    // gathering its records saves a system call per record.
    let handshake = config.connect(name, compat::into_tokio_coalescing(stream, pool.clone()));
    let tls = match watched {
        Some((fd, observer)) => crate::mtu::watch_handshake(fd, observer, handshake).await,
        None => handshake.await,
    }
    .map_err(flow_error)?;
    let info = Handshake {
        alpn: tls.alpn().map(<[u8]>::to_vec),
        version: tls.protocol_version(),
        cipher: tls.cipher(),
    };
    Ok((compat::from_tokio_with_local_addr(tls, pool, local), info))
}

/// A TLS 1.3 connection that can stop record processing in either direction.
pub type Handoff = HandoffStream<compat::TokioStream>;

pub(crate) async fn connect_with_handoff(
    stream: Duplex,
    config: &ClientConfig,
    name: &ServerName,
    pool: BufPool,
    flow: &FlowContext,
) -> Result<Handoff, FlowError> {
    let watched = watched_socket(&stream, Some(flow));
    let handshake = config.connect_with_handoff(name, compat::into_tokio_coalescing(stream, pool));
    match watched {
        Some((fd, observer)) => crate::mtu::watch_handshake(fd, observer, handshake).await,
        None => handshake.await,
    }
    .map_err(flow_error)
}

/// A duplicate of the stream's TCP socket, for reading its state while the
/// handshake runs, and whom to tell about a stall: only for a system socket
/// of a flow that has a [`StallObserver`](rivulet_core::flow::StallObserver).
fn watched_socket<'a>(
    stream: &Duplex,
    flow: Option<&'a FlowContext>,
) -> Option<(
    rivulet_core::fd::OwnedFd,
    &'a dyn rivulet_core::flow::StallObserver,
)> {
    let observer = flow?.stall_observer.as_deref()?;
    let fd = stream
        .recv
        .raw_socket()?
        .as_fd()
        .try_clone_to_owned()
        .ok()?;
    Some((fd, observer))
}

fn flow_error(error: Error) -> FlowError {
    match error {
        Error::Io(e) => crate::io_error(e),
        Error::RealityAuthentication => FlowError::new(FlowErrorKind::Auth, error),
        Error::InvalidCertificate(_) => FlowError::new(FlowErrorKind::Certificate, error),
        _ => FlowError::new(FlowErrorKind::Protocol, error),
    }
}
