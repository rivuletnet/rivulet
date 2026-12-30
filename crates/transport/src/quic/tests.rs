use super::*;
use crate::{EgressPolicy, OwnProtocol, RuntimeEgress, RuntimeState, is_own, pool::Strategy};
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
use quinn::{ServerConfig, UdpPoller, crypto::rustls::QuicServerConfig, udp};
use rustls::{
    crypto::ring::{cipher_suite, default_provider},
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
};
use std::{
    io::IoSliceMut,
    num::NonZeroUsize,
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const HOST: &str = "quic.test";
const WAIT: Duration = Duration::from_secs(8);

fn addresses(n: usize) -> Vec<IpAddr> {
    (1..=n)
        .map(|i| IpAddr::from([192, 0, 2, i as u8]))
        .collect()
}

#[tokio::test(start_paused = true)]
async fn address_race_replaces_failures_immediately_and_stops_on_auth() {
    let ips = addresses(4);
    let start = tokio::time::Instant::now();
    let mut launched = Vec::new();
    let result = race_addresses(ips.clone(), "empty", |ip| {
        launched.push((ip, start.elapsed()));
        let index = launched.len();
        async move {
            match index {
                1 => Err(FlowError::new(FlowErrorKind::Protocol, "unreachable")),
                2 => std::future::pending().await,
                3 => Err(FlowError::new(FlowErrorKind::Auth, "denied")),
                _ => Ok(()),
            }
        }
    })
    .await;
    assert_eq!(result.unwrap_err().kind, FlowErrorKind::Auth);
    assert_eq!(
        launched,
        [
            (ips[0], Duration::ZERO),
            (ips[1], Duration::ZERO),
            (ips[2], ATTEMPT_DELAY)
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn address_race_bounds_pending_attempts_and_drops_losers() {
    let start = tokio::time::Instant::now();
    let release = ATTEMPT_DELAY * (MAX_ATTEMPTS as u32 + 2);
    let active = Arc::new(());
    let mut launched = Vec::new();
    let winner = race_addresses(addresses(MAX_ATTEMPTS + 2), "empty", |_| {
        assert!(Arc::strong_count(&active) <= MAX_ATTEMPTS);
        let lease = active.clone();
        launched.push(start.elapsed());
        let index = launched.len();
        async move {
            let _lease = lease;
            if index == 1 {
                tokio::time::sleep(release).await;
                Err(FlowError::new(FlowErrorKind::Timeout, "timed out"))
            } else if index <= MAX_ATTEMPTS {
                std::future::pending().await
            } else {
                Ok(index)
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(winner, MAX_ATTEMPTS + 1);
    for (index, &at) in launched[..MAX_ATTEMPTS].iter().enumerate() {
        assert_eq!(at, ATTEMPT_DELAY * index as u32);
    }
    assert_eq!(launched[MAX_ATTEMPTS], release);
    assert_eq!(Arc::strong_count(&active), 1);
}

fn key() -> PKey<Private> {
    let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap();
    PKey::from_ec_key(EcKey::generate(&group).unwrap()).unwrap()
}

fn certificate(key: &PKey<Private>, issuer: Option<(&X509, &PKey<Private>)>) -> X509 {
    let mut name = X509Name::builder().unwrap();
    name.append_entry_by_text(
        "CN",
        if issuer.is_none() {
            "QUIC Test CA"
        } else {
            HOST
        },
    )
    .unwrap();
    let name = name.build();
    let mut cert = X509::builder().unwrap();
    cert.set_version(2).unwrap();
    let serial = BigNum::from_u32(if issuer.is_none() { 1 } else { 2 }).unwrap();
    cert.set_serial_number(&serial.to_asn1_integer().unwrap())
        .unwrap();
    cert.set_subject_name(&name).unwrap();
    cert.set_issuer_name(issuer.map_or(&*name, |(ca, _)| ca.subject_name()))
        .unwrap();
    cert.set_pubkey(key).unwrap();
    cert.set_not_before(&Asn1Time::from_unix(1).unwrap())
        .unwrap();
    cert.set_not_after(&Asn1Time::days_from_now(1).unwrap())
        .unwrap();
    if let Some((ca, _)) = issuer {
        let san = SubjectAlternativeName::new()
            .dns(HOST)
            .ip("127.0.0.1")
            .build(&cert.x509v3_context(Some(ca), None))
            .unwrap();
        cert.append_extension(&san).unwrap();
    } else {
        cert.append_extension(&BasicConstraints::new().critical().ca().build().unwrap())
            .unwrap();
        cert.append_extension(&KeyUsage::new().critical().key_cert_sign().build().unwrap())
            .unwrap();
    }
    cert.sign(
        issuer.map_or(key, |(_, signer)| signer),
        MessageDigest::sha256(),
    )
    .unwrap();
    cert.build()
}

fn configs(
    allow_early: bool,
    suite: rustls::SupportedCipherSuite,
) -> (quic::ClientConfig, rustls::ServerConfig) {
    let (ca_key, leaf_key) = (key(), key());
    let ca = certificate(&ca_key, None);
    let leaf = certificate(&leaf_key, Some((&ca, &ca_key)));
    let client = quic::ClientConfig::builder(rivulet_tls::ChromeProfile::v154())
        .root_store(rivulet_tls::RootStore::from_pem(&ca.to_pem().unwrap()).unwrap())
        .enable_early_data(allow_early)
        .build()
        .unwrap();
    let mut provider = default_provider();
    provider.cipher_suites = vec![suite];
    let mut server = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(leaf.to_der().unwrap())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
                leaf_key.private_key_to_der_pkcs8().unwrap(),
            )),
        )
        .unwrap();
    server.alpn_protocols = vec![b"h3".to_vec()];
    server.max_early_data_size = u32::MAX;
    (client, server)
}

fn server_config(tls: rustls::ServerConfig) -> ServerConfig {
    let initial = cipher_suite::TLS13_AES_128_GCM_SHA256
        .tls13()
        .unwrap()
        .quic_suite()
        .unwrap();
    ServerConfig::with_crypto(Arc::new(
        QuicServerConfig::with_initial(Arc::new(tls), initial).unwrap(),
    ))
}

fn listen(tls: rustls::ServerConfig) -> (Endpoint, Peer) {
    let endpoint = Endpoint::server(server_config(tls), "127.0.0.1:0".parse().unwrap()).unwrap();
    let peer = Peer {
        address: endpoint.local_addr().unwrap(),
        name: ServerName::Dns(HOST.into()),
    };
    (endpoint, peer)
}

async fn accept(endpoint: &Endpoint) -> quinn::Connection {
    endpoint.accept().await.unwrap().await.unwrap()
}

fn handshake(connection: &quinn::Connection) -> Handshake {
    *connection.handshake_data().unwrap().downcast().unwrap()
}

async fn exchange(client: &quinn::Connection, server: &quinn::Connection, data: &[u8]) {
    let exchange = async {
        let (mut send, mut recv) = client.open_bi().await.unwrap();
        send.write_all(data).await.unwrap();
        send.finish().unwrap();
        assert_eq!(recv.read_to_end(data.len()).await.unwrap(), data);
    };
    let echo = async {
        let (mut send, mut recv) = server.accept_bi().await.unwrap();
        let got = recv.read_to_end(data.len()).await.unwrap();
        assert_eq!(got, data);
        send.write_all(&got).await.unwrap();
        send.finish().unwrap();
        // Keep the stream alive until the echo reached the client.
        assert!(send.stopped().await.unwrap().is_none());
    };
    tokio::join!(exchange, echo);
}

/// As without a route for a moment: an error would stop the connection.
#[tokio::test]
async fn a_packet_the_system_refuses_is_only_lost() {
    let target = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let to = target.local_addr().unwrap();
    let raw = EgressPolicy::default().bind_for_peer(to).unwrap().unwrap();
    // Nobody may send there without asking for it.
    let refused = SocketAddr::from(([255, 255, 255, 255], 9));
    let error = raw.socket.send_to(b"lost", refused).unwrap_err();
    assert_ne!(error.kind(), io::ErrorKind::WouldBlock);
    let socket = Arc::new(socket::Socket::new(raw, Arc::new(EgressPolicy::default())).unwrap());
    let mut poller = socket.clone().create_io_poller();
    for (destination, contents) in [(refused, b"lost"), (to, b"next")] {
        std::future::poll_fn(|cx| poller.as_mut().poll_writable(cx))
            .await
            .unwrap();
        let sent = socket.try_send(&udp::Transmit {
            destination,
            contents,
            ecn: None,
            segment_size: None,
            src_ip: None,
        });
        sent.unwrap();
    }
    let mut buffer = [0; 9];
    let received = tokio::time::timeout(WAIT, target.recv(&mut buffer)).await;
    assert_eq!(&buffer[..received.unwrap().unwrap()], b"next");
}

#[tokio::test]
async fn oversized_udp_packet_does_not_end_quic_socket_io() {
    tokio::time::timeout(WAIT, async {
        let target = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let destination = target.local_addr().unwrap();
        let raw = EgressPolicy::default()
            .bind_for_peer(destination)
            .unwrap()
            .unwrap();
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        raw.socket.connect(destination).unwrap();
        let socket = Arc::new(socket::Socket::new(raw, Arc::new(EgressPolicy::default())).unwrap());
        let mut poller = socket.clone().create_io_poller();
        let too_large = vec![0; 65536];
        for contents in [too_large.as_slice(), b"still writable"] {
            loop {
                std::future::poll_fn(|cx| poller.as_mut().poll_writable(cx))
                    .await
                    .unwrap();
                match socket.try_send(&udp::Transmit {
                    destination,
                    contents,
                    ecn: None,
                    segment_size: None,
                    src_ip: None,
                }) {
                    Ok(()) => break,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                    Err(error) => panic!("UDP socket failed: {error}"),
                }
            }
        }
        let mut buffer = [0; 30];
        let len = target.recv(&mut buffer).await.unwrap();
        assert_eq!(&buffer[..len], b"still writable");
    })
    .await
    .unwrap();
}

/// Every test here runs on one thread, so the sending task only runs while the
/// test waits.
#[cfg(not(target_os = "macos"))]
mod sending {
    use super::*;

    const LEN: usize = 100;

    struct Sender {
        socket: Arc<socket::Socket>,
        peer: tokio::net::UdpSocket,
        next: u8,
    }

    impl Sender {
        async fn new() -> Self {
            let peer = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let raw = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            let raw = rivulet_core::component::DirectSocket {
                socket: raw,
                guard: None,
            };
            let socket = socket::Socket::new(raw, Arc::new(EgressPolicy::default())).unwrap();
            let socket = Arc::new(socket);
            let mut poller = socket.clone().create_io_poller();
            std::future::poll_fn(|cx| poller.as_mut().poll_writable(cx))
                .await
                .unwrap();
            Self {
                socket,
                peer,
                next: 0,
            }
        }

        /// Sends `count` datagrams that carry their number.
        fn send(&mut self, count: usize) -> io::Result<()> {
            let mut contents = Vec::new();
            for i in 0..count {
                contents.extend([self.next.wrapping_add(i as u8); LEN]);
            }
            self.socket.try_send(&udp::Transmit {
                destination: self.peer.local_addr().unwrap(),
                ecn: None,
                contents: &contents,
                segment_size: (count > 1).then_some(LEN),
                src_ip: None,
            })?;
            self.next = self.next.wrapping_add(count as u8);
            Ok(())
        }
    }

    async fn receive(peer: &tokio::net::UdpSocket, count: usize) -> Vec<u8> {
        let mut numbers = Vec::new();
        for _ in 0..count {
            let mut packet = [0; 2 * LEN];
            let received = tokio::time::timeout(WAIT, peer.recv(&mut packet)).await;
            assert_eq!(received.expect("a datagram arrives").unwrap(), LEN);
            numbers.push(packet[0]);
        }
        numbers
    }

    #[tokio::test]
    async fn packets_follow_the_full_batches_before_them_and_leave_at_once_otherwise() {
        let mut sender = Sender::new().await;
        sender.send(1).unwrap();
        assert_eq!(sender.peer.recv(&mut [0; LEN]).await.unwrap(), LEN);
        for _ in 0..3 {
            sender.send(10).unwrap();
            sender.send(1).unwrap();
        }
        let expected: Vec<u8> = (1..34).collect();
        assert_eq!(receive(&sender.peer, 33).await, expected);
        // The task finds that nothing is left.
        tokio::time::sleep(Duration::from_millis(5)).await;
        sender.send(1).unwrap();
        // It has left although no task had a chance to run.
        let peer = std::mem::replace(
            &mut sender.peer,
            tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap(),
        );
        let peer = peer.into_std().unwrap();
        let mut packet = [0; LEN];
        assert_eq!(peer.recv(&mut packet).unwrap(), LEN);
        assert_eq!(packet[0], 34);
    }

    #[tokio::test]
    async fn a_connection_waits_while_too_much_is_left_to_send() {
        let mut sender = Sender::new().await;
        let mut batches = 0;
        let error = loop {
            match sender.send(10) {
                Ok(()) => batches += 1,
                Err(error) => break error,
            }
            assert!(batches < 1000, "it takes batches without end");
        };
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        let mut poller = sender.socket.clone().create_io_poller();
        let mut writable = std::pin::pin!(std::future::poll_fn(|cx| {
            poller.as_mut().poll_writable(cx)
        }));
        assert!(futures_util::poll!(writable.as_mut()).is_pending());
        tokio::time::timeout(WAIT, writable).await.unwrap().unwrap();
        sender.send(10).unwrap();
    }

    #[tokio::test]
    async fn what_waits_still_leaves_when_the_connection_is_gone() {
        let mut sender = Sender::new().await;
        sender.send(10).unwrap();
        sender.send(1).unwrap();
        let Sender { socket, peer, .. } = sender;
        drop(socket);
        assert_eq!(receive(&peer, 11).await, (0..11).collect::<Vec<u8>>());
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn permanently_failed_udp_closes_quic_and_a_fresh_connection_works() {
    tokio::time::timeout(WAIT, async {
        let (opened, mut sockets) = tokio::sync::mpsc::unbounded_channel();
        let (report, mut failures) = tokio::sync::mpsc::unbounded_channel();
        let policy = EgressPolicy {
            protect: Some(Arc::new(move |fd| {
                opened.send(fd.try_clone_to_owned()?).unwrap();
                Ok(())
            })),
            failure: Some(Arc::new(move |role| {
                report.send(role).unwrap();
            })),
            ..Default::default()
        };
        let (tls, server) = configs(false, cipher_suite::TLS13_AES_128_GCM_SHA256);
        let (endpoint, peer) = listen(server);
        let client = Client::new(Arc::new(policy), tls, TransportConfig::default());
        let (first, remote) = tokio::join!(client.connect(&peer), accept(&endpoint));
        let first = first.unwrap();
        exchange(first.quinn(), &remote, b"before shutdown").await;
        // Keep a live stream: all its waiters must be woken, even while the
        // application holds several references to this connection.
        let (_send, mut recv) = first.quinn().open_bi().await.unwrap();
        let fd = sockets.recv().await.unwrap();
        rustix::net::shutdown(&fd, rustix::net::Shutdown::Write).unwrap();
        let _ = first
            .send_datagram(Bytes::from_static(b"trigger write"))
            .await;
        assert_eq!(failures.recv().await, Some("quic.udp"));
        first.quinn().closed().await;
        assert!(recv.read_chunk(1, true).await.is_err());
        let (next, remote) = tokio::join!(client.connect(&peer), accept(&endpoint));
        exchange(next.unwrap().quinn(), &remote, b"after reconnect").await;
        assert!(failures.try_recv().is_err());
    })
    .await
    .expect("the dead connection must wake its waiters");
}

#[tokio::test]
async fn quinn_rustls_streams_retry_datagrams_and_exporters_with_three_suites() {
    tokio::time::timeout(WAIT, async {
        for suite in [
            cipher_suite::TLS13_AES_128_GCM_SHA256,
            cipher_suite::TLS13_AES_256_GCM_SHA384,
            cipher_suite::TLS13_CHACHA20_POLY1305_SHA256,
        ] {
            let (tls, server) = configs(false, suite);
            let client = Client::new(
                Arc::new(EgressPolicy::default()),
                tls,
                TransportConfig::default(),
            );
            let (endpoint, mut peer) = listen(server);
            // IP SAN verification without SNI works as well.
            if suite.suite() == rustls::CipherSuite::TLS13_AES_256_GCM_SHA384 {
                peer.name = ServerName::Ip(peer.address.ip());
            }
            let (client, server) = tokio::join!(client.connect(&peer), async {
                let first = endpoint.accept().await.unwrap();
                assert!(!first.remote_address_validated());
                first.retry().unwrap();
                let second = endpoint.accept().await.unwrap();
                assert!(second.remote_address_validated());
                second.await.unwrap()
            });
            let client = client.unwrap();
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            assert_eq!(client.local_addr().ip(), peer.address.ip());
            assert_eq!(handshake(client.quinn()).alpn, Some(b"h3".to_vec()));
            assert!(client.quinn().peer_identity().unwrap().is::<Vec<Vec<u8>>>());
            let (mut left, mut right) = ([0; 32], [0; 32]);
            client
                .quinn()
                .export_keying_material(&mut left, b"quic trial", b"context")
                .unwrap();
            server
                .export_keying_material(&mut right, b"quic trial", b"context")
                .unwrap();
            assert_eq!(left, right);
            exchange(client.quinn(), &server, b"before key update").await;

            client.quinn().force_key_update();
            exchange(client.quinn(), &server, b"after client key update").await;
            assert!(client.max_datagram_size().unwrap() >= 8);
            client
                .send_datagram(Bytes::from_static(b"ping"))
                .await
                .unwrap();
            assert_eq!(server.read_datagram().await.unwrap(), b"ping".as_slice());
            server
                .send_datagram_wait(Bytes::from_static(b"pong"))
                .await
                .unwrap();
            assert_eq!(client.read_datagram().await.unwrap(), b"pong".as_slice());
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn rejects_a_mismatched_certificate_name() {
    tokio::time::timeout(WAIT, async {
        let (tls, server) = configs(false, cipher_suite::TLS13_AES_128_GCM_SHA256);
        let (endpoint, mut peer) = listen(server);
        peer.name = ServerName::Dns("wrong.test".into());
        let client = Client::new(
            Arc::new(EgressPolicy::default()),
            tls,
            TransportConfig::default(),
        );
        let (client, server) = tokio::join!(client.connect(&peer), async {
            endpoint.accept().await.unwrap().await
        });
        assert_eq!(client.unwrap_err().kind, FlowErrorKind::Certificate);
        assert!(server.is_err());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn http3_reports_the_peers_close_code_once_without_its_reason() {
    use rivulet_core::session::{
        FlowSessionKey, SessionObservation, SessionObserver, SessionPhase, SessionSignal,
    };
    #[derive(Default)]
    struct Sink(std::sync::Mutex<Vec<SessionObservation>>);
    impl SessionObserver for Sink {
        fn observed(&self, _: FlowSessionKey, event: SessionObservation) {
            self.0.lock().unwrap().push(event);
        }
    }
    tokio::time::timeout(WAIT, async {
        let (tls, server) = configs(false, cipher_suite::TLS13_AES_128_GCM_SHA256);
        let (endpoint, peer) = listen(server);
        let client = Client::new(
            Arc::new(EgressPolicy::default()),
            tls,
            TransportConfig::default(),
        );
        let (client, remote) = tokio::join!(client.connect(&peer), accept(&endpoint));
        let client = client.unwrap();
        let http = crate::http3::Client::traced(&client).await.unwrap();
        let sink = Arc::new(Sink::default());
        let owner: Arc<dyn SessionObserver> = sink.clone();
        http.trace().unwrap().bind(
            FlowSessionKey {
                id: 3,
                established_ms: 1,
            },
            &Arc::downgrade(&owner),
        );
        let mut status = http.state();
        remote.close(0x102u32.into(), b"private peer details");
        status
            .wait_for(|s| *s == crate::pool::SessionState::Closed)
            .await
            .unwrap();
        drop(http);
        let events = sink.0.lock().unwrap();
        let [end] = events.as_slice() else {
            panic!("{events:?}")
        };
        assert_eq!(
            (end.phase, end.signal, end.code),
            (
                SessionPhase::Closed,
                SessionSignal::QuicApplicationClose,
                Some(0x102)
            )
        );
        assert!(end.active_streams.is_none());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn resumption_and_accepted_or_rejected_early_data() {
    tokio::time::timeout(WAIT, async {
        let (tls, server) = configs(true, cipher_suite::TLS13_AES_128_GCM_SHA256);
        let (endpoint, peer) = listen(server.clone());
        let client = Client::new(
            Arc::new(EgressPolicy::default()),
            tls,
            TransportConfig::default(),
        );
        let (first, remote) = tokio::join!(client.connect(&peer), accept(&endpoint));
        let first = first.unwrap();
        assert!(!handshake(first.quinn()).resumed);
        exchange(first.quinn(), &remote, b"seed ticket cache").await;

        let (connecting, second_local) = client.start(&peer).unwrap();
        assert_ne!(second_local, first.local_addr());
        let (second, accepted) = connecting.into_0rtt().expect("TLS ticket permits 0-RTT");
        let (mut early, mut reply) = second.open_bi().await.unwrap();
        early.write_all(b"early").await.unwrap();
        early.finish().unwrap();
        let rules = async {
            let remote = accept(&endpoint).await;
            let (mut send, mut recv) = remote.accept_bi().await.unwrap();
            assert_eq!(recv.read_to_end(5).await.unwrap(), b"early");
            send.write_all(b"reply").await.unwrap();
            send.finish().unwrap();
            assert!(send.stopped().await.unwrap().is_none());
            remote
        };
        let (remote, ()) = tokio::join!(rules, async {
            assert!(accepted.await);
            assert!(handshake(&second).resumed);
            assert_eq!(reply.read_to_end(5).await.unwrap(), b"reply");
        });
        exchange(&second, &remote, b"fully established").await;

        // Preserve the rustls session store while disallowing early data.
        let mut no_early = server;
        no_early.max_early_data_size = 0;
        endpoint.set_server_config(Some(server_config(no_early)));
        let (connecting, _) = client.start(&peer).unwrap();
        let (third, accepted) = connecting
            .into_0rtt()
            .expect("resumed connection has a fresh ticket");
        let (mut early, _) = third.open_bi().await.unwrap();
        early.write_all(b"discard").await.unwrap();
        early.finish().unwrap();
        let (remote, accepted) = tokio::join!(accept(&endpoint), accepted);
        assert!(!accepted);
        assert!(handshake(&third).resumed);
        exchange(&third, &remote, b"after 0-RTT rejection").await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn resumes_without_enabling_early_data() {
    tokio::time::timeout(WAIT, async {
        let (tls, server) = configs(false, cipher_suite::TLS13_AES_128_GCM_SHA256);
        let (endpoint, peer) = listen(server);
        let client = Client::new(
            Arc::new(EgressPolicy::default()),
            tls,
            TransportConfig::default(),
        );
        let (first, remote) = tokio::join!(client.connect(&peer), accept(&endpoint));
        let first = first.unwrap();
        exchange(first.quinn(), &remote, b"seed").await;
        let (second, _) = client.start(&peer).unwrap();
        let Err(second) = second.into_0rtt() else {
            panic!("early data is opt-in")
        };
        let (second, remote) = tokio::join!(second, accept(&endpoint));
        let second = second.unwrap();
        assert!(handshake(&second).resumed);
        exchange(&second, &remote, b"normal resumption").await;
    })
    .await
    .unwrap();
}

#[derive(Default, Debug)]
struct SocketStats {
    wrapped: AtomicUsize,
    sent: AtomicUsize,
    received: AtomicUsize,
}

struct TestLayer(Arc<SocketStats>);

impl SocketLayer for TestLayer {
    fn wrap(&self, socket: Arc<dyn AsyncUdpSocket>) -> io::Result<Arc<dyn AsyncUdpSocket>> {
        self.0.wrapped.fetch_add(1, Ordering::Relaxed);
        Ok(Arc::new(TestSocket {
            socket,
            stats: self.0.clone(),
        }))
    }
}

#[derive(Debug)]
struct TestSocket {
    socket: Arc<dyn AsyncUdpSocket>,
    stats: Arc<SocketStats>,
}

impl AsyncUdpSocket for TestSocket {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn UdpPoller>> {
        self.socket.clone().create_io_poller()
    }

    fn try_send(&self, transmit: &udp::Transmit<'_>) -> io::Result<()> {
        self.socket.try_send(transmit)?;
        self.stats.sent.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn poll_recv(
        &self,
        cx: &mut Context<'_>,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [udp::RecvMeta],
    ) -> Poll<io::Result<usize>> {
        let n = std::task::ready!(self.socket.poll_recv(cx, bufs, meta))?;
        self.stats.received.fetch_add(n, Ordering::Relaxed);
        Poll::Ready(Ok(n))
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }
}

#[derive(Default)]
struct TestCongestion(AtomicUsize);

impl congestion::ControllerFactory for TestCongestion {
    fn build(self: Arc<Self>, now: Instant, mtu: u16) -> Box<dyn congestion::Controller> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Arc::new(congestion::NewRenoConfig::default()).build(now, mtu)
    }
}

#[tokio::test]
async fn pool_reuses_then_retires_connections_and_applies_socket_and_congestion_policy() {
    tokio::time::timeout(WAIT, async {
        let (tls, config) = configs(false, cipher_suite::TLS13_AES_128_GCM_SHA256);
        let (endpoint, peer) = listen(config);
        let runtime = Arc::new(RuntimeEgress::default());
        runtime.set(RuntimeState {
            interface: Some("does-not-exist-test".into()),
            detect_loops: true,
            ..Default::default()
        });
        let protects = Arc::new(AtomicUsize::new(0));
        let counter = protects.clone();
        let egress = EgressPolicy {
            runtime: Some(runtime.clone()),
            protect: Some(Arc::new(move |_| {
                counter.fetch_add(1, Ordering::Relaxed);
                Ok(())
            })),
            ..Default::default()
        };
        let stats = Arc::new(SocketStats::default());
        let congestion = Arc::new(TestCongestion::default());
        let mut config = TransportConfig::default();
        config.congestion_controller_factory(congestion.clone());
        let client = Client::new(Arc::new(egress), tls, config)
            .with_combined_driver()
            .with_socket_layer(Arc::new(TestLayer(stats.clone())));
        let buffers = BufPool::new(1 << 20);
        let pool = Pool::new(
            client,
            peer,
            buffers.clone(),
            PoolOptions {
                max_sessions: NonZeroUsize::new(1).unwrap(),
                max_streams: NonZeroUsize::new(4).unwrap(),
                idle_timeout: Duration::from_secs(20),
                strategy: Strategy::Fill,
            },
            &CancellationToken::new(),
        );
        let server = async {
            while let Some(incoming) = endpoint.accept().await {
                tokio::spawn(async move {
                    let conn = incoming.await.unwrap();
                    while let Ok((mut send, mut recv)) = conn.accept_bi().await {
                        tokio::spawn(async move {
                            tokio::io::copy(&mut recv, &mut send).await.unwrap();
                            let _ = send.finish();
                        });
                    }
                });
            }
        };
        let test = async {
            let first = pool.open_stream().await.unwrap();
            let old_addr = first.send.local_addr().unwrap();
            let group = first.send.relay_group().expect("pool exposes relay group");
            let second = pool.open_stream().await.unwrap();
            assert!(group.same_channel(&second.send.relay_group().unwrap()));
            assert_eq!(second.send.local_addr(), Some(old_addr));
            assert!(is_own(OwnProtocol::Udp, old_addr));

            runtime.note_network_change();
            let third = pool.open_stream().await.unwrap();
            assert!(!group.same_channel(&third.send.relay_group().unwrap()));
            let new_addr = third.send.local_addr().unwrap();
            assert_ne!(old_addr, new_addr);
            assert!(is_own(OwnProtocol::Udp, new_addr));

            pool.invalidate();
            let fourth = pool.open_stream().await.unwrap();
            let next_addr = fourth.send.local_addr().unwrap();
            assert_ne!(next_addr, new_addr);
            assert_ne!(next_addr, old_addr);

            for stream in [first, second, third, fourth] {
                let mut stream = compat::into_tokio(stream, buffers.clone());
                stream.write_all(b"echo").await.unwrap();
                stream.flush().await.unwrap();
                let mut echo = [0; 4];
                stream.read_exact(&mut echo).await.unwrap();
                assert_eq!(&echo, b"echo");
                stream.shutdown().await.unwrap();
            }
            assert_eq!(protects.load(Ordering::Relaxed), 3);
            assert_eq!(stats.wrapped.load(Ordering::Relaxed), 3);
            assert!(
                stats.sent.load(Ordering::Relaxed) >= 2
                    && stats.received.load(Ordering::Relaxed) >= 2
            );
            assert_eq!(congestion.0.load(Ordering::Relaxed), 3);
        };
        tokio::select! {
            () = test => {}
            () = server => panic!("QUIC endpoint closed"),
        }
    })
    .await
    .unwrap();
}
