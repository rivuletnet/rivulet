use super::*;
use crate::insight::{
    DIR, Sample, Transport,
    hours::{Rename, Test, load::sample},
};
use rivulet_config::subscriptions::Process;

/// 2026-11-27 00:00:00 UTC.
const FRIDAY: u64 = 1_795_737_600_000;
/// UTC+8.
const EAST: i32 = 8 * 3600;
/// Friday 20:00 at UTC+8.
const NOW: u64 = FRIDAY + 12 * HOUR_MS;

/// The local day of [`NOW`].
fn today() -> i64 {
    hours::local_day(NOW, EAST)
}

fn hist(ms: f64, samples: u32) -> Hist {
    let mut h = Hist::default();
    h.add_ms(ms, samples);
    h
}

/// The days counted from 0 on which each of `hours` was slow.
fn slow_on(hours: &[usize], days: i64) -> SlowDays {
    let mut out = SlowDays::default();
    for &h in hours {
        out[h].extend(0..days);
    }
    out
}

#[test]
fn slow_hours_are_those_told_slow_on_two_days() {
    let never = SlowDays::default();
    let mut hours: [Hist; 24] = std::array::from_fn(|_| hist(50.0, 40));
    for h in [22, 23, 0, 1] {
        hours[h] = hist(150.0, 30);
    }
    let found = |node: &SlowDays, networks: &SlowDays| -> Vec<_> {
        slow_hours(&hours, node, networks)
            .iter()
            .map(|s| (s.start_hour, s.hours, s.cause, s.samples))
            .collect()
    };
    // However slow the hours look, nothing was told.
    assert!(found(&never, &never).is_empty());
    // One evening is an incident; two are one run across midnight.
    assert!(found(&slow_on(&[22, 23, 0, 1], 1), &never).is_empty());
    let evenings = slow_on(&[22, 23, 0, 1], 2);
    assert_eq!(
        found(&evenings, &never),
        [(22, 4, InsightSlowCause::Node, 120)]
    );
    // At 0 and 1 it was the local network, more often.
    assert_eq!(
        found(&evenings, &slow_on(&[0, 1], 3)),
        [
            (0, 2, InsightSlowCause::LocalNetwork, 60),
            (22, 2, InsightSlowCause::Node, 60)
        ]
    );
    // Told slow at noon twice, and yet no slower than usual on the whole.
    assert!(found(&slow_on(&[12], 2), &never).is_empty());
}

#[test]
fn a_slow_time_marks_each_hour_it_reached_into() {
    let mut days = SlowDays::default();
    // 23:50 to 01:10 at UTC+8.
    let started_ms = NOW + 3 * HOUR_MS + 50 * 60_000;
    let spell = Spell {
        node: None,
        network: None,
        started_ms,
        until_ms: started_ms + 80 * 60_000,
    };
    mark(&mut days, &spell, EAST);
    let marked: Vec<_> = (0..24)
        .filter(|&h| !days[h].is_empty())
        .map(|h| (h, days[h].first().copied().unwrap() - today()))
        .collect();
    assert_eq!(marked, [(0, 1), (1, 1), (23, 0)]);
}

/// An insight at UTC+8 with its tables written as the writer would.
struct Fixture {
    dir: tempfile::TempDir,
    insight: Insight,
    ctx: Context,
}

impl Fixture {
    /// Nodes `a`, `b` and `c` of subscription `air`, `x` and `y` in group
    /// `g`, and `direct`.
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (insight, warning) = Insight::with_offset(dir.path(), false, Box::new(|_| EAST));
        assert_eq!(warning, None);
        let mut ctx = Context::default();
        for (node, original) in [("a", "香港 01 (IPLC)"), ("b", "b.1"), ("c", "c")] {
            ctx.subscription.insert(node.into(), "air".into());
            ctx.original.insert(node.into(), original.into());
        }
        ctx.groups
            .push(vec!["x".into(), "y".into(), "direct".into()]);
        ctx.direct.insert("direct".into());
        std::fs::create_dir_all(dir.path().join(DIR)).unwrap();
        Fixture { dir, insight, ctx }
    }
    fn files(&self) -> std::path::PathBuf {
        self.dir.path().join(DIR)
    }
    /// Saves `table` as a finished hour.
    fn save(&self, table: &Table) {
        assert!(hours::append(&self.files(), table).unwrap().is_none());
    }
    fn nodes(&self, days: Option<u32>) -> InsightNodes {
        self.query_nodes(InsightNodesQuery {
            days,
            ..InsightNodesQuery::default()
        })
    }
    fn query_nodes(&self, query: InsightNodesQuery) -> InsightNodes {
        self.insight.nodes(&query, &self.ctx, NOW).unwrap()
    }
    fn verdict(&self, outbound: &str) -> Option<InsightNodeVerdict> {
        let nodes = self.nodes(None);
        nodes
            .nodes
            .into_iter()
            .find(|n| n.outbound == outbound)
            .and_then(|n| n.verdict)
    }
}

/// Local hour `hour` of the day `days_ago` days before today.
fn local_hour(days_ago: i64, hour: i64) -> i64 {
    (today() - days_ago) * 24 + hour
}

fn flow(network: &str, outbound: &str, ms: f64) -> Sample {
    sample(network, outbound, Transport::Tcp, ms)
}

fn failed_flow(network: &str, outbound: &str) -> Sample {
    let mut s = flow(network, outbound, 0.0);
    s.values = [None; crate::insight::STAGES];
    s.failed = Some(1);
    s
}

const PASSED: Test = Test {
    failed: None,
    latency_ms: Some(80.0),
};
const FAILED: Test = Test {
    failed: Some(1),
    latency_ms: None,
};

/// On `network`, `days` days back, at 10:00: `tries` failed tests of
/// `failing` and a successful one of each of `working`.
fn day_of_tests(
    f: &Fixture,
    network: &str,
    days_ago: i64,
    failing: &str,
    tries: usize,
    working: &[&str],
) {
    let mut t = Table::new(local_hour(days_ago, 10), EAST);
    for _ in 0..tries {
        t.add_test(network, failing, &FAILED);
    }
    for o in working {
        t.add_test(network, o, &PASSED);
    }
    f.save(&t);
}

#[test]
fn a_node_failing_for_a_week_while_its_subscription_works_gets_an_exclude_step() {
    let f = Fixture::new();
    for days_ago in [1, 3, 5] {
        day_of_tests(&f, "home", days_ago, "a", 2, &["b"]);
    }
    let nodes = f.nodes(None);
    let a = nodes.nodes.iter().find(|n| n.outbound == "a").unwrap();
    assert_eq!(a.subscription.as_deref(), Some("air"));
    assert_eq!(
        (a.tests.attempts, a.tests.succeeded, a.flows.attempts),
        (6, 0, 0)
    );
    assert_eq!(
        a.verdict,
        Some(InsightNodeVerdict {
            kind: InsightNodeVerdictKind::LongFailing,
            days: 3,
            attempts: 6,
            networks: vec![InsightNodeFailedOn {
                network: "home".into(),
                days: 3,
                attempts: 6,
            }],
        })
    );
    assert_eq!(
        nodes.suggestions,
        [InsightNodeSuggestion {
            subscription: "air".into(),
            step: ProcessStep::Exclude(r"^(?:香港 01 \(IPLC\))$".into()),
            nodes: vec!["a".into()],
        }]
    );
    // The step compiles, as `subscription.preview` will.
    Process::compile(vec![nodes.suggestions[0].step.clone()]).unwrap();
    assert_eq!(nodes.since_day, hours::date(today() - 6));
    assert_eq!(nodes.until_day, hours::date(today()));
    // b succeeded: no verdict.
    let b = nodes.nodes.iter().find(|n| n.outbound == "b").unwrap();
    assert_eq!(
        (b.tests.attempts, b.tests.succeeded, &b.verdict),
        (3, 3, &None)
    );
}

#[test]
fn failing_for_a_week_needs_three_days_and_six_tries() {
    // Two days, six tries.
    let f = Fixture::new();
    day_of_tests(&f, "home", 1, "a", 3, &["b"]);
    day_of_tests(&f, "home", 2, "a", 3, &["b"]);
    assert_eq!(f.verdict("a"), None);
    // Three days, five tries.
    let f = Fixture::new();
    day_of_tests(&f, "home", 1, "a", 1, &["b"]);
    day_of_tests(&f, "home", 2, "a", 2, &["b"]);
    day_of_tests(&f, "home", 3, "a", 2, &["b"]);
    assert_eq!(f.verdict("a"), None);
    // A day before the week does not count.
    let f = Fixture::new();
    for days_ago in [1, 2, 7] {
        day_of_tests(&f, "home", days_ago, "a", 2, &["b"]);
    }
    assert_eq!(f.verdict("a"), None);
    // One success in the week clears it.
    let f = Fixture::new();
    for days_ago in [1, 2, 3, 4] {
        day_of_tests(&f, "home", days_ago, "a", 2, &["b"]);
    }
    day_of_tests(&f, "home", 5, "b", 0, &["a"]);
    assert_eq!(f.verdict("a"), None);
}

#[test]
fn failing_for_a_week_needs_another_node_to_work_the_same_day() {
    // Nothing else of the subscription worked: the network or the
    // provider, not the node. A node outside the subscription does not
    // count either.
    let f = Fixture::new();
    for days_ago in [1, 2, 3] {
        day_of_tests(&f, "home", days_ago, "a", 2, &["x"]);
    }
    assert_eq!(f.verdict("a"), None);
    // Another node worked on two of the days only.
    let f = Fixture::new();
    day_of_tests(&f, "home", 1, "a", 2, &["b"]);
    day_of_tests(&f, "home", 2, "a", 2, &["c"]);
    day_of_tests(&f, "home", 3, "a", 2, &[]);
    day_of_tests(&f, "home", 4, "b", 0, &["b"]);
    assert_eq!(f.verdict("a"), None);
    // Outside subscriptions, the groups the node is in are the control.
    let f = Fixture::new();
    for days_ago in [1, 2, 3] {
        day_of_tests(&f, "home", days_ago, "x", 2, &["y"]);
    }
    let x = f.verdict("x").unwrap();
    assert_eq!(x.kind, InsightNodeVerdictKind::LongFailing);
    // ... and it has no subscription to clean.
    assert!(f.nodes(None).suggestions.is_empty());
    // Connecting directly is not a node.
    let f = Fixture::new();
    for days_ago in [1, 2, 3] {
        day_of_tests(&f, "home", days_ago, "x", 2, &["direct"]);
    }
    assert_eq!(f.verdict("x"), None);
}

#[test]
fn a_captive_portal_network_is_no_evidence() {
    let mut f = Fixture::new();
    for days_ago in [1, 2, 3] {
        day_of_tests(&f, "cafe", days_ago, "a", 2, &["b"]);
    }
    assert!(f.verdict("a").is_some());
    f.ctx
        .conclusions
        .insert("cafe".into(), vec![InsightNetworkConclusion::CaptivePortal]);
    assert_eq!(f.verdict("a"), None);
}

#[test]
fn a_node_working_on_another_network_fails_on_one_network_only() {
    let f = Fixture::new();
    for days_ago in [1, 2, 3] {
        day_of_tests(&f, "office", days_ago, "a", 2, &["b"]);
    }
    let mut t = Table::new(local_hour(2, 9), EAST);
    t.add_flow(&flow("home", "a", 40.0));
    f.save(&t);
    let v = f.verdict("a").unwrap();
    assert_eq!(v.kind, InsightNodeVerdictKind::FailingOnNetwork);
    assert_eq!(
        v.networks,
        [InsightNodeFailedOn {
            network: "office".into(),
            days: 3,
            attempts: 6,
        }]
    );
    // Shown, without a step.
    assert!(f.nodes(None).suggestions.is_empty());
}

#[test]
fn real_flows_fail_by_resolving_connecting_or_tls_only() {
    let f = Fixture::new();
    let mut t = Table::new(local_hour(1, 9), EAST);
    for stage in 0..5u8 {
        let mut s = failed_flow("home", "a");
        s.failed = Some(stage);
        t.add_flow(&s);
    }
    t.add_flow(&flow("home", "a", 40.0));
    f.save(&t);
    let nodes = f.nodes(None);
    let a = &nodes.nodes[0];
    // Failing to confirm or in the transfer is the site's or the flow's.
    assert_eq!((a.flows.attempts, a.flows.succeeded), (6, 3));
}

#[test]
fn queries_follow_renames_and_read_memory_hour_and_day_files() {
    let f = Fixture::new();
    // Ten days back, kept by the day once compacted.
    let mut old = Table::new(local_hour(10, 9), EAST);
    old.add_flow(&flow("home", "old-a", 40.0));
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
    assert_eq!(hours::days(&f.files(), "day-"), [today() - 10]);
    // Renamed to `a` a day later; a saved hour after the rename.
    let renamed_at = FRIDAY - 9 * DAY_MS;
    hours::Renames::save(
        &f.files(),
        &[Rename {
            at_ms: renamed_at,
            old: "old-a".into(),
            new: "a".into(),
        }],
        NOW,
    )
    .unwrap();
    let mut saved = Table::new(local_hour(1, 9), EAST);
    saved.add_flow(&flow("home", "a", 40.0));
    f.save(&saved);
    // The running hour, and a rename the writer has not saved yet.
    f.insight
        .record(&flow("home", "new-a", 40.0), NOW - HOUR_MS / 2);
    f.insight.renamed([("new-a", Some("a"))], NOW - HOUR_MS / 4);

    let nodes = f.nodes(Some(14));
    assert_eq!(nodes.nodes.len(), 1, "{nodes:?}");
    assert_eq!(nodes.nodes[0].outbound, "a");
    assert_eq!(nodes.nodes[0].flows.attempts, 3);
    // The default week has no day file.
    assert_eq!(f.nodes(None).nodes[0].flows.attempts, 2);

    let node = f
        .insight
        .node(
            &InsightNodeQuery {
                outbound: "a".into(),
                network: None,
                days: Some(14),
            },
            &f.ctx,
            NOW,
        )
        .unwrap();
    assert_eq!(node.series.days.len(), 14);
    let flows: Vec<u64> = node.series.days.iter().map(|d| d.flows.attempts).collect();
    let mut expected = vec![0; 14];
    expected[13 - 10] = 1;
    expected[13 - 1] = 1;
    expected[13] = 1;
    assert_eq!(flows, expected);
    assert_eq!(node.series.days[13].day, hours::date(today()));
    // By hour, the last 7 days of hours: 9:00 yesterday and 19:00 today.
    assert_eq!(node.hour_stage, InsightStage::NodeRtt);
    let hours: Vec<(u8, u64)> = node
        .series
        .hours
        .iter()
        .filter(|h| h.samples > 0)
        .map(|h| (h.hour, h.samples))
        .collect();
    assert_eq!(hours, [(9, 1), (19, 1)]);
    assert_eq!(node.networks.len(), 1);
    assert_eq!(node.networks[0].network, "home");
}

#[test]
fn the_node_query_splits_networks() {
    let f = Fixture::new();
    let mut t = Table::new(local_hour(1, 9), EAST);
    for _ in 0..3 {
        t.add_flow(&flow("home", "a", 40.0));
    }
    t.add_flow(&flow("office", "a", 90.0));
    t.add_test("office", "a", &PASSED);
    f.save(&t);
    let query = |network: Option<&str>| {
        f.insight
            .node(
                &InsightNodeQuery {
                    outbound: "a".into(),
                    network: network.map(Into::into),
                    days: None,
                },
                &f.ctx,
                NOW,
            )
            .unwrap()
    };
    let all = query(None);
    let networks: Vec<&str> = all.networks.iter().map(|n| n.network.as_str()).collect();
    assert_eq!(networks, ["home", "office"]);
    let yesterday = &all.series.days[5];
    assert_eq!((yesterday.flows.attempts, yesterday.tests.attempts), (4, 1));
    assert!(yesterday.test_latency.is_some());
    let office = query(Some("office"));
    assert_eq!(office.networks.len(), 1);
    assert_eq!(office.series.days[5].flows.attempts, 1);
    // An outbound without data.
    let none = f
        .insight
        .node(
            &InsightNodeQuery {
                outbound: "zz".into(),
                network: None,
                days: Some(3),
            },
            &f.ctx,
            NOW,
        )
        .unwrap();
    assert_eq!(none.series.days.len(), 3);
    assert!(none.networks.is_empty() && none.verdict.is_none());
}

#[test]
fn a_subscription_lists_its_nodes_without_data_too() {
    let f = Fixture::new();
    let mut t = Table::new(local_hour(1, 9), EAST);
    t.add_flow(&flow("home", "a", 40.0));
    t.add_flow(&flow("home", "x", 40.0));
    t.add_flow(&flow("home", "direct", 10.0));
    f.save(&t);
    assert_eq!(
        f.nodes(None)
            .nodes
            .iter()
            .map(|n| n.outbound.as_str())
            .collect::<Vec<_>>(),
        ["a", "x"]
    );
    let air = f.query_nodes(InsightNodesQuery {
        subscription: Some("air".into()),
        ..InsightNodesQuery::default()
    });
    let names: Vec<&str> = air.nodes.iter().map(|n| n.outbound.as_str()).collect();
    assert_eq!(names, ["a", "b", "c"]);
    let office = f.query_nodes(InsightNodesQuery {
        network: Some("office".into()),
        ..InsightNodesQuery::default()
    });
    assert!(office.nodes.is_empty());
}

#[test]
fn days_and_periods_are_bounded() {
    let f = Fixture::new();
    for days in [0, MAX_DAYS + 1] {
        let e = f
            .insight
            .nodes(
                &InsightNodesQuery {
                    days: Some(days),
                    ..InsightNodesQuery::default()
                },
                &f.ctx,
                NOW,
            )
            .unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
    }
    assert_eq!(f.nodes(Some(MAX_DAYS)).since_day, hours::date(today() - 34));
    for (since, until) in [(NOW, NOW - 1), (NOW - 36 * DAY_MS, NOW)] {
        let e = f
            .insight
            .networks(
                &InsightNetworksQuery {
                    since_ms: Some(since),
                    until_ms: Some(until),
                },
                &f.ctx,
                NOW,
            )
            .unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
    }
}

/// On `network` an hour of `n` flows through each of `nodes` at `ms`.
fn hour_of_flows(t: &mut Table, network: &str, nodes: &[&str], ms: f64, n: usize) {
    for o in nodes {
        for _ in 0..n {
            t.add_flow(&flow(network, o, ms));
        }
    }
}

fn networks(f: &Fixture) -> InsightNetworks {
    f.insight
        .networks(&InsightNetworksQuery::default(), &f.ctx, NOW)
        .unwrap()
}

#[test]
fn a_network_is_slower_when_most_common_nodes_are() {
    let mut f = Fixture::new();
    let mut t = Table::new(local_hour(1, 9), EAST);
    hour_of_flows(&mut t, "home", &["a", "b"], 200.0, 20);
    hour_of_flows(&mut t, "office", &["a", "b"], 60.0, 20);
    hour_of_flows(&mut t, "home", &["direct"], 10.0, 5);
    f.save(&t);
    f.ctx.current = Some("office".into());
    f.ctx.kinds.insert("home".into(), NetworkKind::Wifi);
    let n = networks(&f);
    let ids: Vec<&str> = n.networks.iter().map(|n| n.network.as_str()).collect();
    assert_eq!(ids, ["office", "home"]);
    let home = &n.networks[1];
    assert_eq!(home.kind, Some(NetworkKind::Wifi));
    assert_eq!((home.flows, home.node_flows, home.node_failed), (45, 40, 0));
    assert_eq!((home.days, home.hours), (1, 1));
    assert!(home.direct_connect.is_some());
    assert_eq!(home.paired.nodes.len(), 2);
    assert!(home.paired.median_ratio.unwrap() > 2.5);
    assert_eq!(
        home.verdicts,
        [InsightNetworkVerdict::Slower {
            nodes: 2,
            slower: 2
        }]
    );
    assert!(n.networks[0].verdicts.is_empty());
}

#[test]
fn one_common_node_tells_nothing_about_the_network() {
    let f = Fixture::new();
    let mut t = Table::new(local_hour(1, 9), EAST);
    hour_of_flows(&mut t, "home", &["a"], 200.0, 20);
    hour_of_flows(&mut t, "office", &["a"], 60.0, 20);
    // b on one side only; c with too few samples on the other.
    hour_of_flows(&mut t, "home", &["b"], 200.0, 20);
    hour_of_flows(&mut t, "home", &["c"], 200.0, 20);
    hour_of_flows(&mut t, "office", &["c"], 60.0, (MIN_SAMPLES - 1) as usize);
    f.save(&t);
    let n = networks(&f);
    let home = n.networks.iter().find(|n| n.network == "home").unwrap();
    assert_eq!(home.paired.nodes.len(), 1);
    assert!(home.verdicts.is_empty());
}

#[test]
fn a_network_fails_more_by_the_rule_of_failing_more() {
    let f = Fixture::new();
    let mut t = Table::new(local_hour(1, 9), EAST);
    hour_of_flows(&mut t, "home", &["a"], 60.0, 30);
    for _ in 0..10 {
        t.add_flow(&failed_flow("home", "a"));
    }
    hour_of_flows(&mut t, "office", &["a"], 60.0, 100);
    t.add_flow(&failed_flow("office", "a"));
    f.save(&t);
    let n = networks(&f);
    let home = n.networks.iter().find(|n| n.network == "home").unwrap();
    assert_eq!(
        home.verdicts,
        [InsightNetworkVerdict::FailingMore {
            failed: 10,
            flows: 40,
            others_rate: 1.0 / 101.0,
        }]
    );
    // Only one network: nothing to compare with.
    let f = Fixture::new();
    let mut t = Table::new(local_hour(1, 9), EAST);
    for _ in 0..10 {
        t.add_flow(&failed_flow("home", "a"));
    }
    f.save(&t);
    assert!(networks(&f).networks[0].verdicts.is_empty());
}

#[test]
fn the_networks_period_reads_the_hours_in_it() {
    let f = Fixture::new();
    let mut t = Table::new(local_hour(2, 9), EAST);
    hour_of_flows(&mut t, "home", &["a"], 60.0, 3);
    f.save(&t);
    let mut t = Table::new(local_hour(1, 9), EAST);
    hour_of_flows(&mut t, "home", &["a"], 60.0, 5);
    f.save(&t);
    let start = (local_hour(1, 9) * 3600 - i64::from(EAST)) as u64 * 1000;
    let n = f
        .insight
        .networks(
            &InsightNetworksQuery {
                since_ms: Some(start),
                until_ms: None,
            },
            &f.ctx,
            NOW,
        )
        .unwrap();
    assert_eq!(n.networks[0].flows, 5);
    assert_eq!(n.until_ms, NOW);
}

#[test]
fn results_say_when_hours_or_renames_are_incomplete() {
    let f = Fixture::new();
    let mut t = Table::new(local_hour(3, 9), EAST);
    t.add_flow(&flow("home", "a", 40.0));
    f.save(&t);
    assert!(!f.nodes(None).incomplete);
    assert!(!networks(&f).incomplete);
    // Renames dropped after the hour: its rows may miss some.
    let renames: Vec<Rename> = (0..4097u64)
        .map(|i| Rename {
            at_ms: NOW - 2 * DAY_MS + i,
            old: format!("o{i}").into(),
            new: format!("n{i}").into(),
        })
        .collect();
    hours::Renames::save(&f.files(), &renames, NOW).unwrap();
    assert!(f.nodes(None).incomplete);
    // Not before the renames: nothing missing.
    let mut t = Table::new(local_hour(0, 9), EAST);
    t.add_flow(&flow("home", "a", 40.0));
    f.save(&t);
    let since = NOW - DAY_MS / 2;
    let recent = f
        .insight
        .networks(
            &InsightNetworksQuery {
                since_ms: Some(since),
                until_ms: None,
            },
            &f.ctx,
            NOW,
        )
        .unwrap();
    assert_eq!(recent.networks[0].flows, 1);
    assert!(!recent.incomplete);

    // An hour with flows not counted.
    let f = Fixture::new();
    let mut t = Table::new(local_hour(1, 9), EAST);
    t.add_flow(&flow("home", "a", 40.0));
    t.dropped = 3;
    f.save(&t);
    assert!(f.nodes(None).incomplete);
    assert!(networks(&f).incomplete);
}

#[test]
fn reusing_a_removed_subscription_name_does_not_inherit_an_exclusion() {
    let f = Fixture::new();
    for day in [2, 3, 5] {
        day_of_tests(&f, "home", day, "a", 2, &["b"]);
    }
    assert_eq!(f.nodes(None).suggestions.len(), 1);
    f.insight.renamed([("a", None)], NOW - DAY_MS);
    assert!(f.nodes(None).suggestions.is_empty());
    f.insight.flush(NOW).unwrap();
    let (next, warning) = Insight::with_offset(f.dir.path(), false, Box::new(|_| EAST));
    assert_eq!(warning, None);
    let f = Fixture { insight: next, ..f };
    day_of_tests(&f, "home", 0, "a", 1, &["b"]);
    let nodes = f.nodes(None);
    assert!(nodes.suggestions.is_empty());
    let a = nodes.nodes.iter().find(|n| n.outbound == "a").unwrap();
    assert_eq!(a.tests.attempts, 1);
}
