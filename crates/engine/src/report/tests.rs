use super::*;
use crate::insight::{Family, Key, Sample, Subject, Transport};
use rivulet_control::{
    Event,
    types::{Flow, ReportCategory::*},
};

/// A round time; every flow and event of the tests ends in the hour
/// before it.
const NOW: u64 = 1_800_000_000_000 - 1_800_000_000_000 % HOUR_MS;

const NETWORK: &str = "c0ffee00c0ffee00";

/// Values of each category, which must not appear when it is dropped.
fn canaries(category: ReportCategory) -> &'static [&'static str] {
    match category {
        Addresses => &[
            "203.0.113.77",
            "192.168.77.1",
            "canary-server.example",
            ":4433",
            ":7890",
        ],
        Domains => &["canary-domain.example"],
        Networks => &["CanaryWiFi", NETWORK],
        Nodes => &["CanaryNode", "CanarySub"],
        Services => &["canaryservice"],
        Apps => &["com.canary.app"],
    }
}

/// Values that never appear.
const NEVER: &[&str] = &[
    "canary-account",
    "canarytoken",
    "/Applications/Canary.app",
    "canary-device",
    "canary-free-text",
];

fn flow(id: u64, ended_ms: u64, domain: &str) -> Flow {
    serde_json::from_value(json!({
        "id": id, "generation": 1, "inbound": "mixed-in", "source": "127.0.0.1:50000",
        "destination": format!("{domain}:443"), "network": "tcp", "domain": domain,
        "registrable_domain": domain, "service": "canaryservice", "network_id": NETWORK,
        "app": "com.canary.app", "process": "/Applications/Canary.app/Contents/MacOS/Canary",
        "route": {"outbound": "CanaryNode", "reason": "canary-free-text canary-domain.example", "selectors": []},
        "state": "closed", "started_ms": ended_ms - 10, "ended_ms": ended_ms,
        "end": {"reason": "error", "error": "canary-free-text connecting to 203.0.113.77:4433"},
    }))
    .unwrap()
}

fn event(value: Value) -> Event {
    serde_json::from_value(value).unwrap()
}

struct Fixture {
    _dir: tempfile::TempDir,
    sources: Sources,
}

impl Fixture {
    /// A report's sources with a value of each category and of the never
    /// kept ones in every part that can hold them, and `flows` flows.
    fn new(flows: u64) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (insight, _) = Insight::with_offset(dir.path(), false, Box::new(|_| 8 * 3600));
        insight.set_origins(true);
        let timeline = Timeline::new(dir.path(), false);
        for i in 0..flows {
            let ended = NOW - HOUR_MS / 2 + i;
            timeline.flow(&flow(i, ended, "canary-domain.example"), &[]);
            if i % 50 == 0 {
                timeline.flush(NOW).unwrap();
            }
        }
        timeline.event(
            NOW - 1000,
            Some(NETWORK),
            &event(json!({"kind": "group_switched", "data": {
                "group": "auto", "previous": "CanaryNode", "member": "direct",
                "reason": "failure", "network": "tcp", "service": "canaryservice",
            }})),
        );
        timeline.event(
            NOW - 900,
            Some(NETWORK),
            &event(json!({"kind": "config_applied", "data": {
                "generation": 2, "actor": "canary-account", "account": "canary-account",
            }})),
        );
        let identity = json!({
            "id": NETWORK, "kind": "wifi", "name": "CanaryWiFi", "name_source": "wifi",
            "wifi_name": "CanaryWiFi", "gateway": "192.168.77.1",
        });
        timeline.event(
            NOW - 800,
            Some(NETWORK),
            &event(json!({"kind": "network_changed", "data": {
                "previous": null, "network": identity, "change": "started",
            }})),
        );
        let mut sample = Sample {
            key: Key {
                network: NETWORK.into(),
                subject: Subject::Domain("canary-domain.example".into()),
                outbound: Some("CanaryNode".into()),
                family: Family::V4,
                transport: Transport::Tcp,
            },
            group: None,
            values: [Some(30.0); crate::insight::STAGES],
            failed: None,
            up: 1,
            down: 2,
            origin: Some((
                rivulet_control::types::FlowOriginKind::App,
                "com.canary.app".into(),
            )),
            target: Some((
                rivulet_control::types::FlowTargetKind::Domain,
                "canary-domain.example".into(),
            )),
            direct: false,
            kernel: false,
            processing_ms: None,
        };
        insight.record(&sample, NOW - 600_000);
        sample.key.subject = Subject::Service("canaryservice".into());
        insight.record(&sample, NOW - 600_000);
        // A historical table can have the same name as a current domain.
        sample.key.subject = Subject::Service("canary-domain.example".into());
        insight.record(&sample, NOW - 600_000);
        let known = HashMap::from([
            ("CanaryNode".to_owned(), Known::Of(Nodes)),
            ("CanarySub".to_owned(), Known::Of(Nodes)),
            ("auto".to_owned(), Known::Of(Nodes)),
            ("mixed-in".to_owned(), Known::Config),
            (NETWORK.to_owned(), Known::Of(Networks)),
            ("CanaryWiFi".to_owned(), Known::Of(Networks)),
        ]);
        let group: GroupStatus = serde_json::from_value(json!({
            "kind": "urltest", "manual": false, "members": ["CanaryNode", "direct"],
            "tcp": "CanaryNode", "in_use": true, "services": [],
        }))
        .unwrap();
        let sources = Sources {
            insight: Arc::new(insight),
            timeline: Arc::new(timeline),
            logs: vec![LogLine {
                time_ms: NOW - 700,
                level: LogLevel::Warn,
                event: serde_json::to_vec(&event(json!({"kind": "config_applied", "data": {
                    "generation": 3, "actor": "canary-account",
                }})))
                .unwrap()
                .into(),
            }],
            logs_without_event: 4,
            logs_beyond: 0,
            config: json!({
                "nodes": {"naive": 1},
                "subscriptions": [{"subscription": "CanarySub", "nodes": 1,
                    "url": "https://sub.example/?token=canarytoken"}],
                "device": {"device_name": "canary-device", "hostname": "canary-device"},
                "facts": [
                    {"fact": "outbounds.CanaryNode.server", "server": "canary-server.example"},
                    {"fact": "outbounds.CanaryNode.server_port", "server_port": 4433},
                    {"fact": "outbounds.CanaryNode.tls.enabled", "enabled": true},
                    {"fact": "inbounds.mixed-in.listen", "listen": "192.168.77.1:7890"},
                ],
                "servers": ["203.0.113.77"],
                "app_path": "/Applications/Canary.app",
            }),
            networks: vec![serde_json::from_value(identity).unwrap()],
            current: Some(NETWORK.into()),
            conclusions: HashMap::from([(
                NETWORK.to_owned(),
                vec![InsightNetworkConclusion::Ipv6Unreachable],
            )]),
            holds: vec![
                serde_json::from_value(json!({
                    "key": "service_down:site:canary-domain.example", "kind": "service_down",
                    "object": {"kind": "site", "name": "canary-domain.example"},
                    "level": "tells_why", "scope": "device",
                    "evidence": {"count": 2, "first_ms": NOW - 500, "last_ms": NOW - 400},
                    "text": "conclusion.service_down",
                    "args": {"outbounds": "CanaryNode, direct"}, "since_ms": NOW - 500,
                }))
                .unwrap(),
            ],
            groups: vec![("auto".into(), group)],
            findings: Vec::new(),
            nodes: Context::default(),
            known,
            platform: PLATFORM,
            build: "test".into(),
            offset_s: 8 * 3600,
        };
        Fixture { _dir: dir, sources }
    }

    /// Every page of a report keeping `keep`.
    fn report(&self, keep: Vec<ReportCategory>) -> Vec<InsightReport> {
        self.query(InsightReportQuery {
            keep: Some(keep),
            ..Default::default()
        })
    }

    fn query(&self, query: InsightReportQuery) -> Vec<InsightReport> {
        let (mut at, mut first) = cursor(query, NOW).unwrap();
        let mut pages = Vec::new();
        loop {
            let (page, warnings) = page(&self.sources, at.clone(), first).unwrap();
            assert!(warnings.is_empty());
            first = false;
            let next = page.next.clone();
            pages.push(page);
            match next {
                Some(next) => at = next,
                None => return pages,
            }
        }
    }

    /// The same subject in a current finding, its timeline event and the
    /// log of the event and resulting attention item.
    fn finding(&mut self, kind: &str, name: &str) {
        let finding: InsightFinding = serde_json::from_value(json!({
            "network": NETWORK, "states": ["failing_more"],
            "since_ms": NOW - 600_000, "window_start_ms": NOW - 600_000,
            "cause": {"kind": "service", "service": name},
            "evidence": [{
                "key": {"network": NETWORK, "kind": kind, "name": name, "outbound": "CanaryNode"},
                "states": ["failing_more"], "since_ms": NOW - 600_000,
                "flows": 8, "failure_rate": 1.0,
            }],
        }))
        .unwrap();
        self.sources.findings.push(finding.clone());
        let started = Event::InsightFindingStarted(finding);
        self.sources
            .timeline
            .event(NOW - 500, Some(NETWORK), &started);
        let raised = event(json!({"kind": "attention_raised", "data": {
            "key": format!("service_down:{name}"), "level": "diagnosis",
            "conclusion_level": "tells_why",
            "since_ms": NOW - 500, "updated_ms": NOW - 500,
            "text": "conclusion.service_down",
            "kind": "service_down", "data": {
                "network": NETWORK, "service": name, "outbounds": ["CanaryNode", "direct"],
                "failure_rate": 1.0,
            },
        }}));
        let ring = crate::logs::LogRing::new(LogLevel::Info, 2);
        for event in [started, raised] {
            ring.push(
                LogLevel::Info,
                NOW - 500,
                crate::logs::describe(&event),
                Some(event),
            );
        }
        self.sources
            .logs
            .extend(ring.events(NOW - HOUR_MS, NOW, MAX_LOGS).0);
    }
}

fn text(pages: &[InsightReport]) -> String {
    pages
        .iter()
        .flat_map(|p| p.lines.iter())
        .map(|l| format!("{l}\n"))
        .collect()
}

fn records(pages: &[InsightReport]) -> Vec<Value> {
    pages
        .iter()
        .flat_map(|p| p.lines.iter())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn first<'a>(records: &'a [Value], pointer: &str) -> &'a Value {
    records
        .iter()
        .find_map(|r| r.pointer(pointer))
        .unwrap_or_else(|| panic!("missing {pointer}"))
}

#[test]
fn a_domain_has_one_code_in_history_findings_events_logs_and_flows() {
    let mut f = Fixture::new(1);
    let name = "canary-domain.example";
    f.finding("domain", name);
    // Neither a matching configuration name nor the default services
    // setting should disclose the evidence.
    f.sources.known.insert(name.into(), Known::Config);
    f.sources
        .known
        .insert(format!("service_down:{name}"), Known::Config);
    let default = f.query(InsightReportQuery::default());
    let rows = records(&default);
    assert_eq!(
        first(&rows, "/log/event/data/data/outbounds/0"),
        "CanaryNode"
    );
    assert_eq!(first(&rows, "/flow/app"), "com.canary.app");
    for pages in [
        default,
        f.report(vec![Services]),
        f.report(vec![]),
        f.report(vec![Addresses, Services, Nodes, Apps, Networks]),
        f.report(vec![Domains]),
    ] {
        let rows = records(&pages);
        let header = &rows[0]["report"];
        let kept = header["keep"]
            .as_array()
            .unwrap()
            .contains(&json!("domains"));
        let domain = first(&rows, "/flow/domain");
        if kept {
            assert_eq!(domain, name);
        } else {
            assert!(!text(&pages).contains(name));
            assert!(domain.as_str().unwrap().starts_with("domain-"));
        }
        for pointer in [
            "/service/domain",
            "/flow/registrable_domain",
            "/finding/cause/service",
            "/finding/evidence/0/key/name",
            "/event/event/data/cause/service",
            "/event/event/data/evidence/0/key/name",
            "/log/event/data/cause/service",
            "/log/event/data/evidence/0/key/name",
            "/log/event/data/data/service",
        ] {
            assert_eq!(first(&rows, pointer), domain, "{pointer}");
        }
        let ids: Vec<_> = rows
            .iter()
            .filter_map(|r| r.pointer("/service/service"))
            .collect();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&first(&rows, "/flow/service")));
        assert!(ids.contains(&domain));
        assert_eq!(first(&rows, "/flow/network"), "tcp");
        for name in ["domains", "services"] {
            let category = header["categories"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["category"] == name)
                .unwrap();
            assert_eq!(category["values"], 1, "{name}");
        }
    }
}

#[test]
fn service_alerts_keep_ports_only_with_addresses() {
    for name in ["canary-domain.example:8443", "[2001:db8::1]:8443"] {
        let mut f = Fixture::new(1);
        f.finding("service", name);
        for keep in [
            vec![Services],
            vec![Domains],
            vec![Addresses],
            vec![Domains, Addresses],
        ] {
            let ports = keep.contains(&Addresses);
            let rows = records(&f.report(keep));
            let value = first(&rows, "/finding/cause/service");
            assert_eq!(first(&rows, "/log/event/data/data/service"), value);
            assert_eq!(first(&rows, "/event/event/data/evidence/0/key/name"), value);
            if name.starts_with('[') {
                if ports {
                    assert_eq!(value, name);
                } else {
                    let code = value.as_str().unwrap();
                    assert!(code.starts_with("ip6-public-") && !code.contains(':'));
                }
            } else {
                let domain = first(&rows, "/flow/domain").as_str().unwrap();
                if ports {
                    assert_eq!(value.as_str().unwrap(), format!("{domain}:8443"));
                } else {
                    assert_eq!(value, domain);
                }
            }
        }
    }
}

#[test]
fn service_values_follow_their_own_category_even_in_nested_events() {
    for (name, category, prefix) in [
        ("legacy:video", Services, "service-"),
        ("atlas:video", Services, "service-"),
        ("atlas:example.org", Domains, "domain-"),
        ("example.com", Domains, "domain-"),
        ("203.0.113.77", Addresses, "ip4-public-"),
        ("2001:db8::1", Addresses, "ip6-public-"),
        ("daemon.info", Domains, "domain-"), // Also a protocol word.
    ] {
        let mut f = Fixture::new(0);
        f.finding("service", name);
        let mut old = flow(1, NOW - 500, "other.org");
        old.service = Some(name.into());
        f.sources.timeline.flow(&old, &[]);
        for keep in [vec![Services], vec![Domains], vec![Addresses], vec![]] {
            let kept = keep.contains(&category);
            let pages = f.report(keep);
            let rows = records(&pages);
            let value = first(&rows, "/finding/cause/service");
            if kept {
                assert_eq!(
                    value,
                    if category == Domains {
                        name.strip_prefix("atlas:").unwrap_or(name)
                    } else {
                        name
                    }
                );
            } else {
                assert!(
                    value.as_str().unwrap().starts_with(prefix),
                    "{name}: {value}"
                );
                assert!(!text(&pages).contains(&format!("\"{name}\"")));
            }
            assert_eq!(first(&rows, "/flow/service"), value);
            assert_eq!(first(&rows, "/event/event/data/evidence/0/key/name"), value);
            assert_eq!(first(&rows, "/log/event/data/data/service"), value);
        }
    }
}

#[test]
fn a_dropped_category_and_the_never_kept_values_appear_nowhere() {
    let f = Fixture::new(3);
    let all = text(&f.report(ReportCategory::ALL.to_vec()));
    for category in ReportCategory::ALL {
        for canary in canaries(category) {
            assert!(all.contains(canary), "{canary} is not in the report at all");
        }
    }
    for canary in NEVER {
        assert!(!all.contains(canary), "{canary} kept with everything kept");
    }
    for dropped in ReportCategory::ALL {
        let keep = ReportCategory::ALL
            .into_iter()
            .filter(|c| *c != dropped)
            .collect();
        let report = text(&f.report(keep));
        for canary in canaries(dropped).iter().chain(NEVER) {
            assert!(
                !report.contains(canary),
                "{canary} kept with {dropped:?} dropped:\n{report}"
            );
        }
    }
    let none = text(&f.report(Vec::new()));
    for canary in ReportCategory::ALL
        .into_iter()
        .flat_map(canaries)
        .chain(NEVER)
    {
        assert!(!none.contains(canary), "{canary} kept with nothing kept");
    }
}

#[test]
fn codes_keep_family_and_scope_and_what_is_not_private() {
    let f = Fixture::new(1);
    let report = text(&f.report(Vec::new()));
    assert!(report.contains("\"ip4-private-"), "{report}");
    assert!(report.contains("\"domain-"));
    assert!(report.contains("\"node-"));
    assert!(report.contains("\"net-"));
    assert!(report.contains("\"service-"));
    assert!(report.contains("\"app-"));
    // Not private: the inbound, the protocol and the kind of network.
    assert!(report.contains("\"mixed-in\""));
    assert!(report.contains("\"naive\""));
    assert!(report.contains("\"wifi\""));
    // Fact keys keep their words, with names coded.
    assert!(report.contains("\"outbounds.node-"));
    assert!(report.contains(".tls.enabled\""));
}

#[test]
fn codes_hold_across_pages_and_differ_between_reports() {
    let f = Fixture::new(1500);
    let first = f.report(Vec::new());
    assert!(first.len() > 2, "{} pages", first.len());
    let code = |pages: &[InsightReport], page: usize| -> String {
        let line = pages[page]
            .lines
            .iter()
            .find(|l| l.contains("\"kind\":\"flow\""))
            .unwrap();
        let v: Value = serde_json::from_str(line).unwrap();
        v["flow"]["domain"].as_str().unwrap().to_owned()
    };
    let last = first.len() - 1;
    assert_eq!(code(&first, 1), code(&first, last));
    assert!(code(&first, 1).starts_with("domain-"));
    let second = f.report(Vec::new());
    assert_ne!(code(&first, 1), code(&second, 1));
}

#[test]
fn pages_stay_small_and_keep_the_newest_flows() {
    let f = Fixture::new(MAX_FLOWS + 100);
    let pages = f.report(ReportCategory::ALL.to_vec());
    for page in &pages {
        let size: usize = page.lines.iter().map(String::len).sum();
        assert!(size <= PAGE_BYTES, "{size} bytes in a page");
    }
    let records = records(&pages);
    let ids: Vec<u64> = records
        .iter()
        .filter(|r| r["kind"] == "flow")
        .map(|r| r["flow"]["id"].as_u64().unwrap())
        .collect();
    assert!(
        ids == (100..MAX_FLOWS + 100).collect::<Vec<_>>(),
        "{} flows from {:?} to {:?}",
        ids.len(),
        ids.first(),
        ids.last()
    );
    let header = &records[0]["report"];
    assert_eq!(records[0]["kind"], "report");
    assert_eq!(header["records"]["flow"], MAX_FLOWS);
    assert_eq!(header["removed"]["flows_beyond_limit"], 100);
    // The parts in order, each counted in the header.
    let kinds: Vec<&str> = records
        .iter()
        .map(|r| r["kind"].as_str().unwrap())
        .collect();
    let order: Vec<usize> = kinds[1..]
        .iter()
        .map(|k| PARTS.iter().position(|p| p == k).unwrap())
        .collect();
    assert!(order.is_sorted(), "{kinds:?}");
    for kind in PARTS {
        let n = kinds.iter().filter(|k| **k == kind).count() as u64;
        assert_eq!(header["records"][kind], n, "{kind}");
    }
}

#[test]
fn the_header_counts_values_and_what_was_left_out() {
    let f = Fixture::new(2);
    let pages = f.report(vec![Nodes]);
    let header = &records(&pages)[0]["report"];
    let category = |name: &str| {
        header["categories"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["category"] == name)
            .unwrap()
            .clone()
    };
    assert_eq!(category("nodes")["kept"], true);
    assert_eq!(category("domains")["kept"], false);
    assert_eq!(category("domains")["values"], 1);
    assert_eq!(category("apps")["values"], 1);
    assert!(header["removed"]["never"].as_u64().unwrap() >= 5);
    // The flows' error texts.
    assert!(header["removed"]["text"].as_u64().unwrap() >= 2);
    assert_eq!(header["removed"]["log_lines_without_event"], 4);
    assert_eq!(header["keep"], json!(["nodes"]));
    assert_eq!(header["covered"]["flow"]["since_ms"], NOW - HOUR_MS);
    assert_eq!(header["records"]["log"], 1);
    assert!(header["fields"]["outbound"]["stages"].is_string());
}

#[test]
fn a_cursor_carries_the_report_and_nothing_else() {
    let (cursor_of, first) = cursor(InsightReportQuery::default(), NOW).unwrap();
    assert!(first);
    assert_eq!(
        (cursor_of.since_ms, cursor_of.until_ms),
        (NOW - HOUR_MS, NOW)
    );
    assert_eq!(cursor_of.keep, [Nodes, Services, Apps]);
    let mut with_period = InsightReportQuery {
        since_ms: Some(NOW - HOUR_MS),
        after: Some(cursor_of.clone()),
        ..Default::default()
    };
    assert!(cursor(with_period.clone(), NOW).is_err());
    with_period.since_ms = None;
    assert!(!cursor(with_period, NOW).unwrap().1);
    let bad = InsightReportQuery {
        after: Some(InsightReportCursor {
            key: "zz".into(),
            ..cursor_of
        }),
        ..Default::default()
    };
    assert!(cursor(bad, NOW).is_err());
    let long = InsightReportQuery {
        since_ms: Some(NOW - MAX_PERIOD_MS - 1),
        ..Default::default()
    };
    assert!(cursor(long, NOW).is_err());
}

#[test]
fn discovery_hints_never_survive_as_known_configuration_names() {
    let known = HashMap::from([
        ("Google".to_owned(), Known::Config),
        ("www.google.com".to_owned(), Known::Config),
    ]);
    let mut privacy = Privacy::new([7; 32], &[Services], &known);
    let filtered = privacy.record(json!({
        "activity":[{"domain":"www.google.com","labels":["Google","谷歌"]}],
        "sites":[{"kind":"domain","hosts":["www.google.com"],"icon_domain":"google.com"}],
        "labels":["Google"],"site_name":"Google"
    }));
    assert!(filtered.get("activity").is_none());
    assert!(filtered.get("labels").is_none());
    assert!(filtered.get("site_name").is_none());
    assert!(!filtered.to_string().contains("google.com"));
}

#[test]
fn the_header_counts_omitted_flows_once_and_a_full_page_stops_the_scan() {
    use crate::timeline::DECODES;
    let f = Fixture::new(MAX_FLOWS + 100);
    let (cursor, first) = cursor(InsightReportQuery::default(), NOW).unwrap();
    DECODES.set(0);
    let (report, warnings) = page(&f.sources, cursor, first).unwrap();
    assert!(warnings.is_empty());
    let next = report.next.unwrap();
    assert_eq!(PARTS[next.part as usize], "flow");
    assert!(next.sent > 0 && next.sent < MAX_FLOWS);
    // Three events in the header and body. The header revisits only
    // retained flows. The page reads through its first overflow record.
    let header = MAX_FLOWS + 100 + 3 + MAX_FLOWS;
    let body = 3 + 100 + next.sent + 1;
    assert_eq!(DECODES.get() as u64, header + body);
}
