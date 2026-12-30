mod common;
use common::*;
use rivulet_core::{addr::Target, component::Dialer};
use rivulet_dns::{
    Cache, DomainServers, LinkServer, Question, SystemSource, addresses,
    hickory_proto::{op::ResponseCode, rr::RecordType},
};
use serde_json::json;
use std::{
    io,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex, atomic::Ordering},
    time::Duration,
};

fn a(n: &str) -> Question {
    Question::new(&name(n), RecordType::A)
}
async fn ips(server: &Arc<dyn rivulet_dns::Upstream>, n: &str) -> Vec<IpAddr> {
    let exchange = server.exchange(&a(n)).await;
    addresses(&exchange.result.unwrap())
}
fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

#[tokio::test]
async fn udp_through_detour_with_client_subnet() {
    let server = TestServer::start().await;
    server.behavior.set("a.test", Reply::ips(&["192.0.2.1"]));
    let dialer = CountingDialer::new();
    let udp = build(
        "udp",
        "udp",
        json!({"server": server.addr.ip().to_string(), "port": server.addr.port(), "client_subnet": "198.51.100.7/24"}),
        dialer.clone(),
        &Cache::default(),
        &[],
    );
    assert_eq!(ips(&udp, "A.Test").await, [ip("192.0.2.1")]);
    assert_eq!(dialer.datagrams.load(Ordering::SeqCst), 1);
    assert_eq!(
        *server.behavior.subnets.lock().unwrap(),
        ["198.51.100.0/24"]
    );
    // NXDOMAIN is an answer, not an error.
    let m = udp.exchange(&a("missing.test")).await.result.unwrap();
    assert_eq!(m.metadata.response_code, ResponseCode::NXDomain);
}

#[tokio::test]
async fn udp_retransmits_and_falls_back_to_tcp() {
    let server = TestServer::start().await;
    server.behavior.set("a.test", Reply::ips(&["192.0.2.1"]));
    server.behavior.drop_udp.store(1, Ordering::SeqCst);
    let dialer = CountingDialer::new();
    let settings = json!({"server": "127.0.0.1", "port": server.addr.port(), "timeout": "900ms"});
    let udp = build(
        "udp",
        "udp",
        settings,
        dialer.clone(),
        &Cache::default(),
        &[],
    );
    assert_eq!(ips(&udp, "a.test").await, [ip("192.0.2.1")]);
    assert_eq!(server.behavior.udp_queries.load(Ordering::SeqCst), 2);
    // However long the timeout is, one lost packet holds a connection up for less than a second.
    server.behavior.drop_udp.store(1, Ordering::SeqCst);
    let usual = json!({"server": "127.0.0.1", "port": server.addr.port()});
    let usual = build("udp", "udp", usual, dialer.clone(), &Cache::default(), &[]);
    let start = tokio::time::Instant::now();
    assert_eq!(ips(&usual, "a.test").await, [ip("192.0.2.1")]);
    assert!(
        start.elapsed() < Duration::from_millis(900),
        "{:?}",
        start.elapsed()
    );
    let mut truncated = Reply::ips(&["192.0.2.9"]);
    truncated.truncate_udp = true;
    server.behavior.set("big.test", truncated);
    assert_eq!(ips(&udp, "big.test").await, [ip("192.0.2.9")]);
    assert_eq!(dialer.connects.load(Ordering::SeqCst), 1);
    // A server that never answers times out.
    server.behavior.drop_udp.store(10, Ordering::SeqCst);
    let start = tokio::time::Instant::now();
    let e = udp.exchange(&a("a.test")).await.result.unwrap_err();
    assert_eq!(e.kind, rivulet_core::error::FlowErrorKind::Timeout);
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn tcp_pipelines_on_one_connection() {
    let server = TestServer::start().await;
    let mut slow = Reply::ips(&["192.0.2.1"]);
    slow.delay = Duration::from_millis(200);
    server.behavior.set("slow.test", slow);
    server.behavior.set("fast.test", Reply::ips(&["192.0.2.2"]));
    let tcp = build(
        "tcp",
        "tcp",
        json!({"server": "127.0.0.1", "port": server.addr.port()}),
        CountingDialer::new(),
        &Cache::default(),
        &[],
    );
    let start = tokio::time::Instant::now();
    let (slow, fast) = tokio::join!(ips(&tcp, "slow.test"), async {
        let ips = ips(&tcp, "fast.test").await;
        (ips, start.elapsed())
    });
    assert_eq!(slow, [ip("192.0.2.1")]);
    assert_eq!(fast.0, [ip("192.0.2.2")]);
    // The fast answer did not wait behind the slow one.
    assert!(fast.1 < Duration::from_millis(150), "{:?}", fast.1);
    assert_eq!(ips(&tcp, "fast.test").await, [ip("192.0.2.2")]);
    assert_eq!(server.behavior.tcp_connections.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn tcp_timeout_during_flush_reconnects_without_waiting_for_the_peer() {
    use rivulet_core::{
        buf::BufPool,
        compat,
        component::{BoxFuture, Capabilities, UdpSupport},
        datagram::DatagramSession,
        error::{FlowError, FlowErrorKind},
        flow::FlowContext,
        stream::Duplex,
    };
    struct Memory(Mutex<Option<tokio::io::DuplexStream>>);
    impl Dialer for Memory {
        fn capabilities(&self) -> &Capabilities {
            &Capabilities {
                tcp: true,
                udp: UdpSupport::None,
                multiplexed: false,
                requires_privilege: false,
            }
        }
        fn connect<'a>(
            &'a self,
            _: &'a FlowContext,
            _: &'a Target,
        ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
            Box::pin(async {
                let io = self.0.lock().unwrap().take().unwrap_or_else(|| {
                    let (io, peer) = tokio::io::duplex(4096);
                    let replies = Arc::new(Behavior::default());
                    replies.set("site.test", Reply::ips(&["192.0.2.7"]));
                    tokio::spawn(serve_stream(peer, replies));
                    io
                });
                Ok(compat::from_tokio(io, BufPool::new(65536)))
            })
        }
        fn open_datagrams<'a>(
            &'a self,
            _: &'a FlowContext,
        ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
            unreachable!()
        }
    }
    let (first, _blocked) = tokio::io::duplex(1);
    let tcp = build(
        "tcp",
        "tcp",
        json!({"server": "192.0.2.53", "timeout": "1s"}),
        Arc::new(Memory(Mutex::new(Some(first)))),
        &Cache::default(),
        &[],
    );
    let error = tcp.exchange(&a("site.test")).await.result.unwrap_err();
    assert_eq!(error.kind, FlowErrorKind::Timeout);
    assert_eq!(ips(&tcp, "site.test").await, [ip("192.0.2.7")]);
}

#[tokio::test]
async fn tcp_reset_stops_reusing_the_connection() {
    let server = TestServer::start().await;
    server.behavior.set("a.test", Reply::ips(&["192.0.2.1"]));
    let dialer = CountingDialer::new();
    let tcp = build(
        "tcp",
        "tcp",
        json!({"server": "127.0.0.1", "port": server.addr.port()}),
        dialer.clone(),
        &Cache::default(),
        &[],
    );
    let connections = || server.behavior.tcp_connections.load(Ordering::SeqCst);
    // A reset while the connection is still being opened: the query in
    // progress gets its answer, the connection is not reused.
    *dialer.delay.lock().unwrap() = Duration::from_millis(200);
    let (answer, ()) = tokio::join!(ips(&tcp, "a.test"), async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        tcp.reset();
    });
    assert_eq!(answer, [ip("192.0.2.1")]);
    *dialer.delay.lock().unwrap() = Duration::ZERO;
    assert_eq!(ips(&tcp, "a.test").await, [ip("192.0.2.1")]);
    assert_eq!(connections(), 2);
    // An idle connection is reused until a reset.
    assert_eq!(ips(&tcp, "a.test").await, [ip("192.0.2.1")]);
    assert_eq!(connections(), 2);
    tcp.reset();
    assert_eq!(ips(&tcp, "a.test").await, [ip("192.0.2.1")]);
    assert_eq!(connections(), 3);
}

#[tokio::test]
async fn dot_with_bootstrap_addresses() {
    let behavior = Arc::new(Behavior::default());
    behavior.set("a.test", Reply::ips(&["192.0.2.3"]));
    let (addr, ca) = start_dot(behavior.clone()).await;
    let dialer = CountingDialer::new();
    let dot = build(
        "dot",
        "dot",
        json!({"server": "dns.test", "port": addr.port(), "bootstrap": ["127.0.0.1"],
               "tls": {"certificate": ca}}),
        dialer.clone(),
        &Cache::default(),
        &[],
    );
    assert_eq!(ips(&dot, "a.test").await, [ip("192.0.2.3")]);
    assert_eq!(ips(&dot, "a.test").await, [ip("192.0.2.3")]);
    assert_eq!(behavior.tcp_connections.load(Ordering::SeqCst), 1);
    assert_eq!(
        *dialer.targets.lock().unwrap(),
        [Target::Socket(SocketAddr::new(
            ip("127.0.0.1"),
            addr.port()
        ))]
    );
    // Without trusting the CA the handshake fails.
    let untrusted = build(
        "dot",
        "dot2",
        json!({"server": "127.0.0.1", "port": addr.port()}),
        CountingDialer::new(),
        &Cache::default(),
        &[],
    );
    let e = untrusted.exchange(&a("a.test")).await.result.unwrap_err();
    assert_eq!(e.kind, rivulet_core::error::FlowErrorKind::Certificate);
}

#[tokio::test]
async fn doh_reuses_a_session_and_bootstraps_through_a_server() {
    let behavior = Arc::new(Behavior::default());
    behavior.set("a.test", Reply::ips(&["192.0.2.4"]));
    let (addr, ca) = start_doh(behavior.clone(), "/q").await;
    // The bootstrap server knows the DoH server's name.
    let plain = TestServer::start().await;
    plain.behavior.set("dns.test", Reply::ips(&["127.0.0.1"]));
    let cache = Cache::default();
    let bootstrap = build(
        "udp",
        "bootstrap",
        json!({"server": "127.0.0.1", "port": plain.addr.port()}),
        CountingDialer::new(),
        &cache,
        &[],
    );
    let doh = build(
        "doh",
        "doh",
        json!({"server": "dns.test", "port": addr.port(), "path": "/q", "bootstrap": "bootstrap",
               "tls": {"certificate": ca}}),
        CountingDialer::new(),
        &cache,
        &[("bootstrap", bootstrap)],
    );
    let (x, y) = tokio::join!(ips(&doh, "a.test"), ips(&doh, "a.test"));
    assert_eq!((x[0], y[0]), (ip("192.0.2.4"), ip("192.0.2.4")));
    assert_eq!(ips(&doh, "a.test").await, [ip("192.0.2.4")]);
    assert_eq!(behavior.tcp_connections.load(Ordering::SeqCst), 1);
    // Bootstrap answers are cached under the bootstrap server: A and AAAA, once each.
    assert_eq!(plain.behavior.queries(), 2);
    // A reset drops the session; the next query opens a new one.
    doh.reset();
    assert_eq!(ips(&doh, "a.test").await, [ip("192.0.2.4")]);
    assert_eq!(behavior.tcp_connections.load(Ordering::SeqCst), 2);
}

struct Fixed(Mutex<Vec<SocketAddr>>);
impl SystemSource for Fixed {
    fn nameservers(&self) -> io::Result<Vec<SocketAddr>> {
        Ok(self.0.lock().unwrap().clone())
    }
}

#[tokio::test]
async fn system_uses_configured_servers_and_reloads() {
    let dead = UdpSocketGuard::bind().await;
    let first = TestServer::start().await;
    first.behavior.set("a.test", Reply::ips(&["192.0.2.5"]));
    let second = TestServer::start().await;
    second.behavior.set("a.test", Reply::ips(&["192.0.2.6"]));
    let source = Arc::new(Fixed(Mutex::new(vec![dead.addr, first.addr])));
    let factory = rivulet_dns::Factory::system(source.clone());
    let validated =
        rivulet_core::component::SettingsFactory::validate(&factory, &json!({"timeout": "2s"}))
            .unwrap();
    let ctx = rivulet_dns::ServerContext::new(
        tag("system"),
        None,
        build_context(CountingDialer::new()),
        Cache::default(),
    );
    let system = rivulet_dns::ServerFactory::build(&factory, &validated, ctx).unwrap();
    assert!(system.info().plaintext_direct());
    // The first server never answers; the second does within the timeout.
    assert_eq!(ips(&system, "a.test").await, [ip("192.0.2.5")]);
    *source.0.lock().unwrap() = vec![second.addr];
    assert_eq!(ips(&system, "a.test").await, [ip("192.0.2.5")]);
    system.reset();
    assert_eq!(ips(&system, "a.test").await, [ip("192.0.2.6")]);
    // A detour is refused: the system server always queries directly.
    let ctx = rivulet_dns::ServerContext::new(
        tag("system"),
        Some(tag("proxy")),
        build_context(CountingDialer::new()),
        Cache::default(),
    );
    assert!(rivulet_dns::ServerFactory::build(&factory, &validated, ctx).is_err());
}

/// The second is asked while the first may still answer; one without an answer does not end it.
#[tokio::test]
async fn system_does_not_wait_out_a_silent_server() {
    let silent = UdpSocketGuard::bind().await;
    let broken = TestServer::start().await;
    broken
        .behavior
        .set("a.test", Reply::code(ResponseCode::ServFail));
    let good = TestServer::start().await;
    good.behavior.set("a.test", Reply::ips(&["192.0.2.5"]));
    let system = |servers: Vec<SocketAddr>| {
        let factory = rivulet_dns::Factory::system(Arc::new(Fixed(Mutex::new(servers))));
        let validated =
            rivulet_core::component::SettingsFactory::validate(&factory, &json!({})).unwrap();
        let ctx = rivulet_dns::ServerContext::new(
            tag("system"),
            None,
            build_context(CountingDialer::new()),
            Cache::default(),
        );
        rivulet_dns::ServerFactory::build(&factory, &validated, ctx).unwrap()
    };
    let start = tokio::time::Instant::now();
    let client = system(vec![silent.addr, broken.addr, good.addr]);
    assert_eq!(ips(&client, "a.test").await, [ip("192.0.2.5")]);
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
    let refused = system(vec![broken.addr]).exchange(&a("a.test")).await;
    assert_eq!(
        refused.result.unwrap().metadata.response_code,
        ResponseCode::ServFail
    );
    // A slow one that does answer is not cut off by the ones after it.
    let mut late = Reply::ips(&["192.0.2.7"]);
    late.delay = Duration::from_millis(1400);
    good.behavior.set("b.test", late);
    let client = system(vec![good.addr, silent.addr]);
    assert_eq!(ips(&client, "b.test").await, [ip("192.0.2.7")]);
}

/// A source that says when its servers changed, like `/etc/resolv.conf`.
struct Versioned(Mutex<(u64, Vec<SocketAddr>)>);
impl SystemSource for Versioned {
    fn nameservers(&self) -> io::Result<Vec<SocketAddr>> {
        Ok(self.0.lock().unwrap().1.clone())
    }
    fn version(&self) -> Option<u64> {
        Some(self.0.lock().unwrap().0)
    }
}

#[tokio::test]
async fn system_rereads_servers_that_changed_without_a_reset() {
    let first = TestServer::start().await;
    first.behavior.set("a.test", Reply::ips(&["192.0.2.5"]));
    let second = TestServer::start().await;
    second.behavior.set("a.test", Reply::ips(&["192.0.2.6"]));
    let source = Arc::new(Versioned(Mutex::new((1, vec![first.addr]))));
    let factory = rivulet_dns::Factory::system(source.clone());
    let validated =
        rivulet_core::component::SettingsFactory::validate(&factory, &json!({})).unwrap();
    let ctx = rivulet_dns::ServerContext::new(
        tag("system"),
        None,
        build_context(CountingDialer::new()),
        Cache::default(),
    );
    let system = rivulet_dns::ServerFactory::build(&factory, &validated, ctx).unwrap();
    assert_eq!(ips(&system, "a.test").await, [ip("192.0.2.5")]);
    *source.0.lock().unwrap() = (2, vec![second.addr]);
    assert_eq!(ips(&system, "a.test").await, [ip("192.0.2.6")]);
}

/// Suffixes with servers of their own, as systemd-resolved keeps them per link.
struct Split {
    default: Vec<SocketAddr>,
    domains: Mutex<(u64, Vec<DomainServers>)>,
}
impl SystemSource for Split {
    fn nameservers(&self) -> io::Result<Vec<SocketAddr>> {
        Ok(self.default.clone())
    }
    fn domain_servers(&self) -> Vec<DomainServers> {
        self.domains.lock().unwrap().1.clone()
    }
    fn version(&self) -> Option<u64> {
        Some(self.domains.lock().unwrap().0)
    }
}

#[tokio::test]
async fn system_asks_the_servers_of_the_longest_matching_suffix() {
    let servers = [
        TestServer::start().await,
        TestServer::start().await,
        TestServer::start().await,
    ];
    let names = [
        "corp.test",
        "a.corp.test",
        "x.LAB.corp.test",
        "notcorp.test",
        "a.test",
    ];
    for (i, server) in servers.iter().enumerate() {
        for name in names {
            let address = format!("192.0.2.{i}");
            server
                .behavior
                .set(&name.to_lowercase(), Reply::ips(&[&address]));
        }
    }
    let [public, corp, lab] = &servers;
    let split = |suffix, server: &TestServer| {
        let server = LinkServer {
            address: server.addr,
            interface: None,
        };
        DomainServers::new(suffix, vec![server])
    };
    assert!(split(".", public).is_none(), "every name is not a split");
    let source = Arc::new(Split {
        default: vec![public.addr],
        domains: Mutex::new((
            1,
            vec![
                split("Corp.test", corp).unwrap(),
                split("lab.corp.test.", lab).unwrap(),
            ],
        )),
    });
    let factory = rivulet_dns::Factory::system(source.clone());
    let validated =
        rivulet_core::component::SettingsFactory::validate(&factory, &json!({"timeout": "1s"}))
            .unwrap();
    let ctx = rivulet_dns::ServerContext::new(
        tag("system"),
        None,
        build_context(CountingDialer::new()),
        Cache::default(),
    );
    let system = rivulet_dns::ServerFactory::build(&factory, &validated, ctx).unwrap();
    for (name, server) in names.into_iter().zip([1, 1, 2, 0, 0]) {
        let expected = ip(&format!("192.0.2.{server}"));
        assert_eq!(ips(&system, name).await, [expected], "{name}");
    }
    // The VPN went away.
    *source.domains.lock().unwrap() = (2, vec![]);
    assert_eq!(ips(&system, "a.corp.test").await, [ip("192.0.2.0")]);
    // Its server failing is no reason to ask the public one.
    let dead = UdpSocketGuard::bind().await;
    let dead = LinkServer {
        address: dead.addr,
        interface: None,
    };
    let domains = DomainServers::new("corp.test", vec![dead]);
    *source.domains.lock().unwrap() = (3, domains.into_iter().collect());
    let before = public.behavior.queries();
    let exchange = system.exchange(&a("a.corp.test")).await;
    assert!(exchange.result.is_err());
    assert_eq!(public.behavior.queries(), before);
}

struct UdpSocketGuard {
    addr: SocketAddr,
    _socket: tokio::net::UdpSocket,
}
impl UdpSocketGuard {
    async fn bind() -> Self {
        let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        Self {
            addr: socket.local_addr().unwrap(),
            _socket: socket,
        }
    }
}

#[tokio::test]
async fn build_rejects_bad_combinations() {
    let factory = rivulet_dns::Factory::new("doh").unwrap();
    let validated = rivulet_core::component::SettingsFactory::validate(
        &factory,
        &json!({"server": "dns.test"}),
    )
    .unwrap();
    let ctx = rivulet_dns::ServerContext::new(
        tag("doh"),
        None,
        build_context(CountingDialer::new()),
        Cache::default(),
    );
    assert!(rivulet_dns::ServerFactory::build(&factory, &validated, ctx).is_ok());
    // UDP needs a detour that carries datagrams.
    let dialer: Arc<dyn Dialer> = Arc::new(NoUdp(CountingDialer::new()));
    let factory = rivulet_dns::Factory::new("udp").unwrap();
    let validated =
        rivulet_core::component::SettingsFactory::validate(&factory, &json!({"server": "1.1.1.1"}))
            .unwrap();
    let ctx = rivulet_dns::ServerContext::new(
        tag("udp"),
        Some(tag("naive")),
        build_context(dialer),
        Cache::default(),
    );
    assert!(rivulet_dns::ServerFactory::build(&factory, &validated, ctx).is_err());
}

struct NoUdp(Arc<CountingDialer>);
impl Dialer for NoUdp {
    fn capabilities(&self) -> &rivulet_core::component::Capabilities {
        &rivulet_core::component::Capabilities {
            tcp: true,
            udp: rivulet_core::component::UdpSupport::None,
            multiplexed: true,
            requires_privilege: false,
        }
    }
    fn connect<'a>(
        &'a self,
        ctx: &'a rivulet_core::flow::FlowContext,
        target: &'a Target,
    ) -> rivulet_core::component::BoxFuture<
        'a,
        Result<rivulet_core::stream::Duplex, rivulet_core::error::FlowError>,
    > {
        self.0.connect(ctx, target)
    }
    fn open_datagrams<'a>(
        &'a self,
        ctx: &'a rivulet_core::flow::FlowContext,
    ) -> rivulet_core::component::BoxFuture<
        'a,
        Result<rivulet_core::datagram::DatagramSession, rivulet_core::error::FlowError>,
    > {
        self.0.open_datagrams(ctx)
    }
}

/// A "proxy" detour that receives host names and connects them to one address.
struct Proxy {
    to: SocketAddr,
    inner: Arc<CountingDialer>,
}
impl Dialer for Proxy {
    fn capabilities(&self) -> &rivulet_core::component::Capabilities {
        self.inner.capabilities()
    }
    fn connect<'a>(
        &'a self,
        ctx: &'a rivulet_core::flow::FlowContext,
        target: &'a Target,
    ) -> rivulet_core::component::BoxFuture<
        'a,
        Result<rivulet_core::stream::Duplex, rivulet_core::error::FlowError>,
    > {
        self.inner.targets.lock().unwrap().push(target.clone());
        Box::pin(async move { self.inner.connect(ctx, &Target::Socket(self.to)).await })
    }
    fn open_datagrams<'a>(
        &'a self,
        ctx: &'a rivulet_core::flow::FlowContext,
    ) -> rivulet_core::component::BoxFuture<
        'a,
        Result<rivulet_core::datagram::DatagramSession, rivulet_core::error::FlowError>,
    > {
        self.inner.open_datagrams(ctx)
    }
}

#[tokio::test]
async fn host_name_goes_to_the_detour_without_bootstrap() {
    let server = TestServer::start().await;
    server.behavior.set("a.test", Reply::ips(&["192.0.2.9"]));
    let proxy = Arc::new(Proxy {
        to: server.addr,
        inner: CountingDialer::new(),
    });
    let factory = rivulet_dns::Factory::new("tcp").unwrap();
    let validated = rivulet_core::component::SettingsFactory::validate(
        &factory,
        &json!({"server": "dns.proxied.test", "port": 5353}),
    )
    .unwrap();
    let ctx = rivulet_dns::ServerContext::new(
        tag("remote"),
        Some(tag("proxy")),
        build_context(proxy.clone()),
        Cache::default(),
    );
    let tcp = rivulet_dns::ServerFactory::build(&factory, &validated, ctx).unwrap();
    assert_eq!(ips(&tcp, "a.test").await, [ip("192.0.2.9")]);
    // The proxy received the host name; nothing resolved it locally.
    let first = proxy.inner.targets.lock().unwrap()[0].clone();
    assert_eq!(
        first,
        Target::Domain(
            rivulet_core::addr::DomainName::new("dns.proxied.test").unwrap(),
            5353
        )
    );
    // A bootstrap is only for servers without a detour.
    let validated = rivulet_core::component::SettingsFactory::validate(
        &factory,
        &json!({"server": "dns.proxied.test", "bootstrap": ["192.0.2.1"]}),
    )
    .unwrap();
    let ctx = rivulet_dns::ServerContext::new(
        tag("remote"),
        Some(tag("proxy")),
        build_context(proxy.clone()),
        Cache::default(),
    );
    let e = rivulet_dns::ServerFactory::build(&factory, &validated, ctx)
        .err()
        .unwrap();
    assert!(e.to_string().contains("detour"), "{e}");
}

/// MagicDNS names that answer `peer.ts.test`, route `corp.test` to a
/// server inside the tailnet (reached through `tailnet`) and default to a
/// server outside it.
struct Tailnet {
    corp: SocketAddr,
    default: SocketAddr,
    tailnet: Arc<dyn Dialer>,
}
impl rivulet_core::component::NameService for Tailnet {
    fn lookup(
        &self,
        name: &rivulet_core::addr::DomainName,
        _: bool,
    ) -> rivulet_core::component::NameLookup {
        use rivulet_core::component::NameLookup;
        match name.as_str() {
            "peer.ts.test" => NameLookup::Found {
                name: name.clone(),
                addresses: vec![ip("100.64.0.2")],
            },
            n if n.ends_with(".ts.test") => NameLookup::NotFound,
            _ => NameLookup::NotOwned,
        }
    }
    fn reverse(&self, _: IpAddr) -> Option<rivulet_core::addr::DomainName> {
        None
    }
    fn owns(&self, name: &rivulet_core::addr::DomainName) -> bool {
        name.as_str().ends_with(".ts.test")
    }
    fn forward(
        &self,
        name: &rivulet_core::addr::DomainName,
        defaults: bool,
    ) -> Vec<rivulet_core::component::ForwardServer> {
        let server = |addr: SocketAddr, dialer: Option<Arc<dyn Dialer>>| {
            rivulet_core::component::ForwardServer {
                address: addr.to_string(),
                bootstrap: Vec::new(),
                dialer,
            }
        };
        if name.as_str().ends_with("corp.test") {
            vec![server(self.corp, Some(self.tailnet.clone()))]
        } else if defaults {
            vec![server(self.default, None)]
        } else {
            Vec::new()
        }
    }
}

#[tokio::test]
async fn tailscale_forwards_split_dns_and_defaults() {
    let corp = TestServer::start().await;
    corp.behavior.set("db.corp.test", Reply::ips(&["10.0.0.7"]));
    let outside = TestServer::start().await;
    outside
        .behavior
        .set("example.test", Reply::ips(&["192.0.2.80"]));
    let (tailnet, own) = (CountingDialer::new(), CountingDialer::new());
    let names: Arc<dyn rivulet_core::component::NameService> = Arc::new(Tailnet {
        corp: corp.addr,
        default: outside.addr,
        tailnet: tailnet.clone(),
    });
    let server = |defaults: bool| {
        let factory = rivulet_dns::Factory::new("tailscale").unwrap();
        let validated = rivulet_core::component::SettingsFactory::validate(
            &factory,
            &json!({"endpoint": "ts", "accept_default_resolvers": defaults}),
        )
        .unwrap();
        let ctx = rivulet_dns::ServerContext::new(
            tag("magic"),
            None,
            build_context(own.clone()),
            Cache::default(),
        )
        .with_names([(tag("ts"), names.clone())].into_iter().collect());
        rivulet_dns::ServerFactory::build(&factory, &validated, ctx).unwrap()
    };
    let magic = server(false);
    assert_eq!(ips(&magic, "peer.ts.test").await, [ip("100.64.0.2")]);
    assert_eq!(ips(&magic, "db.corp.test").await, [ip("10.0.0.7")]);
    assert_eq!(
        tailnet.datagrams.load(Ordering::SeqCst),
        1,
        "through the tailnet"
    );
    assert_eq!(own.datagrams.load(Ordering::SeqCst), 0);
    // Without default resolvers, other names are not the server's.
    let m = magic.exchange(&a("example.test")).await.result.unwrap();
    assert_eq!(m.metadata.response_code, ResponseCode::NXDomain);
    assert_eq!(outside.behavior.queries(), 0);
    let claims = magic.claims().unwrap();
    let domain = |n: &str| rivulet_core::addr::DomainName::new(n).unwrap();
    assert!(
        claims.claims_domain(&domain("db.corp.test")) && claims.claims_domain(&domain("x.ts.test"))
    );
    assert!(!claims.claims_domain(&domain("example.test")));

    let everything = server(true);
    assert_eq!(ips(&everything, "example.test").await, [ip("192.0.2.80")]);
    assert_eq!(
        own.datagrams.load(Ordering::SeqCst),
        1,
        "through the server's own dialer"
    );
    let m = everything
        .exchange(&a("gone.ts.test"))
        .await
        .result
        .unwrap();
    assert_eq!(
        m.metadata.response_code,
        ResponseCode::NXDomain,
        "MagicDNS's own zone"
    );
}

/// The exit node's peerAPI DNS: one plain HTTP/1.1 connection carries query
/// after query; one the server let go is replaced.
#[tokio::test]
async fn plain_doh_keeps_its_connection() {
    struct Exit {
        url: String,
        dialer: Arc<dyn Dialer>,
    }
    impl rivulet_core::component::NameService for Exit {
        fn lookup(
            &self,
            _: &rivulet_core::addr::DomainName,
            _: bool,
        ) -> rivulet_core::component::NameLookup {
            rivulet_core::component::NameLookup::NotOwned
        }
        fn reverse(&self, _: IpAddr) -> Option<rivulet_core::addr::DomainName> {
            None
        }
        fn owns(&self, _: &rivulet_core::addr::DomainName) -> bool {
            false
        }
        fn forward(
            &self,
            _: &rivulet_core::addr::DomainName,
            _: bool,
        ) -> Vec<rivulet_core::component::ForwardServer> {
            vec![rivulet_core::component::ForwardServer {
                address: self.url.clone(),
                bootstrap: Vec::new(),
                dialer: Some(self.dialer.clone()),
            }]
        }
    }
    for hang_up in [false, true] {
        let behavior = Arc::new(Behavior::default());
        behavior.set("one.test", Reply::ips(&["192.0.2.1"]));
        behavior.set("two.test", Reply::ips(&["192.0.2.2"]));
        let addr = start_plain_doh(behavior.clone(), hang_up).await;
        let tailnet = CountingDialer::new();
        let names: Arc<dyn rivulet_core::component::NameService> = Arc::new(Exit {
            url: format!("http://{addr}/dns-query"),
            dialer: tailnet.clone(),
        });
        let factory = rivulet_dns::Factory::new("tailscale").unwrap();
        let validated = rivulet_core::component::SettingsFactory::validate(
            &factory,
            &json!({"endpoint": "ts", "accept_default_resolvers": true}),
        )
        .unwrap();
        let ctx = rivulet_dns::ServerContext::new(
            tag("magic"),
            None,
            build_context(CountingDialer::new()),
            Cache::default(),
        )
        .with_names([(tag("ts"), names)].into_iter().collect());
        let server = rivulet_dns::ServerFactory::build(&factory, &validated, ctx).unwrap();
        assert_eq!(ips(&server, "one.test").await, [ip("192.0.2.1")]);
        assert_eq!(ips(&server, "two.test").await, [ip("192.0.2.2")]);
        let connections = behavior.tcp_connections.load(Ordering::SeqCst);
        assert_eq!(
            connections,
            if hang_up { 2 } else { 1 },
            "hang_up={hang_up}"
        );
        assert_eq!(tailnet.connects.load(Ordering::SeqCst), connections);
    }
}

#[tokio::test]
async fn platform_records_are_assembled_cached_and_checked_before_delivery() {
    use rivulet_core::{component::BoxFuture, error::FlowError};
    use rivulet_dns::{CacheStatus, PlatformAnswer, PlatformRecord};
    use std::sync::atomic::AtomicU32;
    struct Platform(AtomicU32);
    impl SystemSource for Platform {
        fn nameservers(&self) -> io::Result<Vec<SocketAddr>> {
            Ok(Vec::new())
        }
        fn lookup<'a>(
            &'a self,
            q: &'a Question,
        ) -> Option<BoxFuture<'a, Result<PlatformAnswer, FlowError>>> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Some(Box::pin(async move {
                let owner = q.name().to_ascii();
                Ok(match owner.as_str() {
                    "missing.test." => PlatformAnswer::NameError,
                    "empty.test." => PlatformAnswer::Records(Vec::new()),
                    _ => {
                        let ip = if owner == "loop.test." {
                            [172, 19, 0, 2]
                        } else {
                            [192, 0, 2, 11]
                        };
                        PlatformAnswer::Records(vec![PlatformRecord {
                            name: owner,
                            kind: 1,
                            ttl: 90,
                            data: ip.to_vec(),
                        }])
                    }
                })
            }))
        }
    }
    let source = Arc::new(Platform(AtomicU32::new(0)));
    let factory = rivulet_dns::Factory::system(source.clone());
    let settings =
        rivulet_core::component::SettingsFactory::validate(&factory, &json!({})).unwrap();
    let cache = Cache::default();
    let mut ctx = rivulet_dns::ServerContext::new(
        tag("system"),
        None,
        build_context(CountingDialer::new()),
        cache.clone(),
    );
    ctx.platform_dns_guard = Some(Arc::new(|ip| ip == IpAddr::from([172, 19, 0, 2])));
    let upstream = rivulet_dns::ServerFactory::build(&factory, &settings, ctx).unwrap();
    let answer = cache.query(&upstream, &a("ok.test")).await.unwrap().message;
    assert_eq!(addresses(&answer), [ip("192.0.2.11")]);
    assert_eq!(answer.answers[0].ttl, 90);
    assert_eq!(answer.queries[0].name(), a("ok.test").name());
    assert_eq!(
        cache.query(&upstream, &a("ok.test")).await.unwrap().status,
        CacheStatus::Hit
    );
    assert_eq!(source.0.load(Ordering::Relaxed), 1);
    for (name, code) in [
        ("missing.test", ResponseCode::NXDomain),
        ("empty.test", ResponseCode::NoError),
    ] {
        let reply = cache.query(&upstream, &a(name)).await.unwrap().message;
        assert_eq!(reply.metadata.response_code, code);
        assert!(reply.answers.is_empty());
    }
    for _ in 0..2 {
        let failure = cache.query(&upstream, &a("loop.test")).await.unwrap_err();
        assert_eq!(
            failure.reason().unwrap().code.as_str(),
            "dns.system_resolver_self_answer"
        );
    }
    assert_eq!(
        source.0.load(Ordering::Relaxed),
        5,
        "loop must never enter the cache"
    );
}
