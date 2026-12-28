use super::*;
use crate::insight::{
    DIR, Sample, Transport,
    hours::{Table, load::sample},
};
use rivulet_control::types::{FlowTargetKind, InsightFailures};

/// 2026-11-27 00:00:00 UTC.
const FRIDAY: u64 = 1_795_737_600_000;
/// UTC+8.
const EAST: i32 = 8 * 3600;
/// Friday 20:00 at UTC+8.
const NOW: u64 = FRIDAY + 12 * HOUR_MS;
const DAY_MS: u64 = 24 * HOUR_MS;

struct Fixture {
    dir: tempfile::TempDir,
    insight: Insight,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (insight, warning) = Insight::with_offset(dir.path(), false, Box::new(|_| EAST));
        assert_eq!(warning, None);
        insight.set_origins(true);
        std::fs::create_dir_all(dir.path().join(DIR)).unwrap();
        Fixture { dir, insight }
    }
    fn files(&self) -> std::path::PathBuf {
        self.dir.path().join(DIR)
    }
    fn save(&self, table: &Table) {
        assert!(hours::append(&self.files(), table).unwrap().is_none());
    }
    fn apps(&self, query: InsightAppsQuery) -> InsightApps {
        self.insight.apps(&query, NOW, &Vec::new).unwrap()
    }
}

/// The local hour `hours_ago` hours before [`NOW`]'s.
fn hour(hours_ago: i64) -> Table {
    Table::new(super::super::local_hour(NOW, EAST) - hours_ago, EAST)
}

/// A flow of `app`, or of a system process not found.
fn flow(network: &str, app: Option<&str>, failed: Option<u8>) -> Sample {
    let origin = match app {
        Some(app) => (FlowOriginKind::App, app),
        None => (FlowOriginKind::System, "unknown"),
    };
    of(network, origin, failed)
}

/// A flow of `origin`.
fn of(network: &str, (kind, key): (FlowOriginKind, &str), failed: Option<u8>) -> Sample {
    let mut s = sample(network, "a", Transport::Tcp, 30.0);
    s.origin = Some((kind, Arc::from(key)));
    s.kernel = kind == FlowOriginKind::Rivulet;
    s.failed = failed;
    s
}

/// `n` flows of `app` on `network`, `failed` of them failing to connect.
fn flows(t: &mut Table, network: &str, app: Option<&str>, n: usize, failed: usize) {
    for i in 0..n {
        t.add_origin(&flow(network, app, (i < failed).then_some(1)));
    }
}

/// `n` flows of `origin` on `network`, `failed` of them failing to
/// connect.
fn origin_flows(
    t: &mut Table,
    network: &str,
    origin: (FlowOriginKind, &str),
    n: usize,
    failed: usize,
) {
    for i in 0..n {
        t.add_origin(&of(network, origin, (i < failed).then_some(1)));
    }
}

#[test]
fn apps_sum_up_by_bytes_with_the_unknown_apart() {
    let f = Fixture::new();
    let mut t = hour(2);
    flows(&mut t, "home", Some("com.apple.Safari"), 3, 1);
    flows(&mut t, "office", Some("com.apple.Safari"), 1, 0);
    flows(&mut t, "home", Some("curl"), 1, 0);
    flows(&mut t, "home", None, 2, 0);
    f.save(&t);
    // The running hour too.
    f.insight
        .record(&flow("home", Some("curl"), None), NOW - 60_000);
    f.insight
        .record(&flow("home", Some("curl"), None), NOW - 60_000);
    f.insight
        .record(&flow("home", Some("curl"), None), NOW - 60_000);
    f.insight
        .record(&flow("home", Some("curl"), None), NOW - 60_000);

    let all = f.apps(InsightAppsQuery::default());
    assert!(all.supported && all.reason.is_none());
    assert_eq!(all.until_ms, NOW);
    assert_eq!(all.since_ms, NOW - DAY_MS);
    let names: Vec<&str> = all.apps.iter().map(|a| a.app.as_str()).collect();
    assert_eq!(names, ["curl", "com.apple.Safari"]);
    let safari = &all.apps[1];
    assert_eq!((safari.counts.flows, safari.counts.failed), (4, 1));
    assert_eq!(
        safari.counts.failures,
        [InsightFailures {
            stage: rivulet_control::types::TimingStage::Connect,
            flows: 1
        }]
    );
    assert_eq!(safari.counts.uploaded_bytes, 4 * 20_000);
    assert_eq!(all.unknown.flows, 2);
    assert_eq!(all.other, None);
    assert!(safari.failing_more.is_empty());

    let office = f.apps(InsightAppsQuery {
        network: Some("office".into()),
        ..InsightAppsQuery::default()
    });
    assert_eq!(office.apps.len(), 1);
    assert_eq!(office.apps[0].counts.flows, 1);
    assert_eq!(office.unknown.flows, 0);
}

#[test]
fn the_period_reads_hours_and_days_in_it() {
    let f = Fixture::new();
    // Ten days back, merged into its local day.
    let mut old = hour(10 * 24);
    flows(&mut old, "home", Some("x"), 5, 0);
    f.save(&old);
    let mut problems = Vec::new();
    hours::compact(
        &f.files(),
        NOW,
        EAST,
        crate::insight::rollups::TargetLimits::DESKTOP,
        &mut problems,
    )
    .unwrap();
    assert!(problems.is_empty());
    let mut recent = hour(30);
    flows(&mut recent, "home", Some("x"), 2, 0);
    f.save(&recent);
    // The default 24 hours miss both.
    assert!(f.apps(InsightAppsQuery::default()).apps.is_empty());
    let week = f.apps(InsightAppsQuery {
        since_ms: Some(NOW - 7 * DAY_MS),
        ..InsightAppsQuery::default()
    });
    assert_eq!(week.apps[0].counts.flows, 2);
    let month = f.apps(InsightAppsQuery {
        since_ms: Some(NOW - 30 * DAY_MS),
        ..InsightAppsQuery::default()
    });
    assert_eq!(month.apps[0].counts.flows, 7);
    assert!(month.series.is_none());
    let query = InsightAppsQuery {
        app: Some("x".into()),
        since_ms: Some(NOW - 30 * DAY_MS),
        ..Default::default()
    };
    let report = f.apps(query.clone());
    assert_eq!(report.apps, month.apps);
    let series = report.series.unwrap();
    assert_eq!(series.len(), 2);
    assert!(series[0].daily);
    assert!(!series[1].daily);
    assert_eq!(series[1].start_ms, NOW - 30 * HOUR_MS);
    assert_eq!(series[0].counts.flows, 5);
    assert_eq!(series[1].counts.flows, 2);
    let elsewhere = f.apps(InsightAppsQuery {
        network: Some("campus".into()),
        ..query
    });
    assert_eq!(elsewhere.series, Some(vec![]));
    for (since, until) in [(NOW, NOW - 1), (NOW - 36 * DAY_MS, NOW)] {
        let e = f
            .insight
            .apps(
                &InsightAppsQuery {
                    app: None,
                    network: None,
                    since_ms: Some(since),
                    until_ms: Some(until),
                },
                NOW,
                &Vec::new,
            )
            .unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
    }
}

#[test]
fn an_app_fails_more_by_the_rule_of_failing_more_against_the_other_apps() {
    let f = Fixture::new();
    let mut t = hour(1);
    // 10 of 40 against 1 of 101 (unknown ones among them).
    flows(&mut t, "home", Some("bad"), 40, 10);
    flows(&mut t, "home", Some("good"), 81, 1);
    flows(&mut t, "home", None, 20, 0);
    // Elsewhere it does fine.
    flows(&mut t, "office", Some("bad"), 40, 0);
    flows(&mut t, "office", Some("good"), 40, 0);
    f.save(&t);
    let apps = f.apps(InsightAppsQuery::default());
    let bad = apps.apps.iter().find(|a| a.app == "bad").unwrap();
    assert_eq!(
        bad.failing_more,
        [InsightAppFailingMore {
            network: "home".into(),
            failed: 10,
            flows: 40,
            others_failed: 1,
            others_flows: 101,
        }]
    );
    let good = apps.apps.iter().find(|a| a.app == "good").unwrap();
    assert!(good.failing_more.is_empty());

    // Four failures are not enough.
    let f = Fixture::new();
    let mut t = hour(1);
    flows(&mut t, "home", Some("bad"), 20, 4);
    flows(&mut t, "home", Some("good"), 100, 0);
    f.save(&t);
    let apps = f.apps(InsightAppsQuery::default());
    assert!(apps.apps.iter().all(|a| a.failing_more.is_empty()));

    // Nothing to compare with: fewer than 20 flows of other apps.
    let f = Fixture::new();
    let mut t = hour(1);
    flows(&mut t, "home", Some("bad"), 40, 20);
    flows(&mut t, "home", Some("good"), 19, 0);
    f.save(&t);
    let apps = f.apps(InsightAppsQuery::default());
    assert!(apps.apps.iter().all(|a| a.failing_more.is_empty()));
}

/// A browser whose pages all open does not fail for the advertisements that
/// do not, however often it tries those; one that reaches nothing does.
#[test]
fn an_app_that_reaches_its_sites_does_not_fail_more() {
    let failing = |opened: usize| {
        let f = Fixture::new();
        let mut t = hour(1);
        flows(&mut t, "home", Some("other"), 40, 0);
        let mut visit = |site: String, failed: bool| {
            let mut s = flow("home", Some("browser"), failed.then_some(3));
            s.target = Some((FlowTargetKind::Domain, Arc::from(site)));
            s.down = u64::from(!failed);
            t.add_origin(&s);
            t.add_visit(&s, usize::MAX);
        };
        for i in 0..30 {
            visit(format!("ads{}.test", i % 3), true);
        }
        for i in 0..opened {
            visit(format!("site{i}.test"), false);
        }
        f.save(&t);
        let apps = f.apps(InsightAppsQuery::default());
        let browser = apps.apps.iter().find(|a| a.app == "browser").unwrap();
        !browser.failing_more.is_empty()
    };
    assert!(!failing(8));
    assert!(failing(0));
}

#[test]
fn apps_beyond_an_hours_rows_and_dropped_flows_are_told() {
    let f = Fixture::new();
    let mut t = hour(1);
    for i in 0..crate::insight::rollups::ORIGIN_ROWS + 2 {
        flows(&mut t, "home", Some(&format!("app{i:02}")), 1, 0);
    }
    t.dropped = 1;
    f.save(&t);
    let apps = f.apps(InsightAppsQuery::default());
    assert_eq!(apps.apps.len(), crate::insight::rollups::ORIGIN_ROWS);
    assert_eq!(apps.other.as_ref().map(|o| o.flows), Some(2));
    assert!(apps.incomplete);
}

#[test]
fn platforms_that_cannot_tell_apps_say_so() {
    let f = Fixture::new();
    f.insight.set_origins(false);
    let apps = f.apps(InsightAppsQuery::default());
    assert!(!apps.supported);
    assert_eq!(apps.reason.as_deref(), Some("process_platform_unsupported"));
    assert!(apps.apps.is_empty());
}

fn origins(f: &Fixture, query: InsightOriginsQuery) -> InsightOrigins {
    f.insight.origins(&query, NOW, &Vec::new).unwrap()
}

fn listed(o: &InsightOrigins) -> Vec<(FlowOriginKind, &str, u64)> {
    o.origins
        .iter()
        .map(|o| (o.kind, o.key.as_str(), o.counts.flows))
        .collect()
}

#[test]
fn origins_of_every_kind_sum_up_by_bytes_with_the_rest_apart() {
    let f = Fixture::new();
    let mut t = hour(2);
    origin_flows(
        &mut t,
        "home",
        (FlowOriginKind::App, "com.apple.Safari"),
        4,
        0,
    );
    origin_flows(
        &mut t,
        "home",
        (FlowOriginKind::System, "mDNSResponder"),
        3,
        0,
    );
    origin_flows(
        &mut t,
        "home",
        (FlowOriginKind::Device, "192.168.1.5"),
        2,
        0,
    );
    origin_flows(
        &mut t,
        "office",
        (FlowOriginKind::Device, "192.168.1.5"),
        2,
        0,
    );
    origin_flows(
        &mut t,
        "home",
        (FlowOriginKind::Rivulet, "subscriptions"),
        1,
        0,
    );
    f.save(&t);
    let all = origins(&f, InsightOriginsQuery::default());
    assert!(all.supported);
    assert_eq!(
        listed(&all),
        [
            (FlowOriginKind::App, "com.apple.Safari", 4),
            (FlowOriginKind::Device, "192.168.1.5", 4),
            (FlowOriginKind::System, "mDNSResponder", 3),
            (FlowOriginKind::Rivulet, "subscriptions", 1),
        ]
    );
    assert_eq!(all.other, None);
    let top = origins(
        &f,
        InsightOriginsQuery {
            limit: Some(2),
            ..Default::default()
        },
    );
    assert_eq!(top.origins.len(), 2);
    assert_eq!(top.other.as_ref().map(|o| o.flows), Some(4));
    let home_devices = origins(
        &f,
        InsightOriginsQuery {
            network_id: Some("home".into()),
            kind: Some(FlowOriginKind::Device),
            ..Default::default()
        },
    );
    assert_eq!(
        listed(&home_devices),
        [(FlowOriginKind::Device, "192.168.1.5", 2)]
    );
    // Origins beyond an hour's rows count in the other of their kind.
    let mut t = hour(1);
    for i in 0..crate::insight::rollups::ORIGIN_ROWS + 1 {
        origin_flows(
            &mut t,
            "home",
            (FlowOriginKind::Device, &format!("10.0.0.{i}")),
            1,
            0,
        );
    }
    f.save(&t);
    let devices = origins(
        &f,
        InsightOriginsQuery {
            kind: Some(FlowOriginKind::Device),
            limit: Some(1000),
            ..Default::default()
        },
    );
    assert_eq!(
        devices.origins.len(),
        1 + crate::insight::rollups::ORIGIN_ROWS
    );
    assert_eq!(devices.other.as_ref().map(|o| o.flows), Some(1));
    let apps = origins(
        &f,
        InsightOriginsQuery {
            kind: Some(FlowOriginKind::App),
            ..Default::default()
        },
    );
    assert_eq!(apps.other, None);
}

#[test]
fn any_origin_fails_more_against_the_rest_but_the_kernels_own() {
    let f = Fixture::new();
    let mut t = hour(1);
    // 10 of 40 against 1 of 101.
    origin_flows(&mut t, "home", (FlowOriginKind::Device, "10.0.0.2"), 40, 10);
    origin_flows(&mut t, "home", (FlowOriginKind::App, "good"), 81, 1);
    origin_flows(&mut t, "home", (FlowOriginKind::System, "unknown"), 20, 0);
    // The kernel's own failures neither count against the others nor
    // make the baseline.
    origin_flows(
        &mut t,
        "home",
        (FlowOriginKind::Rivulet, "subscriptions"),
        100,
        100,
    );
    f.save(&t);
    let all = origins(&f, InsightOriginsQuery::default());
    let find = |key: &str| all.origins.iter().find(|o| o.key == key).unwrap();
    assert_eq!(
        find("10.0.0.2").failing_more,
        [InsightAppFailingMore {
            network: "home".into(),
            failed: 10,
            flows: 40,
            others_failed: 1,
            others_flows: 101,
        }]
    );
    assert!(find("good").failing_more.is_empty());
    // Flows of no known process are of several: nothing is said of them.
    let f_unknown = Fixture::new();
    let mut t = hour(1);
    origin_flows(&mut t, "home", (FlowOriginKind::System, "unknown"), 40, 40);
    origin_flows(&mut t, "home", (FlowOriginKind::System, "launchd"), 40, 40);
    origin_flows(&mut t, "home", (FlowOriginKind::App, "good"), 400, 0);
    f_unknown.save(&t);
    let mixed = origins(&f_unknown, InsightOriginsQuery::default());
    for origin in &mixed.origins {
        assert_eq!(origin.failing_more.is_empty(), origin.key != "launchd");
    }
    // The kernel's own against every other flow there.
    assert_eq!(
        find("subscriptions").failing_more,
        [InsightAppFailingMore {
            network: "home".into(),
            failed: 100,
            flows: 100,
            others_failed: 11,
            others_flows: 141,
        }]
    );
    // insight.apps: the device and the system process are its unknown
    // flows, the kernel's own are not counted.
    let apps = f.apps(InsightAppsQuery::default());
    assert_eq!(apps.apps.len(), 1);
    assert_eq!((apps.unknown.flows, apps.unknown.failed), (60, 10));
    assert_eq!(apps.other, None);
}

#[test]
fn platforms_that_cannot_tell_origins_say_so() {
    let f = Fixture::new();
    f.insight.set_origins(false);
    let o = origins(&f, InsightOriginsQuery::default());
    assert!(!o.supported);
    assert_eq!(o.reason.as_deref(), Some("process_platform_unsupported"));
    assert!(o.origins.is_empty());
}
