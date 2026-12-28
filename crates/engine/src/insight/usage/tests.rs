use super::super::Transport;
use super::*;

/// 2026-11-27 00:00:00 UTC.
const T0: u64 = 1_795_737_600_000;

fn hist(ms: f64, n: u32) -> Hist {
    let mut hist = Hist::default();
    hist.add_ms(ms, n);
    hist
}

/// About `ms`: the buckets are a fifth wide at most.
fn near(at: Option<f64>, ms: f64) -> bool {
    at.is_some_and(|at| (at / ms - 1.0).abs() < 0.2)
}

fn insight(offset_s: i32) -> (tempfile::TempDir, Insight) {
    let dir = tempfile::tempdir().unwrap();
    let (insight, problem) = Insight::with_offset(dir.path(), false, Box::new(move |_| offset_s));
    assert_eq!(problem, None);
    (dir, insight)
}

/// Every order of `items`.
fn orders<T: Clone>(items: &[T]) -> Vec<Vec<T>> {
    if items.is_empty() {
        return vec![Vec::new()];
    }
    (0..items.len())
        .flat_map(|i| {
            let mut rest = items.to_vec();
            let one = rest.remove(i);
            orders(&rest).into_iter().map(move |mut order| {
                order.insert(0, one.clone());
                order
            })
        })
        .collect()
}

#[test]
fn now_is_the_latest_stretch_with_enough_samples_in_any_order() {
    // Hours 0 to 3: the last two have 20 together, the first two are what
    // was before them, as is the hour outside the period.
    let hours = [
        (T0, true, hist(50.0, 30)),
        (T0 + HOUR_MS, true, hist(50.0, 9)),
        (T0 + 2 * HOUR_MS, true, hist(200.0, 12)),
        (T0 + 3 * HOUR_MS, true, hist(200.0, 8)),
        (T0 - HOUR_MS, false, hist(50.0, 5)),
    ];
    for order in orders(&hours) {
        let mut times = Times::default();
        for (at, inside, hist) in &order {
            times.add(*at, *inside, hist);
        }
        let time = times.measure(None, RESPONSE_STAGE, None);
        assert_eq!((time.samples, time.enough), (20, true));
        assert_eq!(time.from_ms, Some(T0 + 2 * HOUR_MS));
        assert!(near(time.now_ms, 200.0), "{time:?}");
        assert!(near(time.usual_ms, 50.0), "{time:?}");
        assert_eq!(times.before.total(), 44);
    }
}

#[test]
fn too_few_samples_give_no_number() {
    let mut times = Times::default();
    times.add(T0, true, &hist(200.0, 19));
    let time = times.measure(None, RESPONSE_STAGE, Some(&hist(50.0, 19)));
    assert_eq!((time.samples, time.enough), (19, false));
    assert_eq!((time.now_ms, time.usual_ms), (None, None));
    // One more of each.
    times.add(T0, true, &hist(200.0, 1));
    let time = times.measure(None, RESPONSE_STAGE, Some(&hist(50.0, 20)));
    assert!(time.enough && near(time.now_ms, 200.0) && near(time.usual_ms, 50.0));
    // Nothing at all starts nowhere.
    let none = Times::default().measure(None, RESPONSE_STAGE, None);
    assert_eq!(none, InsightMeasure::default());
}

#[test]
fn the_last_minutes_count_once_they_have_enough_and_a_problem_needs_five() {
    let mut times = Times::default();
    times.add(T0, true, &hist(50.0, 100));
    let recent = |needs, n| {
        let mut stages = Stages::default();
        stages.0[RESPONSE_STAGE] = hist(300.0, n);
        Recent {
            since_ms: T0 + 1,
            needs,
            stages,
        }
    };
    let at = |recent: Recent| times.measure(Some(&recent), RESPONSE_STAGE, None);
    let time = at(recent(ENOUGH, 19));
    assert!(near(time.now_ms, 50.0) && time.samples == 100, "{time:?}");
    let time = at(recent(ENOUGH, 20));
    assert!(near(time.now_ms, 300.0) && time.from_ms == Some(T0 + 1));
    let time = at(recent(ENOUGH_HELD, 4));
    assert!(near(time.now_ms, 50.0), "{time:?}");
    let time = at(recent(ENOUGH_HELD, 5));
    assert!(near(time.now_ms, 300.0) && time.samples == 5, "{time:?}");
}

#[test]
fn a_period_moves_out_to_whole_hours_and_local_days() {
    let now = T0 + 90 * 60_000;
    let (_dir, i) = insight(0);
    // Up to now, from within an hour.
    let span = i.span(Some(now - HOUR_MS), None, now).unwrap();
    assert_eq!((span.since, span.until), (T0, now));
    assert!(span.reaches_now());
    // A past one, to the hour's end.
    let span = i
        .span(Some(T0 - HOUR_MS - 1), Some(T0 - HOUR_MS + 1), now)
        .unwrap();
    assert_eq!((span.since, span.until), (T0 - 2 * HOUR_MS, T0));
    assert!(!span.reaches_now());
    // The hours of ten days ago are gone: the local day, here from 22:00
    // UTC on.
    let (_dir, i) = insight(2 * 3600);
    let at = T0 - 10 * DAY_MS;
    let span = i.span(Some(at), Some(at + HOUR_MS), now).unwrap();
    assert_eq!(
        (span.since, span.until),
        (at - 2 * HOUR_MS, at + 22 * HOUR_MS)
    );
    // The hour that starts this very moment belongs to a period up to now.
    let span = i.span(Some(T0 - HOUR_MS), None, T0).unwrap();
    let hour = At {
        day: hours::local_day(T0, 0),
        hour: Some((T0 / HOUR_MS) as i64),
        start_ms: T0,
    };
    assert!(span.covers(&hour));
    let past = i.span(Some(T0 - HOUR_MS), Some(T0), now).unwrap();
    assert!(!past.covers(&hour));
}

#[test]
fn one_slow_part_is_named_and_two_are_not() {
    let part = |leg, now: f64| InsightSegment {
        leg,
        time: InsightMeasure {
            samples: 20,
            enough: true,
            now_ms: Some(now),
            from_ms: Some(T0),
            usual_ms: Some(50.0),
            usual_low_ms: Some(40.0),
            usual_high_ms: Some(70.0),
        },
    };
    let node = |now| part(InsightLeg::Node, now);
    let site = |now| part(InsightLeg::Site, now);
    assert_eq!(
        slow_segment(&[node(55.0), site(200.0)]),
        Some(InsightLeg::Site)
    );
    assert_eq!(slow_segment(&[node(200.0), site(200.0)]), None);
    assert_eq!(slow_segment(&[node(55.0), site(60.0)]), None);
    // Half again as long, and 30 ms more.
    assert_eq!(slow_segment(&[node(79.0)]), None);
    assert_eq!(slow_segment(&[node(80.0)]), Some(InsightLeg::Node));
    // Without a number nothing is said.
    let mut unknown = node(200.0);
    unknown.time.now_ms = None;
    assert_eq!(slow_segment(&[unknown]), None);
}

/// A finished flow of a browser to `site` through `outbound`.
fn flow(site: &str, outbound: &str, ms: f64, bytes: u64) -> super::super::Sample {
    let mut s = hours::load::sample("home", outbound, Transport::Tcp, ms);
    s.key.subject = Subject::Domain(Arc::from(site));
    s.target = Some((FlowTargetKind::Domain, Arc::from(site)));
    s.origin = Some((FlowOriginKind::App, Arc::from("browser")));
    (s.up, s.down) = (0, bytes);
    s
}

#[test]
fn the_domains_of_a_site_count_together() {
    let (_dir, i) = insight(0);
    i.set_origins(true);
    let at = T0 + 60_000;
    for _ in 0..12 {
        i.record(&flow("googlevideo.com", "a", 90.0, 1000), at);
        i.record(&flow("youtube.com", "a", 90.0, 10), at);
    }
    i.record(&flow("one.test", "b", 90.0, 5), at);
    let ctx = Context::default();
    let holding = Holding::default();
    let sites = i
        .sites(&InsightSitesQuery::default(), &ctx, &holding, at, &Vec::new)
        .unwrap();
    let rows: Vec<(&str, u64)> = sites
        .sites
        .iter()
        .map(|s| (s.site.key.as_str(), s.counts.flows))
        .collect();
    assert_eq!(rows, [("youtube.com", 24), ("one.test", 1)]);
    // Neither has 20 on its own, together they do.
    assert!(sites.sites[0].response.enough);

    // By any of its domains it is the same, with the members it could go
    // through beside the one it does.
    let mut choices = Choices {
        current: None,
        group: Some("proxy".into()),
        members: vec!["b".into(), "a".into()],
        udp: HashMap::from([("a".into(), true), ("b".into(), false)]),
    };
    let query = InsightSiteQuery {
        site: "googlevideo.com".into(),
        ..InsightSiteQuery::default()
    };
    let detail = i
        .site(&query, &ctx, &holding, &choices, at, &Vec::new)
        .unwrap();
    assert_eq!(detail.usage.site.key, "youtube.com");
    assert_eq!(detail.domains, ["googlevideo.com", "youtube.com"]);
    assert_eq!(detail.apps.len(), 1);
    assert_eq!(detail.apps[0].flows, 24);
    let ways: Vec<_> = detail
        .outbounds
        .iter()
        .map(|o| (o.outbound.as_str(), o.current, o.response.enough, o.udp))
        .collect();
    assert_eq!(
        ways,
        [
            ("a", true, true, Some(true)),
            ("b", false, false, Some(false))
        ]
    );

    // Sent another way since: what is wrong with the way it went is not
    // what is wrong with the site now.
    let mut holding = Holding::default();
    let failing = Held {
        condition: InsightCondition::Failing,
        problem: 1,
        since_ms: T0,
        slow_in: None,
    };
    Holding::add(&mut holding.sites, "youtube.com".to_owned(), failing);
    let ask = |choices: &Choices| {
        let detail = i
            .site(&query, &ctx, &holding, choices, at, &Vec::new)
            .unwrap();
        let ways = detail.outbounds.into_iter();
        (
            detail.usage.outbound.unwrap(),
            detail.usage.condition,
            detail.usage.problem,
            ways.map(|o| (o.outbound, o.current)).collect::<Vec<_>>(),
        )
    };
    let ways = |a: &str, b: &str| vec![(a.to_owned(), true), (b.to_owned(), false)];
    assert_eq!(
        ask(&choices),
        (
            "a".into(),
            InsightCondition::Failing,
            Some(1),
            ways("a", "b")
        )
    );
    choices.current = Some("b".into());
    assert_eq!(
        ask(&choices),
        ("b".into(), InsightCondition::Fine, None, ways("b", "a"))
    );
}

#[test]
fn a_running_problem_lists_its_site_first_and_a_past_period_does_not() {
    let (_dir, i) = insight(0);
    let at = T0 + 60_000;
    i.record(&flow("big.test", "a", 90.0, 1000), at);
    i.record(&flow("small.test", "a", 90.0, 1), at);
    let mut holding = Holding::default();
    let held = |condition, problem| Held {
        condition,
        problem,
        since_ms: T0,
        slow_in: None,
    };
    let small = || "small.test".to_owned();
    Holding::add(&mut holding.sites, small(), held(InsightCondition::Slow, 1));
    Holding::add(
        &mut holding.sites,
        small(),
        held(InsightCondition::Failing, 2),
    );
    // The worse of two stands.
    Holding::add(&mut holding.sites, small(), held(InsightCondition::Slow, 3));
    let list = |query: &InsightSitesQuery, now| {
        i.sites(query, &Context::default(), &holding, now, &Vec::new)
            .unwrap()
            .sites
            .into_iter()
            .map(|s| (s.site.key, s.condition, s.problem))
            .collect::<Vec<_>>()
    };
    let fine = |site: &str| (site.to_owned(), InsightCondition::Fine, None);
    assert_eq!(
        list(&InsightSitesQuery::default(), at),
        [
            (small(), InsightCondition::Failing, Some(2)),
            fine("big.test")
        ]
    );
    let past = InsightSitesQuery {
        until_ms: Some(T0 + HOUR_MS),
        ..InsightSitesQuery::default()
    };
    assert_eq!(
        list(&past, T0 + 5 * HOUR_MS),
        [fine("big.test"), fine("small.test")]
    );
}
