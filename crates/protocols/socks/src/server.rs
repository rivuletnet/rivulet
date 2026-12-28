//! Server side of the SOCKS5 handshake and the offers it produces.
use crate::{
    codec::{self, AddrError, reply},
    settings::{self, User},
    udp,
};
use rivulet_core::{
    addr::Target,
    buf::BufPool,
    cancel::CancellationToken,
    component::{BoxFuture, DirectUdp, FlowSink},
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, Network},
    generation::Generation,
    offer::{AcceptReply, DatagramOffer, StreamOffer},
    stream::Duplex,
    tag::Tag,
};
use rivulet_transport::handshake::{self as io, Handshake};
use std::{
    net::{Ipv4Addr, SocketAddr},
    sync::Arc,
};
use tokio::{io::AsyncWriteExt, net::TcpStream, time::Instant};

/// Handles SOCKS5 connections for one inbound instance: authenticates the
/// client, reads its request and hands it to a [`FlowSink`] as an offer.
pub struct Server {
    tag: Tag,
    users: Arc<[User]>,
    pool: BufPool,
    cancel: CancellationToken,
    /// Protects the UDP relays from the embedding platform's VPN.
    protect: Option<Arc<dyn DirectUdp>>,
}

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server")
            .field("tag", &self.tag)
            .field("users", &self.users.len())
            .field("protect", &self.protect.is_some())
            .finish_non_exhaustive()
    }
}

/// A parsed request ready to be offered.
enum Request {
    Connect(Target),
    Associate(Target),
}

impl Server {
    /// Creates a handler. `tag` names the admitting inbound in each
    /// [`FlowContext`]; `cancel` ends UDP relays when the instance shuts down.
    pub fn new(tag: Tag, users: Vec<User>, pool: BufPool, cancel: CancellationToken) -> Self {
        Self {
            tag,
            users: users.into(),
            pool,
            cancel,
            protect: None,
        }
    }

    /// Has `direct` protect each UDP relay before it sends
    /// ([`DirectUdp::protect`]): inside an Android app, replies to clients
    /// on the local network would otherwise go into the VPN interface.
    pub fn with_protection(mut self, direct: Option<Arc<dyn DirectUdp>>) -> Self {
        self.protect = direct;
        self
    }

    /// Runs the handshake on an accepted connection and hands the request to
    /// `sink`. Connections that fail, time out at `deadline` or send an
    /// unsupported request are answered (where SOCKS5 has an answer) and
    /// closed.
    pub async fn serve(
        &self,
        stream: TcpStream,
        peer: SocketAddr,
        deadline: Instant,
        sink: &dyn FlowSink,
    ) {
        let Ok(Some((hs, request, user))) =
            tokio::time::timeout_at(deadline, self.handshake(Handshake::new(stream))).await
        else {
            return;
        };
        let (stream, early) = hs.into_parts();
        match request {
            Request::Connect(target) => {
                let mut ctx = self.context(Network::Tcp, peer, target, user);
                ctx.proxy_client_endpoint = stream.local_addr().ok();
                let offer = ConnectOffer {
                    stream: Some(stream),
                    early,
                    pool: self.pool.clone(),
                    deadline,
                };
                sink.accept_stream(ctx, Box::new(offer));
            }
            Request::Associate(hint) => {
                let mut ctx = self.context(Network::Udp, peer, hint.clone(), user);
                ctx.proxy_client_endpoint = stream.local_addr().ok();
                let offer = AssociateOffer {
                    stream: Some(stream),
                    peer,
                    hint,
                    pool: self.pool.clone(),
                    cancel: self.cancel.clone(),
                    protect: self.protect.clone(),
                    deadline,
                };
                sink.accept_datagrams(ctx, Box::new(offer));
            }
        }
    }

    /// Ingress facts for a request. The engine stamps the generation of the
    /// snapshot that dispatches the flow, so the default here is a placeholder.
    fn context(
        &self,
        network: Network,
        peer: SocketAddr,
        target: Target,
        user: Option<String>,
    ) -> FlowContext {
        let mut ctx = FlowContext::new(
            network,
            self.tag.clone(),
            peer,
            target,
            Generation::default(),
        );
        ctx.set_auth_user(user);
        ctx
    }

    /// Returns the request and the authenticated user, or `None` after
    /// answering (if possible) a connection that cannot proceed.
    async fn handshake(&self, mut hs: Handshake) -> Option<(Handshake, Request, Option<String>)> {
        // Greeting: VER, NMETHODS, METHODS.
        let head = hs.need(2).await.ok()?;
        if head[0] != codec::VERSION {
            return None;
        }
        let n = usize::from(head[1]);
        let methods = &hs.need(2 + n).await.ok()?[2..2 + n];
        let wanted = if self.users.is_empty() {
            codec::METHOD_NONE
        } else {
            codec::METHOD_PASSWORD
        };
        let method = if methods.contains(&wanted) {
            wanted
        } else {
            codec::METHOD_UNACCEPTABLE
        };
        hs.consume(2 + n);
        hs.stream.write_all(&[codec::VERSION, method]).await.ok()?;
        if method == codec::METHOD_UNACCEPTABLE {
            return None;
        }
        let user = if method == codec::METHOD_PASSWORD {
            Some(self.authenticate(&mut hs).await?)
        } else {
            None
        };
        // Request: VER, CMD, RSV, then the destination.
        let head = hs.need(4).await.ok()?;
        if head[0] != codec::VERSION {
            return None;
        }
        let command = head[1];
        let target = loop {
            match codec::parse_target(&hs.need(4).await.ok()?[3..]) {
                Ok((target, len)) => {
                    hs.consume(3 + len);
                    break target;
                }
                Err(AddrError::Incomplete(len)) => {
                    hs.need(3 + len).await.ok()?;
                }
                Err(AddrError::UnknownType) => {
                    return refuse(hs, reply::ADDRESS_NOT_SUPPORTED).await;
                }
                Err(AddrError::InvalidDomain) => {
                    return refuse(hs, reply::GENERAL_FAILURE).await;
                }
            }
        };
        let request = match command {
            codec::CMD_CONNECT => Request::Connect(target),
            codec::CMD_UDP_ASSOCIATE => Request::Associate(target),
            codec::CMD_BIND => return refuse(hs, reply::COMMAND_NOT_SUPPORTED).await,
            _ => return refuse(hs, reply::COMMAND_NOT_SUPPORTED).await,
        };
        Some((hs, request, user))
    }

    /// Runs RFC 1929 username/password authentication.
    async fn authenticate(&self, hs: &mut Handshake) -> Option<String> {
        // VER, ULEN, UNAME, PLEN, PASSWD.
        let head = hs.need(2).await.ok()?;
        if head[0] != codec::AUTH_VERSION {
            return None;
        }
        let ulen = usize::from(head[1]);
        let plen = usize::from(hs.need(3 + ulen).await.ok()?[2 + ulen]);
        let total = 3 + ulen + plen;
        let msg = hs.need(total).await.ok()?;
        let user = settings::authenticate(&self.users, &msg[2..2 + ulen], &msg[3 + ulen..total])
            .map(|user| user.username.clone());
        hs.consume(total);
        let status = if user.is_some() { 0 } else { 1 };
        hs.stream
            .write_all(&[codec::AUTH_VERSION, status])
            .await
            .ok()?;
        user
    }
}

/// Sends a failure reply and closes the connection.
async fn refuse<T>(hs: Handshake, code: u8) -> Option<T> {
    let (out, n) = codec::encode_reply(code, unspecified());
    io::reply_and_close(hs.into_parts().0, &out[..n]).await;
    None
}

fn unspecified() -> SocketAddr {
    (Ipv4Addr::UNSPECIFIED, 0).into()
}

/// Sends the failure reply without blocking, for offers dropped unanswered.
fn reply_now(stream: &TcpStream, kind: FlowErrorKind) {
    let (out, n) = codec::encode_reply(codec::reply_code(kind), unspecified());
    let _ = stream.try_write(&out[..n]);
}

/// Answers a refused request: the reply for `kind`, or nothing at all until
/// `deadline` when the flow is dropped.
async fn refuse_request(stream: TcpStream, kind: FlowErrorKind, deadline: Instant) {
    if kind == FlowErrorKind::Dropped {
        return io::hold_and_close(stream, deadline).await;
    }
    let (out, n) = codec::encode_reply(codec::reply_code(kind), unspecified());
    io::reply_and_close(stream, &out[..n]).await;
}

/// A CONNECT request waiting for the engine's answer.
struct ConnectOffer {
    stream: Option<TcpStream>,
    early: Vec<u8>,
    pool: BufPool,
    /// End of the handshake, until which a dropped request is held.
    deadline: Instant,
}

impl StreamOffer for ConnectOffer {
    fn accept(
        mut self: Box<Self>,
        answer: AcceptReply,
    ) -> BoxFuture<'static, Result<Duplex, FlowError>> {
        let mut stream = self.stream.take().expect("offer answered once");
        let early = std::mem::take(&mut self.early);
        let pool = self.pool.clone();
        Box::pin(async move {
            let (out, n) =
                codec::encode_reply(reply::SUCCEEDED, answer.bound.unwrap_or_else(unspecified));
            stream
                .write_all(&out[..n])
                .await
                .map_err(|e| FlowError::new(FlowErrorKind::Io, e))?;
            Ok(io::duplex(stream, early, pool, answer.alloc))
        })
    }

    fn reject(mut self: Box<Self>, reason: FlowError) -> BoxFuture<'static, ()> {
        let stream = self.stream.take().expect("offer answered once");
        Box::pin(refuse_request(stream, reason.kind, self.deadline))
    }
}

impl Drop for ConnectOffer {
    fn drop(&mut self) {
        if let Some(stream) = &self.stream {
            reply_now(stream, FlowErrorKind::Io);
        }
    }
}

/// A UDP ASSOCIATE request waiting for the engine's answer.
struct AssociateOffer {
    stream: Option<TcpStream>,
    peer: SocketAddr,
    hint: Target,
    pool: BufPool,
    cancel: CancellationToken,
    protect: Option<Arc<dyn DirectUdp>>,
    /// End of the handshake, until which a dropped request is held.
    deadline: Instant,
}

impl DatagramOffer for AssociateOffer {
    fn accept(
        mut self: Box<Self>,
        answer: AcceptReply,
    ) -> BoxFuture<'static, Result<DatagramSession, FlowError>> {
        let stream = self.stream.take().expect("offer answered once");
        let (peer, hint, pool) = (self.peer, self.hint.clone(), self.pool.clone());
        let protect = self.protect.clone();
        let end = self.cancel.child_token();
        Box::pin(async move {
            let io_error = |e| FlowError::new(FlowErrorKind::Io, e);
            let mut stream = stream;
            // Relay on the address the client reached us at, so it is
            // reachable over the same path as the control connection. A
            // dual-stack listener reports IPv4 clients as IPv4-mapped; the
            // relay uses the plain IPv4 address.
            let local = stream.local_addr().map_err(io_error)?;
            let bound = rivulet_transport::bind_udp((local.ip().to_canonical(), 0).into())
                .and_then(tokio::net::UdpSocket::from_std)
                .and_then(|relay| {
                    use rivulet_core::fd::AsFd;
                    match &protect {
                        Some(protect) => protect.protect(relay.as_fd()).map(|()| relay),
                        None => Ok(relay),
                    }
                });
            let relay = match bound {
                Ok(relay) => relay,
                Err(e) => {
                    let (out, n) = codec::encode_reply(reply::GENERAL_FAILURE, unspecified());
                    io::reply_and_close(stream, &out[..n]).await;
                    return Err(io_error(e));
                }
            };
            #[cfg(target_os = "linux")]
            rivulet_transport::batch_udp::tune_recv_buffer(&relay);
            let relay_addr = relay.local_addr().map_err(io_error)?;
            let (out, n) = codec::encode_reply(reply::SUCCEEDED, relay_addr);
            stream.write_all(&out[..n]).await.map_err(io_error)?;
            Ok(udp::session(
                stream,
                relay,
                udp::ClientFilter::new(peer, &hint),
                pool,
                answer.alloc,
                end,
            ))
        })
    }

    fn reject(mut self: Box<Self>, reason: FlowError) -> BoxFuture<'static, ()> {
        let stream = self.stream.take().expect("offer answered once");
        Box::pin(refuse_request(stream, reason.kind, self.deadline))
    }
}

impl Drop for AssociateOffer {
    fn drop(&mut self) {
        if let Some(stream) = &self.stream {
            reply_now(stream, FlowErrorKind::Io);
        }
    }
}
