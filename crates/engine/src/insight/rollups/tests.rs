use super::*;
use crate::insight::{
    Transport,
    codec::Writer,
    hours::{self, Table, load::sample},
};

/// A flow to `site` through `outbound` on `network`, `failed` in a stage
/// (an index into the failure stages).
fn to(network: &str, site: &str, outbound: &str, failed: Option<u8>) -> Sample {
    let mut s = sample(network, outbound, Transport::Tcp, 30.0);
    s.target = Some((FlowTargetKind::Domain, Arc::from(site)));
    s.failed = failed;
    s
}

fn target_row<'a>(table: &'a Table, network: &str, site: Option<&str>) -> Option<&'a TargetRow> {
    let n = table.networks.iter().position(|n| **n == *network).unwrap() as u16;
    table
        .targets
        .iter()
        .find(|((m, t, _), _)| *m == n && t.as_ref().map(|(_, k)| &**k) == site)
        .map(|(_, r)| r)
}

fn sites(table: &Table) -> Vec<&str> {
    table
        .targets
        .iter()
        .filter_map(|((_, t, _), _)| t.as_ref().map(|(_, k)| &**k))
        .collect()
}

#[test]
fn a_target_counts_the_stage_that_belongs_to_it() {
    let mut table = Table::new(0, 0);
    // Through a node: the node reaching the site (30 ms in every stage),
    // and its failures there.
    table.add_target(&to("home", "a.com", "node", None), 8);
    table.add_target(&to("home", "a.com", "node", Some(3)), 8);
    // Failing to connect to the node is not the site's.
    table.add_target(&to("home", "a.com", "node", Some(1)), 8);
    // Directly: connecting, and failing to.
    let mut direct = to("home", "a.com", "direct", Some(1));
    direct.direct = true;
    direct.values[1] = Some(80.0);
    table.add_target(&direct, 8);
    let rows: Vec<(&str, u32, u32, u64)> = table
        .targets
        .iter()
        .map(|((_, _, o), r)| {
            (
                o.as_deref().unwrap(),
                r.counts.flows,
                r.stage_failed,
                r.stage.total(),
            )
        })
        .collect();
    assert_eq!(rows, [("direct", 1, 1, 1), ("node", 3, 1, 3)]);
    let node = &table.targets.iter().nth(1).unwrap().1;
    assert_eq!(node.counts.failures, [0, 1, 0, 1, 0]);
    assert!((node.stage.quantile(0.5).unwrap() - 30.0).abs() < 5.0);
}

#[test]
fn a_full_hour_gives_up_the_target_not_seen_longest_without_failures() {
    let mut table = Table::new(0, 0);
    // a, b (failed), c, d; then a again: b and a are the newest but b
    // failed, so c goes first, then d.
    table.add_target(&to("home", "a", "n", None), 4);
    table.add_target(&to("home", "b", "n", Some(4)), 4);
    table.add_target(&to("home", "c", "n", None), 4);
    table.add_target(&to("office", "d", "n", None), 4);
    table.add_target(&to("home", "a", "n", None), 4);
    table.add_target(&to("home", "e", "n", None), 4);
    assert_eq!(sites(&table), ["a", "b", "e", "d"]);
    let other = target_row(&table, "home", None).unwrap();
    assert_eq!(other.counts.flows, 1);
    // d moves into its own network's other row.
    table.add_target(&to("home", "f", "n", None), 4);
    assert_eq!(sites(&table), ["a", "b", "e", "f"]);
    assert_eq!(target_row(&table, "office", None).unwrap().counts.flows, 1);
    // Once every row has failures, new targets count in the other row.
    for site in ["a", "e", "f"] {
        table.add_target(&to("home", site, "n", Some(4)), 4);
    }
    table.add_target(&to("home", "g", "n", None), 4);
    assert_eq!(sites(&table), ["a", "b", "e", "f"]);
    let other = target_row(&table, "home", None).unwrap();
    assert_eq!(other.counts.flows, 2);
    // Every flow is still counted once.
    let flows: u32 = table.targets.iter().map(|(_, r)| r.counts.flows).sum();
    assert_eq!(flows, 11);
}

#[test]
fn days_keep_their_limit_of_targets_the_newest_hours_first() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let limits = TargetLimits::of_hour(2);
    let first_day: i64 = 20_000;
    // Local day 20 000 at UTC: hours 0 and 1 with two sites each, hour 2
    // with a failure at an old site.
    let mut hour0 = Table::new(first_day * 24, 0);
    hour0.add_target(&to("home", "a", "n", None), 2);
    hour0.add_target(&to("home", "b", "n", Some(4)), 2);
    let mut hour1 = Table::new(first_day * 24 + 1, 0);
    hour1.add_target(&to("home", "c", "n", None), 2);
    hour1.add_target(&to("home", "d", "n", None), 2);
    let mut hour2 = Table::new(first_day * 24 + 2, 0);
    hour2.add_target(&to("home", "e", "n", None), 2);
    for table in [&hour0, &hour1, &hour2] {
        hours::append(dir, table).unwrap();
    }
    let now = ((first_day + hours::HOUR_DAYS + 1) * 86_400_000) as u64;
    let mut problems = Vec::new();
    hours::compact(dir, now, 0, limits, &mut problems).unwrap();
    assert!(problems.is_empty(), "{problems:?}");
    let day = hours::read_day(dir, first_day).unwrap().unwrap();
    // Four rows a day: a goes first (the oldest without failures), b
    // stays for its failure.
    assert_eq!(sites(&day), ["b", "c", "d", "e"]);
    assert_eq!(target_row(&day, "home", None).unwrap().counts.flows, 1);
    let flows: u32 = day.targets.iter().map(|(_, r)| r.counts.flows).sum();
    assert_eq!(flows, 5);
}

#[test]
fn origin_and_target_rows_round_trip() {
    let mut table = hours::load::full_hour(491_000, 8 * 3600, false, true);
    let mut s = to("home", "x.com", "n", Some(3));
    s.origin = Some((FlowOriginKind::Device, Arc::from("192.168.1.2")));
    table.add_origin(&s);
    table.add_target(&s, TargetLimits::DESKTOP.hour);
    // A flow whose node was replaced keeps its target without an outbound.
    s.key.outbound = None;
    table.add_target(&s, TargetLimits::DESKTOP.hour);
    let mut w = Writer::default();
    table.encode(&mut w);
    let bytes = w.into_bytes();
    let back = Table::decode(&mut Reader::new(&bytes), true).unwrap();
    assert_eq!(back, table);
    assert!(back.targets.len() > TargetLimits::DESKTOP.hour);
    assert!(back.origins.len() > ORIGIN_ROWS);
    assert_eq!(back.visits.len(), TargetLimits::DESKTOP.visits().hour);
    assert_eq!(back.routers.len(), 3);
    assert_eq!(back.routers.iter().next().unwrap().1.unanswered, 1);
}

#[test]
fn a_target_keeps_its_answer_and_its_own_part_of_it() {
    let mut table = Table::new(0, 0);
    let mut s = to("home", "a.com", "node", None);
    s.values[5] = Some(200.0);
    s.processing_ms = Some(120.0);
    table.add_target(&s, 8);
    // Not every flow tells the target's part.
    s.processing_ms = None;
    table.add_target(&s, 8);
    let row = target_row(&table, "home", Some("a.com")).unwrap();
    assert_eq!((row.response.total(), row.processing.total()), (2, 1));
    assert!((row.response.quantile(0.5).unwrap() - 200.0).abs() < 30.0);
    assert!((row.processing.quantile(0.5).unwrap() - 120.0).abs() < 20.0);

    // A row as earlier builds wrote it has neither.
    let mut w = Writer::default();
    row.counts.encode(&mut w);
    w.uint(u64::from(row.stage_failed));
    row.stage.encode(&mut w);
    let bytes = w.into_bytes();
    let old = TargetRow::decode(&mut Reader::new(&bytes)).unwrap();
    assert_eq!((&old.counts, &old.stage), (&row.counts, &row.stage));
    assert!(old.response.is_empty() && old.processing.is_empty());
}

#[test]
fn full_visits_give_up_the_pair_with_the_fewest_bytes() {
    let mut table = Table::new(0, 0);
    let mut visit = |app: &str, site: &str, down: u64| {
        let mut s = to("home", site, "n", None);
        s.origin = Some((FlowOriginKind::App, Arc::from(app)));
        (s.up, s.down) = (0, down);
        table.add_visit(&s, 3);
    };
    visit("mail", "a", 10);
    visit("mail", "b", 5);
    visit("web", "a", 7);
    // More of the smallest makes another the smallest.
    visit("mail", "b", 5);
    visit("web", "c", 100);
    let rows: Vec<(&str, &str, u64)> = table
        .visits
        .iter()
        .map(|((_, _, origin, site), row)| (&**origin, &**site, row.bytes()))
        .collect();
    assert_eq!(
        rows,
        [("mail", "a", 10), ("mail", "b", 10), ("web", "c", 100)]
    );
    // The targets' limits say how many.
    assert_eq!(
        TargetLimits::DESKTOP.visits().hour,
        TargetLimits::DESKTOP.hour / 2
    );
}

#[test]
fn equal_priorities_use_key_order_even_after_merges_and_slot_reuse() {
    let mut table = Table::new(0, 0);
    let mut row = TargetRow::default();
    row.counts.flows = 1;
    let key = |site: &str| (0, Some((FlowTargetKind::Domain, Arc::from(site))), None);
    for site in ["c", "b", "a", "d", "e"] {
        table.targets.merge(&key(site), &row, 3, 5);
    }
    assert_eq!(sites(&table), ["c", "d", "e"]);
    row.counts.failures[0] = 1;
    table.targets.merge(&key("c"), &row, 3, 5);
    row.counts.failures[0] = 0;
    table.targets.merge(&key("f"), &row, 3, 6);
    assert_eq!(sites(&table), ["c", "e", "f"]);
    assert_eq!(
        table
            .targets
            .iter()
            .map(|(_, r)| r.counts.flows)
            .sum::<u32>(),
        7
    );

    let mut visits = Visits::default();
    let key = |site: &str| (0, FlowOriginKind::App, Arc::from("app"), Arc::from(site));
    let row = VisitRow {
        flows: 1,
        up: 0,
        down: 1,
    };
    for site in ["c", "b", "a", "d", "c", "e"] {
        visits.merge(&key(site), &row, 3);
    }
    assert_eq!(
        visits
            .iter()
            .map(|(k, r)| (&*k.3, r.flows))
            .collect::<Vec<_>>(),
        [("c", 2), ("d", 1), ("e", 1)]
    );
}

#[test]
fn full_tables_update_only_the_eviction_path() {
    const LIMIT: usize = 127;
    const N: usize = 4096;
    let mut table = Table::new(0, 0);
    for i in 0..N {
        let mut s = to("home", &format!("{i:04}"), "n", (i == 0).then_some(1));
        s.origin = Some((FlowOriginKind::App, Arc::from("player")));
        table.add_target(&s, LIMIT);
        table.add_visit(&s, LIMIT);
    }
    assert_eq!(table.targets.len(), LIMIT + 1);
    assert_eq!(table.visits.len(), LIMIT);
    assert_eq!(
        target_row(&table, "home", None).unwrap().counts.flows as usize,
        N - LIMIT
    );
    assert_eq!(sites(&table)[0], "0000");
    assert_eq!(sites(&table)[1], "3970");
    assert_eq!(&*table.visits.iter().next().unwrap().0.3, "3969");
    // At most two initial builds (the first "other" adds a leaf), then
    // one path per replacement in trees no deeper than seven edges.
    for comparisons in [
        table.targets.rows.comparisons,
        table.visits.rows.comparisons,
    ] {
        assert!(
            comparisons > 0 && comparisons <= LIMIT * 2 + N * 7,
            "{comparisons}"
        );
    }
}

#[test]
fn high_cardinality_open_rows_keep_their_slots_in_either_order() {
    let dir = tempfile::tempdir().unwrap();
    let (insight, _) = crate::insight::Insight::with_offset(dir.path(), false, Box::new(|_| 0));
    insight.set_origins(true);
    let samples = (0..1024)
        .map(|i| {
            let mut s = to("home", &format!("{i:04}.test"), "n", None);
            s.origin = Some((FlowOriginKind::App, Arc::from("player")));
            s
        })
        .collect::<Vec<_>>();
    let forward = insight.open_table(samples.clone(), crate::insight::OpenRows::Site, 0);
    let reverse = insight.open_table(
        samples.into_iter().rev().collect(),
        crate::insight::OpenRows::Site,
        0,
    );
    assert_eq!(forward, reverse);
    for (i, (key, _)) in forward.targets.iter().enumerate() {
        assert_eq!(forward.targets.rows.find(key), Some(i));
        assert_eq!(reverse.targets.rows.find(key), Some(1023 - i));
    }
    for (i, (key, _)) in forward.visits.iter().enumerate() {
        assert_eq!(forward.visits.rows.find(key), Some(i));
        assert_eq!(reverse.visits.rows.find(key), Some(1023 - i));
    }
    assert_eq!(forward.targets.len(), 1024);
    assert_eq!(forward.visits.len(), 1024);
    assert_eq!(forward.origins.len(), 0);
    let encode = |table: &Table| {
        let mut w = Writer::default();
        table.encode(&mut w);
        w.into_bytes()
    };
    assert_eq!(encode(&forward), encode(&reverse));
}

#[test]
fn indexed_eviction_matches_a_linear_selection_after_updates_and_replacements() {
    use std::collections::BTreeMap;
    let mut seed = 42_u32;
    for limit in [0, 1, 2, 3, 8, 13, 32] {
        let mut visits = Visits::default();
        let mut expected = BTreeMap::<VisitKey, VisitRow>::new();
        for i in 0..1000 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let site = (seed >> 16) as usize % (limit * 2 + 1);
            let key: VisitKey = (
                0,
                FlowOriginKind::App,
                Arc::from("app"),
                Arc::from(site.to_string()),
            );
            let row = VisitRow {
                flows: 1,
                up: i % 4,
                down: (i / 3) % 4,
            };
            visits.merge(&key, &row, limit);
            if limit > 0 {
                if !expected.contains_key(&key) && expected.len() == limit {
                    let least = expected
                        .iter()
                        .min_by_key(|(_, row)| row.bytes())
                        .unwrap()
                        .0
                        .clone();
                    expected.remove(&least);
                }
                expected.entry(key).or_default().merge(&row);
            }
            if i % 17 == 0 || i == 999 {
                assert!(visits.iter().map(|(k, r)| (k, r)).eq(expected.iter()));
            }
        }
    }
}
