//! The problems kept of what the inferences and conclusions said, and the
//! period queries beside them.
use super::*;
use rivulet_control::types::{
    ConclusionObjectKind, FlowOriginKind, InsightCondition, InsightLeg, InsightOriginsQuery,
    InsightOutboundUsage, InsightOutboundUsageQuery, InsightOverview, InsightOverviewQuery,
    InsightProblem, InsightProblemDetail, InsightProblemKind, InsightProblemQuery, InsightProblems,
    InsightProblemsQuery, InsightServicesQuery, InsightSiteDetail, InsightSiteQuery, InsightSites,
    InsightSitesQuery,
};

const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;

macro_rules! ask {
    ($s:expr, $method:ident, $query:expr) => {{
        match $s.f.engine.handle(Request::$method($query)).await {
            Ok(Reply::$method(reply)) => reply,
            other => panic!("{}: {other:?}", stringify!($method)),
        }
    }};
}

impl Scenario {
    pub(super) async fn problems(&self) -> InsightProblems {
        ask!(self, InsightProblemsMethod, InsightProblemsQuery::default())
    }
    async fn problem(&self, id: u64) -> InsightProblemDetail {
        ask!(self, InsightProblemMethod, InsightProblemQuery { id })
    }
    async fn sites(&self) -> InsightSites {
        ask!(self, InsightSitesMethod, InsightSitesQuery::default())
    }
    async fn site(&self, site: &str) -> InsightSiteDetail {
        ask!(
            self,
            InsightSiteMethod,
            InsightSiteQuery {
                site: site.into(),
                ..InsightSiteQuery::default()
            }
        )
    }
    async fn outbound_usage(&self, outbound: Option<&str>) -> InsightOutboundUsage {
        ask!(
            self,
            InsightOutboundUsageMethod,
            InsightOutboundUsageQuery {
                outbound: outbound.map(str::to_owned),
                ..InsightOutboundUsageQuery::default()
            }
        )
    }
    async fn overview(&self) -> InsightOverview {
        ask!(self, InsightOverviewMethod, InsightOverviewQuery::default())
    }

    /// Stops the kernel and starts it again on the same state, `minutes`
    /// after the hour.
    async fn restarted(self, minutes: u64) -> Self {
        let Scenario {
            f,
            now,
            hour,
            quick_ms,
        } = self;
        f.stop().await;
        now.store(hour + minutes * MINUTE, Ordering::SeqCst);
        let mut opts = options(&f.dir);
        opts.platform = Some(Platform::new(Arc::new(|_| Ok(())), None, wifi()));
        let clock = now.clone();
        opts.clock = Some(Clock(Arc::new(move || clock.load(Ordering::SeqCst))));
        let engine = rivulet_engine::Engine::start(f.hub.registry(), opts, &config())
            .await
            .unwrap();
        let s = Scenario {
            f: Fixture { engine, ..f },
            now,
            hour,
            quick_ms,
        };
        s.network().await;
        s
    }

    /// Node `a` slow from [`FAULT`] on, and told so: the second it was.
    async fn slow_node() -> (Self, u64) {
        let s = Self::start().await;
        let sites = [
            domain("one.test", 443),
            domain("two.test", 443),
            domain("three.b.test", 443),
        ];
        for target in &sites {
            s.flows(target, USUAL, 1, false).await;
        }
        s.reference().await;
        // Something to see on the way before it.
        for minute in [68, 74] {
            s.at(minute);
            for target in &sites {
                s.flows(target, 8, 1, false).await;
            }
        }
        let (_, at) = s
            .told(FAULT, async |s, second| {
                let [one, two, three] = &sites;
                mixed(s, second, &[one, two], &[three]).await;
            })
            .await;
        // Written down right after it was told.
        tokio::time::sleep(Duration::from_millis(50)).await;
        (s, at)
    }
}

fn affected(p: &InsightProblem) -> Vec<&str> {
    let mut sites: Vec<&str> = p
        .sites
        .iter()
        .filter(|s| s.condition != InsightCondition::Fine)
        .map(|s| s.site.key.as_str())
        .collect();
    sites.sort_unstable();
    sites
}

/// The whole life of a problem: a node gets slower, recovers, the kernel
/// restarts, and days later the day still lists it with the sites it
/// slowed.
#[tokio::test]
async fn a_slow_node_is_listed_days_later_with_the_sites_it_slowed() {
    let (s, at) = Scenario::slow_node().await;
    let found = s.problems().await;
    let [running] = &found.problems[..] else {
        panic!("{found:#?}")
    };
    assert_eq!(running.kind, InsightProblemKind::Slow);
    assert_eq!(running.text.as_deref(), Some("problem.slow"));
    assert_eq!(running.object.kind, ConclusionObjectKind::Node);
    assert_eq!(running.object.name, "a");
    assert_eq!(running.started_ms, s.hour + FAULT * 1000);
    assert_eq!(running.ended_ms, None);
    assert_eq!(affected(running), ["one.test", "two.test"]);
    assert_eq!(running.sites_total, 2);
    let one = &running.sites[0].response;
    assert!(one.enough && one.now_ms.unwrap() > 100.0, "{one:?}");
    assert!(s.is_quick(one.usual_ms.unwrap()), "{one:?}");
    let id = running.id;

    // The lists say so while it runs, of what it affects and nothing else.
    let sites = s.sites().await;
    let conditions: Vec<_> = sites
        .sites
        .iter()
        .map(|s| (s.site.key.as_str(), s.condition, s.problem))
        .collect();
    assert!(
        conditions[..2]
            .iter()
            .all(|(_, c, p)| *c == InsightCondition::Slow && *p == Some(id)),
        "{conditions:?}"
    );
    assert!(
        conditions[2..]
            .iter()
            .all(|(_, c, p)| *c == InsightCondition::Fine && p.is_none()),
        "{conditions:?}"
    );
    let outbounds = s.outbound_usage(None).await.outbounds;
    assert_eq!(
        (outbounds[0].outbound.as_str(), outbounds[0].condition),
        ("a", InsightCondition::Slow)
    );

    // What is told began when it was told.
    let began = loop {
        if let [item, ..] = &s.attention().await[..] {
            break item.since_ms;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };

    // It recovers. That shows only after a while, during which it lasts no
    // longer.
    let sites = ["one.test", "two.test", "three.b.test"].map(|site| domain(site, 443));
    let recovering = async |s: &Scenario, second| {
        mixed(s, second, &[], &sites.each_ref()).await;
    };
    let last = s.hour + (at - at % 3) * 1000;
    let mut events =
        s.f.engine
            .events()
            .subscribe(&[EventKind::ConclusionEnded, EventKind::AttentionResolved]);
    for second in at + 1..at + 7 {
        s.second(second);
        recovering(&s, second).await;
        s.findings().await;
    }
    let found = s.problems().await;
    assert_eq!(
        (found.problems[0].last_ms, found.problems[0].ended_ms),
        (last, None)
    );
    let (_, over) = s
        .until(at + 7, EventKind::InsightFindingEnded, recovering)
        .await;
    assert!(s.hour + over * 1000 >= last + 6000);
    tokio::time::sleep(Duration::from_millis(50)).await;
    // Whoever tells of it says when it was last seen, not when that was known;
    // but not that it ended before it began.
    let mut told = [None, None];
    while told.contains(&None) {
        match events.recv().await {
            Update::Event(notice) => match notice.event {
                Event::ConclusionEnded(e) => told[0] = Some(e.ended_ms),
                Event::AttentionResolved(e) => told[1] = Some(e.ended_ms),
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(told, [Some(last.max(began)); 2]);
    let found = s.problems().await;
    let [ended] = &found.problems[..] else {
        panic!("{found:#?}")
    };
    assert_eq!(ended.id, id);
    assert_eq!((ended.last_ms, ended.ended_ms), (last, Some(last)));
    assert_eq!(
        ended.end,
        Some(rivulet_control::types::ConclusionEnd::Recovered)
    );
    assert_eq!(s.sites().await.sites[0].condition, InsightCondition::Fine);

    // The kernel restarts within the hour and again days later, when the
    // intervals it was worked out from are gone.
    let s = s.restarted(140).await;
    let found = s.problems().await;
    assert_eq!(found.problems.len(), 1);
    let s = s.restarted(4 * 24 * 60).await;
    let day = s.hour - s.hour % DAY;
    let found = ask!(
        s,
        InsightProblemsMethod,
        InsightProblemsQuery {
            since_ms: Some(day),
            until_ms: Some(day + 2 * DAY),
            network_id: Some(s.network().await),
        }
    );
    let [past] = &found.problems[..] else {
        panic!("{found:#?}")
    };
    assert_eq!((past.id, past.ended_ms), (id, Some(last)));
    assert_eq!(affected(past), ["one.test", "two.test"]);
    assert_eq!(past.object.name, "a");
    // How slow it was, not how it was once it recovered.
    let one = &past.sites[0].response;
    assert!(one.now_ms.unwrap() > 100.0, "{one:?}");
    assert!(s.is_quick(one.usual_ms.unwrap()), "{one:?}");
    // Its curve was kept with it: usual, then slow.
    let detail = s.problem(id).await;
    let curve = detail.curve.expect("a curve");
    assert_eq!(curve.outbound.as_deref(), Some("a"));
    assert!(curve.points.iter().any(|p| p.median_ms.is_some()));
    assert_eq!(detail.flows, None, "its flows are gone");
    // Another day has none.
    let found = ask!(
        s,
        InsightProblemsMethod,
        InsightProblemsQuery {
            since_ms: Some(day + 3 * DAY),
            ..InsightProblemsQuery::default()
        }
    );
    assert_eq!(found.problems, []);
}

/// The user is told a while after the trouble was last seen, and that is no
/// sight of it.
#[tokio::test]
async fn telling_of_a_problem_is_not_seeing_it() {
    let s = Scenario::start().await;
    let slow = ["one.test", "two.test"].map(|site| domain(site, 443));
    for target in &slow {
        s.flows(target, USUAL, 1, false).await;
    }
    s.reference().await;
    // It is told of half a minute after the flow that showed it.
    const EVERY: u64 = 4;
    let (_, at) = s
        .told(FAULT, async |s, second| {
            if second.is_multiple_of(EVERY) {
                for target in &slow {
                    s.exchange(target, 150, false).await;
                }
            }
        })
        .await;
    assert_ne!(at % EVERY, 0, "told of as it was seen");
    tokio::time::sleep(Duration::from_millis(50)).await;
    let found = s.problems().await.problems;
    let [problem] = &found[..] else {
        panic!("{found:#?}")
    };
    let last = s.hour + at / EVERY * EVERY * 1000;
    assert_eq!((problem.last_ms, problem.ended_ms), (last, None));
    // Nor is what it says when it is over.
    s.until(at + 1, EventKind::InsightFindingEnded, async |s, second| {
        if second.is_multiple_of(EVERY) {
            for target in &slow {
                s.exchange(target, 1, false).await;
            }
        }
    })
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let ended = &s.problems().await.problems[0];
    assert_eq!((ended.last_ms, ended.ended_ms), (last, Some(last)));
}

/// A crash leaves a cut line at most: everything before it stays. The
/// problem that was running ended with what was last seen of it.
#[tokio::test]
async fn a_cut_line_costs_nothing_else() {
    let (s, at) = Scenario::slow_node().await;
    let id = s.problems().await.problems[0].id;
    let file = s.f.dir.path().join("state/insight/problems.jsonl");
    let mut bytes = std::fs::read(&file).unwrap();
    bytes.extend_from_slice(b"{\"problem\":{\"problem\":{\"id\":9");
    std::fs::write(&file, bytes).unwrap();
    let s = s.restarted(82).await;
    let found = s.problems().await;
    let [p] = &found.problems[..] else {
        panic!("{found:#?}")
    };
    let last = s.hour + at / 3 * 3 * 1000;
    assert_eq!((p.id, p.ended_ms), (id, Some(last)), "{p:#?}");
}

/// Leaving the network ends its problems there; what is still wrong on
/// coming back soon goes on as the same one.
#[tokio::test]
async fn a_problem_ends_when_the_device_leaves_its_network() {
    let (s, _) = Scenario::slow_node().await;
    let home = s.network().await;
    let id = s.problems().await.problems[0].id;
    s.at(82);
    s.switch(cellular()).await;
    let left = s.problems().await.problems.remove(0);
    assert_eq!(left.id, id);
    assert_eq!(left.network_id.as_deref(), Some(home.as_str()));
    assert_eq!(left.end, Some(rivulet_control::types::ConclusionEnd::Left));
    s.at(84);
    s.switch(wifi()).await;
    let sites = ["one.test", "two.test", "three.b.test"].map(|site| domain(site, 443));
    let [one, two, three] = sites.each_ref();
    s.told(84 * 60 + 1, async |s, second| {
        mixed(s, second, &[one, two], &[three]).await;
    })
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let back = s.problems().await.problems;
    assert_eq!(back.len(), 1, "{back:#?}");
    assert_eq!((back[0].id, back[0].ended_ms), (id, None));
}

/// What a period had, and that too few samples give no number.
#[tokio::test]
async fn a_period_tells_sites_outbounds_and_apps() {
    let s = Scenario::start().await;
    s.flows(&domain("www.youtube.com", 443), USUAL, 20, false)
        .await;
    s.flows(&domain("r1.googlevideo.com", 443), 2, 20, false)
        .await;
    s.flows(&domain("few.test", 443), 3, 1, false).await;
    s.flows(&domain("x.b.test", 443), 2, 1, true).await;
    let sites = s.sites().await;
    assert_eq!(sites.total, 3);
    let youtube = &sites.sites[0];
    assert_eq!(youtube.site.key, "youtube.com");
    // Its name is what its home page says, which nothing has read here.
    assert_eq!(youtube.site.name, None);
    assert_eq!(youtube.counts.flows, USUAL as u64 + 2);
    assert_eq!(youtube.outbound.as_deref(), Some("a"));
    assert!(youtube.response.enough);
    assert!(youtube.response.now_ms.unwrap() >= 15.0);
    let few = sites
        .sites
        .iter()
        .find(|s| s.site.key == "few.test")
        .unwrap();
    assert_eq!((few.response.samples, few.response.enough), (3, false));
    assert_eq!(few.response.now_ms, None);
    let b = sites.sites.iter().find(|s| s.site.key == "b.test").unwrap();
    assert_eq!(b.counts.failed, 2);

    // Any of the site's domains names it, and the group's other member is
    // there to compare with.
    let detail = s.site("googlevideo.com").await;
    assert_eq!(detail.usage.counts, youtube.counts);
    assert_eq!(detail.usage.response, youtube.response);
    let mut domains = detail.domains.clone();
    domains.sort();
    assert_eq!(domains, ["googlevideo.com", "youtube.com"]);
    // The host that was gone to.
    assert_eq!(detail.test_target, "www.youtube.com:443");
    assert_eq!(detail.test_url, "https://www.youtube.com/");
    assert_eq!(detail.group.as_deref(), Some("proxy"));
    let outbounds: Vec<_> = detail
        .outbounds
        .iter()
        .map(|o| (o.outbound.as_str(), o.current, o.response.enough))
        .collect();
    assert_eq!(outbounds, [("a", true, true), ("b", false, false)]);
    assert!(detail.outbounds.iter().all(|o| o.udp.is_some()));
    let legs: Vec<InsightLeg> = detail.outbounds[0].segments.iter().map(|s| s.leg).collect();
    assert!(legs.contains(&InsightLeg::Node), "{legs:?}");

    let used = s.outbound_usage(Some("a")).await;
    let [a] = &used.outbounds[..] else {
        panic!("{used:?}")
    };
    assert_eq!((a.sites, a.counts.flows), (2, USUAL as u64 + 5));
    let curve = used.curve.expect("a curve");
    assert_eq!(curve.leg, InsightLeg::Node);
    assert!(
        curve
            .points
            .windows(2)
            .all(|p| { p[0].start_ms + p[0].duration_ms == p[1].start_ms })
    );

    let overview = s.overview().await;
    assert_eq!((overview.flows, overview.sites), (USUAL as u64 + 7, 3));
    assert_eq!(overview.outbounds, 2);
    assert!(overview.bars.len() <= 96);

    let origins = ask!(
        s,
        InsightOriginsMethod,
        InsightOriginsQuery {
            sites: true,
            kind: Some(FlowOriginKind::App),
            ..InsightOriginsQuery::default()
        }
    );
    assert!(origins.origins.iter().all(|o| !o.sites.is_empty()));
}

/// Where a site goes follows the rules and the groups at once: nothing has
/// to connect to it again.
#[tokio::test]
async fn a_site_goes_where_it_was_just_sent() {
    let s = Scenario::start().await;
    s.flows(&domain("www.one.test", 443), 3, 1, false).await;
    let goes = async || {
        let detail = s.site("one.test").await;
        let ways = detail
            .outbounds
            .iter()
            .map(|o| (o.outbound.clone(), o.current));
        assert_eq!(ways.clone().filter(|(_, current)| *current).count(), 1);
        assert_eq!(detail.usage.outbound, ways.clone().next().map(|(o, _)| o));
        // The home page says the same, before anything went that way.
        let home = ask!(s, InsightServicesMethod, InsightServicesQuery::default());
        let way = home.ways.iter().find(|way| way.domain == "one.test");
        assert_eq!(
            way.map(|way| &way.outbound),
            detail.usage.outbound.as_ref(),
            "{home:?}"
        );
        (detail.usage.outbound.unwrap(), detail.group)
    };
    let by = |group: Option<&str>, node: &str| (node.to_owned(), group.map(str::to_owned));
    assert_eq!(goes().await, by(Some("proxy"), "a"));
    let rule = json!([{"op": "insert_rule", "section": "rules", "before": 0,
        "value": {"name": "one", "domain_suffix": ["one.test"], "to": "b"}}]);
    let added =
        s.f.engine
            .add_overlay(&rivulet_control::types::NewOverlay {
                replaces_overlays: Vec::new(),
                patch: rule.to_string(),
                account: None,
                expires_in_ms: None,
                note: None,
                actor: None,
                base_generation: None,
                connection_policy: None,
            })
            .await
            .unwrap();
    assert_eq!(goes().await, by(None, "b"));
    let taken = rivulet_control::types::RemoveOverlay {
        id: added.id,
        actor: None,
        account: None,
        connection_policy: None,
    };
    s.f.engine.remove_overlay(&taken).await.unwrap();
    assert_eq!(goes().await, by(Some("proxy"), "a"));
    s.f.engine.select("proxy", "b").await.unwrap();
    assert_eq!(goes().await, by(Some("proxy"), "b"));
}

/// A site need not have a server of its own, as one of a delivery network
/// does not: testing its name would say that it is broken.
#[tokio::test]
async fn what_is_tested_of_a_site_is_a_host_that_is_there() {
    // The flows to it leave memory, as on a phone, but not the files.
    let s = Scenario::with_options(|o| o.recent_flows = 2).await;
    let tested = async |site: &str| {
        let detail = s.site(site).await;
        (detail.test_target, detail.test_url)
    };
    let is = |target: &str, url: &str| (target.to_owned(), url.to_owned());
    let host = |name: &str, port| domain(&format!("{name}cdn.test"), port);
    s.flows(&host("media.", 443), 1, 1, false).await;
    s.at(1);
    s.flows(&host("edge.", 8443), 1, 1, false).await;
    s.at(2);
    s.flows(&host("broken.", 443), 1, 1, true).await;
    let edge = is("edge.cdn.test:8443", "https://edge.cdn.test:8443/");
    assert_eq!(tested("cdn.test").await, edge);
    s.flows(&domain("one.test", 80), 3, 1, false).await;
    assert_eq!(tested("cdn.test").await, edge);
    assert_eq!(
        tested("one.test").await,
        is("one.test:80", "http://one.test/")
    );

    // The site itself counts, whether or not it works and however long ago.
    s.at(3);
    s.flows(&host("www.", 443), 1, 1, true).await;
    s.at(4);
    s.flows(&host("media.", 443), 3, 1, false).await;
    let itself = is("www.cdn.test:443", "https://www.cdn.test/");
    assert_eq!(tested("cdn.test").await, itself);

    // One nothing is known of.
    let none = is("never.test:443", "https://never.test/");
    assert_eq!(tested("never.test").await, none);
}
