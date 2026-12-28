//! The first request on a client connection and the offer it produces.
use crate::{
    basic,
    forward::{self, First, InFlight, Session},
    head::{self, HeadError, Request},
    settings::{self, User},
};
use rivulet_core::{
    buf::BufPool,
    component::{BoxFuture, FlowSink},
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, Network},
    generation::Generation,
    offer::{AcceptReply, StreamOffer},
    stream::Duplex,
    tag::Tag,
};
use rivulet_transport::handshake::{self as io, Handshake};
use std::{net::SocketAddr, sync::Arc};
use tokio::{io::AsyncWriteExt, net::TcpStream, time::Instant};

/// Handles HTTP proxy connections for one inbound instance: reads the first
/// request, authenticates it and hands it to a [`FlowSink`] as an offer.
#[derive(Debug)]
pub struct Server {
    tag: Tag,
    users: Arc<[User]>,
    pool: BufPool,
}

/// Translates an engine failure into the status the client sees.
pub(crate) fn status(kind: FlowErrorKind) -> u16 {
    match kind {
        FlowErrorKind::Timeout => 504,
        FlowErrorKind::Rejected => 403,
        // An upstream proxy refused our credentials. Not 407, which would
        // ask this client for its own.
        FlowErrorKind::Auth => 502,
        FlowErrorKind::Unsupported => 501,
        FlowErrorKind::Cancelled => 503,
        _ => 502,
    }
}

/// A complete response without a body that closes the connection.
fn error_response(code: u16) -> Vec<u8> {
    let reason = match code {
        400 => "Bad Request",
        403 => "Forbidden",
        407 => "Proxy Authentication Required",
        431 => "Request Header Fields Too Large",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "Bad Gateway",
    };
    let challenge = if code == 407 {
        "Proxy-Authenticate: Basic realm=\"rivulet\"\r\n"
    } else {
        ""
    };
    format!("HTTP/1.1 {code} {reason}\r\n{challenge}Connection: close\r\nContent-Length: 0\r\n\r\n")
        .into_bytes()
}

const ESTABLISHED: &[u8] = b"HTTP/1.1 200 Connection established\r\n\r\n";

impl Server {
    /// Creates a handler. `tag` names the admitting inbound in each
    /// [`FlowContext`].
    pub fn new(tag: Tag, users: Vec<User>, pool: BufPool) -> Self {
        Self {
            tag,
            users: users.into(),
            pool,
        }
    }

    /// Reads the first request on an accepted connection and hands it to
    /// `sink`. Requests that are malformed, unauthenticated or not proxy
    /// requests are answered with an error status and closed; a connection
    /// that does not deliver a complete head by `deadline` is closed.
    pub async fn serve(
        &self,
        stream: TcpStream,
        peer: SocketAddr,
        deadline: Instant,
        sink: &dyn FlowSink,
    ) {
        let mut hs = Handshake::new(stream);
        let len = match tokio::time::timeout_at(deadline, read_head(&mut hs)).await {
            Ok(Ok(len)) => len,
            Ok(Err(Some(error))) => return refuse(hs, head_status(error)).await,
            Ok(Err(None)) | Err(_) => return,
        };
        let request = match hs.need(len).await.map(|buf| Request::parse(&buf[..len])) {
            Ok(Ok(request)) => request,
            Ok(Err(error)) => return refuse(hs, head_status(error)).await,
            Err(_) => return,
        };
        hs.consume(len);
        let user = match self.authenticate(&request) {
            Ok(user) => user,
            Err(()) => return refuse(hs, 407).await,
        };
        let mode = match request.forward {
            None => Mode::Connect,
            Some(_) => {
                let framing = match request.framing() {
                    Ok(framing) => framing,
                    Err(error) => return refuse(hs, head_status(error)).await,
                };
                let in_flight = InFlight::new(&request);
                Mode::Forward(First {
                    head: request.encode_forward(in_flight.close),
                    framing,
                    in_flight,
                    session: Session {
                        target: request.target.clone(),
                        user: user.clone(),
                        users: self.users.clone(),
                    },
                })
            }
        };
        // The engine stamps the generation of the snapshot that dispatches
        // the flow, so the default here is a placeholder.
        let mut ctx = FlowContext::new(
            Network::Tcp,
            self.tag.clone(),
            peer,
            request.target,
            Generation::default(),
        );
        ctx.set_auth_user(user);
        let (stream, early) = hs.into_parts();
        ctx.proxy_client_endpoint = stream.local_addr().ok();
        sink.accept_stream(
            ctx,
            Box::new(Offer {
                stream: Some(stream),
                early,
                mode: Some(mode),
                pool: self.pool.clone(),
                deadline,
            }),
        );
    }

    /// Returns the authenticated user, `Ok(None)` when no users are
    /// configured, or `Err` when credentials are missing or wrong.
    fn authenticate(&self, request: &Request) -> Result<Option<String>, ()> {
        if self.users.is_empty() {
            return Ok(None);
        }
        request
            .values("proxy-authorization")
            .next()
            .and_then(basic::credentials)
            .and_then(|c| settings::authenticate_basic(&self.users, &c))
            .map(|user| Some(user.username.clone()))
            .ok_or(())
    }
}

fn head_status(error: HeadError) -> u16 {
    match error {
        HeadError::BadRequest => 400,
        HeadError::TooLarge => 431,
    }
}

/// Reads until a complete request head is buffered and returns its length.
/// `Err(None)` means the client went away.
async fn read_head(hs: &mut Handshake) -> Result<usize, Option<HeadError>> {
    let mut have = 0;
    loop {
        let buf = hs.need(have + 1).await.map_err(|_| None)?;
        have = buf.len();
        if let Some(len) = head::request_len(buf).map_err(Some)? {
            return Ok(len);
        }
    }
}

async fn refuse(hs: Handshake, code: u16) {
    io::reply_and_close(hs.into_parts().0, &error_response(code)).await;
}

enum Mode {
    Connect,
    Forward(First),
}

/// A proxy request waiting for the engine's answer.
struct Offer {
    stream: Option<TcpStream>,
    early: Vec<u8>,
    mode: Option<Mode>,
    pool: BufPool,
    /// End of the handshake, until which a dropped request is held.
    deadline: Instant,
}

impl StreamOffer for Offer {
    fn accept(
        mut self: Box<Self>,
        answer: AcceptReply,
    ) -> BoxFuture<'static, Result<Duplex, FlowError>> {
        let mut stream = self.stream.take().expect("offer answered once");
        let early = std::mem::take(&mut self.early);
        let mode = self.mode.take().expect("offer answered once");
        let pool = self.pool.clone();
        Box::pin(async move {
            match mode {
                Mode::Connect => {
                    stream
                        .write_all(ESTABLISHED)
                        .await
                        .map_err(|e| FlowError::new(FlowErrorKind::Io, e))?;
                    Ok(io::duplex(stream, early, pool, answer.alloc))
                }
                // The response comes from the target; the rewritten request
                // is the first chunk the engine forwards.
                Mode::Forward(first) => {
                    Ok(forward::duplex(stream, first, early, pool, answer.alloc))
                }
            }
        })
    }

    fn reject(mut self: Box<Self>, reason: FlowError) -> BoxFuture<'static, ()> {
        let stream = self.stream.take().expect("offer answered once");
        let deadline = self.deadline;
        Box::pin(async move {
            if reason.kind == FlowErrorKind::Dropped {
                io::hold_and_close(stream, deadline).await;
            } else {
                io::reply_and_close(stream, &error_response(status(reason.kind))).await;
            }
        })
    }
}

impl Drop for Offer {
    fn drop(&mut self) {
        if let Some(stream) = &self.stream {
            let _ = stream.try_write(&error_response(status(FlowErrorKind::Io)));
        }
    }
}
