//! A captive portal the platform reports: connections to its login page
//! go direct while the rules send everything through a node, the bypass
//! sends everything direct, and both end with the portal. Detection from
//! redirects, failing nodes and the network's DNS is covered by the unit
//! tests of `adaptation::captive`; plain HTTP on port 80 and a network that
//! hijacks DNS by `e2e/tests/platform/captive.rs`.
mod support;
use rivulet_control::{
    Handler,
    methods::{Reply, Request},
    types::{Empty, FlowFilter, FlowPage, PathFact, PathObservation},
};
use rivulet_engine::{Platform, PlatformNetwork};
use serde_json::json;
use std::{sync::Arc, time::Duration};
use support::*;
use tokio::io::AsyncWriteExt;

async fn observations(f: &Fixture) -> Vec<PathObservation> {
    let Ok(Reply::ObservationsList(list)) =
        f.engine.handle(Request::ObservationsList(Empty {})).await
    else {
        panic!("observations.list failed")
    };
    list
}

fn platform() -> Platform {
    let protect: Arc<
        dyn Fn(rivulet_core::fd::BorrowedFd<'_>) -> std::io::Result<()> + Send + Sync,
    > = Arc::new(|_| Ok(()));
    Platform::new(protect, None, PlatformNetwork::default())
}

fn captive(captive: bool, portal: Option<String>) -> PlatformNetwork {
    PlatformNetwork {
        captive_portal: Some(captive),
        portal_url: portal,
        ..PlatformNetwork::default()
    }
}

#[tokio::test]
async fn a_portal_goes_direct_and_its_bypass_ends_with_it() {
    let portal = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = portal.local_addr().unwrap().port();
    let f = start_with_listener(
        &json!({
            "nodes": [{"type": "fake", "name": "node", "label": "node"}],
            "final": "node",
        })
        .to_string(),
        |opts| opts.platform = Some(platform()),
    )
    .await;
    assert!(f.engine.captive_bypass().await.is_err(), "no portal yet");

    let url = format!("http://127.0.0.1:{port}/login?mac=1");
    f.engine
        .platform_network_changed(captive(true, Some(url.clone())));
    let portal_observation = async || {
        let list = observations(&f).await;
        let [observation] = list.as_slice() else {
            panic!("{list:?}")
        };
        assert_eq!(
            observation.fact,
            PathFact::CaptivePortal {
                portal: Some(url.clone())
            }
        );
        observation.id
    };
    portal_observation().await;

    // The login page goes direct, with the observation's reason.
    let (_, sink) = f.hub.sink("L1", None).await;
    let target = socket(&format!("127.0.0.1:{port}"));
    let (mut client, answer) = offer_stream(&f.hub, &sink, "in", target);
    let (mut server, _) = tokio::time::timeout(WAIT, portal.accept())
        .await
        .expect("connected direct")
        .unwrap();
    assert!(matches!(outcome(answer).await, Outcome::Accepted(_)));
    server.write_all(b"login").await.unwrap();
    assert_eq!(read_exact(&mut client, 5).await, b"login");
    let Ok(Reply::FlowsList(flows)) = f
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
    else {
        panic!("flows.list failed")
    };
    // A platform's report starts a new direct path, where the platform's
    // word holds again: the observation the flow saw is the current one.
    let observation = portal_observation().await;
    let route = &flows.flows[0].route;
    assert_eq!(route.outbound, "direct");
    let reason = &route.adaptations[0];
    assert_eq!(reason.code.as_str(), "route.captive_portal");
    assert_eq!(reason.params["observation"], json!(observation));
    assert_eq!(reason.params["host"], json!("127.0.0.1"));
    // Everything else still goes through the node.
    let other = tokio::net::TcpListener::bind("[::1]:0").await.unwrap();
    let other_target = socket(&other.local_addr().unwrap().to_string());
    let (_client, remote) = f.connect("L1", other_target.clone()).await;
    assert_eq!(remote.name, "node");

    // The bypass is one temporary modification, however often asked for.
    let bypass = f.engine.captive_bypass().await.unwrap();
    assert!(bypass.expires_at_ms.is_some());
    assert_eq!(f.engine.captive_bypass().await.unwrap().id, bypass.id);
    let overlays = f.engine.overlays();
    assert_eq!(overlays.len(), 1);
    assert_eq!(overlays[0].actor.as_deref(), Some("captive portal"));
    let (_client, answer) = offer_stream(&f.hub, &sink, "in", other_target);
    tokio::time::timeout(WAIT, other.accept())
        .await
        .expect("everything direct")
        .unwrap();
    assert!(matches!(outcome(answer).await, Outcome::Accepted(_)));

    // Logged in: the portal ends, and the bypass with it.
    f.engine.platform_network_changed(captive(false, None));
    assert!(observations(&f).await.is_empty());
    tokio::time::timeout(WAIT, async {
        while !f.engine.overlays().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the bypass removed");
    assert!(f.engine.captive_bypass().await.is_err());
}

/// Only flows the rules send through a node go direct to the portal: a
/// rule rejecting it still rejects, a rule sending it direct gives no
/// portal reason.
#[tokio::test]
async fn rejecting_and_direct_rules_stay_for_the_portal() {
    let portal = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = portal.local_addr().unwrap().port();
    let refused = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let refused_port = refused.local_addr().unwrap().port();
    let f = start_with_listener(
        &json!({
            "nodes": [{"type": "fake", "name": "node", "label": "node"}],
            "rules": [
                {"port": [refused_port], "action": "reject"},
                {"port": [port], "to": "direct"},
            ],
            "final": "node",
        })
        .to_string(),
        |opts| opts.platform = Some(platform()),
    )
    .await;
    f.engine
        .platform_network_changed(captive(true, Some("http://127.0.0.1/".into())));
    let (_, sink) = f.hub.sink("L1", None).await;
    let (_client, answer) = offer_stream(
        &f.hub,
        &sink,
        "in",
        socket(&format!("127.0.0.1:{refused_port}")),
    );
    assert!(matches!(outcome(answer).await, Outcome::Rejected(_)));
    assert!(
        tokio::time::timeout(Duration::from_millis(100), refused.accept())
            .await
            .is_err(),
        "the rejecting rule holds"
    );
    let (_client, answer) = offer_stream(&f.hub, &sink, "in", socket(&format!("127.0.0.1:{port}")));
    tokio::time::timeout(WAIT, portal.accept())
        .await
        .expect("connected direct")
        .unwrap();
    assert!(matches!(outcome(answer).await, Outcome::Accepted(_)));
    let Ok(Reply::FlowsList(flows)) = f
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
    else {
        panic!("flows.list failed")
    };
    let route = &flows.flows[0].route;
    assert_eq!(route.outbound, "direct");
    assert!(route.adaptations.is_empty(), "{:?}", route.adaptations);
}

/// Behind a portal every node fails alike: an automatic group keeps its
/// member instead of testing for another, and does again once the portal
/// is gone.
#[tokio::test(start_paused = true)]
async fn node_failures_do_not_move_automatic_groups_behind_a_portal() {
    let f = start_with_listener(
        &json!({
            "nodes": [{"type": "fake", "name": "a", "label": "a", "mode": "group_flaky"},
              {"type": "fake", "name": "b", "label": "b"}],
            "groups": [{"type": "fallback", "name": "auto", "members": ["a", "b"], "interval": "30s", "idle_timeout": "70s"}],
            "final": "auto",
            "latency_test": {"url": "http://127.0.0.1/test", "timeout": "2s"},
        })
        .to_string(),
        |opts| opts.platform = Some(platform()),
    )
    .await;
    let probes = || f.hub.probes.lock().unwrap().len();
    let settle = || async {
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
    };
    let _ = f.connect("L1", domain("example.com", 443)).await;
    settle().await;
    assert_eq!(probes(), 2, "the activation");
    f.engine.platform_network_changed(captive(true, None));
    tokio::time::advance(Duration::from_secs(1)).await;
    // The first attempt on port 8443 fails.
    let _ = f.connect("L1", domain("example.com", 8443)).await;
    settle().await;
    assert_eq!(probes(), 2, "no round for a failure behind a portal");
    f.engine.platform_network_changed(captive(false, None));
    tokio::time::advance(Duration::from_secs(10)).await;
    let _ = f.connect("L1", domain("example.com", 8443)).await;
    settle().await;
    assert_eq!(probes(), 4, "a failure counts again");
}
