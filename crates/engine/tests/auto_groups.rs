//! Demand-driven automatic groups using fake outbounds and paused time.
mod support;
use rivulet_control::{
    Event, EventKind, EventSource, Handler, Notice, Update,
    methods::{Reply, Request},
    types::{Empty, GroupStatus, GroupSwitch, GroupSwitchReason, LatencyTest, Network},
};
use serde_json::{Value, json};
use std::time::Duration;
use support::*;
use tokio::time::{Instant, advance};

fn config(kind: &str, mode: &str) -> Value {
    json!({

        "nodes": [{"type": "fake", "name": "a", "label": "a", "mode": mode},
          {"type": "fake", "name": "b", "label": "b"}],
        "groups": [{"type": kind, "name": "auto", "members": ["a", "b"], "interval": "30s", "idle_timeout": "70s"}],
        "final": "auto",
        "latency_test": {"url": "http://127.0.0.1/test", "timeout": "2s"},
    })
}

async fn status(f: &Fixture, tag: &str) -> GroupStatus {
    let Ok(Reply::StateGet(mut state)) = f.engine.handle(Request::StateGet(Empty {})).await else {
        panic!("state.get failed");
    };
    state.groups.remove(tag).unwrap()
}

/// Let the probes, two response heads and the commit of the complete round run
/// without advancing paused time.
async fn settle() {
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
}

fn count(f: &Fixture) -> usize {
    f.hub.probes.lock().unwrap().len()
}

fn set_failed(f: &Fixture, tags: &[&str]) {
    *f.hub.probe_failures.lock().unwrap() = tags.iter().map(|tag| (*tag).into()).collect();
}

async fn switched(events: &mut rivulet_control::EventSubscription) -> GroupSwitch {
    match tokio::time::timeout(WAIT, events.recv()).await.unwrap() {
        Update::Event(Notice {
            event: Event::GroupSwitched(switch),
            ..
        }) => switch,
        other => panic!("{other:?}"),
    }
}

#[tokio::test(start_paused = true)]
async fn probes_only_in_use_then_resumes_with_jitter() {
    let f = start_listening(&config("fallback", "ok").to_string()).await;
    let initial = Instant::now();
    settle().await;
    assert_eq!(Instant::now(), initial);
    advance(Duration::from_secs(86_400)).await;
    assert!(!status(&f, "auto").await.in_use);
    assert_eq!(count(&f), 0);

    let (_, remote) = f.connect("L1", domain("example.com", 443)).await;
    assert_eq!(remote.name, "a");
    settle().await;
    let first = f.hub.probes.lock().unwrap()[0].1;
    assert_eq!(count(&f), 2);
    assert!(status(&f, "auto").await.in_use);
    assert!(status(&f, "auto").await.last_probe_ms.is_some());
    advance(Duration::from_secs(26)).await;
    settle().await;
    assert_eq!(
        count(&f),
        2,
        "jitter cannot shorten a 30s interval below 27s"
    );
    tokio::time::sleep_until(first + Duration::from_secs(34)).await;
    settle().await;
    let second = f.hub.probes.lock().unwrap()[2].1;
    assert!((Duration::from_secs(27)..=Duration::from_secs(33)).contains(&(second - first)));
    tokio::time::sleep_until(first + Duration::from_secs(69)).await;
    settle().await;
    assert_eq!(count(&f), 6);
    advance(Duration::from_secs(2)).await;
    assert!(!status(&f, "auto").await.in_use);
    advance(Duration::from_secs(86_400)).await;
    settle().await;
    assert_eq!(count(&f), 6);

    let _ = f.connect("L1", domain("example.com", 443)).await;
    settle().await;
    assert_eq!(count(&f), 8);
}

#[tokio::test(start_paused = true)]
async fn fallback_switches_and_recovers_but_ignores_an_all_failed_round() {
    let f = start_with_listener(&config("fallback", "ok").to_string(), fake_sleep).await;
    let mut events = f.engine.events().subscribe(&[EventKind::GroupSwitched]);
    let (client, _) = f.connect("L1", domain("example.com", 443)).await;
    settle().await;
    set_failed(&f, &["a", "b"]);
    // After a network change the groups probe once a node is reached.
    f.engine.report_network_change();
    settle().await;
    assert_eq!(count(&f), 2);
    let _ = f.connect("L1", domain("example.com", 443)).await;
    settle().await;
    assert_eq!(count(&f), 4);
    assert_eq!(status(&f, "auto").await.tcp.as_deref(), Some("a"));

    set_failed(&f, &["a"]);
    // A short sleep is not a wake.
    f.engine.platform_will_sleep();
    sleep_for(Duration::from_secs(5));
    f.engine.platform_did_wake();
    let _ = f.connect("L1", domain("example.com", 443)).await;
    settle().await;
    assert_eq!(count(&f), 4);
    f.engine.platform_will_sleep();
    sleep_for(Duration::from_secs(60));
    f.engine.platform_did_wake();
    settle().await;
    assert_eq!(count(&f), 4);
    let _ = f.connect("L1", domain("example.com", 443)).await;
    settle().await;
    let event = switched(&mut events).await;
    assert_eq!(event.network, Network::Tcp);
    assert_eq!(event.previous.as_deref(), Some("a"));
    assert_eq!(event.member.as_deref(), Some("b"));
    assert_eq!(event.reason, GroupSwitchReason::Probe);
    assert_eq!(switched(&mut events).await.network, Network::Udp);
    assert_eq!(f.engine.flow_count(), 1);
    drop(client);

    set_failed(&f, &[]);
    f.engine.report_network_change();
    let _ = f.connect("L1", domain("example.com", 443)).await;
    settle().await;
    let event = switched(&mut events).await;
    assert_eq!(event.member.as_deref(), Some("a"));
    assert_eq!(event.reason, GroupSwitchReason::Recovered);
}

#[tokio::test(start_paused = true)]
async fn counts_first_retryable_node_failure_and_rate_limits_further_probes() {
    let f = start_listening(&config("fallback", "group_flaky").to_string()).await;
    let _ = f.connect("L1", domain("example.com", 443)).await;
    settle().await;
    assert_eq!(
        count(&f),
        2,
        "the activation and the first failure share a round"
    );
    advance(Duration::from_secs(1)).await;
    let _ = f.connect("L1", domain("example.com", 8443)).await;
    settle().await;
    assert_eq!(
        count(&f),
        4,
        "first-attempt failure counts despite a successful retry"
    );
    let _ = f.connect("L1", domain("example.com", 8443)).await;
    settle().await;
    assert_eq!(count(&f), 4);
    advance(Duration::from_secs(10)).await;
    set_failed(&f, &["a"]);
    let mut events = f.engine.events().subscribe(&[EventKind::GroupSwitched]);
    let _ = f.connect("L1", domain("example.com", 8443)).await;
    settle().await;
    assert_eq!(count(&f), 6);
    let event = switched(&mut events).await;
    assert_eq!(event.reason, GroupSwitchReason::Failure);
    assert_eq!(event.member.as_deref(), Some("b"));
}

#[tokio::test(start_paused = true)]
async fn destination_reply_does_not_trigger_a_probe() {
    let f = start_listening(&config("fallback", "target_unreachable").to_string()).await;
    let (_, sink) = f.hub.sink("L1", None).await;
    let connect = || offer_stream(&f.hub, &sink, "in", domain("example.com", 443));
    let (_client, answer) = connect();
    assert!(matches!(outcome(answer).await, Outcome::Rejected(_)));
    settle().await;
    assert_eq!(count(&f), 2);
    advance(Duration::from_secs(12)).await;
    let (_client, answer) = connect();
    assert!(matches!(outcome(answer).await, Outcome::Rejected(_)));
    settle().await;
    assert_eq!(count(&f), 2);
}

#[tokio::test(start_paused = true)]
async fn all_destinations_follow_the_probed_or_manual_choice() {
    for kind in ["fallback", "urltest", "selector"] {
        let mut cfg = config(kind, "ok");
        if kind == "selector" {
            cfg["groups"][0] = json!({"type": kind, "name": "auto", "members": ["a", "b"]});
        }
        let f = start_listening(&cfg.to_string()).await;
        assert_eq!(status(&f, "auto").await.tcp.as_deref(), Some("a"));
        if kind == "selector" {
            f.engine.select("auto", "b").await.unwrap();
        } else {
            set_failed(&f, &["a"]);
            let _ = f.connect("L1", domain("www.youtube.com", 443)).await;
            settle().await;
        }
        assert_eq!(status(&f, "auto").await.tcp.as_deref(), Some("b"));
        for host in ["www.youtube.com", "www.google.com", "unknown.invalid"] {
            let (_, remote) = f.connect("L1", domain(host, 443)).await;
            assert_eq!(remote.name, "b", "{kind} for {host}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn automatic_udp_never_inherits_direct_from_another_member() {
    for kind in ["fallback", "urltest"] {
        let mut cfg = config(kind, "ok");
        cfg["nodes"][0]["udp"] = json!(false);
        cfg["nodes"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name":"local","type":"direct"}));
        cfg["groups"][0]["members"] = json!(["a", "nested", "direct"]);
        cfg["groups"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name":"nested","members":["local","b"]}));
        let f = start_listening(&cfg.to_string()).await;
        let group = status(&f, "auto").await;
        assert_eq!(group.tcp.as_deref(), Some("a"));
        assert_eq!(group.udp, None);
        f.engine.select("nested", "b").await.unwrap();
        assert_eq!(status(&f, "auto").await.udp.as_deref(), Some("nested"));
        f.engine.select("nested", "local").await.unwrap();
        assert_eq!(status(&f, "auto").await.udp, None);
        cfg["groups"][0]["members"] = json!(["nested", "a", "direct"]);
        f.apply(&cfg.to_string(), None).await.unwrap();
        let group = status(&f, "auto").await;
        assert_eq!(group.tcp.as_deref(), Some("nested"));
        assert_eq!(group.udp.as_deref(), Some("nested"));
    }
}

#[tokio::test(start_paused = true)]
async fn udp_and_tcp_choose_separately() {
    let mut cfg = config("fallback", "ok");
    cfg["nodes"][0]["udp"] = json!(false);
    let f = start_listening(&cfg.to_string()).await;
    let group = status(&f, "auto").await;
    assert_eq!(group.tcp.as_deref(), Some("a"));
    assert_eq!(group.udp.as_deref(), Some("b"));
    let _ = f.connect("L1", domain("example.com", 443)).await;
    let (_, sink) = f.hub.sink("L1", None).await;
    let (mut session, answer) = offer_datagrams(&f.hub, &sink, "in");
    assert!(matches!(outcome(answer).await, Outcome::Accepted(_)));
    session.send(domain("example.com", 443), b"datagram");
    assert_eq!(session.recv(WAIT).await.unwrap().1, b"datagram");
    assert_eq!(f.hub.opens("a"), 0);
    assert_eq!(f.hub.opens("b"), 1);
}

#[tokio::test(start_paused = true)]
async fn reload_keeps_current_choice_and_activity_then_recomputes_for_new_members() {
    let mut cfg = config("fallback", "ok");
    let f = start_listening(&cfg.to_string()).await;
    set_failed(&f, &["a"]);
    let _ = f.connect("L1", domain("example.com", 443)).await;
    settle().await;
    assert_eq!(status(&f, "auto").await.tcp.as_deref(), Some("b"));
    cfg["groups"][0]["idle_timeout"] = json!("80s");
    f.apply(&cfg.to_string(), None).await.unwrap();
    let group = status(&f, "auto").await;
    assert!(group.in_use);
    assert_eq!(group.tcp.as_deref(), Some("b"));
    settle().await;
    assert_eq!(count(&f), 2);

    cfg["groups"][0]["members"] = json!(["b", "a", "c"]);
    cfg["nodes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type": "fake", "name": "c", "label": "c"}));
    f.apply(&cfg.to_string(), None).await.unwrap();
    assert!(status(&f, "auto").await.in_use);
    assert_eq!(status(&f, "auto").await.tcp.as_deref(), Some("b"));
    settle().await;
    assert_eq!(count(&f), 5, "all three members probed again");
}

#[tokio::test(start_paused = true)]
async fn a_new_node_under_the_same_name_does_not_inherit_probe_failures() {
    let mut cfg = config("fallback", "ok");
    let f = start_listening(&cfg.to_string()).await;
    set_failed(&f, &["a"]);
    let _ = f.connect("L1", domain("example.com", 443)).await;
    settle().await;
    assert_eq!(status(&f, "auto").await.tcp.as_deref(), Some("b"));
    cfg["nodes"][0]["label"] = json!("fresh");
    f.apply(&cfg.to_string(), None).await.unwrap();
    settle().await;
    assert_eq!(status(&f, "auto").await.tcp.as_deref(), Some("a"));
    assert_eq!(count(&f), 4, "a new round for the changed membership");
}

#[tokio::test(start_paused = true)]
async fn nesting_and_manual_latency_use_the_same_paths_and_records() {
    let mut cfg = config("urltest", "ok");
    cfg["groups"][0]["members"] = json!(["inner", "b"]);
    cfg["groups"].as_array_mut().unwrap().extend([
        json!({"type": "selector", "name": "inner", "members": ["a"]}),
        json!({"type": "selector", "name": "outer", "members": ["auto"]}),
    ]);
    cfg["final"] = json!("outer");
    let f = start_listening(&cfg.to_string()).await;
    assert!(
        f.engine
            .select("auto", "b")
            .await
            .unwrap_err()
            .to_string()
            .contains("does not accept manual selection")
    );
    set_failed(&f, &["a"]);
    let Ok(Reply::OutboundsTest(results)) = f
        .engine
        .handle(Request::OutboundsTest(LatencyTest {
            outbounds: vec!["outer".into()],
            ..LatencyTest::default()
        }))
        .await
    else {
        panic!("group latency test failed");
    };
    assert_eq!(
        results
            .iter()
            .map(|r| r.outbound.as_str())
            .collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert_eq!(status(&f, "auto").await.tcp.as_deref(), Some("b"));
    assert!(!status(&f, "auto").await.in_use);

    let (run, _) = f.hub.sink("L1", None).await;
    let f = f.restart(&cfg.to_string()).await;
    f.hub.sink("L1", Some(run)).await;
    assert_eq!(status(&f, "auto").await.tcp.as_deref(), Some("b"));
    let (_, remote) = f.connect("L1", domain("example.com", 443)).await;
    assert_eq!(remote.name, "b");
    settle().await;
    assert!(status(&f, "auto").await.in_use);
    assert_eq!(
        count(&f),
        4,
        "the automatic probe tested inner's current member and b"
    );
}

/// A round of hundreds takes long: whatever answers first carries what comes
/// in the meantime, and the best one of all takes over at the end.
#[tokio::test(start_paused = true)]
async fn the_first_member_that_answers_takes_over_from_one_that_does_not() {
    const MEMBERS: usize = 500;
    let mut config = config("urltest", "ok");
    let names: Vec<_> = (0..MEMBERS).map(|i| format!("n{i:03}")).collect();
    config["nodes"] = names
        .iter()
        .map(|name| json!({"type": "fake", "name": name, "label": name}))
        .collect();
    config["groups"][0]["members"] = json!(names);
    let f = start_listening(&config.to_string()).await;
    // What a provider puts first to say something with is no node.
    set_failed(&f, &["n000", "n001"]);
    settle().await;
    assert_eq!(count(&f), 0, "nothing is measured before it is used");
    let _ = f.connect("L1", domain("example.com", 443)).await;
    while status(&f, "auto").await.tcp.as_deref() == Some("n000") {
        tokio::task::yield_now().await;
    }
    let measured = count(&f);
    assert!(measured < 30, "{measured} of {MEMBERS} were measured first");
    assert!(status(&f, "auto").await.last_probe_ms.is_none());
    let (_, remote) = f.connect("L1", domain("example.com", 443)).await;
    assert_ne!(remote.name, "n000");
    while status(&f, "auto").await.last_probe_ms.is_none() {
        tokio::task::yield_now().await;
    }
    assert_eq!(count(&f), MEMBERS, "a round measures each member once");
}

#[tokio::test(start_paused = true)]
async fn a_path_change_releases_all_permits_and_waits_for_verification() {
    use std::sync::atomic::Ordering;

    let mut config = config("urltest", "ok");
    let names: Vec<_> = (0..32).map(|i| format!("n{i}")).collect();
    config["nodes"] = names
        .iter()
        .map(|name| json!({"type":"fake","name":name,"label":name}))
        .collect();
    config["groups"][0]["members"] = json!(names);
    let f = start_listening(&config.to_string()).await;
    let mut events = f.engine.events().subscribe(&[EventKind::LatencyTested]);
    f.hub.stall_probes.store(true, Ordering::Relaxed);
    let _ = f.connect("L1", domain("example.com", 443)).await;
    settle().await;
    assert_eq!(count(&f), 10);

    // Join the same tests in another order, including ones without a permit.
    let reversed: Vec<_> = names.iter().rev().cloned().collect();
    let manual = || {
        f.engine.handle(Request::OutboundsTest(LatencyTest {
            outbounds: reversed.clone(),
            ..LatencyTest::default()
        }))
    };
    let (first, second) = (manual(), manual());
    tokio::pin!(first, second);
    assert!(futures_util::poll!(&mut first).is_pending());
    assert!(futures_util::poll!(&mut second).is_pending());
    let now = Instant::now();
    f.engine.report_network_change();
    f.hub.stall_probes.store(false, Ordering::Relaxed);
    let (Ok(Reply::OutboundsTest(a)), Ok(Reply::OutboundsTest(b))) = tokio::join!(first, second)
    else {
        panic!()
    };
    assert_eq!(a, b);
    assert!(a.iter().map(|r| &r.outbound).eq(&reversed));
    assert!(a.iter().all(|r| {
        r.error
            .as_ref()
            .is_some_and(|e| e.message.contains("network changed"))
    }));
    settle().await;
    assert_eq!(Instant::now(), now, "no timeout needed to free the permits");
    assert_eq!(count(&f), 10, "no further dials on the old path");
    assert!(events.take().is_none());
    assert!(status(&f, "auto").await.last_probe_ms.is_none());

    let _ = f.connect("L1", domain("example.com", 443)).await;
    let verified = Instant::now();
    settle().await;
    assert_eq!(Instant::now(), verified);
    assert_eq!(count(&f), 10 + names.len());
    assert!(status(&f, "auto").await.last_probe_ms.is_some());
    for _ in &names {
        assert!(matches!(events.take(), Some(Update::Event(Notice {
            event: Event::LatencyTested(r), ..
        })) if r.error.is_none()));
    }
    assert!(events.take().is_none());
}
