use super::*;
use rivulet_control::types::{
    InsightExportCursor, InsightHistoryQuery, InsightStage, InsightSubjectKind,
};
use std::sync::atomic::{AtomicI32, Ordering};

mod storage;

/// 2026-11-27 00:00:00 UTC, a Friday.
const FRIDAY: u64 = 1_795_737_600_000;
const MINUTE: u64 = 60_000;
const DAY: u64 = 24 * HOUR_MS;

struct Fixture {
    dir: tempfile::TempDir,
    offset: Arc<AtomicI32>,
    insight: Insight,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let offset = Arc::new(AtomicI32::new(0));
        let insight = Self::open(dir.path(), &offset);
        Fixture {
            dir,
            offset,
            insight,
        }
    }
    fn open(dir: &Path, offset: &Arc<AtomicI32>) -> Insight {
        let source = offset.clone();
        let (insight, warning) = Insight::with_offset(
            dir,
            false,
            Box::new(move |_| source.load(Ordering::Relaxed)),
        );
        assert_eq!(warning, None);
        insight
    }
    /// The same state directory opened again, as after a restart.
    fn reopen(&mut self) {
        self.insight = Self::open(self.dir.path(), &self.offset);
    }
    fn files(&self) -> PathBuf {
        self.dir.path().join(DIR)
    }
    /// Records and saves like the engine: the writer runs after a change.
    fn record(&self, sample: &Sample, at: u64) {
        self.insight.record(sample, at);
        self.insight.flush(at).unwrap();
    }
    fn services(&self, at: u64) -> rivulet_control::types::InsightServices {
        self.insight.services(Some("net".into()), None, at).unwrap()
    }
}

fn key(network: &str, service: &str, outbound: &str) -> Key {
    Key {
        network: Arc::from(network),
        subject: Subject::Domain(Arc::from(service)),
        outbound: Some(Arc::from(outbound)),
        family: Family::V4,
        transport: Transport::Tcp,
    }
}

fn sample(service: &str, outbound: &str, connect_ms: f64) -> Sample {
    Sample {
        group: None,
        key: key("net", service, outbound),
        values: [
            None,
            Some(connect_ms),
            None,
            Some(connect_ms),
            None,
            Some(connect_ms * 3.0),
        ],
        failed: None,
        up: 100,
        down: 1000,
        origin: None,
        target: None,
        direct: false,
        kernel: false,
        processing_ms: None,
    }
}

fn stage(
    row: &rivulet_control::types::InsightRow,
    stage: InsightStage,
) -> &rivulet_control::types::InsightStageSummary {
    row.stages.iter().find(|s| s.stage == stage).unwrap()
}

#[test]
fn flows_count_per_aggregate_with_failures_by_stage() {
    let f = Fixture::new();
    let at = FRIDAY + 10 * MINUTE;
    f.insight.record(&sample("youtube", "tokyo", 40.0), at);
    f.insight.record(&sample("youtube", "tokyo", 60.0), at + 1);
    let mut failed = sample("youtube", "tokyo", 50.0);
    failed.values = [Some(3.0), Some(50.0), None, None, None, None];
    failed.failed = Some(2);
    f.insight.record(&failed, at + 2);
    f.insight.record(&sample("youtube", "osaka", 80.0), at + 3);
    let mut other_network = sample("youtube", "tokyo", 10.0);
    other_network.key.network = Arc::from("elsewhere");
    f.insight.record(&other_network, at + 4);
    let services = f.services(at + 5);
    assert_eq!(services.since_ms, FRIDAY);
    assert_eq!(services.rows.len(), 2);
    let tokyo = services
        .rows
        .iter()
        .find(|r| r.key.outbound.as_deref() == Some("tokyo"))
        .unwrap();
    assert_eq!(tokyo.key.kind, InsightSubjectKind::Domain);
    assert_eq!((tokyo.counts.flows, tokyo.counts.failed), (3, 1));
    assert_eq!(tokyo.counts.failures[0].stage, TimingStage::Tls);
    assert!((tokyo.failure_rate - 1.0 / 3.0).abs() < 1e-9);
    assert_eq!(tokyo.counts.downloaded_bytes, 3000);
    let connect = stage(tokyo, InsightStage::Connect);
    assert_eq!(connect.samples, 3);
    assert!((40.0..63.0).contains(&connect.median_ms), "{connect:?}");
    assert_eq!(stage(tokyo, InsightStage::Resolve).samples, 1);
    assert_eq!(stage(tokyo, InsightStage::FirstDownload).samples, 2);
    assert_eq!(connect.reference, None);
    // Another network's flows are its own.
    let elsewhere = f
        .insight
        .services(None, Some("elsewhere".into()), at + 5)
        .unwrap();
    assert_eq!(elsewhere.rows.len(), 1);
}

#[test]
fn the_last_fifteen_minutes_count() {
    let f = Fixture::new();
    for minutes in [0, 6, 11, 16] {
        f.record(&sample("youtube", "tokyo", 40.0), FRIDAY + minutes * MINUTE);
    }
    // At 00:17 the intervals of 00:05, 00:10 and 00:15 count.
    let services = f.services(FRIDAY + 17 * MINUTE);
    assert_eq!(services.since_ms, FRIDAY + 5 * MINUTE);
    assert_eq!(services.rows[0].counts.flows, 3);
}

#[test]
fn a_saved_interval_keeps_fifty_aggregates_per_network() {
    let f = Fixture::new();
    let at = FRIDAY + MINUTE;
    // 60 services, service i with i + 1 flows.
    for i in 0..60u64 {
        for n in 0..=i {
            f.insight
                .record(&sample(&format!("s{i:02}"), "tokyo", 30.0), at + n);
        }
    }
    let mut other = sample("x", "tokyo", 30.0);
    other.key.network = Arc::from("elsewhere");
    f.insight.record(&other, at);
    f.insight
        .record(&sample("s00", "tokyo", 30.0), at + SLOT_MS);
    f.insight.flush(at + SLOT_MS).unwrap();
    let bytes = store::read_slots(&f.files(), FRIDAY / HOUR_MS).unwrap();
    let mut saved = Vec::new();
    store::visit_slots(codec::Reader::new(&bytes), &mut |start, key, stats| {
        assert_eq!(start, FRIDAY);
        saved.push((key, store::decode_stats(stats)?));
        Ok(())
    })
    .unwrap();
    let ours: Vec<_> = saved.iter().filter(|(k, _)| &*k.network == "net").collect();
    assert_eq!(ours.len(), SLOT_TOP + 1);
    let (_, rest) = ours
        .iter()
        .find(|(k, _)| k.subject == Subject::Other)
        .unwrap();
    // The ten smallest: 1 + 2 + ... + 10 flows.
    assert_eq!(rest.flows, 55);
    assert_eq!(rest.stages.get(1).unwrap().total(), 55);
    assert!(
        ours.iter()
            .any(|(k, _)| k.subject == Subject::Domain(Arc::from("s10")))
    );
    assert!(
        !ours
            .iter()
            .any(|(k, _)| k.subject == Subject::Domain(Arc::from("s09")))
    );
    assert_eq!(
        saved
            .iter()
            .filter(|(k, _)| &*k.network == "elsewhere")
            .count(),
        1
    );
}

#[test]
fn the_running_interval_holds_a_bounded_number_of_aggregates() {
    let f = Fixture::new();
    for i in 0..SLOT_KEYS + 30 {
        f.insight
            .record(&sample(&format!("s{i}"), "tokyo", 30.0), FRIDAY + 1);
    }
    let services = f.services(FRIDAY + 2);
    assert_eq!(services.rows.len(), SLOT_KEYS + 1);
    let other = services
        .rows
        .iter()
        .find(|r| r.key.kind == InsightSubjectKind::Other)
        .unwrap();
    assert_eq!(other.counts.flows, 30);
    assert_eq!(other.key.outbound, None);
}

#[test]
fn intervals_roll_over_48_hours() {
    let f = Fixture::new();
    f.record(&sample("youtube", "tokyo", 40.0), FRIDAY + MINUTE);
    f.record(&sample("youtube", "tokyo", 40.0), FRIDAY + 20 * HOUR_MS);
    let history = |at: u64| {
        f.insight
            .history(
                &InsightHistoryQuery {
                    service: Some("youtube".into()),
                    ..InsightHistoryQuery::default()
                },
                Some("net".into()),
                at,
            )
            .unwrap()
    };
    let points = |at| -> Vec<u64> {
        history(at)
            .series
            .iter()
            .flat_map(|s| s.points.iter().map(|p| p.start_ms - FRIDAY))
            .collect()
    };
    assert_eq!(points(FRIDAY + 21 * HOUR_MS), [0, 20 * HOUR_MS]);
    // 48 hours later the first one is gone from the answer, and its hour
    // from the disk once all of the hour is that old.
    assert_eq!(points(FRIDAY + 48 * HOUR_MS + 10 * MINUTE), [20 * HOUR_MS]);
    let later = FRIDAY + 49 * HOUR_MS + 10 * MINUTE;
    f.record(&sample("youtube", "tokyo", 40.0), later);
    f.record(&sample("youtube", "tokyo", 40.0), later + SLOT_MS);
    assert!(
        !store::slot_hours(&f.files())
            .unwrap()
            .contains(&(FRIDAY / HOUR_MS))
    );
    // A service needs no outbound, and both narrow to one series.
    let both = f
        .insight
        .history(
            &InsightHistoryQuery {
                service: Some("youtube".into()),
                outbound: Some("tokyo".into()),
                ..InsightHistoryQuery::default()
            },
            Some("net".into()),
            later,
        )
        .unwrap();
    assert_eq!(both.series.len(), 1);
    assert_eq!(both.series[0].outbound, None);
    assert!(
        f.insight
            .history(&InsightHistoryQuery::default(), Some("net".into()), later)
            .is_err()
    );
}

#[test]
fn history_splits_a_service_by_outbound() {
    let f = Fixture::new();
    f.record(&sample("youtube", "tokyo", 40.0), FRIDAY + MINUTE);
    f.record(&sample("youtube", "osaka", 90.0), FRIDAY + MINUTE);
    f.record(&sample("github", "tokyo", 90.0), FRIDAY + 6 * MINUTE);
    let history = f
        .insight
        .history(
            &InsightHistoryQuery {
                service: Some("youtube".into()),
                ..InsightHistoryQuery::default()
            },
            Some("net".into()),
            FRIDAY + 7 * MINUTE,
        )
        .unwrap();
    let outbounds: Vec<_> = history
        .series
        .iter()
        .map(|s| s.outbound.as_deref().unwrap())
        .collect();
    assert_eq!(outbounds, ["osaka", "tokyo"]);
    let tokyo = f
        .insight
        .history(
            &InsightHistoryQuery {
                outbound: Some("tokyo".into()),
                ..InsightHistoryQuery::default()
            },
            Some("net".into()),
            FRIDAY + 7 * MINUTE,
        )
        .unwrap();
    assert_eq!(tokyo.series.len(), 1);
    let flows: Vec<_> = tokyo.series[0]
        .points
        .iter()
        .map(|p| p.counts.flows)
        .collect();
    assert_eq!(flows, [1, 1]);
}

/// Records `n` samples of `ms` in the hour starting at `hour_start`, then
/// starts the next hour, which merges it into the reference.
fn hour_of(f: &Fixture, hour_start: u64, n: usize, ms: f64) {
    for i in 0..n {
        f.insight
            .record(&sample("youtube", "tokyo", ms), hour_start + i as u64);
    }
    f.insight
        .record(&sample("probe", "tokyo", 1.0), hour_start + HOUR_MS);
    f.insight.flush(hour_start + HOUR_MS).unwrap();
}

/// What is usual of `service`: when it was last seen, and its tally.
fn usual(f: &Fixture, service: &str) -> (u64, Tally) {
    reference::read(&f.files())
        .unwrap()
        .into_iter()
        .find(|(k, _)| k.subject == Subject::Domain(Arc::from(service)))
        .map(|(_, record)| (record.last_ms, record.tally))
        .unwrap()
}

/// How many connects are in what is usual of `service`.
fn connects(f: &Fixture, service: &str) -> f64 {
    usual(f, service).1.stages.get(1).unwrap().total() as f64 / f64::from(SCALE)
}

#[test]
fn what_is_usual_decays_once_a_day_with_samples() {
    let f = Fixture::new();
    let nine = FRIDAY + 9 * HOUR_MS;
    hour_of(&f, nine, 10, 50.0);
    assert_eq!(usual(&f, "youtube").0, nine + 9);
    assert_eq!(connects(&f, "youtube"), 10.0);
    // The same day adds.
    hour_of(&f, nine + 2 * HOUR_MS, 5, 50.0);
    assert_eq!(connects(&f, "youtube"), 15.0);
    // A day later the old ones count less, once.
    hour_of(&f, nine + DAY, 4, 50.0);
    assert_eq!(connects(&f, "youtube"), 15.0 * 0.8 + 4.0);
    hour_of(&f, nine + DAY + 2 * HOUR_MS, 4, 50.0);
    assert_eq!(connects(&f, "youtube"), 15.0 * 0.8 + 8.0);
    // Days without it take nothing: what was usual before a holiday is
    // usual after it.
    f.insight
        .record(&sample("github", "tokyo", 1.0), nine + 5 * DAY);
    f.insight
        .record(&sample("github", "tokyo", 1.0), nine + 5 * DAY + HOUR_MS);
    f.insight.flush(nine + 5 * DAY + HOUR_MS).unwrap();
    assert_eq!(connects(&f, "youtube"), 20.0);
}

#[test]
fn too_few_samples_are_no_reference() {
    let f = Fixture::new();
    let at = FRIDAY + 11 * HOUR_MS;
    hour_of(&f, FRIDAY + 9 * HOUR_MS, 19, 50.0);
    let reference = |at| {
        f.insight.record(&sample("youtube", "tokyo", 60.0), at);
        let services = f.services(at);
        let row = services
            .rows
            .into_iter()
            .find(|r| r.key.name.as_deref() == Some("youtube"))
            .unwrap();
        stage(&row, InsightStage::Connect).reference.clone()
    };
    assert_eq!(reference(at), None);
    // That one more makes it twenty.
    f.insight
        .record(&sample("probe", "tokyo", 1.0), at + HOUR_MS);
    f.insight.flush(at + HOUR_MS).unwrap();
    let r = reference(at + HOUR_MS).unwrap();
    assert_eq!(r.samples, Some(20.0));
    assert!(r.p10_ms <= r.median_ms && r.median_ms <= r.p90_ms, "{r:?}");
    assert!((40.0..63.0).contains(&r.median_ms.unwrap()), "{r:?}");
}

#[test]
fn history_points_carry_what_is_usual_and_whether_they_failed_more() {
    let f = Fixture::new();
    // Usually 1 of 30 flows fails.
    for i in 0..120u64 {
        let mut s = sample("youtube", "tokyo", 50.0);
        s.failed = i.is_multiple_of(30).then_some(1);
        f.insight.record(&s, FRIDAY + 9 * HOUR_MS + i);
    }
    f.insight.flush(FRIDAY + 10 * HOUR_MS).unwrap();
    let monday = FRIDAY + 3 * DAY;
    // A quarter of twenty failed at 20:10; none at 20:20.
    for i in 0..20u64 {
        let mut s = sample("youtube", "tokyo", 60.0);
        s.failed = (i < 5).then_some(1);
        f.record(&s, monday + 20 * HOUR_MS + 10 * MINUTE);
        f.record(
            &sample("youtube", "tokyo", 60.0),
            monday + 20 * HOUR_MS + 20 * MINUTE,
        );
    }
    let points = |query: InsightHistoryQuery| {
        let at = monday + 20 * HOUR_MS + 30 * MINUTE;
        let history = f.insight.history(&query, Some("net".into()), at).unwrap();
        history.series[0].points.clone()
    };
    let of_site = points(InsightHistoryQuery {
        service: Some("youtube".into()),
        ..InsightHistoryQuery::default()
    });
    assert_eq!(of_site.len(), 2);
    for p in &of_site {
        let usual = p.failure_reference.clone().unwrap();
        assert!((usual.rate - 1.0 / 30.0).abs() < 0.03, "{usual:?}");
        let connect = p.stages.iter().find(|s| s.stage == InsightStage::Connect);
        let median = connect.unwrap().reference.clone().unwrap().median_ms;
        let median = median.unwrap();
        assert!((40.0..60.0).contains(&median), "{median}");
    }
    let failed: Vec<_> = of_site
        .iter()
        .map(|p| (p.counts.failed, p.failing_more))
        .collect();
    assert_eq!(failed, [(5, true), (0, false)]);
}

/// An application that tries ten times a second fails a hundred times before
/// anyone notices: that is not how the site usually is.
#[test]
fn what_a_trouble_began_with_is_not_usual() {
    let f = Fixture::new();
    let start = FRIDAY + 9 * HOUR_MS;
    hour_of(&f, start, 60, 50.0);
    let at = start + HOUR_MS + 10 * MINUTE;
    f.insight.on_network(Some("net"));
    f.insight.refresh_usual(None);
    let mut failed = sample("youtube", "tokyo", 50.0);
    failed.failed = Some(3);
    let mut flow = 0;
    for second in 0..60 {
        let now = at + second * 1000;
        for _ in 0..10 {
            flow += 1;
            let sight = Sight {
                key: &failed.key,
                node: Some(1),
                proxied: true,
                group: None,
                app: 0,
                asked: 0,
                flow,
                what: What::Failed(TimingStage::Transfer),
            };
            f.insight.see(&sight, now);
            f.insight.record(&failed, now);
        }
        f.insight.judge(Some("net"), now);
        // As after each interval, whenever that ends.
        f.insight.refresh_usual(None);
        let found = f.insight.findings(None, now).findings.len();
        assert_eq!(found, usize::from(second >= 15), "after {second} s");
    }
    let mut rows = f.services(at + MINUTE).rows.into_iter();
    let row = rows.find(|r| r.key.name.as_deref() == Some("youtube"));
    let row = row.unwrap();
    assert_eq!((row.counts.flows, row.counts.failed), (600, 600));
    assert_eq!(row.reference_failure_rate, Some(0.0));
}

#[test]
fn the_most_recent_500_aggregates_are_kept() {
    let f = Fixture::new();
    // 100, 300 and 150 aggregates in three hours: the first hour's go
    // first, 50 of them.
    let names = |f: &Fixture| -> Vec<String> {
        reference::read(&f.files())
            .unwrap()
            .keys()
            .map(|k| k.subject.name().unwrap().to_string())
            .collect()
    };
    let first = FRIDAY + HOUR_MS;
    for (h, prefix, n) in [(0, "a", 100u64), (1, "b", 300), (2, "c", 150)] {
        for i in 0..n {
            f.insight.record(
                &sample(&format!("{prefix}{i:03}"), "tokyo", 30.0),
                first + h * HOUR_MS + i,
            );
        }
    }
    f.insight
        .record(&sample("d", "tokyo", 30.0), first + 3 * HOUR_MS);
    f.insight.flush(first + 3 * HOUR_MS).unwrap();
    let kept = names(&f);
    assert_eq!(kept.len(), REFERENCE_KEYS);
    let count = |p: &str| kept.iter().filter(|n| n.starts_with(p)).count();
    assert_eq!((count("a"), count("b"), count("c")), (50, 300, 150));
    // An aggregate with new samples counts as recent again: the next hour
    // brings back an evicted one and evicts one of the first hour.
    let evicted = (0..100)
        .map(|i| format!("a{i:03}"))
        .find(|n| !kept.contains(n))
        .unwrap();
    f.insight
        .record(&sample(&evicted, "tokyo", 30.0), first + 3 * HOUR_MS + 1);
    f.insight
        .record(&sample("d", "tokyo", 30.0), first + 4 * HOUR_MS);
    f.insight.flush(first + 4 * HOUR_MS).unwrap();
    let kept = names(&f);
    assert_eq!(kept.len(), REFERENCE_KEYS);
    assert!(kept.contains(&evicted) && kept.contains(&"d".to_string()));
    let count = |p: &str| kept.iter().filter(|n| n.starts_with(p)).count();
    assert_eq!(count("a"), 49);
}

#[test]
fn a_time_zone_change_starts_a_new_local_hour() {
    let f = Fixture::new();
    // 09:10 UTC at UTC+0, then the zone moves to UTC+8 (17:15 local).
    let at = FRIDAY + 9 * HOUR_MS + 10 * MINUTE;
    f.insight.record(&sample("youtube", "tokyo", 50.0), at);
    f.offset.store(8 * 3600, Ordering::Relaxed);
    // Still the same interval: same local hour.
    f.insight
        .record(&sample("youtube", "tokyo", 50.0), at + MINUTE);
    f.insight.flush(at + MINUTE).unwrap();
    assert!(reference::read(&f.files()).unwrap().is_empty());
    // The next interval starts the new local hour, and 09:00 is merged.
    f.insight
        .record(&sample("youtube", "tokyo", 50.0), at + 5 * MINUTE);
    f.insight.flush(at + 5 * MINUTE).unwrap();
    assert_eq!(connects(&f, "youtube"), 2.0);
    // Back to UTC+0 within the hour: 09:00 comes again, and is added to.
    f.offset.store(0, Ordering::Relaxed);
    f.insight
        .record(&sample("youtube", "tokyo", 50.0), at + 10 * MINUTE);
    f.insight
        .record(&sample("youtube", "tokyo", 50.0), at + 15 * MINUTE);
    f.offset.store(3600, Ordering::Relaxed);
    f.insight
        .record(&sample("probe", "tokyo", 50.0), at + 20 * MINUTE);
    f.insight.flush(at + 20 * MINUTE).unwrap();
    assert_eq!(connects(&f, "youtube"), 5.0);
}

#[test]
fn a_clock_jump_decays_once() {
    let f = Fixture::new();
    let at = FRIDAY + 9 * HOUR_MS;
    hour_of(&f, at, 10, 50.0);
    // Three days ahead, and back again.
    hour_of(&f, at + 3 * DAY, 1, 50.0);
    assert_eq!(connects(&f, "youtube"), 9.0);
    hour_of(&f, at + 2 * HOUR_MS, 1, 50.0);
    assert_eq!(connects(&f, "youtube"), 10.0);
}

#[test]
fn the_running_interval_and_hour_survive_a_restart() {
    let mut f = Fixture::new();
    let at = FRIDAY + 9 * HOUR_MS + MINUTE;
    f.insight.record(&sample("youtube", "tokyo", 50.0), at);
    f.insight.close(at + MINUTE).unwrap();
    f.reopen();
    f.insight
        .record(&sample("youtube", "tokyo", 50.0), at + 2 * MINUTE);
    assert_eq!(f.services(at + 2 * MINUTE).rows[0].counts.flows, 2);
    // The hour carried over too.
    f.insight
        .record(&sample("probe", "tokyo", 1.0), at + HOUR_MS);
    f.insight.flush(at + HOUR_MS).unwrap();
    assert_eq!(connects(&f, "youtube"), 2.0);
    // Restarted in a later interval: the saved one ends then.
    f.insight.close(at + HOUR_MS).unwrap();
    f.reopen();
    f.insight
        .record(&sample("github", "tokyo", 50.0), at + HOUR_MS + 2 * SLOT_MS);
    f.insight.flush(at + HOUR_MS + 2 * SLOT_MS).unwrap();
    let history = f
        .insight
        .history(
            &InsightHistoryQuery {
                service: Some("probe".into()),
                ..InsightHistoryQuery::default()
            },
            Some("net".into()),
            at + HOUR_MS + 2 * SLOT_MS,
        )
        .unwrap();
    assert_eq!(history.series[0].points.len(), 1);
}

#[test]
fn the_window_survives_a_restart_and_a_handover() {
    let mut f = Fixture::new();
    let running = FRIDAY + 9 * HOUR_MS;
    // One flow in each of four intervals; the window of the last holds
    // the two before it.
    for i in 0..4 {
        let at = running - (3 - i) * SLOT_MS + MINUTE;
        f.record(&sample("youtube", "tokyo", 50.0), at);
    }
    f.insight.close(running + 2 * MINUTE).unwrap();
    f.reopen();
    let now = running + 3 * MINUTE;
    assert_eq!(f.services(now).rows[0].counts.flows, 3);
    let slots = f.insight.current_window(now);
    let starts: Vec<u64> = slots.iter().map(|s| s.start_ms).collect();
    assert_eq!(starts, [running - 2 * SLOT_MS, running - SLOT_MS, running]);
    // A new process taking over in an upgrade reads them too.
    let (next, warning) = Insight::with_offset(f.dir.path(), true, Box::new(|_| 0));
    assert_eq!(warning, None);
    assert_eq!(next.attach(), None);
    let slots = next.current_window(now);
    assert_eq!(slots.len(), 3);
    // Restarted after the window moved on: only what it still holds.
    let later = running + 2 * SLOT_MS + MINUTE;
    assert_eq!(f.services(later).rows[0].counts.flows, 1);
}

#[test]
fn unreadable_files_are_dropped_and_rebuilt() {
    let mut f = Fixture::new();
    let at = FRIDAY + 9 * HOUR_MS;
    hour_of(&f, at, 3, 50.0);
    f.insight.close(at + HOUR_MS + MINUTE).unwrap();
    let files = f.files();
    // A newer version of the running state is reported and ignored.
    let current = files.join(store::CURRENT_FILE);
    let mut bytes = std::fs::read(&current).unwrap();
    bytes[4] = 9;
    std::fs::write(&current, &bytes).unwrap();
    let source = f.offset.clone();
    let (_, warning) = Insight::with_offset(
        f.dir.path(),
        false,
        Box::new(move |_| source.load(Ordering::Relaxed)),
    );
    assert!(warning.unwrap().error.unwrap().contains("version 9"));
    std::fs::write(&current, b"RVIC\x01\xff").unwrap();
    let source = f.offset.clone();
    let (insight, warning) = Insight::with_offset(
        f.dir.path(),
        false,
        Box::new(move |_| source.load(Ordering::Relaxed)),
    );
    assert!(warning.is_some());
    let running = insight.export(None, at + HOUR_MS).unwrap().current.unwrap();
    assert!(running.slots.is_empty() && running.hours.is_empty());
    // A broken reference starts over at the next hour.
    std::fs::write(files.join(reference::FILE), b"garbage").unwrap();
    std::fs::remove_file(&current).unwrap();
    f.reopen();
    let next = at + DAY;
    hour_of(&f, next, 2, 50.0);
    assert_eq!(connects(&f, "youtube"), 2.0);
    // A broken interval file loses its intervals, not the next ones.
    f.record(&sample("youtube", "tokyo", 50.0), next + HOUR_MS + SLOT_MS);
    let hour_file = files.join(format!("5m-{}.bin", (next + HOUR_MS) / HOUR_MS));
    std::fs::write(&hour_file, b"RVI5\x01\x05").unwrap();
    f.record(
        &sample("youtube", "tokyo", 50.0),
        next + HOUR_MS + 2 * SLOT_MS,
    );
    let bytes = store::read_slots(&files, (next + HOUR_MS) / HOUR_MS).unwrap();
    let mut starts = Vec::new();
    store::visit_slots(codec::Reader::new(&bytes), &mut |start, _, _| {
        starts.push(start);
        Ok(())
    })
    .unwrap();
    assert_eq!(starts, [next + HOUR_MS + SLOT_MS]);
}

#[test]
fn a_detached_insight_records_and_writes_nothing() {
    let f = Fixture::new();
    let at = FRIDAY + MINUTE;
    f.insight.record(&sample("youtube", "tokyo", 50.0), at);
    f.insight.detach(at).unwrap();
    f.insight.record(&sample("youtube", "tokyo", 50.0), at + 1);
    f.insight
        .record(&sample("youtube", "tokyo", 50.0), at + SLOT_MS);
    f.insight.flush(at + SLOT_MS).unwrap();
    assert!(store::slot_hours(&f.files()).unwrap().is_empty());
    // Attached again it continues from the files.
    assert_eq!(f.insight.attach(), None);
    assert_eq!(f.services(at + 2).rows[0].counts.flows, 1);
}

#[test]
fn the_export_pages_through_every_layer() {
    let f = Fixture::new();
    hour_of(&f, FRIDAY + 9 * HOUR_MS, 3, 50.0);
    hour_of(&f, FRIDAY + 10 * HOUR_MS, 3, 50.0);
    let now = FRIDAY + 11 * HOUR_MS + MINUTE;
    f.insight.record(&sample("youtube", "tokyo", 50.0), now);
    let first = f.insight.export(None, now).unwrap();
    assert_eq!(first.bucket_bounds_ms.len(), hist::BUCKETS + 1);
    let current = first.current.clone().unwrap();
    assert_eq!(current.slots.len(), 1);
    assert_eq!(current.hours.len(), 1);
    assert_eq!(current.hours[0].local_hour, local_hour(now, 0));
    assert_eq!(first.slots[0].start_ms, FRIDAY + 9 * HOUR_MS);
    let mut pages = vec![first];
    while let Some(next) = pages.last().unwrap().next.clone() {
        pages.push(f.insight.export(Some(&next), now).unwrap());
        assert!(pages.len() < 10);
    }
    // 11:00 is still running.
    let slots: Vec<u64> = pages
        .iter()
        .flat_map(|p| p.slots.iter().map(|s| (s.start_ms - FRIDAY) / HOUR_MS))
        .collect();
    assert_eq!(slots, [9, 10]);
    assert_eq!(current.slots[0].start_ms, FRIDAY + 11 * HOUR_MS);
    let keys: Vec<_> = pages.iter().flat_map(|p| &p.reference).collect();
    assert_eq!(keys.len(), 2, "youtube and probe");
    let youtube = keys
        .iter()
        .find(|k| k.usual.key.name.as_deref() == Some("youtube"))
        .unwrap();
    let connect = &youtube.usual.histograms[0];
    assert_eq!(connect.stage, InsightStage::Connect);
    assert_eq!(connect.counts.iter().sum::<f64>(), 6.0);
    // Holds no full domain names, addresses or ports: names come from
    // the key only.
    let json = serde_json::to_string(&pages).unwrap();
    assert!(!json.contains("127.0.0.1"));
    assert!(
        f.insight
            .export(Some(&InsightExportCursor::default()), now)
            .is_err()
    );
}

/// A small deterministic generator for the simulation.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    /// Mostly the first few of `n`.
    fn skewed(&mut self, n: u64) -> u64 {
        let a = self.below(n);
        self.below(a + 1)
    }
    /// About `ms`, spread over a few buckets.
    fn around(&mut self, ms: f64) -> f64 {
        ms * (0.5 + self.below(1000) as f64 / 500.0).powi(2)
    }
}

/// Bytes of the interval files, and of the reference grid and running
/// state (the hour layer has a test of its own).
fn disk_use(dir: &Path) -> (u64, u64) {
    let mut slots = 0;
    let mut grid = 0;
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let size = entry.metadata().unwrap().len();
        let name = entry.file_name();
        let name = name.to_str().unwrap();
        if name.starts_with("5m-") {
            slots += size;
        } else if !name.starts_with("hours-") {
            grid += size;
        }
    }
    (slots, grid)
}

/// A week of heavy use: 30 networks (home, office, cellular and cafés),
/// `subjects` domains through 8 outbounds, `per_slot` flows in every
/// five minutes from 07:00 to 01:00. Prints the size of the files at the
/// end; together they stay within 4 MB.
fn simulate_week(per_slot: u64, subjects: u64, spread: bool) -> (u64, u64, u64) {
    let f = Fixture::new();
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut flows = 0;
    let monday = FRIDAY + 3 * DAY;
    for slot in 0..7 * 24 * 12 {
        let start = monday + slot * SLOT_MS;
        let hour = (slot / 12) % 24;
        if (1..7).contains(&hour) {
            continue;
        }
        let weekend = slot / (24 * 12) >= 5;
        let network = match hour {
            _ if !spread => "home".to_string(),
            8 if !weekend => "cellular".to_string(),
            9..=17 if !weekend => "office".to_string(),
            18 | 19 => format!("cafe{}", rng.below(27)),
            _ => "home".to_string(),
        };
        for i in 0..per_slot {
            let s = rng.skewed(subjects);
            let outbound = if s.is_multiple_of(3) {
                "direct".to_string()
            } else if !spread {
                format!("node{}", s % 7)
            } else {
                format!("node{}", (s + rng.skewed(4)) % 7)
            };
            let mut sample = Sample {
                group: None,
                key: Key {
                    network: Arc::from(network.as_str()),
                    subject: Subject::Domain(Arc::from(format!("site{s}.example"))),
                    outbound: Some(Arc::from(outbound.as_str())),
                    family: if spread && rng.below(4) == 0 {
                        Family::V6
                    } else {
                        Family::V4
                    },
                    transport: if spread && rng.below(5) == 0 {
                        Transport::Udp
                    } else {
                        Transport::Tcp
                    },
                },
                values: [
                    (rng.below(3) == 0).then(|| rng.around(20.0)),
                    Some(rng.around(40.0)),
                    Some(rng.around(45.0)),
                    Some(rng.around(40.0)),
                    Some(rng.around(80.0)),
                    Some(rng.around(250.0)),
                ],
                failed: (rng.below(50) == 0).then(|| rng.below(5) as u8),
                up: rng.below(100_000),
                down: rng.below(10_000_000),
                origin: None,
                target: None,
                direct: false,
                kernel: false,
                processing_ms: None,
            };
            if rng.below(2) == 0 {
                // A reused connection.
                sample.values[1] = None;
                sample.values[2] = None;
            }
            f.insight.record(&sample, start + i * SLOT_MS / per_slot);
            flows += 1;
        }
        f.insight.flush(start).unwrap();
    }
    let end = monday + 7 * DAY;
    f.insight.close(end).unwrap();
    let (slots, grid) = disk_use(&f.files());
    let keys = reference::read(&f.files()).unwrap().len();
    println!(
        "{flows} flows a week, {per_slot} per five minutes, {subjects} services, spread \
         {spread}: {slots} bytes of intervals, {grid} bytes of reference and running state, {keys} aggregates in the reference"
    );
    (flows, slots, grid)
}

#[test]
fn a_week_of_heavy_use_fits_the_disk_budget() {
    let (flows, slots, grid) = simulate_week(12, 150, true);
    assert!(flows > 10_000);
    assert!(slots + grid < 4 << 20, "{slots} + {grid}");
}

/// Five times as many flows: every interval at the 50 aggregates of a
/// network. `cargo test -p rivulet-engine --lib -- --ignored --nocapture
/// heavier`.
#[test]
#[ignore = "slow; prints the sizes"]
fn a_heavier_week() {
    simulate_week(60, 150, true);
    // One network and one outbound per service.
    simulate_week(60, 40, false);
    simulate_week(60, 500, false);
}

#[test]
fn what_is_usual_counts_flows_and_failures_and_decays_them() {
    let f = Fixture::new();
    let nine = FRIDAY + 9 * HOUR_MS;
    let hour = |start: u64, ok: u64, failed: u64| {
        for i in 0..ok {
            f.insight
                .record(&sample("youtube", "tokyo", 50.0), start + i);
        }
        for i in 0..failed {
            let mut s = sample("youtube", "tokyo", 50.0);
            s.failed = Some(1);
            f.insight.record(&s, start + 100 + i);
        }
        // A flow that failed before any stage counts too.
        let mut bare = sample("ssh", "direct", 1.0);
        bare.values = [None; STAGES];
        bare.failed = Some(1);
        f.insight.record(&bare, start + 200);
        f.insight
            .record(&sample("probe", "tokyo", 1.0), start + HOUR_MS);
        f.insight.flush(start + HOUR_MS).unwrap();
    };
    hour(nine, 10, 5);
    let scale = u64::from(SCALE);
    let (_, youtube) = usual(&f, "youtube");
    assert_eq!(youtube.flows, 15 * scale);
    assert_eq!(youtube.failures[1], 5 * scale);
    assert_eq!(youtube.failed(), 5 * scale);
    let (_, ssh) = usual(&f, "ssh");
    assert_eq!((ssh.flows, ssh.failed()), (scale, scale));
    assert!(ssh.stages.get(0).is_none() && ssh.stages.get(1).is_none());
    // Three days later: decayed by 0.8, then added.
    hour(nine + 3 * DAY, 5, 0);
    let (_, youtube) = usual(&f, "youtube");
    assert_eq!(youtube.flows, 15 * scale * 4 / 5 + 5 * scale);
    assert_eq!(youtube.failures[1], 5 * scale * 4 / 5);
    // The export has them as weights.
    let mut page = f.insight.export(None, nine + 3 * DAY + HOUR_MS).unwrap();
    while page.reference.is_empty() {
        page = f
            .insight
            .export(page.next.as_ref(), nine + 3 * DAY + HOUR_MS)
            .unwrap();
    }
    let youtube = page
        .reference
        .iter()
        .find(|k| k.usual.key.name.as_deref() == Some("youtube"))
        .unwrap();
    assert_eq!(youtube.usual.flows, 17.0);
    assert_eq!(youtube.usual.failures[0].flows, 4.0);
}

#[test]
fn what_an_older_version_kept_is_dropped_and_a_newer_one_kept() {
    let f = Fixture::new();
    std::fs::create_dir_all(f.files()).unwrap();
    let path = f.files().join(reference::FILE);
    let of_version = |version| {
        let mut w = codec::Writer::default();
        codec::write_header(&mut w, b"RVIR", version);
        w.raw(&[0, 0]);
        w.into_bytes()
    };
    std::fs::write(&path, of_version(3)).unwrap();
    assert!(reference::read(&f.files()).unwrap().is_empty());
    hour_of(&f, FRIDAY + 9 * HOUR_MS, 3, 50.0);
    assert_eq!(connects(&f, "youtube"), 3.0);
    // Written by a later kernel: not for this one to touch.
    let later = of_version(9);
    std::fs::write(&path, &later).unwrap();
    let hour = Hour::new(1);
    assert!(reference::merge(&f.files(), &hour).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), later);
}

/// A flow of `service` through `group` to `outbound` over `transport`.
fn routed(service: &str, group: Option<&str>, outbound: &str, transport: Transport) -> Sample {
    let mut s = sample(service, outbound, 40.0);
    s.group = group.map(Arc::from);
    s.key.transport = transport;
    s
}

#[test]
fn outbounds_carry_their_groups_flows_and_round_trips() {
    let f = Fixture::new();
    let hour = FRIDAY + 9 * HOUR_MS;
    hour_of(&f, hour - HOUR_MS, 25, 40.0);
    let at = hour + MINUTE;
    for _ in 0..6 {
        f.record(
            &routed("youtube", Some("proxy"), "tokyo", Transport::Tcp),
            at,
        );
    }
    let mut failed = routed("github", Some("dev"), "tokyo", Transport::Tcp);
    failed.failed = Some(1);
    f.record(&failed, at);
    f.record(&routed("game", Some("proxy"), "osaka", Transport::Udp), at);
    let open = [Open {
        route: Route {
            network: Arc::from("net"),
            group: Some(Arc::from("proxy")),
            outbound: Arc::from("tokyo"),
            transport: Transport::Tcp,
        },
        up: 5000,
        down: 0,
    }];
    let out = f.insight.outbounds(Some("net".into()), None, at, &open);
    assert_eq!(out.network.as_deref(), Some("net"));
    let names: Vec<&str> = out.outbounds.iter().map(|o| o.outbound.as_str()).collect();
    assert_eq!(names, ["tokyo", "osaka"]);
    let tokyo = &out.outbounds[0];
    // Six through proxy and the open one, one through dev, the probe of
    // the reference hour on its own.
    assert_eq!(
        (tokyo.tcp.flows, tokyo.tcp.open, tokyo.udp.flows),
        (9, 1, 0)
    );
    assert_eq!(tokyo.tcp.up_bytes, 8 * 100 + 5000);
    let routes: Vec<(Option<&str>, u64)> = tokyo
        .routes
        .iter()
        .map(|r| (r.group.as_deref(), r.tcp.flows))
        .collect();
    assert_eq!(routes, [(Some("proxy"), 7), (Some("dev"), 1), (None, 1)]);
    // What is usual of youtube; the others have none.
    let rtt = tokyo.node_rtt.as_ref().unwrap();
    assert_eq!(rtt.samples, 8);
    let median = rtt.reference.as_ref().unwrap().median_ms.unwrap();
    assert!((30.0..50.0).contains(&median), "{median}");
    assert_eq!(
        tokyo.rtt_source,
        Some(rivulet_control::types::InsightRttSource::Connect)
    );
    assert!(tokyo.connect.is_some() && tokyo.states.is_empty());
    // Failures among the ended flows, against youtube's usual rate, the
    // only one with enough flows.
    assert_eq!((tokyo.ended, tokyo.failed), (8, 1));
    assert_eq!(tokyo.reference_failure_rate, Some(0.0));
    let osaka = &out.outbounds[1];
    assert_eq!((osaka.udp.flows, osaka.tcp.flows), (1, 0));
    assert_eq!(osaka.routes[0].group.as_deref(), Some("proxy"));
    // Elsewhere: nothing.
    let other = f.insight.outbounds(Some("cafe".into()), None, at, &[]);
    assert!(other.outbounds.is_empty());
    let none = f.insight.outbounds(None, None, at, &[]);
    assert_eq!(none.network, None);
}

#[test]
fn reused_sessions_make_the_round_trip_a_session_one() {
    let f = Fixture::new();
    let at = FRIDAY + 9 * HOUR_MS + MINUTE;
    // A new connection, then three on the reused session: a round trip
    // without connecting.
    f.record(&sample("youtube", "tokyo", 40.0), at);
    for _ in 0..3 {
        let mut s = sample("youtube", "tokyo", 40.0);
        s.values[1] = None;
        f.record(&s, at);
    }
    let out = f.insight.outbounds(Some("net".into()), None, at, &[]);
    let tokyo = &out.outbounds[0];
    assert_eq!(tokyo.node_rtt.as_ref().unwrap().samples, 4);
    assert_eq!(tokyo.connect.as_ref().unwrap().samples, 1);
    assert_eq!(
        tokyo.rtt_source,
        Some(rivulet_control::types::InsightRttSource::Session)
    );
    assert_eq!(tokyo.node_rtt.as_ref().unwrap().reference, None);
}

#[test]
fn outbound_routes_survive_restarts_and_handovers_including_finished_intervals() {
    let mut f = Fixture::new();
    let at = FRIDAY + 9 * HOUR_MS + MINUTE;
    f.record(
        &routed("chat", Some("manual"), "west", Transport::Udp),
        at - SLOT_MS,
    );
    f.record(&routed("chat", Some("auto"), "west", Transport::Tcp), at);
    let query = |i: &Insight| i.outbounds(Some("net".into()), None, at, &[]);
    let expected = query(&f.insight);
    assert_eq!(expected.outbounds[0].routes.len(), 2);
    f.reopen();
    assert_eq!(query(&f.insight), expected);
    f.insight.detach(at).unwrap();
    let (next, warning) = Insight::with_offset(f.dir.path(), true, Box::new(|_| 0));
    assert_eq!(warning, None);
    assert_eq!(next.attach(), None);
    assert_eq!(query(&next), expected);
}

#[test]
fn lookups_survive_a_restart_and_are_exported() {
    let mut f = Fixture::new();
    let at = FRIDAY + 9 * HOUR_MS + MINUTE;
    let server = |outbound: Option<&str>| Server {
        network: Arc::from("net"),
        server: Arc::from("remote"),
        outbound: outbound.map(Arc::from),
    };
    // Two in an interval without a single flow, three in the next.
    f.insight
        .record_lookup(server(Some("tokyo")), Some(20.0), at);
    f.insight.record_lookup(server(Some("tokyo")), None, at);
    let next = at + SLOT_MS;
    for took in [Some(20.0), Some(900.0), None] {
        f.insight.record_lookup(server(None), took, next);
    }
    f.insight.flush(next).unwrap();
    f.reopen();
    let first = f.insight.export(None, next).unwrap();
    let saved = f.insight.export(first.next.as_ref(), next).unwrap();
    let slots = [
        &first.slots[..],
        &saved.slots,
        &first.current.unwrap().slots,
    ]
    .concat();
    let seen: Vec<_> = slots
        .iter()
        .flat_map(|s| s.lookups.iter().map(|l| (s.start_ms, l)))
        .map(|(start, l)| {
            let answered: u64 = l.counts.iter().sum();
            (start, l.outbound.as_deref(), l.asked, l.failed, answered)
        })
        .collect();
    let start = at - MINUTE;
    assert_eq!(
        seen,
        [
            (start, Some("tokyo"), 2, 1, 1),
            (start + SLOT_MS, None, 3, 1, 2)
        ]
    );
}

#[test]
fn legacy_intervals_recover_node_totals_without_inventing_groups() {
    let mut f = Fixture::new();
    let at = FRIDAY + MINUTE;
    let flow = routed("chat", Some("proxy"), "east", Transport::Tcp);
    f.insight.record(&flow, at);
    // No route trailer, as written by the previous release.
    f.insight.state.lock().unwrap().slot.routes.clear();
    f.insight.flush(at).unwrap();
    f.reopen();
    let query = |i: &Insight| i.outbounds(Some("net".into()), None, at, &[]);
    let old = query(&f.insight);
    assert_eq!(old.outbounds[0].tcp.flows, 1);
    assert!(old.outbounds[0].routes.is_empty());
    f.record(&flow, at + 1);
    let mixed = query(&f.insight);
    assert_eq!(mixed.outbounds[0].tcp.flows, 2);
    assert_eq!(mixed.outbounds[0].tcp.up_bytes, 200);
    assert_eq!(mixed.outbounds[0].routes[0].tcp.flows, 1);
}

#[test]
fn a_late_completion_cannot_reopen_a_finished_interval() {
    let f = Fixture::new();
    let at = FRIDAY + MINUTE;
    let flow = sample("chat", "east", 40.0);
    f.record(&flow, at);
    f.record(&flow, at + SLOT_MS);
    f.insight.record_drained(&flow, at + 1);
    let state = f.insight.state.lock().unwrap();
    assert_eq!(state.slot.start_ms, FRIDAY + SLOT_MS);
    assert_eq!(state.slot.entries[&flow.key].flows, 2);
    assert_eq!(state.recent.len(), 1);
}

#[test]
fn outlet_totals_include_the_failure_below_the_service_cutoff() {
    let mut f = Fixture::new();
    let at = FRIDAY + MINUTE;
    for n in 0..50 {
        let success = sample(&format!("site{n}"), "west", 40.0);
        for _ in 0..2 {
            f.insight.record(&success, at);
        }
    }
    let mut failed = routed("rare", Some("proxy"), "west", Transport::Tcp);
    failed.failed = Some(1);
    f.insight.record(&failed, at);
    let check = |i: &Insight, now| {
        let report = i.outbounds(Some("net".into()), None, now, &[]);
        let [west] = &report.outbounds[..] else {
            panic!("{report:?}")
        };
        assert_eq!((west.tcp.flows, west.ended, west.failed), (101, 101, 1));
        assert_eq!((west.tcp.up_bytes, west.tcp.down_bytes), (10100, 101000));
    };
    check(&f.insight, at);
    f.insight.flush(at).unwrap();
    f.reopen();
    check(&f.insight, at + SLOT_MS);
    f.insight.flush(at + SLOT_MS).unwrap();
    f.reopen();
    check(&f.insight, at + SLOT_MS);
    assert_eq!(
        f.services(at + SLOT_MS)
            .rows
            .iter()
            .map(|r| r.counts.failed)
            .sum::<u64>(),
        1
    );
}
