//! Labelled experiments for `rivulet-ruler insight`. Only the injected
//! workload defines expected outcomes. Keep the actual control replies
//! for client replay, without opening a control socket or a real site.
use super::*;
use rivulet_control::types::{
    FlowFilter, FlowPage, FlowScope, InsightEnd, InsightHistoryQuery, InsightServices,
    InsightSubjectKind, InsightTimeline, Network,
};
use serde::Serialize;
use serde_json::Value;
use std::{collections::BTreeSet, fs, path::PathBuf};

#[derive(Default, Serialize)]
struct Report {
    labels: Vec<Label>,
    checks: Vec<Check>,
    detection_ms: Option<u64>,
    recovery_ms: Option<u64>,
    short_faults: Vec<Value>,
}

#[derive(Serialize)]
struct Label {
    host: &'static str,
    expected: Option<&'static str>,
    observed: Option<String>,
}

#[derive(Serialize)]
struct Check {
    metric: &'static str,
    case: String,
    expected: Value,
    observed: Value,
}

impl Report {
    fn check(
        &mut self,
        metric: &'static str,
        case: impl Into<String>,
        expected: impl Serialize,
        observed: impl Serialize,
    ) {
        self.checks.push(Check {
            metric,
            case: case.into(),
            expected: json!(expected),
            observed: json!(observed),
        });
    }

    fn finish(&self) {
        save("quality.json", self);
        let mut errors = vec![];
        for l in &self.labels {
            if l.expected != l.observed.as_deref() {
                errors.push(format!(
                    "{} expected {:?}, got {:?}",
                    l.host, l.expected, l.observed
                ));
            }
        }
        for c in &self.checks {
            if c.expected != c.observed {
                errors.push(format!(
                    "{} / {} expected {}, got {}",
                    c.metric, c.case, c.expected, c.observed
                ));
            }
        }
        assert!(errors.is_empty(), "{}", errors.join("\n"));
    }
}

pub(super) fn save(file: &str, value: impl Serialize) {
    if let Some(dir) = std::env::var_os("RIVULET_INSIGHT_OUTPUT") {
        fs::write(
            PathBuf::from(dir).join(file),
            serde_json::to_vec_pretty(&value).unwrap(),
        )
        .unwrap();
    }
}

impl Scenario {
    pub(super) async fn services(&self) -> InsightServices {
        let Ok(Reply::InsightServicesMethod(r)) = self
            .f
            .engine
            .handle(Request::InsightServicesMethod(
                InsightServicesQuery::default(),
            ))
            .await
        else {
            panic!("insight.services failed")
        };
        r
    }

    async fn timeline(&self) -> InsightTimeline {
        let Ok(Reply::InsightTimelineMethod(r)) = self
            .f
            .engine
            .handle(Request::InsightTimelineMethod(
                InsightTimelineQuery::default(),
            ))
            .await
        else {
            panic!("insight.timeline failed")
        };
        r
    }

    // Publishing a judged interval happens on the writer thread. Measure
    // event time on the controlled clock, not the runtime of this poll.
    async fn wait_for_event(&self, ended: bool) -> InsightTimeline {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            let t = self.timeline().await;
            if t.entries.iter().any(|e| {
                matches!(
                    (&e.event, ended),
                    (Event::InsightFindingStarted(_), false)
                        | (Event::InsightFindingEnded(_), true)
                )
            }) || std::time::Instant::now() >= deadline
            {
                return t;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

/// Expected registrable domains are independent of the kernel PSL code.
async fn domains(report: &mut Report) {
    let s = Scenario::with_options(|o| {
        // Leftover files from another version are never consulted or rewritten.
        let dir = o.cache_dir.join("services");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("catalog.bin"), b"unused").unwrap();
    })
    .await;
    let cases = [
        ("www.youtube.com", "youtube.com", true),
        ("youtu.be", "youtu.be", true),
        ("www.google.com", "google.com", true),
        ("play.google.com", "google.com", true),
        ("accounts.google.com", "google.com", true),
        ("edge.spotify.com", "spotify.com", true),
        ("api.github.com", "github.com", true),
        ("tenant.github.io", "tenant.github.io", true),
        ("cdn.tenant.github.io", "tenant.github.io", true),
        ("ws.chatgpt.com", "chatgpt.com", true),
        ("chatgpt.com", "chatgpt.com", true),
        ("chat.openai.com", "openai.com", true),
        ("www.example.co.uk", "example.co.uk", true),
        ("clerk.t3.codes", "t3.codes", true),
        ("relay.t3.codes", "t3.codes", true),
        ("api.music.apple.com", "apple.com", false),
        ("cdn.video.test", "video.test", false),
        ("edge.spotify.com.example", "com.example", false),
    ];
    for (host, name, _) in cases {
        let end = s
            .exchange(&domain(host, 443), 1, host == "api.music.apple.com")
            .await;
        report.labels.push(Label {
            host,
            expected: Some(name),
            observed: end.registrable_domain,
        });
        report.check(
            "evidence",
            host,
            (host, None::<String>),
            (end.domain, end.service),
        );
    }
    for host in ["github.io", "co.uk", "localhost"] {
        let end = s.exchange(&domain(host, 443), 1, false).await;
        report.labels.push(Label {
            host,
            expected: None,
            observed: end.registrable_domain,
        });
    }
    let sample = s.services().await;
    save("sites.json", &sample);
    for (host, name, icon) in cases {
        let site = sample
            .sites
            .iter()
            .find(|s| s.hosts.iter().any(|h| h == host));
        report.check(
            "observed_host",
            host,
            ("domain", name),
            site.map(|s| (s.kind, &s.name)),
        );
        report.check(
            "icon_source",
            host,
            icon.then_some(name),
            site.and_then(|s| s.icon_domain.as_ref()),
        );
    }
    for (name, count) in [
        (Some("google.com"), 3),
        (Some("youtube.com"), 1),
        (Some("youtu.be"), 1),
        (Some("tenant.github.io"), 2),
        (None, 3),
    ] {
        let row = sample.rows.iter().find(|r| r.key.name.as_deref() == name);
        report.check(
            "counts",
            name.unwrap_or("no domain"),
            count,
            row.map(|r| r.counts.flows),
        );
    }
    let Ok(Reply::DaemonInfoMethod(info)) =
        s.f.engine.handle(Request::DaemonInfoMethod(Empty {})).await
    else {
        panic!()
    };
    assert!(info.service_catalog.is_none());
    assert_eq!(
        fs::read(s.f.dir.path().join("cache/services/catalog.bin")).unwrap(),
        b"unused"
    );
}

async fn cutoff(report: &mut Report) {
    let s = Scenario::start().await;
    for n in 0..50 {
        s.flows(&domain(&format!("site{n}.test"), 443), 2, 1, false)
            .await;
    }
    s.flows(&domain("rare.test", 443), 1, 1, true).await;
    for minute in [1, 5] {
        s.at(minute);
        let Ok(Reply::InsightOutboundsMethod(r)) =
            s.f.engine
                .handle(Request::InsightOutboundsMethod(
                    InsightOutboundsQuery::default(),
                ))
                .await
        else {
            panic!("insight.outbounds failed")
        };
        let west = r.outbounds.iter().find(|o| o.outbound == "a");
        report.check(
            "counts",
            format!("51 keys / minute {minute}"),
            (101, 101, 1, 101 * CLIENT_HELLO.len(), 100 * ANSWER.len()),
            west.map(|o| {
                (
                    o.tcp.flows,
                    o.ended,
                    o.failed,
                    o.tcp.up_bytes,
                    o.tcp.down_bytes,
                )
            }),
        );
    }
}

/// The causes of what is found while every second third there is a flow to
/// each of `bad`, answered late, and of `fine`.
async fn causes(report: &mut Report) {
    let (x, x2) = (domain("x.test", 443), domain("x.test", 8443));
    let (y, y2) = (domain("y.test", 443), domain("y.test", 8443));
    // Such an outbound is said as "a, or the local network".
    const LOCAL: &str = "word.insight_cause.outbound_or_local";
    for (case, bad, fine, expected) in [
        (
            "one service on both paths",
            vec![&x, &x2],
            vec![&y, &y2],
            json!([{"kind":"service","service":"x.test"}]),
        ),
        (
            "both services on both paths",
            vec![&x, &x2, &y, &y2],
            vec![],
            json!([
                {"kind":"outbound","outbound":"a","text":LOCAL,"unsure":true},
                {"kind":"outbound","outbound":"b","text":LOCAL,"unsure":true},
            ]),
        ),
        (
            "everything on the only path in use",
            vec![&x, &y],
            vec![],
            json!([{"kind":"outbound","outbound":"a","text":LOCAL,"unsure":true}]),
        ),
    ] {
        let s = Scenario::start().await;
        for t in bad.iter().chain(&fine) {
            s.flows(t, USUAL, 1, false).await;
        }
        s.reference().await;
        for second in FAULT..FAULT + 40 {
            s.second(second);
            mixed(&s, second, &bad, &fine).await;
            s.findings().await;
        }
        let f = s.findings().await.findings;
        report.check(
            "detection",
            case,
            bad.len(),
            f.iter()
                .flat_map(|f| &f.evidence)
                .filter(|e| e.states == [InsightState::Slower])
                .count(),
        );
        report.check(
            "cause",
            case,
            expected,
            f.iter().map(|f| &f.cause).collect::<Vec<_>>(),
        );
    }
    // Nothing is known to be usual: nothing is slow, and what never worked
    // is no news.
    let s = Scenario::start().await;
    for second in 0..40 {
        s.second(second);
        mixed(&s, second, &[&x, &y], &[]).await;
        s.exchange(&x2, 1, true).await;
        s.findings().await;
    }
    report.check(
        "abstention",
        "nothing usual yet",
        0,
        s.findings().await.findings.len(),
    );
}

const DOMAINS: [(&str, &str); 2] = [
    ("youtube.com", "www.youtube.com"),
    ("github.com", "api.github.com"),
];

/// Four simultaneous setup failure modes. Check the recorded stage both
/// on the closed flow and on its service, before an alert is possible.
async fn setup_failures(report: &mut Report) {
    use rivulet_control::types::TimingStage::{Confirm, Connect, Resolve, Tls};
    let cases = [
        ("dns", "fail_dns", json!([]), Resolve),
        ("tcp", "fail_io", json!([["resolved", 1]]), Connect),
        ("tls", "fail_io", json!([["connected", 1]]), Tls),
        (
            "confirm",
            "fail_io",
            json!([["connected", 1], ["secured", 1]]),
            Confirm,
        ),
    ];
    let nodes: Vec<_> = cases.iter().map(|(name, mode, milestones, _)|
        json!({"type":"fake","label":name,"name":name,"mode":mode,"milestones":milestones})).collect();
    let rules: Vec<_> = cases
        .iter()
        .map(|(name, ..)| json!({"domain_suffix":format!("{name}.test"),"to":name}))
        .collect();
    let s = Scenario::configured(
        &json!({"nodes":nodes, "rules":rules, "final":"dns"}).to_string(),
        |_| {},
    )
    .await;
    let (_, sink) = s.f.hub.sink("L1", None).await;
    for (name, ..) in &cases {
        let (_client, answer) =
            offer_stream(&s.f.hub, &sink, "in", domain(&format!("{name}.test"), 443));
        assert!(matches!(outcome(answer).await, Outcome::Rejected(_)));
    }
    // A setup failure precedes FlowOpened. Verify the retained closed
    // record, the same one a user can inspect, instead of waiting for an end.
    let closed = tokio::time::timeout(WAIT, async {
        loop {
            let Ok(Reply::FlowsList(list)) =
                s.f.engine
                    .handle(Request::FlowsList(FlowPage {
                        offset: 0,
                        limit: 20,
                        filter: FlowFilter::default(),
                        scope: FlowScope::Closed,
                        sort: Default::default(),
                        since_ms: None,
                        until_ms: None,
                    }))
                    .await
            else {
                panic!("flows.list failed")
            };
            if list.flows.len() == cases.len() {
                break list.flows;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    for (name, _, _, stage) in &cases {
        let flow = closed.iter().find(|f| f.route.outbound == *name);
        report.check(
            "stage",
            format!("flow {name}"),
            stage,
            flow.and_then(|f| f.timing.as_ref()?.failed_stage),
        );
    }
    let services = s.services().await;
    for (name, _, _, stage) in &cases {
        let key = format!("{name}.test");
        let row = services
            .rows
            .iter()
            .find(|r| r.key.name.as_ref() == Some(&key));
        report.check(
            "stage",
            format!("service {name}"),
            [(stage, 1)],
            row.map(|r| {
                r.counts
                    .failures
                    .iter()
                    .map(|f| (f.stage, f.flows))
                    .collect::<Vec<_>>()
            }),
        );
    }
    s.at(5);
    report.check(
        "negative",
        "setup failures without baseline",
        0,
        s.findings().await.findings.len(),
    );
}

/// A site that fails for a while, once a second or less often: what lasts
/// is told while it does, a short one and two failures are not.
async fn short_faults(report: &mut Report) {
    for (duration, every, expected) in [
        (45, 1, true),
        (45, 4, true),
        // Across the end of a five-minute interval.
        (60, 5, true),
        (20, 1, false),
        (45, 25, false),
    ] {
        let s = Scenario::start().await;
        let (target, other) = (domain("brief.test", 443), domain("fine.test", 443));
        for t in [&target, &other] {
            s.flows(t, USUAL, 1, false).await;
        }
        s.reference().await;
        let start = FAULT + 270;
        let case = format!("{duration} s, a failure every {every} s");
        let mut events = s.f.engine.events().subscribe(&[
            EventKind::InsightFindingStarted,
            EventKind::InsightFindingEnded,
        ]);
        let mut failures = 0;
        let (mut told, mut ended) = (Vec::new(), Vec::new());
        for second in start..start + duration + 60 {
            s.second(second);
            let since = second - start;
            if since.is_multiple_of(every) {
                let bad = since < duration;
                s.exchange(&target, 1, bad).await;
                failures += u64::from(bad);
            }
            s.exchange(&other, 1, false).await;
            s.findings().await;
            if let Ok(update) = tokio::time::timeout(Duration::from_millis(20), events.recv()).await
            {
                let Update::Event(notice) = update else {
                    panic!("{update:?}")
                };
                match notice.event {
                    Event::InsightFindingStarted(f) => told.push((since * 1000, f)),
                    Event::InsightFindingEnded(f) => ended.push(((since - duration) * 1000, f)),
                    other => panic!("{other:?}"),
                }
            }
        }
        let once = usize::from(expected);
        report.check("evidence", &case, (once, once), (told.len(), ended.len()));
        for (_, f) in &told {
            report.check("cause", &case, "brief.test", {
                f.cause.as_ref().and_then(|c| c.service.as_deref())
            });
        }
        for (_, f) in &ended {
            report.check(
                "evidence",
                format!("{case} end"),
                InsightEnd::Recovered,
                f.ended,
            );
        }
        report.check(
            "negative",
            format!("{case} after it was over"),
            0,
            s.findings().await.findings.len(),
        );
        let failed: u64 = s
            .services()
            .await
            .rows
            .iter()
            .filter(|r| r.key.name.as_deref() == Some("brief.test"))
            .map(|r| r.counts.failed)
            .sum();
        report.check("counts", &case, failures, failed);
        report.short_faults.push(json!({
            "duration_ms": duration * 1000, "every_ms": every * 1000,
            "expected_alert": expected,
            "detection_ms": told.first().map(|(at, _)| at),
            "recovery_ms": ended.first().map(|(at, _)| at),
        }));
    }
}

async fn incident(report: &mut Report) {
    let s = Scenario::start().await;
    let network = s.network().await;
    for (_, host) in DOMAINS {
        for port in [443, 8443] {
            s.flows(&domain(host, port), USUAL, 1, false).await;
        }
    }
    s.reference().await;
    let at_b = DOMAINS.map(|(_, host)| domain(host, 8443));
    let at_a = DOMAINS.map(|(_, host)| domain(host, 443));
    // Both paths do well, then connecting through one takes long.
    for second in FAULT - 30..FAULT {
        s.second(second);
        mixed(&s, second, &[], &at_a.each_ref()).await;
        mixed(&s, second, &[], &at_b.each_ref()).await;
        s.findings().await;
    }
    report.check(
        "negative",
        "healthy paths",
        0,
        s.findings().await.findings.len(),
    );
    let fault = s.hour + FAULT * 1000;
    let ids = std::cell::RefCell::new(Vec::new());
    let slow = async |s: &Scenario, second: u64| {
        if !second.is_multiple_of(3) {
            return;
        }
        s.f.hub.connect_delay_ms.store(150, Ordering::Relaxed);
        for t in &at_b {
            let end = s.exchange(t, 1, false).await;
            ids.borrow_mut().push((second, end.id));
        }
        s.f.hub.connect_delay_ms.store(0, Ordering::Relaxed);
        for t in &at_a {
            s.exchange(t, 1, false).await;
        }
    };
    let (_, told) = s.told(FAULT, slow).await;
    let ids = ids.into_inner();
    let findings = s.findings().await;
    let timeline = s.wait_for_event(false).await;
    let services = s.services().await;
    let expected = ["github.com@b", "youtube.com@b"];
    let mut changed: Vec<_> = findings.findings.iter().flat_map(names).collect();
    changed.sort();
    report.check("detection", "only affected paths", expected, changed);
    let causes: Vec<_> = findings.findings.iter().map(|f| &f.cause).collect();
    report.check(
        "cause",
        "slow node",
        [json!({"kind":"outbound","outbound":"b"})],
        causes,
    );
    let starts: Vec<_> = timeline
        .entries
        .iter()
        .filter_map(|e| match &e.event {
            Event::InsightFindingStarted(f) => Some((e.at_ms, f)),
            _ => None,
        })
        .collect();
    report.check("evidence", "one start", 1, starts.len());
    if let Some(&(at, f)) = starts.first() {
        report.detection_ms = at.checked_sub(fault);
        // Judged while the connections of the last second were being made:
        // the evidence has all of them, or all but the last of each.
        let until = f.window_end_ms.unwrap();
        let ids: BTreeSet<u64> = ids
            .into_iter()
            .filter(|(second, _)| s.hour + second * 1000 < until)
            .map(|(_, id)| id)
            .collect();
        let rounds = ids.len() as u64 / 2;
        report.check(
            "timing",
            "told within 45 seconds",
            true,
            TOLD.contains(&(told - FAULT)) && at == s.hour + told * 1000,
        );
        report.check(
            "evidence",
            "original window and network",
            (&network, fault, fault),
            (&f.network, f.since_ms, f.window_start_ms),
        );
        report.check("evidence", "original paths", expected, names(f));
        report.check(
            "evidence",
            "slow stage and sample counts",
            true,
            f.evidence.iter().all(|e| {
                e.key.kind == InsightSubjectKind::Domain
                    && e.key.transport == Some(Network::Tcp)
                    && e.key.network == network
                    && e.states == [InsightState::Slower]
                    && (e.flows == rounds || e.flows + 1 == rounds)
                    && e.slower.iter().any(|p| {
                        p.stage == InsightStage::NodeRtt && p.samples >= 3 && p.median_ms > 100.0
                    })
            }),
        );
        let Ok(Reply::FlowsList(page)) =
            s.f.engine
                .handle(Request::FlowsList(FlowPage {
                    scope: FlowScope::Closed,
                    offset: 0,
                    limit: 100,
                    sort: Default::default(),
                    filter: FlowFilter::default(),
                    since_ms: Some(f.window_start_ms),
                    until_ms: f.window_end_ms,
                }))
                .await
        else {
            panic!("flows.list failed")
        };
        // The native previews must accept exactly what the kernel emits.
        // Preserve only JSON Lines from this synthetic incident, never a cursor.
        let query = rivulet_control::types::InsightReportQuery {
            since_ms: Some(f.window_start_ms),
            until_ms: f.window_end_ms,
            keep: Some(vec![]),
            after: None,
        };
        let mut request = query.clone();
        let mut lines = Vec::new();
        loop {
            let Ok(Reply::InsightReportMethod(reply)) =
                s.f.engine
                    .handle(Request::InsightReportMethod(request))
                    .await
            else {
                panic!("insight.report failed");
            };
            lines.extend(reply.lines);
            let Some(after) = reply.next else { break };
            request = rivulet_control::types::InsightReportQuery {
                after: Some(after),
                ..Default::default()
            };
        }
        let flow_count = lines
            .iter()
            .filter(|line| {
                let record: Value = serde_json::from_str(line).unwrap();
                record["kind"] == "flow"
            })
            .count();
        report.check(
            "evidence",
            "report includes original flows",
            page.flows.len(),
            flow_count,
        );
        assert!(
            lines
                .iter()
                .all(|line| DOMAINS.iter().all(|(name, _)| !line.contains(name)))
        );
        save(
            "replay.json",
            json!({
                "services": services, "findings": findings, "timeline": timeline,
                "closed": page, "affected": ids,
                "query": query, "lines": lines
            }),
        );
        let actual: BTreeSet<_> = page
            .flows
            .iter()
            .filter(|flow| {
                flow.network_id.as_ref() == Some(&network)
                    && f.evidence.iter().any(|e| {
                        e.key.name == flow.registrable_domain
                            && e.key.transport == Some(flow.network)
                            && e.key.outbound.as_ref() == Some(&flow.route.outbound)
                    })
            })
            .map(|flow| flow.id)
            .collect();
        report.check("evidence", "original flow IDs", ids, actual);
    }
    for (name, _) in DOMAINS {
        for outbound in ["a", "b"] {
            let row = services.rows.iter().find(|r| {
                r.key.name.as_deref() == Some(name) && r.key.outbound.as_deref() == Some(outbound)
            });
            report.check(
                "counts",
                format!("{name} via {outbound}"),
                row.map(|r| {
                    let flows = r.counts.flows as usize;
                    (flows * CLIENT_HELLO.len(), flows * ANSWER.len())
                }),
                row.map(|r| (r.counts.uploaded_bytes, r.counts.downloaded_bytes)),
            );
            report.check(
                "evidence",
                format!("slow mark {name} via {outbound}"),
                outbound == "b",
                row.map(|r| r.states.contains(&InsightState::Slower)),
            );
        }
    }
    // Real healthy samples: silence is not a recovery.
    let (end, over) = s
        .until(
            told + 1,
            EventKind::InsightFindingEnded,
            async |s, second| {
                mixed(s, second, &[], &at_a.each_ref()).await;
                mixed(s, second, &[], &at_b.each_ref()).await;
            },
        )
        .await;
    let Event::InsightFindingEnded(end) = end else {
        panic!("{end:?}")
    };
    report.recovery_ms = Some((over - told) * 1000);
    report.check(
        "timing",
        "withdrawn within 30 seconds",
        true,
        over - told <= 30,
    );
    report.check(
        "evidence",
        "recovered original incident",
        (InsightEnd::Recovered, fault),
        (end.ended, end.since_ms),
    );
    report.check(
        "negative",
        "after recovery",
        0,
        s.findings().await.findings.len(),
    );
    let Ok(Reply::InsightHistoryMethod(history)) =
        s.f.engine
            .handle(Request::InsightHistoryMethod(InsightHistoryQuery {
                service: Some("youtube.com".into()),
                network: Some(network),
                outbound: Some("b".into()),
                since_ms: Some(fault),
                until_ms: Some(fault + 5 * MINUTE),
            }))
            .await
    else {
        panic!("insight.history failed")
    };
    let points: Vec<_> = history
        .series
        .iter()
        .flat_map(|r| &r.points)
        .map(|p| p.start_ms)
        .collect();
    report.check("evidence", "history after recovery", [fault], points);
}

#[tokio::test]
async fn cellular_after_sleep_is_visible_even_when_the_wifi_window_is_empty() {
    // The platform may deliver the new path on either side of its wake notification.
    for path_first in [false, true] {
        let s = Scenario::with_options(fake_sleep).await;
        let home = s.network().await;
        s.flows(&domain("home.test", 443), 1, 1, false).await;
        s.f.engine.platform_will_sleep();
        sleep_for(Duration::from_secs(20 * 60));
        s.at(20);
        if path_first {
            s.switch(cellular()).await;
            s.f.engine.platform_did_wake();
        } else {
            s.f.engine.platform_did_wake();
            s.switch(cellular()).await;
        }
        let mobile = s.network().await;
        assert_ne!(home, mobile);
        s.flows(&domain("video.test", 8443), 3, 1, false).await;
        let live = s.services().await;
        assert_eq!(live.network.as_ref(), Some(&mobile));
        assert_eq!(live.rows.len(), 1);
        assert_eq!(live.rows[0].counts.flows, 3);
        assert_eq!(live.rows[0].key.outbound.as_deref(), Some("b"));
        let Ok(Reply::InsightServicesMethod(previous)) =
            s.f.engine
                .handle(Request::InsightServicesMethod(InsightServicesQuery {
                    network: Some(home),
                }))
                .await
        else {
            panic!("insight.services failed")
        };
        assert!(previous.rows.is_empty() && previous.sites.is_empty());
    }
}

#[tokio::test]
async fn site_icons_require_recent_data_on_this_network_and_exact_domains() {
    use rivulet_control::types::InsightIconQuery;
    let mut profile: Value = serde_json::from_str(&config()).unwrap();
    profile["dns"] = json!({"hosts": {"spotify.com": ["8.8.4.4"], "www.spotify.com": ["8.8.4.4"]}});
    let s = Scenario::configured(&profile.to_string(), |o| o.recent_flows = 3).await;
    let denied = async |key: &str| {
        let query = Request::InsightIconMethod(InsightIconQuery {
            service: key.into(),
        });
        let result = tokio::time::timeout(Duration::from_secs(1), s.f.engine.handle(query)).await;
        assert!(
            matches!(result, Ok(Err(_))),
            "{key} should be rejected before any dial"
        );
    };
    s.exchange(&domain("edge.spotify.com", 443), 1, true).await;
    s.exchange(&domain("edge.spotify.com.example", 443), 1, false)
        .await;
    assert!(
        s.services()
            .await
            .sites
            .iter()
            .all(|r| r.icon_domain.is_none())
    );
    denied("spotify.com").await;
    s.exchange(&domain("edge.spotify.com", 443), 1, false).await;
    let sites = s.services().await.sites;
    let site = sites.iter().find(|r| r.name == "spotify.com").unwrap();
    assert_eq!(site.kind, InsightSubjectKind::Domain);
    assert_eq!(site.icon_domain.as_deref(), Some("spotify.com"));
    for key in [
        "site:spotify",
        "spotify",
        "https://spotify.com/",
        "SPOTIFY.COM",
        "spotify.com.",
        "edge.spotify.com",
        "elsewhere.com",
    ] {
        denied(key).await;
    }
    denied("site:spotify.com").await;
    denied("site:apple").await;
    // Both approved observations leave the raw flow buffer before
    // the client asks for a mark. Only the bounded source evidence remains.
    s.exchange(&domain("api.github.com", 443), 1, false).await;
    s.flows(&domain("busy.example", 443), 3, 1, false).await;
    let sites = s.services().await.sites;
    for (name, host) in [("spotify.com", "spotify.com"), ("github.com", "github.com")] {
        let site = sites.iter().find(|s| s.name == name).unwrap();
        assert!(site.hosts.is_empty());
        assert_eq!(site.icon_domain.as_deref(), Some(host));
    }
    // Both hosts go to the proxy by name, whatever the local DNS answers.
    let request = Request::InsightIconMethod(InsightIconQuery {
        service: "spotify.com".into(),
    });
    let (response, ()) = tokio::join!(s.f.engine.handle(request), async {
        for host in ["spotify.com", "www.spotify.com"] {
            let remote = s.f.hub.remote().await;
            assert_eq!(remote.target, domain(host, 443));
            remote.fault.fail(io::ErrorKind::ConnectionReset);
        }
    });
    let Ok(Reply::InsightIconMethod(icon)) = response else {
        panic!("website source refused")
    };
    assert_eq!(icon.service.as_deref(), Some("spotify.com"));
    assert_eq!(icon.domain, "spotify.com");
    assert!(icon.image.is_none());
    let after = s.services().await;
    assert_eq!(after.sites, sites);
    assert!(
        !after
            .activity
            .iter()
            .any(|a| a.domain == "spotify.com" || a.domain == "www.spotify.com")
    );
    s.switch(cellular()).await;
    denied("spotify.com").await;
    denied("github.com").await;
    s.exchange(&domain("edge.spotify.com", 443), 1, false).await;
    s.at(16);
    denied("spotify.com").await;
    denied("github.com").await;
    assert!(s.services().await.sites.is_empty());
}

#[tokio::test]
async fn no_icon_observations_when_recent_flow_collection_is_disabled() {
    let s = Scenario::with_options(|o| o.recent_flows = 0).await;
    s.exchange(&domain("push.apple.com", 443), 1, false).await;
    s.exchange(&domain("api.github.com", 443), 1, false).await;
    let report = s.services().await;
    assert_eq!(report.rows.len(), 2);
    assert!(report.sites.is_empty());
    assert!(report.activity.is_empty());
}

#[tokio::test]
async fn site_samples_are_recent_distinct_and_do_not_change_totals() {
    let s = Scenario::with_options(|_| {}).await;
    for i in [0, 1, 2, 3, 4, 5, 5] {
        s.exchange(&domain(&format!("cdn-{i}.video.test"), 443), 1, false)
            .await;
    }
    let report = s.services().await;
    assert_eq!(report.rows[0].counts.flows, 7);
    assert_eq!(report.activity.len(), 6);
    assert_eq!(report.sites.len(), 1);
    assert_eq!(
        report.sites[0].hosts,
        [
            "cdn-5.video.test",
            "cdn-4.video.test",
            "cdn-3.video.test",
            "cdn-2.video.test"
        ]
    );
    assert!(report.sites[0].icon_domain.is_none());
    s.at(16);
    assert!(s.services().await.sites.is_empty());
}

#[tokio::test]
async fn known_answers() {
    let mut report = Report::default();
    domains(&mut report).await;
    cutoff(&mut report).await;
    causes(&mut report).await;
    setup_failures(&mut report).await;
    short_faults(&mut report).await;
    incident(&mut report).await;
    report.finish();
}
