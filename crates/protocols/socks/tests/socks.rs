mod common;

use common::{Offers, build_context, pool, sink};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::AllocHint,
    component::{BuildContext, Inbound, InboundFactory, SettingsFactory},
    datagram::Datagram,
    error::{FlowError, FlowErrorKind},
    flow::Network,
    offer::AcceptReply,
    tag::Tag,
};
use rivulet_proto_socks::{SocksFactory, SocksInbound};
use serde_json::{Value, json};
use std::{future::poll_fn, net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpStream, UdpSocket},
    task::JoinHandle,
};

struct Running {
    inbound: Arc<SocksInbound>,
    offers: Offers,
    task: JoinHandle<()>,
}

fn build(settings: Value, ctx: BuildContext) -> Arc<SocksInbound> {
    let settings = rivulet_proto_socks::Settings::from_json(&settings).unwrap();
    Arc::new(SocksInbound::new(&settings, &ctx).unwrap())
}

fn run(inbound: Arc<SocksInbound>) -> Running {
    let (sink, offers) = sink();
    let runner = inbound.clone();
    let task = tokio::spawn(async move {
        runner.run(sink).await.unwrap();
    });
    Running {
        inbound,
        offers,
        task,
    }
}

fn start(extra: Value) -> Running {
    let mut settings = json!({"listen": "127.0.0.1", "listen_port": 0});
    settings
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    run(build(settings, build_context()))
}

fn users() -> Value {
    json!({"users": [{"username": "alice", "password": "secret"}]})
}

async fn connect(r: &Running) -> TcpStream {
    TcpStream::connect(r.inbound.local_addr()).await.unwrap()
}

fn request(cmd: u8, addr: &[u8]) -> Vec<u8> {
    let mut out = vec![5, cmd, 0];
    out.extend_from_slice(addr);
    out
}

fn ipv4(addr: [u8; 4], port: u16) -> Vec<u8> {
    let mut out = vec![1];
    out.extend_from_slice(&addr);
    out.extend_from_slice(&port.to_be_bytes());
    out
}

fn domain(name: &str, port: u16) -> Vec<u8> {
    let mut out = vec![3, name.len() as u8];
    out.extend_from_slice(name.as_bytes());
    out.extend_from_slice(&port.to_be_bytes());
    out
}

async fn read_n(stream: &mut TcpStream, n: usize) -> Vec<u8> {
    let mut out = vec![0; n];
    tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut out))
        .await
        .expect("read timed out")
        .unwrap();
    out
}

/// Asserts the peer closes the connection (EOF or reset) without more data.
async fn assert_closed(stream: &mut TcpStream) {
    let mut byte = [0; 1];
    let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut byte))
        .await
        .expect("connection stayed open");
    assert!(matches!(n, Ok(0) | Err(_)), "unexpected data: {n:?}");
}

/// Completes no-auth negotiation.
async fn greet(stream: &mut TcpStream) {
    stream.write_all(&[5, 1, 0]).await.unwrap();
    assert_eq!(read_n(stream, 2).await, [5, 0]);
}

/// Reads a reply carrying an IPv4 or IPv6 bound address.
async fn read_reply(stream: &mut TcpStream) -> (u8, SocketAddr) {
    let head = read_n(stream, 4).await;
    assert_eq!((head[0], head[2]), (5, 0));
    let addr = match head[3] {
        1 => {
            let b = read_n(stream, 6).await;
            SocketAddr::from(([b[0], b[1], b[2], b[3]], u16::from_be_bytes([b[4], b[5]])))
        }
        4 => {
            let b = read_n(stream, 18).await;
            let ip: [u8; 16] = b[..16].try_into().unwrap();
            SocketAddr::from((ip, u16::from_be_bytes([b[16], b[17]])))
        }
        other => panic!("unexpected address type {other}"),
    };
    (head[1], addr)
}

#[tokio::test]
async fn connect_accepts_every_address_type() {
    let mut r = start(json!({}));
    let mut ipv6 = vec![4];
    ipv6.extend_from_slice(
        &"2001:db8::1"
            .parse::<std::net::Ipv6Addr>()
            .unwrap()
            .octets(),
    );
    ipv6.extend_from_slice(&443u16.to_be_bytes());
    let cases = [
        (
            ipv4([192, 0, 2, 1], 80),
            Target::Socket("192.0.2.1:80".parse().unwrap()),
        ),
        (ipv6, Target::Socket("[2001:db8::1]:443".parse().unwrap())),
        (
            domain("Example.ORG", 8080),
            Target::Domain(DomainName::new("example.org").unwrap(), 8080),
        ),
    ];
    for (addr, expected) in cases {
        let mut client = connect(&r).await;
        greet(&mut client).await;
        client.write_all(&request(1, &addr)).await.unwrap();
        let (ctx, offer) = r.offers.next().await.stream();
        assert_eq!(ctx.original_target(), &expected);
        assert_eq!(ctx.network, Network::Tcp);
        assert_eq!(ctx.auth_user(), None);
        assert_eq!(ctx.inbound.as_str(), "socks", "falls back to the type name");
        assert_eq!(ctx.source, client.local_addr().unwrap());
        let bound: SocketAddr = "[2001:db8::2]:4321".parse().unwrap();
        let duplex = offer
            .accept(AcceptReply::new().with_bound(bound))
            .await
            .unwrap();
        assert_eq!(read_reply(&mut client).await, (0, bound));
        // Data flows both ways through the accepted stream.
        let mut server = rivulet_core::compat::into_tokio(duplex, pool());
        client.write_all(b"ping").await.unwrap();
        let mut buf = [0; 4];
        server.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"ping");
        server.write_all(b"pong").await.unwrap();
        server.flush().await.unwrap();
        assert_eq!(read_n(&mut client, 4).await, b"pong");
    }
}

#[tokio::test]
async fn accept_without_bound_replies_unspecified() {
    let mut r = start(json!({}));
    let mut client = connect(&r).await;
    greet(&mut client).await;
    client
        .write_all(&request(1, &ipv4([192, 0, 2, 1], 80)))
        .await
        .unwrap();
    let (_, offer) = r.offers.next().await.stream();
    // Held until the reply is read: dropping it may reset the connection.
    let _duplex = offer.accept(AcceptReply::new()).await.unwrap();
    assert_eq!(
        read_reply(&mut client).await,
        (0, "0.0.0.0:0".parse().unwrap())
    );
}

#[tokio::test]
async fn password_authentication() {
    let mut r = start(users());
    // Correct credentials.
    let mut client = connect(&r).await;
    client.write_all(&[5, 2, 0, 2]).await.unwrap();
    assert_eq!(read_n(&mut client, 2).await, [5, 2]);
    client.write_all(b"\x01\x05alice\x06secret").await.unwrap();
    assert_eq!(read_n(&mut client, 2).await, [1, 0]);
    client
        .write_all(&request(1, &domain("example.org", 443)))
        .await
        .unwrap();
    let (ctx, _offer) = r.offers.next().await.stream();
    assert_eq!(
        ctx.original_target(),
        &Target::Domain(DomainName::new("example.org").unwrap(), 443)
    );
    assert_eq!(ctx.auth_user(), Some("alice"));

    // Wrong password.
    let mut client = connect(&r).await;
    client.write_all(&[5, 1, 2]).await.unwrap();
    assert_eq!(read_n(&mut client, 2).await, [5, 2]);
    client.write_all(b"\x01\x05alice\x05wrong").await.unwrap();
    assert_eq!(read_n(&mut client, 2).await, [1, 1]);
    assert_closed(&mut client).await;

    // No-auth is not acceptable once users are configured.
    let mut client = connect(&r).await;
    client.write_all(&[5, 1, 0]).await.unwrap();
    assert_eq!(read_n(&mut client, 2).await, [5, 0xff]);
    assert_closed(&mut client).await;
    assert!(r.offers.none_pending());
}

#[tokio::test]
async fn no_auth_refuses_password_only_clients() {
    let r = start(json!({}));
    let mut client = connect(&r).await;
    client.write_all(&[5, 1, 2]).await.unwrap();
    assert_eq!(read_n(&mut client, 2).await, [5, 0xff]);
    assert_closed(&mut client).await;
}

#[tokio::test]
async fn reject_maps_error_kinds_to_reply_codes() {
    let mut r = start(json!({}));
    let cases = [
        (FlowErrorKind::Refused, 0x05),
        (FlowErrorKind::Timeout, 0x04),
        (FlowErrorKind::Dns, 0x04),
        (FlowErrorKind::Rejected, 0x02),
        (FlowErrorKind::Unsupported, 0x07),
        (FlowErrorKind::Certificate, 0x01),
        (FlowErrorKind::Protocol, 0x01),
        (FlowErrorKind::Cancelled, 0x01),
        (FlowErrorKind::Io, 0x01),
    ];
    for (kind, code) in cases {
        let mut client = connect(&r).await;
        greet(&mut client).await;
        client
            .write_all(&request(1, &ipv4([192, 0, 2, 1], 80)))
            .await
            .unwrap();
        let (_, offer) = r.offers.next().await.stream();
        offer.reject(FlowError::new(kind, "test")).await;
        assert_eq!(read_reply(&mut client).await.0, code, "{kind:?}");
        assert_closed(&mut client).await;
    }
}

#[tokio::test]
async fn dropped_offer_fails_and_closes() {
    let mut r = start(json!({}));
    let mut client = connect(&r).await;
    greet(&mut client).await;
    client
        .write_all(&request(1, &ipv4([192, 0, 2, 1], 80)))
        .await
        .unwrap();
    drop(r.offers.next().await);
    assert_eq!(read_reply(&mut client).await.0, 0x01);
    assert_closed(&mut client).await;
}

#[tokio::test]
async fn dropped_accept_future_closes() {
    let mut r = start(json!({}));
    let mut client = connect(&r).await;
    greet(&mut client).await;
    client
        .write_all(&request(1, &ipv4([192, 0, 2, 1], 80)))
        .await
        .unwrap();
    let (_, offer) = r.offers.next().await.stream();
    drop(offer.accept(AcceptReply::new()));
    assert_closed(&mut client).await;
}

#[tokio::test]
async fn bind_and_unknown_requests_are_refused() {
    let mut r = start(json!({}));
    let mut client = connect(&r).await;
    greet(&mut client).await;
    client
        .write_all(&request(2, &ipv4([0, 0, 0, 0], 0)))
        .await
        .unwrap();
    assert_eq!(read_reply(&mut client).await.0, 0x07);
    assert_closed(&mut client).await;

    let mut client = connect(&r).await;
    greet(&mut client).await;
    client
        .write_all(&request(1, &[9, 1, 2, 3, 4, 0, 80]))
        .await
        .unwrap();
    assert_eq!(read_reply(&mut client).await.0, 0x08);
    assert_closed(&mut client).await;
    assert!(r.offers.none_pending());
}

#[tokio::test]
async fn early_data_is_the_first_chunk_and_honors_alloc_hint() {
    let mut r = start(json!({}));
    let mut client = connect(&r).await;
    // Greeting, request and payload in one write, without waiting.
    let mut burst = vec![5, 1, 0];
    burst.extend_from_slice(&request(1, &ipv4([192, 0, 2, 1], 80)));
    burst.extend_from_slice(b"early bytes");
    client.write_all(&burst).await.unwrap();
    let (_, offer) = r.offers.next().await.stream();
    let hint = AllocHint::new(64, 16);
    let mut duplex = offer
        .accept(AcceptReply::new().with_alloc(hint))
        .await
        .unwrap();
    assert_eq!(read_n(&mut client, 2).await, [5, 0]);
    read_reply(&mut client).await;
    let first = poll_fn(|cx| duplex.recv.as_mut().poll_recv(cx))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.as_slice(), b"early bytes");
    assert!(first.headroom() >= 64 && first.tailroom() >= 16);
    // Later chunks honor the hint too.
    client.write_all(b"later").await.unwrap();
    let next = poll_fn(|cx| duplex.recv.as_mut().poll_recv(cx))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(next.as_slice(), b"later");
    assert!(next.headroom() >= 64 && next.tailroom() >= 16);
}

#[tokio::test]
async fn handshake_times_out() {
    let r = start(json!({"handshake_timeout_ms": 200}));
    // Silent client.
    let mut silent = connect(&r).await;
    // Client stalling halfway through the request.
    let mut stalled = connect(&r).await;
    greet(&mut stalled).await;
    stalled.write_all(&[5, 1, 0, 3]).await.unwrap();
    let started = tokio::time::Instant::now();
    assert_closed(&mut silent).await;
    assert_closed(&mut stalled).await;
    assert!(started.elapsed() < Duration::from_secs(3));
}

async fn associate(
    r: &mut Running,
    hint: &[u8],
) -> (
    TcpStream,
    rivulet_core::datagram::DatagramSession,
    SocketAddr,
) {
    let mut control = connect(r).await;
    greet(&mut control).await;
    control.write_all(&request(3, hint)).await.unwrap();
    let (ctx, offer) = r.offers.next().await.datagram();
    assert_eq!(ctx.network, Network::Udp);
    let session = offer
        .accept(AcceptReply::new().with_alloc(AllocHint::new(32, 0)))
        .await
        .unwrap();
    let (code, relay) = read_reply(&mut control).await;
    assert_eq!(code, 0);
    assert_eq!(relay.ip(), r.inbound.local_addr().ip());
    (control, session, relay)
}

fn udp_packet(frag: u8, addr: &[u8], payload: &[u8]) -> Vec<u8> {
    let mut out = vec![0, 0, frag];
    out.extend_from_slice(addr);
    out.extend_from_slice(payload);
    out
}

async fn recv_datagram(session: &mut rivulet_core::datagram::DatagramSession) -> Option<Datagram> {
    tokio::time::timeout(
        Duration::from_secs(5),
        poll_fn(|cx| session.recv.as_mut().poll_recv(cx)),
    )
    .await
    .expect("no datagram")
    .unwrap()
}

#[tokio::test]
async fn udp_associate_round_trip() {
    let mut r = start(json!({}));
    let (_control, mut session, relay) = associate(&mut r, &ipv4([0, 0, 0, 0], 0)).await;
    let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();

    // A fragment is dropped; the next datagram arrives.
    client
        .send_to(&udp_packet(1, &ipv4([192, 0, 2, 9], 53), b"frag"), relay)
        .await
        .unwrap();
    client
        .send_to(&udp_packet(0, &domain("example.org", 53), b"query"), relay)
        .await
        .unwrap();
    let datagram = recv_datagram(&mut session).await.unwrap();
    assert_eq!(
        datagram.peer,
        Target::Domain(DomainName::new("example.org").unwrap(), 53)
    );
    assert_eq!(datagram.payload.as_slice(), b"query");
    assert!(datagram.payload.headroom() >= 32);

    // Another source is not the client: its datagram is dropped.
    let stranger = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    stranger
        .send_to(&udp_packet(0, &ipv4([192, 0, 2, 9], 53), b"spoof"), relay)
        .await
        .unwrap();
    client
        .send_to(&udp_packet(0, &ipv4([192, 0, 2, 9], 53), b"second"), relay)
        .await
        .unwrap();
    client
        .send_to(&udp_packet(0, &domain("other.example", 7), b""), relay)
        .await
        .unwrap();
    let datagram = recv_datagram(&mut session).await.unwrap();
    assert_eq!(datagram.payload.as_slice(), b"second");
    assert_eq!(
        datagram.peer,
        Target::Socket("192.0.2.9:53".parse().unwrap())
    );
    let datagram = recv_datagram(&mut session).await.unwrap();
    assert!(datagram.payload.as_slice().is_empty());
    assert_eq!(
        datagram.peer,
        Target::Domain(DomainName::new("other.example").unwrap(), 7)
    );

    // A reply goes back to the client with a SOCKS header in front.
    let reply_peer = Target::Socket("192.0.2.9:53".parse().unwrap());
    let headroom = session.send.headroom();
    let mut payload = pool().allocate(headroom, 6, 0);
    payload.append(b"answer");
    poll_fn(|cx| session.send.as_mut().poll_ready(cx))
        .await
        .unwrap();
    session
        .send
        .as_mut()
        .start_send(Datagram {
            peer: reply_peer,
            payload,
        })
        .unwrap();
    poll_fn(|cx| session.send.as_mut().poll_flush(cx))
        .await
        .unwrap();
    let mut buf = [0; 64];
    let (n, from) = tokio::time::timeout(Duration::from_secs(5), client.recv_from(&mut buf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(from, relay);
    assert_eq!(
        &buf[..n],
        &udp_packet(0, &ipv4([192, 0, 2, 9], 53), b"answer")[..]
    );

    // A reply without reserved headroom is framed by copying.
    let mut payload = pool().allocate(0, 2, 0);
    payload.append(b"hi");
    poll_fn(|cx| session.send.as_mut().poll_ready(cx))
        .await
        .unwrap();
    session
        .send
        .as_mut()
        .start_send(Datagram {
            peer: Target::Domain(DomainName::new("a.example").unwrap(), 7),
            payload,
        })
        .unwrap();
    poll_fn(|cx| session.send.as_mut().poll_flush(cx))
        .await
        .unwrap();
    let (n, _) = client.recv_from(&mut buf).await.unwrap();
    assert_eq!(
        &buf[..n],
        &udp_packet(0, &domain("a.example", 7), b"hi")[..]
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn buffered_datagrams_stop_at_the_next_peer() {
    let mut r = start(json!({}));
    let (_control, mut session, relay) = associate(&mut r, &ipv4([0; 4], 0)).await;
    let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    for (port, body) in [(1, b"a"), (1, b"b"), (2, b"c"), (1, b"d")] {
        client
            .send_to(&udp_packet(0, &ipv4([192, 0, 2, 9], port), body), relay)
            .await
            .unwrap();
    }
    let first = recv_datagram(&mut session).await.unwrap();
    assert_eq!(first.payload.as_slice(), b"a");
    let second = session
        .recv
        .as_mut()
        .take_buffered_for(&first.peer)
        .unwrap();
    assert_eq!(second.payload.as_slice(), b"b");
    assert!(
        session
            .recv
            .as_mut()
            .take_buffered_for(&first.peer)
            .is_none()
    );
    assert_eq!(
        recv_datagram(&mut session)
            .await
            .unwrap()
            .payload
            .as_slice(),
        b"c"
    );
    assert_eq!(
        recv_datagram(&mut session)
            .await
            .unwrap()
            .payload
            .as_slice(),
        b"d"
    );
}

#[tokio::test]
async fn udp_session_ends_with_control_connection() {
    let mut r = start(json!({}));
    let (control, mut session, _relay) = associate(&mut r, &ipv4([0, 0, 0, 0], 0)).await;
    drop(control);
    assert!(recv_datagram(&mut session).await.is_none());
    poll_fn(|cx| session.send.as_mut().poll_ready(cx))
        .await
        .unwrap_err();
}

#[tokio::test]
async fn dropping_udp_session_closes_control_connection() {
    let mut r = start(json!({}));
    let (mut control, session, _relay) = associate(&mut r, &ipv4([0, 0, 0, 0], 0)).await;
    drop(session);
    assert_closed(&mut control).await;
}

#[tokio::test]
async fn udp_honors_requested_client_port() {
    let mut r = start(json!({}));
    let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let other = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let port = client.local_addr().unwrap().port();
    let (_control, mut session, relay) = associate(&mut r, &ipv4([127, 0, 0, 1], port)).await;
    other
        .send_to(
            &udp_packet(0, &ipv4([192, 0, 2, 9], 53), b"wrong port"),
            relay,
        )
        .await
        .unwrap();
    client
        .send_to(
            &udp_packet(0, &ipv4([192, 0, 2, 9], 53), b"right port"),
            relay,
        )
        .await
        .unwrap();
    let datagram = recv_datagram(&mut session).await.unwrap();
    assert_eq!(datagram.payload.as_slice(), b"right port");
}

#[tokio::test]
async fn rejected_udp_associate_replies_code() {
    let mut r = start(json!({}));
    let mut control = connect(&r).await;
    greet(&mut control).await;
    control
        .write_all(&request(3, &ipv4([0, 0, 0, 0], 0)))
        .await
        .unwrap();
    let (_, offer) = r.offers.next().await.datagram();
    offer
        .reject(FlowError::new(FlowErrorKind::Unsupported, "no udp"))
        .await;
    assert_eq!(read_reply(&mut control).await.0, 0x07);
    assert_closed(&mut control).await;
}

#[tokio::test]
async fn replacement_takes_over_listener() {
    let old = start(json!({}));
    let addr = old.inbound.local_addr();
    let handoff = old.inbound.handoff().unwrap();

    // Same configured address: the replacement reuses the socket.
    let settings = json!({"listen": "127.0.0.1", "listen_port": 0});
    let new = build(settings, build_context().with_inherited(handoff.clone()));
    assert_eq!(new.local_addr(), addr);
    // The resolved port also matches.
    let explicit = json!({"listen": "127.0.0.1", "listen_port": addr.port()});
    assert_eq!(
        build(explicit, build_context().with_inherited(handoff.clone())).local_addr(),
        addr
    );

    // After the switch the old instance stops accepting; new connections go
    // to the replacement, and the shared socket stays open.
    old.task.abort();
    let _ = old.task.await;
    let mut new = run(new);
    for _ in 0..3 {
        let mut client = TcpStream::connect(addr).await.unwrap();
        greet(&mut client).await;
        client
            .write_all(&request(1, &ipv4([192, 0, 2, 1], 80)))
            .await
            .unwrap();
        new.offers.next().await.stream();
    }
    let mut old_offers = old.offers;
    assert!(old_offers.none_pending());

    // A different address binds its own socket.
    let free = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let other = json!({"listen": "127.0.0.1", "listen_port": free.port()});
    let other = build(other, build_context().with_inherited(handoff));
    assert_eq!(other.local_addr(), free);
}

#[tokio::test]
async fn cancel_stops_run() {
    let ctx = build_context();
    let cancel = ctx.cancel.clone();
    let r = run(build(json!({"listen": "127.0.0.1", "listen_port": 0}), ctx));
    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(5), r.task)
        .await
        .unwrap()
        .unwrap();
}

#[test]
fn factory_validates_and_builds() {
    let factory = SocksFactory;
    assert_eq!(factory.type_name(), "socks");
    let settings = factory
        .validate(&json!({"listen": "127.0.0.1", "listen_port": 0}))
        .unwrap();
    let caps = factory.capabilities(&settings);
    assert!(caps.tcp && !caps.requires_privilege);
    assert!(factory.references(&settings).is_empty());
    let errors = factory
        .validate(&json!({"listen": "127.0.0.1"}))
        .err()
        .unwrap();
    assert_eq!(errors.len(), 1);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let inbound = factory.build(&settings, build_context()).unwrap();
        assert!(inbound.handoff().is_some());
    });
}

#[tokio::test]
async fn flows_carry_the_configured_tag() {
    let settings = json!({"listen": "127.0.0.1", "listen_port": 0});
    let ctx = build_context().with_tag(Tag::new("socks-in").unwrap());
    let mut r = run(build(settings, ctx));
    let mut client = connect(&r).await;
    greet(&mut client).await;
    client
        .write_all(&request(1, &ipv4([192, 0, 2, 1], 80)))
        .await
        .unwrap();
    let (ctx, _offer) = r.offers.next().await.stream();
    assert_eq!(ctx.inbound.as_str(), "socks-in");
}
