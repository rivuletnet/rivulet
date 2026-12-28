//! What is judged of the network, through the engine: a reference hour of
//! flows through fake outbounds, then some of them slower or failing,
//! judged a second at a time; checked through `insight.findings`, the
//! events, the timeline and what the user is told. The engine's clock is
//! held still and moved by the test. The rules in detail are covered by the
//! unit tests of `insight::judge`, and with real protocols and faults by
//! `tools/insight-lab`.
#[path = "insight_findings/activity.rs"]
mod activity;
#[path = "support/https.rs"]
mod https;
#[path = "insight_findings/icons.rs"]
mod icons;
#[path = "insight_findings/names.rs"]
mod names;
#[path = "insight_findings/problems.rs"]
mod problems;
#[path = "insight_findings/quality.rs"]
mod quality;
mod support;
#[path = "insight_findings/weeks.rs"]
mod weeks;
use rivulet_control::{
    Event, EventKind, EventSource, Handler, Update,
    methods::{Reply, Request},
    types::{
        AttentionEnd, AttentionItem, AttentionKind, AttentionLevel, AttentionResolution, Empty,
        InsightCauseKind, InsightFinding, InsightFindings, InsightFindingsQuery,
        InsightOutboundsQuery, InsightRttSource, InsightServicesQuery, InsightStage, InsightState,
        InsightTimelineQuery, NetworkKind,
    },
};
use rivulet_core::{addr::Target, error::FlowErrorKind};
use rivulet_engine::{Clock, Platform, PlatformNetwork};
use rivulet_tun::{DefaultInterface, DefaultRoutes};
use serde_json::json;
use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Long enough to ask for something.
const CLIENT_HELLO: [u8; 105] = {
    let mut hello = [0; 105];
    let start = [0x16, 0x03, 0x01, 0, 100, 0x01, 0, 0, 96];
    let mut i = 0;
    while i < start.len() {
        hello[i] = start[i];
        i += 1;
    }
    hello
};
const MINUTE: u64 = 60_000;
/// Flows of each aggregate in the reference hour: over the 20 a
/// reference needs.
const USUAL: usize = 22;
/// About a packet: less may be no answer yet.
const ANSWER: [u8; 1300] = [7; 1300];

fn config() -> String {
    json!({
        "nodes": [
            {"type": "fake", "name": "a", "label": "a", "milestones": [["connected", 1]]},
            {"type": "fake", "name": "b", "label": "b", "milestones": [["connected", 1]]},
        ],
        "groups": [{"type": "selector", "name": "proxy", "members": ["a", "b"]}],
        "rules": [
            {"domain_suffix": "b.test", "to": "b"},
            {"port": 8443, "to": "b"},
            {"port": 22, "to": "b"},
        ],
        "final": "proxy",
    })
    .to_string()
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
        kind: Some(NetworkKind::Wifi),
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
        kind: Some(NetworkKind::Cellular),
        ..PlatformNetwork::default()
    }
}

/// An engine whose clock stands at the start of an hour until moved.
struct Scenario {
    f: Fixture,
    now: Arc<AtomicU64>,
    hour: u64,
    /// The longest that a flow answered at once took to be, in milliseconds:
    /// how fast "at once" is on this machine now.
    quick_ms: AtomicU64,
}

impl Scenario {
    async fn start() -> Self {
        Self::with_options(|_| {}).await
    }

    async fn with_options(prepare: impl FnOnce(&mut rivulet_engine::EngineOptions)) -> Self {
        Self::configured(&config(), prepare).await
    }

    async fn configured(
        profile: &str,
        prepare: impl FnOnce(&mut rivulet_engine::EngineOptions),
    ) -> Self {
        let wall = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let hour = wall - wall % (60 * MINUTE) + 60 * MINUTE;
        let now = Arc::new(AtomicU64::new(hour));
        let clock = now.clone();
        let f = start_with_listener(profile, |o| {
            o.platform = Some(Platform::new(Arc::new(|_| Ok(())), None, wifi()));
            o.clock = Some(Clock(Arc::new(move || clock.load(Ordering::SeqCst))));
            prepare(o);
        })
        .await;
        let s = Scenario {
            f,
            now,
            hour,
            quick_ms: AtomicU64::new(0),
        };
        s.network().await;
        s
    }

    async fn network(&self) -> String {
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
            if let Some(network) = info.network {
                return network.id;
            }
            assert!(std::time::Instant::now() < deadline, "no network");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Moves the clock to `minutes` after the hour.
    fn at(&self, minutes: u64) {
        self.now
            .store(self.hour + minutes * MINUTE, Ordering::SeqCst);
    }

    /// `n` flows to `target` that the destination answers after `wait_ms`,
    /// or resets before answering.
    async fn flows(&self, target: &Target, n: usize, wait_ms: u64, fail: bool) {
        for _ in 0..n {
            self.exchange(target, wait_ms, fail).await;
        }
    }

    async fn exchange(
        &self,
        target: &Target,
        wait_ms: u64,
        fail: bool,
    ) -> rivulet_control::FlowEnd {
        let mut ends = self.f.engine.events().subscribe(&[EventKind::FlowClosed]);
        let came = std::time::Instant::now();
        let (mut client, mut remote) = self.f.connect("L1", target.clone()).await;
        client.write_all(&CLIENT_HELLO).await.unwrap();
        read_exact(&mut remote.io, CLIENT_HELLO.len()).await;
        if fail {
            remote.fault.fail(io::ErrorKind::ConnectionReset);
        } else {
            tokio::time::sleep(Duration::from_millis(wait_ms)).await;
            remote.io.write_all(&ANSWER).await.unwrap();
            read_exact(&mut client, ANSWER.len()).await;
            if wait_ms == 1 {
                let took = came.elapsed().as_millis() as u64 + 1;
                self.quick_ms.fetch_max(took, Ordering::SeqCst);
            }
            client.shutdown().await.unwrap();
            remote.io.shutdown().await.unwrap();
        }
        flow_end(&mut ends).await
    }

    /// Whether the median `ms` is that of flows answered at once: it comes
    /// from buckets a quarter wide.
    fn is_quick(&self, ms: f64) -> bool {
        ms <= self.quick_ms.load(Ordering::SeqCst) as f64 * 1.26
    }

    /// Starts the next hour, which makes this one the usual, and waits for
    /// it to be known.
    async fn reference(&self) {
        self.at(60);
        self.flows(&domain("probe.test", 443), 1, 1, false).await;
        let file = self.f.dir.path().join("state/insight/reference.bin");
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !file.exists() {
            assert!(std::time::Instant::now() < deadline, "nothing is usual");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // Read back right after it is written.
        tokio::time::sleep(Duration::from_millis(100)).await;
        self.at(65);
    }

    async fn findings(&self) -> InsightFindings {
        let Ok(Reply::InsightFindingsMethod(found)) = self
            .f
            .engine
            .handle(Request::InsightFindingsMethod(
                InsightFindingsQuery::default(),
            ))
            .await
        else {
            panic!("insight.findings failed")
        };
        found
    }

    /// Moves to network `to` and waits until it is known.
    async fn switch(&self, to: PlatformNetwork) {
        let mut changes = self
            .f
            .engine
            .events()
            .subscribe(&[EventKind::NetworkChanged]);
        self.f.engine.platform_network_changed(to);
        loop {
            let Update::Event(notice) = tokio::time::timeout(WAIT, changes.recv())
                .await
                .expect("a network change")
            else {
                continue;
            };
            if let Event::NetworkChanged(change) = notice.event
                && change.network.is_some()
            {
                return;
            }
        }
    }

    async fn attention(&self) -> Vec<AttentionItem> {
        let Ok(Reply::AttentionList(items)) =
            self.f.engine.handle(Request::AttentionList(Empty {})).await
        else {
            panic!("attention.list failed")
        };
        items
    }

    /// Runs `round` each second from `from` (after the hour) on, judged
    /// after it, until the engine says `kind`: the event and the second.
    async fn until(
        &self,
        from: u64,
        kind: EventKind,
        round: impl AsyncFn(&Self, u64),
    ) -> (Event, u64) {
        let mut events = self.f.engine.events().subscribe(&[kind]);
        for second in from..from + 90 {
            self.second(second);
            round(self, second).await;
            self.findings().await;
            // Told of by the writer, right after.
            if let Ok(update) = tokio::time::timeout(Duration::from_millis(30), events.recv()).await
            {
                match update {
                    Update::Event(notice) => return (notice.event, second),
                    other => panic!("{other:?}"),
                }
            }
        }
        panic!("no {kind:?}")
    }

    /// Moves the clock to `seconds` after the hour.
    fn second(&self, seconds: u64) {
        self.now.store(self.hour + seconds * 1000, Ordering::SeqCst);
    }

    /// The finding the user is told of while `round` goes on, and when.
    async fn told(&self, from: u64, round: impl AsyncFn(&Self, u64)) -> (InsightFinding, u64) {
        match self
            .until(from, EventKind::InsightFindingStarted, round)
            .await
        {
            (Event::InsightFindingStarted(f), at) => {
                // What rests on it follows right after.
                tokio::time::sleep(Duration::from_millis(20)).await;
                (f, at)
            }
            other => panic!("{other:?}"),
        }
    }

    /// The item that ends while `round` goes on, and when.
    async fn over(&self, from: u64, round: impl AsyncFn(&Self, u64)) -> (AttentionResolution, u64) {
        match self.until(from, EventKind::AttentionResolved, round).await {
            (Event::AttentionResolved(item), at) => (item, at),
            other => panic!("{other:?}"),
        }
    }
}

/// When the faults begin, in seconds after the hour.
const FAULT: u64 = 80 * 60;
/// What a trouble has to last before the user is told.
const TOLD: std::ops::RangeInclusive<u64> = 30..=45;

/// Every third second a flow to each of `slow`, answered late, and to each
/// of `fine`.
async fn mixed(s: &Scenario, second: u64, slow: &[&Target], fine: &[&Target]) {
    if second.is_multiple_of(3) {
        for target in slow {
            s.exchange(target, 150, false).await;
        }
        for target in fine {
            s.exchange(target, 1, false).await;
        }
    }
}

fn names(f: &InsightFinding) -> Vec<String> {
    let mut names: Vec<String> = f
        .evidence
        .iter()
        .map(|e| {
            format!(
                "{}@{}",
                e.key.name.as_deref().unwrap_or("-"),
                e.key.outbound.as_deref().unwrap_or("-")
            )
        })
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn a_slower_node_is_found_told_and_over() {
    let s = Scenario::start().await;
    let (one, two, three) = (
        domain("one.test", 443),
        domain("two.test", 443),
        domain("three.b.test", 443),
    );
    let all = [&one, &two, &three];
    for target in all {
        s.flows(target, USUAL, 1, false).await;
    }
    s.reference().await;
    let (found, at) = s
        .told(FAULT, async |s, second| {
            mixed(s, second, &[&one, &two], &[&three]).await;
        })
        .await;
    assert!(TOLD.contains(&(at - FAULT)), "{}", at - FAULT);
    let cause = found.cause.as_ref().expect("a cause");
    assert_eq!(cause.kind, InsightCauseKind::Outbound);
    assert_eq!(cause.outbound.as_deref(), Some("a"));
    assert!(!cause.unsure);
    assert_eq!(cause.text, None);
    assert_eq!(names(&found), ["one.test@a", "two.test@a"]);
    assert_eq!(found.states, [InsightState::Slower]);
    assert_eq!(found.slower_stages, [InsightStage::Answer]);
    assert_eq!(found.since_ms, s.hour + FAULT * 1000);
    let slow = &found.evidence[0].slower[0];
    assert!(slow.samples >= 3 && slow.median_ms > 100.0, "{slow:?}");
    assert!(s.is_quick(slow.reference_median_ms), "{slow:?}");

    // The same now, without a change.
    let now = s.findings().await;
    let [current] = &now.findings[..] else {
        panic!("{now:?}")
    };
    assert_eq!(current.cause, found.cause);
    // The rows say so too.
    let Ok(Reply::InsightServicesMethod(services)) =
        s.f.engine
            .handle(Request::InsightServicesMethod(
                InsightServicesQuery::default(),
            ))
            .await
    else {
        panic!("insight.services failed")
    };
    let row = services
        .rows
        .iter()
        .find(|r| r.key.name.as_deref() == Some("one.test"))
        .unwrap();
    assert_eq!(row.states, [InsightState::Slower]);
    // And the outbound, with what it carried through the group, a flow
    // open now among them.
    let (_client, _remote) = s.f.connect("L1", one.clone()).await;
    let Ok(Reply::InsightOutboundsMethod(outbounds)) =
        s.f.engine
            .handle(Request::InsightOutboundsMethod(
                InsightOutboundsQuery::default(),
            ))
            .await
    else {
        panic!("insight.outbounds failed")
    };
    let [a, b] = &outbounds.outbounds[..] else {
        panic!("{outbounds:?}")
    };
    assert_eq!((a.outbound.as_str(), b.outbound.as_str()), ("a", "b"));
    assert_eq!(a.states, [InsightState::Slower]);
    assert!(b.states.is_empty());
    assert_eq!(a.tcp.open, 1, "{a:?}");
    assert_eq!(a.routes[0].group.as_deref(), Some("proxy"));
    assert_eq!(b.routes[0].group, None);
    assert_eq!(a.rtt_source, Some(InsightRttSource::Connect));
    assert!(a.node_rtt.is_some() && a.connect.is_some());
    // And the timeline has it.
    let Ok(Reply::InsightTimelineMethod(timeline)) =
        s.f.engine
            .handle(Request::InsightTimelineMethod(
                InsightTimelineQuery::default(),
            ))
            .await
    else {
        panic!("insight.timeline failed")
    };
    assert!(
        timeline
            .entries
            .iter()
            .any(|e| matches!(e.event, Event::InsightFindingStarted(_))),
        "{:?}",
        timeline.entries
    );
    // The user chose the node: it is said, and withdrawn once it is over.
    let items = s.attention().await;
    let [item] = &items[..] else {
        panic!("{items:?}")
    };
    assert_eq!(item.key, "node_slow:a");
    let (end, over) = s
        .over(at + 1, async |s, second| mixed(s, second, &[], &all).await)
        .await;
    assert_eq!(
        (end.key.as_str(), end.ended),
        ("node_slow:a", AttentionEnd::Recovered)
    );
    assert!(over - at <= 30, "withdrawn after {} s", over - at);
    assert_eq!(s.findings().await.findings, []);
}

/// A lift, a change of access point: over before anyone could act.
#[tokio::test]
async fn what_is_over_soon_is_not_told() {
    let s = Scenario::start().await;
    let (one, three) = (domain("one.test", 443), domain("three.b.test", 443));
    for target in [&one, &three] {
        s.flows(target, USUAL, 1, false).await;
    }
    s.reference().await;
    let mut events =
        s.f.engine
            .events()
            .subscribe(&[EventKind::InsightFindingStarted, EventKind::AttentionRaised]);
    let mut seen = false;
    for second in FAULT..FAULT + 90 {
        s.second(second);
        let bad = second < FAULT + 20;
        for target in [&one, &three] {
            s.exchange(target, 1, bad).await;
        }
        seen |= !s.findings().await.findings.is_empty();
    }
    assert!(seen, "it was not even noticed");
    assert_eq!(s.findings().await.findings, []);
    let told = tokio::time::timeout(Duration::from_millis(200), events.recv()).await;
    assert!(told.is_err(), "{told:?}");
}

/// A node stopped working and works again: what it showed until then was
/// that, and is not told once more as a node that does badly.
#[tokio::test]
async fn a_node_that_works_again_is_not_told_of_as_slow() {
    let s = Scenario::start().await;
    let (one, three) = (domain("one.test", 443), domain("three.b.test", 443));
    for target in [&one, &three] {
        s.flows(target, USUAL, 1, false).await;
    }
    s.reference().await;
    let failing = (FlowErrorKind::Refused, false);
    s.f.hub.failing.lock().unwrap().insert("a".into(), failing);
    let (_, at) = s
        .told(FAULT, async |s, _| {
            let (_, sink) = s.f.hub.sink("L1", None).await;
            let (_client, answer) = offer_stream(&s.f.hub, &sink, "in", one.clone());
            assert!(matches!(outcome(answer).await, Outcome::Rejected(_)));
            s.exchange(&three, 1, false).await;
        })
        .await;
    let keys = async || {
        let items = s.attention().await;
        items.into_iter().map(|i| i.key).collect::<Vec<_>>()
    };
    assert_eq!(keys().await, ["node_down:a"]);
    s.f.hub.failing.lock().unwrap().remove("a");
    for second in at + 1..at + 40 {
        s.second(second);
        for target in [&one, &three] {
            s.exchange(target, 1, false).await;
        }
        s.findings().await;
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(keys().await, [""; 0], "{} s after it worked", second - at);
    }
    assert_eq!(s.findings().await.findings, []);
}

/// What happened shortly before a trouble is with it: possibly why.
#[tokio::test]
async fn a_change_of_network_before_a_trouble_is_told_with_it() {
    let s = Scenario::start().await;
    let (one, three) = (domain("one.test", 443), domain("three.b.test", 443));
    s.flows(&one, USUAL, 1, false).await;
    s.flows(&three, USUAL, 1, false).await;
    s.reference().await;
    // Away and back a minute before.
    let changed = FAULT - 60;
    s.second(changed);
    let home = s.network().await;
    for to in [cellular(), wifi()] {
        s.switch(to).await;
    }
    assert_eq!(s.network().await, home);
    let (found, _) = s
        .told(FAULT, async |s, second| {
            mixed(s, second, &[&one], &[&three]).await;
        })
        .await;
    assert_eq!(names(&found), ["one.test@a"]);
    assert!(
        found
            .events
            .iter()
            .any(|e| e.kind == EventKind::NetworkChanged && e.at_ms == s.hour + changed * 1000),
        "{:?}",
        found.events
    );
}

/// A site opens fine while the node resets its statistics host, as one that
/// filters does: nothing is said of the site, nor kept against it. When the
/// node lets nothing through any more, that is found all the same.
#[tokio::test]
async fn what_a_node_blocks_of_a_site_does_not_hide_that_the_node_breaks() {
    let s = Scenario::start().await;
    let (site, other, beside) = (
        domain("x.test", 443),
        domain("y.test", 443),
        domain("z.b.test", 443),
    );
    let stats = domain("collector.x.test", 443);
    for target in [&site, &other, &beside] {
        s.flows(target, USUAL, 1, false).await;
    }
    s.reference().await;
    for second in FAULT..FAULT + 60 {
        s.second(second);
        for target in [&site, &other, &beside] {
            s.exchange(target, 1, false).await;
        }
        let end = s.exchange(&stats, 1, true).await;
        // The connection itself is as it was.
        assert_eq!(
            end.timing.unwrap().failed_stage,
            Some(rivulet_control::types::TimingStage::Confirm)
        );
        let found = s.findings().await;
        assert!(found.findings.is_empty(), "{:?}", found.findings);
    }
    let (found, _) = s
        .told(FAULT + 60, async |s, _| {
            for target in [&site, &other, &stats] {
                s.exchange(target, 1, true).await;
            }
            s.exchange(&beside, 1, false).await;
        })
        .await;
    let cause = found.cause.as_ref().expect("a cause");
    assert_eq!(cause.kind, InsightCauseKind::Outbound);
    assert_eq!(cause.outbound.as_deref(), Some("a"));
}

#[tokio::test]
async fn a_service_failing_through_two_outbounds() {
    let s = Scenario::start().await;
    let (via_a, via_b) = (domain("x.test", 443), domain("x.test", 8443));
    let (y, z) = (domain("y.test", 443), domain("z.b.test", 443));
    for target in [&via_a, &via_b, &y, &z] {
        s.flows(target, USUAL, 1, false).await;
    }
    s.reference().await;
    let round = async |s: &Scenario, bad: bool| {
        for target in [&via_a, &via_b] {
            s.exchange(target, 1, bad).await;
        }
        for target in [&y, &z] {
            s.exchange(target, 1, false).await;
        }
    };
    let (found, at) = s.told(FAULT, async |s, _| round(s, true).await).await;
    assert!(TOLD.contains(&(at - FAULT)), "{}", at - FAULT);
    let cause = found.cause.as_ref().expect("a cause");
    assert_eq!(cause.kind, InsightCauseKind::Service);
    assert_eq!(cause.service.as_deref(), Some("x.test"));
    assert!(!cause.unsure, "through two outbounds it is the site");
    assert_eq!(found.states, [InsightState::FailingMore]);
    assert_eq!(names(&found), ["x.test@a", "x.test@b"]);
    assert_eq!(
        found.failure_stages,
        [rivulet_control::types::TimingStage::Confirm]
    );
    let e = &found.evidence[0];
    assert_eq!(e.failure_rate, 1.0);
    assert!(e.reference_failure_rate.is_some_and(|rate| rate < 0.1));
    // Not the user's side: an item for whoever looks.
    let items = s.attention().await;
    let [item] = &items[..] else {
        panic!("{items:?}")
    };
    assert_eq!(item.key, "service_down:x.test");
    assert_eq!(item.level, AttentionLevel::Diagnosis);
    let AttentionKind::ServiceDown(down) = &item.kind else {
        panic!("{item:?}")
    };
    assert_eq!(down.network, found.network);
    assert_eq!(down.outbounds, ["a", "b"]);
    assert_eq!(down.failure_rate, 1.0);
    // It works again: said within half a minute.
    let (end, over) = s.over(at + 1, async |s, _| round(s, false).await).await;
    assert_eq!(
        (end.key.as_str(), end.ended),
        ("service_down:x.test", AttentionEnd::Recovered)
    );
    assert!(over - at <= 30, "withdrawn after {} s", over - at);
    assert!(s.attention().await.is_empty());
}

/// Every node is slower to reach and nothing goes direct: it may be the
/// nodes or the local network, and that is what is said.
#[tokio::test]
async fn nodes_that_are_all_slow_may_be_the_local_network() {
    let s = Scenario::start().await;
    let (one, three) = (domain("one.test", 443), domain("three.b.test", 443));
    s.flows(&one, USUAL, 1, false).await;
    s.flows(&three, USUAL, 1, false).await;
    s.reference().await;
    s.f.hub.connect_delay_ms.store(150, Ordering::Relaxed);
    let round = async |s: &Scenario, second| mixed(s, second, &[], &[&one, &three]).await;
    let (_, at) = s.told(FAULT, round).await;
    let found = s.findings().await.findings;
    let causes: Vec<_> = found.iter().map(|f| f.cause.clone().unwrap()).collect();
    assert_eq!(causes.len(), 2, "{causes:?}");
    for (cause, node) in causes.iter().zip(["a", "b"]) {
        assert_eq!(cause.outbound.as_deref(), Some(node));
        assert!(cause.unsure);
        let text = cause.text.as_deref();
        assert_eq!(text, Some("word.insight_cause.outbound_or_local"));
    }
    for f in &found {
        assert_eq!(f.slower_stages, [InsightStage::NodeRtt], "{f:?}");
        let mut slower = f.evidence[0].slower.iter();
        let path = slower.find(|e| e.stage == InsightStage::NodeRtt).unwrap();
        // Medians come from histograms: near, not exact.
        assert!(path.median_ms >= 120.0, "{path:?}");
        assert!(path.reference_median_ms < 50.0, "{path:?}");
    }
    let items = s.attention().await;
    let mut keys: Vec<&str> = items.iter().map(|i| i.key.as_str()).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["node_slow:a", "node_slow:b"]);
    for item in &items {
        assert_eq!(item.level, AttentionLevel::Diagnosis);
        assert!(matches!(&item.kind, AttentionKind::NodeSlow(n) if n.unsure));
        assert_eq!(item.text, "conclusion.node_slow/unsure");
    }
    for problem in s.problems().await.problems {
        assert_eq!(problem.text.as_deref(), Some("problem.slow/unsure"));
        assert_eq!(problem.slow_in, None);
    }
    // Fast again: they end with what they rest on.
    s.f.hub.connect_delay_ms.store(0, Ordering::Relaxed);
    let (end, over) = s.over(at + 1, round).await;
    assert!(end.key.starts_with("node_slow:"));
    assert_eq!(end.ended, AttentionEnd::Recovered);
    assert!(over - at <= 30, "withdrawn after {} s", over - at);
}

/// What never worked is no news.
#[tokio::test]
async fn what_always_fails_is_no_trouble() {
    let s = Scenario::start().await;
    let (ssh, one) = (socket("100.100.1.2:22"), domain("one.test", 443));
    s.flows(&ssh, USUAL, 1, true).await;
    s.flows(&one, USUAL, 1, false).await;
    s.reference().await;
    for second in FAULT..FAULT + 60 {
        s.second(second);
        s.exchange(&ssh, 1, true).await;
        s.exchange(&one, 1, false).await;
        assert_eq!(s.findings().await.findings, []);
    }
}
