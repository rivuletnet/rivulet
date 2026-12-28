//! Test support: in-memory connections with a tap on the client's raw
//! bytes, a test CA, and a scripted AnyTLS server written from the
//! protocol document.
use crate::{
    AnyTlsFactory, AnyTlsOutbound,
    frame::{self, Cmd, HEADER_LEN},
    padding::Scheme,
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
use rivulet_core::{
    addr::{
        DomainName, Target,
        wire::{self as addr, SOCKS, UOT},
    },
    buf::{Buf, BufPool},
    cancel::CancellationToken,
    component::{
        BoxFuture, BuildContext, Capabilities, Dialer, OutboundFactory, ResolveStrategy, Resolver,
        SettingsFactory, UdpSupport,
    },
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::FlowContext,
    stream::{Duplex, RecvStream, SendStream},
};
use rivulet_tls::{ServerConfig, crypto};
use std::{
    io,
    net::IpAddr,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, ready},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream, ReadBuf},
    sync::mpsc,
};

/// Bytes the client sent on one connection, as seen on the wire.
pub(crate) type Tap = Arc<Mutex<Vec<u8>>>;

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
    tap: Tap,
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
                this.tap
                    .lock()
                    .unwrap()
                    .extend_from_slice(&buf.as_slice()[..n]);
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

const DIALER_CAPABILITIES: Capabilities = Capabilities {
    tcp: true,
    udp: UdpSupport::None,
    multiplexed: false,
    requires_privilege: false,
};

/// Hands the server end of every dialed in-memory connection to the server.
pub(crate) struct MemDialer {
    accepted: mpsc::UnboundedSender<(DuplexStream, Tap)>,
    pool: BufPool,
    pub(crate) dials: Mutex<usize>,
}

/// The round trip every dialed connection's path keeps.
pub(crate) const PATH_RTT: std::time::Duration = std::time::Duration::from_millis(23);

/// A dialed connection's path, which keeps only a round trip.
#[derive(Debug)]
struct MemPath;
impl rivulet_core::path::PathSource for MemPath {
    fn read(&self) -> Option<rivulet_core::path::PathReading> {
        None
    }
    fn rtt(&self) -> Option<std::time::Duration> {
        Some(PATH_RTT)
    }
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
            *self.dials.lock().unwrap() += 1;
            ctx.path(std::sync::Arc::new(MemPath), false);
            let (client, server) = tokio::io::duplex(1 << 20);
            let tap = Tap::default();
            self.accepted
                .send((server, tap.clone()))
                .map_err(|_| FlowError::new(FlowErrorKind::Refused, "test server gone"))?;
            let (read, write) = tokio::io::split(client);
            Ok(Duplex {
                recv: Box::pin(MemRecv {
                    read,
                    pool: self.pool.clone(),
                }),
                send: Box::pin(MemSend {
                    write,
                    pending: None,
                    tap,
                }),
            })
        })
    }
    fn open_datagrams<'a>(
        &'a self,
        _: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async { Err(FlowError::new(FlowErrorKind::Unsupported, "no UDP")) })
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
        "anytls.test"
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
            .dns("anytls.test")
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

/// A test CA (PEM) and a server configuration for `anytls.test` signed by it.
pub(crate) fn tls() -> (String, ServerConfig) {
    let ca_key = key();
    let ca = cert(&ca_key, None);
    let leaf_key = key();
    let leaf = cert(&leaf_key, Some((&ca, &ca_key)));
    let server = ServerConfig::builder(
        &leaf.to_pem().unwrap(),
        &leaf_key.private_key_to_pem_pkcs8().unwrap(),
    )
    .build()
    .unwrap();
    (String::from_utf8(ca.to_pem().unwrap()).unwrap(), server)
}

/// Data that makes the scripted server end the stream (`cmdFIN`) instead
/// of echoing it, as when the target closes its connection.
pub(crate) const CLOSE_ME: &[u8] = b"close-me";

/// How the scripted server answers a stream's open request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    /// `cmdSYNACK` without data.
    Ack,
    /// `cmdSYNACK` with this error.
    Refuse(String),
    /// Nothing, but the session keeps answering heartbeats.
    Nothing,
    /// Nothing at all from now on, heartbeats included.
    Silence,
}

/// The scripted server's behaviour; tests may change it between connections.
#[derive(Clone, Debug)]
pub(crate) struct Behaviour {
    pub(crate) password: String,
    /// Protocol version: 2 sends `cmdServerSettings` and `cmdSYNACK`.
    pub(crate) version: u32,
    /// The server's scheme; sent when the client reports another MD5.
    pub(crate) scheme: Option<String>,
    pub(crate) answer: Answer,
    /// Answers the client's `cmdFIN` with one (real servers do not).
    pub(crate) fin_back: bool,
}

impl Default for Behaviour {
    fn default() -> Self {
        Self {
            password: "test".into(),
            version: 2,
            scheme: None,
            answer: Answer::Ack,
            fin_back: false,
        }
    }
}

/// What the scripted server saw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Event {
    /// Connection `n` authenticated with this much padding.
    Auth {
        conn: usize,
        padding: usize,
    },
    /// Authentication failed.
    BadAuth {
        conn: usize,
    },
    Settings {
        conn: usize,
        text: String,
    },
    Open {
        conn: usize,
        sid: u32,
        target: Target,
    },
    Data {
        conn: usize,
        sid: u32,
        len: usize,
    },
    Fin {
        conn: usize,
        sid: u32,
    },
    HeartRequest {
        conn: usize,
    },
    Closed {
        conn: usize,
    },
}

/// An outbound wired to the scripted server over in-memory connections.
pub(crate) struct Harness {
    pub(crate) outbound: Arc<AnyTlsOutbound>,
    pub(crate) factory: AnyTlsFactory,
    pub(crate) dialer: Arc<MemDialer>,
    pub(crate) behaviour: Arc<Mutex<Behaviour>>,
    pub(crate) events: mpsc::UnboundedReceiver<Event>,
    pub(crate) taps: Arc<Mutex<Vec<Tap>>>,
    pub(crate) pool: BufPool,
    ca: String,
    cancel: CancellationToken,
}

impl Harness {
    /// An outbound with the given extra settings (merged over the defaults).
    pub(crate) fn new(extra: serde_json::Value) -> Self {
        let (ca, server) = tls();
        let pool = BufPool::new(256 << 20);
        let (tx, mut accepted) = mpsc::unbounded_channel::<(DuplexStream, Tap)>();
        let dialer = Arc::new(MemDialer {
            accepted: tx,
            pool: pool.clone(),
            dials: Mutex::new(0),
        });
        let behaviour = Arc::new(Mutex::new(Behaviour::default()));
        let (events_tx, events) = mpsc::unbounded_channel();
        let taps: Arc<Mutex<Vec<Tap>>> = Arc::default();
        {
            let behaviour = behaviour.clone();
            let taps = taps.clone();
            let server = Arc::new(server);
            tokio::spawn(async move {
                let mut conn = 0;
                while let Some((stream, tap)) = accepted.recv().await {
                    conn += 1;
                    taps.lock().unwrap().push(tap);
                    tokio::spawn(serve(
                        server.clone(),
                        stream,
                        conn,
                        behaviour.clone(),
                        events_tx.clone(),
                    ));
                }
            });
        }
        let factory = AnyTlsFactory::new();
        let cancel = CancellationToken::new();
        let outbound = build(&factory, &dialer, &pool, &cancel, &settings(&ca, extra));
        Self {
            outbound,
            factory,
            dialer,
            behaviour,
            events,
            taps,
            pool,
            ca,
            cancel,
        }
    }

    /// Another outbound from the same factory and server.
    pub(crate) fn build(&self, extra: serde_json::Value) -> Arc<AnyTlsOutbound> {
        build(
            &self.factory,
            &self.dialer,
            &self.pool,
            &self.cancel,
            &settings(&self.ca, extra),
        )
    }

    /// Waits for the next event matching `f`, skipping others.
    pub(crate) async fn expect(&mut self, mut f: impl FnMut(&Event) -> bool) -> Event {
        loop {
            let event =
                tokio::time::timeout(std::time::Duration::from_secs(10), self.events.recv())
                    .await
                    .expect("event in time")
                    .expect("server alive");
            if f(&event) {
                return event;
            }
        }
    }

    pub(crate) fn dials(&self) -> usize {
        *self.dialer.dials.lock().unwrap()
    }
}

fn settings(ca: &str, extra: serde_json::Value) -> serde_json::Value {
    let mut settings = serde_json::json!({
        "server": "127.0.0.1", "server_port": 443, "password": "test",
        "tls": {"server_name": "anytls.test", "certificate": ca}
    });
    if let (Some(s), serde_json::Value::Object(extra)) = (settings.as_object_mut(), extra) {
        s.extend(extra);
    }
    settings
}

fn build(
    factory: &AnyTlsFactory,
    dialer: &Arc<MemDialer>,
    pool: &BufPool,
    cancel: &CancellationToken,
    settings: &serde_json::Value,
) -> Arc<AnyTlsOutbound> {
    let validated = factory.validate(settings).unwrap();
    // Built through the factory too, so registration paths are exercised.
    let ctx = || {
        BuildContext::new(
            dialer.clone(),
            Arc::new(NoResolver),
            pool.clone(),
            cancel.clone(),
        )
    };
    factory.build(&validated, ctx()).unwrap();
    let s = validated.downcast_ref::<crate::Settings>().unwrap().clone();
    Arc::new(AnyTlsOutbound::for_tests(s, ctx(), factory))
}

/// TLS record payload lengths in `bytes` (records of type application
/// data only), and whether the input ended inside a record.
pub(crate) fn app_records(bytes: &[u8]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut at = 0;
    while at + 5 <= bytes.len() {
        let kind = bytes[at];
        let len = usize::from(u16::from_be_bytes([bytes[at + 3], bytes[at + 4]]));
        if at + 5 + len > bytes.len() {
            break;
        }
        if kind == 0x17 {
            out.push(len);
        }
        at += 5 + len;
    }
    out
}

async fn serve(
    server: Arc<ServerConfig>,
    stream: DuplexStream,
    conn: usize,
    behaviour: Arc<Mutex<Behaviour>>,
    events: mpsc::UnboundedSender<Event>,
) {
    let Ok(tls) = server.accept(stream).await else {
        return;
    };
    let _ = session(tls, conn, behaviour, &events).await;
    let _ = events.send(Event::Closed { conn });
}

async fn session<S: AsyncRead + AsyncWrite + Unpin>(
    mut tls: S,
    conn: usize,
    behaviour: Arc<Mutex<Behaviour>>,
    events: &mpsc::UnboundedSender<Event>,
) -> io::Result<()> {
    let b = behaviour.lock().unwrap().clone();
    let mut auth = [0; 34];
    tls.read_exact(&mut auth).await?;
    if auth[..32] != crypto::sha256(&[b.password.as_bytes()]) {
        let _ = events.send(Event::BadAuth { conn });
        return Ok(());
    }
    let padding = usize::from(u16::from_be_bytes([auth[32], auth[33]]));
    let mut skip = vec![0; padding];
    tls.read_exact(&mut skip).await?;
    let _ = events.send(Event::Auth { conn, padding });
    let mut opened = std::collections::HashSet::new();
    let mut uot: std::collections::HashMap<u32, (bool, Vec<u8>)> = Default::default();
    let mut silent = false;
    loop {
        let mut head = [0; HEADER_LEN];
        tls.read_exact(&mut head).await?;
        let head = frame::decode(&head);
        let mut data = vec![0; head.len];
        tls.read_exact(&mut data).await?;
        // The answers follow the current behaviour.
        let b = behaviour.lock().unwrap().clone();
        if head.cmd == Cmd::HeartRequest as u8 {
            let _ = events.send(Event::HeartRequest { conn });
        }
        if silent {
            continue;
        }
        let mut out = Vec::new();
        match Cmd::from_u8(head.cmd) {
            Some(Cmd::Settings) => {
                let text = String::from_utf8_lossy(&data).into_owned();
                let md5 = frame::setting(&text, "padding-md5")
                    .unwrap_or("")
                    .to_owned();
                let _ = events.send(Event::Settings { conn, text });
                if let Some(scheme) = &b.scheme
                    && Scheme::parse(scheme).unwrap().md5() != md5
                {
                    frame::push(&mut out, Cmd::UpdatePaddingScheme, 0, scheme.as_bytes());
                }
                if b.version >= 2 {
                    frame::push(&mut out, Cmd::ServerSettings, 0, b"v=2");
                }
            }
            Some(Cmd::Syn) => {}
            Some(Cmd::Psh) if !opened.contains(&head.sid) => {
                opened.insert(head.sid);
                let (target, _) = addr::decode(SOCKS, &data).expect("target address");
                let is_uot = matches!(&target, Target::Domain(d, _) if d.as_str() == rivulet_transport::uot::MAGIC);
                if is_uot {
                    uot.insert(head.sid, (false, Vec::new()));
                }
                let _ = events.send(Event::Open {
                    conn,
                    sid: head.sid,
                    target,
                });
                match &b.answer {
                    Answer::Ack if b.version >= 2 => {
                        frame::push(&mut out, Cmd::SynAck, head.sid, &[]);
                    }
                    Answer::Refuse(e) => {
                        frame::push(&mut out, Cmd::SynAck, head.sid, e.as_bytes());
                        frame::push(&mut out, Cmd::Fin, head.sid, &[]);
                    }
                    Answer::Silence => silent = true,
                    _ => {}
                }
            }
            Some(Cmd::Psh) => {
                let _ = events.send(Event::Data {
                    conn,
                    sid: head.sid,
                    len: data.len(),
                });
                if let Some(st) = uot.get_mut(&head.sid) {
                    st.1.extend_from_slice(&data);
                    // The request (isConnect and an address) comes first.
                    if !st.0
                        && st.1.len() > 1
                        && let Ok((_, n)) = addr::decode(SOCKS, &st.1[1..])
                    {
                        st.1.drain(..1 + n);
                        st.0 = true;
                    }
                    // Then echo complete datagrams with their addresses.
                    while st.0 {
                        let Ok((_, n)) = addr::decode(UOT, &st.1) else {
                            break;
                        };
                        let Some(len) = st.1.get(n..n + 2) else {
                            break;
                        };
                        let len = usize::from(u16::from_be_bytes([len[0], len[1]]));
                        if st.1.len() < n + 2 + len {
                            break;
                        }
                        let datagram: Vec<u8> = st.1.drain(..n + 2 + len).collect();
                        frame::push(&mut out, Cmd::Psh, head.sid, &datagram);
                    }
                } else if data == CLOSE_ME {
                    // The "target" ends the connection.
                    frame::push(&mut out, Cmd::Fin, head.sid, &[]);
                } else {
                    for chunk in data.chunks(frame::MAX_DATA) {
                        frame::push(&mut out, Cmd::Psh, head.sid, chunk);
                    }
                }
            }
            Some(Cmd::Fin) => {
                let _ = events.send(Event::Fin {
                    conn,
                    sid: head.sid,
                });
                if b.fin_back {
                    frame::push(&mut out, Cmd::Fin, head.sid, &[]);
                }
            }
            Some(Cmd::HeartRequest) if b.answer != Answer::Silence => {
                frame::push(&mut out, Cmd::HeartResponse, head.sid, &[]);
            }
            _ => {}
        }
        if !out.is_empty() {
            tls.write_all(&out).await?;
            tls.flush().await?;
        }
    }
}
