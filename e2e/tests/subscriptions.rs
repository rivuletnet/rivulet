//! A real daemon downloading and refreshing nodes over loopback.
mod support;

use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    os::unix::net::UnixStream,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};
use support::*;

/// The members of a group, by name.
fn members(state: &Value, group: &str) -> Value {
    let mut state: rivulet_control::types::RuntimeState =
        serde_json::from_value(state.clone()).unwrap();
    state.expand();
    json!(state.groups[group].members)
}

fn server(serve: impl Fn(TcpStream) + Send + Sync + 'static) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let serve = Arc::new(serve);
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let serve = serve.clone();
            thread::spawn(move || serve(stream));
        }
    });
    addr
}

fn head(stream: TcpStream) -> io::Result<(BufReader<TcpStream>, String)> {
    stream.set_read_timeout(Some(WAIT))?;
    let mut reader = BufReader::new(stream);
    let mut text = String::new();
    loop {
        if reader.read_line(&mut text)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if text.ends_with("\r\n\r\n") {
            return Ok((reader, text));
        }
    }
}

fn upstream_proxy() -> (SocketAddr, Arc<AtomicUsize>) {
    let count = Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    let addr = server(move |stream| {
        let Ok((mut client, request)) = head(stream) else {
            return;
        };
        let Some(target) = request
            .strip_prefix("CONNECT ")
            .and_then(|line| line.split(' ').next())
        else {
            return;
        };
        let target: SocketAddr = target.parse().unwrap();
        assert!(target.ip().is_loopback());
        let mut upstream = TcpStream::connect(target).unwrap();
        let mut client_write = client.get_ref().try_clone().unwrap();
        client_write
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .unwrap();
        seen.fetch_add(1, Ordering::Relaxed);
        let mut upstream_write = upstream.try_clone().unwrap();
        thread::spawn(move || {
            let _ = io::copy(&mut client, &mut upstream_write);
            let _ = upstream_write.shutdown(Shutdown::Write);
        });
        let _ = io::copy(&mut upstream, &mut client_write);
        let _ = client_write.shutdown(Shutdown::Write);
    });
    (addr, count)
}

#[derive(Default)]
struct Feed {
    nodes: Vec<Value>,
    revision: u32,
    failed: bool,
    requests: Vec<String>,
}

fn feed() -> (SocketAddr, Arc<Mutex<Feed>>) {
    let data = Arc::new(Mutex::new(Feed::default()));
    let shared = data.clone();
    let addr = server(move |stream| {
        let Ok((mut stream, request)) = head(stream) else {
            return;
        };
        let mut data = shared.lock().unwrap();
        data.requests.push(request.clone());
        let stream = stream.get_mut();
        if data.failed {
            let _ =
                stream.write_all(b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\n\r\n");
            return;
        }
        let revision = data.revision;
        if request
            .lines()
            .any(|line| line == format!("if-none-match: \"{revision}\""))
        {
            let _ = stream.write_all(b"HTTP/1.1 304 Not Modified\r\n\r\n");
            return;
        }
        let body = json!({"outbounds": data.nodes}).to_string();
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\netag: \"{revision}\"\r\nsubscription-userinfo: upload=10; download=20; total=100\r\n\r\n{body}",
            body.len()
        );
    });
    (addr, data)
}

fn node(name: &str, proxy: SocketAddr) -> Value {
    json!({"type":"http", "tag":name, "server":proxy.ip().to_string(), "server_port":proxy.port()})
}

fn dial(daemon: &Daemon, target: SocketAddr) -> TcpStream {
    socks5(daemon.ports().mixed(), target).unwrap()
}

#[test]
fn downloads_routes_refreshes_and_restarts_from_cache() {
    let (first, first_count) = upstream_proxy();
    let (second, second_count) = upstream_proxy();
    let (feed_addr, feed) = feed();
    feed.lock().unwrap().nodes = vec![node("old", first), json!({"type":"unknown-proxy"})];
    let mut config = standard_profile(json!([]));
    config["final"] = "airport".into();
    config["subscriptions"] = json!([
        {"type":"remote","name":"airport","download_detour":"direct","url": format!("http://{feed_addr}/sub?token=fixture-token"),"update_interval":"500ms"}
    ]);
    let mut daemon = start_listening(&config);
    let generation = daemon.generation();
    let target = echo_server();
    let mut old = dial(&daemon, target);
    roundtrip(&mut old, b"through first proxy");
    assert_eq!(first_count.load(Ordering::Relaxed), 1);
    let status = daemon.json(&["subscriptions", "list"]);
    assert_eq!(status[0]["nodes"], 1, "{status}");
    assert_eq!(status[0]["skipped"][0]["reason"], "unsupported_type");
    assert_eq!(status[0]["userinfo"]["total"], 100);
    assert!(feed.lock().unwrap().requests[0].contains(" (mihomo compatible)"));
    wait_until("a conditional update", || {
        feed.lock()
            .unwrap()
            .requests
            .iter()
            .any(|r| r.contains("if-none-match: \"0\""))
    });

    let mut events = BufReader::new(UnixStream::connect(daemon.socket()).unwrap());
    events.get_ref().set_read_timeout(Some(WAIT)).unwrap();
    writeln!(
        events.get_mut(),
        "{}",
        json!({"jsonrpc":"2.0", "id":1, "method":"events.subscribe",
        "params":{"kinds":["subscription_updated"]}})
    )
    .unwrap();
    let mut line = String::new();
    events.read_line(&mut line).unwrap();
    assert!(
        serde_json::from_str::<Value>(&line)
            .unwrap()
            .get("result")
            .is_some(),
        "{line}"
    );
    {
        let mut feed = feed.lock().unwrap();
        feed.nodes = vec![node("current", second)];
        feed.revision += 1;
    }
    wait_until("automatic subscription switch", || {
        daemon.rpc("state.get", json!({}))["groups"]["airport"]["tcp"] == "airport/current"
    });
    assert_eq!(daemon.generation(), generation);
    assert_eq!(
        daemon.rpc("state.get", json!({}))["subscriptions"]["airport"],
        json!([{"name": "airport/current", "protocol": "http"}])
    );
    roundtrip(&mut dial(&daemon, target), b"through second proxy");
    assert_eq!(second_count.load(Ordering::Relaxed), 1);
    roundtrip(&mut old, b"old flow survived its node being removed");
    assert_eq!(first_count.load(Ordering::Relaxed), 1);
    line.clear();
    events.read_line(&mut line).unwrap();
    assert!(
        line.contains("subscription_updated")
            && line.contains("\"added\":1")
            && line.contains("\"removed\":1"),
        "{line}"
    );

    feed.lock().unwrap().failed = true;
    let status = daemon.json(&["subscriptions", "update", "airport"]);
    assert_eq!(status["category"], "status");
    assert_eq!(status["nodes"], 1);
    roundtrip(&mut dial(&daemon, target), b"last usable subscription");
    assert!(!daemon.log().contains("fixture-token"));
    drop(old);

    daemon.signal(Signal::TERM);
    assert!(daemon.wait_exit(WAIT).success());
    let dir = std::mem::replace(&mut daemon.dir, tempfile::tempdir().unwrap());
    drop(daemon);
    let mut restarted = Daemon::spawn_in(dir, &config.to_string(), &[]);
    restarted.wait_ready();
    roundtrip(&mut dial(&restarted, target), b"persisted subscription");
}

#[test]
fn local_update_moves_choices_and_latency_and_applies_filters() {
    let (first, _) = upstream_proxy();
    let (second, _) = upstream_proxy();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nodes.json");
    let write = |nodes: Vec<Value>| {
        let temporary = dir.path().join("pending");
        std::fs::write(&temporary, json!({"outbounds": nodes}).to_string()).unwrap();
        std::fs::rename(temporary, &path).unwrap();
    };
    write(vec![
        node("HK first", first),
        node("HK chosen", second),
        node("HK duplicate", second),
        node("HK special", first),
    ]);
    let mut config = standard_profile(json!([]));
    config["subscriptions"] = json!([{"type":"local", "name":"local", "path":path}]);
    config["groups"].as_array_mut().unwrap().extend([
        json!({"type":"selector","name":"filtered","members":["a",{"subscription":"local","include":"^HK","exclude":"special"}]}),
        json!({"type":"fallback","name":"automatic","members":[{"subscription":"local","include":"chosen|renamed","exclude":"ignored"}]}),
        json!({"type":"selector","name":"implicit","members":[{"subscription":"local","include":"first|implicit|chosen|HK renamed"}]}),
    ]);
    config["final"] = "local".into();
    let latency = http_server("latency");
    config["latency_test"]["url"] = json!(format!("http://{latency}/"));
    let daemon = start_listening(&config);
    daemon.ok(&["groups", "select", "local", "local/HK chosen"]);
    daemon.ok(&["groups", "select", "filtered", "local/HK duplicate"]);
    let results = daemon.json(&["nodes", "test", "local/HK chosen", "local/HK duplicate"]);
    assert_eq!(results[0]["status"], 200, "{results}");
    assert_eq!(results[1]["status"], 200, "{results}");
    let old = daemon.json(&["groups", "list"]);
    let generation = daemon.generation();

    assert_eq!(old["selectors"]["implicit"], "local/HK first");
    write(vec![
        node("HK renamed", second),
        node("HK implicit", first),
        node("Tokyo renamed", second),
        node("HK special", first),
    ]);
    wait_until("a watched file refresh", || {
        daemon.rpc("state.get", json!({}))["groups"]["local"]["tcp"] == "local/HK renamed"
    });
    let new = daemon.json(&["groups", "list"]);
    assert_eq!(daemon.generation(), generation);
    // The renamed pick is outside the filter. Skip "a", which goes direct.
    assert_eq!(new["selectors"]["filtered"], "local/HK renamed");
    let facts = daemon.rpc("config.facts", json!({}));
    let selection = facts["facts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["key"] == "groups.filtered.selected")
        .unwrap();
    assert_eq!(selection["value"]["text"], "local/HK renamed");
    assert_eq!(
        selection["status"]["invalid"]["code"],
        "config.member_missing"
    );
    assert_eq!(new["selectors"]["implicit"], "local/HK implicit");
    assert_eq!(
        members(&new, "filtered"),
        json!(["a", "local/HK renamed", "local/HK implicit"])
    );
    assert_eq!(
        members(&new, "automatic"),
        json!(["local/HK renamed", "local/Tokyo renamed"])
    );
    for (before, after) in [
        ("local/HK chosen", "local/HK renamed"),
        ("local/HK duplicate", "local/Tokyo renamed"),
    ] {
        let mut expected = old["latency"][before].clone();
        expected["outbound"] = after.into();
        assert_eq!(new["latency"][after], expected);
        assert!(new["latency"].get(before).is_none());
    }

    let result = daemon.rpc(
        "subscription.parse",
        json!({"text":"socks5://127.0.0.1:1080#p\nvmess://unknown"}),
    );
    assert_eq!(result["nodes"][0]["name"], "p");
    assert_eq!(result["skipped"][0]["reason"], "invalid_field");
    assert_eq!(daemon.generation(), generation);
}

#[test]
fn reload_reschedules_intervals_and_starts_fresh_for_a_url_or_user_agent_change() {
    let (feed_addr, feed) = feed();
    let proxy = upstream_proxy().0;
    feed.lock().unwrap().nodes = vec![node("node", proxy)];
    let mut config = standard_profile(json!([]));
    config["subscriptions"] = json!([
        {"type":"remote","name":"airport","url":format!("http://{feed_addr}/sub?token=first"),"update_interval":"1d"}
    ]);
    let daemon = start_listening(&config);
    let scheduled = || daemon.rpc("subscription.list", json!({}))[0]["next_update_ms"].as_u64();
    let before = scheduled().unwrap();
    let reload = |config: &Value| {
        let generation = daemon.generation();
        daemon.write_config(config);
        daemon.signal(Signal::HUP);
        wait_until("the configuration reload", || {
            daemon.generation() > generation
        });
    };

    config["subscriptions"][0]["update_interval"] = "2d".into();
    reload(&config);
    assert!(scheduled().unwrap() > before + 50_000_000);
    assert_eq!(feed.lock().unwrap().requests.len(), 1);

    let next = scheduled();
    let updated = daemon.rpc("subscription.list", json!({}))[0]["updated_ms"].clone();
    config["subscriptions"][0]["process"] = json!([{"exclude":"^node$"}]);
    reload(&config);
    assert_eq!(daemon.rpc("subscription.list", json!({}))[0]["nodes"], 0);

    config["subscriptions"][0]["process"] =
        json!([{"rename":[{"pattern":"^node$","replace":"cached"}]}]);
    reload(&config);
    assert_eq!(
        daemon.rpc("state.get", json!({}))["groups"]["airport"]["members"],
        json!(["airport/cached"])
    );
    assert_eq!(
        daemon.rpc("subscription.list", json!({}))[0]["updated_ms"],
        updated
    );
    assert_eq!(scheduled(), next);
    assert_eq!(feed.lock().unwrap().requests.len(), 1);

    for (key, value) in [
        ("user_agent", "fixture-client".to_owned()),
        ("url", format!("http://{feed_addr}/sub?token=second")),
    ] {
        let count = feed.lock().unwrap().requests.len();
        config["subscriptions"][0][key] = value.into();
        reload(&config);
        wait_until("a fresh download after config reload", || {
            daemon.rpc("subscription.list", json!({}))[0]["nodes"] == 1
                && feed.lock().unwrap().requests.len() > count
        });
        let feed = feed.lock().unwrap();
        let request = &feed.requests[count];
        assert!(request.contains("user-agent: fixture-client"), "{request}");
        assert!(!request.contains("if-none-match"), "{request}");
        if key == "url" {
            assert!(request.starts_with("GET /sub?token=second "), "{request}");
        }
    }
}

#[test]
fn imports_clash_then_routes_socks_connections() {
    let (proxy, count) = upstream_proxy();
    let proxied = echo_server();
    let direct = echo_server();
    let input = format!(
        "mixed-port: 7890\nproxies:\n  - {{name: Relay, type: http, server: 127.0.0.1, port: {}}}\nproxy-groups:\n  - {{name: Proxy, type: select, proxies: [Relay]}}\nrules:\n  - DST-PORT,{},Proxy\n  - GEOIP,CN,DIRECT\n  - MATCH,DIRECT\n",
        proxy.port(),
        proxied.port()
    );
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("clash.yaml");
    let destination = dir.path().join("config.jsonc");
    std::fs::write(&source, &input).unwrap();
    let original = serde_json::to_string_pretty(&standard_profile(json!([]))).unwrap();
    std::fs::write(&destination, &original).unwrap();
    let command = || {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_rivulet-e2e"));
        command.args(["config", "import"]).arg(&source);
        command
    };
    let report = command().output().unwrap();
    assert!(report.status.success(), "{report:?}");
    assert!(String::from_utf8_lossy(&report.stderr).contains("GEOIP,CN,DIRECT"));
    let converted: Value = serde_json::from_slice(&report.stdout).unwrap();
    assert_eq!(converted["rules"][0]["to"], "Proxy");
    assert_eq!(std::fs::read_to_string(&destination).unwrap(), original);
    let written = command().arg("--write").arg(&destination).output().unwrap();
    assert!(written.status.success(), "{written:?}");

    let edited = std::fs::read_to_string(&destination).unwrap();
    let mut daemon = Daemon::spawn_in(listening(&json!({})).directory(), &edited, &[]);
    daemon.wait_ready();
    roundtrip(
        &mut socks5(daemon.ports().socks(), proxied).unwrap(),
        b"through relay",
    );
    roundtrip(
        &mut socks5(daemon.ports().socks(), direct).unwrap(),
        b"direct",
    );
    assert_eq!(count.load(Ordering::Relaxed), 1);

    let generation = daemon.generation();
    let report = daemon.rpc("config.import", json!({"text":input}));
    assert_eq!(report["fragment"]["final"], "direct");
    assert_eq!(daemon.generation(), generation);
    assert_eq!(
        std::fs::read_to_string(daemon.config_file()).unwrap(),
        edited
    );
}

#[test]
fn import_download_honors_user_agent_without_writing() {
    let address = server(|stream| {
        let (mut reader, request) = head(stream).unwrap();
        assert!(
            request
                .to_ascii_lowercase()
                .contains("\r\nuser-agent: fixture-import\r\n")
        );
        let body = "rules: ['MATCH,DIRECT']";
        write!(
            reader.get_mut(),
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    });
    let daemon = start_listening(&standard_profile(json!([])));
    let response = daemon.rpc(
        "config.import",
        json!({"url":format!("http://{address}/profile"),"user_agent":"fixture-import"}),
    );
    assert_eq!(response["fragment"]["final"], "direct");
    assert_eq!(daemon.config()["file"]["config"]["final"], "a");
}

#[test]
fn processes_local_nodes_and_migrates_selection_and_latency_after_rename() {
    let (first, _) = upstream_proxy();
    let (second, _) = upstream_proxy();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nodes.json");
    let text = json!({"outbounds": [
        node("raw First", first),
        node("raw Chosen", second),
        node("raw Twin", second),
        node("notice", first),
    ]})
    .to_string();
    std::fs::write(&path, &text).unwrap();
    let mut config = standard_profile(json!([]));
    let process = json!([
        {"exclude":"^notice$"},
        {"rename":[{"pattern":"^raw (.+)$","replace":"old-$1"}]},
        {"sort":"name"},
    ]);
    config["subscriptions"] =
        json!([{"type":"local", "name":"local", "path":path, "process":process}]);
    config["groups"].as_array_mut().unwrap().push(
        json!({"type":"selector","name":"filtered","members":[{"subscription":"local","include":"^raw "}]}),
    );
    config["final"] = "filtered".into();
    let latency = http_server("latency");
    config["latency_test"]["url"] = json!(format!("http://{latency}/"));
    let daemon = start_listening(&config);
    let old = daemon.json(&["groups", "list"]);
    for group in ["local", "filtered"] {
        assert_eq!(
            members(&old, group),
            json!(["local/old-Chosen", "local/old-First", "local/old-Twin"])
        );
        daemon.ok(&["groups", "select", group, "local/old-Chosen"]);
    }
    let list = daemon.ok(&["subscriptions", "list"]);
    assert!(list.contains("process 1: exclude removed 1"), "{list}");
    assert!(list.contains("\"raw Chosen\" -> \"old-Chosen\""), "{list}");
    let preview = daemon.rpc(
        "subscription.parse",
        json!({"text":text, "process":process}),
    );
    assert_eq!(preview["nodes"][0]["name"], "old-Chosen");
    let status = daemon.rpc("subscription.list", json!({}));
    assert_eq!(status[0]["process"], preview["process"]);
    assert_eq!(status[0]["nodes"], 3);

    let results = daemon.json(&["nodes", "test", "local/old-Chosen"]);
    assert_eq!(results[0]["status"], 200, "{results}");
    let mut measured = daemon.json(&["groups", "list"])["latency"]["local/old-Chosen"].clone();
    measured["outbound"] = "local/new-Z".into();

    let generation = daemon.generation();
    config["subscriptions"][0]["process"][1]["rename"] = json!([
        {"pattern":"^raw (.+)$","replace":"new-$1"},
        {"pattern":"^new-Chosen$","replace":"new-Z"},
    ]);
    daemon.write_config(&config);
    daemon.signal(Signal::HUP);
    wait_until("the processing change", || daemon.generation() > generation);
    let updated = daemon.json(&["groups", "list"]);
    for group in ["local", "filtered"] {
        assert_eq!(
            members(&updated, group),
            json!(["local/new-First", "local/new-Twin", "local/new-Z"])
        );
        assert_eq!(updated["selectors"][group], "local/new-Z");
    }
    assert_eq!(updated["latency"]["local/new-Z"], measured);
    assert!(updated["latency"].get("local/old-Chosen").is_none());
}

#[test]
fn managed_profile_keeps_the_last_good_routes_and_writes_them_on_takeover() {
    let body = Arc::new(Mutex::new((
        0,
        String::from(
            "proxy-groups: [{name: Choice, type: select, proxies: [DIRECT]}]\nrules: ['MATCH,Choice']",
        ),
    )));
    let (requests, seen) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let first_check = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let addr = server({
        let body = body.clone();
        let requests = requests.clone();
        let seen = seen.clone();
        let first_check = first_check.clone();
        move |stream| {
            let Ok((mut stream, request)) = head(stream) else {
                return;
            };
            if requests.fetch_add(1, Ordering::Relaxed) == 0 {
                let (ready, notify) = &*first_check;
                let _ready = notify
                    .wait_timeout_while(ready.lock().unwrap(), WAIT, |ready| !*ready)
                    .unwrap();
            }
            let (revision, body) = &*body.lock().unwrap();
            let stream = stream.get_mut();
            if request.contains(&format!("if-none-match: \"{revision}\"")) {
                seen.fetch_add(1, Ordering::Relaxed);
                let _ = stream.write_all(b"HTTP/1.1 304 Not Modified\r\n\r\n");
            } else {
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\netag: \"{revision}\"\r\ncontent-length: {}\r\n\r\n{body}",
                    body.len()
                );
            }
        }
    });
    let local = json!({
        "managed": {"url":format!("http://{addr}/profile"),"download_detour":"direct"}
    });
    let mut daemon = start_listening(&local);
    let echo = echo_server();
    assert!(socks5(daemon.ports().mixed(), echo).is_err());
    let pending = daemon.json(&["managed", "status"])["pending"]["reason"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(pending.contains("no usable cached provider configuration"));
    assert!(pending.contains("traffic is refused"));
    let mut startup_events = BufReader::new(UnixStream::connect(daemon.socket()).unwrap());
    startup_events
        .get_ref()
        .set_read_timeout(Some(WAIT))
        .unwrap();
    writeln!(startup_events.get_mut(), "{}", json!({
        "jsonrpc":"2.0", "id": 1, "method":"events.subscribe", "params":{"kinds":["managed_pending"]}
    })).unwrap();
    let mut startup = String::new();
    startup_events.read_line(&mut startup).unwrap();
    assert!(startup.contains("result"), "{startup}");
    startup.clear();
    startup_events.read_line(&mut startup).unwrap();
    assert!(
        startup.contains("managed_pending") && startup.contains(&pending),
        "{startup}"
    );
    drop(startup_events);
    *first_check.0.lock().unwrap() = true;
    first_check.1.notify_one();
    wait_until("the managed profile to apply", || {
        let status = daemon.json(&["managed", "status"]);
        assert!(status["failure"].is_null(), "{status}");
        if status["format"] == "clash" {
            assert!(status["pending"].is_null(), "{status}");
            true
        } else {
            false
        }
    });
    for report in [
        daemon.rpc("config.facts", json!({})),
        daemon.rpc(
            "config.plan",
            json!({"config":local.to_string(),"facts":"all"}),
        ),
    ] {
        let download = report["facts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["key"] == "managed.download_route")
            .unwrap();
        assert_eq!(
            download["source"]["explicit"]["path"],
            "/managed/download_detour"
        );
        assert_eq!(download["supersedes"]["value"]["text"], "request");
    }
    roundtrip(&mut dial(&daemon, echo), b"direct");
    let first_generation = daemon.generation();
    let checked = daemon.json(&["managed", "update"]);
    assert!(checked["failure"].is_null(), "{checked}");
    assert_eq!(seen.load(Ordering::Relaxed), 1);
    assert_eq!(daemon.generation(), first_generation);

    daemon.rpc("overlay.add", json!({
        "patch": "[{\"op\":\"upsert\",\"section\":\"groups\",\"name\":\"Choice\",\"value\":{\"members\":[\"direct\"],\"name\":\"Choice\"}}]"
    }));
    let mut events = BufReader::new(UnixStream::connect(daemon.socket()).unwrap());
    events.get_ref().set_read_timeout(Some(WAIT)).unwrap();
    writeln!(
        events.get_mut(),
        "{}",
        json!({
            "jsonrpc":"2.0", "id": 1, "method":"events.subscribe",
            "params":{"kinds":["managed_failed", "overlay_invalidated"]}
        })
    )
    .unwrap();
    let mut line = String::new();
    events.read_line(&mut line).unwrap();
    assert!(line.contains("result"), "{line}");

    *body.lock().unwrap() = (1, "rules: ['MATCH,REJECT']".into());
    let updated = daemon.json(&["managed", "update"]);
    assert!(updated["failure"].is_null(), "{updated}");
    assert!(daemon.generation() > first_generation);
    assert!(socks5(daemon.ports().mixed(), echo).is_err());
    line.clear();
    events.read_line(&mut line).unwrap();
    assert!(
        line.contains("overlay_invalidated") && line.contains("Choice"),
        "{line}"
    );
    let before = daemon.json(&["config", "show", "--show-secrets"]);
    assert_eq!(before["config"]["final"], "block");
    assert_eq!(before["overlays"], json!([]));
    assert_eq!(before["file"]["config"], local);
    assert_eq!(
        before["managed_sections"],
        json!(rivulet_config::managed::SECTIONS)
    );
    assert!(
        daemon
            .ok(&["config", "show"])
            .contains("Sections supplied by the provider")
    );

    *body.lock().unwrap() = (2, "this is not a configuration".into());
    let failed = daemon.json(&["managed", "update"]);
    assert_eq!(failed["failure"]["category"], "invalid_content");
    assert_eq!(failed["updated_at_ms"], updated["updated_at_ms"]);
    assert_eq!(failed["report"], updated["report"]);
    assert_eq!(daemon.json(&["config", "show", "--show-secrets"]), before);
    line.clear();
    events.read_line(&mut line).unwrap();
    assert!(line.contains("managed_failed"), "{line}");
    drop(events);

    *body.lock().unwrap() = (3, json!({
        "nodes": [{"type":"direct","name":"primary"}],
        "final":"primary","rule_sets":[{"type":"local","name":"missing","format":"source","path":"missing.json"}]
    }).to_string());
    let failed = daemon.json(&["managed", "update"]);
    assert!(
        failed["failure"]["error"]
            .as_str()
            .unwrap()
            .contains("failed preview"),
        "{failed}"
    );
    assert_eq!(daemon.json(&["config", "show", "--show-secrets"]), before);

    daemon.signal(Signal::TERM);
    assert!(daemon.wait_exit(WAIT).success());
    let dir = std::mem::replace(&mut daemon.dir, tempfile::tempdir().unwrap());
    drop(daemon);
    let mut daemon = Daemon::spawn_in(dir, &local.to_string(), &[]);
    daemon.wait_ready();
    assert_eq!(
        daemon.json(&["config", "show", "--show-secrets"])["config"],
        before["config"]
    );
    assert_eq!(
        daemon.json(&["managed", "status"])["failure"]["category"],
        "invalid_content"
    );

    assert!(!daemon.cli(&["managed", "takeover"]).status.success());
    daemon.ok(&["managed", "takeover", "--yes"]);
    let taken = daemon.json(&["config", "show", "--show-secrets"]);
    let mut effective = before["config"].clone();
    assert_eq!(
        effective.as_object_mut().unwrap().remove("managed"),
        Some(local["managed"].clone())
    );
    assert_eq!(taken["config"], effective);
    let file: Value =
        serde_json::from_str(&std::fs::read_to_string(daemon.config_file()).unwrap()).unwrap();
    assert_eq!(file, effective);
    assert!(daemon.json(&["managed", "status"]).is_null());

    *body.lock().unwrap() = (4, "rules: ['MATCH,DIRECT']".into());
    let n = requests.load(Ordering::Relaxed);
    assert!(!daemon.cli(&["managed", "update"]).status.success());
    assert_eq!(requests.load(Ordering::Relaxed), n);
    assert!(socks5(daemon.ports().mixed(), echo).is_err());
    let history = daemon.json(&["config", "history"]);
    let mut entries = history.as_array().unwrap().iter().rev();
    let takeover = entries.next().unwrap();
    assert_eq!(takeover["source"], "takeover");
    assert_eq!(takeover["changed"], Value::Null);
    assert_eq!(entries.next().unwrap()["source"], "managed_update");
    daemon.ok(&["config", "rollback", &first_generation.to_string()]);
    let text = std::fs::read_to_string(daemon.config_file()).unwrap();
    let file: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(file, local);
    assert_eq!(
        daemon.json(&["config", "show", "--show-secrets"])["config"]["final"],
        "Choice"
    );
    roundtrip(&mut dial(&daemon, echo), b"restored provider revision");
}
