//! Routing decisions, outbound failures, admission and per-destination UDP.
mod support;
use rivulet_control::{
    Event, EventKind, EventSource, Handler, Notice, RejectCause, RejectMethod, Update,
    methods::{Reply, Request},
    types::{
        CloseFlows, CloseSelection, Explain, ExplainSubject, FlowFilter, FlowPage, FlowState,
        Network,
    },
};
use rivulet_core::{buf::AllocHint, error::FlowErrorKind};
use serde_json::json;
use std::time::Duration;
use support::*;

fn config(max_rules: serde_json::Value) -> String {
    json!({

        "nodes": [
            {"type": "fake", "name": "a", "label": "a"},
            {"type": "fake", "name": "b", "label": "b"},
            {"type": "fake", "name": "refusing", "label": "refusing", "mode": "refuse"},
            {"type": "fake", "name": "slow", "label": "slow", "delay_ms": 10_000},
            {"type": "fake", "name": "flaky", "label": "flaky", "mode": "flaky"},
            {"type": "fake", "name": "broken", "label": "broken", "mode": "broken"},
            {"type": "block", "name": "block"},
        ],
        "rules": max_rules, "final": "b",
    })
    .to_string()
}

async fn answer(f: &Fixture, target: rivulet_core::addr::Target) -> Outcome {
    let (_, sink) = f.hub.sink("L1", None).await;
    let (_client, rx) = offer_stream(&f.hub, &sink, "in", target);
    outcome(rx).await
}

#[tokio::test]
async fn reject_rule_rejects_the_offer() {
    let f = start_listening(&config(
        json!([{"domain": "blocked.test", "action": "reject"}]),
    ))
    .await;
    assert!(matches!(
        answer(&f, domain("blocked.test", 443)).await,
        Outcome::Rejected(FlowErrorKind::Rejected)
    ));
}

/// The next `flow_rejected` event on a subscription to it.
async fn rejection(
    events: &mut rivulet_control::EventSubscription,
) -> rivulet_control::FlowRejection {
    match tokio::time::timeout(WAIT, events.recv())
        .await
        .expect("no flow_rejected event")
    {
        Update::Event(Notice {
            event: Event::FlowRejected(r),
            ..
        }) => r,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn block_outbound_rejects_the_offer() {
    let mut config: serde_json::Value = serde_json::from_str(&config(json!([
        {"name": "smtp", "port": 25, "to": "block"},
        {"port": 26, "to": "via-selector"},
    ])))
    .unwrap();
    config
        .as_object_mut()
        .unwrap()
        .entry("groups")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .unwrap()
        .push(json!({"type": "selector", "name": "via-selector", "members": ["block", "a"]}));
    let f = start_listening(&config.to_string()).await;
    let mut events = f.engine.events().subscribe(&[EventKind::FlowRejected]);
    assert!(matches!(
        answer(&f, socket("198.51.100.1:25")).await,
        Outcome::Rejected(FlowErrorKind::Rejected)
    ));
    let r = rejection(&mut events).await;
    assert_eq!(r.destination, "198.51.100.1:25");
    assert_eq!(r.network, Network::Tcp);
    assert_eq!(r.cause, RejectCause::Block);
    assert_eq!(r.reason, "block outbound 'block' (rule 1 (smtp))");
    assert_eq!(r.method, RejectMethod::Default);
    // Through a selector, the reason names the choice that led to it.
    assert!(matches!(
        answer(&f, socket("198.51.100.1:26")).await,
        Outcome::Rejected(FlowErrorKind::Rejected)
    ));
    let r = rejection(&mut events).await;
    assert_eq!(r.cause, RejectCause::Block);
    assert_eq!(
        r.reason,
        "block outbound 'block' (rule 2, via-selector selects block)"
    );
    let stats = stats(&f).await;
    assert_eq!((stats.rejected_flows, stats.dropped_flows), (2, 0));
    // Never tracked: a blocked flow does not reach the flow table.
    assert!(flows(&f).await.is_empty());
}

#[tokio::test]
async fn blocked_datagram_destinations_are_announced() {
    let f = start_listening(&config(json!([
        {"port": 25, "to": "block"},
        {"port": 53, "to": "a"},
    ])))
    .await;
    let mut events = f.engine.events().subscribe(&[EventKind::FlowRejected]);
    let (_, sink) = f.hub.sink("L1", None).await;
    let (mut client, rx) = offer_datagrams(&f.hub, &sink, "in");
    assert!(matches!(outcome(rx).await, Outcome::Accepted(_)));
    client.send(socket("192.0.2.1:25"), b"blocked");
    let r = rejection(&mut events).await;
    assert_eq!(
        (r.destination.as_str(), r.network),
        ("192.0.2.1:25", Network::Udp)
    );
    assert_eq!(r.cause, RejectCause::Block);
    assert_eq!(r.reason, "block outbound 'block' (rule 1)");
    assert_eq!(client.recv(Duration::from_millis(100)).await, None);
    // Other destinations of the session are unaffected.
    client.send(socket("192.0.2.53:53"), b"ok");
    assert_eq!(
        client.recv(WAIT).await,
        Some((socket("192.0.2.53:53"), b"ok".to_vec()))
    );
    assert_eq!(stats(&f).await.rejected_flows, 1);
}

#[tokio::test]
async fn outbound_failure_reaches_the_inbound_classified() {
    let f = start_listening(&config(json!([{"domain": "down.test", "to": "refusing"}]))).await;
    let mut events = f.engine.events().subscribe(&[EventKind::ComponentError]);
    assert!(matches!(
        answer(&f, domain("down.test", 443)).await,
        Outcome::Rejected(FlowErrorKind::Refused)
    ));
    match events.recv().await {
        Update::Event(Notice {
            event: Event::ComponentError(e),
            ..
        }) => assert_eq!(e.tag, "refusing"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn connect_timeout_is_reported_as_timeout() {
    let f = start_with_listener(
        &config(json!([{"domain": "slow.test", "to": "slow"}])),
        |o| o.connect_timeout = Duration::from_millis(50),
    )
    .await;
    assert!(matches!(
        answer(&f, domain("slow.test", 443)).await,
        Outcome::Rejected(FlowErrorKind::Timeout)
    ));
}

/// An outbound that knows why nothing answers (a Tailscale device that is
/// offline) is still asked to connect, and the timeout then says why; also
/// through a group.
#[tokio::test]
async fn a_timeout_says_what_the_outbound_knows() {
    let mut config: serde_json::Value = serde_json::from_str(&config(json!([
        {"domain": "nas.test", "to": "pick"},
        {"domain": "slow.test", "to": "slow"},
    ])))
    .unwrap();
    config["nodes"].as_array_mut().unwrap().push(
        json!({"type": "fake", "name": "silent", "label": "silent", "mode": "offline", "delay_ms": 10_000}),
    );
    config["groups"] = json!([{"type": "selector", "name": "pick", "members": ["silent"]}]);
    let f = start_with_listener(&config.to_string(), |o| {
        o.connect_timeout = Duration::from_millis(50)
    })
    .await;
    let mut events = f.engine.events().subscribe(&[EventKind::ComponentError]);
    let started = tokio::time::Instant::now();
    for (name, code) in [
        ("nas.test", "tailscale.peer_offline"),
        ("slow.test", "outbound.timeout"),
    ] {
        assert!(matches!(
            answer(&f, domain(name, 443)).await,
            Outcome::Rejected(FlowErrorKind::Timeout)
        ));
        match events.recv().await {
            Update::Event(Notice {
                event: Event::ComponentError(e),
                ..
            }) => assert_eq!(e.details.unwrap().code.as_str(), code),
            other => panic!("{other:?}"),
        }
    }
    assert!(started.elapsed() >= Duration::from_millis(100));
}

#[tokio::test]
async fn a_broken_connection_is_retried_once_on_a_new_one() {
    let f = start_listening(&config(json!([
        {"domain": "flaky.test", "to": "flaky"},
        {"domain": "broken.test", "to": "broken"},
        {"domain": "down.test", "to": "refusing"},
    ])))
    .await;
    // The second try (with `retry` set) connects.
    let (_client, remote) = f.connect("L1", domain("flaky.test", 80)).await;
    assert_eq!(remote.name, "flaky");
    assert_eq!(f.hub.retries.lock().unwrap()["flaky"], 1);
    // Only once.
    assert!(matches!(
        answer(&f, domain("broken.test", 80)).await,
        Outcome::Rejected(FlowErrorKind::Io)
    ));
    assert_eq!(f.hub.retries.lock().unwrap()["broken"], 1);
    // A refusal is about the destination: no retry.
    assert!(matches!(
        answer(&f, domain("down.test", 80)).await,
        Outcome::Rejected(FlowErrorKind::Refused)
    ));
    assert!(!f.hub.retries.lock().unwrap().contains_key("refusing"));
    let s = stats(&f).await;
    assert_eq!(s.retried_flows, 2);
    assert!(s.tasks > 0);
}

#[tokio::test]
async fn a_network_change_reaches_every_outbound() {
    let f = start_listening(&config(json!([]))).await;
    let mut changes = f.engine.network_changes();
    f.engine.report_network_change();
    assert_eq!(
        changes.recv().await.unwrap(),
        rivulet_engine::NetworkChange::Interface
    );
    let seen = f.hub.network_changes.lock().unwrap().clone();
    for name in ["a", "b", "refusing", "slow", "flaky", "broken"] {
        assert_eq!(seen.get(name), Some(&1), "{name}: {seen:?}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn sigcont_counts_as_a_wake() {
    let f = start_with_listener(&config(json!([])), |o| o.sleep_notifications = true).await;
    let mut resumes = f.engine.resumes();
    let mut changes = f.engine.network_changes();
    let status = std::process::Command::new("kill")
        .args(["-CONT", &std::process::id().to_string()])
        .status()
        .unwrap();
    assert!(status.success());
    let resume = tokio::time::timeout(WAIT, resumes.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        resume.detected_by,
        rivulet_control::types::ResumeSource::Continued
    ));
    assert_eq!(
        changes.recv().await.unwrap(),
        rivulet_engine::NetworkChange::Resumed
    );
    assert_eq!(f.hub.network_changes.lock().unwrap().get("a"), Some(&1));
}

#[tokio::test]
async fn while_nodes_fail_dns_answers_are_provisional() {
    let dns = DnsServer::start().await;
    for name in ["early.test", "late.test"] {
        dns.set(name, &["192.0.2.9"]);
    }
    let mut config: serde_json::Value = serde_json::from_str(&config(json!([
        {"domain": "broken.test", "to": "broken"},
        {"domain": "ok.test", "to": "a"},
    ])))
    .unwrap();
    config["dns"] = json!({"servers": [dns.entry("local")], "final": "local"});
    let f = start_listening(&config.to_string()).await;
    let cache = |name: &str| {
        let engine = f.engine.clone();
        let request = rivulet_control::types::DnsQuery {
            domain: name.into(),
            query_type: None,
            origin: None,
        };
        async move { engine.dns_query(&request).await.unwrap()["cache"].clone() }
    };
    assert_eq!(cache("early.test").await, "miss");
    // A node cannot be reached: answers from now on are provisional.
    assert!(matches!(
        answer(&f, domain("broken.test", 80)).await,
        Outcome::Rejected(FlowErrorKind::Io)
    ));
    assert_eq!(cache("late.test").await, "miss");
    assert_eq!(cache("late.test").await, "hit");
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(cache("late.test").await, "miss", "kept at most a second");
    // A node is reached: provisional answers go, older ones stay.
    let (_client, _remote) = f.connect("L1", domain("ok.test", 80)).await;
    assert_eq!(cache("late.test").await, "miss");
    assert_eq!(cache("early.test").await, "hit");
    assert_eq!(cache("late.test").await, "hit");
}

#[tokio::test]
async fn rules_that_need_resolution_resolve_domains() {
    let dns = DnsServer::start().await;
    dns.set("app.test", &["127.0.0.1"]);
    let with_dns = |rules: serde_json::Value| {
        let mut config: serde_json::Value = serde_json::from_str(&config(rules)).unwrap();
        config["dns"] = json!({"servers": [dns.entry("local")], "final": "local"});
        config.to_string()
    };
    let f = start_listening(&with_dns(json!([
        {"ip_cidr": ["127.0.0.0/8", "::1/128"], "resolve": true, "to": "a"},
    ])))
    .await;
    let (_client, remote) = f.connect("L1", domain("app.test", 80)).await;
    assert_eq!(remote.name, "a");
    assert_eq!(remote.target, domain("app.test", 80), "the domain is kept");
    assert!(dns.queries("app.test") >= 1);
    // Without `resolve` the same rule does not apply to domains.
    let f = start_listening(&with_dns(json!([{"ip_cidr": "127.0.0.0/8", "to": "a"}]))).await;
    let (_client, remote) = f.connect("L1", domain("app.test", 80)).await;
    assert_eq!(remote.name, "b");
}

#[tokio::test]
async fn accepted_offers_carry_the_outbound_framing() {
    let f = start_listening(&config(json!([]))).await;
    let (_, sink) = f.hub.sink("L1", None).await;
    let (_client, rx) = offer_stream(&f.hub, &sink, "in", domain("example.com", 443));
    let _remote = f.hub.remote().await;
    match outcome(rx).await {
        Outcome::Accepted(reply) => {
            assert_eq!(reply.alloc, AllocHint::new(OUT_HEADROOM, OUT_TAILROOM));
            assert_eq!(reply.bound, Some(OUT_LOCAL.parse().unwrap()));
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn admission_limit_rejects_excess_flows() {
    let f = start_with_listener(&config(json!([])), |o| o.max_flows = 1).await;
    let mut events = f.engine.events().subscribe(&[EventKind::FlowRejected]);
    let (_client, _remote) = f.connect("L1", domain("example.com", 443)).await;
    assert!(matches!(
        answer(&f, domain("example.org", 443)).await,
        Outcome::Rejected(FlowErrorKind::Rejected)
    ));
    let r = rejection(&mut events).await;
    assert_eq!(
        (r.destination.as_str(), r.network),
        ("example.org:443", Network::Tcp)
    );
    assert_eq!(r.cause, RejectCause::FlowLimit);
    assert_eq!(r.reason, "flow limit reached");
    assert_eq!(r.method, RejectMethod::Default);
    // Datagram sessions count against the same limit.
    let (_, sink) = f.hub.sink("L1", None).await;
    let (_datagrams, rx) = offer_datagrams(&f.hub, &sink, "in");
    assert!(matches!(
        outcome(rx).await,
        Outcome::Rejected(FlowErrorKind::Rejected)
    ));
    let r = rejection(&mut events).await;
    assert_eq!(
        (r.network, r.cause, r.reason.as_str()),
        (Network::Udp, RejectCause::FlowLimit, "flow limit reached")
    );
    let stats = stats(&f).await;
    assert_eq!((stats.rejected_flows, stats.dropped_flows), (2, 0));
    // One log line for the burst, not one per refusal.
    let logs = f.engine.logs(&rivulet_control::types::LogQuery::default());
    let lines: Vec<_> = logs
        .entries
        .iter()
        .filter(|e| e.message.starts_with("flow limit reached"))
        .map(|e| e.message.as_str())
        .collect();
    assert_eq!(
        lines,
        ["flow limit reached: refused a new flow, all 1 slots are occupied"]
    );
}

#[tokio::test(start_paused = true)]
async fn ios_admission_reclaims_oldest_udp_then_idle_tcp() {
    let f = start_with_listener(&config(json!([])), |o| {
        o.apply_ios_shape();
        o.max_flows = 3;
    })
    .await;
    let mut events = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let (_tcp, _remote) = f.connect("L1", domain("old.test", 443)).await;
    tokio::time::advance(Duration::from_secs(1)).await;
    let (_, sink) = f.hub.sink("L1", None).await;
    let peer = socket("192.0.2.1:443");
    let (mut older_udp, answer_older) = offer_datagrams(&f.hub, &sink, "in");
    assert!(matches!(outcome(answer_older).await, Outcome::Accepted(_)));
    older_udp.send(peer.clone(), b"old");
    assert_eq!(older_udp.recv(WAIT).await.unwrap().1, b"old");
    tokio::time::advance(Duration::from_secs(1)).await;
    let (mut newer_udp, answer_newer) = offer_datagrams(&f.hub, &sink, "in");
    assert!(matches!(outcome(answer_newer).await, Outcome::Accepted(_)));
    newer_udp.send(peer, b"new");
    assert_eq!(newer_udp.recv(WAIT).await.unwrap().1, b"new");
    tokio::time::advance(Duration::from_secs(31)).await;

    let (_new_one, _remote_one) = f.connect("L1", domain("new-one.test", 443)).await;
    assert!(
        older_udp
            .from_engine
            .try_recv()
            .is_err_and(|e| { e == tokio::sync::mpsc::error::TryRecvError::Disconnected })
    );
    assert!(
        newer_udp
            .from_engine
            .try_recv()
            .is_err_and(|e| { e == tokio::sync::mpsc::error::TryRecvError::Empty })
    );
    let (_new_two, _new_three) = tokio::join!(
        f.connect("L1", domain("new-two.test", 443)),
        f.connect("L1", domain("new-three.test", 443)),
    );
    assert_eq!(f.engine.flow_count(), 3);
    for _ in 0..3 {
        let notice = tokio::time::timeout(WAIT, events.recv()).await.unwrap();
        let Update::Event(Notice {
            event: Event::FlowClosed(end),
            ..
        }) = notice
        else {
            panic!("{notice:?}");
        };
        assert_eq!(end.reason, rivulet_control::FlowEndReason::IdleTimeout);
    }
    assert_eq!(stats(&f).await.reclaimed_flows, 3);
    assert_eq!(stats(&f).await.rejected_flows, 0);
    assert!(matches!(
        answer(&f, domain("full.test", 443)).await,
        Outcome::Rejected(FlowErrorKind::Rejected)
    ));
    assert_eq!(stats(&f).await.rejected_flows, 1);
}

#[tokio::test]
async fn datagrams_are_routed_per_destination() {
    let f = start_listening(&config(json!([
        {"port": 9, "action": "reject"},
        {"port": 53, "to": "a"},
    ])))
    .await;
    let (_, sink) = f.hub.sink("L1", None).await;
    let (mut client, rx) = offer_datagrams(&f.hub, &sink, "in");
    assert!(matches!(outcome(rx).await, Outcome::Accepted(_)));
    let dns1 = socket("192.0.2.53:53");
    let dns2 = socket("198.51.100.53:53");
    let other = socket("203.0.113.7:443");
    client.send(dns1.clone(), b"one");
    assert_eq!(
        client.recv(WAIT).await,
        Some((dns1.clone(), b"one".to_vec()))
    );
    client.send(dns1.clone(), b"two");
    assert_eq!(
        client.recv(WAIT).await,
        Some((dns1.clone(), b"two".to_vec()))
    );
    client.send(dns2.clone(), b"three");
    assert_eq!(client.recv(WAIT).await, Some((dns2, b"three".to_vec())));
    client.send(socket("203.0.113.9:9"), b"dropped");
    assert_eq!(client.recv(Duration::from_millis(100)).await, None);
    client.send(other.clone(), b"four");
    assert_eq!(client.recv(WAIT).await, Some((other, b"four".to_vec())));
    // One outbound session per (outbound, destination).
    assert_eq!((f.hub.opens("a"), f.hub.opens("b")), (2, 1));
    assert_eq!(f.engine.flow_count(), 1);
}

#[tokio::test]
async fn idle_datagram_sessions_end() {
    let f = start_with_listener(&config(json!([])), |o| {
        o.udp_idle_timeout = Duration::from_millis(100)
    })
    .await;
    let (_, sink) = f.hub.sink("L1", None).await;
    let (client, rx) = offer_datagrams(&f.hub, &sink, "in");
    assert!(matches!(outcome(rx).await, Outcome::Accepted(_)));
    client.send(socket("192.0.2.53:53"), b"x");
    f.wait_flows(1).await;
    f.wait_flows(0).await;
}

#[tokio::test]
async fn auth_user_rules_route_by_user() {
    let f = start_listening(&config(json!([{"auth_user": ["alice"], "to": "a"}]))).await;
    let (_, sink) = f.hub.sink("L1", None).await;
    for (user, expected) in [(Some("alice"), "a"), (Some("bob"), "b"), (None, "b")] {
        let (_client, answer) =
            offer_stream_as(&f.hub, &sink, "in", domain("example.com", 443), user);
        assert_eq!(f.hub.remote().await.name, expected, "{user:?}");
        assert!(matches!(outcome(answer).await, Outcome::Accepted(_)));
    }
}

#[tokio::test]
async fn inbounds_are_built_with_their_tag() {
    let f = start_listening(&config(json!([{"inbound": "in", "to": "a"}]))).await;
    let builds = f.hub.inbound_builds.lock().unwrap().clone();
    assert_eq!(builds.len(), 1);
    assert_eq!(builds[0].tag.as_deref(), Some("in"));
    // Offers carry the tag the inbound learned; the engine stamps the
    // generation of the snapshot that dispatched them.
    let (_client, remote) = f.connect("L1", domain("example.com", 443)).await;
    assert_eq!(remote.name, "a");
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
    assert_eq!(list.flows[0].inbound, "in");
    assert_eq!(list.flows[0].generation, f.engine.generation());
    let Reply::RouteExplain(explain) = f
        .engine
        .handle(Request::RouteExplain(Explain::from(
            ExplainSubject::FlowId(list.flows[0].id),
        )))
        .await
        .unwrap()
    else {
        unreachable!()
    };
    assert_eq!(explain["inbound"], "in");
    assert_eq!(explain["trace"]["decision"]["rule"], 0);
}

async fn stats(f: &Fixture) -> rivulet_control::types::Stats {
    match f.engine.handle(Request::StatsGet(Default::default())).await {
        Ok(Reply::StatsGet(stats)) => stats,
        other => panic!("{other:?}"),
    }
}

async fn flows(f: &Fixture) -> Vec<rivulet_control::types::Flow> {
    let Reply::FlowsList(list) = f
        .engine
        .handle(Request::FlowsList(FlowPage {
            scope: Default::default(),
            offset: 0,
            limit: 100,
            filter: FlowFilter::default(),
            sort: Default::default(),
            since_ms: None,
            until_ms: None,
        }))
        .await
        .unwrap()
    else {
        panic!()
    };
    list.flows
}

async fn wait_state(f: &Fixture, state: FlowState) -> u64 {
    tokio::time::timeout(WAIT, async {
        loop {
            if let Some(flow) = flows(f).await.into_iter().find(|fl| fl.state == state) {
                return flow.id;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("no flow in the expected state")
}

#[tokio::test]
async fn drop_rule_rejects_without_an_answer_and_is_counted() {
    let f = start_listening(&config(json!([
        {"name": "silent", "domain": "dropped.test", "action": "reject", "method": "drop"},
        {"domain": "refused.test", "action": "reject"},
    ])))
    .await;
    let mut events = f.engine.events().subscribe(&[EventKind::FlowRejected]);
    assert!(matches!(
        answer(&f, domain("dropped.test", 443)).await,
        Outcome::Rejected(FlowErrorKind::Dropped)
    ));
    let Update::Event(Notice {
        event: Event::FlowRejected(r),
        ..
    }) = events.recv().await
    else {
        panic!()
    };
    assert_eq!(r.destination, "dropped.test:443");
    assert_eq!(r.cause, RejectCause::Rule);
    assert_eq!(r.reason, "rule 1 (silent)");
    assert_eq!(
        serde_json::to_value(&r).unwrap()["params"],
        json!({"rule": 0, "rule_name": "silent"})
    );
    assert_eq!(
        r.details.unwrap().code,
        rivulet_core::reason::ReasonCode::RouteRuleRejected
    );
    assert_eq!(r.method, RejectMethod::Drop);
    assert!(matches!(
        answer(&f, domain("refused.test", 443)).await,
        Outcome::Rejected(FlowErrorKind::Rejected)
    ));
    let Update::Event(Notice {
        event: Event::FlowRejected(r),
        ..
    }) = events.recv().await
    else {
        panic!()
    };
    assert_eq!(r.cause, RejectCause::Rule);
    assert_eq!(r.method, RejectMethod::Default);
    let stats = stats(&f).await;
    assert_eq!((stats.rejected_flows, stats.dropped_flows), (1, 1));
}

#[tokio::test]
async fn connecting_flows_are_listed_and_can_be_closed() {
    let f = start_listening(&config(json!([{"domain": "slow.test", "to": "slow"}]))).await;
    let (_, sink) = f.hub.sink("L1", None).await;
    let (_client, rx) = offer_stream(&f.hub, &sink, "in", domain("slow.test", 443));
    let id = wait_state(&f, FlowState::Connecting).await;
    assert_eq!(stats(&f).await.active_flows, 1);
    f.engine
        .handle(Request::FlowsClose(CloseFlows {
            selection: CloseSelection::FlowId(id),
        }))
        .await
        .unwrap();
    assert!(matches!(
        outcome(rx).await,
        Outcome::Rejected(FlowErrorKind::Cancelled)
    ));
    f.wait_flows(0).await;
}

#[tokio::test]
async fn switching_a_selector_cancels_its_connecting_flows() {
    let config = json!({

        "nodes": [{"type": "fake", "name": "slow", "label": "slow", "delay_ms": 10_000},
          {"type": "fake", "name": "a", "label": "a"}],
        "groups": [{"type": "selector", "name": "g", "members": ["slow", "a"]}],
        "final": "g",
    });
    let f = start_listening(&config.to_string()).await;
    let (_, sink) = f.hub.sink("L1", None).await;
    let (_client, rx) = offer_stream(&f.hub, &sink, "in", domain("example.com", 443));
    wait_state(&f, FlowState::Connecting).await;
    f.engine.select("g", "a").await.unwrap();
    assert!(matches!(
        outcome(rx).await,
        Outcome::Rejected(FlowErrorKind::Cancelled)
    ));
}

#[tokio::test]
async fn a_resolving_destination_does_not_hold_up_other_datagrams() {
    // A DNS server that never answers.
    let mute = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let config = json!({

        "nodes": [
            {"type": "fake", "name": "a", "label": "a"},
            {"type": "fake", "name": "b", "label": "b"},
        ],
        "rules": [
                {"ip_cidr": "10.0.0.0/8", "resolve": true, "to": "a"},
                {"port": 9, "action": "reject"},
            ],
            "final": "b",
        "dns": {
            "servers": [{"type": "udp", "name": "mute", "server": "127.0.0.1",
                         "port": mute.local_addr().unwrap().port(), "timeout": "1s"}],
            "final": "mute",
        },
    });
    let f = start_listening(&config.to_string()).await;
    let (_, sink) = f.hub.sink("L1", None).await;
    let (mut client, rx) = offer_datagrams(&f.hub, &sink, "in");
    assert!(matches!(outcome(rx).await, Outcome::Accepted(_)));
    let slow = domain("slow.test", 53);
    let fast = socket("192.0.2.53:53");
    client.send(slow.clone(), b"waits for DNS");
    client.send(fast.clone(), b"goes at once");
    assert_eq!(
        client.recv(Duration::from_millis(500)).await,
        Some((fast, b"goes at once".to_vec()))
    );
    // The queued datagram follows once its lookup fails.
    assert_eq!(
        client.recv(WAIT).await,
        Some((slow, b"waits for DNS".to_vec()))
    );
    // A rejected destination is counted and announced once per session.
    let mut events = f.engine.events().subscribe(&[EventKind::FlowRejected]);
    client.send(socket("192.0.2.9:9"), b"refused");
    client.send(socket("192.0.2.9:9"), b"refused again");
    let Update::Event(Notice {
        event: Event::FlowRejected(r),
        ..
    }) = events.recv().await
    else {
        panic!()
    };
    assert_eq!(r.network, Network::Udp);
    assert_eq!(r.destination, "192.0.2.9:9");
    assert_eq!(client.recv(Duration::from_millis(100)).await, None);
    assert_eq!(stats(&f).await.rejected_flows, 1);
}

#[tokio::test]
async fn explanations_take_network_and_inbound() {
    let f = start_listening(&config(json!([
        {"name": "udp in", "network": ["udp"], "inbound": ["in"], "to": "a"},
    ])))
    .await;
    let explain = |network, inbound: Option<&str>| {
        let request = Explain {
            subject: ExplainSubject::Destination("192.0.2.1:53".into()),
            network,
            ip_protocol: None,
            inbound: inbound.map(str::to_owned),
            resolve: false,
        };
        let engine = f.engine.clone();
        async move { engine.handle(Request::RouteExplain(request)).await }
    };
    let Ok(Reply::RouteExplain(tcp)) = explain(None, Some("in")).await else {
        panic!()
    };
    assert_eq!(tcp["network"], "tcp");
    assert_eq!(tcp["route"]["outbound"], "b");
    let Ok(Reply::RouteExplain(udp)) = explain(Some(Network::Udp), Some("in")).await else {
        panic!()
    };
    assert_eq!(udp["inbound"], "in");
    assert_eq!(udp["route"]["outbound"], "a", "{udp}");
    let Ok(Reply::RouteExplain(anonymous)) = explain(Some(Network::Udp), None).await else {
        panic!()
    };
    assert_eq!(anonymous["route"]["outbound"], "b");
    // A proxy carries neither ICMP nor other IP protocols, which match no
    // `network` condition.
    let Ok(Reply::RouteExplain(icmp)) = explain(Some(Network::Icmp), Some("in")).await else {
        panic!()
    };
    assert_eq!(
        icmp["route"]["unsupported"],
        "outbound 'b' cannot carry ICMP: the client gets ICMP unreachable"
    );
    let Ok(Reply::RouteExplain(ip)) = explain(Some(Network::Ip), Some("in")).await else {
        panic!()
    };
    assert_eq!(ip["network"], "ip");
    assert_eq!(
        ip["route"]["unsupported"],
        "outbound 'b' cannot carry other IP protocols: their packets are dropped"
    );
    assert!(udp["route"].get("unsupported").is_none());
    let Err(e) = explain(None, Some("nowhere")).await else {
        panic!()
    };
    assert_eq!(e.code, rivulet_control::ErrorCode::NotFound as i32);
    let request = Explain {
        network: Some(Network::Udp),
        ..Explain::from(ExplainSubject::FlowId(1))
    };
    let Err(e) = f.engine.handle(Request::RouteExplain(request)).await else {
        panic!()
    };
    assert_eq!(e.code, rivulet_control::ErrorCode::InvalidParams as i32);
}

/// A destination carries no payload, so rules on `protocol` cannot match it:
/// the explanation says what they do to a flow that has the protocol.
#[tokio::test]
async fn explanations_say_what_rules_on_the_protocol_change() {
    let f = start_listening(&config(json!([
        {"name": "off", "protocol": ["dns"], "action": "reject", "disabled": true},
        {"name": "mail", "domain_suffix": [".example.org"], "to": "a"},
        {"name": "no quic", "protocol": ["quic"], "action": "reject"},
        {"name": "torrents", "protocol": ["bittorrent"], "to": "a"},
    ])))
    .await;
    let explain = |target: &str, network| {
        let request = Explain {
            network,
            ..Explain::from(ExplainSubject::Destination(target.into()))
        };
        let engine = f.engine.clone();
        async move {
            let Ok(Reply::RouteExplain(v)) = engine.handle(Request::RouteExplain(request)).await
            else {
                panic!()
            };
            v
        }
    };
    let cases = |v: &serde_json::Value| -> Vec<(String, String, u64, String)> {
        let list = v["by_protocol"].as_array().unwrap();
        list.iter()
            .map(|c| {
                (
                    c["protocol"].as_str().unwrap().into(),
                    c["network"].as_str().unwrap().into(),
                    c["decision"]["rule"].as_u64().unwrap(),
                    c["route"]["outbound"].as_str().unwrap_or("reject").into(),
                )
            })
            .collect()
    };
    let case = |p: &str, n: &str, rule, to: &str| (p.into(), n.into(), rule, to.into());
    // QUIC runs over UDP, which is included unless a transport is asked for.
    let any = explain("video.example:443", None).await;
    assert_eq!(any["route"]["outbound"], "b");
    assert_eq!(
        cases(&any),
        [
            case("quic", "udp", 2, "reject"),
            case("bittorrent", "tcp", 3, "a")
        ]
    );
    let tcp = explain("video.example:443", Some(Network::Tcp)).await;
    assert_eq!(cases(&tcp), [case("bittorrent", "tcp", 3, "a")]);
    let udp = explain("video.example:443", Some(Network::Udp)).await;
    assert_eq!(
        cases(&udp),
        [
            case("quic", "udp", 2, "reject"),
            case("bittorrent", "udp", 3, "a")
        ]
    );
    // An earlier rule decides whatever the protocol is.
    assert_eq!(cases(&explain("www.example.org:443", None).await), []);
}

/// A datagram session is announced once, when its way out is known; one that
/// was only refused is told of by its refusals.
#[tokio::test]
async fn a_datagram_session_is_announced_with_its_way_out() {
    let f = start_listening(&config(json!([
        {"port": 25, "to": "block"},
        {"port": 53, "to": "a"},
    ])))
    .await;
    let mut events = f
        .engine
        .events()
        .subscribe(&[EventKind::FlowOpened, EventKind::FlowClosed]);
    let (_, sink) = f.hub.sink("L1", None).await;
    let mut told = Vec::new();
    for peers in [
        &["192.0.2.1:25"][..],
        &["192.0.2.1:25", "192.0.2.53:53", "192.0.2.54:53"],
        &[],
    ] {
        let (mut client, answer) = offer_datagrams(&f.hub, &sink, "in");
        assert!(matches!(outcome(answer).await, Outcome::Accepted(_)));
        for peer in peers {
            client.send(socket(peer), b"hello");
            client.recv(Duration::from_millis(100)).await;
        }
        drop(client);
        loop {
            let event = tokio::time::timeout(WAIT, events.recv()).await.unwrap();
            let Update::Event(notice) = event else {
                panic!("{event:?}")
            };
            match notice.event {
                Event::FlowOpened(flow) => told.push(format!("open {}", flow.route.outbound)),
                Event::FlowClosed(end) => {
                    told.push(format!("end {}", end.route.outbound));
                    break;
                }
                other => panic!("{other:?}"),
            }
        }
    }
    assert_eq!(told, ["end ", "open a", "end a", "open ", "end "]);
}

/// A node without UDP refuses a datagram as visibly as a rule does.
#[tokio::test]
async fn udp_to_a_node_without_it_is_refused() {
    let f = start_listening(
        &json!({
            "nodes": [{"type": "fake", "name": "a", "label": "a", "udp": false}],
            "final": "a",
        })
        .to_string(),
    )
    .await;
    let mut events = f.engine.events().subscribe(&[EventKind::FlowRejected]);
    let (_, sink) = f.hub.sink("L1", None).await;
    let (session, answer) = offer_datagrams(&f.hub, &sink, "in");
    assert!(matches!(outcome(answer).await, Outcome::Accepted(_)));
    session.send(socket("192.0.2.9:443"), b"datagram");
    let r = rejection(&mut events).await;
    assert_eq!(
        (r.network, r.cause),
        (Network::Udp, RejectCause::Unsupported)
    );
    assert_eq!(r.details.unwrap().code.as_str(), "route.unsupported");
    assert_eq!(f.hub.opens("a"), 0);
}

#[tokio::test]
async fn pings_go_out_directly_and_are_refused_by_proxies() {
    let f = start_listening(
        &json!({

            "nodes": [
                {"type": "fake", "name": "a", "label": "a"},
                {"type": "direct", "name": "direct"},
            ],
            "rules": [{"network": "icmp", "ip_cidr": ["127.0.0.1/32"], "to": "direct"}],
                "final": "a",
        })
        .to_string(),
    )
    .await;
    let mut events = f.engine.events().subscribe(&[EventKind::FlowRejected]);
    let (_, sink) = f.hub.sink("L1", None).await;
    // A proxy cannot carry ICMP: refused, which a TUN answers unreachable.
    let (_client, rx) = offer_echo(&f.hub, &sink, "in", "192.0.2.9");
    assert!(matches!(
        outcome(rx).await,
        Outcome::Rejected(FlowErrorKind::Unsupported)
    ));
    let r = rejection(&mut events).await;
    assert_eq!(
        (r.network, r.cause),
        (Network::Icmp, RejectCause::Unsupported)
    );
    assert_eq!(r.reason, "outbound 'a' cannot carry ICMP");
    let s = stats(&f).await;
    assert_eq!((s.unsupported_flows, s.rejected_flows), (1, 1));
    // Direct: a real ping (where this process may open an ICMP socket).
    let (mut client, rx) = offer_echo(&f.hub, &sink, "in", "127.0.0.1");
    match outcome(rx).await {
        Outcome::Accepted(_) => {
            client.send(socket("127.0.0.1:0"), b"\x00\x01hello");
            assert_eq!(
                client.recv(WAIT).await,
                Some((socket("127.0.0.1:0"), b"\x00\x01hello".to_vec()))
            );
            let listed = flows(&f).await;
            assert!(
                listed.iter().any(|fl| fl.network == Network::Icmp),
                "{listed:?}"
            );
        }
        other => {
            if cfg!(target_os = "macos") {
                panic!("macOS allows ICMP sockets: {other:?}");
            }
            eprintln!("no ICMP socket allowed here ({other:?}); the direct part skipped");
        }
    }
}

#[tokio::test]
async fn other_ip_protocols_go_out_directly_and_are_dropped_by_proxies() {
    let f = start_listening(
        &json!({

            "nodes": [
                {"type": "fake", "name": "a", "label": "a"},
                {"type": "direct", "name": "direct"},
            ],
            "rules": [
                    // No `network` condition matches other IP protocols.
                    {"network": ["tcp", "udp", "icmp"], "to": "a"},
                    {"ip_cidr": ["127.0.0.1/32"], "to": "direct"},
                ],
                "final": "a",
        })
        .to_string(),
    )
    .await;
    let mut events = f.engine.events().subscribe(&[EventKind::FlowRejected]);
    let (_, sink) = f.hub.sink("L1", None).await;
    let gre = rivulet_core::flow::Network::Ip(47);
    // A proxy cannot carry them: dropped without an answer, and counted.
    let (_client, rx) = offer_packets(&f.hub, &sink, "in", gre, "192.0.2.9");
    assert!(matches!(
        outcome(rx).await,
        Outcome::Rejected(FlowErrorKind::Dropped)
    ));
    let r = rejection(&mut events).await;
    assert_eq!(
        (r.network, r.cause),
        (Network::Ip, RejectCause::Unsupported)
    );
    assert_eq!(r.reason, "outbound 'a' cannot carry IP protocol 47");
    assert_eq!(stats(&f).await.unsupported_flows, 1);
    // Direct opens a raw socket, which needs root.
    let (_client, rx) = offer_packets(&f.hub, &sink, "in", gre, "127.0.0.1");
    match outcome(rx).await {
        Outcome::Accepted(_) => {
            let listed = flows(&f).await;
            assert!(
                listed.iter().any(|fl| fl.network == Network::Ip),
                "{listed:?}"
            );
        }
        other => eprintln!("no raw socket allowed here ({other:?}); the direct part skipped"),
    }
    assert_eq!(stats(&f).await.unsupported_flows, 1);
}

#[tokio::test]
async fn ip_protocol_conditions_see_every_flow() {
    let f = start_listening(
        &json!({

            "nodes": [
                {"type": "fake", "name": "a", "label": "a"},
                {"type": "direct", "name": "direct"},
            ],
            "rules": [
                    {"ip_protocol": ["gre", "icmp"], "to": "direct"},
                    {"ip_protocol": 17, "to": "a"},
                ],
                "final": "a",
        })
        .to_string(),
    )
    .await;
    let explain = |destination: &str, network, ip_protocol| {
        let request = Explain {
            network,
            ip_protocol,
            ..Explain::from(ExplainSubject::Destination(destination.into()))
        };
        let engine = f.engine.clone();
        async move {
            let Ok(Reply::RouteExplain(v)) = engine.handle(Request::RouteExplain(request)).await
            else {
                panic!()
            };
            (
                v["route"]["outbound"].as_str().unwrap().to_owned(),
                v["network"].clone(),
            )
        }
    };
    // By number alone the network follows: 47 is another IP protocol.
    assert_eq!(
        explain("192.0.2.9:0", None, Some(47)).await,
        ("direct".into(), json!("ip"))
    );
    assert_eq!(
        explain("192.0.2.9:0", Some(Network::Icmp), None).await.0,
        "direct"
    );
    // ICMPv6 is protocol 58, not 1.
    assert_eq!(
        explain("[2001:db8::9]:0", Some(Network::Icmp), None)
            .await
            .0,
        "a"
    );
    assert_eq!(
        explain("192.0.2.9:443", Some(Network::Udp), None).await.0,
        "a"
    );
    assert_eq!(explain("192.0.2.9:443", None, None).await.0, "a");
    // A real GRE flow takes the first rule: direct (where a raw socket
    // can be opened) rather than being dropped by the proxy.
    let (_, sink) = f.hub.sink("L1", None).await;
    let (_client, rx) = offer_packets(
        &f.hub,
        &sink,
        "in",
        rivulet_core::flow::Network::Ip(47),
        "192.0.2.9",
    );
    let outcome = outcome(rx).await;
    assert!(
        !matches!(outcome, Outcome::Rejected(FlowErrorKind::Dropped)),
        "{outcome:?}"
    );
    assert_eq!(stats(&f).await.unsupported_flows, 0);
}

/// A rule refuses a local client at once, without waiting for the lookup
/// of its process; the lookup, once done, names the process in the record.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_local_client_is_answered_before_its_process_is_found() {
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    let package: rivulet_engine::FindPackage = std::sync::Arc::new(move |_, _, _| {
        // The lookup cannot finish until the test lets it.
        held.lock().unwrap().recv().ok()?;
        Some("org.example.app".into())
    });
    let f = start_with_listener(
        &config(json!([{"domain": "refused.test", "action": "reject"}])),
        move |o| {
            o.platform = Some(
                rivulet_engine::Platform::new(
                    std::sync::Arc::new(|_| Ok(())),
                    None,
                    Default::default(),
                )
                .with_package_lookup(package),
            );
        },
    )
    .await;
    let (_, sink) = f.hub.sink("L1", None).await;
    let (_client, rx) = offer_local_stream(
        &f.hub,
        &sink,
        "in",
        domain("refused.test", 443),
        "127.0.0.1:1080".parse().unwrap(),
    );
    assert!(matches!(
        outcome(rx).await,
        Outcome::Rejected(FlowErrorKind::Rejected)
    ));
    let rejected = || async {
        let Reply::FlowsList(list) = f
            .engine
            .handle(Request::FlowsList(FlowPage {
                scope: rivulet_control::types::FlowScope::Rejected,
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
            panic!()
        };
        list.flows
    };
    // Answered and recorded while the lookup is still held.
    let before = rejected().await;
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].app, None);
    release.send(()).unwrap();
    let after = tokio::time::timeout(WAIT, async {
        loop {
            let flows = rejected().await;
            if flows[0].app.is_some() {
                break flows;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the record never named its process");
    assert_eq!(after[0].app.as_deref(), Some("org.example.app"));
    assert_eq!(after[0].process.as_deref(), Some("org.example.app"));
    let origin = after[0].origin.as_ref().unwrap();
    assert_eq!(
        (origin.kind, origin.key.as_str()),
        (
            rivulet_control::types::FlowOriginKind::App,
            "org.example.app"
        )
    );
}

/// A datagram session refused at once, as QUIC is that is to go on over
/// TCP, is over before its process is found: what is kept of its refusals
/// names it all the same, and its end says that they are all there is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_session_is_told_its_process_after_it_is_over() {
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    let package: rivulet_engine::FindPackage = std::sync::Arc::new(move |_, _, _| {
        held.lock().unwrap().recv().ok()?;
        Some("org.example.app".into())
    });
    let f = start_with_listener(
        &config(json!([{"network": "udp", "port": [443], "action": "reject"}])),
        move |o| {
            let platform = rivulet_engine::Platform::new(
                std::sync::Arc::new(|_| Ok(())),
                None,
                Default::default(),
            );
            o.platform = Some(platform.with_package_lookup(package));
        },
    )
    .await;
    let mut ends = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let mut refusals = f.engine.events().subscribe(&[EventKind::FlowRejected]);
    let (_, sink) = f.hub.sink("L1", None).await;
    let endpoint = "127.0.0.1:1080".parse().unwrap();
    let mut sessions = Vec::new();
    for peers in [&["192.0.2.1:443", "192.0.2.2:443"][..], &["192.0.2.3:53"]] {
        let (session, answer) = offer_local_datagrams(&f.hub, &sink, "in", endpoint);
        assert!(matches!(outcome(answer).await, Outcome::Accepted(_)));
        for peer in peers {
            session.send(socket(peer), b"hello");
        }
        sessions.push(session);
    }
    for _ in 0..2 {
        tokio::time::timeout(WAIT, refusals.recv()).await.unwrap();
    }
    sessions.remove(0);
    assert!(flow_end(&mut ends).await.only_refused);
    drop(sessions);
    assert!(!flow_end(&mut ends).await.only_refused);

    release.send(()).unwrap();
    release.send(()).unwrap();
    let page = FlowPage {
        scope: rivulet_control::types::FlowScope::Rejected,
        offset: 0,
        limit: 10,
        filter: FlowFilter::default(),
        sort: Default::default(),
        since_ms: None,
        until_ms: None,
    };
    let named = async {
        loop {
            let list = f.engine.handle(Request::FlowsList(page.clone())).await;
            let Ok(Reply::FlowsList(list)) = list else {
                panic!("flows.list failed")
            };
            assert_eq!(list.flows.len(), 2);
            if list
                .flows
                .iter()
                .all(|flow| flow.app.as_deref() == Some("org.example.app"))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(WAIT, named)
        .await
        .expect("the records never named their process");
}

/// One TUN tuple has only one routing decision. It can keep forwarding
/// across a reload without holding every component of the old generation.
#[cfg(unix)]
#[tokio::test]
async fn a_routed_tun_datagram_session_releases_its_snapshot() {
    use rivulet_engine::{Platform, PlatformNetwork, TunSource};
    use rivulet_netstack::wire::{ChecksumMode, IpRepr, UdpRepr};
    use std::{os::unix::net::UnixDatagram, sync::Arc};

    let (engine, client) = UnixDatagram::pair().unwrap();
    client.set_nonblocking(true).unwrap();
    let client = tokio::net::UnixDatagram::from_std(client).unwrap();
    let f = start_with(&config(json!([])), |opts| {
        write_device(
            opts,
            &json!({
                "capture": {},
                "tun":{"name":"tun-in","address":["172.19.0.1/30"],"mtu":1500,"auto_route":true}
            }),
        );
        opts.platform = Some(Platform::new(
            Arc::new(|_| Ok(())),
            Some(TunSource::Fd(engine.into())),
            PlatformNetwork::default(),
        ));
    })
    .await;
    let mut packet = f.hub.pool.allocate(64, 4, 0);
    packet.append(b"echo");
    UdpRepr {
        src_port: 40000,
        dst_port: 1234,
    }
    .emit(
        &IpRepr::new("172.19.0.1".parse().unwrap(), "192.0.2.1".parse().unwrap()),
        &mut packet,
        ChecksumMode::Compute,
    )
    .unwrap();
    let exchange = || async {
        client.send(packet.as_slice()).await.unwrap();
        let mut reply = [0; 1500];
        let n = tokio::time::timeout(WAIT, client.recv(&mut reply))
            .await
            .unwrap()
            .unwrap();
        assert!(reply[..n].ends_with(b"echo"));
    };
    let old = Arc::downgrade(&f.engine.snapshot());
    exchange().await;
    f.apply(&config(json!([{"port":1234,"action":"reject"}])), None)
        .await
        .unwrap();
    exchange().await;
    assert_eq!(f.hub.opens("b"), 1);
    assert!(old.upgrade().is_none());
    f.stop().await;
}
