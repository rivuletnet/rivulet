use super::{
    load::{name, sample, transfer},
    *,
};
use crate::insight::{Insight, local_hour, rollups, store};
use rivulet_control::types::{FlowOriginKind, FlowTargetKind, LatencyError, LatencySegments};
use rivulet_core::reason::Reason;
use std::sync::atomic::{AtomicI32, Ordering};

/// 2026-11-27 00:00:00 UTC.
const FRIDAY: u64 = 1_795_737_600_000;
const MINUTE: u64 = 60_000;
/// UTC+8.
const EAST: i32 = 8 * 3600;
const LIMITS: TargetLimits = TargetLimits::DESKTOP;

fn flow(network: &str, outbound: &str, transport: Transport, ms: f64) -> Sample {
    sample(network, outbound, transport, ms)
}

fn test_result(outbound: &str, unified_ms: Option<u64>) -> LatencyResult {
    LatencyResult {
        outbound: outbound.into(),
        url: "https://example.com/".into(),
        tested_at_ms: FRIDAY,
        cold_ms: unified_ms.map(|ms| ms * 3),
        cold_us: None,
        unified_ms,
        unified_us: unified_ms.map(|ms| ms * 1000),
        segments: None,
        status: unified_ms.map(|_| 204),
        error: None,
    }
}

/// A failed test that got through the first `reached` stages.
fn failed(kind: LatencyErrorKind, reached: usize) -> LatencyResult {
    let us = |i: usize| (i < reached).then_some(1000);
    LatencyResult {
        segments: (reached > 0).then(|| LatencySegments {
            resolve_us: us(0),
            connect_us: us(1),
            handshake_us: us(2),
            request_us: us(3),
            ..LatencySegments::default()
        }),
        error: Some(LatencyError {
            kind,
            message: "failed".into(),
            details: None,
        }),
        ..test_result("a", None)
    }
}

fn row<'a, R: Row>(
    table: &'a Table,
    rows: &'a Rows<R>,
    network: &str,
    outbound: Option<&str>,
    transport: Transport,
) -> &'a R {
    let n = table.networks.iter().position(|n| **n == *network).unwrap() as u16;
    &rows.rows[rows.find(n, outbound, transport).unwrap()].1
}

#[test]
fn flows_and_tests_count_in_the_rows_of_their_outbounds() {
    let mut table = Table::new(0, 0);
    for ms in [20.0, 40.0, 80.0] {
        table.add_flow(&flow("home", "a", Transport::Tcp, ms));
    }
    let mut failed_flow = flow("home", "a", Transport::Tcp, 30.0);
    failed_flow.failed = Some(2);
    failed_flow.values[3] = None;
    table.add_flow(&failed_flow);
    table.add_flow(&flow("home", "a", Transport::Udp, 30.0));
    table.add_flow(&flow("home", "b", Transport::Tcp, 30.0));
    table.add_flow(&flow("office", "a", Transport::Tcp, 30.0));
    assert_eq!(table.flows.len(), 4);
    let a = row(&table, &table.flows, "home", Some("a"), Transport::Tcp);
    assert_eq!((a.flows, a.failures), (4, [0, 0, 1, 0, 0]));
    assert_eq!((a.up, a.down), (80_000, 12_000_000));
    // Connect, TLS, round trip and site; the sample's resolve and first
    // download are not kept.
    let totals: Vec<u64> = a.stages.iter().map(Hist::total).collect();
    assert_eq!(totals, [4, 4, 3, 4]);
    assert!(a.transfer.is_none());

    for ms in [Some(50), Some(70), None] {
        table.add_test("home", "a", &Test::of(&test_result("a", ms)).unwrap());
    }
    table.add_test(
        "home",
        "a",
        &Test::of(&failed(LatencyErrorKind::Tls, 2)).unwrap(),
    );
    let tests = row(&table, &table.tests, "home", Some("a"), Transport::Tcp);
    assert_eq!((tests.tests, tests.failures), (4, [0, 0, 1, 0]));
    assert_eq!(tests.latency.total(), 2);
    // The rows of an outbound share its name.
    let name = |keys: Vec<&RowKey>| {
        keys.into_iter()
            .find_map(|(_, o, t)| {
                (*t == Transport::Tcp && o.as_deref() == Some("a")).then(|| o.clone())
            })
            .flatten()
            .unwrap()
    };
    let flows = name(table.flows.iter().map(|(k, _)| k).collect());
    let tests = name(table.tests.iter().map(|(k, _)| k).collect());
    assert!(Arc::ptr_eq(&flows, &tests));
}

#[test]
fn further_outbounds_count_in_their_networks_other_row() {
    let mut table = Table::new(0, 0);
    for i in 0..FLOW_ROWS {
        let network = if i % 2 == 0 { "home" } else { "office" };
        table.add_flow(&flow(network, &name("node", i), Transport::Tcp, 30.0));
    }
    for i in FLOW_ROWS..FLOW_ROWS + 3 {
        table.add_flow(&flow("home", &name("node", i), Transport::Tcp, 30.0));
    }
    table.add_flow(&flow("home", &name("node", 0), Transport::Udp, 30.0));
    // A kept outbound goes on in its row.
    table.add_flow(&flow("home", &name("node", 0), Transport::Tcp, 30.0));
    assert_eq!(table.flows.len(), FLOW_ROWS + 1);
    assert_eq!(table.flows.outbounds, FLOW_ROWS);
    let other = row(&table, &table.flows, "home", None, Transport::Any);
    assert_eq!(other.flows, 4);
    let kept = row(
        &table,
        &table.flows,
        "home",
        Some(&name("node", 0)),
        Transport::Tcp,
    );
    assert_eq!(kept.flows, 2);

    for i in 0..TEST_ROWS + 2 {
        let test = Test::of(&test_result("x", Some(40))).unwrap();
        table.add_test("office", &name("node", i), &test);
    }
    assert_eq!(table.tests.len(), TEST_ROWS + 1);
    assert_eq!(
        row(&table, &table.tests, "office", None, Transport::Any).tests,
        2
    );

    // Networks beyond the limit in one hour are not counted, only
    // counted as dropped, which marks the hour incomplete, also once
    // saved and merged into a day.
    for i in 2..NETWORKS + 2 {
        table.add_flow(&flow(&format!("network{i}"), "a", Transport::Tcp, 30.0));
    }
    table.add_test(
        "network99",
        "a",
        &Test::of(&test_result("a", Some(40))).unwrap(),
    );
    assert_eq!(table.networks.len(), NETWORKS);
    assert_eq!(table.flows.len(), FLOW_ROWS + 1 + NETWORKS - 2);
    assert_eq!(table.dropped, 3);
    let mut day = Table::unbounded(0, 0);
    for _ in 0..2 {
        day.merge_body(&mut Reader::new(&table.body()[2..]), usize::MAX, 0)
            .unwrap();
    }
    assert_eq!(day.dropped, 6);
    // An hour with only dropped flows is saved too.
    let mut dropped_only = Table::new(0, 0);
    dropped_only.dropped = 1;
    assert!(!dropped_only.is_empty());
}

#[test]
fn tests_fail_at_the_stage_they_stopped_in() {
    let stage = |result: &LatencyResult| Test::of(result).unwrap().failed;
    let ok = Test::of(&test_result("a", Some(120))).unwrap();
    assert_eq!((ok.failed, ok.latency_ms), (None, Some(120.0)));
    assert_eq!(stage(&failed(LatencyErrorKind::Connect, 0)), Some(0));
    assert_eq!(stage(&failed(LatencyErrorKind::Connect, 1)), Some(1));
    assert_eq!(stage(&failed(LatencyErrorKind::Connect, 3)), Some(1));
    assert_eq!(stage(&failed(LatencyErrorKind::Tls, 2)), Some(2));
    assert_eq!(stage(&failed(LatencyErrorKind::Http, 3)), Some(3));
    assert_eq!(stage(&failed(LatencyErrorKind::Status, 4)), Some(3));
    assert_eq!(stage(&failed(LatencyErrorKind::Blocked, 0)), Some(3));
    assert_eq!(stage(&failed(LatencyErrorKind::Timeout, 1)), Some(1));
    assert_eq!(stage(&failed(LatencyErrorKind::Timeout, 3)), Some(3));
    let mut shutdown = failed(LatencyErrorKind::Connect, 0);
    shutdown.error.as_mut().unwrap().details = Some(Reason::flow_shutdown());
    assert_eq!(Test::of(&shutdown), None);
}

#[test]
fn tables_round_trip() {
    for largest in [false, true] {
        let mut table = load::full_hour(491_000, EAST, largest, true);
        table.add_flow(&flow("extra", "a", Transport::Udp, 5.0));
        table.dropped = 3;
        let mut w = Writer::default();
        table.encode(&mut w);
        let bytes = w.into_bytes();
        let back = Table::decode(&mut Reader::new(&bytes), true).unwrap();
        assert_eq!(back, table);
    }
}

/// An insight at UTC+8 in a temporary state directory.
struct Fixture {
    dir: tempfile::TempDir,
    offset: Arc<AtomicI32>,
    insight: Insight,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let offset = Arc::new(AtomicI32::new(EAST));
        let insight = Fixture::open(dir.path(), &offset);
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
    fn files(&self) -> PathBuf {
        self.dir.path().join(crate::insight::DIR)
    }
    fn running(&self) -> std::sync::MutexGuard<'_, crate::insight::State> {
        self.insight.state.lock().unwrap()
    }
    fn saved_hours(&self, utc_day: i64) -> Vec<Table> {
        let mut hours = Vec::new();
        read_hours(&self.files(), utc_day, &mut |t| {
            hours.push(t);
            Ok(())
        })
        .unwrap();
        hours
    }
}

#[test]
fn the_running_hour_is_saved_and_appended_once_the_next_local_hour_starts() {
    let mut f = Fixture::new();
    let at = FRIDAY + 10 * MINUTE;
    f.insight
        .record(&flow("home", "a", Transport::Tcp, 30.0), at);
    f.insight
        .record_test("home", &test_result("b", Some(90)), at + MINUTE);
    f.insight.flush(at + MINUTE).unwrap();
    let today = (FRIDAY / DAY_MS) as i64;
    assert!(f.saved_hours(today).is_empty());
    // The running hour goes on after a restart.
    f.insight = Fixture::open(f.dir.path(), &f.offset);
    assert_eq!(f.running().outbounds.local, local_hour(at, EAST));
    assert_eq!(f.running().outbounds.flows.len(), 1);
    assert_eq!(f.running().outbounds.tests.len(), 1);

    let next = FRIDAY + HOUR_MS + MINUTE;
    f.insight
        .record(&flow("home", "a", Transport::Tcp, 30.0), next);
    f.insight.flush(next).unwrap();
    let saved = f.saved_hours(today);
    assert_eq!(saved.len(), 1);
    let hour = &saved[0];
    assert_eq!((hour.local, hour.offset_s), (local_hour(at, EAST), EAST));
    assert_eq!(
        row(hour, &hour.flows, "home", Some("a"), Transport::Tcp).flows,
        1
    );
    assert_eq!(
        row(hour, &hour.tests, "home", Some("b"), Transport::Tcp).tests,
        1
    );
    let running = f.running();
    assert_eq!(running.outbounds.local, local_hour(next, EAST));
    assert_eq!(running.outbounds.flows.len(), 1);
    assert_eq!(running.outbounds.tests.len(), 0);
}

/// Those had what was judged behind the hour, and the first of them no table
/// of outbounds. What they called usual was counted otherwise.
#[test]
fn a_current_file_of_an_older_version_is_read_as_far_as_it_goes() {
    let f = Fixture::new();
    f.insight
        .record(&flow("home", "a", Transport::Tcp, 30.0), FRIDAY);
    f.insight.flush(FRIDAY).unwrap();
    let path = f.files().join(store::CURRENT_FILE);
    let bytes = std::fs::read(&path).unwrap();
    let mut table = Writer::default();
    f.running().outbounds.encode(&mut table);
    let table = table.into_bytes();
    for version in [3, 4] {
        let mut older = bytes[..bytes.len() - table.len()].to_vec();
        older[4] = version;
        let mut judged = Writer::default();
        judged.record(|_| {});
        older.extend(judged.into_bytes());
        if version == 4 {
            older.extend(&table);
        }
        std::fs::write(&path, &older).unwrap();
        let current = store::read_current(&f.files()).unwrap().unwrap();
        assert_eq!(current.slot.entries.len(), 1);
        assert!(current.hour.entries.is_empty());
        assert_eq!(current.outbounds.is_empty(), version == 3);
        assert_eq!(current.outbounds.local, current.hour.local_hour);
    }
}

fn one_flow_hour(local_hour: i64, network: &str) -> Table {
    let mut table = Table::new(local_hour, EAST);
    table.add_flow(&flow(network, "a", Transport::Tcp, 30.0));
    table
}

#[test]
fn a_record_a_crash_cut_short_is_dropped_before_the_next_one() {
    let f = Fixture::new();
    let dir = f.files();
    std::fs::create_dir_all(&dir).unwrap();
    let first = one_flow_hour(491_000, "home");
    let day = utc_day(&first);
    assert_eq!(append(&dir, &first).unwrap().map(|e| e.to_string()), None);
    let mut w = Writer::default();
    packed(&mut w, one_flow_hour(491_001, "home").body());
    let torn = w.into_bytes();
    let mut file = OpenOptions::new()
        .append(true)
        .open(hours_file(&dir, day))
        .unwrap();
    file.write_all(&torn[..torn.len() / 2]).unwrap();
    drop(file);
    let second = one_flow_hour(491_002, "office");
    assert_eq!(append(&dir, &second).unwrap().map(|e| e.to_string()), None);
    let saved = f.saved_hours(day);
    assert_eq!(saved.len(), 2);
    for (saved, appended) in saved.iter().zip([first, second]) {
        assert_eq!(saved.flows, appended.flows);
        assert_eq!(saved.local, appended.local);
    }
}

#[test]
fn an_unreadable_hour_file_is_replaced_and_reported() {
    let f = Fixture::new();
    let dir = f.files();
    std::fs::create_dir_all(&dir).unwrap();
    let today = (FRIDAY / DAY_MS) as i64;
    std::fs::write(hours_file(&dir, today), b"not an hour file").unwrap();
    f.insight
        .record(&flow("home", "a", Transport::Tcp, 30.0), FRIDAY);
    f.insight
        .record(&flow("home", "a", Transport::Tcp, 30.0), FRIDAY + HOUR_MS);
    f.insight.flush(FRIDAY + HOUR_MS).unwrap();
    let problems = f.insight.take_problems();
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert_eq!(problems[0].store, rivulet_control::StateStore::Insight);
    assert_eq!(f.saved_hours(today).len(), 1);
    assert!(f.insight.take_problems().is_empty());
}

#[test]
fn old_hour_files_merge_into_their_local_days() {
    let f = Fixture::new();
    let dir = f.files();
    std::fs::create_dir_all(&dir).unwrap();
    let first = (FRIDAY / DAY_MS) as i64;
    // Two UTC days of hours at UTC+8: local days first (16 hours),
    // first + 1 (24) and first + 2 (8).
    for utc_hour in first * 24..(first + 2) * 24 {
        let mut table = one_flow_hour(utc_hour + 8, "home");
        table.add_test("home", "a", &Test::of(&test_result("a", Some(60))).unwrap());
        append(&dir, &table).unwrap();
    }
    let flows = |day: i64| {
        read_day(&dir, day)
            .unwrap()
            .map(|t| row(&t, &t.flows, "home", Some("a"), Transport::Tcp).flows)
    };
    let mut problems = Vec::new();
    let at = |days: i64| (days as u64) * DAY_MS + HOUR_MS;
    // The first file is 8 days old a day later.
    compact(&dir, at(first + HOUR_DAYS), EAST, LIMITS, &mut problems).unwrap();
    assert_eq!(days(&dir, "hours-"), [first, first + 1]);
    compact(&dir, at(first + HOUR_DAYS + 1), EAST, LIMITS, &mut problems).unwrap();
    assert_eq!(days(&dir, "hours-"), [first + 1]);
    assert_eq!(days(&dir, "day-"), [first, first + 1]);
    assert_eq!((flows(first), flows(first + 1)), (Some(16), Some(8)));
    compact(&dir, at(first + HOUR_DAYS + 2), EAST, LIMITS, &mut problems).unwrap();
    assert!(days(&dir, "hours-").is_empty());
    assert_eq!(
        (flows(first), flows(first + 1), flows(first + 2)),
        (Some(16), Some(24), Some(8))
    );
    let day = read_day(&dir, first + 1).unwrap().unwrap();
    let tests = row(&day, &day.tests, "home", Some("a"), Transport::Tcp);
    assert_eq!((tests.tests, tests.latency.total()), (24, 24));
    assert!(problems.is_empty(), "{problems:?}");

    // Day files go after 35 days, and files from a clock that was ahead.
    std::fs::write(hours_file(&dir, first + 40), b"").unwrap();
    compact(&dir, at(first + 1 + DAY_DAYS), EAST, LIMITS, &mut problems).unwrap();
    assert_eq!(days(&dir, "day-"), [first + 1, first + 2]);
    assert!(days(&dir, "hours-").is_empty());
    compact(&dir, at(first - 5), EAST, LIMITS, &mut problems).unwrap();
    assert!(days(&dir, "day-").is_empty());
}

#[test]
fn an_unreadable_day_file_is_replaced_and_reported() {
    let f = Fixture::new();
    let dir = f.files();
    std::fs::create_dir_all(&dir).unwrap();
    let first = (FRIDAY / DAY_MS) as i64;
    append(&dir, &one_flow_hour(first * 24 + 8, "home")).unwrap();
    std::fs::write(day_file(&dir, first), b"RVID\x01\x05oops").unwrap();
    let mut problems = Vec::new();
    compact(
        &dir,
        (first + HOUR_DAYS + 1) as u64 * DAY_MS,
        EAST,
        LIMITS,
        &mut problems,
    )
    .unwrap();
    assert_eq!(problems.len(), 1, "{problems:?}");
    let day = read_day(&dir, first).unwrap().unwrap();
    assert_eq!(
        row(&day, &day.flows, "home", Some("a"), Transport::Tcp).flows,
        1
    );
}

fn rename(at_ms: u64, old: &str, new: &str) -> Rename {
    Rename {
        at_ms,
        old: Arc::from(old),
        new: Arc::from(new),
    }
}

#[test]
fn queries_follow_a_node_along_its_renames() {
    let dir = tempfile::tempdir().unwrap();
    let t = FRIDAY;
    Renames::save(dir.path(), &[rename(t, "a", "b")], t).unwrap();
    Renames::save(dir.path(), &[rename(t + HOUR_MS, "b", "c")], t + HOUR_MS).unwrap();
    // Two nodes that swapped names in one update.
    let swap = [
        rename(t + 2 * HOUR_MS, "x", "y"),
        rename(t + 2 * HOUR_MS, "y", "x"),
    ];
    Renames::save(dir.path(), &swap, t + 2 * HOUR_MS).unwrap();
    let renames = Renames::read(dir.path()).unwrap();
    assert_eq!((renames.list.len(), renames.dropped), (4, 0));
    assert_eq!(renames.current("a", t - HOUR_MS), Some("c"));
    assert_eq!(renames.current("b", t - HOUR_MS), Some("c"));
    // A row recorded as `a` after the first rename is another node's.
    assert_eq!(renames.current("a", t + MINUTE), Some("a"));
    assert_eq!(renames.current("b", t + MINUTE), Some("c"));
    assert_eq!(renames.current("x", t), Some("y"));
    assert_eq!(renames.current("y", t), Some("x"));
    assert_eq!(renames.current("z", t), Some("z"));

    // Renames older than 35 days go.
    let later = t + (DAY_DAYS as u64 + 1) * DAY_MS + 90 * MINUTE;
    Renames::save(dir.path(), &[rename(later, "c", "d")], later).unwrap();
    let renames = Renames::read(dir.path()).unwrap();
    assert_eq!(renames.list.len(), 3);
    assert_eq!(renames.current("b", t - HOUR_MS), Some("b"));
}

#[test]
fn renames_beyond_the_limit_drop_the_oldest_and_say_so() {
    let dir = tempfile::tempdir().unwrap();
    let t = FRIDAY;
    let many: Vec<Rename> = (0..RENAMES + 4)
        .map(|i| rename(t + i as u64, &format!("n{i}"), &format!("m{i}")))
        .collect();
    Renames::save(dir.path(), &many, t + DAY_MS).unwrap();
    let renames = Renames::read(dir.path()).unwrap();
    assert_eq!((renames.list.len(), renames.dropped), (RENAMES, 4));
    assert_eq!(renames.list[0].at_ms, t + 4);
    // The dropped ones expire before the kept ones; the mark goes with
    // the first that expires.
    let later = t + (DAY_DAYS as u64 + 1) * DAY_MS + 10;
    Renames::save(dir.path(), &[rename(later, "a", "b")], later).unwrap();
    let renames = Renames::read(dir.path()).unwrap();
    assert_eq!(renames.dropped, 0);
    assert_eq!(renames.list.len(), RENAMES - 6 + 1);
}

#[test]
fn the_writer_saves_the_renames_of_an_update() {
    let f = Fixture::new();
    f.insight
        .renamed([("a", Some("b")), ("c", Some("d"))], FRIDAY);
    f.insight.flush(FRIDAY).unwrap();
    let renames = Renames::read(&f.files()).unwrap();
    assert_eq!(
        renames.list,
        [rename(FRIDAY, "a", "b"), rename(FRIDAY, "c", "d")]
    );
}

/// Bytes of the hour and day files.
fn layers_size(dir: &Path) -> (u64, u64) {
    let size = |prefix: &str| {
        std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_str().unwrap().starts_with(prefix))
            .map(|e| e.metadata().unwrap().len())
            .sum::<u64>()
    };
    (size("hours-"), size("day-"))
}

/// A small deterministic generator.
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
    /// About `ms`, spread over a few buckets.
    fn around(&mut self, ms: f64) -> f64 {
        ms * (0.5 + self.below(1000) as f64 / 500.0).powi(2)
    }
}

/// Five weeks of heavy use at UTC+8, written and merged the way the writer
/// does: every hour, on each of 3 networks, 20 outbounds carry flows (each
/// over TCP, 5 also over UDP) with typical transfers, and 100 nodes are
/// tested 12 times, as an automatic group probes its members. The tests
/// fill the hour's 128 test rows; the rest count in the networks' other
/// rows. Every flow goes to another 30-byte site, which keeps the hour's
/// and the day's target and visit rows full and changing (the shape's
/// limits); on the desktop the flows come from 40 apps, one in 41 from an
/// unknown system process. Each network's router answers 36 pings an
/// hour. Returns the bytes of the files after 7 days and after
/// five weeks.
fn heavy_use(desktop: bool) -> [u64; 2] {
    let limits = if desktop {
        TargetLimits::DESKTOP
    } else {
        TargetLimits::PHONE
    };
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    std::fs::create_dir_all(dir).unwrap();
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let networks: Vec<String> = (0..3).map(|i| name("network", i)).collect();
    let start = (FRIDAY / HOUR_MS) as i64;
    let hours = 36 * 24;
    let mut problems = Vec::new();
    let mut largest_hour = 0;
    let mut week = 0;
    let mut site = 0;
    for h in start..start + hours {
        let mut table = Table::new(h + 8, EAST);
        for network in &networks {
            for i in 0..20 {
                let outbound = name("node", i);
                let transports: &[Transport] = if i < 5 {
                    &[Transport::Tcp, Transport::Udp]
                } else {
                    &[Transport::Tcp]
                };
                for &transport in transports {
                    for _ in 0..12 {
                        let mut s = flow(network, &outbound, transport, 0.0);
                        s.values = [
                            None,
                            Some(rng.around(40.0)),
                            Some(rng.around(45.0)),
                            Some(rng.around(60.0)),
                            Some(rng.around(80.0)),
                            Some(rng.around(160.0)),
                        ];
                        s.processing_ms = Some(rng.around(60.0));
                        if rng.below(2) == 0 {
                            // A reused connection.
                            s.values[1] = None;
                            s.values[2] = None;
                        }
                        s.failed = (rng.below(30) == 0).then(|| rng.below(5) as u8);
                        s.up = rng.below(100_000);
                        s.down = rng.below(10_000_000);
                        table.add_flow(&s);
                        site += 1;
                        s.target = Some((FlowTargetKind::Domain, Arc::from(name("site", site))));
                        table.add_target(&s, limits.hour);
                        if desktop {
                            // 40 apps (and unknown processes) share the flows.
                            let app = rng.below(41);
                            s.origin = Some(if app < 40 {
                                (
                                    FlowOriginKind::App,
                                    Arc::from(format!("com.example.{}", name("app", app as usize))),
                                )
                            } else {
                                (FlowOriginKind::System, Arc::from("unknown"))
                            });
                            table.add_origin(&s);
                            table.add_visit(&s, limits.visits().hour);
                        }
                    }
                }
            }
            let answers: Vec<f64> = (0..36).map(|_| rng.around(4.0)).collect();
            table.add_router(network, &answers, 1);
            for i in 0..100 {
                for _ in 0..12 {
                    let result = if rng.below(20) == 0 {
                        failed(LatencyErrorKind::Timeout, rng.below(4) as usize)
                    } else {
                        test_result("", Some(rng.around(150.0) as u64))
                    };
                    table.add_test(network, &name("node", i), &Test::of(&result).unwrap());
                }
            }
        }
        for (_, row) in &mut table.flows.rows {
            row.transfer = Some(Box::new(transfer(false)));
        }
        let mut w = Writer::default();
        packed(&mut w, table.body());
        largest_hour = largest_hour.max(w.into_bytes().len());
        append(dir, &table).unwrap();
        let now_ms = (h as u64 + 1) * HOUR_MS;
        compact(dir, now_ms, EAST, limits, &mut problems).unwrap();
        if h == start + 7 * 24 - 1 {
            let (hours, days) = layers_size(dir);
            week = hours + days;
        }
    }
    assert!(problems.is_empty(), "{problems:?}");
    let (hour_files, day_files) = layers_size(dir);
    println!(
        "{}: 7 days {week} bytes; five weeks {hour_files} bytes of hour files, {day_files} \
         bytes of day files, {largest_hour} bytes for the largest hour, {} day files",
        if desktop { "desktop" } else { "phone" },
        days(dir, "day-").len()
    );
    assert_eq!(days(dir, "day-").len() as i64, DAY_DAYS + 1 - HOUR_DAYS);
    [week, hour_files + day_files]
}

#[test]
fn five_weeks_of_heavy_use_fit_the_disk_budget() {
    let [week, weeks] = heavy_use(false);
    assert!(week <= PHONE_DISK, "{week}");
    assert!(weeks <= PHONE_DISK, "{weeks}");
    let [week, weeks] = heavy_use(true);
    assert!(week <= DESKTOP_DISK, "{week}");
    assert!(weeks <= DESKTOP_DISK, "{weeks}");
}

/// The disk budgets of the hour and day files.
const DESKTOP_DISK: u64 = 6 << 20;
const PHONE_DISK: u64 = 2 << 20;

/// What recording costs: 100 000 finished flows from 40 apps through
/// [`Insight::record`] spread over the outbounds of a full hour, the same
/// flows added to the hour table alone, and 100 000 speed tests.
/// `cargo test --release -p rivulet-engine --lib -- --ignored --nocapture
/// recording_costs`
#[test]
#[ignore = "timing; prints the costs"]
fn recording_costs() {
    const N: usize = 100_000;
    let f = Fixture::new();
    let samples: Vec<Sample> = (0..FLOW_ROWS)
        .map(|i| {
            let mut s = flow(
                &name("network", i % 3),
                &name("node", i),
                Transport::Tcp,
                30.0 + i as f64,
            );
            s.origin = Some((FlowOriginKind::App, Arc::from(name("app", i % 40))));
            s.target = Some((FlowTargetKind::Domain, Arc::from(name("site", i))));
            s
        })
        .collect();
    f.insight.set_origins(true);
    let at = FRIDAY + 10 * MINUTE;
    for s in &samples {
        f.insight.record(s, at);
    }
    let start = std::time::Instant::now();
    for i in 0..N {
        f.insight.record(&samples[i % samples.len()], at);
    }
    let record = start.elapsed() / N as u32;
    let mut table = Table::new(0, 0);
    for s in &samples {
        table.add_flow(s);
        table.add_origin(s);
        table.add_target(s, LIMITS.hour);
    }
    let start = std::time::Instant::now();
    for i in 0..N {
        let s = std::hint::black_box(&samples[i % samples.len()]);
        table.add_flow(s);
        table.add_origin(s);
        table.add_target(s, LIMITS.hour);
    }
    let row = start.elapsed() / N as u32;
    let results: Vec<LatencyResult> = (0..TEST_ROWS)
        .map(|i| test_result(&name("node", i), Some(40 + i as u64)))
        .collect();
    let network = name("network", 0);
    let start = std::time::Instant::now();
    for i in 0..N {
        f.insight
            .record_test(&network, &results[i % results.len()], at);
    }
    let test = start.elapsed() / N as u32;
    println!("per flow: {record:?} recorded, {row:?} of it the hour table; per test: {test:?}");
}

fn origin_flow(network: &str, app: Option<&str>, failed: Option<u8>) -> Sample {
    let mut s = flow(network, "a", Transport::Tcp, 30.0);
    s.origin = Some(match app {
        Some(app) => (FlowOriginKind::App, Arc::from(app)),
        None => (FlowOriginKind::System, Arc::from("unknown")),
    });
    s.target = Some((FlowTargetKind::Domain, Arc::from("example.com")));
    s.failed = failed;
    s
}

fn origin_row<'a>(
    table: &'a Table,
    network: &str,
    kind: FlowOriginKind,
    key: Option<&str>,
) -> &'a rollups::CountRow {
    let n = table.networks.iter().position(|n| **n == *network).unwrap() as u16;
    &table
        .origins
        .iter()
        .find(|((m, k, o), _)| (*m, *k, o.as_deref()) == (n, kind, key))
        .unwrap()
        .1
}

#[test]
fn origins_count_in_their_rows_and_beyond_the_limit_in_their_networks_other_row() {
    let mut table = Table::new(491_000, EAST);
    table.add_origin(&origin_flow("home", Some("com.apple.Safari"), None));
    table.add_origin(&origin_flow("home", Some("com.apple.Safari"), Some(2)));
    table.add_origin(&origin_flow("home", None, None));
    table.add_origin(&origin_flow("cafe", None, Some(1)));
    let safari = origin_row(
        &table,
        "home",
        FlowOriginKind::App,
        Some("com.apple.Safari"),
    );
    assert_eq!((safari.flows, safari.failures), (2, [0, 0, 1, 0, 0]));
    assert_eq!((safari.up, safari.down), (40_000, 6_000_000));
    let unknown = origin_row(&table, "cafe", FlowOriginKind::System, Some("unknown"));
    assert_eq!((unknown.flows, unknown.failures[1]), (1, 1));
    for i in 0..rollups::ORIGIN_ROWS + 5 {
        table.add_origin(&origin_flow("home", Some(&format!("app{i}")), None));
    }
    // Safari, the two unknown processes and 93 more apps; the rest in the
    // network's other row of apps.
    assert_eq!(table.origins.len(), rollups::ORIGIN_ROWS + 1);
    let other = origin_row(&table, "home", FlowOriginKind::App, None);
    assert_eq!(other.flows, 8);
    // The kernel's own have rows of their own past the limit, and its
    // other row past theirs.
    for i in 0..rollups::RIVULET_ROWS + 1 {
        let mut s = origin_flow("home", None, None);
        s.origin = Some((FlowOriginKind::Rivulet, Arc::from(format!("purpose{i}"))));
        table.add_origin(&s);
    }
    assert_eq!(
        table.origins.len(),
        rollups::ORIGIN_ROWS + 1 + rollups::RIVULET_ROWS + 1
    );
    assert_eq!(
        origin_row(&table, "home", FlowOriginKind::Rivulet, None).flows,
        1
    );
    // A flow without an origin (from a handover by an earlier build)
    // counts in no origin.
    let mut s = origin_flow("home", None, None);
    s.origin = None;
    let before = table.origins.len();
    table.add_origin(&s);
    assert_eq!(table.origins.len(), before);
}

#[test]
fn records_with_the_app_rows_of_earlier_builds_drop_them() {
    let mut table = one_flow_hour(491_000, "home");
    let mut w = Writer::default();
    table.encode(&mut w);
    let mut bytes = w.into_bytes();
    // A record as written before the visits and the routers, whose two
    // empty lists end it.
    bytes.truncate(bytes.len() - 2);
    bytes[0] -= 2;
    let back = Table::decode(&mut Reader::new(&bytes), true).unwrap();
    assert_eq!(back, table);
    // A record as written before the origin and target rows: the two
    // empty lists at its end gone, and the record's length one byte
    // shorter for each.
    bytes.truncate(bytes.len() - 2);
    bytes[0] -= 2;
    let back = Table::decode(&mut Reader::new(&bytes), true).unwrap();
    assert_eq!(back, table);
    // Before the app rows too.
    let mut older = bytes.clone();
    older.truncate(older.len() - 2);
    older[0] -= 2;
    assert_eq!(
        Table::decode(&mut Reader::new(&older), true).unwrap(),
        table
    );
    // With an app row: network 0, the outbound string `a` (index 0 + 1)
    // as the app, transport `Any` and the row's record.
    let mut row = Writer::default();
    row.uint(0);
    row.uint(1);
    row.byte(0);
    row.record(|w| {
        for _ in 0..8 {
            w.uint(1);
        }
    });
    let row = row.into_bytes();
    let mut with_app = older.clone();
    with_app.push(1);
    with_app.extend_from_slice(&row);
    with_app.push(0);
    with_app[0] += 2 + row.len() as u8;
    assert_eq!(
        Table::decode(&mut Reader::new(&with_app), true).unwrap(),
        table
    );
    table.add_origin(&origin_flow("home", Some("x"), None));
    assert_ne!(back, table);
}

#[test]
fn only_platforms_that_tell_origins_keep_origin_rows() {
    let f = Fixture::new();
    let at = FRIDAY + 10 * MINUTE;
    f.insight.record(&origin_flow("home", Some("x"), None), at);
    assert_eq!(f.running().outbounds.origins.len(), 0);
    // Targets are kept everywhere.
    assert_eq!(f.running().outbounds.targets.len(), 1);
    f.insight.set_origins(true);
    f.insight.record(&origin_flow("home", Some("x"), None), at);
    f.insight.record(&origin_flow("home", None, None), at);
    assert_eq!(f.running().outbounds.origins.len(), 2);
    // Kept in current.bin across a restart.
    f.insight.flush(at).unwrap();
    let back = Fixture::open(f.dir.path(), &f.offset);
    let state = back.state.lock().unwrap();
    assert_eq!(state.outbounds.origins.len(), 2);
    assert_eq!(state.outbounds.targets.len(), 1);
}

#[test]
fn the_kernels_own_flows_count_among_the_origins_only() {
    let f = Fixture::new();
    f.insight.set_origins(true);
    let at = FRIDAY + 10 * MINUTE;
    let mut s = origin_flow("home", None, None);
    s.origin = Some((FlowOriginKind::Rivulet, Arc::from("subscriptions")));
    s.kernel = true;
    f.insight.record(&s, at);
    let state = f.running();
    assert_eq!(state.outbounds.origins.len(), 1);
    assert_eq!(state.outbounds.flows.len(), 0);
    assert_eq!(state.outbounds.targets.len(), 0);
    assert!(state.slot.entries.is_empty());
    assert!(state.hour.entries.is_empty());
}

#[test]
fn visits_are_kept_where_origins_are_and_survive_a_restart() {
    let f = Fixture::new();
    let at = FRIDAY + 10 * MINUTE;
    f.insight.record(&origin_flow("home", Some("x"), None), at);
    assert_eq!(f.running().outbounds.visits.len(), 0);
    f.insight.set_origins(true);
    f.insight.record(&origin_flow("home", Some("x"), None), at);
    f.insight
        .record(&origin_flow("home", Some("x"), Some(4)), at);
    let mut own = origin_flow("home", None, None);
    own.origin = Some((FlowOriginKind::Rivulet, Arc::from("subscriptions")));
    own.kernel = true;
    f.insight.record(&own, at);
    let expected = rollups::VisitRow {
        flows: 2,
        up: 40_000,
        down: 6_000_000,
    };
    let rows = |visits: &rollups::Visits| -> Vec<(String, String, rollups::VisitRow)> {
        visits
            .iter()
            .map(|((_, _, origin, domain), row)| (origin.to_string(), domain.to_string(), *row))
            .collect()
    };
    let kept = vec![("x".to_owned(), "example.com".to_owned(), expected)];
    assert_eq!(rows(&f.running().outbounds.visits), kept);
    f.insight.flush(at).unwrap();
    let back = Fixture::open(f.dir.path(), &f.offset);
    assert_eq!(rows(&back.state.lock().unwrap().outbounds.visits), kept);
}
