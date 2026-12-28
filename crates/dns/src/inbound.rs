//! The DNS inbound: answers client queries on UDP and TCP with origin `hijack`,
//! as a reloadable inbound component whose sockets survive reloads.
use crate::{
    message::{self, EDNS_PAYLOAD},
    router::{ClientInfo, Dns},
};
use hickory_proto::op::Message;
use rivulet_core::{
    cancel::CancellationToken,
    component::{
        BoxFuture, BuildContext, BuildError, Capabilities, ComponentRef, FlowSink, Handoff,
        Inbound, InheritedSockets, SettingsError, SettingsFactory, UdpSupport, ValidatedSettings,
    },
    error::FlowError,
    flow::Network,
    tag::Tag,
};
use rivulet_transport::Listener;
use std::{
    fmt, io,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpStream, UdpSocket},
    sync::{Semaphore, mpsc},
    time::timeout,
};

/// Answers hijacked queries; implemented by [`Dns`].
pub trait QueryHandler: Send + Sync + 'static {
    /// Returns the response to send, or none to send nothing.
    fn handle<'a>(
        &'a self,
        request: &'a Message,
        client: &'a ClientInfo,
    ) -> BoxFuture<'a, Option<Message>>;
}
impl QueryHandler for Dns {
    fn handle<'a>(
        &'a self,
        request: &'a Message,
        client: &'a ClientInfo,
    ) -> BoxFuture<'a, Option<Message>> {
        Box::pin(Dns::handle(self, request, client))
    }
}

/// TCP connections without a query for this long are closed (RFC 7766 section 6.2.3).
const TCP_IDLE: Duration = Duration::from_secs(30);
/// Queries over UDP answered at once; those beyond are dropped, as a full
/// socket buffer would, and asked again.
const UDP_QUERIES: usize = 1024;
/// Queries of one TCP connection answered at once; the next is read when one
/// of them is done.
const TCP_QUERIES: usize = 64;

/// Configuration `type` of the DNS inbound.
pub const INBOUND_TYPE: &str = "dns";

/// Validated DNS inbound settings.
///
/// ```json
/// { "listen": "127.0.0.1", "listen_port": 5353 }
/// ```
///
/// UDP and TCP listen on the same address; with port 0 both use the port
/// chosen for UDP.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InboundSettings {
    /// Address to listen on.
    pub listen: SocketAddr,
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawInbound {
    listen: std::net::IpAddr,
    listen_port: u16,
}
impl InboundSettings {
    /// Parses the protocol fields of an inbound object (without `type` and `tag`).
    pub fn from_json(value: &serde_json::Value) -> Result<Self, Vec<SettingsError>> {
        use serde::Deserialize;
        let raw = RawInbound::deserialize(value).map_err(|e| {
            vec![SettingsError {
                path: String::new(),
                message: e.to_string(),
            }]
        })?;
        Ok(Self {
            listen: SocketAddr::new(raw.listen, raw.listen_port),
        })
    }
}

/// Validates DNS inbound settings and builds [`DnsInbound`] instances.
///
/// Building needs the query path, which only the engine has, so the build
/// method takes the [`QueryHandler`] besides the [`BuildContext`].
#[derive(Clone, Copy, Debug, Default)]
pub struct DnsInboundFactory;
impl SettingsFactory for DnsInboundFactory {
    fn type_name(&self) -> &'static str {
        INBOUND_TYPE
    }
    fn validate(
        &self,
        settings: &serde_json::Value,
    ) -> Result<ValidatedSettings, Vec<SettingsError>> {
        Ok(Box::new(InboundSettings::from_json(settings)?))
    }
    fn capabilities(&self, settings: &ValidatedSettings) -> Capabilities {
        let port = settings
            .downcast_ref::<InboundSettings>()
            .map_or(0, |s| s.listen.port());
        Capabilities {
            tcp: true,
            udp: UdpSupport::Native,
            multiplexed: false,
            requires_privilege: (1..1024).contains(&port),
        }
    }
    fn references(&self, _: &ValidatedSettings) -> Vec<ComponentRef> {
        Vec::new()
    }
}
impl DnsInboundFactory {
    /// Builds an inbound answering with `handler`, taking over the sockets
    /// in [`BuildContext::inherited`] when they serve the same address.
    pub fn build(
        &self,
        settings: &ValidatedSettings,
        ctx: &BuildContext,
        handler: Arc<dyn QueryHandler>,
    ) -> Result<Arc<DnsInbound>, BuildError> {
        let settings = settings
            .downcast_ref::<InboundSettings>()
            .ok_or("settings were not validated by the dns inbound factory")?;
        Ok(Arc::new(DnsInbound::new(settings.listen, ctx, handler)?))
    }
}

/// The UDP socket and TCP listener of a DNS inbound, shared with the
/// instance replacing it so a reload does not rebind the port.
#[derive(Debug)]
pub struct DnsSockets {
    configured: SocketAddr,
    /// `None` once closed. Receive loops and pending replies hold clones, so
    /// the port is released when the last of them is done.
    udp: Mutex<Option<Arc<UdpSocket>>>,
    /// Fires on close, ending every UDP receive loop.
    udp_closed: CancellationToken,
    tcp: Arc<Listener>,
}
impl DnsSockets {
    /// Reuses `inherited` when it holds sockets for the same address
    /// (configured or bound), and otherwise binds UDP and then TCP on the
    /// port UDP got.
    pub fn bind_or_inherit(addr: SocketAddr, inherited: Option<&Handoff>) -> io::Result<Arc<Self>> {
        if let Some(sockets) = inherited
            .and_then(|r| Arc::clone(r).downcast::<Self>().ok())
            .filter(|s| s.configured == addr || s.tcp.local_addr() == addr)
        {
            return Ok(sockets);
        }
        // Sockets from another process: both, or neither.
        if let Some(sockets) =
            inherited.and_then(|r| Arc::clone(r).downcast::<InheritedSockets>().ok())
            && let Some(udp) = sockets.take_udp(addr)
        {
            let local = udp.local_addr()?;
            let tcp = Listener::bind_or_inherit(addr, inherited)?;
            if tcp.local_addr() != local {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the inherited UDP and TCP sockets are on different addresses",
                ));
            }
            udp.set_nonblocking(true)?;
            return Ok(Arc::new(Self {
                configured: addr,
                udp: Mutex::new(Some(Arc::new(UdpSocket::from_std(udp)?))),
                udp_closed: CancellationToken::new(),
                tcp,
            }));
        }
        // With port 0 the UDP socket picks the port; the same TCP port may
        // be in use already, so pick again rather than fail.
        let mut attempts = 0;
        let (udp, tcp) = loop {
            let udp = rivulet_transport::bind_udp(addr)?;
            let local = udp.local_addr()?;
            match Listener::bind_or_inherit(local, None) {
                Ok(tcp) => break (udp, tcp),
                Err(e)
                    if addr.port() == 0
                        && e.kind() == io::ErrorKind::AddrInUse
                        && attempts < 16 =>
                {
                    attempts += 1;
                }
                Err(e) => return Err(e),
            }
        };
        udp.set_nonblocking(true)?;
        let udp = UdpSocket::from_std(udp)?;
        Ok(Arc::new(Self {
            configured: addr,
            udp: Mutex::new(Some(Arc::new(udp))),
            udp_closed: CancellationToken::new(),
            tcp,
        }))
    }
    /// The bound address of both sockets.
    pub fn local_addr(&self) -> SocketAddr {
        self.tcp.local_addr()
    }
    /// The address the sockets were configured with.
    pub fn configured_addr(&self) -> SocketAddr {
        self.configured
    }
    /// Duplicates of both sockets, for another process to take over
    /// ([`InheritedSockets`]); `None` once closed.
    pub fn duplicate(&self) -> io::Result<Option<(std::net::UdpSocket, std::net::TcpListener)>> {
        let udp = self.udp.lock().unwrap().clone();
        let (Some(udp), Some(tcp)) = (udp, self.tcp.duplicate()?) else {
            return Ok(None);
        };
        // A tokio socket has no `try_clone`; duplicate the descriptor.
        use rivulet_core::fd::AsFd;
        let fd = udp.as_fd().try_clone_to_owned()?;
        Ok(Some((std::net::UdpSocket::from(fd), tcp)))
    }
    /// Closes both sockets for every holder: receive and accept loops end,
    /// later ones return at once, and the TCP port refuses new connections.
    /// The UDP port is released as soon as the replies to queries already
    /// received have been sent; TCP connections already accepted continue.
    pub fn close(&self) {
        self.udp_closed.cancel();
        self.udp.lock().unwrap().take();
        self.tcp.close();
    }
    /// Whether [`DnsSockets::close`] was called.
    pub fn is_closed(&self) -> bool {
        self.udp_closed.is_cancelled()
    }
}

/// A DNS listener on one UDP and one TCP socket with the same address,
/// answering with origin `hijack`. It admits no flows: the sink passed to
/// [`Inbound::run`] is unused.
pub struct DnsInbound {
    reporter: Option<Arc<dyn rivulet_core::component::DirectUdp>>,
    sockets: Arc<DnsSockets>,
    tag: Option<Tag>,
    handler: Arc<dyn QueryHandler>,
    cancel: CancellationToken,
}
impl fmt::Debug for DnsInbound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DnsInbound")
            .field("sockets", &self.sockets)
            .field("tag", &self.tag)
            .finish_non_exhaustive()
    }
}
impl DnsInbound {
    /// Binds `listen` (or takes over the inherited sockets) and answers with
    /// `handler`; the context supplies the tag and the lifetime token.
    pub fn new(
        listen: SocketAddr,
        ctx: &BuildContext,
        handler: Arc<dyn QueryHandler>,
    ) -> io::Result<Self> {
        Ok(Self {
            reporter: ctx.direct_udp.clone(),
            sockets: DnsSockets::bind_or_inherit(listen, ctx.inherited.as_ref())?,
            tag: ctx.tag.clone(),
            handler,
            cancel: ctx.cancel.clone(),
        })
    }
    /// The bound address.
    pub fn local_addr(&self) -> SocketAddr {
        self.sockets.local_addr()
    }
    /// Serves queries until the lifetime token fires or the future is
    /// dropped; per-query failures never end it. Queries already received
    /// are answered even after the future is dropped.
    pub async fn serve(&self) -> Result<(), FlowError> {
        let udp = self.serve_udp();
        let tcp = self.sockets.tcp.accept_loop_observed(
            &self.cancel,
            || self.socket_failed("dns.tcp"),
            |stream, peer| {
                let client = ClientInfo {
                    inbound: self.tag.clone(),
                    source: peer,
                    network: Network::Tcp,
                    mode: None,
                };
                tokio::spawn(self.cancel.clone().run_until_cancelled_owned(serve_tcp(
                    stream,
                    client,
                    self.handler.clone(),
                )));
            },
        );
        tokio::select! {
            () = udp => Ok(()),
            result = tcp => result,
        }
    }
    fn socket_failed(&self, role: &'static str) {
        if let Some(reporter) = &self.reporter {
            reporter.socket_failed(role);
        }
    }

    async fn serve_udp(&self) {
        let mut buf = vec![0; 65535];
        let room = Arc::new(Semaphore::new(UDP_QUERIES));
        loop {
            let socket = {
                let mut slot = self.sockets.udp.lock().unwrap();
                if self.sockets.is_closed() || self.cancel.is_cancelled() {
                    return;
                }
                if slot.is_none() {
                    let bound = rivulet_transport::bind_udp(self.local_addr())
                        .and_then(UdpSocket::from_std);
                    *slot = bound.ok().map(Arc::new);
                }
                slot.clone()
            };
            let Some(socket) = socket else {
                tokio::select! {
                    () = self.cancel.cancelled() => return,
                    () = self.sockets.udp_closed.cancelled() => return,
                    () = tokio::time::sleep(Duration::from_secs(1)) => continue,
                }
            };
            let failed = CancellationToken::new();
            loop {
                tokio::select! {
                    () = failed.cancelled() => break,
                    () = self.cancel.cancelled() => return,
                    () = self.sockets.udp_closed.cancelled() => return,
                    received = socket.recv_from(&mut buf) => {
                        // ICMP errors from earlier replies surface here on some platforms.
                        let (n, peer) = match received {
                            Ok(received) => received,
                            Err(e) if rivulet_transport::batch_udp::socket_is_dead(&e) => break,
                            Err(_) => {
                                tokio::time::sleep(Duration::from_millis(50)).await;
                                continue;
                            }
                        };
                        let Ok(permit) = room.clone().try_acquire_owned() else { continue };
                        let Ok(request) = message::decode(&buf[..n]) else { continue };
                        let socket = socket.clone();
                        let handler = self.handler.clone();
                        let client = ClientInfo {
                            inbound: self.tag.clone(),
                            source: peer,
                            network: Network::Udp,
                            mode: None,
                        };
                        let signal = failed.clone();
                        tokio::spawn(self.cancel.clone().run_until_cancelled_owned(failed.clone().run_until_cancelled_owned(async move {
                            let _permit = permit;
                            if let Some(response) = handler.handle(&request, &client).await
                                && let Some(bytes) = udp_bytes(&request, &response)
                                && let Err(e) = socket.send_to(&bytes, peer).await
                                && rivulet_transport::batch_udp::socket_is_dead(&e)
                            {
                                signal.cancel();
                            }
                        })));
                    }
                }
            }
            failed.cancel();
            let removed = {
                let mut slot = self.sockets.udp.lock().unwrap();
                if slot.as_ref().is_some_and(|s| Arc::ptr_eq(s, &socket)) {
                    slot.take();
                    true
                } else {
                    false
                }
            };
            if removed {
                self.socket_failed("dns.udp");
            }
        }
    }
}
impl Inbound for DnsInbound {
    fn run(&self, _: Arc<dyn FlowSink>) -> BoxFuture<'_, Result<(), FlowError>> {
        Box::pin(self.serve())
    }
    fn handoff(&self) -> Option<Handoff> {
        Some(self.sockets.clone())
    }
    fn local_addrs(&self) -> Vec<SocketAddr> {
        vec![self.local_addr()]
    }
    /// Closes the UDP socket and the TCP listener (see
    /// [`DnsSockets::close`]).
    fn stop_listening(&self) {
        self.sockets.close();
    }
}

/// Answers one hijacked query given in wire format, for a transport the
/// caller frames itself (such as DNS caught on port 53 of a TUN interface).
/// With `udp`, the response is fitted to the client's UDP payload limit,
/// truncated if needed. `None` means send nothing: the request was not a
/// query, or a rule dropped it.
pub async fn answer_bytes(
    handler: &dyn QueryHandler,
    request: &[u8],
    client: &ClientInfo,
    udp: bool,
) -> Option<Vec<u8>> {
    let request = message::decode(request).ok()?;
    let response = handler.handle(&request, client).await?;
    if udp {
        udp_bytes(&request, &response)
    } else {
        message::encode(&response).ok()
    }
}

// Fits the response to the client's UDP payload limit, truncating if needed.
fn udp_bytes(request: &Message, response: &Message) -> Option<Vec<u8>> {
    let limit = request
        .edns
        .as_ref()
        .map_or(512, |e| e.max_payload().clamp(512, EDNS_PAYLOAD))
        .into();
    let bytes = message::encode(response).ok()?;
    if bytes.len() <= limit {
        return Some(bytes);
    }
    message::encode(&response.truncate()).ok()
}

async fn serve_tcp(stream: TcpStream, client: ClientInfo, handler: Arc<dyn QueryHandler>) {
    let (mut read, mut write) = stream.into_split();
    let (responses, mut queue) = mpsc::channel::<Vec<u8>>(16);
    let writer = tokio::spawn(async move {
        while let Some(bytes) = queue.recv().await {
            let Ok(len) = u16::try_from(bytes.len()) else {
                continue;
            };
            if write.write_all(&len.to_be_bytes()).await.is_err()
                || write.write_all(&bytes).await.is_err()
            {
                return;
            }
        }
        let _ = write.shutdown().await;
    });
    let client = Arc::new(client);
    let room = Arc::new(Semaphore::new(TCP_QUERIES));
    loop {
        let Ok(permit) = room.clone().acquire_owned().await else {
            break;
        };
        let Ok(Ok(len)) = timeout(TCP_IDLE, read.read_u16()).await else {
            break;
        };
        let mut frame = vec![0; len.into()];
        if !matches!(
            timeout(TCP_IDLE, read.read_exact(&mut frame)).await,
            Ok(Ok(_))
        ) {
            break;
        }
        let Ok(request) = message::decode(&frame) else {
            break;
        };
        // Queries on one connection are answered concurrently, in completion order.
        let (handler, client, responses) = (handler.clone(), client.clone(), responses.clone());
        tokio::spawn(async move {
            let _permit = permit;
            if let Some(response) = handler.handle(&request, &client).await
                && let Ok(bytes) = message::encode(&response)
            {
                let _ = responses.send(bytes).await;
            }
        });
    }
    drop(responses);
    let _ = writer.await;
}
