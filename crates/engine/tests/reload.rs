//! Hot reload: selective rebuilds, listener handoff, finalization policies,
//! failed preparation, generation conflicts, patches and rollback.
mod support;
use rivulet_control::{EventKind, EventSource, FlowEndReason, types::ConfigInput};
use rivulet_core::component::ComponentKind::{Inbound, Outbound};
use rivulet_engine::{EngineError, FlowPolicy};
use serde_json::{Value, json};
use std::time::Duration;
use support::*;
use tokio::io::AsyncWriteExt;

fn config(a: Value) -> String {
    json!({
        "nodes": [a,
          {"type": "fake", "name": "b", "label": "b", "detour": "a"},
          {"type": "fake", "name": "c", "label": "c"}],
        "groups": [{"type": "selector", "name": "s", "members": ["a", "c"]}],
        "final": "a",
    })
    .to_string()
}
async fn change_listener(
    f: &Fixture,
    listen: &str,
    note: &str,
) -> Result<u64, rivulet_engine::EngineError> {
    f.engine
        .set_device(rivulet_control::types::DeviceUpdate {
            base_generation: f.engine.generation(),
            changes: json!({"inbounds":[{"type":"fake","name":"in","listen":listen,"note":note}]})
                .as_object()
                .unwrap()
                .clone(),
        })
        .await
}
fn a(rev: u32) -> Value {
    json!({"type": "fake", "name": "a", "label": "a", "rev": rev})
}

#[tokio::test]
async fn rebuilds_only_changed_components_and_dependents() {
    let f = start_listening(&config(a(1))).await;
    let before: Vec<u64> = ["a", "b", "c", "s"]
        .iter()
        .map(|t| f.instance(Outbound, t))
        .collect();
    let inbound = f.instance(Inbound, "in");
    assert_eq!(f.apply(&config(a(2)), None).await.unwrap(), 2);
    let after: Vec<u64> = ["a", "b", "c", "s"]
        .iter()
        .map(|t| f.instance(Outbound, t))
        .collect();
    assert_ne!(before[0], after[0], "a changed");
    assert_ne!(before[1], after[1], "b's detour changed");
    assert_eq!(before[2], after[2], "c is unrelated");
    assert_ne!(before[3], after[3], "s contains a");
    assert_eq!(inbound, f.instance(Inbound, "in"));
    assert_eq!(
        (f.hub.builds("a"), f.hub.builds("b"), f.hub.builds("c")),
        (2, 2, 1)
    );
}

#[tokio::test]
async fn replacement_inbound_inherits_the_listener() {
    let f = start_listening(&config(a(1))).await;
    let (old_run, _) = f.hub.sink("L1", None).await;
    let listener = f.hub.running("L1").unwrap();
    change_listener(&f, "L1", "y").await.unwrap();
    let (_, sink) = f.hub.sink("L1", Some(old_run)).await;
    // The old instance stopped admitting; the new one serves the same listener.
    f.hub.wait_stopped(old_run).await;
    assert_eq!(f.hub.running("L1"), Some(listener), "not a rebind");
    let builds = f.hub.inbound_builds.lock().unwrap().clone();
    assert_eq!(builds.len(), 2);
    assert!(builds[1].inherited);
    let (_client, answer) = offer_stream(&f.hub, &sink, "in", domain("example.com", 80));
    let _remote = f.hub.remote().await;
    assert!(matches!(outcome(answer).await, Outcome::Accepted(_)));
    // A different listen address gets its own listener.
    change_listener(&f, "L2", "y").await.unwrap();
    f.hub.sink("L2", None).await;
    assert!(!f.hub.inbound_builds.lock().unwrap()[2].inherited);
    assert_ne!(f.hub.running("L2"), Some(listener));
}

async fn assert_relays(client: &mut tokio::io::DuplexStream, remote: &mut Remote) {
    client.write_all(b"ping").await.unwrap();
    assert_eq!(read_exact(&mut remote.io, 4).await, b"ping");
}

#[tokio::test]
async fn keep_leaves_flows_on_replaced_components() {
    let f = start_listening(&config(a(1))).await;
    let (mut client, mut remote) = f.connect("L1", domain("example.com", 80)).await;
    f.apply(&config(a(2)), None).await.unwrap();
    assert_relays(&mut client, &mut remote).await;
    assert_eq!(f.engine.flow_count(), 1);
}

#[tokio::test]
async fn kept_streams_release_unselected_members_but_keep_their_detours() {
    let version = |rev| {
        json!({
            "nodes": [
                {"type":"fake", "name":"leaf", "label":"leaf", "detour":"hop", "rev":rev},
                {"type":"fake", "name":"hop", "label":"hop", "rev":rev},
                {"type":"fake", "name":"spare", "label":"spare", "rev":rev},
            ],
            "groups": [
                {"name":"outer", "members":["inner"]},
                {"type":"fallback", "name":"inner", "members":["leaf","spare"]},
            ],
            "final":"outer",
            "latency_test":{"url":"http://127.0.0.1/test"},
        })
        .to_string()
    };
    let f = start_listening(&version(0)).await;
    let mut streams = Vec::new();
    for rev in 1..=3 {
        let (client, remote) = f.connect("L1", domain("example.com", 443)).await;
        assert_eq!(remote.name, "leaf");
        let old = f.hub.outbounds.lock().unwrap().clone();
        streams.push((client, remote, old));
        f.apply(&version(rev), Some(FlowPolicy::Keep))
            .await
            .unwrap();
        for (client, remote, old) in &mut streams {
            // A retiring automatic group's probe task may still be exiting.
            tokio::time::timeout(WAIT, async {
                while old["spare"].upgrade().is_some() {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await
            .expect("the old group kept its unused member");
            assert!(old["leaf"].upgrade().is_some());
            assert!(old["hop"].upgrade().is_some());
            assert_relays(client, remote).await;
        }
    }
}

#[tokio::test(start_paused = true)]
async fn replacing_only_a_group_interrupts_or_drains_its_own_streams() {
    let version = |members: &[&str]| {
        json!({
            "nodes":[a(1), {"type":"fake", "name":"b", "label":"b"}],
            "groups":[{"name":"s", "members":members}],
            "final":"s",
        })
        .to_string()
    };
    let first = version(&["a", "b"]);
    let second = version(&["a"]);
    let f = start_with_listener(&first, |o| o.drain_timeout = Duration::from_secs(10)).await;
    let (mut kept, mut remote) = f.connect("L1", domain("example.com", 443)).await;
    f.apply(&second, Some(FlowPolicy::Keep)).await.unwrap();
    let (mut cancelled, _other) = f.connect("L1", domain("example.com", 443)).await;
    assert_eq!(
        f.engine
            .plan(&ConfigInput::Config(first.clone()))
            .await
            .unwrap()
            .affected_flows,
        1
    );
    f.apply(&first, Some(FlowPolicy::Interrupt)).await.unwrap();
    assert!(read_to_end(&mut cancelled).await.is_empty());
    assert_relays(&mut kept, &mut remote).await;
    let (mut draining, mut other) = f.connect("L1", domain("example.com", 443)).await;
    f.apply(&second, Some(FlowPolicy::Drain)).await.unwrap();
    assert_relays(&mut draining, &mut other).await;
    tokio::time::advance(Duration::from_secs(11)).await;
    assert!(read_to_end(&mut draining).await.is_empty());
    assert_relays(&mut kept, &mut remote).await;
    assert_eq!(f.engine.flow_count(), 1);
}

#[tokio::test]
async fn interrupt_cancels_flows_on_replaced_components() {
    let f = start_listening(&config(a(1))).await;
    let mut events = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let (mut client, mut remote) = f.connect("L1", domain("example.com", 80)).await;
    assert_relays(&mut client, &mut remote).await;
    let (_c2, _r2) = f.connect("L1", domain("example.org", 80)).await;
    // Changing only c leaves flows through a running.
    let unrelated = config(a(1)).replace(r#""name":"c""#, r#""name":"c","rev":2"#);
    f.apply(&unrelated, Some(FlowPolicy::Interrupt))
        .await
        .unwrap();
    assert_eq!(f.engine.flow_count(), 2);
    f.apply(&config(a(2)), Some(FlowPolicy::Interrupt))
        .await
        .unwrap();
    assert!(read_to_end(&mut client).await.is_empty());
    f.wait_flows(0).await;
    for _ in 0..2 {
        let end = flow_end(&mut events).await;
        assert_eq!(end.reason, FlowEndReason::Reload);
        let expected = if end.uploaded_bytes == 0 { 0 } else { 4 };
        assert_eq!((end.uploaded_bytes, end.downloaded_bytes), (expected, 0));
    }
}

#[tokio::test]
async fn drain_closes_flows_after_the_deadline() {
    let f = start_with_listener(&config(a(1)), |o| {
        o.drain_timeout = Duration::from_millis(300)
    })
    .await;
    let (mut client, mut remote) = f.connect("L1", domain("example.com", 80)).await;
    f.apply(&config(a(2)), Some(FlowPolicy::Drain))
        .await
        .unwrap();
    assert_relays(&mut client, &mut remote).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(f.engine.flow_count(), 1, "still draining");
    let mut events = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    assert!(read_to_end(&mut client).await.is_empty());
    f.wait_flows(0).await;
    let end = flow_end(&mut events).await;
    assert_eq!(end.reason, FlowEndReason::Reload);
    assert_eq!((end.uploaded_bytes, end.downloaded_bytes), (4, 0));
}

fn direct_config(strategy: Option<&str>, port: u16, dns: &DnsServer) -> String {
    let mut config = json!({

        "nodes": [{"type": "direct", "name": "direct"},
          {"type": "fake", "name": "c", "label": "c"}],
        "groups": [{"type": "selector", "name": "s", "members": ["direct"]}],
        "rules": [{"port": port, "to": "s"}], "final": "c",
    });
    config["dns"] = json!({"servers": [dns.entry("local")], "final": "local"});
    if let Some(strategy) = strategy {
        config["dns"]["strategy"] = json!(strategy);
    }
    config.to_string()
}

#[tokio::test]
async fn direct_follows_the_dns_strategy() {
    // Only an IPv4 socket listens, so `dual.test` connects only when the
    // direct outbound may use IPv4.
    let dns = DnsServer::start().await;
    dns.set("dual.test", &["127.0.0.1", "::1"]);
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = server.local_addr().unwrap().port();
    let f = start_listening(&direct_config(Some("ipv6_only"), port, &dns)).await;
    let (_, sink) = f.hub.sink("L1", None).await;
    let (_client, answer) = offer_stream(&f.hub, &sink, "in", domain("dual.test", port));
    assert!(matches!(outcome(answer).await, Outcome::Rejected(_)));

    let (direct, selector, other, inbound) = (
        f.instance(Outbound, "direct"),
        f.instance(Outbound, "s"),
        f.instance(Outbound, "c"),
        f.instance(Inbound, "in"),
    );
    // The preview lists what the engine rebuilds beyond the diff.
    let preview = f
        .engine
        .plan(&ConfigInput::Config(direct_config(
            Some("ipv4_only"),
            port,
            &dns,
        )))
        .await
        .unwrap();
    let rebuilt: Vec<(&str, &str)> = preview
        .rebuilt
        .iter()
        .map(|r| (r.tag.as_str(), r.reason.as_str()))
        .collect();
    assert_eq!(
        rebuilt,
        [
            ("c", "dns.strategy changed"),
            ("direct", "dns.strategy changed"),
            ("s", "built on rebuilt Outbound 'direct'"),
            ("local", "built on rebuilt Outbound 'direct'"),
        ]
    );
    let mut events = f.engine.events().subscribe(&[EventKind::ComponentRebuilt]);
    f.apply(&direct_config(Some("ipv4_only"), port, &dns), None)
        .await
        .unwrap();
    // Each rebuild is announced with the reason the preview gave.
    let mut announced = Vec::new();
    for _ in 0..rebuilt.len() {
        match tokio::time::timeout(WAIT, events.recv()).await.unwrap() {
            rivulet_control::Update::Event(rivulet_control::Notice {
                event: rivulet_control::Event::ComponentRebuilt(r),
                ..
            }) => announced.push((r.kind, r.tag, r.reason)),
            other => panic!("{other:?}"),
        }
    }
    let expected: Vec<_> = preview
        .rebuilt
        .iter()
        .map(|r| (r.kind.clone(), r.tag.clone(), r.reason.clone()))
        .collect();
    assert_eq!(announced, expected);
    assert_ne!(direct, f.instance(Outbound, "direct"), "strategy changed");
    assert_ne!(selector, f.instance(Outbound, "s"), "s is built on direct");
    // Protocol outbounds get the strategy in their build context (and
    // without a detour dial through the base dialer, which follows it too);
    // inbounds do not dial.
    assert_ne!(other, f.instance(Outbound, "c"));
    assert_eq!(inbound, f.instance(Inbound, "in"));
    let (_client, answer) = offer_stream(&f.hub, &sink, "in", domain("dual.test", port));
    let (accepted, _) = tokio::time::timeout(WAIT, server.accept())
        .await
        .unwrap()
        .unwrap();
    match outcome(answer).await {
        Outcome::Accepted(reply) => {
            let peer = accepted.peer_addr().unwrap();
            assert!(peer.is_ipv4());
            assert_eq!(reply.bound, Some(peer), "bound is the outbound's address");
        }
        other => panic!("{other:?}"),
    }

    // Unchanged strategy: nothing is rebuilt.
    let direct = f.instance(Outbound, "direct");
    let mut unrelated: Value =
        serde_json::from_str(&direct_config(Some("ipv4_only"), port, &dns)).unwrap();
    unrelated["nodes"][1]["rev"] = json!(2);
    f.apply(&unrelated.to_string(), None).await.unwrap();
    assert_eq!(direct, f.instance(Outbound, "direct"));
}

#[tokio::test]
async fn unset_strategy_means_prefer_ipv4_everywhere() {
    let dns = DnsServer::start().await;
    dns.set("dual.test", &["127.0.0.1", "::1"]);
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = server.local_addr().unwrap().port();
    let f = start_listening(&direct_config(None, port, &dns)).await;
    assert_eq!(
        f.engine.snapshot().strategy(),
        rivulet_core::component::ResolveStrategy::PreferIpv4
    );
    // Writing the default explicitly changes nothing that dials.
    let direct = f.instance(Outbound, "direct");
    let preview = f
        .engine
        .plan(&ConfigInput::Config(direct_config(
            Some("prefer_ipv4"),
            port,
            &dns,
        )))
        .await
        .unwrap();
    assert!(preview.rebuilt.is_empty(), "{:?}", preview.rebuilt);
    f.apply(&direct_config(Some("prefer_ipv4"), port, &dns), None)
        .await
        .unwrap();
    assert_eq!(direct, f.instance(Outbound, "direct"));
    // IPv4 is tried first, so the IPv4-only listener gets the connection.
    let (_, sink) = f.hub.sink("L1", None).await;
    let (_client, answer) = offer_stream(&f.hub, &sink, "in", domain("dual.test", port));
    let (accepted, _) = tokio::time::timeout(WAIT, server.accept())
        .await
        .unwrap()
        .unwrap();
    assert!(accepted.peer_addr().unwrap().is_ipv4());
    assert!(matches!(outcome(answer).await, Outcome::Accepted(_)));
    assert_eq!(
        rivulet_transport::DialOptions::default().strategy,
        rivulet_core::component::ResolveStrategy::PreferIpv4
    );
}

#[tokio::test]
async fn failed_preparation_changes_nothing() {
    let f = start_listening(&config(a(1))).await;
    let (mut client, mut remote) = f.connect("L1", domain("example.com", 80)).await;
    let ids: Vec<u64> = ["a", "b", "c", "s"]
        .iter()
        .map(|t| f.instance(Outbound, t))
        .collect();
    let inbound = f.instance(Inbound, "in");
    let broken = json!({"type": "fake", "name": "a", "label": "a", "mode": "fail_build"});
    let err = f.apply(&config(broken), Some(FlowPolicy::Interrupt)).await;
    assert!(matches!(err, Err(EngineError::Prepare { .. })), "{err:?}");
    assert_eq!(f.engine.generation(), 1);
    assert_eq!(f.engine.revisions().await.len(), 1);
    let now: Vec<u64> = ["a", "b", "c", "s"]
        .iter()
        .map(|t| f.instance(Outbound, t))
        .collect();
    assert_eq!(ids, now);
    // The discarded inbound replacement never ran; the original still does.
    let (_, sink) = f.hub.sink("L1", None).await;
    assert_eq!(f.instance(Inbound, "in"), inbound);
    assert_relays(&mut client, &mut remote).await;
    let (_c, answer) = offer_stream(&f.hub, &sink, "in", domain("example.net", 80));
    let _r = f.hub.remote().await;
    assert!(matches!(outcome(answer).await, Outcome::Accepted(_)));
}

#[tokio::test]
async fn invalid_configuration_is_reported_with_diagnostics() {
    let f = start_listening(&config(a(1))).await;
    let err = f
        .apply(r#"{"nodes": [{"type": "nope", "name": "x"}]}"#, None)
        .await;
    match err {
        Err(EngineError::Invalid(d)) => assert!(!d.is_empty()),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn stale_base_generation_is_rejected() {
    let f = start_listening(&config(a(1))).await;
    f.apply(&config(a(2)), None).await.unwrap();
    let err = f
        .engine
        .apply(1, &ConfigInput::Config(config(a(3))), None, None)
        .await;
    assert!(
        matches!(err, Err(EngineError::Conflict { current: 2 })),
        "{err:?}"
    );
    assert_eq!(f.engine.generation(), 2);
}

#[tokio::test]
async fn patches_take_the_same_path() {
    let f = start_listening(&config(a(1))).await;
    let c = f.instance(Outbound, "c");
    let patch =
        json!([{"op": "upsert", "section": "nodes", "name": "a", "value": a(5)}]).to_string();
    let preview = f
        .engine
        .plan(&ConfigInput::Patch(patch.clone()))
        .await
        .unwrap();
    assert_eq!(preview.base_generation, 1);
    assert!(
        preview
            .diff
            .affected
            .iter()
            .any(|i| i.id.tag.as_str() == "a")
    );
    f.engine
        .apply(1, &ConfigInput::Patch(patch), None, None)
        .await
        .unwrap();
    assert_eq!(f.engine.snapshot().config().value()["nodes"][0]["rev"], 5);
    assert_eq!(c, f.instance(Outbound, "c"));
}

#[tokio::test]
async fn rollback_reapplies_a_retained_generation() {
    let f = start_listening(&config(a(1))).await;
    let original = f.engine.snapshot().config().value().clone();
    f.apply(&config(a(2)), None).await.unwrap();
    assert_eq!(f.engine.rollback(1, None, None).await.unwrap(), 3);
    assert_eq!(f.engine.snapshot().config().value(), &original);
    let history = f.engine.revisions().await;
    let generations: Vec<u64> = history.iter().map(|h| h.snapshot.generation).collect();
    assert_eq!(generations, [1, 2, 3]);
    assert_eq!(history[2].actor.as_deref(), Some("rollback to 1"));
    assert!(matches!(
        f.engine.rollback(9, None, None).await,
        Err(EngineError::NotFound(_))
    ));
}

#[tokio::test]
async fn history_survives_restarts_and_generations_continue() {
    let f = start_listening(&config(a(1))).await;
    f.apply(&config(a(2)), None).await.unwrap();
    // The same configuration continues its generation.
    let f = f.restart(&config(a(2))).await;
    assert_eq!(f.engine.generation(), 2);
    assert_eq!(f.engine.revisions().await.len(), 2);
    // Another one is a new generation after the retained ones.
    let f = f.restart(&config(a(3))).await;
    assert_eq!(f.engine.generation(), 3);
    let history = f.engine.revisions().await;
    assert_eq!(history.len(), 3);
    assert_eq!(history[2].actor.as_deref(), Some("startup"));
    f.engine.rollback(1, None, None).await.unwrap();
    assert_eq!(f.engine.snapshot().config().value()["nodes"][0]["rev"], 1);
}

#[tokio::test]
async fn rollback_applies_the_requested_connection_policy() {
    let f = start_listening(&config(a(1))).await;
    f.apply(&config(a(2)), None).await.unwrap();
    let mut events = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let (mut client, mut remote) = f.connect("L1", domain("example.com", 80)).await;
    // The default keeps the flow on the replaced instance.
    f.engine.rollback(2, None, None).await.unwrap();
    assert_relays(&mut client, &mut remote).await;
    // Restoring generation 1 replaces `a` again; disconnect ends the flow.
    use rivulet_control::{
        Handler,
        methods::Request,
        types::{ConnectionPolicy, Rollback},
    };
    f.engine
        .handle(Request::ConfigRollback(Rollback {
            profile: None,
            account: None,
            generation: 1,
            base_generation: None,
            connection_policy: Some(ConnectionPolicy::Disconnect),
            actor: None,
        }))
        .await
        .unwrap();
    assert!(read_to_end(&mut client).await.is_empty());
    assert_eq!(flow_end(&mut events).await.reason, FlowEndReason::Reload);
}

#[tokio::test]
async fn stopped_admission_stays_stopped_across_reloads() {
    let f = start_listening(&config(a(1))).await;
    let (run, _) = f.hub.sink("L1", None).await;
    let (mut client, mut remote) = f.connect("L1", domain("example.com", 80)).await;
    f.engine.stop_accepting();
    f.hub.wait_stopped(run).await;
    // A reload that replaces the inbound does not start the new one.
    change_listener(&f, "L2", "y").await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(f.hub.running("L2"), None);
    assert_relays(&mut client, &mut remote).await;
}

#[tokio::test]
async fn moved_or_removed_inbounds_stop_listening() {
    let f = start_listening(&config(a(1))).await;
    f.hub.sink("L1", None).await;
    let first = f.hub.running("L1").unwrap();
    // Same address: the replacement takes the listener over and it stays open.
    change_listener(&f, "L1", "y").await.unwrap();
    assert!(f.hub.stopped_listening.lock().unwrap().is_empty());
    // Another address: the old instance stops listening at the switch.
    change_listener(&f, "L2", "y").await.unwrap();
    f.hub.sink("L2", None).await;
    let second = f.hub.running("L2").unwrap();
    assert_ne!(first, second);
    assert_eq!(*f.hub.stopped_listening.lock().unwrap(), [first]);
    // Removed: it stops listening as well.
    f.engine
        .set_device(rivulet_control::types::DeviceUpdate {
            base_generation: f.engine.generation(),
            changes: json!({"inbounds":[]}).as_object().unwrap().clone(),
        })
        .await
        .unwrap();
    assert_eq!(*f.hub.stopped_listening.lock().unwrap(), [first, second]);
    // A failed preparation stops nothing.
    let mut failing: Value = serde_json::from_str(&config(a(1))).unwrap();
    failing["nodes"][2]["mode"] = json!("fail_build");
    assert!(f.apply(&failing.to_string(), None).await.is_err());
    assert_eq!(f.hub.stopped_listening.lock().unwrap().len(), 2);
}

/// Outbound `n` (no detour) and `d` (detour through `blk`, which nothing rebuilds).
fn strategy_config(strategy: &str) -> String {
    json!({

        "nodes": [
            {"type": "fake", "name": "n", "label": "n"},
            {"type": "fake", "name": "d", "label": "d", "detour": "n"},
            {"type": "block", "name": "blk"},
        ],
        "final": "n",
        "dns": {"strategy": strategy},
    })
    .to_string()
}

#[tokio::test]
async fn protocol_outbounds_are_built_with_the_strategy_and_base_dir() {
    use rivulet_core::component::ResolveStrategy;
    let f = start_listening(&strategy_config("ipv6_only")).await;
    let base = Some(f.dir.path().to_path_buf());
    for name in ["n", "d"] {
        assert_eq!(
            f.hub.outbound_context(name),
            (ResolveStrategy::Ipv6Only, base.clone())
        );
    }
    let (n, d, blk) = (
        f.instance(Outbound, "n"),
        f.instance(Outbound, "d"),
        f.instance(Outbound, "blk"),
    );
    // A changed strategy rebuilds every protocol outbound, with or without
    // a detour, and the preview says so.
    let preview = f
        .engine
        .plan(&ConfigInput::Config(strategy_config("prefer_ipv6")))
        .await
        .unwrap();
    let rebuilt: Vec<(&str, &str)> = preview
        .rebuilt
        .iter()
        .map(|r| (r.tag.as_str(), r.reason.as_str()))
        .collect();
    assert_eq!(
        rebuilt,
        [
            ("n", "dns.strategy changed"),
            ("d", "dns.strategy changed"),
            ("direct", "dns.strategy changed")
        ]
    );
    f.apply(&strategy_config("prefer_ipv6"), None)
        .await
        .unwrap();
    assert_ne!(n, f.instance(Outbound, "n"));
    assert_ne!(d, f.instance(Outbound, "d"));
    assert_eq!(blk, f.instance(Outbound, "blk"));
    for name in ["n", "d"] {
        assert_eq!(f.hub.outbound_context(name).0, ResolveStrategy::PreferIpv6);
    }
    // A full configuration applied from another directory builds with it.
    let elsewhere = tempfile::tempdir().unwrap();
    let mut changed: Value = serde_json::from_str(&strategy_config("prefer_ipv6")).unwrap();
    changed["nodes"][0]["rev"] = json!(2);
    f.engine
        .apply_from(
            f.engine.generation(),
            &ConfigInput::Config(changed.to_string()),
            Some(elsewhere.path()),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        f.hub.outbound_context("n").1.as_deref(),
        Some(elsewhere.path())
    );
}
