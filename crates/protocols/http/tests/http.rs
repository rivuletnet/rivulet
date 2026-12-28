mod common;

use common::{Offers, build_context, pool, sink};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::AllocHint,
    component::{BuildContext, Inbound, InboundFactory, SettingsFactory},
    error::{FlowError, FlowErrorKind},
    offer::AcceptReply,
    stream::Duplex,
    tag::Tag,
};
use rivulet_proto_http::{HttpFactory, HttpInbound};
use serde_json::{Value, json};
use std::{future::poll_fn, net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};

struct Running {
    inbound: Arc<HttpInbound>,
    offers: Offers,
    task: JoinHandle<()>,
}

fn build(settings: Value, ctx: BuildContext) -> Arc<HttpInbound> {
    let settings = rivulet_proto_http::Settings::from_json(&settings).unwrap();
    Arc::new(HttpInbound::new(&settings, &ctx).unwrap())
}

fn run(inbound: Arc<HttpInbound>) -> Running {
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

async fn connect(r: &Running) -> TcpStream {
    TcpStream::connect(r.inbound.local_addr()).await.unwrap()
}

async fn read_n(stream: &mut TcpStream, n: usize) -> Vec<u8> {
    let mut out = vec![0; n];
    tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut out))
        .await
        .expect("read timed out")
        .unwrap();
    out
}

/// Reads one head (through the empty line) without reading past it.
async fn read_head(stream: &mut TcpStream) -> String {
    let mut out = Vec::new();
    while !out.ends_with(b"\r\n\r\n") {
        let mut byte = [0; 1];
        let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut byte))
            .await
            .expect("read timed out")
            .unwrap();
        assert_eq!(n, 1, "EOF inside head: {:?}", String::from_utf8_lossy(&out));
        out.push(byte[0]);
    }
    String::from_utf8(out).unwrap()
}

async fn assert_closed(stream: &mut TcpStream) {
    let mut byte = [0; 1];
    let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut byte))
        .await
        .expect("connection stayed open");
    assert!(matches!(n, Ok(0) | Err(_)), "unexpected data: {n:?}");
}

/// Stands in for the engine's forwarder: copies between the accepted stream
/// and an origin connection, propagating half-closes.
fn bridge(duplex: Duplex, origin: TcpStream) {
    let (mut origin_read, mut origin_write) = origin.into_split();
    let Duplex { mut recv, mut send } = duplex;
    tokio::spawn(async move {
        while let Ok(Some(buf)) = poll_fn(|cx| recv.as_mut().poll_recv(cx)).await {
            if origin_write.write_all(buf.as_slice()).await.is_err() {
                return;
            }
        }
        let _ = origin_write.shutdown().await;
    });
    tokio::spawn(async move {
        let mut scratch = vec![0; 16 * 1024];
        loop {
            let n = origin_read.read(&mut scratch).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            if poll_fn(|cx| send.as_mut().poll_ready(cx)).await.is_err() {
                return;
            }
            let mut buf = pool().allocate(0, n, 0);
            buf.append(&scratch[..n]);
            if send.as_mut().start_send(buf).is_err()
                || poll_fn(|cx| send.as_mut().poll_flush(cx)).await.is_err()
            {
                return;
            }
        }
        let _ = poll_fn(|cx| send.as_mut().poll_close(cx)).await;
    });
}

async fn origin() -> (TcpListener, SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    (listener, addr)
}

/// Accepts the next offer and connects it to a fresh origin connection.
async fn accept_to_origin(r: &mut Running, origin: &TcpListener) -> TcpStream {
    let (_, offer) = r.offers.next().await.stream();
    let duplex = offer.accept(AcceptReply::new()).await.unwrap();
    let stream = TcpStream::connect(origin.local_addr().unwrap())
        .await
        .unwrap();
    bridge(duplex, stream);
    let (server_side, _) = origin.accept().await.unwrap();
    server_side
}

#[tokio::test]
async fn connect_accepts_and_tunnels_early_data() {
    let mut r = start(json!({}));
    let mut client = connect(&r).await;
    client
        .write_all(b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\nhello")
        .await
        .unwrap();
    let (ctx, offer) = r.offers.next().await.stream();
    assert_eq!(
        ctx.original_target(),
        &Target::Domain(DomainName::new("example.com").unwrap(), 443)
    );
    assert_eq!(ctx.source, client.local_addr().unwrap());
    let mut duplex = offer
        .accept(AcceptReply::new().with_alloc(AllocHint::new(48, 8)))
        .await
        .unwrap();
    assert_eq!(
        read_head(&mut client).await,
        "HTTP/1.1 200 Connection established\r\n\r\n"
    );
    let first = poll_fn(|cx| duplex.recv.as_mut().poll_recv(cx))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.as_slice(), b"hello");
    assert!(first.headroom() >= 48 && first.tailroom() >= 8);
    let mut server = rivulet_core::compat::into_tokio(duplex, pool());
    server.write_all(b"world").await.unwrap();
    server.flush().await.unwrap();
    assert_eq!(read_n(&mut client, 5).await, b"world");
}

#[tokio::test]
async fn connect_reject_maps_error_kinds_to_statuses() {
    let mut r = start(json!({}));
    let cases = [
        (FlowErrorKind::Refused, "502"),
        (FlowErrorKind::Timeout, "504"),
        (FlowErrorKind::Dns, "502"),
        (FlowErrorKind::Rejected, "403"),
        (FlowErrorKind::Certificate, "502"),
        (FlowErrorKind::Protocol, "502"),
        (FlowErrorKind::Unsupported, "501"),
        (FlowErrorKind::Cancelled, "503"),
        (FlowErrorKind::Io, "502"),
    ];
    for (kind, code) in cases {
        let mut client = connect(&r).await;
        client
            .write_all(b"CONNECT 192.0.2.1:443 HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        let (_, offer) = r.offers.next().await.stream();
        offer.reject(FlowError::new(kind, "test")).await;
        let head = read_head(&mut client).await;
        assert!(
            head.starts_with(&format!("HTTP/1.1 {code} ")),
            "{kind:?}: {head}"
        );
        assert!(head.contains("Connection: close\r\n"));
        assert_closed(&mut client).await;
    }
}

#[tokio::test]
async fn dropped_offer_answers_502() {
    let mut r = start(json!({}));
    let mut client = connect(&r).await;
    client
        .write_all(b"CONNECT 192.0.2.1:443 HTTP/1.1\r\n\r\n")
        .await
        .unwrap();
    drop(r.offers.next().await);
    assert!(read_head(&mut client).await.starts_with("HTTP/1.1 502 "));
    assert_closed(&mut client).await;
}

#[tokio::test]
async fn plain_request_is_rewritten_and_hop_by_hop_fields_removed() {
    let mut r = start(json!({}));
    let (origin, addr) = origin().await;
    let mut client = connect(&r).await;
    client
        .write_all(
            format!(
                "GET http://{addr}/path?q=1 HTTP/1.1\r\nHost: wrong.example\r\n\
                 Proxy-Connection: keep-alive\r\nConnection: keep-alive, X-Hop\r\nX-Hop: 1\r\n\
                 Keep-Alive: 300\r\nUser-Agent: test\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut server = accept_to_origin(&mut r, &origin).await;
    assert_eq!(
        read_head(&mut server).await,
        format!("GET /path?q=1 HTTP/1.1\r\nHost: {addr}\r\nUser-Agent: test\r\n\r\n")
    );
    server
        .write_all(
            b"HTTP/1.1 200 OK\r\nConnection: keep-alive\r\nKeep-Alive: timeout=5\r\n\
              Content-Length: 5\r\n\r\nhello",
        )
        .await
        .unwrap();
    assert_eq!(
        read_head(&mut client).await,
        "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n"
    );
    assert_eq!(read_n(&mut client, 5).await, b"hello");
}

#[tokio::test]
async fn same_host_requests_reuse_the_connection() {
    let mut r = start(json!({}));
    let (origin, addr) = origin().await;
    let mut client = connect(&r).await;
    // A POST with a body, then a GET answered with a chunked body.
    client
        .write_all(
            format!("POST http://{addr}/a HTTP/1.1\r\nContent-Length: 4\r\n\r\nbody").as_bytes(),
        )
        .await
        .unwrap();
    let mut server = accept_to_origin(&mut r, &origin).await;
    assert_eq!(
        read_head(&mut server).await,
        format!("POST /a HTTP/1.1\r\nHost: {addr}\r\nContent-Length: 4\r\n\r\n")
    );
    assert_eq!(read_n(&mut server, 4).await, b"body");
    server
        .write_all(b"HTTP/1.1 201 Created\r\nContent-Length: 2\r\n\r\nok")
        .await
        .unwrap();
    read_head(&mut client).await;
    assert_eq!(read_n(&mut client, 2).await, b"ok");

    client
        .write_all(format!("GET http://{addr}/b HTTP/1.1\r\n\r\n").as_bytes())
        .await
        .unwrap();
    assert_eq!(
        read_head(&mut server).await,
        format!("GET /b HTTP/1.1\r\nHost: {addr}\r\n\r\n")
    );
    let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n";
    server.write_all(chunked).await.unwrap();
    assert_eq!(read_n(&mut client, chunked.len()).await, chunked);

    // A HEAD response has no body even with Content-Length.
    client
        .write_all(format!("HEAD http://{addr}/c HTTP/1.1\r\n\r\n").as_bytes())
        .await
        .unwrap();
    read_head(&mut server).await;
    server
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n")
        .await
        .unwrap();
    read_head(&mut client).await;
    client
        .write_all(format!("GET http://{addr}/d HTTP/1.1\r\n\r\n").as_bytes())
        .await
        .unwrap();
    assert!(read_head(&mut server).await.starts_with("GET /d "));
    assert!(r.offers.none_pending());
}

#[tokio::test]
async fn host_change_closes_after_the_response() {
    let mut r = start(json!({}));
    let (origin, addr) = origin().await;
    let mut client = connect(&r).await;
    client
        .write_all(format!("GET http://{addr}/ HTTP/1.1\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut server = accept_to_origin(&mut r, &origin).await;
    read_head(&mut server).await;
    // The client sends the next request before the response arrives; it is
    // not read until the response ends.
    client
        .write_all(b"GET http://other.example/ HTTP/1.1\r\n\r\n")
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    server
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi")
        .await
        .unwrap();
    read_head(&mut client).await;
    assert_eq!(read_n(&mut client, 2).await, b"hi");
    assert_closed(&mut client).await;
    // Nothing reached the origin, and no new flow was offered.
    let mut byte = [0; 1];
    assert_eq!(server.read(&mut byte).await.unwrap(), 0);
    assert!(r.offers.none_pending());
}

#[tokio::test]
async fn connection_close_and_http10_end_after_the_response() {
    for request in [
        "GET http://{addr}/ HTTP/1.1\r\nConnection: close\r\n\r\n",
        "GET http://{addr}/ HTTP/1.0\r\n\r\n",
    ] {
        let mut r = start(json!({}));
        let (origin, addr) = origin().await;
        let mut client = connect(&r).await;
        client
            .write_all(request.replace("{addr}", &addr.to_string()).as_bytes())
            .await
            .unwrap();
        let mut server = accept_to_origin(&mut r, &origin).await;
        assert!(
            read_head(&mut server)
                .await
                .ends_with("Connection: close\r\n\r\n")
        );
        server
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi")
            .await
            .unwrap();
        assert!(
            read_head(&mut client)
                .await
                .ends_with("Connection: close\r\n\r\n")
        );
        assert_eq!(read_n(&mut client, 2).await, b"hi");
        assert_closed(&mut client).await;
    }
}

#[tokio::test]
async fn close_delimited_response_ends_with_the_server() {
    let mut r = start(json!({}));
    let (origin, addr) = origin().await;
    let mut client = connect(&r).await;
    client
        .write_all(format!("GET http://{addr}/ HTTP/1.1\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut server = accept_to_origin(&mut r, &origin).await;
    read_head(&mut server).await;
    server
        .write_all(b"HTTP/1.1 200 OK\r\n\r\nuntil close")
        .await
        .unwrap();
    drop(server);
    assert!(
        read_head(&mut client)
            .await
            .ends_with("Connection: close\r\n\r\n")
    );
    let mut rest = Vec::new();
    client.read_to_end(&mut rest).await.unwrap();
    assert_eq!(rest, b"until close");
}

#[tokio::test]
async fn upgrade_becomes_a_tunnel() {
    let mut r = start(json!({}));
    let (origin, addr) = origin().await;
    let mut client = connect(&r).await;
    client
        .write_all(
            format!(
                "GET http://{addr}/ws HTTP/1.1\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut server = accept_to_origin(&mut r, &origin).await;
    assert!(
        read_head(&mut server)
            .await
            .contains("Upgrade: websocket\r\n")
    );
    server
        .write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n")
        .await
        .unwrap();
    assert!(read_head(&mut client).await.starts_with("HTTP/1.1 101 "));
    client.write_all(b"\x81\x02hi").await.unwrap();
    assert_eq!(read_n(&mut server, 4).await, b"\x81\x02hi");
    server.write_all(b"\x81\x02yo").await.unwrap();
    assert_eq!(read_n(&mut client, 4).await, b"\x81\x02yo");
}

#[tokio::test]
async fn interim_response_is_forwarded() {
    let mut r = start(json!({}));
    let (origin, addr) = origin().await;
    let mut client = connect(&r).await;
    client
        .write_all(
            format!(
                "PUT http://{addr}/ HTTP/1.1\r\nExpect: 100-continue\r\nContent-Length: 3\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut server = accept_to_origin(&mut r, &origin).await;
    read_head(&mut server).await;
    server
        .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")
        .await
        .unwrap();
    assert_eq!(
        read_head(&mut client).await,
        "HTTP/1.1 100 Continue\r\n\r\n"
    );
    client.write_all(b"abc").await.unwrap();
    assert_eq!(read_n(&mut server, 3).await, b"abc");
    server
        .write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
        .await
        .unwrap();
    assert_eq!(
        read_head(&mut client).await,
        "HTTP/1.1 204 No Content\r\n\r\n"
    );
}

#[tokio::test]
async fn early_body_bytes_are_kept_and_honor_the_hint() {
    let mut r = start(json!({}));
    let mut client = connect(&r).await;
    client
        .write_all(b"POST http://192.0.2.1/ HTTP/1.1\r\nContent-Length: 5\r\n\r\nearly")
        .await
        .unwrap();
    let (_, offer) = r.offers.next().await.stream();
    let hint = AllocHint::new(40, 12);
    let mut duplex = offer
        .accept(AcceptReply::new().with_alloc(hint))
        .await
        .unwrap();
    let head = poll_fn(|cx| duplex.recv.as_mut().poll_recv(cx))
        .await
        .unwrap()
        .unwrap();
    assert!(head.as_slice().starts_with(b"POST / HTTP/1.1\r\n"));
    assert!(head.headroom() >= 40 && head.tailroom() >= 12);
    let body = poll_fn(|cx| duplex.recv.as_mut().poll_recv(cx))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(body.as_slice(), b"early");
    assert!(body.headroom() >= 40 && body.tailroom() >= 12);
}

#[tokio::test]
async fn basic_authentication() {
    let mut r = start(json!({"users": [{"username": "alice", "password": "secret"}]}));
    for credentials in [None, Some("Basic YWxpY2U6d3Jvbmc="), Some("Bearer x")] {
        let mut client = connect(&r).await;
        let auth = credentials.map_or(String::new(), |c| format!("Proxy-Authorization: {c}\r\n"));
        client
            .write_all(format!("CONNECT 192.0.2.1:443 HTTP/1.1\r\n{auth}\r\n").as_bytes())
            .await
            .unwrap();
        let head = read_head(&mut client).await;
        assert!(head.starts_with("HTTP/1.1 407 "), "{head}");
        assert!(head.contains("Proxy-Authenticate: Basic realm=\"rivulet\"\r\n"));
        assert_closed(&mut client).await;
    }
    assert!(r.offers.none_pending());
    let mut client = connect(&r).await;
    client
        .write_all(
            b"CONNECT 192.0.2.1:443 HTTP/1.1\r\nProxy-Authorization: Basic YWxpY2U6c2VjcmV0\r\n\r\n",
        )
        .await
        .unwrap();
    let (ctx, _offer) = r.offers.next().await.stream();
    assert_eq!(
        ctx.original_target(),
        &Target::Socket("192.0.2.1:443".parse().unwrap())
    );
    assert_eq!(ctx.auth_user(), Some("alice"));
    // Plain forward requests carry the user too.
    let mut client = connect(&r).await;
    client
        .write_all(
            b"GET http://example.com/ HTTP/1.1\r\nHost: example.com\r\nProxy-Authorization: Basic YWxpY2U6c2VjcmV0\r\n\r\n",
        )
        .await
        .unwrap();
    let (ctx, _offer) = r.offers.next().await.stream();
    assert_eq!(ctx.auth_user(), Some("alice"));
}

#[tokio::test]
async fn flows_carry_the_configured_tag() {
    let r = start(json!({}));
    let mut client = connect(&r).await;
    let mut r = r;
    client
        .write_all(b"CONNECT 192.0.2.1:443 HTTP/1.1\r\n\r\n")
        .await
        .unwrap();
    let (ctx, _offer) = r.offers.next().await.stream();
    assert_eq!(ctx.inbound.as_str(), "http", "falls back to the type name");
    assert_eq!(ctx.auth_user(), None);

    let settings = json!({"listen": "127.0.0.1", "listen_port": 0});
    let mut r = run(build(
        settings,
        build_context().with_tag(Tag::new("http-in").unwrap()),
    ));
    let mut client = connect(&r).await;
    client
        .write_all(b"CONNECT 192.0.2.1:443 HTTP/1.1\r\n\r\n")
        .await
        .unwrap();
    let (ctx, _offer) = r.offers.next().await.stream();
    assert_eq!(ctx.inbound.as_str(), "http-in");
}

#[tokio::test]
async fn bad_requests_get_400() {
    let r = start(json!({}));
    for request in [
        &b"GET /relative HTTP/1.1\r\nHost: example.com\r\n\r\n"[..],
        b"GET https://example.com/ HTTP/1.1\r\n\r\n",
        b"\x16\x03\x01\x00\xa5\x01\x00",
        b"POST http://a.example/ HTTP/1.1\r\nTransfer-Encoding: gzip\r\n\r\n",
    ] {
        let mut client = connect(&r).await;
        client.write_all(request).await.unwrap();
        let head = read_head(&mut client).await;
        assert!(head.starts_with("HTTP/1.1 400 "), "{head}");
        assert_closed(&mut client).await;
    }
}

#[tokio::test]
async fn handshake_times_out() {
    let r = start(json!({"handshake_timeout_ms": 200}));
    let mut silent = connect(&r).await;
    let mut partial = connect(&r).await;
    partial
        .write_all(b"GET http://example.com/ HTTP/1.1\r\nHost: exa")
        .await
        .unwrap();
    let started = tokio::time::Instant::now();
    assert_closed(&mut silent).await;
    assert_closed(&mut partial).await;
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn replacement_takes_over_listener() {
    let old = start(json!({}));
    let addr = old.inbound.local_addr();
    let handoff = old.inbound.handoff().unwrap();
    let new = build(
        json!({"listen": "127.0.0.1", "listen_port": 0}),
        build_context().with_inherited(handoff.clone()),
    );
    assert_eq!(new.local_addr(), addr);
    old.task.abort();
    let _ = old.task.await;
    let mut new = run(new);
    for _ in 0..3 {
        let mut client = TcpStream::connect(addr).await.unwrap();
        client
            .write_all(b"CONNECT 192.0.2.1:443 HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        new.offers.next().await.stream();
    }
    let mut old_offers = old.offers;
    assert!(old_offers.none_pending());

    let free = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let other = build(
        json!({"listen": "127.0.0.1", "listen_port": free.port()}),
        build_context().with_inherited(handoff),
    );
    assert_eq!(other.local_addr(), free);
}

#[test]
fn factory_validates() {
    let factory = HttpFactory;
    assert_eq!(factory.type_name(), "http");
    let settings = factory
        .validate(&json!({"listen": "127.0.0.1", "listen_port": 0, "users": [{"username": "a", "password": ""}]}))
        .unwrap();
    assert!(factory.capabilities(&settings).tcp);
    assert!(
        factory
            .validate(&json!({"listen": "127.0.0.1", "listen_port": 0, "users": [{"username": "a:b", "password": "c"}]}))
            .is_err()
    );
    assert!(factory.build(&settings, build_context()).is_ok());
}
