use rivulet_core::{
    addr::{DomainName, Target},
    buf::{AllocHint, BufPool},
    cancel::CancellationToken,
    component::{BoxFuture, Dialer, ResolveStrategy, Resolver},
    datagram::Datagram,
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, Network},
    generation::Generation,
    tag::Tag,
};
use rivulet_transport::{DialOptions, EgressPolicy, SystemDialer, tls};
use std::{
    future::poll_fn,
    net::{IpAddr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, UdpSocket},
};

#[derive(Default)]
struct LocalResolver(AtomicUsize);
impl Resolver for LocalResolver {
    fn resolve<'a>(
        &'a self,
        name: &'a DomainName,
        strategy: ResolveStrategy,
    ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
        assert_eq!(name.as_str(), "loop.test");
        assert_eq!(strategy, ResolveStrategy::PreferIpv4);
        self.0.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(vec![[127, 0, 0, 1].into()]) })
    }
}

fn context(net: Network, target: Target) -> FlowContext {
    FlowContext::new(
        net,
        Tag::new("test").unwrap(),
        "127.0.0.1:0".parse().unwrap(),
        target,
        Generation(0),
    )
}
fn domain(port: u16) -> Target {
    Target::Domain(DomainName::new("loop.test").unwrap(), port)
}
fn dialer(resolver: Arc<dyn Resolver>, egress: EgressPolicy, pool: &BufPool) -> SystemDialer {
    SystemDialer::new(
        resolver,
        pool.clone(),
        CancellationToken::new(),
        DialOptions {
            strategy: ResolveStrategy::PreferIpv4,
            egress,
            ..Default::default()
        },
    )
}
fn interface() -> String {
    #[cfg(windows)]
    return rivulet_windows::net::name_of(1).unwrap();
    #[cfg(target_os = "macos")]
    return "lo0".to_owned();
    #[cfg(target_os = "linux")]
    return "lo".to_owned();
}
#[tokio::test]
async fn tcp_backpressure_half_close_and_reply() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = domain(listener.local_addr().unwrap().port());
    let ctx = context(Network::Tcp, target.clone());
    let hooks = Arc::new(AtomicUsize::new(0));
    let hook = hooks.clone();
    let egress = EgressPolicy {
        interface: Some(interface()),
        send_buffer: Some(4096),
        protect: Some(Arc::new(move |_| {
            hook.fetch_add(1, Ordering::Relaxed);
            Ok(())
        })),
        ..Default::default()
    };
    // Room for one TCP read (64 KiB), so reads come from the pool.
    let pool = BufPool::new(64 * 1024);
    let dial = dialer(Arc::new(LocalResolver::default()), egress, &pool);
    let mut stream = dial.connect(&ctx, &target).await.unwrap();
    assert_eq!(hooks.load(Ordering::Relaxed), 1);
    let (mut peer, from) = listener.accept().await.unwrap();
    assert_eq!(
        stream.send.local_addr(),
        Some(from),
        "reports the socket address"
    );
    let payload: Vec<u8> = (0..4 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
    // The first chunk already waits for the peer, except on Windows, which
    // takes a whole send of any size into an empty buffer.
    let mut chunks = 0;
    loop {
        let mut chunk = pool.allocate(0, payload.len(), 0);
        chunk.append(&payload);
        poll_fn(|cx| stream.send.as_mut().poll_ready(cx))
            .await
            .unwrap();
        stream.send.as_mut().start_send(chunk).unwrap();
        chunks += 1;
        let mut noop = std::task::Context::from_waker(std::task::Waker::noop());
        if stream.send.as_mut().poll_ready(&mut noop).is_pending() {
            break;
        }
        assert!(cfg!(windows) && chunks < 4, "no backpressure");
    }
    let payload = payload.repeat(chunks);
    let server = async {
        let mut received = Vec::new();
        peer.read_to_end(&mut received).await.unwrap();
        assert_eq!(received, payload);
        peer.write_all(b"reply").await.unwrap();
        peer.shutdown().await.unwrap();
    };
    let client = async {
        poll_fn(|cx| stream.send.as_mut().poll_close(cx))
            .await
            .unwrap();
        let mut reply = Vec::new();
        while let Some(buf) = poll_fn(|cx| stream.recv.as_mut().poll_recv(cx))
            .await
            .unwrap()
        {
            assert!(pool.stats().used > 0);
            reply.extend_from_slice(buf.as_slice());
        }
        assert_eq!(reply, b"reply");
    };
    tokio::join!(client, server);
}
#[tokio::test]
async fn tcp_reads_reserve_hinted_space() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = Target::Socket(listener.local_addr().unwrap());
    let ctx = context(Network::Tcp, target.clone());
    let pool = BufPool::new(1 << 20);
    let dial = dialer(
        Arc::new(LocalResolver::default()),
        Default::default(),
        &pool,
    );
    let mut stream = dial.connect(&ctx, &target).await.unwrap();
    let (mut peer, _) = listener.accept().await.unwrap();
    let mut read = async |stream: &mut rivulet_core::stream::Duplex, data: &[u8]| {
        peer.write_all(data).await.unwrap();
        let mut received = Vec::new();
        let mut bufs = Vec::new();
        while received.len() < data.len() {
            let buf = poll_fn(|cx| stream.recv.as_mut().poll_recv(cx))
                .await
                .unwrap()
                .unwrap();
            received.extend_from_slice(buf.as_slice());
            bufs.push(buf);
        }
        assert_eq!(received, data);
        bufs
    };
    // Without a hint, reads reserve no framing space.
    for buf in read(&mut stream, b"plain").await {
        assert_eq!(buf.headroom(), 0);
    }
    stream.recv.as_mut().set_alloc_hint(AllocHint::new(40, 24));
    let large: Vec<u8> = (0..64 * 1024).map(|i| (i % 253) as u8).collect();
    for mut buf in read(&mut stream, &large).await {
        assert!(buf.headroom() >= 40, "{buf:?}");
        assert!(buf.tailroom() >= 24, "{buf:?}");
        assert!(buf.prepend(&[0; 40]) && buf.append(&[0; 24]));
    }
}
#[tokio::test]
async fn udp_reads_reserve_hinted_space() {
    let pool = BufPool::new(1 << 20);
    let dial = dialer(
        Arc::new(LocalResolver::default()),
        Default::default(),
        &pool,
    );
    let ctx = context(Network::Udp, domain(80));
    let mut session = dial.open_datagrams(&ctx).await.unwrap();
    let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut payload = pool.allocate(0, 1, 0);
    payload.append(&[1]);
    poll_fn(|cx| session.send.as_mut().poll_ready(cx))
        .await
        .unwrap();
    session
        .send
        .as_mut()
        .start_send(Datagram {
            peer: Target::Socket(peer.local_addr().unwrap()),
            payload,
        })
        .unwrap();
    poll_fn(|cx| session.send.as_mut().poll_flush(cx))
        .await
        .unwrap();
    let (_, local) = peer.recv_from(&mut [0]).await.unwrap();
    let recv = async |session: &mut rivulet_core::datagram::DatagramSession, data: &[u8]| {
        peer.send_to(data, local).await.unwrap();
        let message = poll_fn(|cx| session.recv.as_mut().poll_recv(cx))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(message.payload.as_slice(), data);
        message.payload
    };
    assert_eq!(recv(&mut session, b"plain").await.headroom(), 0);
    session.recv.as_mut().set_alloc_hint(AllocHint::new(30, 18));
    let big = vec![7; 8000];
    let mut buf = recv(&mut session, &big).await;
    assert!(buf.headroom() >= 30 && buf.tailroom() >= 18, "{buf:?}");
    assert!(buf.prepend(&[0; 30]) && buf.append(&[0; 18]));
}
#[tokio::test]
async fn classifies_refused() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = Target::Socket(listener.local_addr().unwrap());
    drop(listener);
    let dial = dialer(
        Arc::new(LocalResolver::default()),
        Default::default(),
        &BufPool::new(0),
    );
    let err = dial
        .connect(&context(Network::Tcp, target.clone()), &target)
        .await
        .unwrap_err();
    assert_eq!(err.kind, FlowErrorKind::Refused);
}
#[tokio::test(start_paused = true)]
async fn udp_multiple_peers_cache_and_expiry() {
    let resolver = Arc::new(LocalResolver::default());
    let pool = BufPool::new(131072);
    let dial = dialer(
        resolver.clone(),
        EgressPolicy {
            interface: Some(interface()),
            ..Default::default()
        },
        &pool,
    );
    let ctx = context(Network::Udp, domain(80));
    let mut session = dial.open_datagrams(&ctx).await.unwrap();
    let a = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let b = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut source: Option<SocketAddr> = None;
    for (i, peer) in [&a, &b, &a].into_iter().enumerate() {
        if i == 2 {
            tokio::time::advance(Duration::from_secs(31)).await;
        }
        let addr = peer.local_addr().unwrap();
        let mut payload = pool.allocate(0, 1, 0);
        payload.append(&[i as u8]);
        poll_fn(|cx| session.send.as_mut().poll_ready(cx))
            .await
            .unwrap();
        session
            .send
            .as_mut()
            .start_send(Datagram {
                peer: domain(addr.port()),
                payload,
            })
            .unwrap();
        poll_fn(|cx| session.send.as_mut().poll_flush(cx))
            .await
            .unwrap();
        let mut byte = [0];
        let (n, from) = peer.recv_from(&mut byte).await.unwrap();
        assert_eq!((n, byte), (1, [i as u8]));
        assert_eq!(*source.get_or_insert(from), from);
        assert_eq!(
            resolver.0.load(Ordering::Relaxed),
            if i == 2 { 2 } else { 1 }
        );
        // A third-party sender may reply before the session has ever targeted it.
        b.send_to(&[], from).await.unwrap();
        let message = poll_fn(|cx| session.recv.as_mut().poll_recv(cx))
            .await
            .unwrap()
            .unwrap();
        assert!(message.payload.as_slice().is_empty());
        assert_eq!(message.peer, Target::Socket(b.local_addr().unwrap()));
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
async fn send_udp(
    session: &mut rivulet_core::datagram::DatagramSession,
    pool: &BufPool,
    to: &UdpSocket,
) -> SocketAddr {
    let mut payload = pool.allocate(0, 1, 0);
    payload.append(&[13]);
    poll_fn(|cx| session.send.as_mut().poll_ready(cx))
        .await
        .unwrap();
    session
        .send
        .as_mut()
        .start_send(Datagram {
            peer: Target::Socket(to.local_addr().unwrap()),
            payload,
        })
        .unwrap();
    poll_fn(|cx| session.send.as_mut().poll_flush(cx))
        .await
        .unwrap();
    let mut data = [0];
    let (n, local) = to.recv_from(&mut data).await.unwrap();
    assert_eq!((n, data), (1, [13]));
    local
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn counted_udp_dialer(pool: &BufPool) -> (SystemDialer, Arc<AtomicUsize>) {
    let hooks = Arc::new(AtomicUsize::new(0));
    let hook = hooks.clone();
    let egress = EgressPolicy {
        interface: Some(interface()),
        protect: Some(Arc::new(move |_| {
            hook.fetch_add(1, Ordering::Relaxed);
            Ok(())
        })),
        ..Default::default()
    };
    (
        dialer(Arc::new(LocalResolver::default()), egress, pool),
        hooks,
    )
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
async fn expire_udp_companion() {
    // Real loopback I/O can yield while the reactor waits for readiness.
    // Only fast-forward the idle interval, letting each 5 s tick run in order.
    tokio::time::pause();
    tokio::time::sleep(Duration::from_secs(12)).await;
    tokio::time::resume();
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn udp_sustained_peer_and_third_party_share_the_original_port() {
    let pool = BufPool::new(131072);
    let (dial, hooks) = counted_udp_dialer(&pool);
    let a = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let b = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let c = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let target = Target::Socket(a.local_addr().unwrap());
    let mut session = dial
        .open_datagrams(&context(Network::Udp, target))
        .await
        .unwrap();
    let base_hooks = hooks.load(Ordering::Relaxed);
    let local = send_udp(&mut session, &pool, &a).await;
    assert_eq!(hooks.load(Ordering::Relaxed), base_hooks);
    for (index, peer) in [&a, &b, &b].into_iter().enumerate() {
        if index != 0 {
            expire_udp_companion().await;
        }
        for _ in 0..70 {
            assert_eq!(send_udp(&mut session, &pool, peer).await, local);
        }
        assert_eq!(hooks.load(Ordering::Relaxed), base_hooks + index + 1);
        // Read both the exact-match reply and an unsolicited reply from a
        // third socket that the session has never targeted.
        for other in [peer, &c] {
            other.send_to(b"reply", local).await.unwrap();
            if index == 2 && std::ptr::eq(other, peer) {
                poll_fn(|cx| session.send.as_mut().poll_close(cx))
                    .await
                    .unwrap();
            }
            let datagram = poll_fn(|cx| session.recv.as_mut().poll_recv(cx))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(datagram.payload.as_slice(), b"reply");
            assert_eq!(datagram.peer, Target::Socket(other.local_addr().unwrap()));
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn udp_secondary_sends_and_idle_retirement_preserve_primary_replies() {
    let pool = BufPool::new(131072);
    let (dial, hooks) = counted_udp_dialer(&pool);
    let primary = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let secondary = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let primary_addr = Target::Socket(primary.local_addr().unwrap());
    let ctx = context(Network::Udp, primary_addr.clone());
    let mut session = dial.open_datagrams(&ctx).await.unwrap();
    let base_hooks = hooks.load(Ordering::Relaxed);
    let local = send_udp(&mut session, &pool, &primary).await;
    for _ in 0..70 {
        assert_eq!(send_udp(&mut session, &pool, &primary).await, local);
    }
    assert_eq!(hooks.load(Ordering::Relaxed), base_hooks + 1);
    tokio::task::yield_now().await;

    for sequence in 0..80 {
        assert_eq!(send_udp(&mut session, &pool, &primary).await, local);
        primary.send_to(&[sequence], local).await.unwrap();
        assert_eq!(send_udp(&mut session, &pool, &secondary).await, local);
        let reply = tokio::time::timeout(
            Duration::from_secs(1),
            poll_fn(|cx| session.recv.as_mut().poll_recv(cx)),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        assert_eq!(reply.peer, primary_addr);
        assert_eq!(reply.payload.as_slice(), &[sequence]);
    }
    assert_eq!(hooks.load(Ordering::Relaxed), base_hooks + 1);

    // Leave replies on the connected socket across both idle ticks.
    for sequence in 80..88 {
        primary.send_to(&[sequence], local).await.unwrap();
    }
    expire_udp_companion().await;
    primary.send_to(&[88], local).await.unwrap();
    let mut received = Vec::new();
    for _ in 80..89 {
        let reply = tokio::time::timeout(
            Duration::from_secs(1),
            poll_fn(|cx| session.recv.as_mut().poll_recv(cx)),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        assert_eq!(reply.peer, primary_addr);
        received.push(reply.payload.as_slice()[0]);
    }
    received.sort_unstable();
    assert_eq!(received, (80..89).collect::<Vec<u8>>());

    poll_fn(|cx| {
        assert!(session.recv.as_mut().poll_recv(cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    for _ in 0..70 {
        assert_eq!(send_udp(&mut session, &pool, &secondary).await, local);
    }
    assert_eq!(hooks.load(Ordering::Relaxed), base_hooks + 2);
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
#[tokio::test]
async fn layered_tls() {
    use rivulet_tls::{ChromeProfile, ClientConfig, ServerConfig, ServerName};
    let (cert, key) = tls_identity();
    let server = ServerConfig::builder(&cert, &key)
        .alpn(&[b"h2"])
        .build()
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = Target::Socket(listener.local_addr().unwrap());
    let pool = BufPool::new(65536);
    let dial = dialer(
        Arc::new(LocalResolver::default()),
        Default::default(),
        &pool,
    );
    for trusted in [true, false] {
        let mut builder = ClientConfig::builder(ChromeProfile::v154());
        if trusted {
            builder = builder.add_ca_pem(&cert).unwrap();
        }
        let config = builder.build().unwrap();
        let stream = dial
            .connect(&context(Network::Tcp, target.clone()), &target)
            .await
            .unwrap();
        let (peer, from) = listener.accept().await.unwrap();
        let name = ServerName::Dns("loop.test".to_owned());
        let (client, server) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                tls::connect(stream, &config, &name, pool.clone()),
                server.accept(peer)
            )
        })
        .await
        .expect("handshake stalled");
        if !trusted {
            assert_eq!(client.unwrap_err().kind, FlowErrorKind::Certificate);
            continue;
        }
        let (stream, info) = client.unwrap();
        assert_eq!(stream.send.local_addr(), Some(from), "passed up from TCP");
        assert_eq!(info.alpn.as_deref(), Some(b"h2".as_slice()));
        assert!(info.cipher.is_some());
        let mut client = rivulet_core::compat::into_tokio(stream, pool.clone());
        let mut peer = server.unwrap();
        client.write_all(b"ping").await.unwrap();
        client.flush().await.unwrap();
        let mut msg = [0; 4];
        peer.read_exact(&mut msg).await.unwrap();
        assert_eq!(&msg, b"ping");
        peer.write_all(b"pong").await.unwrap();
        peer.flush().await.unwrap();
        client.read_exact(&mut msg).await.unwrap();
        assert_eq!(&msg, b"pong");
    }
}

#[tokio::test(start_paused = true)]
async fn overall_timeout_includes_resolution() {
    struct Never;
    impl Resolver for Never {
        fn resolve<'a>(
            &'a self,
            _: &'a DomainName,
            _: ResolveStrategy,
        ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
            Box::pin(std::future::pending())
        }
    }
    let opts = DialOptions::default();
    let deadline = opts.overall_timeout;
    let dial = SystemDialer::new(
        Arc::new(Never),
        BufPool::new(0),
        CancellationToken::new(),
        opts,
    );
    let target = domain(443);
    let start = tokio::time::Instant::now();
    assert_eq!(
        dial.connect(&context(Network::Tcp, target.clone()), &target)
            .await
            .unwrap_err()
            .kind,
        FlowErrorKind::Timeout
    );
    assert_eq!(start.elapsed(), deadline);
}

/// A name that does not exist: the dial fails in resolution, which the
/// flow never reached.
#[tokio::test]
async fn a_failed_resolution_does_not_count_as_resolved() {
    struct Missing;
    impl Resolver for Missing {
        fn resolve<'a>(
            &'a self,
            _: &'a DomainName,
            _: ResolveStrategy,
        ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
            Box::pin(async {
                tokio::time::sleep(Duration::from_millis(5)).await;
                Err(FlowError::new(FlowErrorKind::Dns, "no such name"))
            })
        }
    }
    #[derive(Default)]
    struct Reached(std::sync::Mutex<Vec<rivulet_core::flow::Milestone>>);
    impl rivulet_core::flow::TimingObserver for Reached {
        fn reached(&self, milestone: rivulet_core::flow::Milestone) {
            self.0.lock().unwrap().push(milestone);
        }
        fn reused(&self, _: Option<Duration>) {}
        fn node_rtt(&self, _: Duration) {}
    }
    let dial = SystemDialer::new(
        Arc::new(Missing),
        BufPool::new(0),
        CancellationToken::new(),
        DialOptions::default(),
    );
    let reached = Arc::new(Reached::default());
    let observer: Arc<dyn rivulet_core::flow::TimingObserver> = reached.clone();
    let target = domain(443);
    let mut ctx = context(Network::Tcp, target.clone());
    ctx.timing = Some(Arc::downgrade(&observer));
    let error = dial.connect(&ctx, &target).await.unwrap_err();
    assert_eq!(error.kind, FlowErrorKind::Dns, "{error}");
    assert_eq!(
        *reached.0.lock().unwrap(),
        [rivulet_core::flow::Milestone::Resolving]
    );
}

#[tokio::test]
async fn udp_ipv6_and_policy_failure() {
    let pool = BufPool::new(65536);
    let ctx = context(Network::Udp, domain(9));
    let resolver = Arc::new(LocalResolver::default());
    let dial = dialer(
        resolver.clone(),
        EgressPolicy {
            interface: Some(interface()),
            ..Default::default()
        },
        &pool,
    );
    let mut session = dial.open_datagrams(&ctx).await.unwrap();
    let peer = UdpSocket::bind("[::1]:0").await.unwrap();
    let peer_addr = peer.local_addr().unwrap();
    poll_fn(|cx| session.send.as_mut().poll_ready(cx))
        .await
        .unwrap();
    session
        .send
        .as_mut()
        .start_send(Datagram {
            peer: Target::Socket(peer_addr),
            payload: pool.allocate(0, 0, 0),
        })
        .unwrap();
    poll_fn(|cx| session.send.as_mut().poll_close(cx))
        .await
        .unwrap();
    let (_, source) = peer.recv_from(&mut [0]).await.unwrap();
    peer.send_to(b"v6", source).await.unwrap();
    let msg = poll_fn(|cx| session.recv.as_mut().poll_recv(cx))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(msg.peer, Target::Socket(peer_addr));
    assert_eq!(msg.payload.as_slice(), b"v6");

    let refused = dialer(
        resolver,
        EgressPolicy {
            protect: Some(Arc::new(|_| {
                Err(std::io::Error::from_raw_os_error(libc::EAFNOSUPPORT))
            })),
            ..Default::default()
        },
        &pool,
    );
    let err = refused.open_datagrams(&ctx).await.unwrap_err();
    let cause = std::error::Error::source(&err)
        .unwrap()
        .downcast_ref::<std::io::Error>()
        .unwrap();
    assert_eq!(cause.raw_os_error(), Some(libc::EAFNOSUPPORT));
}

/// How the peer sees a dialed stream end when the halves are dropped.
async fn peer_view_of_drop(close_first: bool) -> std::io::Result<Vec<u8>> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = domain(listener.local_addr().unwrap().port());
    let ctx = context(Network::Tcp, target.clone());
    let pool = BufPool::new(1 << 20);
    let dial = dialer(
        Arc::new(LocalResolver::default()),
        EgressPolicy::default(),
        &pool,
    );
    let mut stream = dial.connect(&ctx, &target).await.unwrap();
    let (mut peer, _) = listener.accept().await.unwrap();
    let mut chunk = pool.allocate(0, 4, 0);
    chunk.append(b"part");
    poll_fn(|cx| stream.send.as_mut().poll_ready(cx))
        .await
        .unwrap();
    stream.send.as_mut().start_send(chunk).unwrap();
    if close_first {
        poll_fn(|cx| stream.send.as_mut().poll_close(cx))
            .await
            .unwrap();
    } else {
        poll_fn(|cx| stream.send.as_mut().poll_flush(cx))
            .await
            .unwrap();
    }
    drop(stream);
    let mut got = Vec::new();
    peer.read_to_end(&mut got).await.map(|_| got)
}

#[tokio::test]
async fn dropping_an_unclosed_send_half_aborts() {
    let err = peer_view_of_drop(false)
        .await
        .expect_err("a stream cut short must not end in a FIN");
    assert_eq!(err.kind(), std::io::ErrorKind::ConnectionReset);
    // After poll_close, dropping is an orderly close.
    assert_eq!(peer_view_of_drop(true).await.unwrap(), b"part");
}

/// A TCP attempt is told when it starts, whatever comes of it (a client may
/// give up long before it fails), a datagram only when the system refuses it.
#[tokio::test]
async fn the_reach_hook_hears_of_attempts_and_refused_datagrams() {
    let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = heard.clone();
    let egress = EgressPolicy {
        reach: Some(Arc::new(move |addr| sink.lock().unwrap().push(addr))),
        ..Default::default()
    };
    let pool = BufPool::new(1 << 20);
    let dial = dialer(Arc::new(LocalResolver::default()), egress, &pool);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ctx = context(Network::Tcp, Target::Socket(addr));
    dial.connect(&ctx, &Target::Socket(addr)).await.unwrap();
    drop(listener);
    assert!(dial.connect(&ctx, &Target::Socket(addr)).await.is_err());
    assert_eq!(std::mem::take(&mut *heard.lock().unwrap()), [addr, addr]);

    let peer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let peer = peer.local_addr().unwrap();
    let ctx = context(Network::Udp, Target::Socket(peer));
    let mut session = dial.open_datagrams(&ctx).await.unwrap();
    // Without SO_BROADCAST the system refuses the second one.
    let broadcast: SocketAddr = "255.255.255.255:9".parse().unwrap();
    for (to, sent) in [(peer, true), (broadcast, false)] {
        let mut payload = pool.allocate(0, 1, 0);
        payload.append(b"x");
        session
            .send
            .as_mut()
            .start_send(Datagram {
                peer: Target::Socket(to),
                payload,
            })
            .unwrap();
        let result = poll_fn(|cx| session.send.as_mut().poll_ready(cx)).await;
        assert!(result.is_ok() || !sent, "{to}: {result:?}");
    }
    assert_eq!(*heard.lock().unwrap(), [broadcast]);
}
