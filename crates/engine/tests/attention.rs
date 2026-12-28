//! The table of problems worth the user's attention, through the engine:
//! fake nodes that fail on demand, real flows through them, and the
//! engine's clock held still and moved by the test. Each threshold of a
//! node that is down has a pair of scenarios that just hold and just miss.
mod support;
use rivulet_control::{
    Event, EventKind, EventSource, EventSubscription, Handler, Update,
    methods::{Reply, Request},
    types::{Empty, Selection},
};
use rivulet_core::error::FlowErrorKind;
use rivulet_engine::{Clock, Platform, PlatformNetwork};
use rivulet_tun::{DefaultInterface, DefaultRoutes};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use support::*;

const S: u64 = 1_000;
const MINUTE: u64 = 60 * S;

fn config() -> Value {
    json!({
        "dns": {"hosts": {"direct.test": ["127.0.0.1"]}},
        "nodes": [
            {"type": "fake", "name": "a", "label": "a"},
            {"type": "fake", "name": "b", "label": "b"},
            {"type": "fake", "name": "c", "label": "c"},
            {"type": "fake", "name": "d", "label": "d"},
        ],
        "groups": [
            {"type": "selector", "name": "proxy", "members": ["a", "b"]},
            {"type": "fallback", "name": "auto", "members": ["c", "d"],
             "interval": "10m", "idle_timeout": "1h"},
        ],
        "rules": [
            {"domain_suffix": "b.test", "to": "b"},
            {"domain_suffix": "auto.test", "to": "auto"},
            {"domain_suffix": "direct.test", "to": "direct"},
        ],
        "final": "proxy",
        "latency_test": {"url": "http://127.0.0.1/test", "timeout": "2s"},
    })
}

fn wifi() -> PlatformNetwork {
    let mut routes = DefaultRoutes {
        ipv4: Some(DefaultInterface {
            index: 0,
            name: "en0".into(),
            gateway: Some("192.168.1.1".parse().unwrap()),
        }),
        ..DefaultRoutes::default()
    };
    routes.set_addresses(&["192.168.1.20".parse().unwrap()]);
    PlatformNetwork {
        routes,
        kind: Some(rivulet_control::types::NetworkKind::Wifi),
        wifi_name: Some("Home".into()),
        subnets: vec!["192.168.1.0/24".parse().unwrap()],
        ..PlatformNetwork::default()
    }
}

fn cellular() -> PlatformNetwork {
    let mut routes = DefaultRoutes {
        ipv4: Some(DefaultInterface {
            index: 1,
            name: "pdp_ip0".into(),
            gateway: None,
        }),
        ..DefaultRoutes::default()
    };
    routes.set_addresses(&["10.64.0.2".parse().unwrap()]);
    PlatformNetwork {
        routes,
        kind: Some(rivulet_control::types::NetworkKind::Cellular),
        ..PlatformNetwork::default()
    }
}

/// `attention.list` of `f`'s engine, as JSON.
async fn list(f: &Fixture) -> Vec<Value> {
    let Ok(Reply::AttentionList(items)) = f.engine.handle(Request::AttentionList(Empty {})).await
    else {
        panic!("attention.list failed")
    };
    serde_json::to_value(items)
        .unwrap()
        .as_array()
        .unwrap()
        .clone()
}

/// An engine whose clock stands still until moved, a minute after the
/// start so the start is long past.
struct Scenario {
    f: Fixture,
    now: Arc<AtomicU64>,
    base: u64,
    /// The `attention_*` events since the start.
    events: tokio::sync::Mutex<EventSubscription>,
}

const ATTENTION: [EventKind; 3] = [
    EventKind::AttentionRaised,
    EventKind::AttentionUpdated,
    EventKind::AttentionResolved,
];

/// The `attention_*` events `events` has received, as `raised node_down:a`
/// and `resolved node_down:a recovered`.
async fn announced(events: &mut EventSubscription) -> Vec<String> {
    let mut out = Vec::new();
    while let Ok(update) = tokio::time::timeout(Duration::from_millis(50), events.recv()).await {
        let Update::Event(notice) = update else {
            panic!("events lost");
        };
        out.push(match notice.event {
            Event::AttentionRaised(item) => format!("raised {}", item.key),
            Event::AttentionUpdated(item) => format!("updated {}", item.key),
            Event::AttentionResolved(r) => format!(
                "resolved {} {}",
                r.key,
                serde_json::to_value(r.ended).unwrap().as_str().unwrap()
            ),
            other => panic!("{other:?}"),
        });
    }
    out
}

impl Scenario {
    async fn start() -> Self {
        Self::with(config()).await
    }

    async fn with(config: Value) -> Self {
        let wall = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let base = wall - wall % S + MINUTE;
        let now = Arc::new(AtomicU64::new(wall));
        let clock = now.clone();
        let f = start_with_listener(&config.to_string(), |o| {
            o.platform = Some(Platform::new(Arc::new(|_| Ok(())), None, wifi()));
            o.clock = Some(Clock(Arc::new(move || clock.load(Ordering::SeqCst))));
        })
        .await;
        let events = tokio::sync::Mutex::new(f.engine.events().subscribe(&ATTENTION));
        let s = Scenario {
            f,
            now,
            base,
            events,
        };
        s.network().await;
        s.at(0);
        s
    }

    async fn network(&self) {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let Ok(Reply::DaemonInfoMethod(info)) = self
                .f
                .engine
                .handle(Request::DaemonInfoMethod(Empty {}))
                .await
            else {
                panic!("daemon.info failed")
            };
            if info.network.is_some() && !info.network_resolving {
                return;
            }
            assert!(std::time::Instant::now() < deadline, "no network");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Moves the clock to `ms` after the base.
    fn at(&self, ms: u64) {
        self.now.store(self.base + ms, Ordering::SeqCst);
    }

    /// Fails connects through `node` with `kind`.
    fn fail_with(&self, node: &str, kind: FlowErrorKind) {
        self.f
            .hub
            .failing
            .lock()
            .unwrap()
            .insert(node.into(), (kind, false));
    }

    /// `node` works again.
    fn heal(&self, node: &str) {
        self.f.hub.failing.lock().unwrap().remove(node);
    }

    /// A flow to `host` that fails to connect.
    async fn fails(&self, host: &str) {
        let (_, sink) = self.f.hub.sink("L1", None).await;
        let (_client, answer) = offer_stream(&self.f.hub, &sink, "in", domain(host, 443));
        let outcome = outcome(answer).await;
        assert!(
            matches!(outcome, Outcome::Rejected(_)),
            "{host}: {outcome:?}"
        );
    }

    /// Flows to `host` at each of `at` (milliseconds after the base) that
    /// fail to connect.
    async fn fails_at(&self, host: &str, at: &[u64]) {
        for &ms in at {
            self.at(ms);
            self.fails(host).await;
        }
    }

    /// A flow through a fake node that connects.
    async fn connects(&self, host: &str) {
        let (_client, _remote) = self.f.connect("L1", domain(host, 443)).await;
    }

    /// A direct flow to a server on this device that connects.
    async fn direct(&self) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (_, sink) = self.f.hub.sink("L1", None).await;
        let (_client, answer) = offer_stream(&self.f.hub, &sink, "in", domain("direct.test", port));
        assert!(matches!(outcome(answer).await, Outcome::Accepted(_)));
    }

    /// `attention.list`, as JSON.
    async fn items(&self) -> Vec<Value> {
        list(&self.f).await
    }

    async fn keys(&self) -> Vec<String> {
        self.items()
            .await
            .iter()
            .map(|i| i["key"].as_str().unwrap().to_owned())
            .collect()
    }

    /// The `attention_*` events since the last call.
    async fn announced(&self) -> Vec<String> {
        announced(&mut *self.events.lock().await).await
    }

    /// Waits for the items to have exactly `keys`.
    async fn until(&self, keys: &[&str]) {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            if self.keys().await == keys {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "items {:?}, expected {keys:?}",
                self.items().await
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

#[tokio::test]
async fn a_node_that_stops_working_is_reported_and_ends_when_it_works() {
    let s = Scenario::start().await;
    s.connects("x.b.test").await;
    s.fail_with("a", FlowErrorKind::Io);
    // Each flow tries twice.
    s.fails_at("one.test", &[0]).await;
    s.fails_at("two.test", &[9_999]).await;
    assert!(s.items().await.is_empty());
    s.fails_at("three.test", &[10 * S]).await;
    let items = s.items().await;
    assert_eq!(items.len(), 1, "{items:?}");
    let item = &items[0];
    assert_eq!(item["key"], "node_down:a");
    assert_eq!(item["kind"], "node_down");
    assert_eq!(item["level"], "connectivity");
    assert_eq!(item["data"]["outbound"], "a");
    assert_eq!(item["data"]["group"], "proxy");
    assert_eq!(item["data"]["stage"], "connect");
    assert_eq!(item["data"]["failures"], 6);
    assert_eq!(item["data"]["window_ms"], 10 * S);
    assert_eq!(item["since_ms"], s.base + 10 * S);
    assert!(item.get("quiet").is_none());
    assert_eq!(s.announced().await, ["raised node_down:a"]);
    // More failures update it in place; new counts are announced once a
    // minute.
    s.fails_at("four.test", &[20 * S]).await;
    let items = s.items().await;
    assert_eq!(items[0]["data"]["failures"], 8);
    assert_eq!(items[0]["since_ms"], s.base + 10 * S);
    assert_eq!(items[0]["updated_ms"], s.base + 10 * S);
    assert!(s.announced().await.is_empty());
    s.at(65 * S);
    s.connects("x.b.test").await;
    s.fails_at("five.test", &[70 * S]).await;
    let items = s.items().await;
    assert_eq!(items[0]["updated_ms"], s.base + 70 * S);
    assert_eq!(s.announced().await, ["updated node_down:a"]);

    s.heal("a");
    s.at(80 * S);
    s.connects("six.test").await;
    assert!(s.items().await.is_empty());
    assert_eq!(s.announced().await, ["resolved node_down:a recovered"]);

    // Holding again within ten minutes of ending is quiet.
    s.fail_with("a", FlowErrorKind::Io);
    s.connects("x.b.test").await;
    s.fails_at("seven.test", &[90 * S, 100 * S]).await;
    let items = s.items().await;
    assert_eq!(items[0]["key"], "node_down:a");
    assert_eq!(items[0]["quiet"], true);
}

#[tokio::test]
async fn holding_again_after_the_cooldown_is_announced() {
    let s = Scenario::start().await;
    s.connects("x.b.test").await;
    s.fail_with("a", FlowErrorKind::Refused);
    s.fails_at("x.test", &[0, 5 * S, 10 * S]).await;
    s.until(&["node_down:a"]).await;
    s.heal("a");
    s.connects("x.test").await;
    assert!(s.items().await.is_empty());
    let back = 10 * S + 10 * MINUTE;
    s.at(back);
    s.connects("x.b.test").await;
    s.fail_with("a", FlowErrorKind::Refused);
    s.fails_at("x.test", &[back, back + 5 * S, back + 10 * S])
        .await;
    let items = s.items().await;
    assert_eq!(items[0]["key"], "node_down:a");
    assert!(items[0].get("quiet").is_none(), "{items:?}");
}

/// One attempt per flow: a refusal is not retried.
async fn refused(s: &Scenario, at: &[u64]) {
    s.connects("x.b.test").await;
    s.fail_with("a", FlowErrorKind::Refused);
    s.fails_at("x.test", at).await;
}

#[tokio::test]
async fn three_failures_hold_and_two_do_not() {
    let s = Scenario::start().await;
    refused(&s, &[0, 10 * S]).await;
    assert!(s.items().await.is_empty());
    s.fails_at("x.test", &[10 * S]).await;
    assert_eq!(s.keys().await, ["node_down:a"]);
}

#[tokio::test]
async fn failures_ten_seconds_apart_hold_and_closer_ones_do_not() {
    let s = Scenario::start().await;
    refused(&s, &[0, 5 * S, 10 * S - 1]).await;
    assert!(s.items().await.is_empty());
    let s = Scenario::start().await;
    refused(&s, &[0, 5 * S, 10 * S]).await;
    assert_eq!(s.keys().await, ["node_down:a"]);
}

#[tokio::test]
async fn failures_within_the_window_hold_and_older_ones_do_not() {
    let s = Scenario::start().await;
    refused(&s, &[0, 50 * S]).await;
    s.at(55 * S);
    s.connects("x.b.test").await;
    s.fails_at("x.test", &[60 * S + 1]).await;
    assert!(s.items().await.is_empty());
    let s = Scenario::start().await;
    refused(&s, &[0, 50 * S]).await;
    s.at(55 * S);
    s.connects("x.b.test").await;
    s.fails_at("x.test", &[60 * S]).await;
    assert_eq!(s.keys().await, ["node_down:a"]);
}

#[tokio::test]
async fn failures_from_one_connection_do_not_hold() {
    // A flow tries twice: two flows at once give four failures, too close
    // together; the second flow ten seconds later holds.
    let s = Scenario::start().await;
    s.connects("x.b.test").await;
    s.fail_with("a", FlowErrorKind::Io);
    s.fails_at("x.test", &[0]).await;
    s.at(10 * S);
    assert!(s.items().await.is_empty());
    s.fails_at("y.test", &[10 * S]).await;
    assert_eq!(s.keys().await, ["node_down:a"]);
}

/// Changes the network at `at` and waits for the engine to know the new one.
async fn change_network(s: &Scenario, at: u64) {
    let mut changed = s.f.engine.events().subscribe(&[EventKind::NetworkChanged]);
    s.at(at);
    s.f.engine.platform_network_changed(cellular());
    tokio::time::timeout(WAIT, changed.recv())
        .await
        .expect("no network_changed");
    s.network().await;
}

#[tokio::test]
async fn failures_in_the_thirty_seconds_after_a_network_change_do_not_count() {
    let grace = 30 * S;
    for (first, holds) in [(grace - 1, false), (grace, true)] {
        let s = Scenario::start().await;
        change_network(&s, 0).await;
        s.at(first);
        refused(&s, &[first, first + 5 * S, first + 10 * S]).await;
        assert_eq!(
            s.items().await.len(),
            usize::from(holds),
            "first failure {first}"
        );
        if !holds {
            s.fails_at("x.test", &[first + 15 * S]).await;
            assert_eq!(s.keys().await, ["node_down:a"]);
        }
    }
}

#[tokio::test]
async fn without_evidence_that_the_network_works_nothing_holds() {
    let s = Scenario::start().await;
    s.fail_with("a", FlowErrorKind::Refused);
    s.fail_with("b", FlowErrorKind::Refused);
    s.fails_at("x.b.test", &[0]).await;
    s.fails_at("x.test", &[0, 5 * S, 10 * S]).await;
    assert!(s.items().await.is_empty());
    // What needs no network says nothing about it.
    s.direct().await;
    s.fails_at("x.test", &[11 * S]).await;
    assert!(s.items().await.is_empty());
    // Another node that works is evidence.
    s.heal("b");
    s.connects("x.b.test").await;
    s.fails_at("x.test", &[12 * S]).await;
    assert_eq!(s.keys().await, ["node_down:a"]);
}

#[tokio::test]
async fn an_answer_from_a_dns_server_over_the_local_network_is_evidence() {
    let dns = DnsServer::start().await;
    dns.set("lookup.test", &["127.0.0.1"]);
    let mut config = config();
    config["dns"] = json!({"servers": [dns.entry("local")], "final": "local"});
    config["rules"]
        .as_array_mut()
        .unwrap()
        .push(json!({"domain": "lookup.test", "to": "direct"}));
    let s = Scenario::with(config).await;
    s.fail_with("a", FlowErrorKind::Refused);
    s.fails_at("x.test", &[0, 5 * S, 10 * S]).await;
    assert!(s.items().await.is_empty());
    // Nothing listens on port 1: the connection fails, the lookup did not.
    let (_, sink) = s.f.hub.sink("L1", None).await;
    let (_client, answer) = offer_stream(&s.f.hub, &sink, "in", domain("lookup.test", 1));
    let _ = outcome(answer).await;
    assert!(dns.queries("lookup.test") > 0);
    s.fails_at("x.test", &[11 * S]).await;
    assert_eq!(s.keys().await, ["node_down:a"]);
}

#[tokio::test]
async fn answers_of_the_destination_and_refusals_by_rule_are_not_failures() {
    let s = Scenario::start().await;
    s.connects("x.b.test").await;
    s.f.hub
        .failing
        .lock()
        .unwrap()
        .insert("a".into(), (FlowErrorKind::Refused, true));
    s.fails_at("x.test", &[0, 5 * S, 10 * S, 15 * S]).await;
    assert!(s.items().await.is_empty());
}

/// The platform says the Wi-Fi has a captive portal, or no longer has.
fn captive(s: &Scenario, captive: bool) {
    s.f.engine.platform_network_changed(PlatformNetwork {
        captive_portal: Some(captive),
        ..wifi()
    });
}

/// A captive portal is an item of its own, under the key of the direct
/// path, and rules the node out.
#[tokio::test]
async fn a_captive_portal_rules_the_node_out() {
    let s = Scenario::start().await;
    captive(&s, true);
    // Past any grace a network event may have started.
    s.at(40 * S);
    refused(&s, &[40 * S, 45 * S, 50 * S]).await;
    assert_eq!(s.keys().await, ["captive_portal:direct"]);
    captive(&s, false);
    s.at(90 * S);
    s.connects("x.b.test").await;
    s.fails_at("x.test", &[90 * S]).await;
    assert_eq!(s.keys().await, ["node_down:a"]);
    // A portal that appears ends it.
    captive(&s, true);
    assert_eq!(s.keys().await, ["captive_portal:direct"]);
    assert_eq!(
        s.announced().await,
        [
            "raised captive_portal:direct",
            "resolved captive_portal:direct recovered",
            "raised node_down:a",
            "raised captive_portal:direct",
            "resolved node_down:a superseded"
        ]
    );
}

#[tokio::test]
async fn choosing_another_member_ends_it() {
    let s = Scenario::start().await;
    refused(&s, &[0, 5 * S, 10 * S]).await;
    assert_eq!(s.keys().await, ["node_down:a"]);
    let reply = s
        .f
        .engine
        .handle(Request::SelectorSelect(
            serde_json::from_value::<Selection>(json!({"group": "proxy", "member": "b"})).unwrap(),
        ))
        .await;
    assert!(reply.is_ok(), "{reply:?}");
    assert!(s.items().await.is_empty());
    assert_eq!(
        s.announced().await,
        ["raised node_down:a", "resolved node_down:a not_in_use"]
    );
}

#[tokio::test]
async fn fifteen_minutes_without_attempts_end_it() {
    let s = Scenario::start().await;
    refused(&s, &[0, 5 * S, 10 * S]).await;
    s.at(10 * S + 15 * MINUTE - 1);
    assert_eq!(s.keys().await, ["node_down:a"]);
    s.at(10 * S + 15 * MINUTE);
    assert!(s.items().await.is_empty());
}

#[tokio::test]
async fn a_reload_that_replaces_the_node_ends_it_and_one_that_keeps_it_does_not() {
    let s = Scenario::start().await;
    refused(&s, &[0, 5 * S, 10 * S]).await;
    let mut kept = config();
    kept["rules"]
        .as_array_mut()
        .unwrap()
        .push(json!({"domain_suffix": "other.test", "to": "b"}));
    s.f.apply(&kept.to_string(), None).await.unwrap();
    assert_eq!(s.keys().await, ["node_down:a"]);
    let mut replaced = kept;
    replaced["nodes"][0]["delay_ms"] = json!(0);
    s.f.apply(&replaced.to_string(), None).await.unwrap();
    assert!(s.items().await.is_empty());
    assert_eq!(
        s.announced().await,
        ["raised node_down:a", "resolved node_down:a replaced"]
    );
}

#[tokio::test]
async fn the_items_survive_a_restart() {
    let s = Scenario::start().await;
    refused(&s, &[0, 5 * S, 10 * S]).await;
    assert_eq!(s.keys().await, ["node_down:a"]);
    let before = s.items().await;
    let file = s.f.dir.path().join("state/attention.json");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !std::fs::read_to_string(&file).is_ok_and(|t| t.contains("node_down")) {
        assert!(std::time::Instant::now() < deadline, "not saved");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let f = s.f.restart(&config().to_string()).await;
    let mut events = f.engine.events().subscribe(&ATTENTION);
    assert_eq!(list(&f).await, before);
    // Read back, not announced again.
    assert!(announced(&mut events).await.is_empty());
}

#[tokio::test]
async fn an_automatic_group_whose_members_all_fail_is_reported() {
    let s = Scenario::start().await;
    *s.f.hub.probe_failures.lock().unwrap() = ["c".into(), "d".into()].into();
    s.fail_with("c", FlowErrorKind::Refused);
    s.fail_with("d", FlowErrorKind::Refused);
    s.connects("x.b.test").await;
    s.fails_at("x.auto.test", &[0, 5 * S, 10 * S]).await;
    s.until(&["group_down:auto"]).await;
    let item = &s.items().await[0];
    assert_eq!(item["data"]["group"], "auto");
    assert_eq!(item["data"]["members"], 2);
    assert_eq!(item["data"]["failed_members"], 2);
    assert_eq!(item["level"], "connectivity");
    // Members are judged with their group, not one by one.
    assert_eq!(s.keys().await, ["group_down:auto"]);

    s.heal("c");
    s.f.hub.probe_failures.lock().unwrap().clear();
    s.at(11 * S);
    s.connects("x.auto.test").await;
    assert!(s.items().await.is_empty());
}

#[tokio::test]
async fn a_partial_retest_needs_an_actual_success_to_clear_a_group_alert() {
    let s = Scenario::start().await;
    *s.f.hub.probe_failures.lock().unwrap() = ["c".into(), "d".into()].into();
    s.fail_with("c", FlowErrorKind::Refused);
    s.fail_with("d", FlowErrorKind::Refused);
    s.connects("x.b.test").await;
    s.fails_at("x.auto.test", &[0, 5 * S, 10 * S]).await;
    s.until(&["group_down:auto"]).await;

    let probe_c = || async {
        let Ok(Reply::OutboundsTest(results)) =
            s.f.engine
                .handle(Request::OutboundsTest(
                    rivulet_control::types::LatencyTest {
                        outbounds: vec!["c".into()],
                        ..Default::default()
                    },
                ))
                .await
        else {
            panic!("outbounds.test failed")
        };
        assert_eq!(results.len(), 1);
        results[0].error.is_none()
    };
    assert!(!probe_c().await);
    assert_eq!(s.keys().await, ["group_down:auto"]);
    s.f.hub.probe_failures.lock().unwrap().remove("c");
    assert!(probe_c().await);
    assert!(s.items().await.is_empty());
}

#[tokio::test]
async fn an_automatic_group_with_a_working_member_is_not_reported() {
    let s = Scenario::start().await;
    *s.f.hub.probe_failures.lock().unwrap() = ["c".into()].into();
    s.fail_with("c", FlowErrorKind::Refused);
    s.connects("x.b.test").await;
    // The group moves to `d` once the probe round ends: later flows connect.
    for at in [0, 5 * S, 10 * S, 15 * S] {
        s.at(at);
        let (_, sink) = s.f.hub.sink("L1", None).await;
        let (_client, answer) = offer_stream(&s.f.hub, &sink, "in", domain("x.auto.test", 443));
        let _ = outcome(answer).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(s.items().await.is_empty(), "{:?}", s.items().await);
}
