//! Manual latency tests (`outbounds.test`) through direct outbounds to a
//! loopback HTTP server: what is measured, failures, selector expansion,
//! merged requests and the persisted last results.
mod support;
use rivulet_control::{
    Event, EventKind, EventSource, Handler, Notice, Update,
    methods::{Reply, Request},
    types::{Empty, LatencyErrorKind, LatencyResult, LatencyTest, RuntimeState},
};
use rivulet_engine::EngineError;
use serde_json::json;
use std::{
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use support::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

/// A loopback HTTP/1.1 server answering by path:
///
/// - `/204`: `204` at once;
/// - `/slow`: `204` after 300 ms;
/// - `/503`: `503` at once;
/// - `/hang`: nothing;
/// - `/garbage`: a line that is not HTTP;
/// - `/close`: closes the connection.
///
/// It answers requests one after another on a connection. After answering
/// one with `Connection: close` it keeps the connection open for 5
/// seconds, so a test that waited for more than the head would be slow.
/// Counts connections.
struct Server {
    addr: SocketAddr,
    connections: Arc<AtomicUsize>,
}
impl Server {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let connections = Arc::new(AtomicUsize::new(0));
        let count = connections.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                count.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    loop {
                        let mut head = Vec::new();
                        let mut buf = [0u8; 1024];
                        while !head.ends_with(b"\r\n\r\n") {
                            match stream.read(&mut buf).await {
                                Ok(0) | Err(_) => return,
                                Ok(n) => head.extend_from_slice(&buf[..n]),
                            }
                        }
                        let head = String::from_utf8_lossy(&head).into_owned();
                        assert!(head.starts_with("HEAD /"), "{head}");
                        assert!(head.contains("\r\nHost: 127.0.0.1:"), "{head}");
                        let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
                        let answer: &[u8] = match path.as_str() {
                            "/204" => b"HTTP/1.1 204 No Content\r\n\r\n",
                            "/slow" => {
                                tokio::time::sleep(Duration::from_millis(300)).await;
                                b"HTTP/1.1 204 No Content\r\n\r\n"
                            }
                            "/503" => {
                                b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n"
                            }
                            "/garbage" => b"SSH-2.0-OpenSSH\r\n\r\n",
                            "/close" => return,
                            _ => &[],
                        };
                        let _ = stream.write_all(answer).await;
                        if head.contains("\r\nConnection: close\r\n") {
                            tokio::time::sleep(Duration::from_secs(5)).await;
                            return;
                        }
                    }
                });
            }
        });
        Self { addr, connections }
    }
    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }
}

fn config(server: &Server) -> String {
    json!({
        "nodes": [{"type": "direct", "name": "a"},
          {"type": "direct", "name": "b"},
          {"type": "direct", "name": "c"},
          {"type": "block", "name": "no"}],
        "groups": [{"type": "selector", "name": "s", "members": ["a", "b"]},
          {"type": "selector", "name": "outer", "members": ["s", "c", "a"]}],
        "final": "a",
        "latency_test": {"url": server.url("/204"), "timeout": "2s"},
    })
    .to_string()
}

fn request(outbounds: &[&str]) -> LatencyTest {
    LatencyTest {
        outbounds: outbounds.iter().map(|t| (*t).to_owned()).collect(),
        ..LatencyTest::default()
    }
}

async fn test(f: &Fixture, request: LatencyTest) -> Result<Vec<LatencyResult>, EngineError> {
    match f.engine.handle(Request::OutboundsTest(request)).await {
        Ok(Reply::OutboundsTest(results)) => Ok(results),
        Ok(other) => panic!("{other:?}"),
        Err(e) => Err(EngineError::InvalidRequest(format!(
            "{} {}",
            e.code, e.message
        ))),
    }
}

async fn state(f: &Fixture) -> RuntimeState {
    match f.engine.handle(Request::StateGet(Empty {})).await {
        Ok(Reply::StateGet(state)) => state,
        other => panic!("{other:?}"),
    }
}

fn kind(result: &LatencyResult) -> Option<LatencyErrorKind> {
    result.error.as_ref().map(|e| e.kind)
}

#[tokio::test]
async fn measures_up_to_the_response_head() {
    let server = Server::start().await;
    let f = start(&config(&server)).await;
    let started = Instant::now();
    let results = test(
        &f,
        LatencyTest {
            url: Some(server.url("/slow")),
            ..request(&["a"])
        },
    )
    .await
    .unwrap();
    let elapsed = started.elapsed();
    assert_eq!(results.len(), 1);
    let result = &results[0];
    assert_eq!(result.outbound, "a");
    assert_eq!(result.url, server.url("/slow"));
    assert_eq!(result.status, Some(204));
    assert_eq!(result.error, None);
    let cold = result.cold_ms.expect("a latency");
    assert!((300..2000).contains(&cold), "{cold} ms");
    // The second request on the same connection waits for the server
    // again (on loopback connecting costs next to nothing, so it may come
    // out a little longer than the first).
    let unified = result.unified_ms.expect("a second request");
    assert!((300..cold + 100).contains(&unified), "{unified} ms");
    let segments = result.segments.as_ref().expect("segments");
    assert_eq!(segments.resolve_ms, Some(0), "{segments:?}");
    assert_eq!(segments.handshake_ms, Some(0), "{segments:?}");
    assert!(segments.request_ms.unwrap() >= 300, "{segments:?}");
    // One connection for both requests.
    assert_eq!(server.connections.load(Ordering::SeqCst), 1);
    // The server keeps the connection open for 5 seconds after the last
    // head.
    assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
    assert!(result.tested_at_ms > 0);
}

#[tokio::test]
async fn failures_name_the_stage() {
    let server = Server::start().await;
    let f = start(&config(&server)).await;
    let with = |url: String, timeout_ms: Option<u64>| LatencyTest {
        url: Some(url),
        timeout_ms,
        ..request(&["a"])
    };

    let r = &test(&f, with(server.url("/503"), None)).await.unwrap()[0];
    assert_eq!(kind(r), Some(LatencyErrorKind::Status));
    assert_eq!(r.status, Some(503));
    assert_eq!(r.cold_ms, None);
    assert_eq!(r.unified_ms, None);
    assert_eq!(r.error.as_ref().unwrap().message, "HTTP 503");

    let started = Instant::now();
    let r = &test(&f, with(server.url("/hang"), Some(300)))
        .await
        .unwrap()[0];
    assert_eq!(kind(r), Some(LatencyErrorKind::Timeout), "{r:?}");
    assert!(started.elapsed() < Duration::from_secs(2));

    for path in ["/garbage", "/close"] {
        let r = &test(&f, with(server.url(path), None)).await.unwrap()[0];
        assert_eq!(kind(r), Some(LatencyErrorKind::Http), "{path}: {r:?}");
    }

    // TLS to a server that does not speak it.
    let plain = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let plain_addr = plain.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = plain.accept().await {
            let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
        }
    });
    let r = &test(&f, with(format!("https://{plain_addr}/204"), None))
        .await
        .unwrap()[0];
    assert_eq!(kind(r), Some(LatencyErrorKind::Tls), "{r:?}");

    // Nothing listens on the port.
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let r = &test(&f, with(format!("http://127.0.0.1:{port}/"), None))
        .await
        .unwrap()[0];
    assert_eq!(kind(r), Some(LatencyErrorKind::Connect), "{r:?}");
    assert!(
        r.error.as_ref().unwrap().message.contains("refused"),
        "{r:?}"
    );

    let r = &test(&f, request(&["no"])).await.unwrap()[0];
    assert_eq!(kind(r), Some(LatencyErrorKind::Blocked));

    // Bad requests fail as a whole, before anything is tested.
    let before = server.connections.load(Ordering::SeqCst);
    for bad in [
        request(&["a", "missing"]),
        with("ftp://example.com/".into(), None),
        with(server.url("/204"), Some(0)),
        with(server.url("/204"), Some(60_001)),
    ] {
        assert!(test(&f, bad).await.is_err());
    }
    assert_eq!(server.connections.load(Ordering::SeqCst), before);
}

#[tokio::test]
async fn selectors_expand_to_their_members_once() {
    let server = Server::start().await;
    let f = start(&config(&server)).await;
    let tags = |results: Vec<LatencyResult>| -> Vec<String> {
        results.into_iter().map(|r| r.outbound).collect()
    };
    // outer → s (a, b), c, a: nested and each once.
    assert_eq!(
        tags(test(&f, request(&["outer"])).await.unwrap()),
        ["a", "b", "c"]
    );
    assert_eq!(
        tags(test(&f, request(&["c", "s", "no"])).await.unwrap()),
        ["c", "a", "b", "no"]
    );
    // No tags: the members of every selector.
    assert_eq!(tags(test(&f, request(&[])).await.unwrap()), ["a", "b", "c"]);

    let state = state(&f).await;
    assert_eq!(state.groups["s"].members, ["a", "b"]);
    assert_eq!(state.groups["outer"].members, ["s", "c", "a"]);
}

#[tokio::test]
async fn concurrent_requests_share_one_test() {
    let server = Server::start().await;
    let f = start(&config(&server)).await;
    let slow = || LatencyTest {
        url: Some(server.url("/slow")),
        ..request(&["a"])
    };
    let (first, second) = tokio::join!(test(&f, slow()), test(&f, slow()));
    let (first, second) = (first.unwrap(), second.unwrap());
    assert_eq!(first, second);
    assert_eq!(server.connections.load(Ordering::SeqCst), 1);
    // Once it ended, the next request tests again.
    test(&f, slow()).await.unwrap();
    assert_eq!(server.connections.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn last_results_persist_and_follow_the_configuration() {
    let server = Server::start().await;
    let f = start(&config(&server)).await;
    assert!(state(&f).await.latency.is_empty());
    let mut events = f.engine.events().subscribe(&[EventKind::LatencyTested]);
    let results = test(&f, request(&["s"])).await.unwrap();
    for _ in 0..2 {
        let Update::Event(Notice {
            generation,
            event: Event::LatencyTested(result),
            ..
        }) = tokio::time::timeout(WAIT, events.recv()).await.unwrap()
        else {
            panic!("expected latency_tested");
        };
        assert_eq!(generation, f.engine.generation());
        assert!(results.contains(&result), "{result:?}");
    }
    let last = state(&f).await.latency;
    assert_eq!(last.keys().collect::<Vec<_>>(), ["a", "b"]);
    assert_eq!(last["a"], results[0]);

    // Kept across a restart.
    let f = f.restart(&config(&server)).await;
    assert_eq!(state(&f).await.latency, last);

    // Dropped with the outbound.
    let without_b = config(&server).replace(r#"{"name":"b","type":"direct"},"#, "");
    let without_b = without_b.replace(r#"["a","b"]"#, r#"["a"]"#);
    assert!(!without_b.contains(r#""b""#), "{without_b}");
    f.apply(&without_b, None).await.unwrap();
    assert_eq!(state(&f).await.latency.keys().collect::<Vec<_>>(), ["a"]);
    let f = f.restart(&without_b).await;
    assert_eq!(state(&f).await.latency.keys().collect::<Vec<_>>(), ["a"]);
}

/// How long one site takes through a node answers whoever asked; the node's
/// own number stays what the configured address gave.
#[tokio::test]
async fn a_test_of_another_address_leaves_the_last_results() {
    let server = Server::start().await;
    let f = start(&config(&server)).await;
    let slow = |outbound: &str| LatencyTest {
        url: Some(server.url("/slow")),
        ..request(&[outbound])
    };
    let mut notices = f.engine.events().subscribe(&[EventKind::LatencyTested]);
    assert!(test(&f, slow("a")).await.unwrap()[0].error.is_none());
    assert!(state(&f).await.latency.is_empty());
    let own = test(&f, request(&["a"])).await.unwrap();
    assert!(test(&f, slow("a")).await.unwrap()[0].cold_ms.unwrap() >= 300);
    assert_eq!(state(&f).await.latency["a"], own[0]);
    // Only the configured address was announced.
    let Update::Event(Notice {
        event: Event::LatencyTested(result),
        ..
    }) = tokio::time::timeout(WAIT, notices.recv()).await.unwrap()
    else {
        panic!()
    };
    assert_eq!(result, own[0]);
    assert!(
        tokio::time::timeout(Duration::from_millis(20), notices.recv())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn results_of_rebuilt_outbounds_are_dropped() {
    let server = Server::start().await;
    let base = config(&server);
    let mut value: serde_json::Value = serde_json::from_str(&base).unwrap();
    let f = start(&base).await;
    let tested = |f: &Fixture| {
        let f = f.engine.clone();
        async move {
            match f.handle(Request::StateGet(Empty {})).await {
                Ok(Reply::StateGet(state)) => state.latency.into_keys().collect::<Vec<_>>(),
                other => panic!("{other:?}"),
            }
        }
    };
    test(&f, request(&["a", "b", "c"])).await.unwrap();
    assert_eq!(tested(&f).await, ["a", "b", "c"]);

    // A change that rebuilds nothing keeps them.
    value["latency_test"]["timeout"] = json!("3s");
    f.apply(&value.to_string(), None).await.unwrap();
    assert_eq!(tested(&f).await, ["a", "b", "c"]);

    // Its own configuration: only b goes.
    value["nodes"][1] = json!({"name":"b", "type":"fake", "label":"b"});
    f.apply(&value.to_string(), None).await.unwrap();
    assert_eq!(tested(&f).await, ["a", "c"]);

    // A rebuild for another reason (dns.strategy rebuilds direct outbounds).
    value["dns"] = json!({"strategy": "ipv4_only"});
    f.apply(&value.to_string(), None).await.unwrap();
    assert!(tested(&f).await.is_empty());

    // Changed while the daemon was down: compared with the configuration
    // the result was measured on.
    test(&f, request(&["a", "b"])).await.unwrap();
    value["nodes"][0] = json!({"name":"a", "type":"fake", "label":"a"});
    let f = f.restart(&value.to_string()).await;
    assert_eq!(tested(&f).await, ["b"]);
}

#[tokio::test]
async fn a_network_change_separates_in_flight_tests_and_discards_the_old_result() {
    let server = Server::start().await;
    let f = start(&config(&server).replace("/204", "/slow")).await;
    let slow = || request(&["a"]);
    let mut notices = f.engine.events().subscribe(&[EventKind::LatencyTested]);
    let next = async {
        tokio::time::timeout(WAIT, async {
            while server.connections.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        f.engine.report_network_change();
        test(&f, slow()).await.unwrap()
    };
    let (old, fresh) = tokio::join!(test(&f, slow()), next);
    assert_eq!(kind(&old.unwrap()[0]), Some(LatencyErrorKind::Connect));
    assert!(fresh[0].error.is_none());
    assert_eq!(server.connections.load(Ordering::SeqCst), 2);
    let Update::Event(Notice {
        event: Event::LatencyTested(result),
        ..
    }) = tokio::time::timeout(WAIT, notices.recv()).await.unwrap()
    else {
        panic!()
    };
    assert_eq!(result, fresh[0]);
    assert!(
        tokio::time::timeout(Duration::from_millis(20), notices.recv())
            .await
            .is_err()
    );
}
