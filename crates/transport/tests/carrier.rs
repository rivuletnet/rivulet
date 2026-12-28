//! Carrier assembly: dial with staggered attempts, TLS with the ALPN the
//! assembly asks for, layers over the result, and the settings checks.
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    cancel::CancellationToken,
    compat,
    component::{
        BoxFuture, BuildContext, Capabilities, Dialer, ResolveStrategy, Resolver, UdpSupport,
    },
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::FlowContext,
    stream::Duplex,
    tag::Tag,
};
use rivulet_transport::{
    DialOptions, SystemDialer,
    carrier::{
        self, ATTEMPT_DELAY, Assembly, Base, Carrier, CarrierConnector, CarrierInfo, Layered,
        Server, StreamLayer,
    },
    settings::{Tls, Transport, tls::Requirement},
};
use serde_json::json;
use std::{
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    time::Instant,
};

struct Fixed(Vec<IpAddr>);
impl Resolver for Fixed {
    fn resolve<'a>(
        &'a self,
        name: &'a DomainName,
        _: ResolveStrategy,
    ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
        assert_eq!(name.as_str(), "loop.test");
        let addrs = self.0.clone();
        Box::pin(async move { Ok(addrs) })
    }
}

fn tls_identity() -> (Vec<u8>, Vec<u8>) {
    use boring::{
        asn1::Asn1Time,
        bn::BigNum,
        ec::{EcGroup, EcKey},
        hash::MessageDigest,
        nid::Nid,
        pkey::PKey,
        x509::{X509, X509Name, extension::SubjectAlternativeName},
    };
    let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
    let key = PKey::from_ec_key(EcKey::generate(&group).unwrap()).unwrap();
    let mut subject = X509Name::builder().unwrap();
    subject.append_entry_by_text("CN", "loop.test").unwrap();
    let subject = subject.build();
    let mut cert = X509::builder().unwrap();
    cert.set_version(2).unwrap();
    cert.set_serial_number(&BigNum::from_u32(1).unwrap().to_asn1_integer().unwrap())
        .unwrap();
    cert.set_subject_name(&subject).unwrap();
    cert.set_issuer_name(&subject).unwrap();
    cert.set_pubkey(&key).unwrap();
    cert.set_not_before(&Asn1Time::from_unix(1).unwrap())
        .unwrap();
    cert.set_not_after(&Asn1Time::days_from_now(1).unwrap())
        .unwrap();
    cert.append_extension(
        &SubjectAlternativeName::new()
            .dns("loop.test")
            .build(&cert.x509v3_context(None, None))
            .unwrap(),
    )
    .unwrap();
    cert.sign(&key, MessageDigest::sha256()).unwrap();
    (
        cert.build().to_pem().unwrap(),
        key.private_key_to_pem_pkcs8().unwrap(),
    )
}

fn context(dialer: Arc<dyn Dialer>, resolver: Arc<dyn Resolver>, pool: &BufPool) -> BuildContext {
    BuildContext::new(dialer, resolver, pool.clone(), CancellationToken::new())
}

fn tls(value: serde_json::Value) -> Tls {
    let mut errors = Vec::new();
    let tls = Tls::parse(Some(&value), "/tls", Requirement::Optional, &mut errors).unwrap();
    assert!(errors.is_empty());
    tls
}

#[tokio::test]
async fn tls_carrier_with_the_assembly_alpn() {
    let (cert, key) = tls_identity();
    let server = rivulet_tls::ServerConfig::builder(&cert, &key)
        .alpn(&[b"x-test", b"h2"])
        .build()
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let pool = BufPool::new(1 << 20);
    let resolver: Arc<dyn Resolver> = Arc::new(Fixed(vec![[127, 0, 0, 1].into()]));
    let dialer = Arc::new(SystemDialer::new(
        resolver.clone(),
        pool.clone(),
        CancellationToken::new(),
        DialOptions::default(),
    ));
    let ctx = context(dialer, resolver, &pool);
    let settings = tls(json!({"enabled": true}));
    let pem = String::from_utf8(cert.clone()).unwrap();
    let settings = Tls {
        certificate_pem: Some(pem.into_bytes()),
        ..settings
    };
    let extra = settings.certificates(None, "tls.certificate_path").unwrap();
    let server_addr = Server::parse("loop.test", port).unwrap();
    let flow = server_addr.flow(Tag::new("test").unwrap());
    let connector = carrier::assemble(
        Assembly {
            server: server_addr,
            tls: Some(&settings),
            extra_ca: extra.as_deref(),
            alpn: &[b"x-test"],
            transport: None,
        },
        &ctx,
    )
    .unwrap();
    assert_eq!(
        connector.info(),
        CarrierInfo {
            multiplexed: false,
            half_close: true
        }
    );
    let accept = async {
        let (tcp, from) = listener.accept().await.unwrap();
        (server.accept(tcp).await.unwrap(), from)
    };
    let (carrier, (mut peer, from)) = tokio::join!(connector.connect(&flow), accept);
    let carrier = carrier.unwrap();
    assert_eq!(carrier.alpn.as_deref(), Some(b"x-test".as_slice()));
    assert_eq!(carrier.local_addr, Some(from));
    let mut io = compat::into_tokio(carrier.stream, pool.clone());
    io.write_all(b"ping").await.unwrap();
    io.flush().await.unwrap();
    let mut buf = [0; 4];
    peer.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"ping");
}

/// Connects to the addresses that are listed as working, never to others.
struct Scripted {
    working: Vec<SocketAddr>,
    refused: Vec<SocketAddr>,
    attempts: Mutex<Vec<(SocketAddr, Instant)>>,
}
impl Dialer for Scripted {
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
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        let Target::Socket(addr) = target else {
            panic!("dials addresses")
        };
        self.attempts.lock().unwrap().push((*addr, Instant::now()));
        let (working, refused) = (self.working.contains(addr), self.refused.contains(addr));
        Box::pin(async move {
            if working {
                let (io, _peer) = tokio::io::duplex(64);
                std::mem::forget(_peer);
                Ok(compat::from_tokio(io, BufPool::new(1024)))
            } else if refused {
                Err(FlowError::new(FlowErrorKind::Refused, "refused"))
            } else {
                std::future::pending().await
            }
        })
    }
    fn open_datagrams<'a>(
        &'a self,
        _: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        unreachable!()
    }
}

#[tokio::test(start_paused = true)]
async fn staggered_attempts() {
    let a: SocketAddr = "192.0.2.1:443".parse().unwrap();
    let b: SocketAddr = "192.0.2.2:443".parse().unwrap();
    let resolver: Arc<dyn Resolver> = Arc::new(Fixed(vec![a.ip(), b.ip()]));
    let server = Server::parse("loop.test", 443).unwrap();
    let flow = server.flow(Tag::new("test").unwrap());
    // A silent first address: the second starts after the delay and wins.
    let silent = Arc::new(Scripted {
        working: vec![b],
        refused: vec![],
        attempts: Mutex::default(),
    });
    let dialer: Arc<dyn Dialer> = silent.clone();
    let start = Instant::now();
    carrier::dial(
        &dialer,
        &resolver,
        ResolveStrategy::PreferIpv4,
        &server,
        &flow,
    )
    .await
    .unwrap();
    let attempts = silent.attempts.lock().unwrap().clone();
    assert_eq!(attempts, [(a, start), (b, start + ATTEMPT_DELAY)]);
    // A refused first address: the second starts at once.
    let refusing = Arc::new(Scripted {
        working: vec![b],
        refused: vec![a],
        attempts: Mutex::default(),
    });
    let dialer: Arc<dyn Dialer> = refusing.clone();
    let start = Instant::now();
    carrier::dial(
        &dialer,
        &resolver,
        ResolveStrategy::PreferIpv4,
        &server,
        &flow,
    )
    .await
    .unwrap();
    assert_eq!(start.elapsed(), Duration::ZERO);
    // Every address refused: the last error.
    let none = Arc::new(Scripted {
        working: vec![],
        refused: vec![a, b],
        attempts: Mutex::default(),
    });
    let dialer: Arc<dyn Dialer> = none;
    let error = carrier::dial(
        &dialer,
        &resolver,
        ResolveStrategy::PreferIpv4,
        &server,
        &flow,
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind, FlowErrorKind::Refused);
}

#[tokio::test(start_paused = true)]
async fn silent_servers_get_new_attempts_until_one_answers() {
    let a: SocketAddr = "192.0.2.1:443".parse().unwrap();
    let silent = Arc::new(Scripted {
        working: vec![],
        refused: vec![],
        attempts: Mutex::default(),
    });
    let dialer: Arc<dyn Dialer> = silent.clone();
    let server = Server::parse("192.0.2.1", 443).unwrap();
    let flow = server.flow(Tag::new("test").unwrap());
    let start = Instant::now();
    let dialing = tokio::spawn(async move {
        carrier::connect_persistently(&dialer, &flow, &[Target::Socket(a)]).await
    });
    tokio::time::sleep(Duration::from_millis(5000)).await;
    let at: Vec<u128> = silent
        .attempts
        .lock()
        .unwrap()
        .iter()
        .map(|(addr, t)| {
            assert_eq!(*addr, a);
            (*t - start).as_millis()
        })
        .collect();
    // A backup after 250 ms, then one every 500 ms (older ones give way).
    assert_eq!(
        at,
        [0, 250, 750, 1250, 1750, 2250, 2750, 3250, 3750, 4250, 4750]
    );
    assert!(!dialing.is_finished());
    dialing.abort();
}

#[tokio::test(start_paused = true)]
async fn layers_wrap_the_base_and_cancellation_stops_dialing() {
    struct Tagging;
    impl StreamLayer for Tagging {
        fn info(&self, below: CarrierInfo) -> CarrierInfo {
            CarrierInfo {
                half_close: false,
                ..below
            }
        }
        fn wrap<'a>(&'a self, below: Carrier) -> BoxFuture<'a, Result<Carrier, FlowError>> {
            Box::pin(async move {
                Ok(Carrier {
                    alpn: Some(b"tagged".to_vec()),
                    info: self.info(below.info),
                    ..below
                })
            })
        }
    }
    let ip: IpAddr = "192.0.2.1".parse().unwrap();
    let server = Server::parse("192.0.2.1", 80).unwrap();
    let pool = BufPool::new(1024);
    let scripted: Arc<dyn Dialer> = Arc::new(Scripted {
        working: vec![SocketAddr::new(ip, 80)],
        refused: vec![],
        attempts: Mutex::default(),
    });
    let ctx = context(scripted, Arc::new(Fixed(vec![])), &pool);
    let flow = server.flow(Tag::new("test").unwrap());
    let layered = Layered::new(
        Arc::new(Base::new(server.clone(), None, &ctx)),
        Arc::new(Tagging),
    );
    assert!(!layered.info().half_close);
    let carrier = layered.connect(&flow).await.unwrap();
    assert_eq!(carrier.alpn.as_deref(), Some(b"tagged".as_slice()));
    assert!(!carrier.info.half_close);
    // A silent server and a closed component.
    let silent: Arc<dyn Dialer> = Arc::new(Scripted {
        working: vec![],
        refused: vec![],
        attempts: Mutex::default(),
    });
    let ctx = context(silent, Arc::new(Fixed(vec![])), &pool);
    let base = Base::new(server, None, &ctx);
    let connecting = base.connect(&flow);
    ctx.cancel.cancel();
    assert_eq!(connecting.await.unwrap_err().kind, FlowErrorKind::Cancelled);
}

#[test]
fn transports_are_checked_against_tls_and_availability() {
    let mut errors = Vec::new();
    let ws = Transport::parse(&json!({"type": "ws"}), "/transport", &mut errors).unwrap();
    let grpc = Transport::parse(&json!({"type": "grpc"}), "/transport", &mut errors).unwrap();
    let http = Transport::parse(&json!({"type": "http"}), "/transport", &mut errors).unwrap();
    assert!(errors.is_empty());
    assert!(carrier::check(None, None, "/transport").is_empty());
    assert!(carrier::check(None, Some(&ws), "/transport").is_empty());
    assert!(carrier::check(None, Some(&grpc), "/transport").is_empty());
    let errors = carrier::check(None, Some(&http), "/transport");
    assert_eq!(errors[0].path, "/transport");
    assert!(errors[0].message.contains("requires TLS"));
    let pool = BufPool::new(1024);
    let ctx = context(
        Arc::new(Scripted {
            working: vec![],
            refused: vec![],
            attempts: Mutex::default(),
        }),
        Arc::new(Fixed(vec![])),
        &pool,
    );
    let assembled = carrier::assemble(
        Assembly {
            server: Server::parse("192.0.2.1", 80).unwrap(),
            tls: None,
            extra_ca: None,
            alpn: &[],
            transport: Some(&grpc),
        },
        &ctx,
    );
    assert!(assembled.unwrap().info().multiplexed);
    let assembled = carrier::assemble(
        Assembly {
            server: Server::parse("192.0.2.1", 80).unwrap(),
            tls: None,
            extra_ca: None,
            alpn: &[],
            transport: Some(&ws),
        },
        &ctx,
    )
    .unwrap();
    assert!(!assembled.info().half_close);
}
