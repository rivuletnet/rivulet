//! The lifecycle of conclusions on an engine: each start has one end, a
//! network epoch (an address, a wake, a restart) on the same network
//! continues what holds, leaving ends it and rejoining starts it again;
//! observations that expire end; cellular data is scoped by carrier and
//! access network.
use crate::{
    Engine, EngineOptions, Registry,
    adaptation::PathState,
    engine::Clock,
    platform::{Platform, PlatformNetwork},
};
use rivulet_control::{
    Event, EventKind, EventSource, Update,
    types::{
        AttentionKind, ConclusionEnd, ConclusionKind, ConclusionLevel, ConclusionScope,
        InsightState, NetworkKind,
    },
};
use rivulet_tun::{DefaultInterface, DefaultRoutes};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

const CONFIG: &str = r#"{"nodes":[{"type":"block","name":"no"}],"final":"no"}"#;

fn wifi(address: &str) -> PlatformNetwork {
    let mut routes = DefaultRoutes {
        ipv4: Some(DefaultInterface {
            index: 0,
            name: "en0".into(),
            gateway: Some("192.168.1.1".parse().unwrap()),
        }),
        ..DefaultRoutes::default()
    };
    routes.set_addresses(&[address.parse().unwrap()]);
    PlatformNetwork {
        routes,
        kind: Some(NetworkKind::Wifi),
        wifi_name: Some("Home".into()),
        subnets: vec!["192.168.1.0/24".parse().unwrap()],
        ..PlatformNetwork::default()
    }
}

/// Cellular data of carrier `46000` at the access network of `prefix`
/// (`2409:8a00:1:2::/64`), or without IPv6.
fn cellular(prefix: Option<&str>) -> PlatformNetwork {
    let mut routes = DefaultRoutes {
        ipv4: Some(DefaultInterface {
            index: 1,
            name: "rmnet0".into(),
            gateway: None,
        }),
        ..DefaultRoutes::default()
    };
    // Another access network comes with another IPv4 address too: an
    // IPv6 prefix alone changes nothing (providers rotate them).
    let net: Option<ipnet::Ipv6Net> = prefix.map(|p| p.parse().unwrap());
    let third = net.map_or(0, |n| n.network().segments()[2]);
    let mut addresses = vec![format!("10.64.{third}.2").parse().unwrap()];
    let mut subnets = vec![format!("10.64.{third}.0/24").parse().unwrap()];
    if let Some(net) = net {
        let address = std::net::Ipv6Addr::from(u128::from(net.network()) | 2);
        addresses.push(address.into());
        subnets.push(net.into());
    }
    routes.set_addresses(&addresses);
    PlatformNetwork {
        routes,
        kind: Some(NetworkKind::Cellular),
        subnets,
        carrier: Some("46000".into()),
        ..PlatformNetwork::default()
    }
}

struct Rig {
    engine: Engine,
    events: rivulet_control::EventSubscription,
    /// Milliseconds added to the wall clock.
    offset: Arc<AtomicU64>,
}

async fn start(dir: &tempfile::TempDir, network: PlatformNetwork) -> Rig {
    let offset = Arc::new(AtomicU64::new(0));
    let mut options = EngineOptions::new(dir.path().join("state"), dir.path().join("cache"));
    options.platform = Some(Platform::new(Arc::new(|_| Ok(())), None, network));
    let clock = offset.clone();
    options.clock = Some(Clock(Arc::new(move || {
        crate::layers::now_ms() + clock.load(Ordering::Relaxed)
    })));
    let engine = Engine::start(Registry::new(), options, CONFIG)
        .await
        .unwrap();
    let events = engine.events().subscribe(&[
        EventKind::ConclusionStarted,
        EventKind::ConclusionUpdated,
        EventKind::ConclusionEnded,
    ]);
    let rig = Rig {
        engine,
        events,
        offset,
    };
    rig.settled(None).await;
    rig
}

impl Rig {
    fn inner(&self) -> &crate::engine::Inner {
        &self.engine.inner
    }

    fn path(&self) -> Arc<PathState> {
        self.inner().env.network.direct_path()
    }

    /// Waits for a direct path other than `old` that knows its network.
    async fn settled(&self, old: Option<&Arc<PathState>>) -> Arc<PathState> {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let path = self.path();
            if old.is_none_or(|old| !Arc::ptr_eq(old, &path)) && path.scope().is_some() {
                return path;
            }
            assert!(std::time::Instant::now() < deadline, "no network");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn switch(&self, to: PlatformNetwork) -> Arc<PathState> {
        let old = self.path();
        self.engine.platform_network_changed(to);
        self.settled(Some(&old)).await
    }

    /// The conclusion events announced since the last call.
    async fn take(&mut self) -> Vec<Event> {
        let mut out = Vec::new();
        while let Ok(update) =
            tokio::time::timeout(Duration::from_millis(100), self.events.recv()).await
        {
            match update {
                Update::Event(notice) => out.push(notice.event),
                other => panic!("{other:?}"),
            }
        }
        out
    }

    fn list(&self, all: bool) -> Vec<rivulet_control::types::Conclusion> {
        self.inner().conclusions_list(all, Some(&[]))
    }
}

/// IPv6 unreachable on `path`: IPv4 works between the failures of two IPv6
/// destinations.
fn conclude_ipv6(path: &Arc<PathState>, second: u8) {
    path.tried("2001:db8::1", None, false);
    path.tried("192.0.2.1", None, true);
    path.tried(&format!("2001:db8::{second}"), None, false);
}

/// The kinds, keys and ends of conclusion events.
fn summary(events: &[Event]) -> Vec<(&'static str, String, Option<ConclusionEnd>)> {
    events
        .iter()
        .map(|e| match e {
            Event::ConclusionStarted(c) => ("started", c.key.clone(), None),
            Event::ConclusionUpdated(c) => ("updated", c.key.clone(), None),
            Event::ConclusionEnded(e) => ("ended", e.conclusion.key.clone(), Some(e.ended)),
            other => panic!("{other:?}"),
        })
        .collect()
}

/// Every key started at most once more than it ended, and never ended
/// without a start before.
fn paired(all: &[Event]) {
    let mut open: HashMap<String, i32> = HashMap::new();
    for (what, key, _) in summary(all) {
        let n = open.entry(key.clone()).or_default();
        match what {
            "started" => *n += 1,
            "ended" => *n -= 1,
            _ => {}
        }
        assert!((0..=1).contains(n), "{key}: {all:#?}");
    }
}

#[tokio::test]
async fn one_start_and_one_end_across_epochs_networks_and_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = start(&dir, wifi("192.168.1.20")).await;
    let home = rig.path().scope().unwrap().network().to_owned();
    let key = format!("ipv6_unreachable:network:{home}");
    let mut all = Vec::new();

    conclude_ipv6(&rig.path(), 2);
    let events = rig.take().await;
    assert_eq!(summary(&events), [("started", key.clone(), None)]);
    let Event::ConclusionStarted(started) = &events[0] else {
        unreachable!()
    };
    assert_eq!(started.level, ConclusionLevel::Handled);
    assert_eq!(started.scope, ConclusionScope::LocalNetwork);
    assert!(!started.remembered);
    let since = started.since_ms;
    all.extend(events);

    // A new address on the same network, then a wake: the same
    // conclusion goes on, unannounced.
    rig.switch(wifi("192.168.1.21")).await;
    let old = rig.path();
    rig.inner()
        .refresh_connections(crate::network::NetworkChange::Resumed);
    rig.settled(Some(&old)).await;
    assert!(rig.take().await.is_empty());
    let listed = rig.list(false);
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0].since_ms, since);

    // Leaving ends it; rejoining starts it again, remembered.
    rig.switch(cellular(None)).await;
    let events = rig.take().await;
    assert_eq!(
        summary(&events),
        [("ended", key.clone(), Some(ConclusionEnd::Left))]
    );
    all.extend(events);
    rig.switch(wifi("192.168.1.20")).await;
    let events = rig.take().await;
    assert_eq!(summary(&events), [("started", key.clone(), None)]);
    let Event::ConclusionStarted(again) = &events[0] else {
        unreachable!()
    };
    assert!(again.remembered);
    all.extend(events);

    // A restart on the same network continues it.
    rig.inner()
        .conclusions
        .save(crate::layers::now_ms())
        .unwrap();
    rig.engine.shutdown();
    drop(rig);
    let mut rig = start(&dir, wifi("192.168.1.20")).await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while rig.list(false).is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("restored");
    assert!(rig.take().await.is_empty(), "continued, not started again");
    let listed = rig.list(false);
    assert_eq!(listed[0].key, key);

    // Overturned: it ends once.
    rig.path().tried("2001:db8::9", None, true);
    let events = rig.take().await;
    assert_eq!(
        summary(&events),
        [("ended", key.clone(), Some(ConclusionEnd::Overturned))]
    );
    all.extend(events);
    paired(&all);
    rig.engine.shutdown();
}

#[tokio::test]
async fn a_restart_elsewhere_starts_what_is_remembered() {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = start(&dir, wifi("192.168.1.20")).await;
    conclude_ipv6(&rig.path(), 2);
    assert_eq!(rig.take().await.len(), 1);
    rig.switch(cellular(None)).await;
    rig.take().await;
    rig.inner()
        .conclusions
        .save(crate::layers::now_ms())
        .unwrap();
    rig.engine.shutdown();
    drop(rig);
    // Started on cellular, the kernel had left the network: rejoining it
    // is a new start.
    let mut rig = start(&dir, cellular(None)).await;
    assert!(rig.take().await.is_empty());
    rig.switch(wifi("192.168.1.20")).await;
    let events = rig.take().await;
    assert!(
        matches!(&events[..], [Event::ConclusionStarted(c)] if c.remembered),
        "{events:?}"
    );
    rig.engine.shutdown();
}

#[tokio::test]
async fn suspect_names_are_one_conclusion_that_expires() {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = start(&dir, wifi("192.168.1.20")).await;
    let path = rig.path();
    for name in ["a.test", "b.test", "c.test"] {
        path.suspect(&rivulet_core::addr::DomainName::new(name).unwrap());
    }
    let events = rig.take().await;
    // One conclusion for the network; more names are numbers only.
    assert!(
        matches!(&events[..], [Event::ConclusionStarted(c)]
            if c.kind == ConclusionKind::SuspectDns && c.args["names"] == "1"),
        "{events:?}"
    );
    let listed = rig.list(false);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].args["names"], "3");
    assert_eq!(listed[0].evidence.count, 3);

    // Five minutes on, the names expire and so does the conclusion, as of
    // their expiry.
    rig.offset.store(6 * 60_000, Ordering::Relaxed);
    assert!(rig.list(false).is_empty());
    let events = rig.take().await;
    let [Event::ConclusionEnded(ended)] = &events[..] else {
        panic!("{events:?}")
    };
    assert_eq!(ended.ended, ConclusionEnd::Expired);
    assert!(ended.ended_ms <= crate::layers::now_ms() + 5 * 60_000 + 1_000);
    rig.engine.shutdown();
}

#[tokio::test]
async fn failing_to_handle_tells_why() {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = start(&dir, wifi("192.168.1.20")).await;
    let home = rig.path().scope().unwrap().network().to_owned();
    conclude_ipv6(&rig.path(), 2);
    rig.take().await;
    let object = rivulet_control::types::ConclusionObject {
        kind: rivulet_control::types::ConclusionObjectKind::Network,
        name: home,
    };
    rig.inner()
        .conclusion_escalate(ConclusionKind::Ipv6Unreachable, &object);
    rig.inner()
        .conclusion_escalate(ConclusionKind::Ipv6Unreachable, &object);
    let events = rig.take().await;
    assert!(
        matches!(&events[..], [Event::ConclusionUpdated(c)] if c.level == ConclusionLevel::TellsWhy),
        "{events:?}"
    );
    // It stays raised as the evidence grows.
    rig.path().tried("2001:db8::7", None, false);
    assert_eq!(rig.list(false)[0].level, ConclusionLevel::TellsWhy);
    rig.engine.shutdown();
}

#[tokio::test]
async fn what_is_only_recorded_is_listed_with_all() {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = start(&dir, wifi("192.168.1.20")).await;
    let path = rig.path();
    path.mtu_stalled();
    path.mtu_stalled();
    assert!(rig.take().await.is_empty());
    assert!(rig.list(false).is_empty());
    let all = rig.list(true);
    let [mtu] = &all[..] else { panic!("{all:?}") };
    assert_eq!(mtu.kind, ConclusionKind::MtuBlackhole);
    assert_eq!(mtu.level, ConclusionLevel::RecordOnly);
    assert_eq!(mtu.evidence.count, 2);
    assert_eq!(mtu.action, None);
    rig.engine.shutdown();
}

#[tokio::test]
async fn cellular_is_scoped_by_carrier_and_access_network() {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = start(&dir, cellular(Some("2409:8a00:1:2::/64"))).await;
    let a = rig.path();
    assert_eq!(
        a.scope().unwrap().key().as_deref(),
        Some("cellular/46000/2409:8a00:1::/48")
    );
    conclude_ipv6(&a, 2);
    let events = rig.take().await;
    assert!(
        matches!(&events[..], [Event::ConclusionStarted(c)] if c.scope == ConclusionScope::Access),
        "{events:?}"
    );
    // No captive portals on cellular data.
    use crate::adaptation::HttpAnswer;
    for host in ["one.test", "two.test"] {
        a.http_answered(
            host,
            HttpAnswer::Elsewhere {
                location: "http://portal.test/".into(),
                host: "portal.test".into(),
            },
        );
    }
    assert_eq!(a.captive(), None);

    // Another access network: one access's conclusion does not follow.
    let b = rig.switch(cellular(Some("2409:8a00:2:2::/64"))).await;
    let events = rig.take().await;
    assert!(
        matches!(&events[..], [Event::ConclusionEnded(e)] if e.ended == ConclusionEnd::Left),
        "{events:?}"
    );
    conclude_ipv6(&b, 3);
    rig.take().await;

    // Held at two access networks, the carrier has it: at a third it
    // continues, to be checked again there.
    let c = rig.switch(cellular(Some("2409:8a00:3:2::/64"))).await;
    let events = rig.take().await;
    assert!(
        matches!(&events[..], [Event::ConclusionUpdated(u)]
            if u.recheck && u.scope == ConclusionScope::Carrier),
        "{events:?}"
    );
    assert!(c.family().is_some());
    // Confirmed there, it is no longer in doubt.
    c.tried("2001:db8::5", None, false);
    let events = rig.take().await;
    assert!(
        matches!(&events[..], [Event::ConclusionUpdated(u)] if !u.recheck),
        "{events:?}"
    );
    // Nothing of cellular data is written while the prefix lengths are
    // not verified.
    rig.engine.shutdown();
    let kept = std::fs::read_to_string(dir.path().join("state/network-conclusions.json"))
        .unwrap_or_default();
    assert!(!kept.contains("cellular/"), "{kept}");
}

#[tokio::test]
async fn node_observations_end_when_they_expire() {
    use rivulet_control::types::{ObservationPath, PathFact, PathObservation};
    let dir = tempfile::tempdir().unwrap();
    let mut rig = start(&dir, wifi("192.168.1.20")).await;
    let now = rig.inner().now_ms();
    let observation = PathObservation {
        id: 900_001,
        path: ObservationPath::Node {
            tag: "hk".into(),
            instance: 1,
        },
        fact: PathFact::Ipv6Unreachable,
        evidence: 2,
        started_ms: now,
        expires_ms: Some(now + 30 * 60_000),
        remembered: false,
        last_evidence_ms: Some(now),
        next_shadow_ms: None,
        network_id: None,
        recheck: false,
        continued: false,
        ended: None,
    };
    rig.inner()
        .publish(Event::ObservationAdded(observation.clone()));
    let events = rig.take().await;
    assert!(
        matches!(&events[..], [Event::ConclusionStarted(c)]
            if c.key == "ipv6_unreachable:node:hk" && c.scope == ConclusionScope::NodeInstance),
        "{events:?}"
    );
    // Held again with the same id: one conclusion still.
    rig.inner().publish(Event::ObservationAdded(observation));
    assert!(
        rig.take()
            .await
            .iter()
            .all(|e| !matches!(e, Event::ConclusionStarted(_)))
    );
    // Expired: it ends at the next event, as of its expiry.
    rig.offset.store(31 * 60_000, Ordering::Relaxed);
    rig.inner().conclusions_tick();
    let events = rig.take().await;
    assert!(
        matches!(&events[..], [Event::ConclusionEnded(e)]
            if e.ended == ConclusionEnd::Expired && e.ended_ms == now + 30 * 60_000),
        "{events:?}"
    );
    rig.engine.shutdown();
}

#[tokio::test]
async fn stalls_where_nothing_clamps_write_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let rig = start(&dir, wifi("192.168.1.20")).await;
    let key = rig.path().scope().unwrap().key().unwrap();
    for _ in 0..5 {
        rig.path().mtu_stalled();
    }
    assert!(rig.inner().conclusions.mtu(&key).is_none());
    rig.engine.shutdown();
}

/// The network the device is on explains what else there is; one it left
/// does not.
#[tokio::test]
async fn the_local_network_goes_before_what_follows_from_it() {
    let dir = tempfile::tempdir().unwrap();
    let rig = start(&dir, wifi("192.168.1.20")).await;
    let home = rig.path().scope().unwrap().network().to_owned();
    let finding = |network: &str, kind: &str| {
        let finding = serde_json::json!({
            "network": network, "states": ["failing_more"], "since_ms": 1, "window_start_ms": 1,
            "cause": {"kind": kind, "service": (kind == "service").then_some("x.test")},
            "evidence": [{
                "key": {"network": network, "kind": "domain", "name": "x.test", "outbound": "no"},
                "states": ["failing_more"], "since_ms": 1, "flows": 8, "failure_rate": 1.0,
            }],
        });
        Event::InsightFindingStarted(serde_json::from_value(finding).unwrap())
    };
    let keys = || -> Vec<String> {
        let items = rig.inner().attention_list().into_iter();
        items.map(|i| i.key).collect()
    };
    rig.inner().publish(finding(&home, "service"));
    rig.inner().publish(finding("elsewhere", "local_network"));
    assert!(
        keys().contains(&"service_down:x.test".to_owned()),
        "{:?}",
        keys()
    );
    rig.inner().publish(finding(&home, "local_network"));
    let mut left = keys();
    left.sort();
    let mut networks = ["elsewhere", &home].map(|n| format!("local_network_failing:{n}"));
    networks.sort();
    assert_eq!(left, networks);
    rig.engine.shutdown();
}

#[test]
fn a_slow_node_is_told_by_what_is_wrong_with_it_most() {
    let told = |states: Vec<InsightState>, unsure| {
        AttentionKind::NodeSlow(Box::new(rivulet_control::types::AttentionNodeSlow {
            network: "n".into(),
            outbound: "hk".into(),
            group: None,
            states,
            stage: None,
            median_ms: None,
            reference_median_ms: None,
            unsure,
            failure_rate: None,
            loss_rate: None,
        }))
    };
    let manifest = std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo");
    let table =
        std::fs::read_to_string(std::path::Path::new(&manifest).join("../../apps/text.toml"))
            .unwrap();
    use InsightState::{FailingMore, Lossy, Slower};
    for (states, unsure, sentence) in [
        (vec![FailingMore], false, "/failing_more"),
        (vec![Lossy], false, "/lossy"),
        (vec![Slower], false, ""),
        (vec![Slower, FailingMore], false, ""),
        (vec![FailingMore], true, "/unsure_failing_more"),
        (vec![Lossy], true, "/unsure_lossy"),
        (vec![Slower], true, "/unsure"),
    ] {
        assert_eq!(
            super::sentence(&told(states, unsure)),
            format!("conclusion.node_slow{sentence}")
        );
        assert!(
            sentence.is_empty() || table.contains(&format!("\n\"node_slow{sentence}\" = ")),
            "{sentence}"
        );
    }
}

/// The sample the clients' tests read words what the kernel gives: every
/// attention item in it has the text the kernel would give it.
#[test]
fn the_shared_sentences_are_the_kernels() {
    let manifest = std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo");
    let sample =
        std::path::Path::new(&manifest).join("../../apps/fixtures/sentences/sentences.json");
    let sample: serde_json::Value =
        serde_json::from_slice(&std::fs::read(sample).unwrap()).unwrap();
    let mut read = std::collections::BTreeSet::new();
    for row in sample["events"].as_array().unwrap() {
        let event: Event = serde_json::from_value(row["event"].clone()).unwrap();
        let (text, kind) = match event {
            Event::AttentionRaised(i) | Event::AttentionUpdated(i) => (i.text, i.kind),
            Event::AttentionResolved(r) => (r.text, r.kind),
            _ => continue,
        };
        assert_eq!(text, super::sentence(&kind));
        read.insert(text);
    }
    assert_eq!(read.len(), 5, "{read:?}");
}

/// A new direct path that starts behind a captive portal announces it as
/// soon as anybody asks for the path. Listing the conclusions asks for it.
#[tokio::test]
async fn a_list_that_starts_a_path_behind_a_portal_returns() {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = start(&dir, wifi("192.168.1.20")).await;
    rig.settled(None).await;
    rig.inner()
        .platform_captive(true, Some("http://portal.example/".into()));
    assert_eq!(rig.list(false).len(), 1);
    rig.inner().env.network.egress.note_network_change();
    let engine = rig.engine.clone();
    let (done, listed) = std::sync::mpsc::channel();
    // Left behind when it never returns.
    std::thread::spawn(move || done.send(engine.inner.conclusions_list(false, Some(&[]))));
    let listed = listed
        .recv_timeout(Duration::from_secs(10))
        .expect("the list waits for itself");
    assert_eq!(listed.len(), 1, "{listed:?}");
    paired(&rig.take().await);
}
