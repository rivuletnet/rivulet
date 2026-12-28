//! DNS over HTTPS (RFC 8484) on HTTP/2 sessions shared through the transport session pool.
use super::{Common, IDLE_TIMEOUT, Transport};
use crate::{
    message::{self, Question},
    upstream::{Exchange, ServerContext, ServerInfo, Upstream},
};
use bytes::Bytes;
use hickory_proto::op::Message;
use rivulet_core::{
    addr::Target,
    buf::{Buf, BufPool},
    cancel::CancellationToken,
    compat,
    component::{BoxFuture, BuildError},
    error::{FlowError, FlowErrorKind},
    stream::{Duplex, RecvStream, SendStream},
};
use rivulet_transport::pool::{
    PoolOptions, Session, SessionConnector, SessionPool, SessionState, Strategy,
};
use std::{
    future::poll_fn,
    io,
    num::NonZeroUsize,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, ready},
};
use tokio::sync::{oneshot, watch};

const CONTENT_TYPE: &str = "application/dns-message";
/// Largest DNS message: the 16-bit length limit of the TCP framing.
const MAX_MESSAGE: usize = 65535;

pub(crate) struct DohUpstream {
    common: Common,
    connector: Arc<Connector>,
    pool: Mutex<Arc<SessionPool>>,
    cancel: CancellationToken,
}
struct Connector {
    transport: Transport,
    uri: http::Uri,
}
impl DohUpstream {
    pub(crate) fn new(
        common: Common,
        transport: Transport,
        authority: String,
        path: &str,
        ctx: &ServerContext,
    ) -> Result<Self, BuildError> {
        let port = transport.endpoints.port;
        let authority = if authority.contains(':') && !authority.starts_with('[') {
            format!("[{authority}]")
        } else {
            authority
        };
        let uri = if port == 443 {
            format!("https://{authority}{path}")
        } else {
            format!("https://{authority}:{port}{path}")
        }
        .parse()?;
        let connector = Arc::new(Connector { transport, uri });
        let cancel = ctx.build.cancel.child_token();
        Ok(Self {
            pool: Mutex::new(Arc::new(new_pool(&connector, &cancel))),
            common,
            connector,
            cancel,
        })
    }
    async fn send(&self, question: &Question) -> Result<Message, FlowError> {
        // RFC 8484 section 4.1: id 0 keeps the request cacheable.
        let query = message::encode(&question.to_query(0, self.common.subnet))?;
        let pool = self.pool.lock().unwrap().clone();
        let mut stream = pool
            .open_stream(None, &Target::Socket(([0, 0, 0, 0], 0).into()))
            .await?;
        let io = |e: io::Error| FlowError::new(FlowErrorKind::Io, e);
        let pool_buf = &self.connector.transport.pool;
        let mut buf = pool_buf.allocate(0, query.len(), 0);
        buf.append(&query);
        poll_fn(|cx| stream.send.as_mut().poll_ready(cx))
            .await
            .map_err(io)?;
        stream.send.as_mut().start_send(buf).map_err(io)?;
        poll_fn(|cx| stream.send.as_mut().poll_close(cx))
            .await
            .map_err(io)?;
        let mut body = Vec::new();
        while let Some(chunk) = poll_fn(|cx| stream.recv.as_mut().poll_recv(cx))
            .await
            .map_err(io)?
        {
            body.extend_from_slice(chunk.as_slice());
            if body.len() > MAX_MESSAGE {
                return Err(message::protocol("DoH response too long"));
            }
        }
        let m = message::decode(&body)?;
        question.check(0, &m)?;
        Ok(m)
    }
}
fn new_pool(connector: &Arc<Connector>, cancel: &CancellationToken) -> SessionPool {
    SessionPool::new(
        connector.clone(),
        PoolOptions {
            max_sessions: NonZeroUsize::new(2).unwrap(),
            max_streams: NonZeroUsize::new(100).unwrap(),
            idle_timeout: IDLE_TIMEOUT,
            strategy: Strategy::Fill,
        },
        cancel,
    )
}
impl Upstream for DohUpstream {
    fn info(&self) -> &ServerInfo {
        &self.common.info
    }
    fn exchange<'a>(&'a self, question: &'a Question) -> BoxFuture<'a, Exchange> {
        Box::pin(self.common.bounded(self.send(question)))
    }
    fn reset(&self) {
        let fresh = Arc::new(new_pool(&self.connector, &self.cancel));
        let old = std::mem::replace(&mut *self.pool.lock().unwrap(), fresh);
        old.close();
    }
}
impl Drop for DohUpstream {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl SessionConnector for Connector {
    fn connect(&self) -> BoxFuture<'_, Result<Arc<dyn Session>, FlowError>> {
        Box::pin(async move {
            let stream = self.transport.connect().await?;
            let pool = self.transport.pool.clone();
            let (send, connection) =
                h2::client::handshake(compat::into_tokio(stream, pool.clone()))
                    .await
                    .map_err(h2_error)?;
            let (state, receiver) = watch::channel(SessionState::Ready);
            tokio::spawn(async move {
                let _ = connection.await;
                state.send_replace(SessionState::Closed);
            });
            Ok(Arc::new(H2Session {
                egress: super::observed_egress(),
                send,
                state: receiver,
                uri: self.uri.clone(),
                pool,
            }) as Arc<dyn Session>)
        })
    }
}

fn h2_error(e: h2::Error) -> FlowError {
    if e.is_io() {
        return FlowError::new(FlowErrorKind::Io, e);
    }
    FlowError::new(FlowErrorKind::Protocol, e)
}

struct H2Session {
    egress: Option<String>,
    send: h2::client::SendRequest<Bytes>,
    state: watch::Receiver<SessionState>,
    uri: http::Uri,
    pool: BufPool,
}
impl Session for H2Session {
    fn open_stream<'a>(&'a self, _: &'a Target) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(async move {
            if let Some(tag) = &self.egress {
                super::observe_egress(tag);
            }
            let send = self.send.clone().ready().await.map_err(h2_error)?;
            let (response, waiting) = oneshot::channel();
            Ok(Duplex {
                recv: Box::pin(H2Recv {
                    state: RecvState::Waiting(waiting),
                    pool: self.pool.clone(),
                }),
                send: Box::pin(H2Send {
                    pending: Some(Pending {
                        send,
                        uri: self.uri.clone(),
                        response,
                    }),
                }),
            })
        })
    }
    fn state(&self) -> watch::Receiver<SessionState> {
        self.state.clone()
    }
}

fn io_from_h2(e: h2::Error) -> io::Error {
    io::Error::other(e)
}

/// One DoH request: the stream carries a single message, and the request goes
/// out with it. Some servers (Cloudflare's) answer 400 to a POST without
/// `content-length`, so the headers wait until the body's length is known.
struct H2Send {
    pending: Option<Pending>,
}
struct Pending {
    send: h2::client::SendRequest<Bytes>,
    uri: http::Uri,
    response: oneshot::Sender<h2::client::ResponseFuture>,
}
impl SendStream for H2Send {
    fn headroom(&self) -> usize {
        0
    }
    fn tailroom(&self) -> usize {
        0
    }
    fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        // h2 buffers data beyond the peer's window; requests are a single small message.
        Poll::Ready(Ok(()))
    }
    fn start_send(mut self: Pin<&mut Self>, buf: Buf) -> io::Result<()> {
        let Some(Pending {
            mut send,
            uri,
            response,
        }) = self.pending.take()
        else {
            return Err(io::ErrorKind::BrokenPipe.into());
        };
        let request = http::Request::post(uri)
            .header(http::header::CONTENT_TYPE, CONTENT_TYPE)
            .header(http::header::ACCEPT, CONTENT_TYPE)
            .header(http::header::CONTENT_LENGTH, buf.as_slice().len())
            .body(())
            .map_err(io::Error::other)?;
        let (answer, mut body) = send.send_request(request, false).map_err(io_from_h2)?;
        body.send_data(Bytes::copy_from_slice(buf.as_slice()), true)
            .map_err(io_from_h2)?;
        // The receiver is gone only when the exchange was abandoned.
        let _ = response.send(answer);
        Ok(())
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_close(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        // Closing before sending a message abandons the request; the receiving
        // half then reports it.
        self.pending = None;
        Poll::Ready(Ok(()))
    }
}

enum RecvState {
    Waiting(oneshot::Receiver<h2::client::ResponseFuture>),
    Head(h2::client::ResponseFuture),
    Body(h2::RecvStream),
    Done,
}
struct H2Recv {
    state: RecvState,
    pool: BufPool,
}
impl RecvStream for H2Recv {
    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        loop {
            match &mut self.state {
                RecvState::Waiting(waiting) => {
                    let response = ready!(Pin::new(waiting).poll(cx)).map_err(|_| {
                        io::Error::new(io::ErrorKind::BrokenPipe, "DoH request was not sent")
                    })?;
                    self.state = RecvState::Head(response);
                }
                RecvState::Head(response) => {
                    let response = ready!(Pin::new(response).poll(cx)).map_err(io_from_h2)?;
                    let content_type = response
                        .headers()
                        .get(http::header::CONTENT_TYPE)
                        .and_then(|v| v.to_str().ok());
                    if response.status() != http::StatusCode::OK
                        || content_type.is_some_and(|t| !t.starts_with(CONTENT_TYPE))
                    {
                        self.state = RecvState::Done;
                        return Poll::Ready(Err(io::Error::other(format!(
                            "DoH server answered HTTP {}",
                            response.status()
                        ))));
                    }
                    self.state = RecvState::Body(response.into_body());
                }
                RecvState::Body(body) => {
                    let Some(chunk) = ready!(body.poll_data(cx)) else {
                        self.state = RecvState::Done;
                        return Poll::Ready(Ok(None));
                    };
                    let chunk = chunk.map_err(io_from_h2)?;
                    let _ = body.flow_control().release_capacity(chunk.len());
                    if chunk.is_empty() {
                        continue;
                    }
                    let mut buf = self.pool.allocate(0, chunk.len(), 0);
                    buf.append(&chunk);
                    return Poll::Ready(Ok(Some(buf)));
                }
                RecvState::Done => return Poll::Ready(Ok(None)),
            }
        }
    }
}

/// DNS over plain HTTP/1.1: the DoH proxy a Tailscale exit node serves on
/// its peerAPI, reached through the tailnet, which already encrypts it.
/// Connections are kept alive and reused, up to [`PLAIN_IDLE`] waiting for
/// at most [`IDLE_TIMEOUT`]; a query on a kept connection the server closed
/// meanwhile is sent again on a new one.
pub(crate) struct PlainDohUpstream {
    common: Common,
    transport: Transport,
    host: String,
    path: String,
    idle: Mutex<Vec<(compat::TokioStream, std::time::Instant)>>,
}

/// Kept-alive connections of a [`PlainDohUpstream`].
const PLAIN_IDLE: usize = 4;

impl PlainDohUpstream {
    pub(crate) fn new(common: Common, transport: Transport, host: String, path: String) -> Self {
        Self {
            common,
            transport,
            host,
            path,
            idle: Mutex::new(Vec::new()),
        }
    }

    fn take_idle(&self) -> Option<compat::TokioStream> {
        let mut idle = self.idle.lock().unwrap_or_else(|e| e.into_inner());
        idle.retain(|(_, since)| since.elapsed() < IDLE_TIMEOUT);
        idle.pop().map(|(stream, _)| stream)
    }

    fn keep(&self, stream: compat::TokioStream) {
        let mut idle = self.idle.lock().unwrap_or_else(|e| e.into_inner());
        if idle.len() < PLAIN_IDLE {
            idle.push((stream, std::time::Instant::now()));
        }
    }

    async fn send(&self, question: &Question) -> Result<Message, FlowError> {
        let query = message::encode(&question.to_query(0, self.common.subnet))?;
        if let Some(stream) = self.take_idle()
            && let Ok(answer) = self.ask(stream, &query, question).await
        {
            return Ok(answer);
        }
        let stream = self.transport.connect().await?;
        let stream = compat::into_tokio(stream, self.transport.pool.clone());
        self.ask(stream, &query, question).await
    }

    /// One query on `stream`, kept for the next when the server keeps it.
    async fn ask(
        &self,
        mut stream: compat::TokioStream,
        query: &[u8],
        question: &Question,
    ) -> Result<Message, FlowError> {
        use tokio::io::AsyncWriteExt;
        let io = |e: io::Error| FlowError::new(FlowErrorKind::Io, e);
        let head = format!(
            "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: {CONTENT_TYPE}\r\nAccept: {CONTENT_TYPE}\r\nContent-Length: {}\r\n\r\n",
            self.path,
            self.host,
            query.len()
        );
        stream.write_all(head.as_bytes()).await.map_err(io)?;
        stream.write_all(query).await.map_err(io)?;
        stream.flush().await.map_err(io)?;
        let response = read_response(&mut stream).await?;
        if response.status != 200 {
            return Err(FlowError::new(
                FlowErrorKind::Dns,
                format!("DoH server answered HTTP {}", response.status),
            ));
        }
        let m = message::decode(&response.body)?;
        question.check(0, &m)?;
        if response.reusable {
            self.keep(stream);
        }
        Ok(m)
    }
}

/// An HTTP/1.1 response read off a connection.
#[derive(Debug, PartialEq, Eq)]
struct Response {
    status: u16,
    body: Vec<u8>,
    /// The connection can carry the next request.
    reusable: bool,
}

/// Reads one response: its body by `Content-Length`, chunked, or to the
/// end of the connection (which then cannot be reused).
async fn read_response<S: tokio::io::AsyncRead + Unpin>(
    stream: &mut S,
) -> Result<Response, FlowError> {
    use tokio::io::AsyncReadExt;
    let io = |e: io::Error| FlowError::new(FlowErrorKind::Io, e);
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let end = loop {
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break at;
        }
        if buf.len() > 16 * 1024 {
            return Err(message::protocol("DoH response head too long"));
        }
        let n = stream.read(&mut chunk).await.map_err(io)?;
        if n == 0 {
            return Err(message::protocol("DoH response without a head"));
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    let mut rest = buf[end + 4..].to_vec();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split(' ').nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| message::protocol("DoH response without a status"))?;
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(n, v)| (n.trim().to_ascii_lowercase(), v.trim().to_ascii_lowercase()))
        .collect();
    let header = |name: &str| {
        headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    };
    let close = header("connection") == Some("close");
    let too_long = || message::protocol("DoH response too long");
    if let Some(length) = header("content-length").and_then(|v| v.parse::<usize>().ok()) {
        if length > MAX_MESSAGE {
            return Err(too_long());
        }
        while rest.len() < length {
            let n = stream.read(&mut chunk).await.map_err(io)?;
            if n == 0 {
                return Err(message::protocol("DoH response cut short"));
            }
            rest.extend_from_slice(&chunk[..n]);
        }
        rest.truncate(length);
        return Ok(Response {
            status,
            body: rest,
            reusable: !close,
        });
    }
    if header("transfer-encoding").is_some_and(|v| v.contains("chunked")) {
        let mut body = Vec::new();
        loop {
            // A chunk size line, the chunk and its CRLF; size 0 ends it.
            let line_end = loop {
                if let Some(at) = rest.windows(2).position(|w| w == b"\r\n") {
                    break at;
                }
                let n = stream.read(&mut chunk).await.map_err(io)?;
                if n == 0 {
                    return Err(message::protocol("DoH response cut short"));
                }
                rest.extend_from_slice(&chunk[..n]);
            };
            let size_text = String::from_utf8_lossy(&rest[..line_end]).into_owned();
            let size = usize::from_str_radix(size_text.split(';').next().unwrap_or("").trim(), 16)
                .map_err(|_| message::protocol("bad chunk size in a DoH response"))?;
            rest.drain(..line_end + 2);
            if size == 0 {
                // The trailer section ends with an empty line.
                while !rest.starts_with(b"\r\n") && rest.windows(4).all(|w| w != b"\r\n\r\n") {
                    let n = stream.read(&mut chunk).await.map_err(io)?;
                    if n == 0 {
                        break;
                    }
                    rest.extend_from_slice(&chunk[..n]);
                }
                return Ok(Response {
                    status,
                    body,
                    reusable: !close,
                });
            }
            while rest.len() < size + 2 {
                let n = stream.read(&mut chunk).await.map_err(io)?;
                if n == 0 {
                    return Err(message::protocol("DoH response cut short"));
                }
                rest.extend_from_slice(&chunk[..n]);
            }
            body.extend_from_slice(&rest[..size]);
            rest.drain(..size + 2);
            if body.len() > MAX_MESSAGE {
                return Err(too_long());
            }
        }
    }
    // Neither: the body runs to the end of the connection.
    loop {
        let n = stream.read(&mut chunk).await.map_err(io)?;
        if n == 0 {
            break;
        }
        rest.extend_from_slice(&chunk[..n]);
        if rest.len() > MAX_MESSAGE {
            return Err(too_long());
        }
    }
    Ok(Response {
        status,
        body: rest,
        reusable: false,
    })
}

impl Upstream for PlainDohUpstream {
    fn info(&self) -> &ServerInfo {
        &self.common.info
    }
    fn exchange<'a>(&'a self, question: &'a Question) -> BoxFuture<'a, Exchange> {
        Box::pin(self.common.bounded(self.send(question)))
    }
}

#[cfg(test)]
mod plain_tests {
    use super::{Response, read_response};

    async fn read(bytes: &[u8]) -> Result<Response, String> {
        let mut input = bytes;
        read_response(&mut input).await.map_err(|e| e.to_string())
    }

    #[tokio::test]
    async fn plain_http_responses() {
        let ok = b"HTTP/1.1 200 OK\r\nContent-Type: application/dns-message\r\nContent-Length: 3\r\n\r\nabcdef";
        assert_eq!(
            read(ok).await.unwrap(),
            Response {
                status: 200,
                body: b"abc".to_vec(),
                reusable: true
            }
        );
        let close = b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 1\r\n\r\nz";
        assert!(!read(close).await.unwrap().reusable);
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n1;x=y\r\nc\r\n0\r\n\r\n";
        assert_eq!(
            read(chunked).await.unwrap(),
            Response {
                status: 200,
                body: b"abc".to_vec(),
                reusable: true
            }
        );
        let no_length = b"HTTP/1.1 200 OK\r\n\r\nxyz";
        assert_eq!(
            read(no_length).await.unwrap(),
            Response {
                status: 200,
                body: b"xyz".to_vec(),
                reusable: false
            }
        );
        assert_eq!(
            read(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap()
                .status,
            403
        );
        assert!(
            read(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nab")
                .await
                .is_err()
        );
        assert!(read(b"garbage").await.is_err());
    }
}
