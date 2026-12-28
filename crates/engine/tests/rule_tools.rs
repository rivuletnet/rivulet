//! What the rules page reads: rule hit counts, the offline preview of
//! candidate rules over the kept flows, shadowed rules in `config.plan`, the
//! rule-set lookup and item counts, and the modes `state.get` offers.
mod support;
use rivulet_control::{
    Handler, RejectMethod,
    methods::{Reply, Request},
    types::{
        ConfigInput, Empty, Explain, ExplainSubject, FindingLevel, FlowScope, PlanRequest,
        RouteOutcome, RoutePreview, RuleSetHit, RuleSetMatchRequest,
    },
};
use rivulet_core::error::FlowErrorKind;
use serde_json::{Value, json};
use std::time::Duration;
use support::*;
use tokio::io::AsyncWriteExt;

fn config(rules: Value) -> Value {
    json!({

        "nodes": [
            {"type": "fake", "name": "a", "label": "a"},
            {"type": "fake", "name": "b", "label": "b"},
        ],
        "rule_sets": [{"name": "listed", "type": "local", "format": "source", "path": "listed.json"}],
            "rules": rules,
            "final": "b",
    })
}
fn rules() -> Value {
    json!([
        {"name": "video", "domain_suffix": ["video.test"], "to": "a"},
        {"name": "ads", "domain": ["ads.test"], "action": "reject"},
        {"mode": ["global"], "to": "a"},
    ])
}
async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let set = json!({"version": 3, "rules": [
        {"domain_suffix": ["listed.test", "video.test"], "domain": ["exact.test"]},
        {"ip_cidr": ["10.0.0.0/8"], "port": [443]},
    ]});
    std::fs::write(dir.path().join("listed.json"), set.to_string()).unwrap();
    let hub = Hub::new();
    let engine = rivulet_engine::Engine::start(
        hub.registry(),
        listener_options(&dir),
        &config(rules()).to_string(),
    )
    .await
    .unwrap();
    Fixture { hub, dir, engine }
}
async fn call(f: &Fixture, request: Request) -> Reply {
    f.engine.handle(request).await.unwrap()
}
async fn preview(f: &Fixture, patch: Value) -> RoutePreview {
    let request = PlanRequest {
        input: ConfigInput::Patch(patch.to_string()),
        base_dir: None,
        target: None,
        facts: None,
        file: false,
        profile: None,
    };
    let Reply::RoutePreviewMethod(p) = call(f, Request::RoutePreviewMethod(request)).await else {
        unreachable!()
    };
    p
}
fn routed(rule: Option<u64>, name: Option<&str>, outbound: &str) -> RouteOutcome {
    RouteOutcome {
        inferred: None,
        rule,
        name: name.map(str::to_owned),
        outbound: Some(outbound.into()),
        reject: None,
        unresolved: false,
    }
}

#[tokio::test]
async fn rule_hits_count_matches_and_survive_unchanged_rules() {
    let f = fixture().await;
    let (_c1, _r1) = f.connect("L1", domain("www.video.test", 443)).await;
    let (_c2, _r2) = f.connect("L1", domain("cdn.video.test", 443)).await;
    let (_c3, _r3) = f.connect("L1", domain("other.test", 443)).await;
    let (_, sink) = f.hub.sink("L1", None).await;
    let (_client, answer) = offer_stream(&f.hub, &sink, "in", domain("ads.test", 443));
    assert!(matches!(
        outcome(answer).await,
        Outcome::Rejected(FlowErrorKind::Rejected)
    ));
    let Reply::RouteHitsMethod(h) = call(&f, Request::RouteHitsMethod(Empty {})).await else {
        unreachable!()
    };
    let counts: Vec<_> = h
        .rules
        .iter()
        .map(|r| (r.name.clone(), r.count.hits))
        .collect();
    assert_eq!(
        counts,
        [
            (Some("video".into()), 2),
            (Some("ads".into()), 1),
            (None, 0)
        ]
    );
    assert!(h.rules[0].count.last_hit_ms.is_some());
    assert!(h.rules[2].count.last_hit_ms.is_none());
    assert_eq!(h.fallback.hits, 1);
    // A change elsewhere keeps the counts; a changed rule starts over.
    let mut changed = rules();
    changed[1]["domain"] = json!(["ads.test", "more-ads.test"]);
    let mut next = config(changed);
    next["nodes"][1]["label"] = json!("b2");
    f.apply(&next.to_string(), None).await.unwrap();
    let Reply::RouteHitsMethod(h) = call(&f, Request::RouteHitsMethod(Empty {})).await else {
        unreachable!()
    };
    let counts: Vec<_> = h.rules.iter().map(|r| r.count.hits).collect();
    assert_eq!(counts, [2, 0, 0]);
    assert_eq!(h.fallback.hits, 1);
}

/// Across a restart, and through changes that leave a rule what it is.
#[tokio::test]
async fn rule_hits_go_on_after_a_restart() {
    let hits = async |f: &Fixture| {
        let Reply::RouteHitsMethod(h) = call(f, Request::RouteHitsMethod(Empty {})).await else {
            unreachable!()
        };
        h
    };
    let mut f = fixture().await;
    let config = config(rules()).to_string();
    let boot = async |mut f: Fixture, config: &str| {
        f.stop().await;
        let options = listener_options(&f.dir);
        f.engine = rivulet_engine::Engine::start(f.hub.registry(), options, config)
            .await
            .unwrap();
        f
    };
    for host in ["www.video.test", "cdn.video.test", "other.test"] {
        let _ = f.connect("L1", domain(host, 443)).await;
    }
    let before = hits(&f).await;
    assert!(before.rules[0].count.since_ms.unwrap() <= before.rules[0].count.last_hit_ms.unwrap());
    f = boot(f, &config).await;
    assert_eq!(
        serde_json::to_value(hits(&f).await).unwrap(),
        serde_json::to_value(&before).unwrap()
    );

    // Another name, another place, off and on again; written while running.
    let video = json!({"name": "Films", "domain_suffix": ["video.test"], "to": "a"});
    let mut off = video.clone();
    off["disabled"] = json!(true);
    for rule in [off, video] {
        let mut next: Value = serde_json::from_str(&config).unwrap();
        let mut list = rules().as_array().unwrap().clone();
        list.remove(0);
        list.push(rule);
        next["rules"] = list.into();
        f.apply(&next.to_string(), None).await.unwrap();
        assert_eq!(hits(&f).await.rules[2].count, before.rules[0].count);
    }
    let mut other = rules();
    other[0]["to"] = json!("b");
    let mut next: Value = serde_json::from_str(&config).unwrap();
    next["rules"] = other;
    f.apply(&next.to_string(), None).await.unwrap();
    let changed = hits(&f).await.rules[0].count.clone();
    assert_eq!((changed.hits, changed.last_hit_ms), (0, None));
    assert!(changed.since_ms >= before.rules[0].count.last_hit_ms);

    // Neither a damaged file nor one of another version is in the way.
    for content in ["{", r#"{"version": 9}"#] {
        f.stop().await;
        std::fs::write(f.dir.path().join("state/rule-hits.json"), content).unwrap();
        f = boot(f, &config).await;
        assert_eq!(hits(&f).await.rules[0].count.hits, 0);
        let _ = f.connect("L1", domain("www.video.test", 443)).await;
        f = boot(f, &config).await;
        assert_eq!(hits(&f).await.rules[0].count.hits, 1);
    }
}

#[tokio::test]
async fn preview_lists_the_flows_candidate_rules_route_differently() {
    let f = fixture().await;
    // Active, closed and rejected flows.
    let (_active, _remote) = f.connect("L1", domain("www.video.test", 443)).await;
    let (mut client, remote) = f.connect("L1", domain("other.test", 443)).await;
    client.write_all(b"x").await.unwrap();
    drop((client, remote));
    f.wait_flows(1).await;
    let (_, sink) = f.hub.sink("L1", None).await;
    let (_client, answer) = offer_stream(&f.hub, &sink, "in", domain("ads.test", 443));
    assert!(matches!(
        outcome(answer).await,
        Outcome::Rejected(FlowErrorKind::Rejected)
    ));
    // Wait until the closed flow is kept.
    tokio::time::timeout(Duration::from_secs(5), async {
        while preview(&f, json!([])).await.flows < 3 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    // The same rules change nothing.
    let same = preview(&f, json!([])).await;
    assert_eq!((same.flows, same.changed.len()), (3, 0));
    // Video goes to b, ads are no longer rejected, other.test goes to a.
    let p = preview(
        &f,
        json!([
            {"op": "replace_rule", "section": "rules", "rule": "video",
             "value": {"name": "video", "domain_suffix": ["video.test"], "to": "b"}},
            {"op": "remove_rule", "section": "rules", "rule": "ads"},
            {"op": "insert_rule", "section": "rules", "before": 0,
             "value": {"name": "other", "domain": ["other.test"], "to": "a"}},
        ]),
    )
    .await;
    assert_eq!(p.flows, 3);
    let changes: Vec<_> = p
        .changed
        .iter()
        .map(|c| (c.scope, c.destination.as_str(), &c.before, &c.after))
        .collect();
    assert_eq!(
        changes,
        [
            (
                FlowScope::Active,
                "www.video.test:443",
                &routed(Some(0), Some("video"), "a"),
                &routed(Some(1), Some("video"), "b"),
            ),
            (
                FlowScope::Closed,
                "other.test:443",
                &routed(None, None, "b"),
                &routed(Some(0), Some("other"), "a"),
            ),
            (
                FlowScope::Rejected,
                "ads.test:443",
                &RouteOutcome {
                    inferred: None,
                    rule: Some(1),
                    name: Some("ads".into()),
                    outbound: None,
                    reject: Some(RejectMethod::Default),
                    unresolved: false,
                },
                &routed(None, None, "b"),
            ),
        ]
    );
    // A rule that needs a resolution: the preview does not resolve, so its
    // IP condition does not hold, and it says so.
    let mut route = rules();
    route.as_array_mut().unwrap().insert(
        0,
        json!({"ip_cidr": ["0.0.0.0/0"], "resolve": true, "to": "a"}),
    );
    let p = preview(
        &f,
        json!([{"op": "set", "section": "rules", "value": route},{"op":"set","section":"final","value":"a"}]),
    )
    .await;
    let other = p
        .changed
        .iter()
        .find(|c| c.destination == "other.test:443")
        .expect("other.test changes to the new final");
    assert!(other.after.unresolved && other.after.rule.is_none());
    assert_eq!(other.after.outbound.as_deref(), Some("a"));
}

#[tokio::test]
async fn plan_reports_shadowed_rules_with_rule_set_contents() {
    let f = fixture().await;
    let candidate = config(json!([
        {"name": "listed", "rule_set": "listed", "to": "a"},
        {"name": "sub", "domain_suffix": ["www.listed.test"], "to": "b"},
        {"name": "exact", "domain": ["exact.test"], "to": "b"},
        // The set's address entry also needs port 443: not certain.
        {"name": "addr", "ip_cidr": ["10.1.0.0/16"], "to": "b"},
    ]));
    let request = PlanRequest {
        input: ConfigInput::Config(candidate.to_string()),
        base_dir: None,
        target: None,
        facts: None,
        file: false,
        profile: None,
    };
    let Reply::ConfigPlan(plan) = call(&f, Request::ConfigPlan(request)).await else {
        unreachable!()
    };
    let shadowed: Vec<_> = plan
        .findings
        .iter()
        .filter(|f| f.shadowed_by.is_some())
        .map(|f| {
            assert_eq!(f.level, FindingLevel::Warning);
            (
                f.name.as_deref().unwrap(),
                f.shadowed_by.unwrap(),
                f.shadowed_by_name.as_deref().unwrap(),
            )
        })
        .collect();
    assert_eq!(shadowed, [("sub", 0, "listed"), ("exact", 0, "listed")]);
}

#[tokio::test]
async fn rule_set_lookup_names_the_entry() {
    let f = fixture().await;
    let lookup = |target: &str| {
        Request::RuleSetMatchMethod(RuleSetMatchRequest {
            target: target.into(),
        })
    };
    let Reply::RuleSetMatchMethod(m) = call(&f, lookup("a.video.test")).await else {
        unreachable!()
    };
    assert_eq!(
        m.matches,
        [RuleSetHit {
            tag: "listed".into(),
            entry: 0,
            line: None,
            field: "domain_suffix".into(),
            value: "video.test".into(),
            other_conditions: false,
        }]
    );
    let Reply::RuleSetMatchMethod(m) = call(&f, lookup("10.2.3.4")).await else {
        unreachable!()
    };
    assert_eq!(m.matches.len(), 1);
    assert_eq!(
        (m.matches[0].entry, m.matches[0].other_conditions),
        (1, true)
    );
    let Reply::RuleSetMatchMethod(m) = call(&f, lookup("nothing.test")).await else {
        unreachable!()
    };
    assert!(m.matches.is_empty() && m.unavailable.is_empty());
    // Changed on disk and not reloaded yet: not searched.
    std::fs::write(f.dir.path().join("listed.json"), r#"{"version": 3}"#).unwrap();
    let Reply::RuleSetMatchMethod(m) = call(&f, lookup("a.video.test")).await else {
        unreachable!()
    };
    assert!(m.matches.is_empty());
    assert_eq!(m.unavailable[0].tag, "listed");
}

#[tokio::test]
async fn rule_set_list_counts_items_and_state_offers_modes() {
    let f = fixture().await;
    let Reply::RuleSetList(list) = call(&f, Request::RuleSetList(Empty {})).await else {
        unreachable!()
    };
    let items = list[0].items;
    assert_eq!(list[0].entries, 2);
    assert_eq!(
        (items.domain, items.domain_suffix, items.ip_cidr),
        (1, 2, 1)
    );
    let Reply::StateGet(state) = call(&f, Request::StateGet(Empty {})).await else {
        unreachable!()
    };
    assert_eq!(state.modes, ["rule", "global"]);
    f.engine.set_mode("work").await.unwrap();
    let Reply::StateGet(state) = call(&f, Request::StateGet(Empty {})).await else {
        unreachable!()
    };
    assert_eq!(state.modes, ["rule", "global", "work"]);
}

#[tokio::test]
async fn the_schema_is_served() {
    let f = fixture().await;
    let Reply::ConfigSchema(schema) = call(&f, Request::ConfigSchema(Empty {})).await else {
        unreachable!()
    };
    assert_eq!(schema, rivulet_config::schema::schema());
}

/// Alternatives, each a condition of its own, as the apps write them.
#[tokio::test]
async fn a_rule_of_alternatives_works_like_any_other() {
    let f = fixture().await;
    let (_a, _r) = f.connect("L1", domain("www.video.test", 443)).await;
    let (_b, _s) = f.connect("L1", domain("other.test", 8443)).await;
    let video = |condition: Value| {
        let mut rule = json!({"name": "video", "to": "a"});
        let fields = condition.as_object().unwrap().clone();
        rule.as_object_mut().unwrap().extend(fields);
        json!([{"op": "replace_rule", "section": "rules", "rule": "video", "value": rule}])
    };
    let either = video(json!({"any": [{"domain_suffix": ["video.test"]}, {"port": [8443]}]}));
    let preview = preview(&f, either.clone()).await;
    let changed = preview.changed.iter();
    let changed: Vec<_> = changed
        .map(|c| (c.destination.as_str(), &c.after))
        .collect();
    assert_eq!(
        changed,
        [("other.test:8443", &routed(Some(0), Some("video"), "a"))]
    );

    let hits = || async {
        let Reply::RouteHitsMethod(h) = call(&f, Request::RouteHitsMethod(Empty {})).await else {
            unreachable!()
        };
        h.rules[0].count.hits
    };
    let apply = |patch: Value| {
        let engine = &f.engine;
        async move {
            let patch = ConfigInput::Patch(patch.to_string());
            engine
                .apply(engine.generation(), &patch, None, None)
                .await
                .unwrap()
        }
    };
    // The one condition it had as the only alternative is the same rule.
    apply(video(json!({"any": [{"domain_suffix": ["video.test"]}]}))).await;
    assert_eq!(hits().await, 1);
    apply(either).await;
    assert_eq!(hits().await, 0);
    let (_c, _t) = f.connect("L1", domain("third.test", 8443)).await;
    assert_eq!(hits().await, 1);
    for (to, rule) in [
        ("www.video.test:443", json!(0)),
        ("third.test:8443", json!(0)),
        ("third.test:443", Value::Null),
    ] {
        let subject = ExplainSubject::Destination(to.into());
        let request = Request::RouteExplain(Explain::from(subject));
        let Reply::RouteExplain(explain) = call(&f, request).await else {
            unreachable!()
        };
        assert_eq!(
            explain["trace"]["decision"]["rule"], rule,
            "{to}: {explain}"
        );
    }
}

#[tokio::test]
async fn named_rules_keep_their_counts_when_they_move() {
    let f = fixture().await;
    let (_c, _r) = f.connect("L1", domain("www.video.test", 443)).await;
    let request = PlanRequest {
        input: ConfigInput::Patch(
            json!([{"op": "insert_rule", "section": "rules", "before": 0,
                    "value": {"name": "new", "domain": ["new.test"], "to": "b"}}])
            .to_string(),
        ),
        base_dir: None,
        target: None,
        facts: None,
        file: false,
        profile: None,
    };
    f.engine
        .apply(f.engine.generation(), &request.input, None, None)
        .await
        .unwrap();
    let Reply::RouteHitsMethod(h) = call(&f, Request::RouteHitsMethod(Empty {})).await else {
        unreachable!()
    };
    let counts: Vec<_> = h
        .rules
        .iter()
        .map(|r| (r.index, r.name.as_deref(), r.count.hits))
        .collect();
    assert_eq!(
        counts,
        [
            (0, Some("new"), 0),
            (1, Some("video"), 1),
            (2, Some("ads"), 0),
            (3, None, 0)
        ]
    );
}

#[tokio::test]
async fn mihomo_local_check_and_reload_report_skipped_entries() {
    use rivulet_control::{Event, EventKind, EventSource, Notice, Update};

    let f = fixture().await;
    let path = f.dir.path().join("provider.yaml");
    std::fs::write(
        &path,
        "payload:\n  - IP-CIDR,192.0.2.0/24,no-resolve\n  - GEOIP,CN\n",
    )
    .unwrap();
    let mut proposed = config(json!([{"rule_set":"listed","to":"a"}]));
    proposed["rule_sets"][0] = json!({
        "name": "listed", "format": "mihomo-yaml", "behavior": "classical", "path": "provider.yaml"
    });
    let proposed = proposed.to_string();
    let report = rivulet_engine::check(&f.hub.registry(), &proposed, Some(f.dir.path()))
        .await
        .unwrap();
    assert_eq!(report.rule_set_warnings.len(), 1);
    let warning = &report.rule_set_warnings[0];
    assert_eq!(warning.path, "/rule_sets/0");
    assert_eq!(
        warning.message,
        "recognized 1 entries; skipped GEOIP: 1; ignored no-resolve: 1"
    );

    let mut events = f.engine.events().subscribe(&[EventKind::ResourceProblem]);
    f.apply(&proposed, None).await.unwrap();
    let Reply::RuleSetList(list) = call(&f, Request::RuleSetList(Empty {})).await else {
        unreachable!()
    };
    assert_eq!(
        (list[0].format.as_str(), list[0].entries, list[0].no_resolve),
        ("mihomo-yaml", 1, 1)
    );
    assert_eq!(list[0].skipped["GEOIP"], 1);
    assert!(matches!(
        tokio::time::timeout(WAIT, events.recv()).await.unwrap(),
        Update::Event(Notice { event: Event::ResourceProblem(p), .. })
            if p.to_string() == format!("rule set 'listed': {}", warning.message)
    ));

    std::fs::write(
        &path,
        "payload:\n  - IN-TYPE,socks\n  - DOMAIN,new.example\n",
    )
    .unwrap();
    let updated = f.engine.update_rule_sets(&[]).await.unwrap();
    assert_eq!(updated[0].skipped["IN-TYPE"], 1);
    assert_eq!(updated[0].no_resolve, 0);
    let Reply::RuleSetMatchMethod(m) = call(
        &f,
        Request::RuleSetMatchMethod(RuleSetMatchRequest {
            target: "new.example".into(),
        }),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(m.matches[0].line, Some(3));
    assert!(matches!(
        tokio::time::timeout(WAIT, events.recv()).await.unwrap(),
        Update::Event(Notice {
            event: Event::ResourceProblem(rivulet_control::ResourceProblem::RulesSkipped { skipped, .. }),
            ..
        }) if skipped.get("IN-TYPE") == Some(&1)
    ));
}
