//! Test support: in-memory connections, a test CA, and a scripted HTTP/2
//! server that speaks through the crate's own frame and HPACK code.
use crate::{
    NaiveFactory,
    h2::{
        frame::{self, Head},
        hpack::{Decoder, Encoder},
    },
};
use boring::{
    asn1::Asn1Time,
    bn::BigNum,
    ec::{EcGroup, EcKey},
    hash::MessageDigest,
    nid::Nid,
    pkey::{PKey, Private},
    x509::{
        X509, X509Name,
        extension::{BasicConstraints, KeyUsage, SubjectAlternativeName},
    },
};
use rivulet_core::session::{FlowSessionKey, SessionObservation, SessionObserver};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::{Buf, BufPool},
    cancel::CancellationToken,
    component::{
        BoxFuture, BuildContext, Capabilities, Dialer, OutboundFactory, ResolveStrategy, Resolver,
        SettingsFactory, UdpSupport,
    },
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, Milestone, Network, TimingObserver},
    generation::Generation,
    stream::{Duplex, RecvStream, SendStream},
    tag::Tag,
};
use rivulet_tls::{ServerConfig, TlsStream};
use std::{
    future::poll_fn,
    io,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf},
    sync::mpsc,
};

struct MemRecv {
    read: tokio::io::ReadHalf<DuplexStream>,
    pool: BufPool,
}

impl RecvStream for MemRecv {
    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        let this = &mut *self;
        let mut buf = this.pool.allocate(0, 16 << 10, 0);
        let mut dst = ReadBuf::new(buf.spare_mut());
        ready!(Pin::new(&mut this.read).poll_read(cx, &mut dst))?;
        let n = dst.filled().len();
        buf.commit(n);
        Poll::Ready(Ok((n > 0).then_some(buf)))
    }
}

struct MemSend {
    write: tokio::io::WriteHalf<DuplexStream>,
    pending: Option<Buf>,
}

impl SendStream for MemSend {
    fn headroom(&self) -> usize {
        0
    }
    fn tailroom(&self) -> usize {
        0
    }
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = &mut *self;
        if let Some(buf) = &mut this.pending {
            while !buf.as_slice().is_empty() {
                let n = ready!(Pin::new(&mut this.write).poll_write(cx, buf.as_slice()))?;
                buf.advance(n);
            }
            this.pending = None;
        }
        Poll::Ready(Ok(()))
    }
    fn start_send(mut self: Pin<&mut Self>, buf: Buf) -> io::Result<()> {
        self.pending = Some(buf);
        Ok(())
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.as_mut().poll_ready(cx))?;
        Pin::new(&mut self.write).poll_flush(cx)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.as_mut().poll_ready(cx))?;
        Pin::new(&mut self.write).poll_shutdown(cx)
    }
}

/// Wraps one end of an in-memory pipe as stream halves.
pub(crate) fn duplex(stream: DuplexStream, pool: BufPool) -> Duplex {
    let (read, write) = tokio::io::split(stream);
    Duplex {
        recv: Box::pin(MemRecv { read, pool }),
        send: Box::pin(MemSend {
            write,
            pending: None,
        }),
    }
}

const DIALER_CAPABILITIES: Capabilities = Capabilities {
    tcp: true,
    udp: UdpSupport::None,
    multiplexed: false,
    requires_privilege: false,
};

/// Hands the server end of every dialed in-memory connection to the test.
pub(crate) struct MemDialer {
    accepted: mpsc::UnboundedSender<DuplexStream>,
    pool: BufPool,
}

impl Dialer for MemDialer {
    fn capabilities(&self) -> &Capabilities {
        &DIALER_CAPABILITIES
    }
    fn connect<'a>(
        &'a self,
        ctx: &'a FlowContext,
        _: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(async move {
            let (client, server) = tokio::io::duplex(1 << 20);
            self.accepted
                .send(server)
                .map_err(|_| FlowError::new(FlowErrorKind::Refused, "test server gone"))?;
            // As the system dialer hands over a TCP connection's path.
            ctx.path(Arc::new(MemPath), false);
            Ok(duplex(client, self.pool.clone()))
        })
    }
    fn open_datagrams<'a>(
        &'a self,
        _: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async { Err(FlowError::new(FlowErrorKind::Unsupported, "no UDP")) })
    }
}

/// The path of an in-memory connection: nothing to count.
#[derive(Debug)]
struct MemPath;

impl rivulet_core::path::PathSource for MemPath {
    fn read(&self) -> Option<rivulet_core::path::PathReading> {
        None
    }
}

struct NoResolver;
impl Resolver for NoResolver {
    fn resolve<'a>(
        &'a self,
        _: &'a DomainName,
        _: ResolveStrategy,
    ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
        Box::pin(async { Err(FlowError::new(FlowErrorKind::Dns, "no resolver in tests")) })
    }
}

fn key() -> PKey<Private> {
    let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
    PKey::from_ec_key(EcKey::generate(&group).unwrap()).unwrap()
}

fn cert(key: &PKey<Private>, issuer: Option<(&X509, &PKey<Private>)>) -> X509 {
    let mut name = X509Name::builder().unwrap();
    let cn = if issuer.is_none() {
        "Test CA"
    } else {
        "naive.test"
    };
    name.append_entry_by_text("CN", cn).unwrap();
    let name = name.build();
    let mut x = X509::builder().unwrap();
    x.set_version(2).unwrap();
    let serial = BigNum::from_u32(if issuer.is_some() { 2 } else { 1 })
        .unwrap()
        .to_asn1_integer()
        .unwrap();
    x.set_serial_number(&serial).unwrap();
    x.set_subject_name(&name).unwrap();
    x.set_issuer_name(issuer.map_or(&*name, |(ca, _)| ca.subject_name()))
        .unwrap();
    x.set_pubkey(key).unwrap();
    x.set_not_before(&Asn1Time::from_unix(1).unwrap()).unwrap();
    x.set_not_after(&Asn1Time::days_from_now(1).unwrap())
        .unwrap();
    if let Some((ca, _)) = issuer {
        let san = SubjectAlternativeName::new()
            .dns("naive.test")
            .build(&x.x509v3_context(Some(ca), None))
            .unwrap();
        x.append_extension(&san).unwrap();
    } else {
        x.append_extension(&BasicConstraints::new().critical().ca().build().unwrap())
            .unwrap();
        x.append_extension(&KeyUsage::new().critical().key_cert_sign().build().unwrap())
            .unwrap();
    }
    x.sign(issuer.map_or(key, |(_, k)| k), MessageDigest::sha256())
        .unwrap();
    x.build()
}

/// A test CA (PEM) and a server configuration for `naive.test` signed by it.
pub(crate) fn tls() -> (String, ServerConfig) {
    let ca_key = key();
    let ca = cert(&ca_key, None);
    let leaf_key = key();
    let leaf = cert(&leaf_key, Some((&ca, &ca_key)));
    let server = ServerConfig::builder(
        &leaf.to_pem().unwrap(),
        &leaf_key.private_key_to_pem_pkcs8().unwrap(),
    )
    .alpn(&[b"h2"])
    .build()
    .unwrap();
    (String::from_utf8(ca.to_pem().unwrap()).unwrap(), server)
}

/// An outbound wired to in-memory connections, and the test's side of them.
pub(crate) struct Harness {
    pub(crate) outbound: Arc<dyn Dialer>,
    factory: NaiveFactory,
    dialer: Arc<MemDialer>,
    accepted: mpsc::UnboundedReceiver<DuplexStream>,
    server: ServerConfig,
    ca: String,
    pub(crate) pool: BufPool,
    cancel: CancellationToken,
}

impl Harness {
    /// An outbound for `naive.test` with credentials `user:test`.
    pub(crate) fn new() -> Self {
        let (ca, server) = tls();
        let pool = BufPool::new(256 << 20);
        let (tx, accepted) = mpsc::unbounded_channel();
        let dialer = Arc::new(MemDialer {
            accepted: tx,
            pool: pool.clone(),
        });
        let mut h = Self {
            outbound: dialer.clone(),
            factory: NaiveFactory::new(),
            dialer,
            accepted,
            server,
            ca,
            pool,
            cancel: CancellationToken::new(),
        };
        h.outbound = h.build("test");
        h
    }

    /// Another outbound from the same factory (sharing its padding cache)
    /// and the same in-memory server, with the given password.
    pub(crate) fn build(&self, password: &str) -> Arc<dyn Dialer> {
        let settings = serde_json::json!({
            "server": "127.0.0.1", "server_port": 443,
            "username": "user", "password": password,
            "tls": {"server_name": "naive.test", "certificate": self.ca}
        });
        self.build_from(&settings, |ctx| ctx).unwrap()
    }

    /// An outbound with the given settings over the in-memory server,
    /// built with a context `tweak` returns.
    pub(crate) fn build_from(
        &self,
        settings: &serde_json::Value,
        tweak: impl FnOnce(BuildContext) -> BuildContext,
    ) -> Result<Arc<dyn Dialer>, String> {
        let settings = self.factory.validate(settings).unwrap();
        let ctx = BuildContext::new(
            self.dialer.clone(),
            Arc::new(NoResolver),
            self.pool.clone(),
            self.cancel.clone(),
        );
        self.factory
            .build(&settings, tweak(ctx))
            .map_err(|e| e.to_string())
    }

    /// The test CA in PEM.
    pub(crate) fn ca(&self) -> &str {
        &self.ca
    }

    /// Accepts the next connection: TLS, then the client preface.
    pub(crate) async fn accept(&mut self) -> Peer {
        let stream = self.accepted.recv().await.expect("dialer alive");
        let mut tls = self.server.accept(stream).await.expect("TLS handshake");
        assert_eq!(tls.alpn(), Some(b"h2".as_slice()));
        let mut preface = [0; 24];
        tls.read_exact(&mut preface).await.unwrap();
        assert_eq!(&preface, frame::PREFACE);
        Peer {
            io: tls,
            decoder: Decoder::new(65536),
            encoder: Encoder::default(),
        }
    }

    /// Accepts the next connection and completes TLS only, as for a
    /// connection that loses the connect race.
    pub(crate) async fn accept_tls(&mut self) -> TlsStream<DuplexStream> {
        let stream = self.accepted.recv().await.expect("dialer alive");
        self.server.accept(stream).await.expect("TLS handshake")
    }

    /// True if the outbound dialed a connection that was not accepted yet.
    pub(crate) fn has_pending(&mut self) -> bool {
        !self.accepted.is_empty()
    }
}

/// Opens a tunnel to a placeholder target.
pub(crate) async fn connect(outbound: &Arc<dyn Dialer>) -> Result<Duplex, FlowError> {
    connect_timed(outbound, None).await
}

/// Opens a tunnel to a placeholder target, reporting to `timing`.
pub(crate) async fn connect_timed(
    outbound: &Arc<dyn Dialer>,
    timing: Option<&Arc<Timings>>,
) -> Result<Duplex, FlowError> {
    let target = Target::Socket("203.0.113.7:80".parse().unwrap());
    let mut ctx = FlowContext::new(
        Network::Tcp,
        Tag::new("test").unwrap(),
        SocketAddr::from(([127, 0, 0, 1], 40000)),
        target.clone(),
        Generation::default(),
    );
    if let Some(timing) = timing {
        let observer: Arc<dyn TimingObserver> = timing.clone();
        ctx.timing = Some(Arc::downgrade(&observer));
        let owner: Arc<dyn SessionObserver> = timing.clone();
        ctx.session_observer = Some(Arc::downgrade(&owner));
    }
    outbound.connect(&ctx, &target).await
}

/// What a flow's outbound reported, in order.
#[derive(Debug, Default)]
pub(crate) struct Timings {
    timed: std::sync::Mutex<Vec<Timed>>,
    pub(crate) paths: std::sync::Mutex<Vec<bool>>,
    pub(crate) keys: std::sync::Mutex<Vec<FlowSessionKey>>,
    pub(crate) events: std::sync::Mutex<Vec<(FlowSessionKey, SessionObservation)>>,
}

impl SessionObserver for Timings {
    fn observed(&self, key: FlowSessionKey, event: SessionObservation) {
        self.events.lock().unwrap().push((key, event));
    }
}

/// One report to [`Timings`].
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Timed {
    Reached(Milestone),
    Reused(Option<std::time::Duration>),
    NodeRtt(std::time::Duration),
    /// A session carrying this many flows with this one.
    Session(u32),
}

impl Timings {
    pub(crate) fn taken(&self) -> Vec<Timed> {
        std::mem::take(&mut self.timed.lock().unwrap())
    }
}

impl TimingObserver for Timings {
    fn reached(&self, milestone: Milestone) {
        self.timed.lock().unwrap().push(Timed::Reached(milestone));
    }
    fn reused(&self, rtt: Option<std::time::Duration>) {
        self.timed.lock().unwrap().push(Timed::Reused(rtt));
    }
    fn node_rtt(&self, rtt: std::time::Duration) {
        self.timed.lock().unwrap().push(Timed::NodeRtt(rtt));
    }
    fn path(&self, _: Arc<dyn rivulet_core::path::PathSource>, shared: bool) {
        self.paths.lock().unwrap().push(shared);
    }
    fn session(&self, session: rivulet_core::flow::SessionFacts) {
        self.keys.lock().unwrap().push(FlowSessionKey {
            id: session.id,
            established_ms: session.established_ms,
        });
        self.timed
            .lock()
            .unwrap()
            .push(Timed::Session(session.flows));
    }
}

/// Writes one chunk through a tunnel and flushes it.
pub(crate) async fn write(d: &mut Duplex, pool: &BufPool, data: &[u8]) -> io::Result<()> {
    let mut buf = pool.allocate(d.send.headroom(), data.len(), d.send.tailroom());
    buf.append(data);
    poll_fn(|cx| d.send.as_mut().poll_ready(cx)).await?;
    d.send.as_mut().start_send(buf)?;
    poll_fn(|cx| d.send.as_mut().poll_flush(cx)).await
}

/// Reads one chunk from a tunnel.
pub(crate) async fn read(d: &mut Duplex) -> io::Result<Option<Vec<u8>>> {
    Ok(poll_fn(|cx| d.recv.as_mut().poll_recv(cx))
        .await?
        .map(|b| b.as_slice().to_vec()))
}

/// One received frame.
#[derive(Debug, Clone)]
pub(crate) struct Frame {
    pub(crate) head: Head,
    pub(crate) payload: Vec<u8>,
}

/// The server side of one HTTP/2 connection.
pub(crate) struct Peer {
    io: TlsStream<DuplexStream>,
    decoder: Decoder,
    encoder: Encoder,
}

impl Peer {
    /// The next frame, or `None` at end of stream.
    pub(crate) async fn frame(&mut self) -> Option<Frame> {
        let mut head = [0; frame::HEADER_LEN];
        // The client may drop the connection without close_notify.
        self.io.read_exact(&mut head).await.ok()?;
        let head = Head::parse(&head);
        let mut payload = vec![0; head.len];
        self.io.read_exact(&mut payload).await.unwrap();
        Some(Frame { head, payload })
    }

    /// The next frame that is not one of the connection-level bookkeeping
    /// frames (SETTINGS ACK, WINDOW_UPDATE).
    pub(crate) async fn next(&mut self) -> Option<Frame> {
        loop {
            let f = self.frame().await?;
            let ack = f.head.kind == frame::SETTINGS && f.head.flags & frame::FLAG_ACK != 0;
            if !ack && f.head.kind != frame::WINDOW_UPDATE {
                return Some(f);
            }
        }
    }

    /// Decodes the header block of a HEADERS frame (no CONTINUATION).
    pub(crate) fn fields(&mut self, f: &Frame) -> Vec<(String, String)> {
        assert_eq!(f.head.kind, frame::HEADERS);
        assert_ne!(f.head.flags & frame::FLAG_END_HEADERS, 0);
        let skip = if f.head.flags & frame::FLAG_PRIORITY != 0 {
            5
        } else {
            0
        };
        self.decoder
            .decode(&f.payload[skip..])
            .unwrap()
            .into_iter()
            .map(|(n, v)| (String::from_utf8(n).unwrap(), String::from_utf8(v).unwrap()))
            .collect()
    }

    /// Sends one frame.
    pub(crate) async fn send(&mut self, kind: u8, flags: u8, stream: u32, payload: &[u8]) {
        let mut wire = Vec::new();
        frame::push(&mut wire, kind, flags, stream, payload);
        self.io.write_all(&wire).await.unwrap();
        self.io.flush().await.unwrap();
    }

    /// Sends SETTINGS with the given parameters.
    pub(crate) async fn settings(&mut self, params: &[(u16, u32)]) {
        let mut p = Vec::new();
        for (id, v) in params {
            p.extend(id.to_be_bytes());
            p.extend(v.to_be_bytes());
        }
        self.send(frame::SETTINGS, 0, 0, &p).await;
    }

    /// Sends a response HEADERS frame.
    pub(crate) async fn respond(
        &mut self,
        stream: u32,
        status: &str,
        fields: &[(&str, &str)],
        end: bool,
    ) {
        let block = self.encoder.encode(
            [(":status", status)]
                .into_iter()
                .chain(fields.iter().copied()),
        );
        let mut flags = frame::FLAG_END_HEADERS;
        if end {
            flags |= frame::FLAG_END_STREAM;
        }
        self.send(frame::HEADERS, flags, stream, &block).await;
    }

    /// Sends DATA.
    pub(crate) async fn data(&mut self, stream: u32, payload: &[u8], end: bool) {
        let flags = if end { frame::FLAG_END_STREAM } else { 0 };
        self.send(frame::DATA, flags, stream, payload).await;
    }

    /// Accepts the preamble GET (expected next) and answers it with an empty 200.
    pub(crate) async fn answer_preamble(&mut self) -> u32 {
        let get = self.next().await.expect("preamble GET");
        assert_eq!(get.head.kind, frame::HEADERS, "{get:?}");
        let fields = self.fields(&get);
        assert_eq!(fields[0], (":method".into(), "GET".into()));
        self.respond(get.head.stream, "200", &[], true).await;
        get.head.stream
    }

    /// Accepts a CONNECT (expected next), returning its stream and fields.
    pub(crate) async fn connect(&mut self) -> (u32, Vec<(String, String)>, Frame) {
        let f = self.next().await.expect("CONNECT");
        let fields = self.fields(&f);
        assert_eq!(
            fields[0],
            (":method".into(), "CONNECT".into()),
            "{fields:?}"
        );
        (f.head.stream, fields, f)
    }
}

/// A variant-1 record as the official server sends it (padding of zeros).
pub(crate) fn record(payload: &[u8], padding: u8) -> Vec<u8> {
    let n = payload.len();
    let mut r = vec![(n >> 8) as u8, n as u8, padding];
    r.extend_from_slice(payload);
    r.extend(std::iter::repeat_n(0, usize::from(padding)));
    r
}
