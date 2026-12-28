//! Flows between real inbounds and `direct` over loopback sockets: the
//! path that moves data inside the kernel on Linux (`splice`) and through
//! the userspace relay elsewhere. Closing, idle timeouts and selector
//! policies must behave the same on both.
mod support;
use rivulet_control::{
    EventKind, EventSource, FlowEndReason, Handler,
    methods::{Reply, Request},
    types::{CloseFlows, CloseSelection, ClosedBy, FlowPage},
};
use rivulet_engine::{Engine, FlowPolicy, Registry};
use rivulet_proto_http::HttpFactory;
use rivulet_proto_mixed::MixedFactory;
use rivulet_proto_socks::SocksFactory;
use serde_json::json;
use std::{io, net::SocketAddr, time::Duration};
use support::{WAIT, flow_end, options};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

/// Echoes every connection until the client half-closes, then half-closes.
async fn echo_server() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let (mut r, mut w) = stream.into_split();
                if tokio::io::copy(&mut r, &mut w).await.is_ok() {
                    let _ = w.shutdown().await;
                }
            });
        }
    });
    addr
}

fn config(members: &[&str]) -> String {
    json!({
        "nodes": [{"type": "direct", "name": "d1"},
          {"type": "direct", "name": "d2"}],
        "groups": [{"type": "selector", "name": "s", "members": members}],
        "final": "s",
    })
    .to_string()
}

struct Fixture {
    _dir: tempfile::TempDir,
    engine: Engine,
}
async fn start(config: &str, idle: Option<Duration>) -> Fixture {
    let mut registry = Registry::new();
    registry
        .register_inbound(SocksFactory)
        .unwrap()
        .register_inbound(HttpFactory)
        .unwrap()
        .register_inbound(MixedFactory)
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut opts = options(&dir);
    support::write_device(
        &opts,
        &json!({"inbounds":[
            {"type": "socks", "name": "socks-in", "listen": "127.0.0.1", "listen_port": 0},
            {"type": "http", "name": "http-in", "listen": "127.0.0.1", "listen_port": 0},
            {"type": "mixed", "name": "mixed-in", "listen": "127.0.0.1", "listen_port": 0},
        ]}),
    );
    if let Some(idle) = idle {
        opts.tcp_idle_timeout = idle;
    }
    let engine = Engine::start(registry, opts, config).await.unwrap();
    Fixture { _dir: dir, engine }
}
impl Fixture {
    async fn listen(&self, tag: &str) -> SocketAddr {
        let Reply::DaemonInfoMethod(info) = self
            .engine
            .handle(Request::DaemonInfoMethod(Default::default()))
            .await
            .unwrap()
        else {
            unreachable!()
        };
        let listener = info.listeners.iter().find(|l| l.tag == tag).unwrap();
        listener.addresses[0].parse().unwrap()
    }
    async fn wait_flows(&self, n: usize) {
        tokio::time::timeout(WAIT, async {
            while self.engine.flow_count() != n {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("flow count");
    }
}

/// Opens a tunnel to `target` through the inbound `tag` (SOCKS5 CONNECT, or
/// HTTP CONNECT for `http-in`; `mixed-in` is asked with SOCKS5).
async fn tunnel(f: &Fixture, tag: &str, target: SocketAddr) -> TcpStream {
    let mut s = TcpStream::connect(f.listen(tag).await).await.unwrap();
    s.set_nodelay(true).unwrap();
    if tag == "http-in" {
        s.write_all(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(s.read_u8().await.unwrap());
        }
        assert!(head.starts_with(b"HTTP/1.1 200"), "{head:?}");
        return s;
    }
    s.write_all(&[5, 1, 0]).await.unwrap();
    let mut choice = [0; 2];
    s.read_exact(&mut choice).await.unwrap();
    let SocketAddr::V4(v4) = target else {
        unreachable!()
    };
    let mut request = vec![5, 1, 0, 1];
    request.extend_from_slice(&v4.ip().octets());
    request.extend_from_slice(&v4.port().to_be_bytes());
    s.write_all(&request).await.unwrap();
    let mut reply = [0; 10];
    s.read_exact(&mut reply).await.unwrap();
    assert_eq!(reply[1], 0, "SOCKS5 reply");
    s
}

async fn assert_reset(stream: &mut TcpStream) {
    let mut rest = Vec::new();
    let err = tokio::time::timeout(WAIT, stream.read_to_end(&mut rest))
        .await
        .expect("connection ends")
        .expect_err("an aborted flow resets the connection");
    assert_eq!(err.kind(), io::ErrorKind::ConnectionReset);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_inbound_relays_both_directions_and_counts_them() {
    let echo = echo_server().await;
    let f = start(&config(&["d1", "d2"]), None).await;
    let mut events = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let payload: Vec<u8> = (0..(4 << 20)).map(|i| (i % 251) as u8).collect();
    for tag in ["socks-in", "http-in", "mixed-in"] {
        let (mut r, mut w) = tunnel(&f, tag, echo).await.into_split();
        let mut back = Vec::new();
        tokio::join!(
            async {
                w.write_all(&payload).await.unwrap();
                w.shutdown().await.unwrap();
            },
            async { r.read_to_end(&mut back).await.unwrap() },
        );
        assert!(back == payload, "{tag}: echoed bytes differ");
        let end = flow_end(&mut events).await;
        assert_eq!(end.reason, FlowEndReason::Completed, "{tag}");
        let n = payload.len() as u64;
        assert_eq!((end.uploaded_bytes, end.downloaded_bytes), (n, n), "{tag}");
        let detail = end.detail.expect("detail");
        assert_eq!(detail.remote, Some(echo.to_string()), "{tag}");
        assert_eq!(detail.closed_by, Some(ClosedBy::Client), "{tag}");
        assert!(detail.session.is_none() && detail.handshake.is_none());
    }
    f.engine.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_side_that_ends_first_and_the_first_request_are_recorded() {
    // Answers one request and ends its side first.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(stream.read_u8().await.unwrap());
        }
        stream
            .write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
            .await
            .unwrap();
        stream.shutdown().await.unwrap();
        let _ = stream.read_to_end(&mut Vec::new()).await;
    });
    let f = start(&config(&["d1", "d2"]), None).await;
    let mut events = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let mut client = tunnel(&f, "socks-in", server).await;
    client
        .write_all(b"GET / HTTP/1.1\r\nHost: example.test\r\n\r\n")
        .await
        .unwrap();
    client.read_to_end(&mut Vec::new()).await.unwrap();
    client.shutdown().await.unwrap();
    let end = flow_end(&mut events).await;
    assert_eq!(end.reason, FlowEndReason::Completed);
    let detail = end.detail.expect("detail");
    assert_eq!(detail.closed_by, Some(ClosedBy::Remote));
    assert_eq!(detail.remote, Some(server.to_string()));
    // A direction spliced from the start (Linux) shows none of its data.
    if !cfg!(target_os = "linux") {
        let handshake = detail.handshake.expect("the request's Host");
        assert_eq!(handshake.host.as_deref(), Some("example.test"));
    }
    f.engine.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_a_flow_aborts_both_sides() {
    let echo = echo_server().await;
    let f = start(&config(&["d1", "d2"]), None).await;
    let mut events = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let mut client = tunnel(&f, "socks-in", echo).await;
    client.write_all(b"hello").await.unwrap();
    let mut got = [0; 5];
    client.read_exact(&mut got).await.unwrap();
    let Reply::FlowsClose(closed) = f
        .engine
        .handle(Request::FlowsClose(CloseFlows {
            selection: CloseSelection::Page(Box::new(FlowPage {
                scope: Default::default(),
                offset: 0,
                limit: 10,
                filter: Default::default(),
                sort: Default::default(),
                since_ms: None,
                until_ms: None,
            })),
        }))
        .await
        .unwrap()
    else {
        unreachable!()
    };
    assert_eq!(closed.closed, 1);
    assert_reset(&mut client).await;
    let end = flow_end(&mut events).await;
    assert_eq!(end.reason, FlowEndReason::Closed);
    assert_eq!(end.detail.unwrap().closed_by, Some(ClosedBy::Kernel));
    f.wait_flows(0).await;
    f.engine.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_flows_are_aborted() {
    let echo = echo_server().await;
    let f = start(&config(&["d1", "d2"]), Some(Duration::from_millis(200))).await;
    let mut events = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let mut client = tunnel(&f, "socks-in", echo).await;
    for _ in 0..3 {
        tokio::time::sleep(Duration::from_millis(80)).await;
        client.write_all(b"k").await.unwrap();
        assert_eq!(client.read_u8().await.unwrap(), b'k');
    }
    assert_eq!(f.engine.flow_count(), 1, "activity resets the timer");
    assert_reset(&mut client).await;
    let end = flow_end(&mut events).await;
    assert_eq!(end.reason, FlowEndReason::IdleTimeout);
    assert_eq!((end.uploaded_bytes, end.downloaded_bytes), (3, 3));
    assert_eq!(end.detail.unwrap().closed_by, Some(ClosedBy::Idle));
    f.engine.shutdown();
}

/// One echoed exchange, proving the flow is up.
async fn exchange(client: &mut TcpStream, message: &[u8]) {
    client.write_all(message).await.unwrap();
    let mut got = vec![0; message.len()];
    client.read_exact(&mut got).await.unwrap();
    assert_eq!(got, message);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_disconnecting_reload_aborts_flows_through_the_replaced_selector() {
    let echo = echo_server().await;
    let f = start(&config(&["d1", "d2"]), None).await;
    let mut events = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let mut client = tunnel(&f, "socks-in", echo).await;
    exchange(&mut client, b"before").await;
    f.engine
        .apply(
            f.engine.generation(),
            &rivulet_control::types::ConfigInput::Config(config(&["d2"])),
            Some(FlowPolicy::Interrupt),
            Some("test".into()),
        )
        .await
        .unwrap();
    assert_reset(&mut client).await;
    assert_eq!(flow_end(&mut events).await.reason, FlowEndReason::Reload);
    let mut client = tunnel(&f, "socks-in", echo).await;
    exchange(&mut client, b"after").await;
    f.engine.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn switching_the_selector_aborts_flows_on_the_old_member() {
    let echo = echo_server().await;
    let f = start(&config(&["d1", "d2"]), None).await;
    let mut events = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let mut client = tunnel(&f, "socks-in", echo).await;
    exchange(&mut client, b"before").await;
    f.engine.select("s", "d2").await.unwrap();
    assert_reset(&mut client).await;
    assert_eq!(
        flow_end(&mut events).await.reason,
        FlowEndReason::SelectorChanged
    );
    let mut client = tunnel(&f, "socks-in", echo).await;
    exchange(&mut client, b"after").await;
    f.engine.shutdown();
}
