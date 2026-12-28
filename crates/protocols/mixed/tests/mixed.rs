mod common;

use common::{Offers, build_context, pool, sink};
use rivulet_core::{
    addr::{DomainName, Target},
    component::{Inbound, InboundFactory, SettingsFactory, UdpSupport},
    flow::{FlowContext, Network},
    offer::AcceptReply,
    tag::Tag,
};
use rivulet_proto_mixed::{MixedFactory, MixedInbound, Settings};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    task::JoinHandle,
};

struct Running {
    inbound: Arc<MixedInbound>,
    offers: Offers,
    task: JoinHandle<()>,
}

fn build(settings: Value, ctx: rivulet_core::component::BuildContext) -> Arc<MixedInbound> {
    Arc::new(MixedInbound::new(&Settings::from_json(&settings).unwrap(), &ctx).unwrap())
}

fn run(inbound: Arc<MixedInbound>) -> Running {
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

async fn read_n(stream: &mut TcpStream, n: usize) -> Vec<u8> {
    let mut out = vec![0; n];
    tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut out))
        .await
        .expect("read timed out")
        .unwrap();
    out
}

async fn assert_closed(stream: &mut TcpStream) {
    let mut byte = [0; 1];
    let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut byte))
        .await
        .expect("connection stayed open");
    assert!(matches!(n, Ok(0) | Err(_)), "unexpected data: {n:?}");
}

const SOCKS_CONNECT: &[u8] = b"\x05\x01\x00\x01\xc0\x00\x02\x01\x00\x50";
const ESTABLISHED: &[u8] = b"HTTP/1.1 200 Connection established\r\n\r\n";

/// Runs a SOCKS5 CONNECT to 192.0.2.1:80 with optional credentials, and
/// echoes one message through the accepted stream. Returns the flow's facts.
async fn socks_round_trip(r: &mut Running, credentials: Option<&[u8]>) -> FlowContext {
    let mut client = TcpStream::connect(r.inbound.local_addr()).await.unwrap();
    match credentials {
        None => {
            client.write_all(&[5, 1, 0]).await.unwrap();
            assert_eq!(read_n(&mut client, 2).await, [5, 0]);
        }
        Some(auth) => {
            client.write_all(&[5, 1, 2]).await.unwrap();
            assert_eq!(read_n(&mut client, 2).await, [5, 2]);
            client.write_all(auth).await.unwrap();
            assert_eq!(read_n(&mut client, 2).await, [1, 0]);
        }
    }
    client.write_all(SOCKS_CONNECT).await.unwrap();
    let (ctx, offer) = r.offers.next().await.stream();
    assert_eq!(ctx.network, Network::Tcp);
    assert_eq!(
        ctx.original_target(),
        &Target::Socket("192.0.2.1:80".parse().unwrap())
    );
    let duplex = offer.accept(AcceptReply::new()).await.unwrap();
    assert_eq!(
        read_n(&mut client, 10).await,
        [5, 0, 0, 1, 0, 0, 0, 0, 0, 0]
    );
    let mut server = rivulet_core::compat::into_tokio(duplex, pool());
    client.write_all(b"socks").await.unwrap();
    let mut buf = [0; 5];
    server.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"socks");
    ctx
}

/// Runs an HTTP CONNECT to example.com:443 with an optional
/// `Proxy-Authorization` value. Returns the flow's facts.
async fn http_round_trip(r: &mut Running, authorization: Option<&str>) -> FlowContext {
    let mut client = TcpStream::connect(r.inbound.local_addr()).await.unwrap();
    let auth = authorization.map_or(String::new(), |a| format!("Proxy-Authorization: {a}\r\n"));
    client
        .write_all(format!("CONNECT example.com:443 HTTP/1.1\r\n{auth}\r\n").as_bytes())
        .await
        .unwrap();
    let (ctx, offer) = r.offers.next().await.stream();
    assert_eq!(
        ctx.original_target(),
        &Target::Domain(DomainName::new("example.com").unwrap(), 443)
    );
    let duplex = offer.accept(AcceptReply::new()).await.unwrap();
    assert_eq!(read_n(&mut client, ESTABLISHED.len()).await, ESTABLISHED);
    let mut server = rivulet_core::compat::into_tokio(duplex, pool());
    client.write_all(b"http!").await.unwrap();
    let mut buf = [0; 5];
    server.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"http!");
    ctx
}

#[tokio::test]
async fn both_protocols_share_one_port() {
    let mut r = start(json!({}));
    socks_round_trip(&mut r, None).await;
    http_round_trip(&mut r, None).await;
    let ctx = socks_round_trip(&mut r, None).await;
    assert_eq!(ctx.inbound.as_str(), "mixed", "falls back to the type name");
    assert_eq!(ctx.auth_user(), None);
}

#[tokio::test]
async fn both_protocols_use_the_configured_tag() {
    let settings = json!({"listen": "127.0.0.1", "listen_port": 0});
    let ctx = build_context().with_tag(Tag::new("mixed-in").unwrap());
    let mut r = run(build(settings, ctx));
    assert_eq!(
        socks_round_trip(&mut r, None).await.inbound.as_str(),
        "mixed-in"
    );
    assert_eq!(
        http_round_trip(&mut r, None).await.inbound.as_str(),
        "mixed-in"
    );
}

#[tokio::test]
async fn users_apply_to_both_protocols() {
    let mut r = start(json!({"users": [{"username": "alice", "password": "secret"}]}));
    let ctx = socks_round_trip(&mut r, Some(b"\x01\x05alice\x06secret")).await;
    assert_eq!(ctx.auth_user(), Some("alice"));
    let ctx = http_round_trip(&mut r, Some("Basic YWxpY2U6c2VjcmV0")).await;
    assert_eq!(ctx.auth_user(), Some("alice"));

    let mut client = TcpStream::connect(r.inbound.local_addr()).await.unwrap();
    client.write_all(&[5, 1, 0]).await.unwrap();
    assert_eq!(read_n(&mut client, 2).await, [5, 0xff]);

    let mut client = TcpStream::connect(r.inbound.local_addr()).await.unwrap();
    client
        .write_all(b"CONNECT example.com:443 HTTP/1.1\r\n\r\n")
        .await
        .unwrap();
    let mut head = vec![0; 12];
    client.read_exact(&mut head).await.unwrap();
    assert_eq!(&head, b"HTTP/1.1 407");
    assert!(r.offers.none_pending());
}

#[tokio::test]
async fn silent_client_times_out_before_dispatch() {
    let r = start(json!({"handshake_timeout_ms": 200}));
    let mut client = TcpStream::connect(r.inbound.local_addr()).await.unwrap();
    let started = tokio::time::Instant::now();
    assert_closed(&mut client).await;
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn replacement_takes_over_listener() {
    let old = start(json!({}));
    let addr = old.inbound.local_addr();
    let handoff = old.inbound.handoff().unwrap();
    let new = build(
        json!({"listen": "127.0.0.1", "listen_port": 0}),
        build_context().with_inherited(handoff),
    );
    assert_eq!(new.local_addr(), addr);
    old.task.abort();
    let _ = old.task.await;
    let mut new = run(new);
    socks_round_trip(&mut new, None).await;
    http_round_trip(&mut new, None).await;
    let mut old_offers = old.offers;
    assert!(old_offers.none_pending());
}

#[test]
fn settings_must_suit_both_protocols() {
    let factory = MixedFactory;
    assert_eq!(factory.type_name(), "mixed");
    let settings = factory
        .validate(&json!({"listen": "127.0.0.1", "listen_port": 0}))
        .unwrap();
    let caps = factory.capabilities(&settings);
    assert!(caps.tcp && caps.udp == UdpSupport::Native);
    // Invalid for HTTP (colon) and for SOCKS5 (empty password).
    let errors = factory
        .validate(&json!({
            "listen": "127.0.0.1", "listen_port": 0,
            "users": [{"username": "a:b", "password": ""}]
        }))
        .err()
        .unwrap();
    let paths: Vec<_> = errors.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(paths, ["/users/0/password", "/users/0/username"]);
    // A problem both protocols report appears once.
    let errors = factory
        .validate(&json!({"listen": "127.0.0.1"}))
        .err()
        .unwrap();
    assert_eq!(errors.len(), 1);
    assert!(factory.build(&settings, build_context()).is_ok());
}
