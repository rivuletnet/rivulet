use rivulet_config::ComponentId;
use rivulet_control::{
    Event, EventKind, EventSource, Handler, Update,
    methods::{Reply, Request},
    types::{ConfigInput, Empty, SubscriptionUpdate},
};
use rivulet_core::{component::ComponentKind, tag::Tag};
use rivulet_engine::{Engine, EngineOptions, Registry, check};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
    time::{Instant, timeout},
};

fn config(path: &Path) -> Value {
    json!({
        "nodes": [{"type":"direct","name":"direct"}],
        "groups": [{"type":"selector","name":"mixed","members":["direct",{"subscription":"feed"}]},
          {"type":"urltest","name":"fast","members":[{"subscription":"feed","include":"^HK"}]}],
        "subscriptions":[{"type":"local","name":"feed","path":path}],
        "final":"feed",
    })
}

fn registry() -> Registry {
    let mut registry = Registry::new();
    registry
        .register_inbound(rivulet_proto_socks::SocksFactory)
        .unwrap();
    registry
        .register_outbound(rivulet_proto_http::HttpOutboundFactory)
        .unwrap();
    registry
}

async fn start(dir: &TempDir, config: &Value) -> Engine {
    start_with(dir, config, Duration::from_secs(5)).await
}

async fn start_with(dir: &TempDir, config: &Value, wait: Duration) -> Engine {
    let mut options = EngineOptions::new(dir.path().join("state"), dir.path().join("cache"));
    std::fs::create_dir_all(&options.state_dir).unwrap();
    std::fs::write(
        options.state_dir.join("device.jsonc"),
        json!({"inbounds":[{"type":"socks","name":"in","listen":"127.0.0.1","listen_port":0}]})
            .to_string(),
    )
    .unwrap();
    options.rule_set_startup_wait = wait;
    options.rule_set_poll_interval = None;
    Engine::start(registry(), options, &config.to_string())
        .await
        .unwrap()
}

fn id(tag: &str) -> ComponentId {
    ComponentId {
        kind: ComponentKind::Outbound,
        tag: Tag::new(tag).unwrap(),
    }
}

async fn refresh(engine: &Engine) -> usize {
    match engine
        .handle(Request::SubscriptionUpdateMethod(SubscriptionUpdate {
            tag: "feed".into(),
            profile: None,
        }))
        .await
        .unwrap()
    {
        Reply::SubscriptionUpdateMethod(status) => status.nodes,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn source_only_subscriptions_keep_nodes_and_filters_without_a_routable_selector() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nodes");
    std::fs::write(
        &path,
        "http://127.0.0.1:10002#JP\nhttp://127.0.0.1:10001#HK",
    )
    .unwrap();
    let mut profile = config(&path);
    profile["subscriptions"][0]["create_group"] = json!(false);
    profile["subscriptions"][0]["process"] = json!([{"sort":"name"}]);
    profile["final"] = json!("mixed");
    let engine = start(&dir, &profile).await;

    let state = async || {
        let Reply::StateGet(state) = engine.handle(Request::StateGet(Empty {})).await.unwrap()
        else {
            panic!("state.get failed")
        };
        state
    };
    let nodes = |state: &rivulet_control::types::RuntimeState| -> Vec<String> {
        let nodes = state.subscriptions["feed"].iter();
        nodes.map(|node| node.name.clone()).collect()
    };
    let initial = state().await;
    assert!(engine.snapshot().instance_id(&id("feed")).is_none());
    assert!(!initial.groups.contains_key("feed"));
    assert!(!initial.selectors.contains_key("feed"));
    assert_eq!(nodes(&initial), ["feed/HK", "feed/JP"]);
    let imported = &initial.subscriptions["feed"][0];
    assert_eq!(
        (imported.protocol.as_str(), &imported.label),
        ("http", &None)
    );
    // Each once, wherever it is used.
    assert!(!initial.components.iter().any(|c| c.tag == "feed/HK"));
    let mixed = &initial.groups["mixed"];
    assert_eq!(mixed.members, ["direct"]);
    assert_eq!(
        json!(mixed.subscriptions),
        json!([{"name": "feed", "at": 1}])
    );
    let mut expanded = initial.clone();
    expanded.expand();
    assert_eq!(
        expanded.groups["mixed"].members,
        ["direct", "feed/HK", "feed/JP"]
    );
    assert_eq!(initial.groups["fast"].members, ["feed/HK"]);

    std::fs::write(&path, "http://127.0.0.1:10003#HK2").unwrap();
    assert_eq!(refresh(&engine).await, 1);
    let updated = state().await;
    assert_eq!(nodes(&updated), ["feed/HK2"]);
    assert_eq!(updated.groups["mixed"].members, ["direct", "feed/HK2"]);

    let mut invalid = profile.clone();
    invalid["final"] = json!("feed");
    let generation = engine.generation();
    assert!(
        engine
            .apply(
                generation,
                &ConfigInput::Config(invalid.to_string()),
                None,
                None
            )
            .await
            .is_err()
    );
    assert_eq!(engine.generation(), generation);
    let mut grouped = profile.clone();
    grouped["subscriptions"][0]
        .as_object_mut()
        .unwrap()
        .remove("create_group");
    apply(&engine, grouped).await.unwrap();
    let with_group = state().await;
    assert_eq!(nodes(&with_group), ["feed/HK2"]);
    assert_eq!(with_group.groups["feed"].members, ["feed/HK2"]);
    apply(&engine, profile).await.unwrap();
    let without = state().await;
    assert!(!without.groups.contains_key("feed"));
    assert_eq!(nodes(&without), ["feed/HK2"]);
}

#[tokio::test]
async fn refresh_reuses_unchanged_node_instances_and_rebuilds_dependent_groups() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nodes");
    std::fs::write(
        &path,
        "http://127.0.0.1:10001#HK\nhttp://127.0.0.1:10002#JP",
    )
    .unwrap();
    let mut config = config(&path);
    let engine = start(&dir, &config).await;
    let generation = engine.snapshot().generation();
    let initial = ["feed/HK", "feed/JP", "feed", "fast", "mixed", "direct"]
        .map(|tag| engine.snapshot().instance_id(&id(tag)).unwrap());
    std::fs::write(
        &path,
        "http://127.0.0.1:10001#HK\nhttp://127.0.0.1:10003#JP",
    )
    .unwrap();
    assert_eq!(refresh(&engine).await, 2);
    let current = ["feed/HK", "feed/JP", "feed", "fast", "mixed", "direct"]
        .map(|tag| engine.snapshot().instance_id(&id(tag)).unwrap());
    for index in [0, 3, 5] {
        assert_eq!(initial[index], current[index]);
    }
    for index in [1, 2, 4] {
        assert_ne!(initial[index], current[index]);
    }
    assert_eq!(engine.snapshot().generation(), generation);
    assert_eq!(refresh(&engine).await, 2);
    assert_eq!(engine.snapshot().instance_id(&id("feed")), Some(current[2]));

    let other = dir.path().join("other");
    std::fs::write(&other, "http://127.0.0.1:10001#HK").unwrap();
    config["subscriptions"][0]["path"] = json!(other);
    engine
        .apply(
            generation.0,
            &ConfigInput::Config(config.to_string()),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        engine.snapshot().instance_id(&id("feed/HK")),
        Some(initial[0])
    );
    assert!(engine.snapshot().instance_id(&id("feed/JP")).is_none());
}

/// What a provider answers when a subscription ran out or its address moved
/// takes no nodes away, and says what it was.
#[tokio::test]
async fn an_answer_without_nodes_keeps_the_nodes_there_are() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nodes");
    let nodes = "http://127.0.0.1:10001#HK\nhttp://127.0.0.1:10002#JP";
    std::fs::write(&path, nodes).unwrap();
    let engine = start(&dir, &config(&path)).await;
    for (answer, reason) in [
        ("", "import.empty"),
        ("<!DOCTYPE html><title>Sign in</title>", "import.web_page"),
        ("Token is invalid", "import.invalid_content"),
        ("proxies:\n", "import.no_nodes"),
        (
            "proxies:\n  - {name: a, type: ssr, server: a.example, port: 1}\n",
            "import.no_usable_nodes",
        ),
    ] {
        std::fs::write(&path, answer).unwrap();
        let update = Request::SubscriptionUpdateMethod(SubscriptionUpdate {
            tag: "feed".into(),
            profile: None,
        });
        let _ = engine.handle(update).await;
        let feed = feed_status(&engine).await;
        assert_eq!(feed.nodes, 2, "{answer:?}");
        let details = serde_json::to_value(&feed.details).unwrap();
        assert_eq!(details["code"], reason, "{answer:?}: {details}");
    }
}

#[tokio::test]
async fn empty_group_rejects_flows_and_reports_a_check_note() {
    use std::net::{Ipv4Addr, SocketAddr};
    use tokio::io::AsyncReadExt;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("empty");
    std::fs::write(&path, "").unwrap();
    let config = config(&path);
    let report = check(&registry(), &config.to_string(), None).await.unwrap();
    assert!(
        report
            .notes
            .iter()
            .any(|d| d.message == "group 'feed' currently has no members")
    );
    let engine = start(&dir, &config).await;
    let Reply::StateGet(state) = engine.handle(Request::StateGet(Empty {})).await.unwrap() else {
        panic!()
    };
    assert_eq!(state.groups["fast"].members, ["block"]);
    assert_eq!(engine.selected("feed"), None);
    let request = Request::RouteExplain(
        serde_json::from_value(json!({"destination":"127.0.0.1:80"})).unwrap(),
    );
    let Reply::RouteExplain(report) = engine.handle(request).await.unwrap() else {
        panic!("route.explain failed")
    };
    assert!(
        report["route"]["error"]
            .as_str()
            .unwrap()
            .contains("currently has no members")
    );
    let Reply::DaemonInfoMethod(info) = engine
        .handle(Request::DaemonInfoMethod(Empty {}))
        .await
        .unwrap()
    else {
        panic!("daemon.info failed")
    };
    let listener = info.listeners.into_iter().find(|l| l.tag == "in").unwrap();
    let proxy: SocketAddr = listener.addresses[0].parse().unwrap();
    let mut stream = tokio::net::TcpStream::connect(proxy).await.unwrap();
    stream.write_all(&[5, 1, 0]).await.unwrap();
    let mut auth = [0; 2];
    stream.read_exact(&mut auth).await.unwrap();
    assert_eq!(auth, [5, 0]);
    let ip = Ipv4Addr::LOCALHOST.octets();
    stream
        .write_all(&[5, 1, 0, 1, ip[0], ip[1], ip[2], ip[3], 0, 80])
        .await
        .unwrap();
    let mut reply = [0; 10];
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        stream.read_exact(&mut reply),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(reply[1], 2);
}

const TEST_WAIT: Duration = Duration::from_secs(5);

/// A kernel that did not start would never download the nodes it lacks.
#[tokio::test]
async fn a_dns_server_behind_a_group_does_not_need_a_node_for_udp_to_start() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nodes");
    let mut profile = config(&path);
    profile["dns"] = json!({
        "servers": [
            {"name": "picked", "type": "udp", "server": "192.0.2.53", "detour": "feed"},
            {"name": "fastest", "type": "udp", "server": "192.0.2.53", "detour": "fast"},
        ],
        "final": "picked",
    });
    // No nodes yet, then only some that cannot carry UDP.
    for nodes in ["", "http://127.0.0.1:10001#HK"] {
        std::fs::write(&path, nodes).unwrap();
        let engine = start(&dir, &profile).await;
        std::fs::write(&path, "http://127.0.0.1:10002#HK2").unwrap();
        assert_eq!(refresh(&engine).await, 1);
        engine.shutdown();
    }
}

async fn next_request(listener: &TcpListener) -> (TcpStream, String) {
    timeout(TEST_WAIT, async {
        let (stream, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(stream);
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            assert_ne!(reader.read_line(&mut head).await.unwrap(), 0);
        }
        (reader.into_inner(), head)
    })
    .await
    .expect("missing HTTP request")
}

async fn answer(stream: TcpStream, body: &str) {
    answer_with(stream, "", body).await;
}

async fn answer_with(mut stream: TcpStream, headers: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 200 OK\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).await.unwrap();
}

fn add_remote_rule_set(config: &mut Value, rules: &TcpListener) {
    config["rule_sets"] = json!([{
        "type": "remote", "name": "test-rules", "format": "source",
        "url": format!("http://{}/rules.json", rules.local_addr().unwrap()),
    }]);
}

fn apply(engine: &Engine, config: Value) -> JoinHandle<u64> {
    let engine = engine.clone();
    tokio::spawn(async move {
        engine
            .apply(
                engine.generation(),
                &ConfigInput::Config(config.to_string()),
                None,
                None,
            )
            .await
            .unwrap()
    })
}

#[tokio::test]
async fn a_changed_url_keeps_the_old_nodes_until_prefetch_finishes() {
    let dir = tempfile::tempdir().unwrap();
    let feed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rules = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/nodes", feed.local_addr().unwrap());
    let mut config = config(&dir.path().join("unused"));
    config["subscriptions"] = json!([{
        "type": "remote", "name": "feed", "url": format!("{url}?token=old")
    }]);
    let (engine, ()) = tokio::join!(start(&dir, &config), async {
        let (request, head) = next_request(&feed).await;
        assert!(head.starts_with("GET /nodes?token=old "));
        answer(request, "http://127.0.0.1:10001#old").await;
    });
    let generation = engine.generation();
    assert_eq!(engine.selected("feed").as_deref(), Some("feed/old"));
    config["subscriptions"][0]["url"] = json!(format!("{url}?token=new"));
    add_remote_rule_set(&mut config, &rules);

    let apply = apply(&engine, config);
    let ((subscription, head), (rules, _)) =
        tokio::join!(next_request(&feed), next_request(&rules));
    assert!(head.starts_with("GET /nodes?token=new "));
    assert_eq!(engine.generation(), generation);
    assert_eq!(engine.selected("feed").as_deref(), Some("feed/old"));
    answer(subscription, "http://127.0.0.1:10001#new").await;
    answer(
        rules,
        r#"{"version":3,"rules":[{"domain":["example.test"]}]}"#,
    )
    .await;

    let applied = timeout(TEST_WAIT, apply).await.unwrap().unwrap();
    assert_eq!(applied, generation + 1);
    assert_eq!(engine.selected("feed").as_deref(), Some("feed/new"));
}

#[tokio::test]
async fn prefetch_timeout_applies_empty_and_the_scheduler_retries() {
    let dir = tempfile::tempdir().unwrap();
    let feed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rules = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let wait = Duration::from_secs(1);
    let mut config = config(&dir.path().join("unused"));
    config.as_object_mut().unwrap().remove("subscriptions");
    config["groups"] = json!([]);
    config["final"] = "direct".into();
    let engine = start_with(&dir, &config, wait).await;
    let generation = engine.generation();
    config["final"] = "feed".into();
    config["subscriptions"] = json!([{
        "type": "remote", "name": "feed", "url": format!("http://{}/nodes", feed.local_addr().unwrap())
    }]);
    add_remote_rule_set(&mut config, &rules);

    config["subscriptions"][0]["update_interval"] = "1s".into();
    config["rule_sets"][0]["update_interval"] = "1s".into();
    let started = Instant::now();
    let apply = apply(&engine, config.clone());
    // Both prefetches must reach their servers inside the same window,
    // even though neither server sends a response in that window.
    let (first_feed, first_rules) = timeout(wait, async {
        tokio::join!(next_request(&feed), next_request(&rules))
    })
    .await
    .expect("the prefetches did not run concurrently");
    assert_eq!(engine.generation(), generation);

    let applied = tokio::time::timeout_at(started + wait + Duration::from_millis(800), apply)
        .await
        .expect("the prefetches exceeded their shared wait")
        .unwrap();
    assert!(started.elapsed() >= wait);
    assert_eq!(applied, generation + 1);
    assert!(engine.snapshot().instance_id(&id("feed")).is_some());
    assert_eq!(engine.selected("feed"), None);
    assert_failed(
        &engine,
        &config,
        &rivulet_core::reason::Reason::download_timeout(1000),
    )
    .await;
    drop((first_feed, first_rules));

    let ((subscription, _), (rules, _)) = tokio::join!(next_request(&feed), next_request(&rules));
    answer(subscription, "http://127.0.0.1:10001#recovered").await;
    answer(
        rules,
        r#"{"version":3,"rules":[{"domain":["example.test"]}]}"#,
    )
    .await;
    timeout(TEST_WAIT, async {
        while engine.selected("feed").as_deref() != Some("feed/recovered") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the subscription did not recover in the background");
    assert_eq!(engine.generation(), applied);
}

/// Someone who updates sees that it was done, though the provider had nothing new.
#[tokio::test]
async fn an_update_without_changes_is_still_a_check() {
    let dir = tempfile::tempdir().unwrap();
    let feed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = config(&dir.path().join("unused"));
    config["subscriptions"] = json!([{
        "type":"remote","name":"feed","url": format!("http://{}/nodes", feed.local_addr().unwrap()),
    }]);
    let serve = async || answer(next_request(&feed).await.0, "http://127.0.0.1:10001#HK").await;
    let (engine, ()) = tokio::join!(start(&dir, &config), serve());
    let first = feed_status(&engine).await;
    assert!(first.checked_ms >= first.updated_ms && first.updated_ms.is_some());

    tokio::time::sleep(Duration::from_millis(5)).await;
    let (nodes, ()) = tokio::join!(refresh(&engine), serve());
    assert_eq!(nodes, 1);
    let again = feed_status(&engine).await;
    assert_eq!(again.updated_ms, first.updated_ms);
    assert!(again.checked_ms > first.checked_ms, "{again:?}");
}

/// Renewed with the same nodes, a client that reminds of the end hears that it moved.
#[tokio::test]
async fn a_renewal_is_announced_though_the_nodes_stay() {
    let dir = tempfile::tempdir().unwrap();
    let feed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = config(&dir.path().join("unused"));
    config["subscriptions"] = json!([{
        "type":"remote","name":"feed","url": format!("http://{}/nodes", feed.local_addr().unwrap()),
    }]);
    let serve = async |used: u64, expire: u64| {
        let usage = format!(
            "subscription-userinfo: upload=0; download={used}; total=9000; expire={expire}\r\n"
        );
        answer_with(
            next_request(&feed).await.0,
            &usage,
            "http://127.0.0.1:10001#HK",
        )
        .await;
    };
    let (engine, ()) = tokio::join!(start(&dir, &config), serve(1, 1_900_000_000));
    let mut events = engine.events().subscribe(&[EventKind::SubscriptionUpdated]);
    // More of the plan used is no news.
    tokio::join!(refresh(&engine), serve(2, 1_900_000_000));
    tokio::join!(refresh(&engine), serve(3, 1_950_000_000));
    let told = timeout(TEST_WAIT, events.recv()).await.unwrap();
    let Update::Event(told) = told else {
        panic!("{told:?}")
    };
    let Event::SubscriptionUpdated(change) = &told.event else {
        panic!("{told:?}")
    };
    assert_eq!((change.added, change.removed, change.renamed), (0, 0, 0));
    let expire = feed_status(&engine).await.userinfo.unwrap().expire;
    assert_eq!(expire, Some(1_950_000_000));
    assert!(
        timeout(Duration::from_millis(50), events.recv())
            .await
            .is_err()
    );
}

async fn feed_status(engine: &Engine) -> rivulet_control::types::SubscriptionStatus {
    let Reply::SubscriptionList(mut feeds) = engine
        .handle(Request::SubscriptionList(Default::default()))
        .await
        .unwrap()
    else {
        panic!("expected subscription.list");
    };
    feeds.pop().unwrap()
}

async fn assert_failed(engine: &Engine, config: &Value, reason: &rivulet_core::reason::Reason) {
    use rivulet_control::types::{FactStatus, FactValue, RuleSetResult};
    let feed = feed_status(engine).await;
    let rules = engine.rule_sets().await.pop().unwrap();
    assert_eq!(feed.nodes, 0);
    assert_eq!(rules.entries, 0);
    assert_eq!(rules.result, Some(RuleSetResult::Failed));
    assert_eq!(feed.details.as_ref(), Some(reason));
    assert_eq!(rules.details.as_ref(), Some(reason));
    let plan = engine
        .plan(&ConfigInput::Config(config.to_string()))
        .await
        .unwrap();
    for key in [
        "subscriptions.feed.download",
        "rule_sets.test-rules.download",
    ] {
        let fact = plan.facts.iter().find(|f| f.key == key).unwrap();
        assert!(matches!(&fact.value, Some(FactValue::Text(value)) if value == "failed"));
        assert!(matches!(&fact.status, FactStatus::Unavailable(error) if error == reason));
    }
}

async fn restart_after_failure(forbidden: bool) {
    use rivulet_core::reason::Reason;
    let dir = tempfile::tempdir().unwrap();
    let feed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rules = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = config(&dir.path().join("unused"));
    config["subscriptions"] = json!([{
        "type":"remote","name":"feed","url": format!("http://{}/nodes", feed.local_addr().unwrap()),
        "update_interval":"2s"
    }]);
    add_remote_rule_set(&mut config, &rules);
    config["rule_sets"][0]["update_interval"] = "2s".into();
    let long_wait = TEST_WAIT * 3;
    let (wait, reason) = if forbidden {
        (long_wait, Reason::download_refused(403))
    } else {
        (Duration::from_secs(1), Reason::download_timeout(1000))
    };
    let start_engine = start_with(&dir, &config, wait);
    let (engine, held) = timeout(TEST_WAIT, async {
        tokio::join!(start_engine, async {
            let ((mut a, _), (mut b, _)) = tokio::join!(next_request(&feed), next_request(&rules));
            if forbidden {
                let rejected = b"HTTP/1.1 403 Forbidden\r\ncontent-length: 0\r\n\r\n";
                a.write_all(rejected).await.unwrap();
                b.write_all(rejected).await.unwrap();
            }
            (a, b)
        })
    })
    .await
    .expect("startup kept waiting after the first attempt");
    assert_failed(&engine, &config, &reason).await;
    engine.shutdown();
    drop((held, engine));

    // Neither endpoint will answer during restart or apply. A new foreground
    // attempt would wait for long_wait, well past the test deadline.
    let restarted = timeout(TEST_WAIT, start_with(&dir, &config, long_wait))
        .await
        .expect("restart waited for a previously failed source");
    assert_failed(&restarted, &config, &reason).await;
    let empty = json!({"nodes":[{"type":"direct","name":"direct"}],"final":"direct"});
    apply(&restarted, empty).await.unwrap();
    timeout(TEST_WAIT, apply(&restarted, config.clone()))
        .await
        .expect("re-adding previously failed sources waited for another download")
        .unwrap();
    assert_failed(&restarted, &config, &reason).await;

    let ((sub, _), (set, _)) = tokio::join!(next_request(&feed), next_request(&rules));
    answer(sub, "http://127.0.0.1:10001#recovered").await;
    answer(
        set,
        r#"{"version":3,"rules":[{"domain":["example.test"]}]}"#,
    )
    .await;
    timeout(TEST_WAIT, async {
        loop {
            if restarted.selected("feed").as_deref() == Some("feed/recovered")
                && restarted.rule_sets().await[0].entries == 1
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("background retry did not install both resources");
    restarted.shutdown();
    drop(restarted);

    let cached = timeout(TEST_WAIT, start_with(&dir, &config, long_wait))
        .await
        .unwrap();
    assert_eq!(cached.selected("feed").as_deref(), Some("feed/recovered"));
    let feed = feed_status(&cached).await;
    let rules = cached.rule_sets().await.pop().unwrap();
    assert_eq!((feed.nodes, rules.entries), (1, 1));
    assert!(feed.details.is_none() && rules.details.is_none());
    cached.shutdown();
}

#[tokio::test]
async fn hanging_downloads_restart_empty_and_recover() {
    restart_after_failure(false).await;
}

#[tokio::test]
async fn forbidden_downloads_restart_empty_and_recover() {
    restart_after_failure(true).await;
}

#[tokio::test]
async fn a_refresh_in_flight_uses_the_latest_process() {
    let dir = tempfile::tempdir().unwrap();
    let feed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = config(&dir.path().join("unused"));
    config["subscriptions"] = json!([{
        "type": "remote", "name": "feed", "url": format!("http://{}/nodes", feed.local_addr().unwrap()),
        "process": [{"rename":[{"pattern":"^","replace":"old-"}]}]
    }]);
    let body = "http://127.0.0.1:10001#one";
    let (engine, ()) = tokio::join!(start(&dir, &config), async {
        let (request, _) = next_request(&feed).await;
        answer(request, body).await;
    });
    for (prefix, response, expected) in [
        ("second-", body, "feed/second-one"),
        ("third-", "http://127.0.0.1:10001#two", "feed/third-two"),
    ] {
        let refresh = tokio::spawn({
            let engine = engine.clone();
            async move { refresh(&engine).await }
        });
        let (request, _) = next_request(&feed).await;
        config["subscriptions"][0]["process"][0]["rename"][0]["replace"] = prefix.into();
        timeout(TEST_WAIT, apply(&engine, config.clone()))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            engine.selected("feed").as_deref(),
            Some(format!("feed/{prefix}one").as_str())
        );
        answer(request, response).await;
        assert_eq!(timeout(TEST_WAIT, refresh).await.unwrap().unwrap(), 1);
        assert_eq!(engine.selected("feed").as_deref(), Some(expected));
    }
}

#[tokio::test]
async fn a_pick_returns_when_the_subscription_has_the_node_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nodes");
    let both = "http://127.0.0.1:10001#HK\nhttp://127.0.0.1:10002#JP";
    std::fs::write(&path, both).unwrap();
    let engine = start(&dir, &config(&path)).await;
    engine.select("feed", "feed/JP").await.unwrap();
    engine.select("mixed", "feed/JP").await.unwrap();
    std::fs::write(&path, "http://127.0.0.1:10001#HK").unwrap();
    refresh(&engine).await;
    assert_eq!(engine.selected("feed").as_deref(), Some("feed/HK"));
    assert_eq!(engine.selected("mixed").as_deref(), Some("feed/HK"));
    std::fs::write(&path, both).unwrap();
    refresh(&engine).await;
    assert_eq!(engine.selected("feed").as_deref(), Some("feed/JP"));
    assert_eq!(engine.selected("mixed").as_deref(), Some("feed/JP"));
    // Its server changed, not its name.
    std::fs::write(
        &path,
        "http://127.0.0.1:10001#HK\nhttp://127.0.0.1:10009#JP",
    )
    .unwrap();
    refresh(&engine).await;
    assert_eq!(engine.selected("feed").as_deref(), Some("feed/JP"));
}

#[tokio::test]
async fn a_renamed_subscription_keeps_its_nodes_and_picks() {
    let dir = tempfile::tempdir().unwrap();
    let origin = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut profile = config(dir.path());
    profile["subscriptions"][0] = json!({
        "name": "feed",
        "type": "remote",
        "url": format!("http://{}/nodes", origin.local_addr().unwrap()),
        "download_detour": "direct",
    });
    let serve = tokio::spawn(async move {
        let (stream, _) = next_request(&origin).await;
        answer(
            stream,
            "http://127.0.0.1:10001#HK\nhttp://127.0.0.1:10002#JP",
        )
        .await;
        origin
    });
    let engine = start(&dir, &profile).await;
    let _origin = serve.await.unwrap();
    engine.select("feed", "feed/JP").await.unwrap();
    engine.select("mixed", "feed/HK").await.unwrap();
    let rename = json!([{"op": "rename", "section": "subscriptions", "name": "feed", "to": "air"}]);
    // Nothing answers another download: it would time out.
    timeout(
        Duration::from_secs(3),
        engine.apply(
            engine.generation(),
            &ConfigInput::Patch(rename.to_string()),
            None,
            None,
        ),
    )
    .await
    .expect("no download")
    .unwrap();
    assert_eq!(engine.selected("air").as_deref(), Some("air/JP"));
    assert_eq!(engine.selected("mixed").as_deref(), Some("air/HK"));
    // The next start finds what was downloaded, too.
    let renamed = engine.config_view().config;
    engine.shutdown();
    let engine = start_with(&dir, &renamed, Duration::from_millis(100)).await;
    assert_eq!(engine.selected("air").as_deref(), Some("air/JP"));
}

#[tokio::test]
async fn a_refused_feed_keeps_nodes_and_can_be_updated_immediately() {
    let dir = tempfile::tempdir().unwrap();
    let feed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = config(&dir.path().join("unused"));
    config["subscriptions"] = json!([{
        "type":"remote","name":"feed","url": format!("http://{}/nodes", feed.local_addr().unwrap()),
        "update_interval":"6h","download_detour":"direct"
    }]);
    let serve = async || answer(next_request(&feed).await.0, "http://127.0.0.1:10001#HK").await;
    let (engine, ()) = tokio::join!(start(&dir, &config), serve());
    let first = feed_status(&engine).await;
    let deny = async || {
        next_request(&feed)
            .await
            .0
            .write_all(b"HTTP/1.1 404 Gone\r\ncontent-length: 0\r\n\r\n")
            .await
            .unwrap()
    };
    let (nodes, ()) = tokio::join!(refresh(&engine), deny());
    assert_eq!(nodes, 1);
    let refused = feed_status(&engine).await;
    assert_eq!(refused.updated_ms, first.updated_ms);
    assert!(refused.next_update_ms.unwrap() - refused.checked_ms.unwrap() >= 6 * 3_600_000);
    tokio::join!(refresh(&engine), serve());
    assert!(feed_status(&engine).await.error.is_none());
}

#[tokio::test]
async fn unprefixed_subscription_nodes_cannot_replace_builtin_routes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nodes");
    std::fs::write(
        &path,
        r#"{"outbounds":[
            {"type":"http","tag":"direct","server":"127.0.0.1","server_port":10001},
            {"type":"http","tag":"block","server":"127.0.0.1","server_port":10002},
            {"type":"direct","tag":"via","detour":"direct"}
        ]}"#,
    )
    .unwrap();
    let mut cfg = config(&path);
    cfg["subscriptions"][0]["prefix"] = json!(false);
    let engine = start(&dir, &cfg).await;
    let status = feed_status(&engine).await;
    assert_eq!(status.nodes, 2);
    assert_eq!(status.skipped.len(), 1);
    assert_eq!(status.skipped[0].count, 1);
    assert_eq!(
        status.skipped[0].reason,
        rivulet_config::subscriptions::SkipReason::UnsupportedType
    );
    assert_eq!(engine.selected("feed").as_deref(), Some("direct (2)"));
    engine.select("feed", "block (2)").await.unwrap();
    assert_eq!(engine.selected("mixed").as_deref(), Some("direct"));
    let report = check(&registry(), &cfg.to_string(), None).await.unwrap();
    assert!(
        report
            .notes
            .iter()
            .any(|n| n.path == "/groups/0" && n.message.contains("UDP will not switch to direct"))
    );
}
