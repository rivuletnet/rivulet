//! Real SOCKS5 and HTTP inbounds with the built-in `direct` outbound:
//! configured tags, authenticated users, the SOCKS5 bound address, listen
//! addresses with port 0, dropped flows and graceful shutdown.
mod support;
use rivulet_control::{
    Handler,
    methods::{Reply, Request},
    types::{FlowFilter, FlowPage, FlowState},
};
use rivulet_engine::{Engine, Registry};
use rivulet_proto_http::HttpFactory;
use rivulet_proto_socks::SocksFactory;
use serde_json::json;
use std::{net::SocketAddr, time::Duration};
use support::{WAIT, options};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::Instant,
};

struct Fixture {
    _dir: tempfile::TempDir,
    engine: Engine,
    socks: SocketAddr,
    http: SocketAddr,
    server: TcpListener,
}

/// Handshake deadline of both inbounds, which bounds how long a dropped
/// flow is held.
const HANDSHAKE_MS: u64 = 600;

/// Users `alice` and `bob`; only `alice` entering through the tagged
/// inbounds is routed to `direct`, everything else is blocked. Port 9 is
/// dropped. Both inbounds listen on port 0.
async fn start() -> Fixture {
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = config();
    let mut registry = Registry::new();
    registry
        .register_inbound(SocksFactory)
        .unwrap()
        .register_inbound(HttpFactory)
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let opts = options(&dir);
    support::write_device(&opts, &auth_device(0));
    let engine = Engine::start(registry, opts, &config).await.unwrap();
    let (socks, http) = (
        address(&engine, "socks-in").await,
        address(&engine, "http-in").await,
    );
    assert_ne!(socks.port(), 0, "port 0 is reported as the bound port");
    Fixture {
        _dir: dir,
        engine,
        socks,
        http,
        server,
    }
}

/// The fixture's configuration, with the SOCKS5 inbound on `socks_port`.
fn auth_device(socks_port: u16) -> serde_json::Value {
    let users = json!([
        {"username": "alice", "password": "secret"},
        {"username": "bob", "password": "secret"},
    ]);
    json!({
        "inbounds": [
            {"type": "socks", "name": "socks-in", "listen": "127.0.0.1",
             "listen_port": socks_port, "users": users, "handshake_timeout": format!("{HANDSHAKE_MS}ms")},
            {"type": "http", "name": "http-in", "listen": "127.0.0.1",
             "listen_port": 0, "users": users, "handshake_timeout": format!("{HANDSHAKE_MS}ms")},
        ]
    })
}

fn config() -> String {
    json!({
        "nodes": [{"type": "direct", "name": "direct"}, {"type": "block", "name": "block"}],
        "rules": [
                {"name": "discard", "port": [9], "action": "reject", "method": "drop"},
                {"inbound": ["socks-in", "http-in"], "auth_user": "alice", "to": "direct"},
            ],
            "final": "block",
    })
    .to_string()
}

/// The address `daemon.info` reports for the inbound `tag`.
async fn address(engine: &Engine, tag: &str) -> SocketAddr {
    let Reply::DaemonInfoMethod(info) = engine
        .handle(Request::DaemonInfoMethod(Default::default()))
        .await
        .unwrap()
    else {
        unreachable!()
    };
    let listener = info.listeners.iter().find(|l| l.tag == tag).unwrap();
    assert_eq!(listener.kind, "inbound");
    assert_eq!(
        listener.protocol,
        tag.strip_suffix("-in").unwrap(),
        "protocol of {tag}"
    );
    listener.addresses[0].parse().unwrap()
}

async fn flows(engine: &Engine) -> Vec<rivulet_control::types::Flow> {
    let Reply::FlowsList(list) = engine
        .handle(Request::FlowsList(FlowPage {
            scope: Default::default(),
            offset: 0,
            limit: 10,
            filter: FlowFilter::default(),
            sort: Default::default(),
            since_ms: None,
            until_ms: None,
        }))
        .await
        .unwrap()
    else {
        unreachable!()
    };
    list.flows
}

/// Reads until the peer closes; returns what arrived and when it closed.
async fn until_closed(stream: &mut TcpStream) -> (Vec<u8>, Instant) {
    let mut got = Vec::new();
    tokio::time::timeout(WAIT, stream.read_to_end(&mut got))
        .await
        .expect("connection was not closed")
        .ok();
    (got, Instant::now())
}

async fn read_n(stream: &mut TcpStream, n: usize) -> Vec<u8> {
    let mut out = vec![0; n];
    tokio::time::timeout(WAIT, stream.read_exact(&mut out))
        .await
        .expect("read timed out")
        .unwrap();
    out
}

/// Connects once the inbound is listening.
async fn dial(addr: SocketAddr) -> TcpStream {
    tokio::time::timeout(WAIT, async {
        loop {
            if let Ok(stream) = TcpStream::connect(addr).await {
                return stream;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("inbound did not listen")
}

/// Authenticates as `user` and sends a CONNECT request for `target`.
async fn socks_request(f: &Fixture, user: &str, target: SocketAddr) -> TcpStream {
    let mut client = dial(f.socks).await;
    client.write_all(&[5, 1, 2]).await.unwrap();
    assert_eq!(read_n(&mut client, 2).await, [5, 2]);
    let mut auth = vec![1, user.len() as u8];
    auth.extend_from_slice(user.as_bytes());
    auth.extend_from_slice(b"\x06secret");
    client.write_all(&auth).await.unwrap();
    assert_eq!(read_n(&mut client, 2).await, [1, 0]);
    let SocketAddr::V4(target) = target else {
        unreachable!()
    };
    let mut request = vec![5, 1, 0, 1];
    request.extend_from_slice(&target.ip().octets());
    request.extend_from_slice(&target.port().to_be_bytes());
    client.write_all(&request).await.unwrap();
    client
}

/// Authenticates as `user` and requests CONNECT to `target`; returns the
/// reply code and the IPv4 `BND.ADDR`.
async fn socks_connect(f: &Fixture, user: &str, target: SocketAddr) -> (TcpStream, u8, SocketAddr) {
    let mut client = socks_request(f, user, target).await;
    let reply = read_n(&mut client, 10).await;
    assert_eq!((reply[0], reply[3]), (5, 1), "{reply:?}");
    let bound = SocketAddr::from((
        [reply[4], reply[5], reply[6], reply[7]],
        u16::from_be_bytes([reply[8], reply[9]]),
    ));
    (client, reply[1], bound)
}

#[tokio::test]
async fn socks_reply_carries_the_outbound_address() {
    let f = start().await;
    let target = f.server.local_addr().unwrap();
    let (mut client, code, bound) = socks_connect(&f, "alice", target).await;
    assert_eq!(code, 0);
    let (mut accepted, peer) = tokio::time::timeout(WAIT, f.server.accept())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        bound, peer,
        "BND.ADDR is the outbound socket's local address"
    );
    client.write_all(b"ping").await.unwrap();
    let mut buf = [0; 4];
    accepted.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"ping");
    let Reply::FlowsList(list) = f
        .engine
        .handle(Request::FlowsList(FlowPage {
            scope: Default::default(),
            offset: 0,
            limit: 10,
            filter: FlowFilter::default(),
            sort: Default::default(),
            since_ms: None,
            until_ms: None,
        }))
        .await
        .unwrap()
    else {
        unreachable!()
    };
    assert_eq!(list.flows.len(), 1);
    assert_eq!(list.flows[0].inbound, "socks-in");

    // Another user does not match the rule and is blocked.
    let (_client, code, _) = socks_connect(&f, "bob", target).await;
    assert_ne!(code, 0);
}

#[tokio::test]
async fn http_users_are_routed_by_name() {
    let f = start().await;
    let target = f.server.local_addr().unwrap();
    // alice:secret, bob:secret
    for (credentials, allowed) in [("YWxpY2U6c2VjcmV0", true), ("Ym9iOnNlY3JldA==", false)] {
        let mut client = dial(f.http).await;
        client
            .write_all(
                format!(
                    "CONNECT {target} HTTP/1.1\r\nProxy-Authorization: Basic {credentials}\r\n\r\n"
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        let head = read_n(&mut client, 12).await;
        assert_eq!(head.starts_with(b"HTTP/1.1 200"), allowed, "{head:?}");
    }
}

#[tokio::test]
async fn dropped_requests_get_no_answer_until_the_handshake_deadline() {
    let f = start().await;
    let discard: SocketAddr = "127.0.0.1:9".parse().unwrap();
    // SOCKS5: the request is never answered.
    let started = Instant::now();
    let mut socks = socks_request(&f, "alice", discard).await;
    tokio::time::timeout(WAIT, async {
        while !flows(&f.engine)
            .await
            .iter()
            .any(|fl| fl.state == FlowState::Dropped)
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the dropped flow is listed");
    let listed = flows(&f.engine).await;
    assert_eq!(listed[0].route.reason, "dropped by rule 1 (discard)");
    let (got, closed) = until_closed(&mut socks).await;
    assert!(got.is_empty(), "a dropped request got {got:?}");
    assert!(closed - started >= Duration::from_millis(HANDSHAKE_MS - 100));
    // HTTP CONNECT: no status line either.
    let mut http = dial(f.http).await;
    http.write_all(
        b"CONNECT 127.0.0.1:9 HTTP/1.1\r\nProxy-Authorization: Basic YWxpY2U6c2VjcmV0\r\n\r\n",
    )
    .await
    .unwrap();
    let (got, _) = until_closed(&mut http).await;
    assert!(got.is_empty(), "a dropped request got {got:?}");
    let Reply::StatsGet(stats) = f
        .engine
        .handle(Request::StatsGet(Default::default()))
        .await
        .unwrap()
    else {
        unreachable!()
    };
    assert_eq!(stats.dropped_flows, 2);
    assert_eq!(stats.active_flows, 0);
}

#[tokio::test]
async fn stopping_admission_refuses_new_clients_and_keeps_flows() {
    let f = start().await;
    let target = f.server.local_addr().unwrap();
    let (mut client, code, _) = socks_connect(&f, "alice", target).await;
    assert_eq!(code, 0);
    let (mut accepted, _) = f.server.accept().await.unwrap();
    f.engine.stop_accepting();
    assert!(!f.engine.is_accepting());
    for addr in [f.socks, f.http] {
        // The aborted accept task drops its duplicate on the next poll.
        tokio::time::timeout(WAIT, async {
            while TcpStream::connect(addr).await.is_ok() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{addr} still accepts connections"));
    }
    // The established flow keeps working.
    client.write_all(b"still here").await.unwrap();
    let mut buf = [0; 10];
    accepted.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"still here");
    assert_eq!(f.engine.flow_count(), 1);

    let drained = f.engine.drained();
    tokio::pin!(drained);
    assert!(futures_util::poll!(&mut drained).is_pending());
    drop((client, accepted));
    tokio::time::timeout(Duration::from_secs(1), drained)
        .await
        .expect("closing the last application flow wakes shutdown");
}

#[tokio::test]
async fn moving_an_inbound_closes_the_old_port_and_keeps_its_flows() {
    let f = start().await;
    let target = f.server.local_addr().unwrap();
    let (mut client, code, _) = socks_connect(&f, "alice", target).await;
    assert_eq!(code, 0);
    let (mut accepted, _) = f.server.accept().await.unwrap();
    // A port that was free a moment ago.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    f.engine
        .set_device(rivulet_control::types::DeviceUpdate {
            base_generation: f.engine.generation(),
            changes: auth_device(port).as_object().unwrap().clone(),
        })
        .await
        .unwrap();
    let moved = address(&f.engine, "socks-in").await;
    assert_eq!(moved.port(), port);
    // The old port soon refuses instead of accepting without answering. The
    // accept loop's own copy of the socket closes when its task next runs.
    let mut attempts = 0;
    while TcpStream::connect(f.socks).await.is_ok() {
        attempts += 1;
        assert!(attempts < 5, "{} still accepts connections", f.socks);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // The unchanged HTTP inbound kept its listener.
    assert_eq!(address(&f.engine, "http-in").await, f.http);
    dial(f.http).await;
    // The flow admitted on the old port keeps working.
    client.write_all(b"still here").await.unwrap();
    let mut buf = [0; 10];
    accepted.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"still here");
    // The new port serves new clients.
    let moved = Fixture { socks: moved, ..f };
    let (_client, code, _) = socks_connect(&moved, "alice", target).await;
    assert_eq!(code, 0);
}

/// `daemon.info`'s address and protocol for the inbound `tag`.
async fn listener(engine: &Engine, tag: &str) -> (SocketAddr, String) {
    let Reply::DaemonInfoMethod(info) = engine
        .handle(Request::DaemonInfoMethod(Default::default()))
        .await
        .unwrap()
    else {
        unreachable!()
    };
    let listener = info.listeners.iter().find(|l| l.tag == tag).unwrap();
    (
        listener.addresses[0].parse().unwrap(),
        listener.protocol.clone(),
    )
}

/// One inbound `in` of `protocol` without users on `port`, and `direct`.
fn single(protocol: &str, port: u16) -> serde_json::Value {
    json!({
        "inbounds": [{"type": protocol, "name": "in", "listen": "127.0.0.1", "listen_port": port}],
    })
}

/// Opens a tunnel to `target` with an unauthenticated SOCKS5 CONNECT.
async fn socks_tunnel(proxy: SocketAddr, target: SocketAddr) -> TcpStream {
    let mut client = dial(proxy).await;
    client.write_all(&[5, 1, 0]).await.unwrap();
    assert_eq!(read_n(&mut client, 2).await, [5, 0]);
    let SocketAddr::V4(target) = target else {
        unreachable!()
    };
    let mut request = vec![5, 1, 0, 1];
    request.extend_from_slice(&target.ip().octets());
    request.extend_from_slice(&target.port().to_be_bytes());
    client.write_all(&request).await.unwrap();
    let reply = read_n(&mut client, 10).await;
    assert_eq!(reply[1], 0, "{reply:?}");
    client
}

/// Opens a tunnel to `target` with an unauthenticated HTTP CONNECT.
async fn http_tunnel(proxy: SocketAddr, target: SocketAddr) -> TcpStream {
    let mut client = dial(proxy).await;
    client
        .write_all(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.extend(read_n(&mut client, 1).await);
    }
    assert!(head.starts_with(b"HTTP/1.1 200"), "{head:?}");
    client
}

/// Sends `data` through `client` and checks it arrives at `accepted`.
async fn relays(client: &mut TcpStream, accepted: &mut TcpStream, data: &[u8]) {
    client.write_all(data).await.unwrap();
    assert_eq!(read_n(accepted, data.len()).await, data);
}

#[tokio::test]
async fn changing_the_inbound_type_keeps_the_listening_socket() {
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = server.local_addr().unwrap();
    let mut registry = Registry::new();
    registry
        .register_inbound(SocksFactory)
        .unwrap()
        .register_inbound(HttpFactory)
        .unwrap()
        .register_inbound(rivulet_proto_mixed::MixedFactory)
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let opts = options(&dir);
    support::write_device(&opts, &single("mixed", 0));
    let engine = Engine::start(registry, opts, r#"{"final":"direct"}"#)
        .await
        .unwrap();
    let (addr, protocol) = listener(&engine, "in").await;
    assert_eq!(protocol, "mixed");
    let mut first = socks_tunnel(addr, target).await;
    let (mut first_accepted, _) = server.accept().await.unwrap();
    // mixed -> socks -> http on the same port: each apply succeeds, takes the
    // socket over (the port never refuses) and keeps the earlier flows.
    // Rebinding would fail, as the old instance still holds the port.
    for (protocol, port) in [("socks", 0), ("http", addr.port())] {
        engine
            .set_device(rivulet_control::types::DeviceUpdate {
                base_generation: engine.generation(),
                changes: single(protocol, port).as_object().unwrap().clone(),
            })
            .await
            .unwrap_or_else(|e| panic!("switching to {protocol}: {e}"));
        assert_eq!(listener(&engine, "in").await, (addr, protocol.to_owned()));
        let mut client = match protocol {
            "socks" => socks_tunnel(addr, target).await,
            _ => http_tunnel(addr, target).await,
        };
        let (mut accepted, _) = server.accept().await.unwrap();
        relays(&mut client, &mut accepted, protocol.as_bytes()).await;
        relays(&mut first, &mut first_accepted, b"first").await;
    }
}
