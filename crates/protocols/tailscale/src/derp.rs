//! DERP: relays that forward packets between nodes by node key.
//!
//! A client connects over TLS, upgrades an HTTP/1.1 request to the framed
//! DERP protocol, proves its node key with a nacl box sealed to the server's
//! key, and then sends and receives packets addressed by node key. Frames are
//! a type byte, a big-endian 32-bit length and the body.
//!
//! **WebSocket fallback** (Go's `feature/derpwebsocket`): some HTTP proxies
//! that intercept TLS refuse the `Upgrade: DERP` request but let WebSocket
//! upgrades through. When the upgrade is answered with anything but `101`
//! after the TLS handshake succeeded, the client connects again and speaks
//! DERP in binary WebSocket messages (subprotocol `derp`, no compression);
//! the region then starts with WebSocket until that fails.
use crate::{
    Error,
    dial::{Connector, Endpoint},
    key::{NodePublic, PrivateKey},
    tailcfg::{DerpNode, DerpRegion, RegionId},
};
use rivulet_tls::crypto::{NACL_BOX_NONCE_LEN, NaclBox, random};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    net::IpAddr,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::mpsc,
    task::JoinHandle,
    time::timeout,
};

const MAGIC: &[u8; 8] = b"DERP\xf0\x9f\x94\x91";
const PROTOCOL_VERSION: u32 = 2;
const FRAME_HEADER_LEN: usize = 5;
/// Largest packet DERP forwards.
pub const MAX_PACKET: usize = 64 << 10;
const MAX_FRAME: usize = 1 << 20;
/// The server sends a keep-alive at least this often.
const SERVER_KEEP_ALIVE: Duration = Duration::from_secs(60);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

const SERVER_KEY: u8 = 0x01;
const CLIENT_INFO: u8 = 0x02;
const SERVER_INFO: u8 = 0x03;
const SEND_PACKET: u8 = 0x04;
const RECV_PACKET: u8 = 0x05;
const KEEP_ALIVE: u8 = 0x06;
const NOTE_PREFERRED: u8 = 0x07;
const PEER_GONE: u8 = 0x08;
const PEER_PRESENT: u8 = 0x09;
const PING: u8 = 0x12;
const PONG: u8 = 0x13;
const HEALTH: u8 = 0x14;
const RESTARTING: u8 = 0x15;

/// A packet a DERP server delivered.
#[derive(Debug)]
pub(crate) struct Received {
    pub(crate) region: RegionId,
    pub(crate) source: NodePublic,
    pub(crate) packet: Vec<u8>,
}

/// Where a connection hands what it learns: the packets the server
/// delivers, and a wake-up once it ends (so whoever keeps it need not look
/// on a timer).
#[derive(Clone, Debug)]
pub(crate) struct Feed {
    pub(crate) packets: mpsc::Sender<Received>,
    pub(crate) ended: Arc<tokio::sync::Notify>,
}

fn frame(kind: u8, parts: &[&[u8]]) -> Vec<u8> {
    let len: usize = parts.iter().map(|p| p.len()).sum();
    let mut out = Vec::with_capacity(FRAME_HEADER_LEN + len);
    out.push(kind);
    out.extend_from_slice(&u32::try_from(len).expect("frame fits").to_be_bytes());
    for part in parts {
        out.extend_from_slice(part);
    }
    out
}

/// Reads one frame, refusing bodies over [`MAX_FRAME`].
async fn read_frame<R: AsyncRead + Unpin>(io: &mut R) -> Result<(u8, Vec<u8>), Error> {
    let mut header = [0; FRAME_HEADER_LEN];
    io.read_exact(&mut header).await?;
    let len = u32::from_be_bytes(header[1..].try_into().expect("4 bytes")) as usize;
    if len > MAX_FRAME {
        return Err(Error::Derp(format!("frame of {len} bytes")));
    }
    let mut body = vec![0; len];
    io.read_exact(&mut body).await?;
    Ok((header[0], body))
}

/// Bytes already read past the HTTP response, then the stream.
struct Prefixed<S> {
    prefix: Vec<u8>,
    io: S,
}

impl<S: AsyncRead + Unpin> AsyncRead for Prefixed<S> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        if !self.prefix.is_empty() {
            let n = self.prefix.len().min(buf.remaining());
            buf.put_slice(&self.prefix[..n]);
            self.prefix.drain(..n);
            return std::task::Poll::Ready(Ok(()));
        }
        std::pin::Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

/// The client half of the DERP handshake on an upgraded connection.
/// Returns the server's key.
async fn handshake<R, W>(
    reader: &mut R,
    writer: &mut W,
    node: &PrivateKey,
    preferred: bool,
) -> Result<NodePublic, Error>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let (kind, body) = read_frame(reader).await?;
    if kind != SERVER_KEY || body.len() < 40 || &body[..8] != MAGIC {
        return Err(Error::Derp("expected the server key".into()));
    }
    let server = NodePublic(body[8..40].try_into().expect("32 bytes"));
    let boxed = NaclBox::new(node.as_bytes(), &server.0)
        .map_err(|_| Error::Derp("server key has small order".into()))?;
    let mut nonce = [0; NACL_BOX_NONCE_LEN];
    random(&mut nonce);
    // Go's ClientInfo: MeshKey and IsProber are omitted when unset.
    let info = format!(r#"{{"version":{PROTOCOL_VERSION},"CanAckPings":false}}"#);
    let sealed = boxed.seal(&nonce, info.as_bytes());
    let public = node.public();
    writer
        .write_all(&frame(CLIENT_INFO, &[&public, &nonce, &sealed]))
        .await?;
    writer.flush().await?;
    let (kind, body) = read_frame(reader).await?;
    if kind != SERVER_INFO || body.len() < NACL_BOX_NONCE_LEN {
        return Err(Error::Derp(format!(
            "expected the server info, got frame type {kind}"
        )));
    }
    let (nonce, sealed) = body.split_at(NACL_BOX_NONCE_LEN);
    let info = boxed
        .open(nonce.try_into().expect("24 bytes"), sealed)
        .map_err(|_| Error::Derp("server info failed to authenticate".into()))?;
    let info: serde_json::Value = serde_json::from_slice(&info)?;
    let version = info.get("version").and_then(serde_json::Value::as_u64);
    if version != Some(u64::from(PROTOCOL_VERSION)) {
        return Err(Error::Derp(format!("server speaks version {version:?}")));
    }
    if preferred {
        writer.write_all(&frame(NOTE_PREFERRED, &[&[1]])).await?;
        writer.flush().await?;
    }
    Ok(server)
}

/// An open connection to one DERP region.
#[derive(Debug)]
pub(crate) struct DerpConnection {
    pub(crate) region: RegionId,
    /// Whether it speaks DERP inside WebSocket.
    pub(crate) websocket: bool,
    /// Whether the server was told that this is the home region.
    preferred: bool,
    outgoing: mpsc::Sender<Vec<u8>>,
    challenge: tokio::sync::watch::Receiver<u64>,
    pong: tokio::sync::watch::Receiver<u64>,
    pub(crate) checked_wake: u64,
    tasks: [JoinHandle<()>; 2],
    /// Milliseconds since `opened` of the last packet sent, for idle closing.
    last_send: AtomicU64,
    /// On the runtime's clock ([`crate::node::clock`]), as idle times are.
    pub(crate) opened: Instant,
}

impl Drop for DerpConnection {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

impl DerpConnection {
    /// Connects to the first reachable server of `region`, over WebSocket
    /// first when `websocket` (it worked last time). Packets the server
    /// delivers go to `incoming`, which also hears when the connection ends.
    pub(crate) async fn connect(
        connector: &Connector,
        region: &DerpRegion,
        node: &PrivateKey,
        preferred: bool,
        websocket: bool,
        incoming: Feed,
    ) -> Result<Self, Error> {
        let mut last_error =
            Error::Derp(format!("region {} has no usable server", region.region_id));
        let mut retried = false;
        for server in region.nodes.iter().filter(|n| usable(n)) {
            match timeout(
                HANDSHAKE_TIMEOUT,
                Self::connect_server(
                    connector,
                    region.region_id,
                    server,
                    node,
                    preferred,
                    websocket,
                    incoming.clone(),
                ),
            )
            .await
            {
                Ok(Ok(connection)) => return Ok(connection),
                Ok(Err(error)) => {
                    if let Error::Connect(e) = &error
                        && e.policy_denied()
                    {
                        return Err(error);
                    }
                    tracing::debug!(server = %server.name, %error, "DERP server unreachable");
                    last_error = error;
                }
                Err(_) => {
                    last_error = Error::Derp(format!("server {} timed out", server.name));
                }
            }
            if !retried && let Some(direct) = connector.retry_after(&last_error) {
                retried = true;
                match timeout(
                    HANDSHAKE_TIMEOUT,
                    Self::connect_server(
                        &direct,
                        region.region_id,
                        server,
                        node,
                        preferred,
                        websocket,
                        incoming.clone(),
                    ),
                )
                .await
                {
                    Ok(Ok(connection)) => return Ok(connection),
                    Ok(Err(e)) => last_error = e,
                    Err(_) => last_error = Error::Derp(format!("server {} timed out", server.name)),
                }
            }
        }
        Err(last_error)
    }

    /// Go's `derphttp.Client.connect`: WebSocket first when it worked
    /// last time, else the DERP upgrade, then WebSocket when a server
    /// refused that upgrade.
    #[allow(clippy::too_many_arguments)]
    async fn connect_server(
        connector: &Connector,
        region: RegionId,
        server: &DerpNode,
        node: &PrivateKey,
        preferred: bool,
        websocket: bool,
        incoming: Feed,
    ) -> Result<Self, Error> {
        if websocket {
            match open(connector, server, true).await {
                Ok(io) => {
                    return Self::start(io, true, region, server, node, preferred, incoming).await;
                }
                Err(error) => {
                    tracing::debug!(region, error = %error.error(), "DERP over WebSocket failed; trying the DERP upgrade");
                }
            }
        }
        let io = match open(connector, server, false).await {
            Ok(io) => io,
            Err(Upgrade::Refused(error)) => {
                tracing::info!(region, server = %server.name, %error, "DERP upgrade refused; trying WebSocket");
                let io = open(connector, server, true)
                    .await
                    .map_err(Upgrade::error)?;
                return Self::start(io, true, region, server, node, preferred, incoming).await;
            }
            Err(Upgrade::Failed(error)) => return Err(error),
        };
        Self::start(io, false, region, server, node, preferred, incoming).await
    }

    /// Runs DERP over an upgraded connection.
    async fn start(
        io: Upgraded,
        websocket: bool,
        region: RegionId,
        server: &DerpNode,
        node: &PrivateKey,
        preferred: bool,
        incoming: Feed,
    ) -> Result<Self, Error> {
        let Feed {
            packets: incoming,
            ended,
        } = incoming;
        let (read, mut write) = tokio::io::split(io.stream);
        let mut read = Prefixed {
            prefix: io.rest,
            io: read,
        };
        let server_key = handshake(&mut read, &mut write, node, preferred).await?;
        tracing::debug!(region, server = %server.name, key = %server_key.short(), websocket, "DERP connected");

        let (outgoing, mut queue) = mpsc::channel::<Vec<u8>>(256);
        let (sent, challenge) = tokio::sync::watch::channel(0);
        let (ack, pong) = tokio::sync::watch::channel(0);
        let writer_ended = ended.clone();
        let writer = tokio::spawn(async move {
            let _ended = Ended(writer_ended);
            while let Some(frame) = queue.recv().await {
                if write.write_all(&frame).await.is_err() {
                    break;
                }
                // Flush when nothing else is queued, to batch bursts.
                if (queue.is_empty() || frame[0] == PING) && write.flush().await.is_err() {
                    break;
                }
                if frame[0] == PING {
                    sent.send_replace(u64::from_be_bytes(
                        frame[FRAME_HEADER_LEN..].try_into().expect("ping token"),
                    ));
                }
            }
        });
        let replies = outgoing.clone();
        let reader = tokio::spawn(async move {
            let _ended = Ended(ended);
            loop {
                let next = timeout(
                    2 * SERVER_KEEP_ALIVE + Duration::from_secs(10),
                    read_frame(&mut read),
                )
                .await;
                let (kind, body) = match next {
                    Ok(Ok(frame)) => frame,
                    Ok(Err(error)) => {
                        tracing::debug!(region, %error, "DERP connection ended");
                        break;
                    }
                    Err(_) => {
                        tracing::debug!(region, "DERP server went silent");
                        break;
                    }
                };
                match kind {
                    RECV_PACKET if body.len() >= 32 => {
                        let source = NodePublic(body[..32].try_into().expect("32 bytes"));
                        let packet = body[32..].to_vec();
                        if incoming
                            .send(Received {
                                region,
                                source,
                                packet,
                            })
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    PING if body.len() == 8 => {
                        if replies.send(frame(PONG, &[&body])).await.is_err() {
                            break;
                        }
                    }
                    PONG if body.len() == 8 => {
                        ack.send_replace(u64::from_be_bytes(body.try_into().expect("eight bytes")));
                    }
                    KEEP_ALIVE | PEER_PRESENT => {}
                    PEER_GONE if body.len() >= 32 => {
                        tracing::trace!(region, peer = %NodePublic(body[..32].try_into().expect("32 bytes")).short(), "peer gone from DERP");
                    }
                    HEALTH => {
                        if !body.is_empty() {
                            tracing::info!(region, message = %String::from_utf8_lossy(&body), "DERP server health");
                        }
                    }
                    RESTARTING => {
                        tracing::info!(region, "DERP server restarting");
                        break;
                    }
                    other => tracing::trace!(region, kind = other, "ignored DERP frame"),
                }
            }
        });
        Ok(Self {
            region,
            websocket,
            preferred,
            outgoing,
            challenge,
            pong,
            checked_wake: 0,
            tasks: [reader, writer],
            last_send: AtomicU64::new(0),
            opened: crate::node::clock(),
        })
    }

    /// A full queue or a stalled local writer gives no evidence against the relay.
    /// Only count time after the challenge has actually been flushed.
    pub(crate) fn probe(&self) -> impl Future<Output = Option<bool>> + Send + 'static {
        let queue = self.outgoing.clone();
        let mut sent = self.challenge.clone();
        let mut pong = self.pong.clone();
        async move {
            let first = rivulet_tls::crypto::random_u64().max(1);
            let second = first.wrapping_add(1).max(1);
            let wait = Duration::from_secs(2);
            for token in [first, second] {
                timeout(wait, async {
                    queue
                        .send(frame(PING, &[&token.to_be_bytes()]))
                        .await
                        .ok()?;
                    sent.wait_for(|n| *n == token).await.ok()?;
                    Some(())
                })
                .await
                .ok()??;
                match timeout(wait, pong.wait_for(|n| *n == first || *n == token)).await {
                    Ok(Ok(_)) => return Some(true),
                    Ok(Err(_)) => return None,
                    Err(_) => {}
                }
            }
            Some(false)
        }
    }

    /// Whether the connection has ended.
    pub(crate) fn is_closed(&self) -> bool {
        self.tasks.iter().any(JoinHandle::is_finished) || self.outgoing.is_closed()
    }

    /// Queues `packet` for the node with key `destination`. Drops it when
    /// the queue is full, as a congested link would.
    /// The frame that carries `packet` to `destination`.
    pub(crate) fn frame_for(destination: &NodePublic, packet: &[u8]) -> Vec<u8> {
        frame(SEND_PACKET, &[&destination.0, packet])
    }

    /// The queue to the server, for waiting until it has room.
    pub(crate) fn queue(&self) -> mpsc::Sender<Vec<u8>> {
        self.outgoing.clone()
    }

    /// Queues a frame of [`DerpConnection::frame_for`]; gives it back when
    /// the queue is full.
    pub(crate) fn try_queue(&self, frame: Vec<u8>) -> Result<(), Option<Vec<u8>>> {
        self.note_send();
        match self.outgoing.try_send(frame) {
            Ok(()) => Ok(()),
            Err(mpsc::error::TrySendError::Full(frame)) => Err(Some(frame)),
            Err(mpsc::error::TrySendError::Closed(_)) => Err(None),
        }
    }

    pub(crate) fn send(&self, destination: &NodePublic, packet: &[u8]) -> Result<(), Error> {
        if packet.len() > MAX_PACKET {
            return Err(Error::Derp(format!("packet of {} bytes", packet.len())));
        }
        self.note_send();
        match self
            .outgoing
            .try_send(frame(SEND_PACKET, &[&destination.0, packet]))
        {
            Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => Ok(()),
            Err(mpsc::error::TrySendError::Closed(_)) => Err(Error::Derp(format!(
                "region {} connection closed",
                self.region
            ))),
        }
    }

    /// Tells the server whether this is the home region. One that no longer
    /// is stays up for as long as after a packet.
    pub(crate) fn set_preferred(&mut self, preferred: bool) {
        if self.preferred != preferred {
            let note = frame(NOTE_PREFERRED, &[&[u8::from(preferred)]]);
            let _ = self.try_queue(note);
            self.preferred = preferred;
        }
    }

    fn note_send(&self) {
        let since = crate::node::clock().saturating_duration_since(self.opened);
        self.last_send
            .store(since.as_millis() as u64, Ordering::Relaxed);
    }

    /// When the last packet was sent (or the connection opened).
    pub(crate) fn last_send(&self) -> Instant {
        self.opened + Duration::from_millis(self.last_send.load(Ordering::Relaxed))
    }

    /// Time since the last packet sent (or since connecting).
    pub(crate) fn idle(&self) -> Duration {
        crate::node::clock().saturating_duration_since(self.last_send())
    }
}

/// Wakes the connection's keeper when the task holding it ends, however it
/// ends.
struct Ended(Arc<tokio::sync::Notify>);

impl Drop for Ended {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}

/// Servers this node can use: not STUN-only, and not test servers that
/// want certificate checks skipped.
fn usable(server: &DerpNode) -> bool {
    !server.stun_only && !server.insecure_for_tests && !server.host_name.is_empty()
}

/// How to reach a server: its host and port, the address to dial instead of
/// resolving the host, and the name its certificate must carry.
/// A connection upgraded to DERP, with the bytes read past the upgrade.
struct Upgraded {
    stream: Box<dyn Io>,
    rest: Vec<u8>,
}

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

/// Why an upgrade did not happen.
enum Upgrade {
    /// The server (or a proxy before it) answered the upgrade with another
    /// status, after the TLS handshake: WebSocket may get through.
    Refused(Error),
    /// Anything else.
    Failed(Error),
}

impl Upgrade {
    fn error(self) -> Error {
        match self {
            Self::Refused(e) | Self::Failed(e) => e,
        }
    }
}

impl From<Error> for Upgrade {
    fn from(e: Error) -> Self {
        Self::Failed(e)
    }
}

impl From<std::io::Error> for Upgrade {
    fn from(e: std::io::Error) -> Self {
        Self::Failed(e.into())
    }
}

/// Connects to `server` and upgrades to DERP, plainly or over WebSocket.
async fn open(
    connector: &Connector,
    server: &DerpNode,
    websocket: bool,
) -> Result<Upgraded, Upgrade> {
    let (endpoint, address, verify) = server_endpoint(server);
    let mut io = connector.connect(&endpoint, address, verify).await?;
    if websocket {
        return websocket_upgrade(io, &endpoint).await;
    }
    let request = format!(
        "GET /derp HTTP/1.1\r\nHost: {}\r\nUpgrade: DERP\r\nConnection: Upgrade\r\n\r\n",
        endpoint.authority()
    );
    io.write_all(request.as_bytes()).await?;
    io.flush().await?;
    let head = crate::control::read_http_head(&mut io).await?;
    if head.status != 101 {
        return Err(Upgrade::Refused(Error::Derp(format!(
            "upgrade answered HTTP {}",
            head.status
        ))));
    }
    Ok(Upgraded {
        stream: Box::new(io),
        rest: head.rest,
    })
}

/// The WebSocket handshake for DERP over `io`; DERP's bytes then travel in
/// binary messages, which a pump turns back into a byte stream.
async fn websocket_upgrade<S>(io: S, endpoint: &Endpoint) -> Result<Upgraded, Upgrade>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest, http::HeaderValue};
    let scheme = if endpoint.tls { "wss" } else { "ws" };
    let mut request = format!("{scheme}://{}/derp", endpoint.authority())
        .into_client_request()
        .map_err(|e| Upgrade::Failed(Error::Derp(format!("WebSocket request: {e}"))))?;
    request
        .headers_mut()
        .insert("Sec-WebSocket-Protocol", HeaderValue::from_static("derp"));
    let (ws, response) = tokio_tungstenite::client_async(request, io)
        .await
        .map_err(|e| Upgrade::Failed(Error::Derp(format!("WebSocket upgrade: {e}"))))?;
    let protocol = response
        .headers()
        .get("Sec-WebSocket-Protocol")
        .and_then(|v| v.to_str().ok());
    if protocol != Some("derp") {
        return Err(Upgrade::Failed(Error::Derp(
            "the server does not speak DERP over WebSocket".into(),
        )));
    }
    let (ours, theirs) = tokio::io::duplex(MAX_FRAME);
    let (mut from_derp, mut to_derp) = tokio::io::split(theirs);
    let (mut sink, mut stream) = ws.split();
    // Messages in, bytes out; and the other way. Either side ending ends
    // the other.
    tokio::spawn(async move {
        while let Some(Ok(message)) = stream.next().await {
            match message {
                Message::Binary(data) => {
                    if to_derp.write_all(&data).await.is_err() {
                        break;
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
        let _ = to_derp.shutdown().await;
    });
    tokio::spawn(async move {
        let mut buf = vec![0; 64 << 10];
        loop {
            match from_derp.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if sink.send(Message::binary(buf[..n].to_vec())).await.is_err() {
                        break;
                    }
                }
            }
        }
        let _ = sink.close().await;
    });
    Ok(Upgraded {
        stream: Box::new(ours),
        rest: Vec::new(),
    })
}

fn server_endpoint(server: &DerpNode) -> (Endpoint, Option<IpAddr>, Option<&str>) {
    let endpoint = Endpoint {
        host: server.host_name.clone(),
        port: if server.derp_port == 0 {
            443
        } else {
            server.derp_port
        },
        tls: true,
    };
    let address = [&server.ipv4, &server.ipv6]
        .into_iter()
        .find_map(|ip| ip.parse::<IpAddr>().ok());
    let verify = (!server.cert_name.is_empty()).then_some(server.cert_name.as_str());
    (endpoint, address, verify)
}

/// Measures how long a TCP and TLS connection to the region takes, as Go's
/// HTTPS latency check does when UDP is unavailable.
pub(crate) async fn measure(connector: &Connector, region: &DerpRegion) -> Option<Duration> {
    let server = region.nodes.iter().find(|n| usable(n))?;
    let (endpoint, address, verify) = server_endpoint(server);
    let start = Instant::now();
    let connected = timeout(
        Duration::from_secs(5),
        connector.connect(&endpoint, address, verify),
    )
    .await;
    matches!(connected, Ok(Ok(_))).then(|| start.elapsed())
}

/// How long a measured round trip counts, as Go's netcheck keeps its reports:
/// one slow or lost answer moves nothing.
const ROUND_TRIP_AGE: Duration = Duration::from_secs(5 * 60);

/// The regions' round trips as measured over the last few minutes.
#[derive(Debug, Default)]
pub(crate) struct RoundTrips(VecDeque<(Instant, BTreeMap<RegionId, Duration>)>);

impl RoundTrips {
    /// Adds a measurement and returns the best recent round trip of each
    /// region that answered it, and of `up`, which works anyway.
    pub(crate) fn add(
        &mut self,
        measured: BTreeMap<RegionId, Duration>,
        up: Option<RegionId>,
        now: Instant,
    ) -> BTreeMap<RegionId, Duration> {
        self.0
            .retain(|(at, _)| now.saturating_duration_since(*at) < ROUND_TRIP_AGE);
        let regions: BTreeSet<RegionId> = measured.keys().copied().chain(up).collect();
        self.0.push_back((now, measured));
        let best = |id: &RegionId| self.0.iter().filter_map(|(_, m)| m.get(id)).min().copied();
        regions
            .iter()
            .filter_map(|id| Some((*id, best(id)?)))
            .collect()
    }
}

/// Differences below this are no reason to move home (Go's
/// `preferredDERPAbsoluteDiff`).
const HOME_MARGIN: f64 = 0.01;

/// Picks the home region from latency measurements: the lowest latency after
/// the map's score multipliers, preferring regions not marked `avoid`.
/// `current` stays home unless another region is clearly faster.
pub(crate) fn choose_home(
    regions: &[(&DerpRegion, Option<Duration>)],
    scores: &BTreeMap<RegionId, f64>,
    current: Option<RegionId>,
) -> Option<RegionId> {
    let score = |region: &DerpRegion, latency: Duration| {
        let factor = scores
            .get(&region.region_id)
            .copied()
            .filter(|f| *f > 0.0)
            .unwrap_or(1.0);
        latency.as_secs_f64() * factor
    };
    let candidates: Vec<(RegionId, bool, f64)> = regions
        .iter()
        .filter(|(region, _)| !region.no_measure_no_home)
        .filter_map(|(region, latency)| {
            latency.map(|l| (region.region_id, region.avoid, score(region, l)))
        })
        .collect();
    let fastest = |allowed: &dyn Fn(&(RegionId, bool, f64)) -> bool| {
        candidates
            .iter()
            .filter(|c| allowed(c))
            .min_by(|a, b| a.2.total_cmp(&b.2))
    };
    let best = fastest(&|c| !c.1 || Some(c.0) == current).or_else(|| fastest(&|_| true))?;
    if let Some(current) = current
        && let Some(kept) = candidates.iter().find(|c| c.0 == current)
        && (kept.2 <= best.2 * 1.5 || kept.2 - best.2 < HOME_MARGIN)
    {
        return Some(current);
    }
    Some(best.0)
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// A connection to a server that keeps it open and passes on what it is
    /// told about being the home region.
    pub(crate) async fn connection(
        region: RegionId,
        preferred: bool,
    ) -> (DerpConnection, mpsc::Receiver<bool>) {
        let (client, server) = tokio::io::duplex(1 << 16);
        let (notes, told) = mpsc::channel(8);
        tokio::spawn(async move {
            let (mut read, mut write) = tokio::io::split(server);
            let key = PrivateKey::generate();
            write
                .write_all(&frame(SERVER_KEY, &[MAGIC, &key.public()]))
                .await
                .unwrap();
            let (_, body) = read_frame(&mut read).await.unwrap();
            let boxed = NaclBox::new(key.as_bytes(), body[..32].try_into().unwrap()).unwrap();
            let nonce = [9; 24];
            let sealed = boxed.seal(&nonce, br#"{"version":2}"#);
            write
                .write_all(&frame(SERVER_INFO, &[&nonce, &sealed]))
                .await
                .unwrap();
            while let Ok((kind, body)) = read_frame(&mut read).await {
                if kind == NOTE_PREFERRED {
                    let _ = notes.send(body == [1]).await;
                }
            }
        });
        let io = Upgraded {
            stream: Box::new(client),
            rest: Vec::new(),
        };
        let feed = Feed {
            packets: mpsc::channel(1).0,
            ended: Arc::default(),
        };
        let node = PrivateKey::generate();
        let server = DerpNode::default();
        let connection =
            DerpConnection::start(io, false, region, &server, &node, preferred, feed).await;
        (connection.unwrap(), told)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    // The handshake callback's error type is tungstenite's.
    #[allow(clippy::result_large_err)]
    async fn derp_inside_websocket() {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::{
            Message,
            handshake::server::{Request, Response},
            http::HeaderValue,
        };
        let endpoint = Endpoint {
            host: "derp.example".into(),
            port: 443,
            tls: true,
        };
        for speaks_derp in [true, false] {
            let (client_io, server_io) = tokio::io::duplex(1 << 16);
            let server = tokio::spawn(async move {
                let mut ws = tokio_tungstenite::accept_hdr_async(
                    server_io,
                    |request: &Request, mut response: Response| {
                        assert_eq!(request.uri().path(), "/derp");
                        assert_eq!(request.headers()["Host"], "derp.example");
                        assert_eq!(request.headers()["Sec-WebSocket-Protocol"], "derp");
                        if speaks_derp {
                            response
                                .headers_mut()
                                .insert("Sec-WebSocket-Protocol", HeaderValue::from_static("derp"));
                        }
                        Ok(response)
                    },
                )
                .await
                .unwrap();
                if !speaks_derp {
                    return;
                }
                ws.send(Message::binary(b"from the server".to_vec()))
                    .await
                    .unwrap();
                let Some(Ok(Message::Binary(got))) = ws.next().await else {
                    panic!("a binary message");
                };
                assert_eq!(&got[..], b"from the client");
            });
            let upgraded = websocket_upgrade(client_io, &endpoint).await;
            if !speaks_derp {
                assert!(upgraded.is_err(), "a server without the derp subprotocol");
                server.await.unwrap();
                continue;
            }
            let mut io = upgraded.unwrap_or_else(|e| panic!("{}", e.error())).stream;
            let mut buf = [0; 15];
            io.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"from the server");
            io.write_all(b"from the client").await.unwrap();
            io.flush().await.unwrap();
            server.await.unwrap();
        }
    }
    use tokio::io::duplex;

    fn region(id: RegionId, avoid: bool) -> DerpRegion {
        DerpRegion {
            region_id: id,
            avoid,
            nodes: vec![DerpNode {
                name: format!("{id}a"),
                host_name: format!("derp{id}.example"),
                ..DerpNode::default()
            }],
            ..DerpRegion::default()
        }
    }

    #[test]
    fn home_region_choice() {
        let (a, b, c) = (region(1, false), region(2, false), region(3, true));
        let ms = |n| Some(Duration::from_millis(n));
        let measured = [(&a, ms(50)), (&b, ms(20)), (&c, ms(5))];
        let none = Default::default();
        assert_eq!(choose_home(&measured, &none, None), Some(2), "avoid loses");
        assert_eq!(
            choose_home(&measured, &none, Some(1)),
            Some(2),
            "2.5x slower moves"
        );
        let close = [(&a, ms(25)), (&b, ms(20))];
        assert_eq!(
            choose_home(&close, &none, Some(1)),
            Some(1),
            "sticky when close"
        );
        let scores = [(2, 3.0)].into_iter().collect();
        assert_eq!(choose_home(&measured, &scores, None), Some(1));
        assert_eq!(
            choose_home(&[(&c, ms(5))], &none, None),
            Some(3),
            "avoid if alone"
        );
        assert_eq!(choose_home(&[(&a, None)], &none, None), None);
        assert_eq!(
            choose_home(&[(&a, ms(12)), (&b, ms(4))], &none, Some(1)),
            Some(1),
            "3x slower, but near either way"
        );
    }

    /// A slow or a lost answer does not move home; a region that stays
    /// slower or is gone does.
    #[test]
    fn home_region_from_recent_round_trips() {
        let regions = [region(1, false), region(2, false)];
        let start = Instant::now();
        let mut recent = RoundTrips::default();
        let mut home = None;
        let mut at = 0;
        let mut step = |one: Option<u64>, two: Option<u64>, up: bool| {
            at += 25;
            let measured = [(1, one), (2, two)]
                .into_iter()
                .filter_map(|(id, ms)| Some((id, Duration::from_millis(ms?))))
                .collect();
            let now = start + Duration::from_secs(at);
            let best = recent.add(measured, home.filter(|_| up), now);
            let pairs: Vec<_> = regions
                .iter()
                .map(|r| (r, best.get(&r.region_id).copied()))
                .collect();
            home = choose_home(&pairs, &Default::default(), home);
            home
        };
        assert_eq!(step(Some(60), Some(170), true), Some(1));
        for _ in 0..3 {
            assert_eq!(step(Some(400), Some(170), true), Some(1), "slow for once");
            assert_eq!(step(None, Some(170), true), Some(1), "lost");
            assert_eq!(step(Some(70), Some(170), true), Some(1));
        }
        assert_eq!(step(None, Some(170), false), Some(2), "gone");
        assert_eq!(step(Some(60), Some(170), true), Some(1));
        let moved = (0..20).position(|_| step(Some(400), Some(170), true) == Some(2));
        assert_eq!(moved, Some(11), "slow for five minutes");
    }

    #[test]
    fn server_endpoints() {
        let mut server = DerpNode {
            host_name: "derp.example".into(),
            ipv4: "none".into(),
            ipv6: "2001:db8::1".into(),
            ..DerpNode::default()
        };
        let (endpoint, address, verify) = server_endpoint(&server);
        assert_eq!(
            (endpoint.port, address, verify),
            (443, Some("2001:db8::1".parse().unwrap()), None)
        );
        server.cert_name = "cert.example".into();
        server.derp_port = 8443;
        server.ipv6.clear();
        let (endpoint, address, verify) = server_endpoint(&server);
        assert_eq!(
            (endpoint.port, address, verify),
            (8443, None, Some("cert.example"))
        );
        assert!(usable(&server));
        server.insecure_for_tests = true;
        assert!(!usable(&server));
    }

    #[tokio::test]
    async fn handshake_against_a_fake_server() {
        let node = PrivateKey::generate();
        let server = PrivateKey::generate();
        let (client_io, server_io) = duplex(4096);
        let (mut client_read, mut client_write) = tokio::io::split(client_io);
        let (mut server_read, mut server_write) = tokio::io::split(server_io);
        let server_key = server.clone();
        let node_public = node.public();
        let fake = tokio::spawn(async move {
            server_write
                .write_all(&frame(SERVER_KEY, &[MAGIC, &server_key.public()]))
                .await
                .unwrap();
            let (kind, body) = read_frame(&mut server_read).await.unwrap();
            assert_eq!(kind, CLIENT_INFO);
            assert_eq!(&body[..32], &node_public);
            let boxed = NaclBox::new(server_key.as_bytes(), &node_public).unwrap();
            let info = boxed
                .open(body[32..56].try_into().unwrap(), &body[56..])
                .unwrap();
            assert_eq!(info, br#"{"version":2,"CanAckPings":false}"#);
            let nonce = [9; 24];
            let sealed = boxed.seal(&nonce, br#"{"version":2}"#);
            server_write
                .write_all(&frame(SERVER_INFO, &[&nonce, &sealed]))
                .await
                .unwrap();
            assert_eq!(
                read_frame(&mut server_read).await.unwrap(),
                (NOTE_PREFERRED, vec![1])
            );
        });
        let key = handshake(&mut client_read, &mut client_write, &node, true)
            .await
            .unwrap();
        assert_eq!(key, NodePublic(server.public()));
        fake.await.unwrap();
    }
}
