use super::*;
use crate::{Engine, EngineOptions, Registry, engine::Clock};
use rivulet_control::{
    EventKind, EventSource, EventSubscription, RuleSetErrorKind, RuleSetFailure, Update,
    types::{
        AttentionLevel, CaptureActual, CaptureNetworkService, CaptureSettings, CaptureStatus,
        ConclusionLevel, InsightCause, InsightEvidence, InsightKey, InsightSubjectKind,
        SystemProxyStatus, TailscaleStatusUpdate,
    },
};
use serde_json::json;
use std::{
    sync::{Arc, atomic::AtomicU64},
    time::Duration,
};

const HOUR: u64 = 3_600_000;
const DAY: u64 = 24 * HOUR;

fn slow(
    stage: InsightStage,
    median: f64,
    reference: f64,
    cellular: Option<f64>,
) -> InsightSlowStage {
    InsightSlowStage {
        stage,
        samples: 6,
        median_ms: median,
        reference_median_ms: reference,
        reference_p90_ms: reference,
        cellular_median_ms: cellular,
    }
}

fn evidence(
    name: &str,
    outbound: &str,
    states: &[InsightState],
    slower: Vec<InsightSlowStage>,
    flows: u64,
    failure_rate: f64,
) -> InsightEvidence {
    InsightEvidence {
        key: InsightKey {
            network: "wifi".into(),
            kind: InsightSubjectKind::Domain,
            name: Some(name.into()),
            outbound: Some(outbound.into()),
            family: None,
            transport: None,
        },
        site_name: None,
        states: states.to_vec(),
        since_ms: 0,
        flows,
        failures: Vec::new(),
        failure_rate,
        reference_failure_rate: Some(0.0),
        lossy: if states.contains(&InsightState::Lossy) {
            flows
        } else {
            0
        },
        loss_rate: states.contains(&InsightState::Lossy).then_some(0.05),
        slower,
    }
}

fn finding(kind: InsightCauseKind, evidence: Vec<InsightEvidence>) -> InsightFinding {
    InsightFinding {
        network: "wifi".into(),
        states: vec![InsightState::Slower],
        cause: Some(InsightCause {
            kind,
            outbound: None,
            site_name: None,
            service: (kind == InsightCauseKind::Service).then(|| "x.test".into()),
            unsure: false,
            text: None,
        }),
        since_ms: 0,
        window_start_ms: 0,
        window_end_ms: None,
        ended: None,
        slower_stages: Vec::new(),
        failure_stages: Vec::new(),
        evidence,
        events: Vec::new(),
    }
}

/// What a finding of `kind` with `states` is told as, on Wi-Fi or not.
fn told_as(
    kind: InsightCauseKind,
    states: &[InsightState],
    evidence: Vec<InsightEvidence>,
    wifi: bool,
) -> Option<AttentionKind> {
    let mut f = finding(kind, evidence);
    f.states = states.to_vec();
    if kind == InsightCauseKind::Outbound {
        f.cause.as_mut().unwrap().outbound = Some("hk".into());
    }
    told(&f, wifi)
}

const SLOWER: [InsightState; 1] = [InsightState::Slower];
const FAILS: [InsightState; 1] = [InsightState::FailingMore];
const LOSSY: [InsightState; 1] = [InsightState::Lossy];

#[test]
fn a_slow_local_network_says_where_it_shows_most() {
    use InsightStage::*;
    let of = |name: &str, outbound: &str, slower| evidence(name, outbound, &SLOWER, slower, 6, 0.0);
    let all = vec![
        of(
            "one.test",
            "a",
            vec![
                slow(Connect, 380.0, 40.0, Some(60.0)),
                slow(Answer, 900.0, 100.0, None),
            ],
        ),
        of(
            "two.test",
            "b",
            vec![slow(Connect, 420.0, 50.0, Some(70.0))],
        ),
        of(
            "three.test",
            "direct",
            vec![slow(Connect, 300.0, 30.0, None)],
        ),
    ];
    let told = |evidence, wifi| {
        let kind = told_as(InsightCauseKind::LocalNetwork, &SLOWER, evidence, wifi);
        let Some(AttentionKind::LocalNetworkSlow(l)) = kind else {
            panic!("{kind:?}")
        };
        l
    };
    let l = told(all.clone(), true);
    assert_eq!((l.network.as_str(), l.stage), ("wifi", Some(Connect)));
    assert_eq!((l.median_ms, l.reference_median_ms), (Some(380), Some(40)));
    // Compared over the aggregates with cellular references: 400 against 65.
    assert_eq!((l.cellular_median_ms, l.loss_rate), (Some(65), None));
    // Not on Wi-Fi: no comparison.
    assert_eq!(told(all, false).cellular_median_ms, None);
    // Cellular not clearly better.
    let close = vec![of(
        "one.test",
        "a",
        vec![slow(Connect, 80.0, 20.0, Some(60.0))],
    )];
    assert_eq!(told(close, true).cellular_median_ms, None);
    // It loses packets, and nothing slower was measured.
    let lossy = vec![evidence("one.test", "a", &LOSSY, Vec::new(), 6, 0.0)];
    let kind = told_as(InsightCauseKind::LocalNetwork, &LOSSY, lossy, true);
    let Some(AttentionKind::LocalNetworkSlow(l)) = kind else {
        panic!("{kind:?}")
    };
    assert_eq!((l.stage, l.median_ms), (None, None));
    assert!((l.loss_rate.unwrap() - 0.05).abs() < 1e-9);
}

#[test]
fn what_fails_says_how_often() {
    let failing = |name: &str, outbound: &str, flows, rate| {
        evidence(name, outbound, &FAILS, Vec::new(), flows, rate)
    };
    let all = vec![
        failing("x.test", "b", 30, 0.5),
        failing("x.test", "a", 10, 0.1),
        evidence("x.test", "c", &SLOWER, Vec::new(), 9, 0.0),
    ];
    let near = |rate: f64| assert!((rate - 0.4).abs() < 1e-9, "{rate}");
    let kind = told_as(InsightCauseKind::LocalNetwork, &FAILS, all.clone(), true);
    let Some(AttentionKind::LocalNetworkFailing(l)) = kind else {
        panic!("{kind:?}")
    };
    near(l.failure_rate);
    let kind = told_as(InsightCauseKind::Service, &FAILS, all, true);
    let Some(AttentionKind::ServiceDown(s)) = kind else {
        panic!("{kind:?}")
    };
    near(s.failure_rate);
    assert_eq!(
        (s.service.as_str(), &s.outbounds[..]),
        ("x.test", &["a".into(), "b".into()][..])
    );
    let kind = told_as(
        InsightCauseKind::Dns,
        &FAILS,
        vec![failing("router", "direct", 12, 1.0)],
        true,
    );
    let Some(AttentionKind::DnsFailing(d)) = kind else {
        panic!("{kind:?}")
    };
    assert_eq!(
        (d.network.as_str(), &d.servers[..]),
        ("wifi", &["router".into()][..])
    );
    assert!((d.failure_rate - 1.0).abs() < 1e-9);
}

/// A slow site is recorded: nothing the user could do, and nothing near.
#[test]
fn a_slow_site_and_one_that_may_be_more_are_only_recorded() {
    let answers = vec![slow(InsightStage::Answer, 900.0, 100.0, None)];
    let slower = vec![evidence("x.test", "a", &SLOWER, answers, 6, 0.0)];
    assert_eq!(
        told_as(InsightCauseKind::Service, &SLOWER, slower, true),
        None
    );
    let fails = vec![evidence("x.test", "a", &FAILS, Vec::new(), 6, 1.0)];
    let mut f = finding(InsightCauseKind::Service, fails);
    f.states = FAILS.to_vec();
    assert!(told(&f, true).is_some());
    f.cause.as_mut().unwrap().unsure = true;
    assert_eq!(told(&f, true), None);
}

#[test]
fn subscriptions_by_their_expiry_and_traffic() {
    let now = 1_000 * DAY;
    let info = |expire_ms: Option<u64>, used: u64, total: Option<u64>| Provider {
        info: Some(UserInfo {
            upload: Some(used / 4),
            download: Some(used - used / 4),
            total,
            expire: expire_ms.map(|ms| ms / 1_000),
        }),
        followed: None,
    };
    let names = |kinds: [Option<AttentionKind>; 2]| kinds.map(|k| k.map(|k| k.key()));
    assert_eq!(
        names(subscription_kinds(
            "a",
            &info(Some(now + 3 * DAY + 1_000), 0, Some(100)),
            now
        )),
        [None, None]
    );
    assert_eq!(
        names(subscription_kinds(
            "a",
            &info(Some(now + 3 * DAY), 90, Some(100)),
            now
        )),
        [
            Some("subscription_expiring:a".into()),
            Some("subscription_quota_low:a".into())
        ]
    );
    assert_eq!(
        names(subscription_kinds(
            "a",
            &info(Some(now), 100, Some(100)),
            now
        )),
        [
            Some("subscription_expired:a".into()),
            Some("subscription_used_up:a".into())
        ]
    );
    // No expiry, no quota, or the zeros some providers send for them.
    assert_eq!(
        names(subscription_kinds("a", &info(None, 89, Some(100)), now)),
        [None, None]
    );
    assert_eq!(
        names(subscription_kinds("a", &info(Some(0), 5, Some(0)), now)),
        [None, None]
    );
    let [_, Some(AttentionKind::SubscriptionQuotaLow(q))] =
        subscription_kinds("a", &info(None, 90, Some(100)), now)
    else {
        panic!("no quota item");
    };
    assert_eq!((q.used_bytes, q.total_bytes), (90, 100));
}

/// An engine on a clock the test moves, with what it announces.
struct Bench {
    engine: Engine,
    now: Arc<AtomicU64>,
    events: EventSubscription,
    dir: tempfile::TempDir,
}

impl Bench {
    async fn start(config: serde_json::Value) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let now = Arc::new(AtomicU64::new(1_000 * DAY));
        let clock = now.clone();
        let mut options = EngineOptions::new(dir.path().join("state"), dir.path().join("cache"));
        options.clock = Some(Clock(Arc::new(move || clock.load(Relaxed))));
        options.rule_set_poll_interval = None;
        let engine = Engine::start(Registry::new(), options, &config.to_string())
            .await
            .unwrap();
        let events = engine.events().subscribe(&[
            EventKind::AttentionRaised,
            EventKind::AttentionUpdated,
            EventKind::AttentionResolved,
        ]);
        Bench {
            engine,
            now,
            events,
            dir,
        }
    }

    async fn plain() -> Self {
        Self::start(json!({"nodes": [{"type": "direct", "name": "a"}], "final": "a"})).await
    }

    fn inner(&self) -> &Inner {
        &self.engine.inner
    }

    fn at(&self, ms: u64) {
        self.now.store(1_000 * DAY + ms, Relaxed);
    }

    fn keys(&self) -> Vec<String> {
        self.inner()
            .attention_list()
            .into_iter()
            .map(|i| i.key)
            .collect()
    }

    /// What was announced since the last call, as `raised key` or
    /// `resolved key reason`.
    async fn announced(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        while let Ok(Update::Event(notice)) =
            tokio::time::timeout(Duration::from_millis(50), self.events.recv()).await
        {
            out.push(match notice.event {
                Event::AttentionRaised(i) => format!("raised {}", i.key),
                Event::AttentionUpdated(i) => format!("updated {}", i.key),
                Event::AttentionResolved(r) => {
                    format!("resolved {} {}", r.key, crate::logs::snake(r.ended))
                }
                other => panic!("{other:?}"),
            });
        }
        out
    }

    /// Follows `event` on the table without ending what the snapshot no
    /// longer has, for kinds whose objects the test cannot build.
    fn follow(&self, event: &Event) -> Vec<String> {
        let inner = self.inner();
        let snapshot = inner.snapshot.load();
        let mut state = inner.attention().lock();
        let mut changes = Vec::new();
        inner.attention_kinds(
            &mut state,
            &snapshot,
            event,
            inner.attention().now(),
            &mut changes,
        );
        changes
            .into_iter()
            .map(|c| match c {
                Change::Raised(i) => format!("raised {}", i.key()),
                Change::Updated(i) => format!("updated {}", i.key()),
                Change::Ended(i, end) => {
                    format!("resolved {} {}", i.key(), crate::logs::snake(end))
                }
            })
            .collect()
    }
}

fn capture(external: bool, system_proxy: bool, actual: Option<bool>) -> Event {
    Event::CaptureChanged(Box::new(CaptureChange {
        external,
        status: CaptureStatus {
            device_name: None,
            platform_controlled: false,
            desired: CaptureSettings {
                system_proxy,
                tun: false,
                inbound: None,
            },
            actual: CaptureActual {
                system_proxy: actual,
                tun: None,
            },
            standby: false,
            reason: None,
            system_proxy: None,
            tun: None,
            details: None,
        },
        details: None,
    }))
}

#[tokio::test]
async fn a_capture_changed_by_another_program_holds_after_five_seconds() {
    let mut b = Bench::plain().await;
    b.inner().publish(capture(true, true, Some(false)));
    b.at(CAPTURE_MS - 1);
    assert!(b.keys().is_empty());
    // Judged at the next event or query.
    b.at(CAPTURE_MS);
    assert_eq!(b.keys(), ["capture_external:system_proxy"]);
    let item = &b.inner().attention_list()[0];
    assert_eq!(item.level, AttentionLevel::Connectivity);
    // Put back (`capture.set`, or the other program undoing it).
    b.inner().publish(capture(false, true, Some(true)));
    assert!(b.keys().is_empty());
    assert_eq!(
        b.announced().await,
        [
            "raised capture_external:system_proxy",
            "resolved capture_external:system_proxy recovered"
        ]
    );

    // Back within five seconds: nothing.
    b.inner().publish(capture(true, true, Some(false)));
    b.at(CAPTURE_MS + 1_000);
    b.inner().publish(capture(true, true, Some(true)));
    b.at(3 * CAPTURE_MS);
    assert!(b.keys().is_empty());
    // Held, then turned off by the user.
    b.inner().publish(capture(true, true, Some(false)));
    b.at(5 * CAPTURE_MS);
    b.inner().publish(Event::RuleSetUpdated("any".into()));
    assert_eq!(b.keys(), ["capture_external:system_proxy"]);
    b.inner().publish(capture(false, false, Some(false)));
    assert_eq!(
        b.announced().await,
        [
            "raised capture_external:system_proxy",
            "resolved capture_external:system_proxy not_in_use"
        ]
    );
}

/// The system proxy belongs to a network: without one it is nobody's, and
/// no other program took it.
#[tokio::test]
async fn without_a_network_no_program_changed_the_system_proxy() {
    let b = Bench::plain().await;
    let on = |services: &[&str]| {
        let Event::CaptureChanged(mut change) = capture(true, true, Some(false)) else {
            unreachable!()
        };
        let services = services.iter().map(|id| CaptureNetworkService {
            id: (*id).into(),
            name: None,
        });
        change.status.system_proxy = Some(SystemProxyStatus {
            services: services.collect(),
            ..SystemProxyStatus::default()
        });
        Event::CaptureChanged(change)
    };
    b.inner().publish(on(&[]));
    b.at(2 * CAPTURE_MS);
    assert!(b.keys().is_empty());
    b.inner().publish(on(&["wifi"]));
    b.at(4 * CAPTURE_MS);
    assert_eq!(b.keys(), ["capture_external:system_proxy"]);
}

/// Stopping takes a while with flows left, and turns the capture off first.
#[tokio::test]
async fn a_capture_the_stopping_kernel_gives_back_is_no_other_programs() {
    let b = Bench::plain().await;
    let status = |on: bool| match capture(true, true, Some(on)) {
        Event::CaptureChanged(change) => change.status,
        _ => unreachable!(),
    };
    b.inner().report_capture(status(true), false, None);
    b.engine.stop_accepting();
    b.inner().report_capture(status(false), true, None);
    b.at(2 * CAPTURE_MS);
    assert!(b.keys().is_empty());
}

/// The looks once a second meet the kernel's own switches halfway, and find
/// other services and interfaces for the same capture.
#[tokio::test]
async fn only_a_capture_that_stays_other_than_wanted_was_changed() {
    let b = Bench::plain().await;
    let mut events = b.engine.events().subscribe(&[EventKind::CaptureChanged]);
    let status = |wanted: bool, actual: bool| {
        let Event::CaptureChanged(change) = capture(true, wanted, Some(actual)) else {
            unreachable!()
        };
        let mut status = change.status;
        if wanted != actual {
            status.reason = Some("differs".into());
            status.details = Some(rivulet_core::reason::Reason::capture_proxy_mismatch());
        }
        status
    };
    let mut told = async || {
        let next = tokio::time::timeout(Duration::from_millis(20), events.recv());
        match next.await {
            Ok(Update::Event(notice)) => match notice.event {
                Event::CaptureChanged(c) => Some((c.external, c.status.actual.system_proxy)),
                other => panic!("{other:?}"),
            },
            _ => None,
        }
    };
    let look = |ms: u64, status: CaptureStatus| {
        b.at(ms);
        b.inner().report_capture(status, true, None);
    };
    look(0, status(false, false));
    told().await;
    // Turned on: seen before the settings are made, then after.
    look(1_000, status(true, false));
    assert_eq!(told().await, None);
    look(1_300, status(true, true));
    assert_eq!(told().await, Some((false, Some(true))));
    b.inner().report_capture(status(true, true), false, None);
    let mut elsewhere = status(true, true);
    elsewhere.device_name = Some("mac.local".into());
    look(2_300, elsewhere);
    // The settings of the next network, moved to at once.
    look(3_300, status(true, false));
    look(3_400, status(true, true));
    assert_eq!(told().await, None);
    // Turned off by another program.
    look(4_400, status(true, false));
    look(5_400, status(true, false));
    assert_eq!(told().await, Some((true, Some(false))));
    look(6_400, status(true, false));
    look(7_400, status(true, true));
    assert_eq!(told().await, Some((false, Some(true))));
}

fn empty_rule_set(tag: &str) -> Event {
    Event::RuleSetFailed(RuleSetFailure {
        tag: tag.into(),
        category: RuleSetErrorKind::Http,
        error: "HTTP 404".into(),
        fallback: RuleSetFallback::Empty,
        next_attempt_ms: None,
        details: None,
    })
}

#[tokio::test]
async fn a_rule_set_without_content_holds_until_it_updates() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("ads.json");
    std::fs::write(&file, r#"{"version":3,"rules":[]}"#).unwrap();
    let mut b = Bench::start(json!({
        "nodes": [{"type": "direct", "name": "a"}],
        "rule_sets": [{"type": "local", "name": "ads", "format": "source", "path": file}],
        "final": "a",
    }))
    .await;
    b.inner().publish(empty_rule_set("ads"));
    assert_eq!(b.keys(), ["rule_set_empty:ads"]);
    assert_eq!(
        b.inner().attention_list()[0].level,
        AttentionLevel::NeedsAction
    );
    b.inner().publish(Event::RuleSetUpdated("ads".into()));
    assert!(b.keys().is_empty());
    // A rule set the configuration no longer has.
    b.inner().publish(empty_rule_set("gone"));
    assert!(b.keys().is_empty());
    assert_eq!(
        b.announced().await,
        [
            "raised rule_set_empty:ads",
            "resolved rule_set_empty:ads recovered",
            "raised rule_set_empty:gone",
            "resolved rule_set_empty:gone replaced"
        ]
    );
}

fn tailscale(state: &str) -> Event {
    let status: TailscaleStatusUpdate = serde_json::from_value(json!({
        "name": "ts",
        "state": state,
        "login_url": "https://login.example/a",
        "login_lapsed": state == "needs_login",
        "complete": true,
        "exit_node_off": false,
        "peers": [],
    }))
    .unwrap();
    Event::TailscaleStatus(status)
}

#[tokio::test]
async fn tailscale_needs_a_login_or_an_approval_until_it_runs() {
    let b = Bench::plain().await;
    assert_eq!(
        b.follow(&tailscale("needs_login")),
        ["raised tailscale_needs_login:ts"]
    );
    let item = b
        .inner()
        .attention()
        .lock()
        .table
        .get("tailscale_needs_login:ts")
        .cloned();
    let Some(AttentionKind::TailscaleNeedsLogin(t)) = item.map(|i| i.kind) else {
        panic!("no item");
    };
    assert_eq!(t.login_url.as_deref(), Some("https://login.example/a"));
    assert!(b.follow(&tailscale("starting")).is_empty());
    assert_eq!(
        b.follow(&tailscale("needs_approval")),
        [
            "resolved tailscale_needs_login:ts superseded",
            "raised tailscale_needs_approval:ts"
        ]
    );
    assert_eq!(
        b.follow(&tailscale("running")),
        ["resolved tailscale_needs_approval:ts recovered"]
    );
    // An endpoint the configuration does not have.
    let kind = AttentionKind::TailscaleNeedsLogin(AttentionTailscale {
        endpoint: "ts".into(),
        login_url: None,
    });
    assert_eq!(
        removed(&kind, &b.inner().snapshot.load()),
        Some(AttentionEnd::Replaced)
    );
}

/// Whoever adds an endpoint and does not log in is not asked to.
#[tokio::test]
async fn tailscale_never_logged_in_asks_for_nothing() {
    let b = Bench::plain().await;
    let Event::TailscaleStatus(mut status) = tailscale("needs_login") else {
        unreachable!()
    };
    status.login_lapsed = false;
    let never = Event::TailscaleStatus(status);
    assert!(b.follow(&never).is_empty());
    assert_eq!(
        b.follow(&tailscale("needs_login")),
        ["raised tailscale_needs_login:ts"]
    );
    // Its state directory is another one now.
    assert_eq!(
        b.follow(&never),
        ["resolved tailscale_needs_login:ts recovered"]
    );
}

#[tokio::test]
async fn a_managed_failure_holds_until_an_update_succeeds() {
    let mut b = Bench::plain().await;
    // Without a managed source there is no host to name: nothing.
    let failure = rivulet_control::types::ManagedFailure {
        category: RuleSetErrorKind::Http,
        error: "HTTP 500".into(),
        next_attempt_ms: 0,
        details: None,
    };
    assert!(b.follow(&Event::ManagedFailed(failure.clone())).is_empty());
    let kind = AttentionKind::ManagedFailed(AttentionManagedFailed {
        host: "provider.example".into(),
        category: failure.category,
        details: None,
    });
    {
        let inner = b.inner();
        let mut state = inner.attention().lock();
        let mut changes = Vec::new();
        raise(&mut state, kind.clone(), 0, 0, &mut changes);
        inner.attention_settle(state, changes);
    }
    assert_eq!(
        b.inner().attention().items()[0].level,
        AttentionLevel::NeedsAction
    );
    b.inner().attention_managed_updated();
    assert!(b.inner().attention().items().is_empty());
    assert_eq!(
        b.announced().await,
        [
            "raised managed_failed:provider.example",
            "resolved managed_failed:provider.example recovered"
        ]
    );
    // A configuration without the source.
    assert_eq!(
        removed(&kind, &b.inner().snapshot.load()),
        Some(AttentionEnd::Replaced)
    );
}

fn userinfo(expire_ms: u64, used: u64, total: u64) -> Option<UserInfo> {
    Some(UserInfo {
        upload: Some(0),
        download: Some(used),
        total: Some(total),
        expire: Some(expire_ms / 1_000),
    })
}

#[tokio::test]
async fn subscriptions_are_judged_on_update_and_as_time_passes() {
    let mut b = Bench::plain().await;
    let start = 1_000 * DAY;
    let infos = |info| {
        let followed = None;
        [("feed".to_string(), Provider { info, followed })].into()
    };
    // Expires in four days, half used.
    b.inner()
        .attention_providers(infos(userinfo(start + 4 * DAY, 50, 100)));
    assert!(b.keys().is_empty());
    // A day later, at the next query: three days left.
    b.at(DAY);
    assert_eq!(b.keys(), ["subscription_expiring:feed"]);
    assert_eq!(
        b.inner().attention_list()[0].level,
        AttentionLevel::NeedsAction
    );
    // An update says more traffic went.
    b.inner()
        .attention_providers(infos(userinfo(start + 4 * DAY, 95, 100)));
    b.at(4 * DAY);
    let mut keys = b.keys();
    keys.sort();
    assert_eq!(
        keys,
        ["subscription_expired:feed", "subscription_quota_low:feed"]
    );
    // Renewed.
    b.inner()
        .attention_providers(infos(userinfo(start + 40 * DAY, 0, 100)));
    assert!(b.keys().is_empty());
    let announced = b.announced().await;
    assert_eq!(
        announced,
        [
            "raised subscription_expiring:feed",
            "raised subscription_quota_low:feed",
            "resolved subscription_expiring:feed superseded",
            "raised subscription_expired:feed",
            "resolved subscription_expired:feed recovered",
            "resolved subscription_quota_low:feed recovered"
        ]
    );
    // Information gone, then the subscription.
    b.inner()
        .attention_providers(infos(userinfo(start, 100, 100)));
    b.inner().attention_providers(infos(None));
    b.inner()
        .attention_providers(infos(userinfo(start, 100, 100)));
    b.inner().attention_providers(BTreeMap::new());
    let ends: Vec<String> = b
        .announced()
        .await
        .into_iter()
        .filter(|a| a.starts_with("resolved"))
        .collect();
    assert_eq!(
        ends,
        [
            "resolved subscription_expired:feed no_samples",
            "resolved subscription_used_up:feed no_samples",
            "resolved subscription_expired:feed replaced",
            "resolved subscription_used_up:feed replaced"
        ]
    );
    drop(b.dir);
}

/// A node of a subscription that expired fails: the subscription is
/// what to tell, so the node's item ends and none holds for it, nor for an
/// automatic group of only such nodes.
#[tokio::test]
async fn an_expired_subscription_rules_its_nodes_out() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("nodes");
    std::fs::write(
        &source,
        "http://127.0.0.1:10001#HK\nhttp://127.0.0.1:10002#JP",
    )
    .unwrap();
    let mut registry = Registry::new();
    registry
        .register_outbound(rivulet_proto_http::HttpOutboundFactory)
        .unwrap();
    let mut options = EngineOptions::new(dir.path().join("state"), dir.path().join("cache"));
    let now = 1_000 * DAY;
    options.clock = Some(Clock(Arc::new(move || now)));
    options.rule_set_poll_interval = None;
    let config = json!({
        "nodes": [{"type": "direct", "name": "direct"}],
        "subscriptions": [{"type": "local", "name": "feed", "path": source}],
        "groups": [{"type": "urltest", "name": "auto", "members": [{"subscription": "feed"}]}],
        "final": "auto",
    });
    let engine = Engine::start(registry, options, &config.to_string())
        .await
        .unwrap();
    let inner = &engine.inner;
    let snapshot = inner.snapshot.load();
    let feed = Tag::new("feed").unwrap();
    let nodes: Vec<String> = snapshot.effective.subscription_nodes()[&feed]
        .iter()
        .map(|(t, _)| t.to_string())
        .collect();
    assert_eq!(nodes.len(), 2);
    let hk = Tag::new(&nodes[0]).unwrap();
    let hash = snapshot.routable(&hk).unwrap().hash;
    let dead = Dead::from([("feed".to_string(), Provider::default())]);
    assert!(ruled_out(&snapshot, &dead, hk.as_str(), false));
    assert!(ruled_out(&snapshot, &dead, "auto", true));
    assert!(!ruled_out(&snapshot, &Dead::new(), hk.as_str(), false));
    assert!(!ruled_out(&snapshot, &dead, "direct", false));
    // What a followed provider gave, not what the user added to it.
    let given = |nodes: &[&str]| {
        let followed = Some(nodes.iter().map(|n| Tag::new(n).unwrap()).collect());
        Dead::from([(
            "feed".to_string(),
            Provider {
                followed,
                ..Provider::default()
            },
        )])
    };
    assert!(ruled_out(&snapshot, &given(&["direct"]), "direct", false));
    assert!(!ruled_out(
        &snapshot,
        &given(&["direct"]),
        hk.as_str(),
        false
    ));
    assert!(!ruled_out(&snapshot, &given(&[hk.as_str()]), "auto", true));
    assert!(ruled_out(
        &snapshot,
        &given(&[&nodes[0], &nodes[1]]),
        "auto",
        true
    ));

    // The node's item holds, then the subscription turns out expired.
    {
        let mut state = inner.attention().lock();
        let mut changes = Vec::new();
        let kind = AttentionKind::NodeDown(rivulet_control::types::AttentionNodeDown {
            outbound: hk.to_string(),
            group: None,
            stage: rivulet_control::types::TimingStage::Connect,
            failures: 3,
            window_ms: 10_000,
        });
        raise(&mut state, kind, hash, now, &mut changes);
        inner.attention_settle(state, changes);
    }
    let feed = |info| {
        let followed = None;
        [("feed".to_string(), Provider { info, followed })].into()
    };
    let live = feed(userinfo(now + 30 * DAY, 0, 100));
    inner.attention_providers(live);
    let keys = |inner: &Inner| -> Vec<String> {
        inner.attention_list().into_iter().map(|i| i.key).collect()
    };
    assert_eq!(keys(inner), [format!("node_down:{hk}")]);
    let expired = feed(userinfo(now - DAY, 0, 100));
    let mut events = engine
        .events()
        .subscribe(&[EventKind::AttentionRaised, EventKind::AttentionResolved]);
    inner.attention_providers(expired);
    assert_eq!(keys(inner), ["subscription_expired:feed"]);
    let mut announced = Vec::new();
    while let Ok(Update::Event(notice)) =
        tokio::time::timeout(Duration::from_millis(50), events.recv()).await
    {
        announced.push(match notice.event {
            Event::AttentionRaised(i) => format!("raised {}", i.key),
            Event::AttentionResolved(r) => {
                format!("resolved {} {}", r.key, crate::logs::snake(r.ended))
            }
            other => panic!("{other:?}"),
        });
    }
    assert_eq!(
        announced,
        [
            "raised subscription_expired:feed".to_string(),
            format!("resolved node_down:{hk} superseded")
        ]
    );
}

/// A proxy node for the tests: dials like `direct`, but is a node.
#[derive(Debug)]
struct TestNode;

impl rivulet_core::component::SettingsFactory for TestNode {
    fn type_name(&self) -> &'static str {
        "test_node"
    }
    fn validate(
        &self,
        _: &serde_json::Value,
    ) -> Result<
        rivulet_core::component::ValidatedSettings,
        Vec<rivulet_core::component::SettingsError>,
    > {
        Ok(Box::new(()))
    }
    fn capabilities(
        &self,
        _: &rivulet_core::component::ValidatedSettings,
    ) -> rivulet_core::component::Capabilities {
        rivulet_core::component::Capabilities {
            tcp: true,
            udp: rivulet_core::component::UdpSupport::Native,
            multiplexed: false,
            requires_privilege: false,
        }
    }
    fn references(
        &self,
        _: &rivulet_core::component::ValidatedSettings,
    ) -> Vec<rivulet_core::component::ComponentRef> {
        Vec::new()
    }
}

impl rivulet_core::component::OutboundFactory for TestNode {
    fn build(
        &self,
        _: &rivulet_core::component::ValidatedSettings,
        ctx: rivulet_core::component::BuildContext,
    ) -> Result<Arc<dyn rivulet_core::component::Dialer>, rivulet_core::component::BuildError> {
        Ok(Arc::new(rivulet_transport::SystemDialer::from_context(
            &ctx,
            rivulet_transport::DialOptions::default(),
        )))
    }
}

fn outbound_finding(outbound: &str, states: &[InsightState]) -> InsightFinding {
    let mut f = finding(
        InsightCauseKind::Outbound,
        vec![evidence(
            "x.test",
            outbound,
            states,
            vec![slow(InsightStage::NodeRtt, 300.0, 100.0, None)],
            20,
            0.25,
        )],
    );
    f.states = states.to_vec();
    f.cause.as_mut().unwrap().outbound = Some(outbound.into());
    f
}

fn ended(mut f: InsightFinding, end: InsightEnd) -> Event {
    f.ended = Some(end);
    Event::InsightFindingEnded(f)
}

#[test]
fn a_chosen_node_that_is_slower_says_how() {
    let mut f = outbound_finding("hk", &[InsightState::Slower, InsightState::FailingMore]);
    let Some(AttentionKind::NodeSlow(n)) = told(&f, true) else {
        panic!("no item")
    };
    assert_eq!(n.states, [InsightState::Slower, InsightState::FailingMore]);
    assert_eq!(n.stage, Some(InsightStage::NodeRtt));
    assert_eq!((n.median_ms, n.reference_median_ms), (Some(300), Some(100)));
    assert_eq!((n.failure_rate, n.loss_rate), (Some(0.25), None));
    assert!(!n.unsure);
    f.cause.as_mut().unwrap().unsure = true;
    let Some(AttentionKind::NodeSlow(n)) = told(&f, true) else {
        panic!("no item")
    };
    assert!(n.unsure);
}

#[tokio::test]
async fn only_a_node_the_user_chose_is_told() {
    let dir = tempfile::tempdir().unwrap();
    let mut registry = Registry::new();
    registry.register_outbound(TestNode).unwrap();
    let options = EngineOptions::new(dir.path().join("state"), dir.path().join("cache"));
    let config = json!({
        "nodes": [
            {"type": "test_node", "name": "hk"}, {"type": "test_node", "name": "jp"},
            {"type": "test_node", "name": "sg"}, {"type": "test_node", "name": "us"},
            {"type": "test_node", "name": "kr"},
        ],
        "groups": [
            {"type": "selector", "name": "proxy", "members": ["hk", "jp"]},
            {"type": "fallback", "name": "auto", "members": ["sg", "us"]},
        ],
        "rules": [{"domain": "kr.test", "to": "kr"}],
        "final": "proxy",
    });
    let engine = Engine::start(registry, options, &config.to_string())
        .await
        .unwrap();
    let inner = &engine.inner;
    let snapshot = inner.snapshot.load();
    assert_eq!(chosen(&snapshot, "hk"), Some(Some("proxy".into())));
    // Not chosen in its group: the user's choice is another node.
    assert_eq!(chosen(&snapshot, "jp"), Some(None));
    // An automatic group picks it: the group replaces it.
    assert_eq!(chosen(&snapshot, "sg"), None);
    // Named by a rule.
    assert_eq!(chosen(&snapshot, "kr"), Some(None));
    // Not a node.
    assert_eq!(chosen(&snapshot, "proxy"), None);

    let keys = || -> Vec<String> { inner.attention_list().into_iter().map(|i| i.key).collect() };
    let hk = outbound_finding("hk", &SLOWER);
    let sg = outbound_finding("sg", &SLOWER);
    inner.publish(Event::InsightFindingStarted(sg));
    assert!(keys().is_empty());
    inner.publish(Event::InsightFindingStarted(hk.clone()));
    assert_eq!(keys(), ["node_slow:hk"]);
    let items = inner.attention().items();
    let AttentionKind::NodeSlow(n) = &items[0].kind else {
        panic!("{items:?}")
    };
    assert_eq!(n.group.as_deref(), Some("proxy"));
    // The user chooses another node: it is none of theirs any more.
    let (proxy, jp) = (Tag::new("proxy").unwrap(), Tag::new("jp").unwrap());
    inner.choose(proxy, Some(jp), None).unwrap();
    inner.publish(ended(hk, InsightEnd::Recovered));
    assert!(keys().is_empty());
    engine.shutdown();
}

fn local_failing() -> InsightFinding {
    let mut f = finding(
        InsightCauseKind::LocalNetwork,
        vec![evidence("x.test", "a", &FAILS, Vec::new(), 30, 0.5)],
    );
    f.states = FAILS.to_vec();
    f
}

/// An item goes on as long as its finding does, whatever that has become,
/// and says that all is well again only when the judgement does.
#[tokio::test]
async fn an_item_ends_with_the_finding_it_rests_on() {
    let mut b = Bench::plain().await;
    let mut dns = finding(
        InsightCauseKind::Dns,
        vec![evidence("router", "direct", &FAILS, Vec::new(), 12, 1.0)],
    );
    dns.states = FAILS.to_vec();
    b.inner().publish(Event::InsightFindingStarted(dns.clone()));
    assert_eq!(b.keys(), ["dns_failing:wifi"]);
    let mut elsewhere = dns.clone();
    elsewhere.network = "cafe".into();
    b.inner().publish(ended(elsewhere, InsightEnd::Recovered));
    assert_eq!(b.keys(), ["dns_failing:wifi"]);
    dns.states = SLOWER.to_vec();
    b.inner().publish(ended(dns.clone(), InsightEnd::Recovered));
    assert!(b.keys().is_empty());
    dns.states = FAILS.to_vec();
    b.inner().publish(Event::InsightFindingStarted(dns.clone()));
    b.inner().publish(ended(dns, InsightEnd::NoSamples));
    assert_eq!(
        b.announced().await,
        [
            "raised dns_failing:wifi",
            "resolved dns_failing:wifi recovered",
            "raised dns_failing:wifi",
            "resolved dns_failing:wifi no_samples",
        ]
    );
}

#[tokio::test]
async fn a_portal_goes_before_what_follows_from_it() {
    let mut b = Bench::plain().await;
    let path = b.inner().env.network.direct_path();
    path.system_captive(true, None);
    b.inner()
        .publish(Event::InsightFindingStarted(local_failing()));
    b.announced().await;
    assert!(!b.keys().iter().any(|k| k.starts_with("local")));
    // The portal is gone, the finding is not.
    path.system_captive(false, None);
    assert_eq!(b.keys(), ["local_network_failing:wifi"]);
    b.announced().await;
    let public = b.inner().attention().items().remove(0).public();
    assert_eq!(public.conclusion_level, ConclusionLevel::TellsWhy);
    assert!(public.buttons.is_empty());
    path.system_captive(true, None);
    assert!(!b.keys().iter().any(|k| k.starts_with("local")));
}

#[tokio::test]
async fn refused_flows_tell_why_only_when_they_keep_happening() {
    let mut b = Bench::plain().await;
    let refused = Event::RoutingProblem(RoutingProblem::FlowLimit { limit: 4 });
    assert!(follows(&refused));
    let at = |b: &Bench, ms: u64| {
        b.at(ms);
        b.follow(&refused)
    };
    // Once, and a run the gap broke: events only.
    assert!(at(&b, 0).is_empty());
    assert!(at(&b, 30_000).is_empty());
    assert!(at(&b, 30_000 + FLOW_GAP_MS + 1).is_empty());
    for ms in (1..10).map(|i| 30_000 + FLOW_GAP_MS + 1 + i * 30_000) {
        assert!(at(&b, ms).is_empty(), "{ms}");
    }
    // Every 30 seconds for 5 minutes since the run started.
    let start = 30_000 + FLOW_GAP_MS + 1;
    assert_eq!(at(&b, start + PERSIST_MS), ["raised flow_limit:flows"]);
    assert!(at(&b, start + PERSIST_MS + 10_000).is_empty());
    let items = b.inner().attention().items();
    assert_eq!(
        items[0].public().conclusion_level,
        ConclusionLevel::TellsWhy
    );
    // A minute without a refusal ends it without a word.
    b.at(start + PERSIST_MS + 10_000 + FLOW_GAP_MS - 1);
    assert_eq!(b.keys(), ["flow_limit:flows"]);
    b.at(start + PERSIST_MS + 10_000 + FLOW_GAP_MS + 1);
    assert!(b.keys().is_empty());
    assert_eq!(b.announced().await, ["resolved flow_limit:flows recovered"]);
    // The next refusal starts over.
    assert!(at(&b, start + PERSIST_MS + 20_000 + FLOW_GAP_MS).is_empty());
}

#[tokio::test]
async fn state_files_that_keep_failing_tell_why_and_end_when_they_stop() {
    let mut b = Bench::plain().await;
    let failed = |store| Event::StateProblem(StateProblem::save_failed(store, "disk full"));
    let unreadable = Event::StateProblem(StateProblem::unreadable(StateStore::Insight, "bad"));
    // Reading is another matter.
    assert!(!follows(&unreadable));
    assert!(b.follow(&unreadable).is_empty());
    let at = |b: &Bench, ms: u64, store| {
        b.at(ms);
        b.follow(&failed(store))
    };
    assert!(at(&b, 0, StateStore::Timeline).is_empty());
    assert!(at(&b, 4 * 60_000, StateStore::Insight).is_empty());
    assert_eq!(
        at(&b, PERSIST_MS, StateStore::Timeline),
        ["raised state_not_saved:state"]
    );
    let items = b.inner().attention().items();
    let AttentionKind::StateNotSaved(s) = &items[0].kind else {
        panic!("{items:?}")
    };
    assert_eq!(s.stores, [StateStore::Timeline, StateStore::Insight]);
    assert_eq!(
        items[0].public().conclusion_level,
        ConclusionLevel::TellsWhy
    );
    // Another file failing says so.
    assert_eq!(
        at(&b, PERSIST_MS + 60_000, StateStore::TrafficHistory),
        ["updated state_not_saved:state"]
    );
    // Ten minutes without a failure end it without a word.
    b.at(PERSIST_MS + 60_000 + STATE_GAP_MS + 1);
    assert!(b.keys().is_empty());
    assert_eq!(
        b.announced().await,
        ["resolved state_not_saved:state recovered"]
    );
    // A run starts over with its own files.
    let next = PERSIST_MS + 60_000 + STATE_GAP_MS + 2;
    assert!(at(&b, next, StateStore::Insight).is_empty());
    assert_eq!(
        at(&b, next + PERSIST_MS, StateStore::Insight),
        ["raised state_not_saved:state"]
    );
    let items = b.inner().attention().items();
    let AttentionKind::StateNotSaved(s) = &items[0].kind else {
        panic!("{items:?}")
    };
    assert_eq!(s.stores, [StateStore::Insight]);
}
