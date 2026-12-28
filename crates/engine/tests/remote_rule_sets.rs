//! Remote rule sets: first download, cached starts, conditional updates,
//! validation, the schedule, the startup wait, `download_detour`, HTTPS
//! (HTTP/1.1 and HTTP/2) and hot reload. Every server is on loopback.
#[path = "support/https.rs"]
mod https;
mod support;
use https::tls;
use rivulet_control::{
    Event, EventKind, EventSource, Handler, Notice, Update,
    methods::{Reply, Request},
    types::{Explain, ExplainSubject, LogQuery, RuleSetResult, RuleSetStatus, RuleSetType},
};
use rivulet_core::addr::Target;
use rivulet_engine::{Engine, EngineError};
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use support::*;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpListener,
};

/// What the test server answers.
#[derive(Default)]
struct State {
    status: Mutex<Option<u16>>,
    body: Mutex<Vec<u8>>,
    etag: Mutex<Option<String>>,
    /// Request heads, oldest first.
    heads: Mutex<Vec<String>>,
    /// Accept connections and never answer.
    hang: Mutex<bool>,
}
impl State {
    fn set(&self, body: &[u8], etag: Option<&str>) {
        *self.body.lock().unwrap() = body.to_vec();
        *self.etag.lock().unwrap() = etag.map(str::to_owned);
    }
    fn heads(&self) -> Vec<String> {
        self.heads.lock().unwrap().clone()
    }
    /// The status, headers and body for a request head.
    fn answer(&self, head: &str) -> (u16, Vec<(String, String)>, Vec<u8>) {
        self.heads.lock().unwrap().push(head.to_owned());
        if let Some(status) = *self.status.lock().unwrap() {
            return (status, vec![], vec![]);
        }
        let etag = self.etag.lock().unwrap().clone();
        let lower = head.to_ascii_lowercase();
        if let Some(etag) = &etag
            && lower.contains(&format!("if-none-match: {}", etag.to_ascii_lowercase()))
        {
            return (304, vec![], vec![]);
        }
        let mut headers = vec![];
        if let Some(etag) = etag {
            headers.push(("etag".into(), etag));
            headers.push((
                "last-modified".into(),
                "Wed, 02 Dec 2026 00:00:00 GMT".into(),
            ));
        }
        (200, headers, self.body.lock().unwrap().clone())
    }
}

fn set_for(domain: &str) -> Vec<u8> {
    json!({"version": 3, "rules": [{"domain": [domain]}]})
        .to_string()
        .into_bytes()
}

async fn serve_h1<S: AsyncRead + AsyncWrite + Unpin>(mut io: S, state: Arc<State>) {
    let mut head = Vec::new();
    let mut byte = [0];
    while !head.ends_with(b"\r\n\r\n") {
        if io.read(&mut byte).await.unwrap_or(0) == 0 {
            return;
        }
        head.push(byte[0]);
    }
    if *state.hang.lock().unwrap() {
        tokio::time::sleep(Duration::from_secs(3600)).await;
        return;
    }
    let (status, headers, body) = state.answer(&String::from_utf8_lossy(&head));
    let mut out = format!("HTTP/1.1 {status} X\r\n");
    for (name, value) in headers {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    // Chunked bodies exercise the client's decoder.
    out.push_str("transfer-encoding: chunked\r\nconnection: close\r\n\r\n");
    let mut bytes = out.into_bytes();
    for chunk in body.chunks(7) {
        bytes.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
        bytes.extend_from_slice(chunk);
        bytes.extend_from_slice(b"\r\n");
    }
    bytes.extend_from_slice(b"0\r\n\r\n");
    let _ = io.write_all(&bytes).await;
    let _ = io.shutdown().await;
}

async fn serve_h2<S: AsyncRead + AsyncWrite + Unpin>(io: S, state: Arc<State>) {
    let Ok(mut connection) = h2::server::handshake(io).await else {
        return;
    };
    while let Some(Ok((request, mut respond))) = connection.accept().await {
        let mut head = format!("GET {} HTTP/2\r\n", request.uri());
        for (name, value) in request.headers() {
            head.push_str(&format!("{name}: {}\r\n", value.to_str().unwrap_or("")));
        }
        let (status, headers, body) = state.answer(&head);
        let mut response = http::Response::builder().status(status);
        for (name, value) in headers {
            response = response.header(name, value);
        }
        let mut send = respond
            .send_response(response.body(()).unwrap(), body.is_empty())
            .unwrap();
        if !body.is_empty() {
            send.send_data(body.into(), true).unwrap();
        }
    }
}

enum Scheme {
    Http,
    Https(Box<rivulet_tls::ServerConfig>),
}

/// A loopback rule-set server; returns its address.
async fn server(state: Arc<State>, scheme: Scheme) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let tls = match scheme {
        Scheme::Http => None,
        Scheme::Https(config) => Some(Arc::new(*config)),
    };
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (state, tls) = (state.clone(), tls.clone());
            tokio::spawn(async move {
                match tls {
                    None => serve_h1(stream, state).await,
                    Some(tls) => {
                        let Ok(stream) = tls.accept(stream).await else {
                            return;
                        };
                        if stream.alpn() == Some(b"h2") {
                            serve_h2(stream, state).await;
                        } else {
                            serve_h1(stream, state).await;
                        }
                    }
                }
            });
        }
    });
    addr
}

/// A configuration routing the remote rule set `listed` to `a`, the rest
/// to `b`; `extra` is merged into the rule set's definition.
fn config(url: &str, extra: Value) -> String {
    let mut set = json!({"name": "listed", "type": "remote", "format": "source", "url": url});
    for (k, v) in extra.as_object().unwrap() {
        set[k] = v.clone();
    }
    json!({

        "nodes": [
            {"type": "fake", "name": "a", "label": "a"},
            {"type": "fake", "name": "b", "label": "b"},
        ],
        "rule_sets": [set],
            "rules": [{"rule_set": "listed", "to": "a"},{"ip_cidr":"127.0.0.0/8","to":"direct"}],
            "final": "b",
    })
    .to_string()
}

async fn outbound_for(engine: &Engine, destination: &str) -> String {
    let Reply::RouteExplain(v) = engine
        .handle(Request::RouteExplain(Explain::from(
            ExplainSubject::Destination(destination.into()),
        )))
        .await
        .unwrap()
    else {
        unreachable!()
    };
    v["route"]["outbound"].as_str().unwrap().to_string()
}

async fn status(engine: &Engine) -> RuleSetStatus {
    let Reply::RuleSetList(mut list) = engine
        .handle(Request::RuleSetList(Default::default()))
        .await
        .unwrap()
    else {
        unreachable!()
    };
    assert_eq!(list.len(), 1);
    list.pop().unwrap()
}

async fn update(engine: &Engine) -> RuleSetStatus {
    engine.update_rule_sets(&[]).await.unwrap().pop().unwrap()
}

fn warnings(engine: &Engine) -> Vec<String> {
    engine
        .logs(&LogQuery {
            limit: 1000,
            level: None,
            before_seq: None,
        })
        .entries
        .into_iter()
        .map(|e| e.message)
        .collect()
}

async fn eventually(what: &str, mut done: impl AsyncFnMut() -> bool) {
    tokio::time::timeout(WAIT, async {
        while !done().await {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}"));
}

#[tokio::test]
async fn downloads_at_startup_and_starts_from_the_cache_later() {
    let state = Arc::new(State::default());
    state.set(&set_for("example.org"), Some("\"v1\""));
    let addr = server(state.clone(), Scheme::Http).await;
    let url = format!("http://{addr}/listed.json");
    let f = start_listening(&config(&url, json!({}))).await;
    assert_eq!(outbound_for(&f.engine, "example.org:443").await, "a");
    assert_eq!(outbound_for(&f.engine, "example.net:443").await, "b");
    let s = status(&f.engine).await;
    assert_eq!(s.kind, RuleSetType::Remote);
    assert_eq!(s.source, url);
    assert_eq!(s.entries, 1);
    assert_eq!(s.result, Some(RuleSetResult::Updated));
    assert!(s.path.as_deref().unwrap().contains("rule-sets"), "{s:?}");
    assert!(s.updated_at_ms.is_some() && s.checked_at_ms.is_some());
    // About a day later, with up to a tenth more.
    let next = s.next_update_ms.unwrap() - s.checked_at_ms.unwrap();
    assert!((86_400_000..=95_040_000).contains(&next), "{next}");
    assert_eq!(f.engine.generation(), 1);
    // A restart uses the cache without asking the server.
    let checked = s.checked_at_ms;
    let requests = state.heads().len();
    let f = f.restart(&config(&url, json!({}))).await;
    assert_eq!(outbound_for(&f.engine, "example.org:443").await, "a");
    assert_eq!(state.heads().len(), requests);
    let s = status(&f.engine).await;
    assert_eq!(s.checked_at_ms, checked);
    assert_eq!(s.entries, 1);
    assert_eq!(s.result, None);
    assert!(s.next_update_ms.is_some());
}

/// OPEN and CLOSE distinguish successive opens even when inotify coalesces
/// identical events. Watching only the cached body excludes metadata reads.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn intact_rule_set_is_read_once_at_startup_and_never_on_304() {
    use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
    use std::mem::MaybeUninit;

    let state = Arc::new(State::default());
    state.set(&set_for("cached.test"), Some("\"v1\""));
    let addr = server(state.clone(), Scheme::Http).await;
    let cfg = config(&format!("http://{addr}/cached.json"), json!({}));
    let f = start_listening(&cfg).await;
    let path = status(&f.engine).await.path.unwrap();
    let watch = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC).unwrap();
    inotify::add_watch(&watch, path, WatchFlags::OPEN | WatchFlags::CLOSE_NOWRITE).unwrap();
    let opens = || {
        let mut buffer = [MaybeUninit::uninit(); 512];
        let mut events = inotify::Reader::new(&watch, &mut buffer);
        let mut n = 0;
        loop {
            match events.next() {
                Ok(event) => n += usize::from(event.events().contains(ReadFlags::OPEN)),
                Err(rustix::io::Errno::AGAIN) => return n,
                Err(e) => panic!("{e}"),
            }
        }
    };
    let f = f.restart(&cfg).await;
    assert_eq!(opens(), 1);
    assert_eq!(outbound_for(&f.engine, "cached.test:443").await, "a");
    assert_eq!(
        update(&f.engine).await.result,
        Some(RuleSetResult::NotModified)
    );
    assert_eq!(opens(), 0);
}

#[tokio::test]
async fn starts_from_the_cache_while_the_server_is_down() {
    let state = Arc::new(State::default());
    state.set(&set_for("example.org"), None);
    let addr = server(state.clone(), Scheme::Http).await;
    let url = format!("http://{addr}/listed.json");
    let f = start_listening(&config(&url, json!({}))).await;
    f.engine.shutdown();
    // The server stops answering.
    *state.hang.lock().unwrap() = true;
    let cache = f.dir.path().join("cache");
    let moved = config(&url, json!({}));
    let f = f.restart(&moved).await;
    assert_eq!(outbound_for(&f.engine, "example.org:443").await, "a");
    assert!(cache.join("rule-sets").read_dir().unwrap().count() >= 2);
}

#[tokio::test]
async fn conditional_requests_keep_the_cached_copy() {
    let state = Arc::new(State::default());
    state.set(&set_for("example.org"), Some("\"v1\""));
    let addr = server(state.clone(), Scheme::Http).await;
    let f = start_listening(&config(&format!("http://{addr}/listed.json"), json!({}))).await;
    let path = status(&f.engine).await.path.unwrap();
    let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
    let mut events = f.engine.events().subscribe(&[EventKind::RuleSetUpdated]);
    // The first download replaced the empty set at startup.
    let revision = f.engine.snapshot().rule_sets_revision();
    assert_eq!(revision, 1);
    let s = update(&f.engine).await;
    assert_eq!(s.result, Some(RuleSetResult::NotModified));
    let head = state.heads().pop().unwrap().to_ascii_lowercase();
    assert!(head.contains("if-none-match: \"v1\""), "{head}");
    assert_eq!(
        std::fs::metadata(&path).unwrap().modified().unwrap(),
        modified
    );
    assert_eq!(f.engine.snapshot().rule_sets_revision(), revision);
    // New content under a new tag replaces it and announces the update.
    state.set(&set_for("example.net"), Some("\"v2\""));
    let s = update(&f.engine).await;
    assert_eq!(s.result, Some(RuleSetResult::Updated));
    assert_eq!(outbound_for(&f.engine, "example.net:443").await, "a");
    assert_eq!(outbound_for(&f.engine, "example.org:443").await, "b");
    assert_eq!(f.engine.generation(), 1, "the generation stays");
    assert_eq!(f.engine.snapshot().rule_sets_revision(), revision + 1);
    match tokio::time::timeout(WAIT, events.recv()).await.unwrap() {
        Update::Event(Notice {
            event: Event::RuleSetUpdated(tag),
            ..
        }) => assert_eq!(tag, "listed"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn unusable_cached_rules_are_downloaded_without_validators() {
    for trigger in ["update", "restart", "apply"] {
        for remove in [false, true] {
            let state = Arc::new(State::default());
            let body = set_for("restored.test");
            state.set(&body, Some("\"v1\""));
            let addr = server(state.clone(), Scheme::Http).await;
            let cfg = config(&format!("http://{addr}/listed.json"), json!({}));
            let f = start_listening(&cfg).await;
            let path = status(&f.engine).await.path.unwrap();
            if remove {
                std::fs::remove_file(&path).unwrap();
            } else {
                std::fs::write(&path, b"broken rules").unwrap();
            }
            let f = match trigger {
                "restart" => f.restart(&cfg).await,
                "apply" => {
                    f.apply(r#"{"final":"direct"}"#, None).await.unwrap();
                    f.apply(&cfg, None).await.unwrap();
                    f
                }
                _ => {
                    update(&f.engine).await;
                    f
                }
            };
            let heads = state.heads();
            assert_eq!(heads.len(), 2, "{heads:?}");
            let head = heads.last().unwrap().to_ascii_lowercase();
            assert!(!head.contains("if-none-match") && !head.contains("if-modified-since"));
            let s = status(&f.engine).await;
            assert_eq!(s.result, Some(RuleSetResult::Updated));
            let code = if remove {
                "resource.read"
            } else {
                "rule_set.invalid_content"
            };
            assert_eq!(s.details.unwrap().code.as_str(), code);
            assert!(
                warnings(&f.engine)
                    .iter()
                    .any(|line| line.contains(code) && line.contains("restored"))
            );
            assert_eq!(std::fs::read(path).unwrap(), body);
            assert_eq!(outbound_for(&f.engine, "restored.test:443").await, "a");
            assert_eq!(
                update(&f.engine).await.result,
                Some(RuleSetResult::NotModified)
            );
            let next = state.heads().pop().unwrap().to_ascii_lowercase();
            assert!(next.contains("if-none-match") && next.contains("if-modified-since"));
        }
    }
}

#[tokio::test]
async fn invalid_content_does_not_replace_the_cache() {
    let state = Arc::new(State::default());
    state.set(&set_for("example.org"), None);
    let addr = server(state.clone(), Scheme::Http).await;
    let f = start_listening(&config(&format!("http://{addr}/listed.json"), json!({}))).await;
    let path = status(&f.engine).await.path.unwrap();
    let before = std::fs::read(&path).unwrap();
    let mut failures = f.engine.events().subscribe(&[EventKind::RuleSetFailed]);
    state.set(b"{\"version\": 3, \"rules\": [{\"nonsense\": 1}]}", None);
    let s = update(&f.engine).await;
    let failure = match tokio::time::timeout(WAIT, failures.recv()).await {
        Ok(Update::Event(Notice {
            event: Event::RuleSetFailed(failure),
            ..
        })) => failure,
        other => panic!("{other:?}"),
    };
    assert_eq!(failure.tag, "listed");
    assert_eq!(
        failure.category,
        rivulet_control::RuleSetErrorKind::InvalidContent
    );
    assert_eq!(failure.fallback, rivulet_control::RuleSetFallback::Cached);
    assert_eq!(
        failure.details,
        Some(rivulet_core::reason::Reason::rule_set_invalid_content())
    );
    assert_eq!(failure.details, s.details);
    assert_eq!(failure.next_attempt_ms, s.next_update_ms);
    assert!(failure.error.contains("invalid content"), "{failure:?}");
    assert_eq!(s.result, Some(RuleSetResult::Failed));
    assert!(
        s.error.as_deref().unwrap().contains("invalid content"),
        "{s:?}"
    );
    assert_eq!(s.category, Some(failure.category));
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(outbound_for(&f.engine, "example.org:443").await, "a");
    // The retry comes after the first backoff step, not a day later.
    let retry = s.next_update_ms.unwrap() - s.checked_at_ms.unwrap();
    assert!(retry < 40_000, "{retry}");
    assert!(
        warnings(&f.engine)
            .iter()
            .any(|w| w.contains("rule set 'listed' not updated")
                && w.contains("keeping the cached version")),
        "{:?}",
        warnings(&f.engine)
    );
    // Same failure again: one warning and one event only.
    update(&f.engine).await;
    assert!(
        tokio::time::timeout(Duration::from_millis(200), failures.recv())
            .await
            .is_err()
    );
    let count = warnings(&f.engine)
        .iter()
        .filter(|w| w.contains("not updated"))
        .count();
    assert_eq!(count, 1);
}

#[tokio::test]
async fn scheduled_updates_change_routing() {
    let state = Arc::new(State::default());
    state.set(&set_for("example.org"), None);
    let addr = server(state.clone(), Scheme::Http).await;
    let f = start_listening(&config(
        &format!("http://{addr}/listed.json"),
        json!({"update_interval": "1s"}),
    ))
    .await;
    assert_eq!(outbound_for(&f.engine, "example.org:443").await, "a");
    state.set(&set_for("example.net"), None);
    eventually("the scheduled update did not happen", async || {
        outbound_for(&f.engine, "example.net:443").await == "a"
    })
    .await;
    assert_eq!(f.engine.generation(), 1);
}

#[tokio::test]
async fn without_a_cache_startup_waits_only_so_long() {
    let state = Arc::new(State::default());
    *state.hang.lock().unwrap() = true;
    let addr = server(state.clone(), Scheme::Http).await;
    let began = Instant::now();
    let f = start_with_listener(
        &config(&format!("http://{addr}/listed.json"), json!({})),
        |o| {
            o.rule_set_startup_wait = Duration::from_millis(300);
        },
    )
    .await;
    let took = began.elapsed();
    assert!(
        took >= Duration::from_millis(300) && took < WAIT,
        "{took:?}"
    );
    // Running, with the rule set empty.
    assert_eq!(outbound_for(&f.engine, "example.org:443").await, "b");
    let s = status(&f.engine).await;
    assert_eq!((s.entries, s.path.as_deref()), (0, None));
    assert!(
        warnings(&f.engine)
            .iter()
            .any(|w| w.contains("was not downloaded within")),
        "{:?}",
        warnings(&f.engine)
    );
    assert_eq!(
        rivulet_engine::EngineOptions::new("s", "c").rule_set_startup_wait,
        Duration::from_secs(30)
    );
}

#[tokio::test]
async fn a_new_url_is_waited_for_only_so_long() {
    let state = Arc::new(State::default());
    state.set(&set_for("example.org"), None);
    let addr = server(state.clone(), Scheme::Http).await;
    let url = format!("http://{addr}/listed.json");
    let f = start_with_listener(&config(&url, json!({})), |o| {
        o.rule_set_startup_wait = Duration::from_millis(300);
    })
    .await;
    assert_eq!(outbound_for(&f.engine, "example.org:443").await, "a");
    *state.hang.lock().unwrap() = true;
    let began = Instant::now();
    f.apply(&config(&format!("{url}?v=2"), json!({})), None)
        .await
        .unwrap();
    let took = began.elapsed();
    assert!(
        took >= Duration::from_millis(300) && took < WAIT,
        "{took:?}"
    );
    // In effect, empty, with the warning of a startup.
    assert_eq!(outbound_for(&f.engine, "example.org:443").await, "b");
    assert!(
        warnings(&f.engine)
            .iter()
            .any(|w| w.contains("was not downloaded within")),
        "{:?}",
        warnings(&f.engine)
    );
}

#[tokio::test]
async fn a_failed_first_download_starts_empty_with_a_warning() {
    // A port that refuses connections.
    let addr = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap()
    };
    let f = start_listening(&config(&format!("http://{addr}/listed.json"), json!({}))).await;
    assert_eq!(outbound_for(&f.engine, "example.org:443").await, "b");
    let s = status(&f.engine).await;
    assert_eq!(s.result, Some(RuleSetResult::Failed));
    assert!(s.error.as_deref().unwrap().starts_with("connect"), "{s:?}");
    assert!(
        warnings(&f.engine)
            .iter()
            .any(|w| w.contains("not updated") && w.contains("it stays empty")),
        "{:?}",
        warnings(&f.engine)
    );
}

#[tokio::test]
async fn downloads_go_through_the_download_detour() {
    let hub_config = config(
        "http://rules.test/listed.json",
        json!({"download_detour": "a"}),
    );
    let hub = Hub::new();
    let dir = tempfile::tempdir().unwrap();
    let opts = listener_options(&dir);
    let registry = hub.registry();
    let starting = tokio::spawn(async move { Engine::start(registry, opts, &hub_config).await });
    // The fake outbound `a` gets the connection, to the unresolved host.
    let remote = hub.remote().await;
    assert_eq!(remote.name, "a");
    match &remote.target {
        Target::Domain(name, 80) => assert_eq!(name.as_str(), "rules.test"),
        other => panic!("{other:?}"),
    }
    let state = Arc::new(State::default());
    state.set(&set_for("example.org"), None);
    serve_h1(remote.io, state.clone()).await;
    let engine = starting.await.unwrap().unwrap();
    let head = state.heads().pop().unwrap();
    assert!(head.starts_with("GET /listed.json HTTP/1.1\r\n"), "{head}");
    assert!(
        head.to_ascii_lowercase().contains("host: rules.test\r\n"),
        "{head}"
    );
    assert_eq!(outbound_for(&engine, "example.org:443").await, "a");
    assert_eq!(status(&engine).await.download_detour.as_deref(), Some("a"));
    drop(dir);
}

async fn https(alpn: &[&[u8]]) {
    let (ca, server_tls) = tls(alpn);
    let state = Arc::new(State::default());
    state.set(&set_for("example.org"), Some("\"v1\""));
    let addr = server(state.clone(), Scheme::Https(Box::new(server_tls))).await;
    let f = start_with_listener(
        &config(&format!("https://{addr}/listed.json"), json!({})),
        |o| {
            o.download_ca_pem = Some(ca);
        },
    )
    .await;
    assert_eq!(outbound_for(&f.engine, "example.org:443").await, "a");
    let head = state.heads().pop().unwrap();
    let version = if alpn == [b"h2"] {
        "HTTP/2"
    } else {
        "HTTP/1.1"
    };
    assert!(head.lines().next().unwrap().ends_with(version), "{head}");
    assert_eq!(
        update(&f.engine).await.result,
        Some(RuleSetResult::NotModified)
    );
}

#[tokio::test]
async fn https_over_http1() {
    https(&[b"http/1.1"]).await;
}

#[tokio::test]
async fn https_over_http2() {
    https(&[b"h2"]).await;
}

#[tokio::test]
async fn untrusted_certificates_fail() {
    let (_, server_tls) = tls(&[b"http/1.1"]);
    let state = Arc::new(State::default());
    state.set(&set_for("example.org"), None);
    let addr = server(state.clone(), Scheme::Https(Box::new(server_tls))).await;
    let f = start_listening(&config(&format!("https://{addr}/listed.json"), json!({}))).await;
    let s = status(&f.engine).await;
    assert_eq!(s.result, Some(RuleSetResult::Failed));
    assert!(s.error.as_deref().unwrap().starts_with("TLS"), "{s:?}");
    assert!(state.heads().is_empty());
}

#[tokio::test]
async fn unknown_tags_are_refused() {
    let state = Arc::new(State::default());
    state.set(&set_for("example.org"), None);
    let addr = server(state.clone(), Scheme::Http).await;
    let f = start_listening(&config(&format!("http://{addr}/listed.json"), json!({}))).await;
    let requests = state.heads().len();
    assert!(matches!(
        f.engine
            .update_rule_sets(&["listed".into(), "missing".into()])
            .await,
        Err(EngineError::NotFound(_))
    ));
    assert_eq!(state.heads().len(), requests);
}

#[tokio::test]
async fn hot_reload_downloads_only_changed_sources() {
    let state = Arc::new(State::default());
    state.set(&set_for("example.org"), None);
    let addr = server(state.clone(), Scheme::Http).await;
    let url = format!("http://{addr}/listed.json");
    let f = start_listening(&config(&url, json!({}))).await;
    assert_eq!(state.heads().len(), 1);
    let checked = status(&f.engine).await.checked_at_ms;
    // A new interval reschedules without downloading.
    f.apply(&config(&url, json!({"update_interval": "12h"})), None)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(state.heads().len(), 1);
    let s = status(&f.engine).await;
    assert_eq!(s.checked_at_ms, checked);
    assert_eq!(s.update_interval_ms, Some(12 * 3_600_000));
    let next = s.next_update_ms.unwrap() - checked.unwrap();
    assert!((43_200_000..=47_520_000).contains(&next), "{next}");
    // Another URL is downloaded before the new configuration takes
    // effect, once.
    state.set(&set_for("example.net"), None);
    f.apply(&config(&format!("{url}?v=2"), json!({})), None)
        .await
        .unwrap();
    assert_eq!(outbound_for(&f.engine, "example.net:443").await, "a");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(state.heads().len(), 2);
    let head = state.heads().pop().unwrap();
    assert!(head.starts_with("GET /listed.json?v=2 "), "{head}");
    let s = status(&f.engine).await;
    assert_eq!(s.result, None, "no check since: the download was before");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    assert!(s.next_update_ms.unwrap() > now + 3_600_000, "{s:?}");
    // A changed detour checks again.
    let requests = state.heads().len();
    let mut detoured: Value =
        serde_json::from_str(&config(&format!("{url}?v=2"), json!({}))).unwrap();
    detoured["nodes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type": "direct", "name": "dl"}));
    detoured["rule_sets"][0]["download_detour"] = json!("dl");
    f.apply(&detoured.to_string(), None).await.unwrap();
    eventually("the changed detour did not check again", async || {
        state.heads().len() > requests
    })
    .await;
}

/// A request of the kernel's own outlives configurations (a Tailscale
/// control connection for days); the one it began under must not, or its TUN
/// interface stays with it.
#[tokio::test]
async fn an_open_request_lets_go_of_the_configuration_before() {
    let state = Arc::new(State::default());
    state.set(&set_for("example.org"), None);
    let addr = server(state.clone(), Scheme::Http).await;
    let url = format!("http://{addr}/listed.json");
    let f = start_listening(&config(&url, json!({}))).await;
    *state.hang.lock().unwrap() = true;
    let (engine, flows) = (&f.engine, f.engine.flow_count());
    let changed = async {
        eventually("the request did not open", async || {
            engine.flow_count() > flows
        })
        .await;
        let before = Arc::downgrade(&engine.snapshot());
        f.apply(&config(&url, json!({"update_interval": "12h"})), None)
            .await
            .unwrap();
        eventually("the old configuration is still held", async || {
            before.upgrade().is_none()
        })
        .await;
        assert!(engine.flow_count() > flows, "the request ended");
    };
    tokio::select! {
        _ = update(engine) => panic!("the server answered"),
        () = changed => {}
    }
}

#[tokio::test]
async fn check_does_not_download() {
    let state = Arc::new(State::default());
    let addr = server(state.clone(), Scheme::Http).await;
    let hub = Hub::new();
    let report = rivulet_engine::check(
        &hub.registry(),
        &config(&format!("http://{addr}/listed.json"), json!({})),
        None,
    )
    .await
    .unwrap();
    assert_eq!(report.rule_sets, 1);
    assert!(state.heads().is_empty());
    // Field errors are reported.
    let bad = config(
        "ftp://example.com/x",
        json!({"update_interval": "0s", "download_detour": "nope"}),
    );
    let Err(EngineError::Invalid(diagnostics)) =
        rivulet_engine::check(&hub.registry(), &bad, None).await
    else {
        panic!("expected diagnostics")
    };
    let messages: Vec<_> = diagnostics
        .iter()
        .map(|d| (d.path.as_str(), d.message.as_str()))
        .collect();
    assert!(
        messages.contains(&("/rule_sets/0/url", "expected an http:// or https:// URL")),
        "{messages:?}"
    );
    assert!(
        messages
            .iter()
            .any(|(p, _)| *p == "/rule_sets/0/update_interval"),
        "{messages:?}"
    );
    assert!(
        messages.contains(&(
            "/rule_sets/0/download_detour",
            "unknown outbound or endpoint 'nope'"
        )),
        "{messages:?}"
    );
}

#[tokio::test]
async fn mihomo_remote_validates_before_caching_and_keys_by_behavior() {
    let state = Arc::new(State::default());
    state.set(
        b"# provider\nGEOIP,CN\nDOMAIN,example.org\n",
        Some("\"classical\""),
    );
    let addr = server(state.clone(), Scheme::Http).await;
    let url = format!("http://{addr}/listed.txt");
    let classical = config(
        &url,
        json!({"format": "mihomo-text", "behavior": "classical"}),
    );
    let f = start_listening(&classical).await;
    let first = status(&f.engine).await;
    assert_eq!(first.entries, 1);
    assert_eq!(first.skipped["GEOIP"], 1);
    let Reply::RouteExplain(trace) = f
        .engine
        .handle(Request::RouteExplain(Explain::from(
            ExplainSubject::Destination("example.org:443".into()),
        )))
        .await
        .unwrap()
    else {
        unreachable!()
    };
    assert_eq!(trace["route"]["outbound"], "a");
    assert_eq!(
        trace["trace"]["events"][0]["rule_set_entries"],
        json!([{"name": "listed", "line": 3}])
    );

    state.set(b"IP-ASN,12345\n", Some("\"invalid\""));
    let failed = update(&f.engine).await;
    assert_eq!(failed.result, Some(RuleSetResult::Failed));
    assert!(failed.error.unwrap().contains("skipped IP-ASN: 1"));
    assert_eq!(failed.skipped, first.skipped);
    assert_eq!(outbound_for(&f.engine, "example.org:443").await, "a");

    // Even when the URL is unchanged, a new behavior must use its own cache and validators.
    state.set(b"+.example.net\n", Some("\"domain\""));
    f.apply(
        &config(&url, json!({"format": "mihomo-text", "behavior": "domain"})),
        None,
    )
    .await
    .unwrap();
    let new = status(&f.engine).await;
    assert_ne!(new.path, first.path);
    assert_eq!(new.entries, 1);
    assert!(new.skipped.is_empty());
    assert!(
        !state
            .heads()
            .last()
            .unwrap()
            .to_ascii_lowercase()
            .contains("if-none-match")
    );
    assert_eq!(outbound_for(&f.engine, "sub.example.net:443").await, "a");
    assert_eq!(outbound_for(&f.engine, "example.org:443").await, "b");
}

#[tokio::test]
async fn remote_mrs_updates_keep_the_last_matching_behavior() {
    const DOMAINS: &[u8] = include_bytes!("../../route/testdata/mrs/domain.mrs");
    const SMALL: &[u8] = include_bytes!("../../route/testdata/mrs/domain-small.mrs");
    const IP: &[u8] = include_bytes!("../../route/testdata/mrs/ipcidr.mrs");

    let state = Arc::new(State::default());
    state.set(DOMAINS, Some("\"domains\""));
    let addr = server(state.clone(), Scheme::Http).await;
    let url = format!("http://{addr}/listed.mrs");
    let text = config(&url, json!({"format": "mihomo-mrs", "behavior": "domain"}));
    let f = start_listening(&text).await;
    let first = status(&f.engine).await;
    assert_eq!(first.format, "mihomo-mrs");
    assert!(
        first
            .path
            .as_deref()
            .is_some_and(|path| path.ends_with(".mrs"))
    );
    assert_eq!(outbound_for(&f.engine, "x.sub.example:443").await, "a");

    state.set(IP, Some("\"ip\""));
    let failed = update(&f.engine).await;
    assert_eq!(failed.result, Some(RuleSetResult::Failed));
    assert!(failed.error.unwrap().contains("behavior mismatch"));
    assert_eq!(outbound_for(&f.engine, "x.sub.example:443").await, "a");

    state.set(SMALL, Some("\"small\""));
    assert_eq!(update(&f.engine).await.result, Some(RuleSetResult::Updated));
    assert_eq!(outbound_for(&f.engine, "cab:443").await, "a");
    assert_eq!(outbound_for(&f.engine, "x.sub.example:443").await, "b");

    state.set(IP, Some("\"ip\""));
    f.apply(&config(&url, json!({"format": "mihomo-mrs"})), None)
        .await
        .unwrap();
    assert_ne!(status(&f.engine).await.path, first.path);
    assert_eq!(outbound_for(&f.engine, "192.0.2.191:443").await, "a");
}

#[tokio::test]
async fn a_refused_rule_set_keeps_routing_and_waits_until_the_regular_check() {
    let state = Arc::new(State::default());
    state.set(&set_for("example.org"), Some("v1"));
    let addr = server(state.clone(), Scheme::Http).await;
    let f = start_listening(&config(
        &format!("http://{addr}/listed.json"),
        json!({"update_interval":"6h"}),
    ))
    .await;
    *state.status.lock().unwrap() = Some(410);
    let s = update(&f.engine).await;
    assert!(s.next_update_ms.unwrap() - s.checked_at_ms.unwrap() >= 6 * 3_600_000);
    assert_eq!(outbound_for(&f.engine, "example.org:443").await, "a");
    *state.status.lock().unwrap() = None;
    assert_eq!(
        update(&f.engine).await.result,
        Some(RuleSetResult::NotModified)
    );
}
