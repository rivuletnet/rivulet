//! HTTP/2 sessions to the Naive server in the transport's session pool: the
//! connection setup, the browser-like preamble and CONNECT with padding
//! negotiation and Fast Open.
use crate::{
    h2::{
        conn::{Request, Shared, StreamError},
        priority,
    },
    outbound::Core,
    padding,
    tunnel::{self, Activity, Pending, check_response},
};
use rivulet_core::buf::Buf;
use rivulet_core::stream::{RecvStream, SendStream};
use rivulet_core::{
    addr::Target,
    component::BoxFuture,
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, Milestone},
    path::PathSource,
    stream::Duplex,
};
use rivulet_transport::pool::{Established, Session, SessionConnector, SessionState};
use std::{
    future::poll_fn,
    net::SocketAddr,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Waker},
};
use tokio::sync::{OwnedMutexGuard, watch};

/// What one request through the session pool sends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Open {
    /// A fresh tunnel slot (`NaiveProxy::DoPreamble`): the GET completes
    /// before the CONNECT is sent.
    Cold,
    /// The CONNECT alone. In a warm slot the GET is a request of its own.
    Tunnel,
    /// The GET alone (`PreambleGetter::StartOne`), read to the end in the
    /// background. Its request returns [`PREAMBLE_SENT`] instead of a stream.
    Preamble,
}

/// What a [`Open::Preamble`] request returns once the GET is on its way.
pub(crate) const PREAMBLE_SENT: &str = "preamble sent";

/// Held while a cold slot's GET is pending: naive's accept loop takes no
/// new connection until `DoPreambleComplete`.
pub(crate) type AcceptGate = Arc<Mutex<Option<OwnedMutexGuard<()>>>>;

/// Per-request options passed from `connect` through the session pool.
#[derive(Debug, Clone)]
pub(crate) struct OpenOptions {
    pub(crate) open: Open,
    pub(crate) flow: FlowContext,
    pub(crate) epoch: u64,
    /// Released when the cold GET completes.
    pub(crate) gate: Option<AcceptGate>,
}

tokio::task_local! {
    /// The pool opens streams on the caller's task, so options travel in a
    /// task-local value (the pool interface only carries the target).
    pub(crate) static OPEN: OpenOptions;
}

/// Creates sessions for one outbound.
#[derive(Debug)]
pub(crate) struct Connector(pub(crate) Arc<Core>);

impl SessionConnector for Connector {
    fn connect(&self) -> BoxFuture<'_, Result<Arc<dyn Session>, FlowError>> {
        Box::pin(async move { Ok(self.establish().await?.start()) })
    }

    // The pool races these (`HttpProxyConnectJob`): a connection that loses
    // is dropped after TLS, before the HTTP/2 preface.
    fn establish(&self) -> BoxFuture<'_, Result<Box<dyn Established>, FlowError>> {
        Box::pin(async move {
            let flow = OPEN.try_with(|o| o.flow.clone()).ok();
            let (halves, discard, path) = self.0.establish_session(flow).await?;
            Ok(Box::new(Handshaken {
                core: self.0.clone(),
                halves: Some(halves),
                discard,
                path,
            }) as Box<dyn Established>)
        })
    }
}

/// The two halves of a TLS connection.
pub(crate) type Halves = (Pin<Box<dyn RecvStream>>, Pin<Box<dyn SendStream>>);

/// A TLS connection to the server that negotiated h2, before the preface.
/// Dropped unstarted, it closes like a discarded Chromium socket: no TLS
/// close_notify, and TCP ends with a FIN.
struct Handshaken {
    core: Arc<Core>,
    halves: Option<Halves>,
    discard: Arc<AtomicBool>,
    path: Option<Arc<dyn PathSource>>,
}

impl Established for Handshaken {
    fn start(mut self: Box<Self>) -> Arc<dyn Session> {
        let (recv, send) = self.halves.take().expect("not started yet");
        Arc::new(NaiveSession {
            conn: self.core.start_session(recv, send),
            core: self.core.clone(),
            path: self.path.take(),
        })
    }
}

impl Drop for Handshaken {
    fn drop(&mut self) {
        if self.halves.is_some() {
            self.discard.store(true, Ordering::Relaxed);
        }
    }
}

/// The TCP send half under TLS. The transport aborts a stream dropped
/// without `poll_close` (a reset, so that a cut-short stream never looks
/// complete); a connection discarded after the connect race is closed
/// instead, as Chromium closes the socket: shutdown sends a FIN at once.
pub(crate) struct CloseOnDrop {
    inner: Pin<Box<dyn SendStream>>,
    discard: Arc<AtomicBool>,
}

impl CloseOnDrop {
    pub(crate) fn new(inner: Pin<Box<dyn SendStream>>, discard: Arc<AtomicBool>) -> Self {
        Self { inner, discard }
    }
}

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        if self.discard.load(Ordering::Relaxed) {
            let mut cx = Context::from_waker(Waker::noop());
            let _ = self.inner.as_mut().poll_close(&mut cx);
        }
    }
}

impl SendStream for CloseOnDrop {
    fn headroom(&self) -> usize {
        self.inner.headroom()
    }
    fn tailroom(&self) -> usize {
        self.inner.tailroom()
    }
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        self.inner.as_mut().poll_ready(cx)
    }
    fn start_send(mut self: Pin<&mut Self>, buf: Buf) -> std::io::Result<()> {
        self.inner.as_mut().start_send(buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        self.inner.as_mut().poll_flush(cx)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        self.inner.as_mut().poll_close(cx)
    }
    fn local_addr(&self) -> Option<SocketAddr> {
        self.inner.local_addr()
    }
}

/// One HTTP/2 connection as seen by the pool.
#[derive(Debug)]
struct NaiveSession {
    conn: Arc<Shared>,
    core: Arc<Core>,
    /// The connection's path, read at most once a second.
    path: Option<Arc<dyn PathSource>>,
}

impl Drop for NaiveSession {
    fn drop(&mut self) {
        self.conn.abandon();
    }
}

// A stream reference released on drop unless handed over.
struct Handle {
    conn: Arc<Shared>,
    id: Option<u32>,
}
impl Handle {
    fn new(conn: &Arc<Shared>, id: u32) -> Self {
        Self {
            conn: conn.clone(),
            id: Some(id),
        }
    }
    fn into_id(mut self) -> u32 {
        self.id.take().expect("held")
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        if let Some(id) = self.id {
            self.conn.release(id);
        }
    }
}

/// `host:port` as Chromium prints a HostPortPair.
pub(crate) fn authority(target: &Target) -> String {
    match target {
        Target::Domain(name, port) => format!("{}:{port}", name.as_str()),
        Target::Socket(addr) => format!(
            "{}:{}",
            match addr.ip() {
                std::net::IpAddr::V4(ip) => ip.to_string(),
                std::net::IpAddr::V6(ip) => format!("[{ip}]"),
            },
            addr.port()
        ),
    }
}

impl NaiveSession {
    // The root page request (`PreambleGetter::AddRootHeaders`); the response
    // body is read to the end and discarded.
    async fn preamble(&self, wait: bool) -> Result<(), StreamError> {
        let request = Request {
            headers: self.core.preamble_headers(),
            priority: priority::PREAMBLE,
            end_stream: true,
        };
        let id = self.conn.open(request).await?;
        self.conn.start();
        let handle = Handle::new(&self.conn, id);
        let drain = async move {
            let conn = handle.conn.clone();
            let _ = poll_fn(|cx| conn.poll_response(id, cx)).await;
            while let Ok(Some(_)) = poll_fn(|cx| conn.poll_data(id, cx)).await {}
            drop(handle);
        };
        if wait {
            drain.await;
        } else {
            tokio::spawn(drain);
        }
        Ok(())
    }

    async fn tunnel(
        &self,
        target: &Target,
        epoch: u64,
        confirm: bool,
    ) -> Result<Duplex, FlowError> {
        let core = &self.core;
        let mut headers = vec![
            (":method".to_owned(), "CONNECT".to_owned()),
            (":authority".to_owned(), authority(target)),
            ("padding".to_owned(), padding::header_value()),
            (
                "padding-type-request".to_owned(),
                padding::TYPE_REQUEST.to_owned(),
            ),
        ];
        if let Some(auth) = &core.auth {
            headers.push(("proxy-authorization".to_owned(), auth.clone()));
        }
        let request = Request {
            headers,
            priority: priority::TUNNEL,
            end_stream: false,
        };
        // Fast Open only once the server's padding support is known.
        let cached = core.cached_padding().filter(|_| !confirm);
        let id = self.conn.open(request).await.map_err(tunnel::flow_error)?;
        self.conn.start();
        if cached.is_none() {
            let _ = OPEN.try_with(|o| o.flow.reached(Milestone::Requested));
        }
        let handle = Handle::new(&self.conn, id);
        let (padding, pending) = match cached {
            Some(kind) => (
                kind,
                Some(Pending {
                    cache: core.cache.clone(),
                    key: core.cache_key.clone(),
                }),
            ),
            None => {
                let response = poll_fn(|cx| self.conn.poll_response(id, cx))
                    .await
                    .map_err(tunnel::flow_error)?;
                let negotiated = padding::negotiate(&response);
                match check_response(&response.status, negotiated) {
                    Ok(kind) => {
                        let _ = OPEN.try_with(|o| o.flow.reached(Milestone::Confirmed));
                        core.store_padding(kind);
                        (kind, None)
                    }
                    Err(e) => {
                        self.conn.cancel(id);
                        return Err(tunnel::response_error(e));
                    }
                }
            }
        };
        let activity = Activity::new(self.conn.clone(), id, epoch, core.origin);
        core.register_tunnel(&activity);
        let (recv, send) = tunnel::halves(
            self.conn.clone(),
            handle.into_id(),
            padding,
            pending,
            activity,
            core.pool.clone(),
            core.local_addr(),
        );
        Ok(Duplex {
            recv: Box::pin(recv),
            send: Box::pin(send),
        })
    }
}

impl Session for NaiveSession {
    fn open_stream<'a>(&'a self, target: &'a Target) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(async move {
            let (open, epoch, gate, confirm) = OPEN
                .try_with(|o| {
                    (
                        o.open.clone(),
                        o.epoch,
                        o.gate.clone(),
                        o.flow.confirm_connect,
                    )
                })
                .unwrap_or((Open::Tunnel, 0, None, false));
            match open {
                Open::Preamble => {
                    let sent = self.preamble(false).await;
                    return Err(match sent {
                        Ok(()) => FlowError::new(FlowErrorKind::Cancelled, PREAMBLE_SENT),
                        Err(e) => tunnel::flow_error(e),
                    });
                }
                Open::Cold => {
                    let result = self.preamble(true).await;
                    if let Some(gate) = gate {
                        gate.lock().unwrap().take();
                    }
                    if let Err(e) = result {
                        // Preamble errors do not prevent the CONNECT, but a
                        // refused session cannot carry it either.
                        if matches!(e, StreamError::Refused | StreamError::Closed(_)) {
                            return Err(tunnel::flow_error(e));
                        }
                    }
                }
                Open::Tunnel => {}
            }
            self.tunnel(target, epoch, confirm).await
        })
    }

    fn trace(&self) -> Option<&rivulet_core::session::SessionTrace> {
        Some(&self.conn.trace)
    }

    fn state(&self) -> watch::Receiver<SessionState> {
        self.conn.status()
    }

    fn path(&self) -> Option<Arc<dyn PathSource>> {
        self.path.clone()
    }

    fn rtt(&self) -> Option<std::time::Duration> {
        self.conn.rtt()
    }
}

/// Encodes `user:password` for `proxy-authorization: Basic`.
pub(crate) fn basic(user: &str, password: &str) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let input = format!("{user}:{password}");
    let mut out = String::from("Basic ");
    for chunk in input.as_bytes().chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Whether a failure means the request never reached the server, so it can
/// be retried on another session.
pub(crate) fn is_refused(e: &FlowError) -> bool {
    std::error::Error::source(e)
        .and_then(|s| s.downcast_ref::<StreamError>())
        .is_some_and(|s| matches!(s, StreamError::Refused))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_credentials() {
        assert_eq!(basic("user", "test"), "Basic dXNlcjp0ZXN0");
        assert_eq!(basic("a", ""), "Basic YTo=");
        assert_eq!(basic("ab", "c"), "Basic YWI6Yw==");
    }

    #[test]
    fn authorities() {
        assert_eq!(
            authority(&Target::Socket("127.0.0.1:34129".parse().unwrap())),
            "127.0.0.1:34129"
        );
        assert_eq!(
            authority(&Target::Socket("[::1]:443".parse().unwrap())),
            "[::1]:443"
        );
        let name = rivulet_core::addr::DomainName::new("example.com").unwrap();
        assert_eq!(authority(&Target::Domain(name, 443)), "example.com:443");
    }
}
