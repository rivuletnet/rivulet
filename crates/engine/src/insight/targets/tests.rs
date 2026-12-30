use super::*;
use crate::insight::{
    DIR, HOUR_MS, Sample, Transport,
    hours::{Table, load::sample},
    rollups::TargetLimits,
};
use rivulet_control::types::{FlowOriginKind, InsightOriginsQuery};

/// 2026-11-27 00:00:00 UTC.
const FRIDAY: u64 = 1_795_737_600_000;
/// UTC+8.
const EAST: i32 = 8 * 3600;
/// Friday 20:00 at UTC+8.
const NOW: u64 = FRIDAY + 12 * HOUR_MS;
const DAY_MS: u64 = 24 * HOUR_MS;
const LIMIT: usize = TargetLimits::DESKTOP.hour;

struct Fixture {
    dir: tempfile::TempDir,
    insight: Insight,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (insight, warning) = Insight::with_offset(dir.path(), false, Box::new(|_| EAST));
        assert_eq!(warning, None);
        std::fs::create_dir_all(dir.path().join(DIR)).unwrap();
        Fixture { dir, insight }
    }
    fn files(&self) -> std::path::PathBuf {
        self.dir.path().join(DIR)
    }
    fn save(&self, table: &Table) {
        assert!(hours::append(&self.files(), table).unwrap().is_none());
    }
    fn compact(&self) {
        let mut problems = Vec::new();
        hours::compact(
            &self.files(),
            NOW,
            EAST,
            TargetLimits::DESKTOP,
            &mut problems,
        )
        .unwrap();
        assert!(problems.is_empty(), "{problems:?}");
    }
    fn targets(&self, query: InsightTargetsQuery) -> InsightTargets {
        self.insight.targets(&query, NOW, &Vec::new).unwrap()
    }
}

/// The local hour `hours_ago` hours before [`NOW`]'s.
fn hour(hours_ago: i64) -> Table {
    Table::new(super::super::local_hour(NOW, EAST) - hours_ago, EAST)
}

/// A flow to `target` through `outbound`, `ms` in every stage.
fn to(network: &str, target: (FlowTargetKind, &str), outbound: &str, ms: f64) -> Sample {
    let mut s = sample(network, outbound, Transport::Tcp, ms);
    s.target = Some((target.0, Arc::from(target.1)));
    s
}

const SITE: FlowTargetKind = FlowTargetKind::Domain;

/// `n` flows to `site` through `outbound` on `network`, added to the
/// outbound rows and the target rows.
fn flows(t: &mut Table, network: &str, site: &str, outbound: &str, n: usize) {
    for _ in 0..n {
        let s = to(network, (SITE, site), outbound, 30.0);
        t.add_flow(&s);
        t.add_target(&s, LIMIT);
    }
}

fn keys(t: &InsightTargets) -> Vec<(&str, u64)> {
    t.targets
        .iter()
        .map(|t| (t.key.as_str(), t.counts.flows))
        .collect()
}

#[test]
fn targets_sum_up_by_bytes_with_the_rest_as_other() {
    let f = Fixture::new();
    let mut t = hour(2);
    flows(&mut t, "home", "google.com", "tokyo", 3);
    flows(&mut t, "home", "google.com", "direct", 1);
    flows(&mut t, "office", "github.com", "tokyo", 2);
    let s = to("home", (FlowTargetKind::Lan, "lan"), "direct", 5.0);
    t.add_target(&s, LIMIT);
    f.save(&t);
    // The running hour too.
    f.insight.record(
        &to("home", (SITE, "github.com"), "tokyo", 30.0),
        NOW - 60_000,
    );
    let all = f.targets(InsightTargetsQuery::default());
    assert_eq!((all.since_ms, all.until_ms), (NOW - DAY_MS, NOW));
    assert_eq!(
        keys(&all),
        [("google.com", 4), ("github.com", 3), ("lan", 1)]
    );
    assert_eq!(all.targets[0].counts.downloaded_bytes, 4 * 3_000_000);
    assert_eq!((all.other.as_ref(), all.outbounds.as_ref()), (None, None));
    let top = f.targets(InsightTargetsQuery {
        limit: Some(1),
        ..Default::default()
    });
    assert_eq!(keys(&top), [("google.com", 4)]);
    assert_eq!(top.other.as_ref().map(|o| o.flows), Some(4));
    let office_sites = f.targets(InsightTargetsQuery {
        network_id: Some("office".into()),
        kind: Some(SITE),
        ..Default::default()
    });
    assert_eq!(keys(&office_sites), [("github.com", 2)]);
    let lan = f.targets(InsightTargetsQuery {
        kind: Some(FlowTargetKind::Lan),
        ..Default::default()
    });
    assert_eq!(keys(&lan), [("lan", 1)]);
}

#[test]
fn one_target_by_outbound_with_its_stage() {
    let f = Fixture::new();
    let mut t = hour(3);
    // Through tokyo the node reaches the site in about 30 ms; one flow
    // fails there and one fails to reach the node.
    flows(&mut t, "home", "google.com", "tokyo", 8);
    let mut failed = to("home", (SITE, "google.com"), "tokyo", 30.0);
    failed.failed = Some(3);
    failed.values[4] = None;
    t.add_target(&failed, LIMIT);
    failed.failed = Some(1);
    t.add_target(&failed, LIMIT);
    // Directly, connecting takes 120 ms.
    let mut direct = to("home", (SITE, "google.com"), "direct", 120.0);
    direct.direct = true;
    t.add_target(&direct, LIMIT);
    flows(&mut t, "home", "github.com", "tokyo", 5);
    f.save(&t);
    // Renamed since.
    f.insight
        .renamed([("tokyo", Some("tokyo-2"))], NOW - HOUR_MS);
    let one = f.targets(InsightTargetsQuery {
        target: Some("google.com".into()),
        ..Default::default()
    });
    assert_eq!(keys(&one), [("google.com", 11)]);
    let outbounds = one.outbounds.unwrap();
    let names: Vec<_> = outbounds.iter().map(|o| o.outbound.as_deref()).collect();
    assert_eq!(names, [Some("tokyo-2"), Some("direct")]);
    let tokyo = &outbounds[0];
    assert_eq!((tokyo.counts.flows, tokyo.counts.failed), (10, 2));
    assert_eq!(tokyo.stage_failed, 1);
    // 1 failed of the 9 that reached the stage (8 timed, 1 failed).
    assert_eq!(tokyo.stage_failure_rate, Some(1.0 / 9.0));
    let stage = tokyo.stage.as_ref().unwrap();
    assert_eq!(stage.samples, 8);
    assert!((stage.median_ms - 30.0).abs() < 5.0, "{stage:?}");
    let direct = &outbounds[1];
    assert!((direct.stage.as_ref().unwrap().median_ms - 120.0).abs() < 20.0);
    assert_eq!(direct.stage_failure_rate, Some(0.0));
    // A target with nothing.
    let none = f.targets(InsightTargetsQuery {
        target: Some("example.org".into()),
        ..Default::default()
    });
    assert!(none.targets.is_empty());
    assert_eq!(none.outbounds, Some(vec![]));
}

#[test]
fn targets_read_hours_and_days_across_the_eight_days() {
    let f = Fixture::new();
    // Ten days back, merged into its local day.
    let mut old = hour(10 * 24);
    flows(&mut old, "home", "google.com", "tokyo", 5);
    f.save(&old);
    f.compact();
    let mut recent = hour(30);
    flows(&mut recent, "home", "google.com", "tokyo", 2);
    f.save(&recent);
    assert!(f.targets(InsightTargetsQuery::default()).targets.is_empty());
    let week = f.targets(InsightTargetsQuery {
        since_ms: Some(NOW - 7 * DAY_MS),
        ..Default::default()
    });
    assert_eq!(keys(&week), [("google.com", 2)]);
    let month = f.targets(InsightTargetsQuery {
        since_ms: Some(NOW - 30 * DAY_MS),
        target: Some("google.com".into()),
        ..Default::default()
    });
    assert_eq!(keys(&month), [("google.com", 7)]);
    assert_eq!(
        month.outbounds.unwrap()[0].stage.as_ref().unwrap().samples,
        7
    );
    let e = f
        .insight
        .targets(
            &InsightTargetsQuery {
                since_ms: Some(NOW - 36 * DAY_MS),
                ..Default::default()
            },
            NOW,
            &Vec::new,
        )
        .unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
}

#[test]
fn open_flows_count_until_they_end_and_then_once() {
    let f = Fixture::new();
    f.insight.set_origins(true);
    let mut download = to("home", (SITE, "video.com"), "tokyo", 30.0);
    download.origin = Some((FlowOriginKind::App, Arc::from("player")));
    let mut own = to("home", (SITE, "sub.example"), "direct", 10.0);
    own.origin = Some((FlowOriginKind::Rivulet, Arc::from("subscription")));
    own.kernel = true;
    // An hour ago, one flow of the player ended.
    let mut t = hour(1);
    t.add_origin(&download);
    t.add_target(&download, LIMIT);
    f.save(&t);
    let open = std::sync::Mutex::new(vec![download.clone(), own.clone()]);
    let now_open = || open.lock().unwrap().clone();
    let read = || {
        let targets = f
            .insight
            .targets(&InsightTargetsQuery::default(), NOW, &now_open)
            .unwrap();
        let origins = f
            .insight
            .origins(&InsightOriginsQuery::default(), NOW, &now_open)
            .unwrap();
        let origins: Vec<_> = origins
            .origins
            .iter()
            .map(|o| (o.key.clone(), o.counts.flows, o.counts.downloaded_bytes))
            .collect();
        (
            keys(&targets)
                .iter()
                .map(|(k, n)| (k.to_string(), *n))
                .collect::<Vec<_>>(),
            origins,
        )
    };
    let both = |player: u64| {
        (
            vec![("video.com".to_string(), player)],
            vec![
                ("player".to_string(), player, player * 3_000_000),
                ("subscription".to_string(), 1, 3_000_000),
            ],
        )
    };
    // Open: counted with what it moved so far; the kernel's own among the
    // origins only.
    assert_eq!(read(), both(2));
    let one = f
        .insight
        .targets(
            &InsightTargetsQuery {
                target: Some("video.com".into()),
                ..Default::default()
            },
            NOW,
            &now_open,
        )
        .unwrap();
    let outbounds = one.outbounds.unwrap();
    assert_eq!(outbounds[0].outbound.as_deref(), Some("tokyo"));
    assert_eq!(outbounds[0].counts.flows, 2);
    assert_eq!(outbounds[0].stage.as_ref().unwrap().samples, 2);
    // A period that ended before now leaves them out.
    let before = f
        .insight
        .targets(
            &InsightTargetsQuery {
                until_ms: Some(NOW - 1),
                ..Default::default()
            },
            NOW,
            &now_open,
        )
        .unwrap();
    assert_eq!(keys(&before), [("video.com", 1)]);
    // Once they end they count in the running hour, once.
    open.lock().unwrap().clear();
    f.insight.record(&download, NOW - 1000);
    f.insight.record(&own, NOW - 1000);
    assert_eq!(read(), both(2));
    // Platforms that cannot tell origins still count open flows by target.
    f.insight.set_origins(false);
    open.lock().unwrap().push(download.clone());
    assert_eq!(read().0, [("video.com".to_string(), 3)]);
}

#[test]
fn an_end_during_the_open_snapshot_counts_exactly_once() {
    use std::{sync::Barrier, thread};
    let f = Fixture::new();
    let now = NOW + 10;
    let sample = to("home", (SITE, "video.com"), "tokyo", 30.0);
    let captured = Barrier::new(2);
    let ending = Barrier::new(2);
    thread::scope(|scope| {
        let end = scope.spawn(|| {
            captured.wait();
            let recording_locked = f.insight.state.try_lock().is_err();
            ending.wait();
            assert!(recording_locked);
            f.insight.record(&sample, now);
        });
        let result = f
            .insight
            .targets(&InsightTargetsQuery::default(), now, &|| {
                let snapshot = vec![sample.clone()];
                captured.wait();
                ending.wait();
                snapshot
            })
            .unwrap();
        assert_eq!(keys(&result), [("video.com", 1)]);
        end.join().unwrap();
    });
    let result = f
        .insight
        .targets(&InsightTargetsQuery::default(), now, &Vec::new)
        .unwrap();
    assert_eq!(keys(&result), [("video.com", 1)]);
}
