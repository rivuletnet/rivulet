//! Loopback test servers (UDP, TCP, DoT, DoH), fake upstreams and dialers.
#![allow(dead_code)]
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
use bytes::Bytes;
use rivulet_core::{
    addr::Target,
    buf::BufPool,
    cancel::CancellationToken,
    component::{
        BoxFuture, BuildContext, Capabilities, ComponentKind, Dialer, ResolveStrategy, Resolver,
        SettingsFactory,
    },
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::FlowContext,
    stream::Duplex,
    tag::Tag,
};
use rivulet_dns::{
    Cache, CachePolicy, Exchange, Question, ServerContext, ServerInfo, ServerKind, Upstream,
    hickory_proto::{
        op::{Message, MessageType, ResponseCode},
        rr::{
            Name, RData, Record, RecordType,
            rdata::{A, AAAA, SOA},
        },
    },
};
use rivulet_transport::{DialOptions, SystemDialer};
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, UdpSocket},
};

pub fn tag(s: &str) -> Tag {
    Tag::new(s).unwrap()
}
pub fn name(s: &str) -> Name {
    Name::from_ascii(s).unwrap()
}

/// How the test server answers one name and type.
#[derive(Clone, Debug)]
pub struct Reply {
    pub rcode: ResponseCode,
    pub ips: Vec<IpAddr>,
    pub ttl: u32,
    pub delay: Duration,
    /// Answer with TC set over UDP.
    pub truncate_udp: bool,
}
impl Reply {
    pub fn ips(ips: &[&str]) -> Self {
        Self {
            rcode: ResponseCode::NoError,
            ips: ips.iter().map(|s| s.parse().unwrap()).collect(),
            ttl: 300,
            delay: Duration::ZERO,
            truncate_udp: false,
        }
    }
    pub fn code(rcode: ResponseCode) -> Self {
        Self {
            rcode,
            ..Self::ips(&[])
        }
    }
}

/// Control and observation shared with a running test server.
#[derive(Default)]
pub struct Behavior {
    pub replies: Mutex<HashMap<String, Reply>>,
    /// UDP queries to drop before answering.
    pub drop_udp: AtomicUsize,
    pub queries: AtomicUsize,
    pub udp_queries: AtomicUsize,
    pub tcp_connections: AtomicUsize,
    /// Client subnets seen, as "addr/prefix".
    pub subnets: Mutex<Vec<String>>,
}
impl Behavior {
    pub fn set(&self, name: &str, reply: Reply) {
        self.replies.lock().unwrap().insert(name.to_owned(), reply);
    }
    pub fn queries(&self) -> usize {
        self.queries.load(Ordering::SeqCst)
    }
    fn answer(&self, request: &Message, udp: bool) -> Option<(Message, Duration)> {
        self.queries.fetch_add(1, Ordering::SeqCst);
        if let Some(edns) = &request.edns
            && let Some(rivulet_dns::hickory_proto::rr::rdata::opt::EdnsOption::Subnet(s)) =
                edns.option(rivulet_dns::hickory_proto::rr::rdata::opt::EdnsCode::Subnet)
        {
            self.subnets
                .lock()
                .unwrap()
                .push(format!("{}/{}", s.addr(), s.source_prefix()));
        }
        let q = request.queries.first()?;
        let key = q
            .name()
            .to_ascii()
            .trim_end_matches('.')
            .to_ascii_lowercase();
        let reply = self
            .replies
            .lock()
            .unwrap()
            .get(&key)
            .cloned()
            .unwrap_or_else(|| Reply::code(ResponseCode::NXDomain));
        let mut m = Message::response(request.metadata.id, request.metadata.op_code);
        m.metadata.recursion_desired = request.metadata.recursion_desired;
        m.metadata.recursion_available = true;
        m.metadata.response_code = reply.rcode;
        m.add_query(q.clone());
        if udp && reply.truncate_udp {
            m.metadata.truncation = true;
            return Some((m, reply.delay));
        }
        for ip in &reply.ips {
            let data = match (ip, q.query_type()) {
                (IpAddr::V4(a), RecordType::A) => RData::A(A(*a)),
                (IpAddr::V6(a), RecordType::AAAA) => RData::AAAA(AAAA(*a)),
                _ => continue,
            };
            m.add_answer(Record::from_rdata(q.name().clone(), reply.ttl, data));
        }
        if m.answers.is_empty() {
            let soa = SOA::new(name("ns.test."), name("admin.test."), 1, 60, 60, 60, 30);
            m.add_authority(Record::from_rdata(name("test."), 60, RData::SOA(soa)));
        }
        Some((m, reply.delay))
    }
}

/// A plain DNS server on UDP and TCP at the same loopback port.
pub struct TestServer {
    pub addr: SocketAddr,
    pub behavior: Arc<Behavior>,
}
impl TestServer {
    pub async fn start() -> Self {
        // The UDP port is chosen first; the same TCP port may be taken by
        // another test's connection meanwhile, or be one that Windows keeps
        // for itself, so try again with a new one.
        let (udp, tcp) = loop {
            let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let addr = udp.local_addr().unwrap();
            match TcpListener::bind(addr).await {
                Ok(tcp) => break (Arc::new(udp), tcp),
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::AddrInUse | std::io::ErrorKind::PermissionDenied
                    ) =>
                {
                    continue;
                }
                Err(e) => panic!("binding the test server's TCP port: {e}"),
            }
        };
        let addr = udp.local_addr().unwrap();
        let behavior = Arc::new(Behavior::default());
        let b = behavior.clone();
        tokio::spawn(async move {
            let mut buf = vec![0; 65535];
            loop {
                let (n, peer) = udp.recv_from(&mut buf).await.unwrap();
                let request = Message::from_vec(&buf[..n]).unwrap();
                b.udp_queries.fetch_add(1, Ordering::SeqCst);
                if b.drop_udp
                    .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                    .is_ok()
                {
                    continue;
                }
                let (b, udp) = (b.clone(), udp.clone());
                tokio::spawn(async move {
                    if let Some((m, delay)) = b.answer(&request, true) {
                        tokio::time::sleep(delay).await;
                        udp.send_to(&m.to_vec().unwrap(), peer).await.unwrap();
                    }
                });
            }
        });
        let b = behavior.clone();
        tokio::spawn(async move {
            loop {
                let (stream, _) = tcp.accept().await.unwrap();
                b.tcp_connections.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(serve_stream(stream, b.clone()));
            }
        });
        Self { addr, behavior }
    }
}

/// Serves length-prefixed DNS on any stream, answering queries concurrently.
pub async fn serve_stream<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + 'static>(
    stream: S,
    behavior: Arc<Behavior>,
) {
    let (mut read, write) = tokio::io::split(stream);
    let write = Arc::new(tokio::sync::Mutex::new(write));
    loop {
        let Ok(len) = read.read_u16().await else {
            return;
        };
        let mut frame = vec![0; len.into()];
        if read.read_exact(&mut frame).await.is_err() {
            return;
        }
        let request = Message::from_vec(&frame).unwrap();
        let (b, write) = (behavior.clone(), write.clone());
        tokio::spawn(async move {
            if let Some((m, delay)) = b.answer(&request, false) {
                tokio::time::sleep(delay).await;
                let bytes = m.to_vec().unwrap();
                let mut w = write.lock().await;
                let _ = w.write_all(&(bytes.len() as u16).to_be_bytes()).await;
                let _ = w.write_all(&bytes).await;
            }
        });
    }
}

fn key() -> PKey<Private> {
    let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
    PKey::from_ec_key(EcKey::generate(&group).unwrap()).unwrap()
}
fn cert(key: &PKey<Private>, issuer: Option<(&X509, &PKey<Private>)>) -> X509 {
    let mut name = X509Name::builder().unwrap();
    name.append_entry_by_text(
        "CN",
        if issuer.is_none() {
            "Test CA"
        } else {
            "dns.test"
        },
    )
    .unwrap();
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
            .dns("dns.test")
            .ip("127.0.0.1")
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

/// A CA certificate (PEM) and a server configuration for `dns.test` and 127.0.0.1.
pub fn tls(alpn: &[&[u8]]) -> (String, rivulet_tls::ServerConfig) {
    let ca_key = key();
    let ca = cert(&ca_key, None);
    let leaf_key = key();
    let leaf = cert(&leaf_key, Some((&ca, &ca_key)));
    let server = rivulet_tls::ServerConfig::builder(
        &leaf.to_pem().unwrap(),
        &leaf_key.private_key_to_pem_pkcs8().unwrap(),
    )
    .alpn(alpn)
    .build()
    .unwrap();
    (String::from_utf8(ca.to_pem().unwrap()).unwrap(), server)
}

/// A DNS-over-TLS server; returns its address and the CA to trust.
pub async fn start_dot(behavior: Arc<Behavior>) -> (SocketAddr, String) {
    let (ca, config) = tls(&[b"dot"]);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            behavior.tcp_connections.fetch_add(1, Ordering::SeqCst);
            let (config, b) = (config.clone(), behavior.clone());
            tokio::spawn(async move {
                if let Ok(tls) = config.accept(stream).await {
                    serve_stream(tls, b).await;
                }
            });
        }
    });
    (addr, ca)
}

/// A DNS-over-HTTPS server on HTTP/2; returns its address and the CA to trust.
pub async fn start_doh(behavior: Arc<Behavior>, path: &'static str) -> (SocketAddr, String) {
    let (ca, config) = tls(&[b"h2"]);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            behavior.tcp_connections.fetch_add(1, Ordering::SeqCst);
            let (config, b) = (config.clone(), behavior.clone());
            tokio::spawn(async move {
                let Ok(tls) = config.accept(stream).await else {
                    return;
                };
                let Ok(mut conn) = h2::server::handshake(tls).await else {
                    return;
                };
                while let Some(Ok((request, mut respond))) = conn.accept().await {
                    let b = b.clone();
                    tokio::spawn(async move {
                        // Like Cloudflare's server: a POST must say how long its body is.
                        let length = request
                            .headers()
                            .get(http::header::CONTENT_LENGTH)
                            .and_then(|v| v.to_str().ok()?.parse::<usize>().ok());
                        let ok = request.uri().path() == path
                            && request.method() == http::Method::POST
                            && request.headers()[http::header::CONTENT_TYPE]
                                == "application/dns-message";
                        let mut body = request.into_body();
                        let mut bytes = Vec::new();
                        while let Some(Ok(chunk)) = body.data().await {
                            let _ = body.flow_control().release_capacity(chunk.len());
                            bytes.extend_from_slice(&chunk);
                        }
                        let answer = (ok && length == Some(bytes.len()))
                            .then(|| Message::from_vec(&bytes).ok())
                            .flatten()
                            .and_then(|m| b.answer(&m, false));
                        let Some((m, delay)) = answer else {
                            let response = http::Response::builder().status(400).body(()).unwrap();
                            let _ = respond.send_response(response, true);
                            return;
                        };
                        tokio::time::sleep(delay).await;
                        let response = http::Response::builder()
                            .status(200)
                            .header(http::header::CONTENT_TYPE, "application/dns-message")
                            .body(())
                            .unwrap();
                        let mut send = respond.send_response(response, false).unwrap();
                        let _ = send.send_data(Bytes::from(m.to_vec().unwrap()), true);
                    });
                }
            });
        }
    });
    (addr, ca)
}

/// DNS over plain HTTP/1.1 (a Tailscale exit node's peerAPI), keeping
/// connections alive; with `hang_up`, it closes each connection after its
/// first answer without saying so, as a server whose keep-alive ran out.
pub async fn start_plain_doh(behavior: Arc<Behavior>, hang_up: bool) -> SocketAddr {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            behavior.tcp_connections.fetch_add(1, Ordering::SeqCst);
            let b = behavior.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let end = loop {
                        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break at;
                        }
                        match stream.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    };
                    let head = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
                    assert!(!head.contains("connection: close"), "{head}");
                    let length: usize = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .and_then(|v| v.trim().parse().ok())
                        .unwrap_or(0);
                    while buf.len() < end + 4 + length {
                        match stream.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        }
                    }
                    let body = buf[end + 4..end + 4 + length].to_vec();
                    buf.drain(..end + 4 + length);
                    let Some((m, _)) = Message::from_vec(&body)
                        .ok()
                        .and_then(|m| b.answer(&m, false))
                    else {
                        return;
                    };
                    let answer = m.to_vec().unwrap();
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/dns-message\r\nContent-Length: {}\r\n\r\n",
                        answer.len()
                    );
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(&answer).await;
                    if hang_up {
                        return;
                    }
                }
            });
        }
    });
    addr
}

struct NoResolver;
impl Resolver for NoResolver {
    fn resolve<'a>(
        &'a self,
        _: &'a rivulet_core::addr::DomainName,
        _: ResolveStrategy,
    ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
        Box::pin(async { Err(FlowError::new(FlowErrorKind::Dns, "no resolver in tests")) })
    }
}

/// A direct dialer that counts what goes through it, standing in for a detour.
pub struct CountingDialer {
    inner: SystemDialer,
    pub connects: AtomicUsize,
    pub datagrams: AtomicUsize,
    pub targets: Mutex<Vec<Target>>,
    /// How long each connect waits before dialing.
    pub delay: Mutex<Duration>,
}
impl CountingDialer {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: SystemDialer::new(
                Arc::new(NoResolver),
                BufPool::new(1 << 20),
                CancellationToken::new(),
                DialOptions::default(),
            ),
            connects: AtomicUsize::new(0),
            datagrams: AtomicUsize::new(0),
            targets: Mutex::default(),
            delay: Mutex::default(),
        })
    }
}
impl Dialer for CountingDialer {
    fn capabilities(&self) -> &Capabilities {
        self.inner.capabilities()
    }
    fn connect<'a>(
        &'a self,
        ctx: &'a FlowContext,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        self.connects.fetch_add(1, Ordering::SeqCst);
        self.targets.lock().unwrap().push(target.clone());
        let delay = *self.delay.lock().unwrap();
        Box::pin(async move {
            tokio::time::sleep(delay).await;
            self.inner.connect(ctx, target).await
        })
    }
    fn open_datagrams<'a>(
        &'a self,
        ctx: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        self.datagrams.fetch_add(1, Ordering::SeqCst);
        self.inner.open_datagrams(ctx)
    }
}

pub fn build_context(dialer: Arc<dyn Dialer>) -> BuildContext {
    BuildContext::new(
        dialer,
        Arc::new(NoResolver),
        BufPool::new(1 << 20),
        CancellationToken::new(),
    )
}

/// Validates and builds one server with the given detour dialer and earlier servers.
pub fn build(
    kind: &str,
    tag_name: &str,
    settings: serde_json::Value,
    dialer: Arc<dyn Dialer>,
    cache: &Cache,
    servers: &[(&str, Arc<dyn Upstream>)],
) -> Arc<dyn Upstream> {
    let factory = rivulet_dns::Factory::new(kind).unwrap();
    let validated = factory.validate(&settings).unwrap();
    let ctx = ServerContext::new(tag(tag_name), None, build_context(dialer), cache.clone())
        .with_servers(servers.iter().map(|(t, s)| (tag(t), s.clone())).collect());
    rivulet_dns::ServerFactory::build(&factory, &validated, ctx).unwrap()
}

/// An in-memory upstream with scripted answers.
pub struct Fake {
    info: ServerInfo,
    pub calls: AtomicUsize,
    pub reply: Mutex<FakeReply>,
}
#[derive(Clone, Debug)]
pub struct FakeReply {
    pub rcode: ResponseCode,
    pub ips: Vec<IpAddr>,
    pub ttl: u32,
    pub delay: Duration,
    pub error: Option<FlowErrorKind>,
}
impl FakeReply {
    pub fn ips(ips: &[&str]) -> Self {
        Self {
            rcode: ResponseCode::NoError,
            ips: ips.iter().map(|s| s.parse().unwrap()).collect(),
            ttl: 60,
            delay: Duration::ZERO,
            error: None,
        }
    }
    pub fn code(rcode: ResponseCode) -> Self {
        Self {
            rcode,
            ..Self::ips(&[])
        }
    }
    pub fn after(mut self, ms: u64) -> Self {
        self.delay = Duration::from_millis(ms);
        self
    }
}
impl Fake {
    pub fn new(tag_name: &str, reply: FakeReply) -> Arc<Self> {
        Self::with_policy(tag_name, reply, CachePolicy::default())
    }
    pub fn with_policy(tag_name: &str, reply: FakeReply, cache: CachePolicy) -> Arc<Self> {
        Arc::new(Self {
            info: ServerInfo {
                tag: tag(tag_name),
                kind: ServerKind::Udp,
                address: Some("192.0.2.1:53".into()),
                detour: None,
                cache,
                client_subnet: None,
            },
            calls: AtomicUsize::new(0),
            reply: Mutex::new(reply),
        })
    }
    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
    pub fn set(&self, reply: FakeReply) {
        *self.reply.lock().unwrap() = reply;
    }
}
impl Upstream for Fake {
    fn info(&self) -> &ServerInfo {
        &self.info
    }
    fn exchange<'a>(&'a self, question: &'a Question) -> BoxFuture<'a, Exchange> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let reply = self.reply.lock().unwrap().clone();
        Box::pin(async move {
            tokio::time::sleep(reply.delay).await;
            if let Some(kind) = reply.error {
                return Exchange::single(Err(FlowError::new(kind, "scripted failure")));
            }
            let mut m = Message::new(
                0,
                MessageType::Response,
                rivulet_dns::hickory_proto::op::OpCode::Query,
            );
            m.metadata.response_code = reply.rcode;
            m.add_query(rivulet_dns::hickory_proto::op::Query::query(
                question.name().clone(),
                question.query_type(),
            ));
            for ip in &reply.ips {
                let data = match (ip, question.query_type()) {
                    (IpAddr::V4(a), RecordType::A) => RData::A(A(*a)),
                    (IpAddr::V6(a), RecordType::AAAA) => RData::AAAA(AAAA(*a)),
                    _ => continue,
                };
                m.add_answer(Record::from_rdata(question.name().clone(), reply.ttl, data));
            }
            if m.answers.is_empty() {
                let soa = SOA::new(
                    name("ns.test."),
                    name("admin.test."),
                    1,
                    60,
                    60,
                    60,
                    reply.ttl,
                );
                m.add_authority(Record::from_rdata(
                    name("test."),
                    reply.ttl,
                    RData::SOA(soa),
                ));
            }
            Exchange::single(Ok(m))
        })
    }
}

/// Factory lookup for parsing full configurations in tests.
pub struct Lookup(pub Vec<Arc<dyn rivulet_dns::ServerFactory>>);
impl rivulet_config::FactoryLookup for Lookup {
    fn lookup(&self, kind: ComponentKind, protocol: &str) -> Option<&dyn SettingsFactory> {
        if kind != ComponentKind::DnsServer {
            return None;
        }
        self.0
            .iter()
            .find(|f| f.type_name() == protocol)
            .map(|f| f.as_ref() as &dyn SettingsFactory)
    }
}
