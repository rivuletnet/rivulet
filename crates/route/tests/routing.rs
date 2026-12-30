use rivulet_config::{
    FactoryLookup, parse_config,
    rules::{Action, Network, NetworkType, Origin, RuleSetFormat},
};
use rivulet_core::{
    addr::{DomainName, Target},
    component::{ComponentKind, SettingsFactory},
    tag::Tag,
};
use rivulet_route::*;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    net::{IpAddr, SocketAddr},
};

struct Registry;
impl FactoryLookup for Registry {
    fn lookup(&self, _: ComponentKind, _: &str) -> Option<&dyn SettingsFactory> {
        None
    }
}
fn compile(rules: Value, set: Option<RuleSet>) -> Result<Table> {
    let config=parse_config(&json!({"nodes":[{"type":"direct","name":"final"}],
    "final":"final","rules":rules,"rule_sets":[{"name":"set","format":"source","path":"test.json"}]}).to_string(),&Registry).unwrap();
    Table::traffic(
        &config.route().policy,
        &set.into_iter()
            .map(|s| (Tag::new("set").unwrap(), s))
            .collect(),
    )
}
fn facts(s: &str, p: u16) -> Facts {
    Facts::new(
        s.parse::<IpAddr>()
            .map(|ip| Target::Socket(SocketAddr::new(ip, p)))
            .unwrap_or_else(|_| Target::Domain(DomainName::new(s).unwrap(), p)),
    )
}
fn decided(t: &Table, f: &Facts, expected: Option<usize>) {
    for trace in [false, true] {
        let Step::Done(d) = t.evaluate(f, trace).step() else {
            panic!("unexpected need")
        };
        assert_eq!(d.rule, expected, "{f:?}");
    }
}

#[test]
fn resolution_and_explain() {
    let table = compile(
        json!([
            {"name":"sleeping","disabled":true,"action":"reject"},
            {"name":"numeric","ip_cidr":"192.0.2.1","action":"reject"},
            {"resolve":true,"network":"udp","ip_is_private":true,"action":"reject"},
            {"resolve":true,"ip_cidr":"192.0.2.0/24","action":"reject"},
            {"resolve":true,"ip_cidr":"::/0","action":"reject"},
            {"action":"reject"},
            {"action":"reject"}
        ]),
        None,
    )
    .unwrap();
    assert_eq!(
        table
            .diagnostics()
            .iter()
            .map(|d| (d.rule, d.level))
            .collect::<Vec<_>>(),
        [(1, Level::Hint), (6, Level::Warning)]
    );
    for (ips, want) in [
        (vec!["2001:db8::1", "192.0.2.10"], 3),
        (vec!["2001:db8::1"], 4),
        (vec![], 5),
    ] {
        let mut f = facts("example.com", 80);
        f.network = Some(Network::Tcp);
        for explain in [true, false] {
            let mut ev = table.evaluate(&f, explain);
            assert_eq!(ev.step(), Step::Need(Need::Resolve));
            assert!(
                ev.supply(Answer::Domain {
                    name: None,
                    source: DomainSource::Sniff,
                    elapsed_ms: 0
                })
                .is_err()
            );
            assert_eq!(ev.step(), Step::Need(Need::Resolve));
            ev.supply(Answer::Resolved {
                result: Resolution::Addresses(ips.iter().map(|s| s.parse().unwrap()).collect()),
                server: Tag::new("dns").ok(),
                elapsed_ms: 8,
            })
            .unwrap();
            let Step::Done(d) = ev.step() else { panic!() };
            assert_eq!(d.rule, Some(want));
            if explain {
                let trace = serde_json::to_value(ev.trace()).unwrap();
                let events = trace["events"].as_array().unwrap();
                assert_eq!(events[0]["result"], "skipped");
                assert_eq!(events[1]["reason"], "resolve_disabled");
                assert_eq!(events[2]["reason"], "network");
                assert_eq!(events[3]["rule"], 3);
                assert_eq!(events[4]["server"], "dns");
                assert_eq!(
                    events.iter().filter(|e| e["event"] == "requested").count(),
                    1
                );
                assert_eq!(trace["decision"]["rule"], want);
            } else {
                assert!(ev.trace().is_none())
            }
        }
    }
    let mut f = facts("example.com", 80);
    f.resolved = Some(Resolution::Addresses(vec!["192.0.2.1".parse().unwrap()]));
    decided(&table, &f, Some(3));
}

#[test]
fn domain_recovery_is_optional_and_known_alternatives_win() {
    let table = compile(
        json!([
            {"any":[{"domain_suffix":"x.example"},{"port":80}],"action":"reject"},
            {"domain_regex":"^host","action":"reject"},
            {"not":{"domain_wildcard":"*.example"},"action":"reject"}
        ]),
        None,
    )
    .unwrap();
    for explain in [false, true] {
        let mut f = facts("192.0.2.1", 80);
        f.can_sniff = true;
        decided(&table, &f, Some(0));
        let mut f = facts("192.0.2.1", 443);
        decided(&table, &f, Some(2));
        f.can_sniff = true;
        for (answer, want) in [
            (Some("a.x.example"), 0),
            (Some("host.example"), 1),
            (None, 2),
        ] {
            let mut eval = table.evaluate(&f, explain);
            assert_eq!(eval.step(), Step::Need(Need::Domain));
            eval.supply(Answer::Domain {
                name: answer.map(|s| DomainName::new(s).unwrap()),
                source: DomainSource::Sniff,
                elapsed_ms: 10,
            })
            .unwrap();
            let Step::Done(d) = eval.step() else { panic!() };
            assert_eq!(d.rule, Some(want));
        }
    }
}

#[test]
fn authored_sources_and_binary_share_semantics() {
    for (format, bytes) in [
        (
            RuleSetFormat::Json,
            include_bytes!("fixtures/headless.json").as_slice(),
        ),
        (
            RuleSetFormat::Srs,
            include_bytes!("fixtures/headless.srs").as_slice(),
        ),
    ] {
        let set = RuleSet::parse(format, bytes).unwrap();
        let t = compile(json!([{"rule_set":"set","action":"reject"}]), Some(set)).unwrap();
        for (host, port, hit) in [
            ("unit.example", 443, true),
            ("x.unit.example", 8000, true),
            ("x.unit.example", 8002, true),
            ("x.unit.example", 8003, false),
            ("badunit.example", 443, false),
            ("child.example", 443, false),
            ("sub.child.example", 443, true),
            ("192.0.2.63", 443, false),
            ("192.0.2.64", 443, true),
            ("192.0.2.127", 443, true),
            ("192.0.2.128", 443, false),
            ("2001:db8::3", 443, true),
            ("2001:db8::4", 443, false),
            ("logic.example", 1, true),
            ("unreachable.example", 443, false),
            ("r12.example", 1, true),
            ("xfragment.example", 1, true),
        ] {
            let mut f = facts(host, port);
            f.source_ip = Some("203.0.113.1".parse().unwrap());
            f.source_port = Some(1024);
            decided(&t, &f, hit.then_some(0));
        }
        let mut f = facts("miss.example", 65535);
        f.network = Some(Network::Udp);
        f.source_ip = Some("203.0.113.255".parse().unwrap());
        f.source_port = Some(1234);
        decided(&t, &f, Some(0));
        f.source_ip = Some("203.0.113.255".parse().unwrap());
        f.source_port = Some(1235);
        decided(&t, &f, None);
        let mut f = facts("dns.example", 0);
        f.query_type = Some(65);
        decided(&t, &f, Some(0));
    }
}
#[test]
fn indexed_rules_keep_order_and_label_boundaries() {
    let mut rules: Vec<_> = (0..200)
        .map(|i| json!({"domain_suffix":format!("{i}.example"),"action":"reject"}))
        .collect();
    rules[30] = json!({"domain_suffix":".ExAmPlE","port":80,"action":"reject"});
    rules[60] = json!({"domain_wildcard":"a?*.example","action":"reject"});
    let t = compile(Value::Array(rules), None).unwrap();
    for (n, p, r) in [
        ("90.example", 80, Some(30)),
        ("90.example", 443, Some(90)),
        ("99.badexample", 80, None),
        ("a.b.unknown.example", 443, Some(60)),
    ] {
        decided(&t, &facts(n, p), r)
    }
    let t=compile(json!([{"not":{"any":[{"ip_is_private":true},{"auth_user":"test"}]},"all":[{"network":"icmp"},{"source_port_range":":100"},{"source_ip_is_private":true}],"action":"reject"}]),None).unwrap();
    let mut f = facts("192.0.2.1", 0);
    f.network = Some(Network::Icmp);
    f.source_ip = Some("10.0.0.1".parse().unwrap());
    f.source_port = Some(100);
    decided(&t, &f, Some(0));
    f.auth_user = Some("test".into());
    decided(&t, &f, None);
}

#[test]
fn dns_policy_shares_compiler() {
    let config=parse_config(r#"{"nodes":[{"type":"direct","name":"direct"}],"final":"direct","dns":{"rules":[{"origin":"route","any":[{"query_type":"HTTPS"},{"query_type":28}],"action":"reject","method":"refused"}]}}"#,&Registry).unwrap();
    let t = Table::dns(&config.dns().policy, &BTreeMap::new()).unwrap();
    let mut f = facts("dns.example", 53);
    f.origin = Some(Origin::Route);
    f.query_type = Some(65);
    let Step::Done(d) = t.evaluate(&f, false).step() else {
        panic!()
    };
    assert!(matches!(d.action, Some(Action::Reject(_))));
    f.origin = Some(Origin::Hijack);
    decided(&t, &f, None);
}

#[test]
fn malformed_inputs_and_regex_errors() {
    for bytes in [
        br#"{"version":6,"rules":[]}"#.as_slice(),
        br#"{"version":5,"rules":[{"ip_cidr":"oops"}]}"#,
        br#"{"version":1,"rules":[{"process_name":"test"}]}"#,
    ] {
        let e = RuleSet::parse(RuleSetFormat::Json, bytes).unwrap_err();
        assert!(e.to_string().contains('/'));
    }
    for payload in [
        &[1, 0, 6, 1, 255][..],
        &[1, 0, 2, 0, 0, 0, 0],
        &[255; 8],
        &[1, 0, 255, 0],
        &[1, 1, 9, 0, 1],
        &[0, 7],
    ] {
        let mut bytes = b"SRS\x05".to_vec();
        bytes.extend(miniz_oxide::deflate::compress_to_vec_zlib(payload, 1));
        assert!(
            RuleSet::parse(RuleSetFormat::Srs, &bytes)
                .unwrap_err()
                .to_string()
                .contains("byte")
        );
    }
    let srs = include_bytes!("fixtures/headless.srs");
    for i in 0..srs.len() {
        assert!(RuleSet::parse(RuleSetFormat::Srs, &srs[..i]).is_err())
    }
    for pattern in [r"[a&&b]", r"a{1001}", r"(?x)example"] {
        assert!(
            compile(json!([{"domain_regex":pattern,"action":"reject"}]), None)
                .unwrap_err()
                .to_string()
                .contains("rule 0")
        );
    }
}

#[test]
fn indexed_disjunction_preserves_deferred_facts() {
    let mut entries: Vec<_> = (0..64)
        .map(|i| json!({"domain_suffix":format!("{i}.example"),"port":443}))
        .collect();
    entries.push(json!({"ip_cidr":"192.0.2.0/24","port":443}));
    entries.push(json!({"domain_regex":"(?i)^(?:MATCH)[[:digit:]]+$"}));
    let set = RuleSet::parse(
        RuleSetFormat::Json,
        &serde_json::to_vec(&json!({"version":2,"rules":entries})).unwrap(),
    )
    .unwrap();
    let t = compile(
        json!([{"resolve":true,"rule_set":"set","action":"reject"}]),
        Some(set),
    )
    .unwrap();
    decided(&t, &facts("sub.63.example", 443), Some(0));
    decided(&t, &facts("sub.63.example", 80), None);
    decided(&t, &facts("match4", 443), Some(0));
    for trace in [false, true] {
        let f = facts("unknown.example", 443);
        let mut ev = t.evaluate(&f, trace);
        assert_eq!(ev.step(), Step::Need(Need::Resolve));
        ev.supply(Answer::Resolved {
            result: Resolution::Addresses(vec!["192.0.2.1".parse().unwrap()]),
            server: None,
            elapsed_ms: 1,
        })
        .unwrap();
        let Step::Done(d) = ev.step() else { panic!() };
        assert_eq!(d.rule, Some(0));
    }
}

fn candidates(ip: &str, port: u16, names: &[(&str, bool)], can_sniff: bool) -> Facts {
    let mut f = facts(ip, port);
    f.can_sniff = can_sniff;
    f.domain = DomainFact::Candidates(
        names
            .iter()
            .map(|&(n, reliable)| Candidate {
                name: DomainName::new(n).unwrap(),
                reliable,
            })
            .collect(),
    );
    f
}
fn sniffed(name: Option<&str>) -> Answer {
    Answer::Domain {
        name: name.map(|s| DomainName::new(s).unwrap()),
        source: DomainSource::Sniff,
        elapsed_ms: 3,
    }
}
fn done(ev: &mut Evaluation) -> Decision {
    let Step::Done(d) = ev.step() else {
        panic!("unexpected need")
    };
    d
}
fn events(ev: &Evaluation) -> Vec<Value> {
    let trace = serde_json::to_value(ev.trace().unwrap()).unwrap();
    trace["events"].as_array().unwrap().clone()
}
// Rule 0 is decided by a suffix, rule 1 by a port, rule 2 by an excluded suffix.
fn cdn_table() -> Table {
    compile(
        json!([
            {"domain_suffix":"cdn.example","action":"reject"},
            {"all":[{"domain_keyword":"video"},{"port":8443}],"action":"reject"},
            {"not":{"domain_suffix":"other.test"},"action":"reject"}
        ]),
        None,
    )
    .unwrap()
}

#[test]
fn agreeing_candidates_decide_without_sniffing() {
    let t = cdn_table();
    let f = candidates(
        "192.0.2.1",
        443,
        &[("a.cdn.example", true), ("b.cdn.example", false)],
        true,
    );
    for explain in [false, true] {
        let mut ev = t.evaluate(&f, explain);
        let d = done(&mut ev);
        assert_eq!(d.rule, Some(0));
        assert!(!d.candidates_disagreed);
        assert_eq!(d.sniff, None);
        if explain {
            let e = events(&ev);
            assert_eq!(e[0]["event"], "domain_fact");
            let list = &e[0]["fact"]["candidates"];
            assert_eq!(list[0]["name"], "a.cdn.example");
            assert_eq!(list[0]["reliable"], true);
            assert_eq!(list[1]["reliable"], false);
            assert_eq!(e[1]["candidates"][0]["condition"], "domain_suffix");
            assert_eq!(e[1]["candidates"][0]["results"], json!([true, true]));
            assert_eq!(e[1]["candidates"][0]["settlement"], "agreed");
        }
    }
    // Candidates that all miss rule 0 and agree on rule 2's exclusion reach rule 2.
    let f = candidates(
        "192.0.2.1",
        443,
        &[("x.test", true), ("y.test", true)],
        true,
    );
    decided(&t, &f, Some(2));
}

#[test]
fn disputed_condition_requests_sniffing_and_the_answer_wins() {
    let t = cdn_table();
    let f = candidates(
        "192.0.2.1",
        443,
        &[("a.cdn.example", true), ("a.other.test", false)],
        true,
    );
    for explain in [false, true] {
        for (answer, rule, outcome) in [
            (Some("a.cdn.example"), Some(0), SniffOutcome::Found),
            (Some("a.other.test"), None, SniffOutcome::Found),
            // Sniffed names need not be among the candidates.
            (Some("elsewhere.example"), Some(2), SniffOutcome::Found),
            // After a failure, rules whose outcome differs across candidates miss: rule 0
            // matches only the first candidate, rule 2 only the first as well.
            (None, None, SniffOutcome::Failed),
        ] {
            let mut ev = t.evaluate(&f, explain);
            assert_eq!(ev.step(), Step::Need(Need::Domain));
            assert!(
                ev.supply(Answer::Resolved {
                    result: Resolution::NoRecords,
                    server: None,
                    elapsed_ms: 0
                })
                .is_err()
            );
            ev.supply(sniffed(answer)).unwrap();
            let d = done(&mut ev);
            assert_eq!(d.rule, rule, "{answer:?}");
            assert!(d.candidates_disagreed);
            assert_eq!(d.sniff, Some(outcome));
            if explain {
                let e = events(&ev);
                assert_eq!(e[1]["event"], "requested");
                assert_eq!(e[1]["need"], "domain");
                let check = &e[1]["candidates"][0];
                assert_eq!(check["results"], json!([true, false]));
                assert_eq!(check["settlement"], "per_candidate");
                assert_eq!(
                    e[1]["candidate_outcomes"],
                    json!({"results":[true,false],"settlement":"sniff_requested"})
                );
                assert_eq!(e[2]["event"], "domain");
                assert_eq!(e[2]["source"], "sniff");
                if answer.is_none() {
                    assert_eq!(e[3]["reason"], "candidates_disagree");
                    assert_eq!(e[3]["candidates"][0]["settlement"], "per_candidate");
                    assert_eq!(e[3]["candidate_outcomes"]["settlement"], "sniff_failed");
                    assert_eq!(e[5]["rule"], 2);
                    assert_eq!(e[5]["candidate_outcomes"]["results"], json!([true, false]));
                } else {
                    assert!(e[3].get("candidates").is_none());
                    assert!(e[3].get("candidate_outcomes").is_none());
                }
            }
        }
    }
}

#[test]
fn disputes_outweighed_by_other_conditions_do_not_sniff() {
    let t = cdn_table();
    // Rule 1's keyword is disputed but its port fails; rule 0 and 2 agree.
    for port in [443, 80] {
        let f = candidates(
            "192.0.2.1",
            port,
            &[("video.x.test", true), ("img.x.test", true)],
            true,
        );
        for explain in [false, true] {
            let mut ev = t.evaluate(&f, explain);
            let d = done(&mut ev);
            assert_eq!(d.rule, Some(2));
            assert!(!d.candidates_disagreed);
            assert_eq!(d.sniff, None);
            if explain {
                let e = events(&ev);
                assert_eq!(e[2]["rule"], 1);
                assert_eq!(e[2]["reason"], "port");
                assert_eq!(e[2]["candidates"][0]["settlement"], "not_needed");
                assert!(e[2].get("candidate_outcomes").is_none());
            }
        }
    }
    // The same dispute decides rule 1 on its port.
    let f = candidates(
        "192.0.2.1",
        8443,
        &[("video.x.test", true), ("img.x.test", true)],
        true,
    );
    assert_eq!(t.evaluate(&f, false).step(), Step::Need(Need::Domain));
    // An earlier agreed match never reaches the dispute.
    let t = compile(
        json!([
            {"port":443,"action":"reject"},
            {"domain_suffix":"cdn.example","action":"reject"}
        ]),
        None,
    )
    .unwrap();
    let f = candidates(
        "192.0.2.1",
        443,
        &[("a.cdn.example", true), ("x.test", true)],
        true,
    );
    decided(&t, &f, Some(0));
}

#[test]
fn unsniffable_disputes_are_false_and_explained() {
    let t = cdn_table();
    let f = candidates(
        "192.0.2.1",
        443,
        &[("a.cdn.example", true), ("a.other.test", false)],
        false,
    );
    for explain in [false, true] {
        let mut ev = t.evaluate(&f, explain);
        let d = done(&mut ev);
        // Rules 0 and 2 each match only the first candidate, so both miss.
        assert_eq!(d.rule, None);
        assert!(d.candidates_disagreed);
        assert_eq!(d.sniff, None);
        if explain {
            let e = events(&ev);
            assert_eq!(e[1]["result"], "missed");
            assert_eq!(e[1]["reason"], "candidates_disagree");
            assert_eq!(e[1]["candidates"][0]["settlement"], "per_candidate");
            assert_eq!(
                e[1]["candidate_outcomes"],
                json!({"results":[true,false],"settlement":"no_sniff"})
            );
            assert_eq!(e[3]["result"], "missed");
            assert_eq!(e[3]["reason"], "candidates_disagree");
            assert_eq!(e[3]["candidates"][0]["results"], json!([false, true]));
            assert_eq!(
                e[3]["candidate_outcomes"],
                json!({"results":[true,false],"settlement":"no_sniff"})
            );
        }
    }
}

#[test]
fn known_and_unknown_domains() {
    let t = cdn_table();
    let mut f = facts("198.18.0.1", 443);
    f.can_sniff = true;
    f.domain = DomainFact::Exact {
        name: DomainName::new("a.cdn.example").unwrap(),
        source: DomainSource::FakeIp,
    };
    let mut ev = t.evaluate(&f, true);
    assert_eq!(done(&mut ev).rule, Some(0));
    assert_eq!(
        events(&ev)[0]["fact"],
        json!({"exact":{"name":"a.cdn.example","source":"fake_ip"}})
    );
    for reason in [UnknownReason::TooManyCandidates, UnknownReason::NoMapping] {
        f.domain = DomainFact::Unknown(reason);
        let mut ev = t.evaluate(&f, true);
        assert_eq!(ev.step(), Step::Need(Need::Domain));
        ev.supply(sniffed(Some("a.cdn.example"))).unwrap();
        let d = done(&mut ev);
        assert_eq!(d.rule, Some(0));
        assert!(!d.candidates_disagreed);
        assert_eq!(d.sniff, Some(SniffOutcome::Found));
    }
    f.domain = DomainFact::Unknown(UnknownReason::TooManyCandidates);
    let ev = t.evaluate(&f, true);
    assert_eq!(
        events(&ev)[0]["fact"],
        json!({"unknown":"too_many_candidates"})
    );
    f.domain = DomainFact::Candidates(Vec::new());
    assert_eq!(t.evaluate(&f, false).step(), Step::Need(Need::Domain));
    f.can_sniff = false;
    decided(&t, &f, Some(2));
}

#[test]
fn rule_set_domain_entries_follow_candidate_rules() {
    // Enough entries for an indexed disjunction, so selection must keep disputed entries.
    let mut entries: Vec<_> = (0..32)
        .map(|i| json!({"domain_suffix":format!("{i}.example")}))
        .collect();
    entries.push(json!({"domain":"exact.example","port":443}));
    let set = RuleSet::parse(
        RuleSetFormat::Json,
        &serde_json::to_vec(&json!({"version":2,"rules":entries})).unwrap(),
    )
    .unwrap();
    let t = compile(json!([{"rule_set":"set","action":"reject"}]), Some(set)).unwrap();
    // Candidates under the same entry agree.
    let f = candidates(
        "192.0.2.1",
        443,
        &[("a.1.example", true), ("b.1.example", true)],
        true,
    );
    decided(&t, &f, Some(0));
    // Candidates under different entries dispute both entries, but the rule matches for
    // each of them, so it matches without sniffing.
    let f = candidates(
        "192.0.2.1",
        443,
        &[("a.1.example", true), ("b.2.example", true)],
        true,
    );
    for explain in [false, true] {
        let mut ev = t.evaluate(&f, explain);
        let d = done(&mut ev);
        assert_eq!(d.rule, Some(0));
        assert!(!d.candidates_disagreed);
        assert_eq!(d.sniff, None);
        if explain {
            let e = &events(&ev)[1];
            assert_eq!(e["result"], "matched");
            assert_eq!(
                e["candidate_outcomes"],
                json!({"results":[true,true],"settlement":"agreed"})
            );
            let checks = e["candidates"].as_array().unwrap();
            assert_eq!(checks.len(), 2);
            assert!(checks.iter().all(|c| c["settlement"] == "per_candidate"));
        }
    }
    let f = candidates(
        "192.0.2.1",
        443,
        &[("a.1.example", true), ("x.test", true)],
        true,
    );
    for explain in [false, true] {
        let mut ev = t.evaluate(&f, explain);
        assert_eq!(ev.step(), Step::Need(Need::Domain));
        if explain {
            let check = &events(&ev)[1]["candidates"][0];
            assert_eq!(check["condition"], "domain/domain_suffix");
            assert_eq!(check["results"], json!([true, false]));
        }
        ev.supply(sniffed(Some("x.test"))).unwrap();
        assert_eq!(done(&mut ev).rule, None);
    }
    // An entry's other condition outweighs its dispute.
    let f = candidates(
        "192.0.2.1",
        80,
        &[("exact.example", true), ("x.test", true)],
        true,
    );
    decided(&t, &f, None);
    let f = candidates(
        "192.0.2.1",
        443,
        &[("a.1.example", true), ("x.test", true)],
        false,
    );
    decided(&t, &f, None);
    let Step::Done(d) = t.evaluate(&f, false).step() else {
        panic!()
    };
    assert!(d.candidates_disagreed);
}

#[test]
fn many_candidates_are_handled_per_condition() {
    let t = cdn_table();
    let names: Vec<String> = (0..4096).map(|i| format!("n{i}.cdn.example")).collect();
    let mut list: Vec<_> = names.iter().map(|n| (n.as_str(), true)).collect();
    let f = candidates("192.0.2.1", 443, &list, true);
    decided(&t, &f, Some(0));
    list.push(("last.other.test", false));
    let f = candidates("192.0.2.1", 443, &list, true);
    assert_eq!(t.evaluate(&f, false).step(), Step::Need(Need::Domain));
    let mut ev = t.evaluate(&f, true);
    assert_eq!(ev.step(), Step::Need(Need::Domain));
    let e = &events(&ev)[1];
    let results = &e["candidates"][0]["results"];
    assert_eq!(results.as_array().unwrap().len(), 4097);
    assert_eq!(results[4096], false);
    let outcomes = &e["candidate_outcomes"]["results"];
    assert_eq!(outcomes.as_array().unwrap().len(), 4097);
    assert_eq!(outcomes[4096], false);
    assert_eq!(e["candidate_outcomes"]["settlement"], "sniff_requested");
}

#[test]
fn candidates_missing_a_rule_alike_continue_without_sniffing() {
    // Each candidate satisfies one conjunct of rule 0, so both conjuncts are disputed,
    // yet the rule misses for every candidate.
    let t = compile(
        json!([
            {"all":[{"domain_suffix":"a.example"},{"domain_keyword":"video"}],"action":"reject"},
            {"domain_suffix":"example","action":"reject"}
        ]),
        None,
    )
    .unwrap();
    let f = candidates(
        "192.0.2.1",
        443,
        &[("x.a.example", true), ("video.b.example", true)],
        true,
    );
    for explain in [false, true] {
        let mut ev = t.evaluate(&f, explain);
        let d = done(&mut ev);
        assert_eq!(d.rule, Some(1));
        assert!(!d.candidates_disagreed);
        assert_eq!(d.sniff, None);
        if explain {
            let e = events(&ev);
            assert_eq!(e[1]["result"], "missed");
            // The first candidate's failed predicate explains the agreed miss.
            assert_eq!(e[1]["reason"], "domain_keyword");
            assert_eq!(
                e[1]["candidate_outcomes"],
                json!({"results":[false,false],"settlement":"agreed"})
            );
            assert_eq!(e[2]["candidates"][0]["settlement"], "agreed");
            assert!(e[2].get("candidate_outcomes").is_none());
        }
    }
    // A candidate satisfying both conjuncts splits the rule.
    let f = candidates(
        "192.0.2.1",
        443,
        &[("video.a.example", true), ("video.b.example", true)],
        true,
    );
    let mut ev = t.evaluate(&f, false);
    assert_eq!(ev.step(), Step::Need(Need::Domain));
    ev.supply(sniffed(Some("video.a.example"))).unwrap();
    let d = done(&mut ev);
    assert_eq!(d.rule, Some(0));
    assert!(d.candidates_disagreed);
}

#[test]
fn per_candidate_rules_share_address_facts() {
    let t = compile(
        json!([
            {"resolve":true,"all":[
                {"any":[{"domain_suffix":"a.example"},{"domain_suffix":"b.example"}]},
                {"ip_cidr":"192.0.2.0/24"},
                {"ip_is_private":false}
            ],"action":"reject"},
            {"action":"reject"}
        ]),
        None,
    )
    .unwrap();
    // A numeric target carries its address, so no candidate needs a resolution.
    for (ip, rule) in [("192.0.2.1", 0), ("198.51.100.1", 1)] {
        let f = candidates(
            ip,
            443,
            &[("x.a.example", true), ("y.b.example", true)],
            true,
        );
        for explain in [false, true] {
            let mut ev = t.evaluate(&f, explain);
            let d = done(&mut ev);
            assert_eq!(d.rule, Some(rule), "{ip}");
            assert_eq!(d.sniff, None);
            if explain {
                let e = events(&ev);
                assert!(e.iter().all(|e| e["event"] != "requested"));
                // Outside the prefix the shared IP condition decides the first pass.
                assert_eq!(e[1]["candidate_outcomes"].is_null(), rule == 1);
            }
        }
    }
    // A domain target resolves once; the answer serves the whole rule.
    let f = facts("x.a.example", 443);
    let mut ev = t.evaluate(&f, true);
    assert_eq!(ev.step(), Step::Need(Need::Resolve));
    ev.supply(Answer::Resolved {
        result: Resolution::Addresses(vec!["192.0.2.9".parse().unwrap()]),
        server: None,
        elapsed_ms: 1,
    })
    .unwrap();
    assert_eq!(done(&mut ev).rule, Some(0));
    let e = events(&ev);
    assert_eq!(e.iter().filter(|e| e["event"] == "requested").count(), 1);
    assert_eq!(e.iter().filter(|e| e["event"] == "resolved").count(), 1);
}

#[test]
fn failed_and_empty_resolutions_route_alike() {
    let t = compile(
        json!([
            {"resolve":true,"ip_cidr":"192.0.2.0/24","action":"reject"},
            {"action":"reject"}
        ]),
        None,
    )
    .unwrap();
    let mut seen = Vec::new();
    for result in [
        Resolution::NoRecords,
        Resolution::Failed(rivulet_core::error::FlowErrorKind::Timeout),
    ] {
        let f = facts("example.com", 443);
        let mut ev = t.evaluate(&f, true);
        assert_eq!(ev.step(), Step::Need(Need::Resolve));
        ev.supply(Answer::Resolved {
            result,
            server: None,
            elapsed_ms: 1,
        })
        .unwrap();
        assert_eq!(done(&mut ev).rule, Some(1));
        seen.push(events(&ev)[1]["result"].clone());
    }
    assert_eq!(seen, [json!("no_records"), json!({"failed":"timeout"})]);
    let mut f = facts("example.com", 443);
    f.resolved = Some(Resolution::Failed(rivulet_core::error::FlowErrorKind::Dns));
    decided(&t, &f, Some(1));
}

#[derive(Debug, Default)]
struct Claimed {
    ips: std::sync::Mutex<Vec<IpAddr>>,
    names: Vec<&'static str>,
}
impl rivulet_core::component::Claims for Claimed {
    fn claims_ip(&self, ip: IpAddr) -> bool {
        self.ips.lock().unwrap().contains(&ip)
    }
    fn claims_domain(&self, name: &DomainName) -> bool {
        self.names.contains(&name.as_str())
    }
}
#[derive(Debug)]
struct Lookup(std::sync::Arc<Claimed>);
impl ClaimLookup for Lookup {
    fn claims(&self, tag: &Tag) -> Option<std::sync::Arc<dyn rivulet_core::component::Claims>> {
        (tag.as_str() == "final").then(|| self.0.clone() as _)
    }
}

#[test]
fn preferred_by_follows_live_claims() {
    let table = compile(
        json!([{"preferred_by": "final", "action": "reject"}, {"preferred_by": ["final"], "port": 1, "action": "reject"}]),
        None,
    )
    .unwrap();
    let claimed = std::sync::Arc::new(Claimed {
        names: vec!["peer.tailnet.example"],
        ..Claimed::default()
    });
    let lookup: std::sync::Arc<dyn ClaimLookup> = std::sync::Arc::new(Lookup(claimed.clone()));
    let with = |mut f: Facts| {
        f.claims = Some(lookup.clone());
        f
    };
    decided(&table, &with(facts("peer.tailnet.example", 80)), Some(0));
    decided(&table, &with(facts("other.example", 80)), None);
    decided(&table, &with(facts("100.64.0.2", 80)), None);
    // The claims change without recompiling the rules.
    claimed
        .ips
        .lock()
        .unwrap()
        .push("100.64.0.2".parse().unwrap());
    decided(&table, &with(facts("100.64.0.2", 80)), Some(0));
    // No lookup: never matches.
    decided(&table, &facts("peer.tailnet.example", 80), None);
    let unknown = parse_config(
        &json!({"nodes":[{"type":"direct","name":"final"}],
            "final":"final","rules":[{"preferred_by":"nope","action":"reject"}]})
        .to_string(),
        &Registry,
    );
    assert!(unknown.is_err());
}

#[test]
fn ip_protocols_match_by_name_or_number() {
    let t = compile(
        json!([
            {"ip_protocol": ["gre", 50], "action": "reject"},
            {"ip_protocol": "ICMPv6", "action": "reject"},
            {"not": {"ip_protocol": "tcp"}, "action": "reject"},
        ]),
        None,
    )
    .unwrap();
    let mut f = facts("192.0.2.1", 0);
    decided(&t, &f, Some(2));
    for (protocol, rule) in [
        (47, Some(0)),
        (50, Some(0)),
        (58, Some(1)),
        (6, None),
        (17, Some(2)),
    ] {
        f.ip_protocol = Some(protocol);
        decided(&t, &f, rule);
    }
    let errors = parse_config(
        r#"{"nodes":[{"type":"direct","name":"direct"}],"final":"direct","rules":[{"ip_protocol":["gre","nope",300],"action":"reject"}]}"#,
        &Registry,
    )
    .unwrap_err();
    let paths: Vec<_> = errors.iter().map(|e| e.path.as_str()).collect();
    assert!(paths.contains(&"/rules/0/ip_protocol/1"), "{errors:?}");
    assert!(paths.contains(&"/rules/0/ip_protocol/2"), "{errors:?}");
}

#[test]
fn contradicting_network_and_ip_protocol_are_reported() {
    let t = compile(
        json!([
            {"network": "tcp", "ip_protocol": "gre", "action": "reject"},
            {"network": ["udp", "icmp"], "ip_protocol": [17], "action": "reject"},
            {"network": "icmp", "ip_protocol": ["icmpv6", "icmp"], "action": "reject"},
        ]),
        None,
    )
    .unwrap();
    let flagged: Vec<_> = t
        .diagnostics()
        .iter()
        .filter(|d| d.message.contains("ip_protocol"))
        .map(|d| d.rule)
        .collect();
    assert_eq!(flagged, [0]);
}

#[test]
fn protocol_is_requested_only_after_the_other_conditions() {
    use rivulet_config::rules::Protocol;

    let t = compile(
        json!([
            {"protocol":["tls"],"port":80,"action":"reject"},
            {"all":[{"protocol":["quic"]},{"ip_cidr":"192.0.2.0/24"}],
                "resolve":true,"action":"reject"},
            {"any":[{"protocol":["http"]},{"port":8443}],"action":"reject"},
            {"protocol":["tls","http"],"action":"reject"},
        ]),
        None,
    )
    .unwrap();
    for explain in [false, true] {
        let mut f = facts("example.test", 443);
        f.can_sniff_protocol = true;
        let mut eval = t.evaluate(&f, explain);
        assert_eq!(eval.step(), Step::Need(Need::Resolve));
        eval.supply(Answer::Resolved {
            result: Resolution::Addresses(vec!["198.51.100.1".parse().unwrap()]),
            server: None,
            elapsed_ms: 0,
        })
        .unwrap();
        assert_eq!(eval.step(), Step::Need(Need::Protocol));
        eval.supply(Answer::Protocol(ProtocolSniff {
            protocol: Some(Protocol::Tls),
            name: None,
            elapsed_ms: 7,
        }))
        .unwrap();
        // The HTTP alternative misses; the later rule reuses the same result.
        assert_eq!(done(&mut eval).rule, Some(3));

        let mut f = facts("198.51.100.1", 8443);
        f.can_sniff_protocol = true;
        let mut eval = t.evaluate(&f, explain);
        assert_eq!(done(&mut eval).rule, Some(2));
        let mut f = facts("198.51.100.1", 443);
        f.can_sniff_protocol = true;
        let mut eval = t.evaluate(&f, explain);
        assert_eq!(eval.step(), Step::Need(Need::Protocol));
        eval.supply(Answer::Protocol(ProtocolSniff {
            protocol: None,
            name: None,
            elapsed_ms: 300,
        }))
        .unwrap();
        assert_eq!(done(&mut eval).rule, None);
    }
}

#[test]
fn the_protocol_observation_also_supplies_a_sniffed_domain() {
    use rivulet_config::rules::Protocol;

    let table = compile(
        json!([
            {"protocol":["http"],"action":"reject"},
            {"domain_suffix":"example.test","action":"reject"},
        ]),
        None,
    )
    .unwrap();
    let mut f = facts("198.51.100.1", 443);
    f.can_sniff = true;
    f.can_sniff_protocol = true;
    let mut eval = table.evaluate(&f, true);
    assert_eq!(eval.step(), Step::Need(Need::Protocol));
    eval.supply(Answer::Protocol(ProtocolSniff {
        protocol: Some(Protocol::Tls),
        name: Some(DomainName::new("www.example.test").unwrap()),
        elapsed_ms: 7,
    }))
    .unwrap();
    assert_eq!(done(&mut eval).rule, Some(1));
}

fn mihomo_table(set: RuleSet, resolve: bool) -> Table {
    compile(
        json!([{"rule_set": "set", "resolve": resolve, "action": "reject"}]),
        Some(set),
    )
    .unwrap()
}

fn mihomo_fixture(
    behavior: rivulet_config::rules::MihomoBehavior,
    yaml: bool,
    lines: &[&str],
) -> RuleSet {
    let (format, body) = if yaml {
        let mut body = "# provider\npayload:\n".to_owned();
        for entry in lines {
            body.push_str(&format!("  - {}\n", json!(entry)));
        }
        (RuleSetFormat::MihomoYaml(behavior), body)
    } else {
        (
            RuleSetFormat::MihomoText(behavior),
            format!("# provider\n\n{}\n", lines.join("\n")),
        )
    };
    RuleSet::parse(format, body.as_bytes()).unwrap()
}

#[test]
fn mihomo_domain_patterns_and_provenance() {
    use rivulet_config::rules::MihomoBehavior::Domain;
    // Exact names and label wildcards:
    // https://wiki.metacubex.one/en/config/rule-providers/content/#domain
    // https://wiki.metacubex.one/en/handbook/syntax/#domain-wildcards
    for yaml in [false, true] {
        let set = mihomo_fixture(
            Domain,
            yaml,
            &[
                "exact.example",
                "+.suffix.example",
                ".below.example",
                "*.one.example",
                "*.*.two.example",
            ],
        );
        assert_eq!(set.rules(), 5);
        assert_eq!(set.lookup("x.one.example")[0].line, Some(6));
        let table = mihomo_table(set, false);
        for (name, matches) in [
            ("EXACT.example.", true),
            ("x.exact.example", false),
            ("suffix.example", true),
            ("b.a.suffix.example", true),
            ("badsuffix.example", false),
            ("below.example", false),
            ("b.a.below.example", true),
            ("one.example", false),
            ("a.one.example", true),
            ("b.a.one.example", false),
            ("a.two.example", false),
            ("b.a.two.example", true),
            ("c.b.a.two.example", false),
        ] {
            decided(&table, &facts(name, 80), matches.then_some(0));
        }
        let target = facts("x.one.example", 443);
        let mut evaluation = table.evaluate(&target, true);
        assert!(matches!(evaluation.step(), Step::Done(_)));
        assert_eq!(
            serde_json::to_value(evaluation.trace()).unwrap()["events"][0]["rule_set_entries"],
            json!([{"name": "set", "line": 6}])
        );
    }
}

#[test]
fn mihomo_ipcidr_both_families() {
    use rivulet_config::rules::MihomoBehavior::Ipcidr;
    for yaml in [false, true] {
        let set = mihomo_fixture(
            Ipcidr,
            yaml,
            &["192.0.2.1/24", "2001:db8::/48", "192.0.2.1"],
        );
        assert_eq!(set.rules(), 2);
        assert_eq!(set.import_report().unwrap().skipped["malformed"], 1);
        let table = mihomo_table(set, false);
        for (ip, matches) in [
            ("192.0.2.1", true),
            ("192.0.2.255", true),
            ("198.51.100.0", false),
            ("2001:db8::2", true),
            ("2001:db8:1::2", false),
        ] {
            decided(&table, &facts(ip, 80), matches.then_some(0));
        }
    }
}

#[test]
fn mihomo_classical_types() {
    use rivulet_config::rules::MihomoBehavior::Classical;
    for yaml in [false, true] {
        for (rule, matches, misses) in [
            ("DOMAIN,EXACT.EXAMPLE", "exact.example", "sub.exact.example"),
            (
                "DOMAIN-SUFFIX,suffix.example",
                "a.suffix.example",
                "badsuffix.example",
            ),
            ("DOMAIN-KEYWORD,KEy", "monkey.example", "example.org"),
            (
                r"DOMAIN-REGEX,^a{1,2}\.example$",
                "aa.example",
                "aaa.example",
            ),
            (
                "DOMAIN-WILDCARD,*.WILD?.EXAMPLE",
                "a.b.wild1.example",
                "a.wild12.example",
            ),
            (
                "IP-CIDR,192.0.2.0/24,no-resolve",
                "192.0.2.255",
                "198.51.100.1",
            ),
            ("IP-CIDR6,2001:db8::/48", "2001:db8::1", "2001:db8:1::1"),
            (
                "OR,((DOMAIN,a.example),(AND,((DOMAIN,b.example),(NOT,((DST-PORT,80))))))",
                "b.example",
                "c.example",
            ),
            ("NOT,((DOMAIN,miss.example))", "hit.example", "miss.example"),
        ] {
            let set = mihomo_fixture(Classical, yaml, &[rule]);
            assert_eq!(
                set.import_report().unwrap().no_resolve,
                u64::from(rule.ends_with(",no-resolve"))
            );
            let table = mihomo_table(set, false);
            decided(&table, &facts(matches, 443), Some(0));
            decided(&table, &facts(misses, 443), None);
        }

        let set = mihomo_fixture(
            Classical,
            yaml,
            &[
                "AND,((NETWORK,TCP),(DST-PORT,80/440-445,8080),(SRC-PORT,1000-2000),(SRC-IP-CIDR,198.51.100.0/24))",
            ],
        );
        let table = mihomo_table(set, false);
        let mut f = facts("example.org", 445);
        f.source_port = Some(1000);
        f.source_ip = Some("198.51.100.99".parse().unwrap());
        f.network = Some(Network::Tcp);
        decided(&table, &f, Some(0));
        f.source_port = Some(2001);
        decided(&table, &f, None);
        f.source_port = Some(2000);
        f.network = Some(Network::Udp);
        decided(&table, &f, None);
        f.network = Some(Network::Tcp);
        f.source_ip = Some("198.51.101.99".parse().unwrap());
        decided(&table, &f, None);
    }
}

#[test]
fn mihomo_skips_and_ignored_no_resolve() {
    use rivulet_config::rules::MihomoBehavior::Classical;
    for yaml in [false, true] {
        let set = mihomo_fixture(
            Classical,
            yaml,
            &[
                "GEOIP,CN",
                "GEOIP,US",
                "GEOSITE,example",
                "IP-ASN,123",
                "IN-TYPE,socks",
                "SOME-NEW-TYPE,value",
                "OR,((DOMAIN,would-match.example),(GEOIP,CN))",
                "NOT,((GEOSITE,example))",
                "bad line",
                "DST-PORT,500-400",
                r"DOMAIN-REGEX,^(?=example)",
                "IP-CIDR,192.0.2.0/24,src",
                "IP-CIDR,192.0.2.0/24,no-resolve",
            ],
        );
        let report = set.import_report().unwrap();
        assert_eq!(set.rules(), 1);
        assert_eq!(report.no_resolve, 1);
        assert_eq!(
            report.skipped,
            [
                ("GEOIP", 3),
                ("GEOSITE", 2),
                ("IP-ASN", 1),
                ("IN-TYPE", 1),
                ("SOME-NEW-TYPE", 1),
                ("malformed", 2),
                ("unsupported_parameter", 1),
                ("unsupported_regex", 1),
            ]
            .map(|(s, n)| (s.into(), n))
            .into()
        );
        let f = facts("would-match.example", 443);
        decided(&mihomo_table(set, false), &f, None);

        let table = mihomo_table(
            mihomo_fixture(Classical, yaml, &["IP-CIDR,192.0.2.0/24,no-resolve"]),
            true,
        );
        let mut evaluation = table.evaluate(&f, true);
        assert_eq!(evaluation.step(), Step::Need(Need::Resolve));
        evaluation
            .supply(Answer::Resolved {
                result: Resolution::Addresses(vec!["192.0.2.90".parse().unwrap()]),
                server: None,
                elapsed_ms: 0,
            })
            .unwrap();
        let Step::Done(decision) = evaluation.step() else {
            panic!("expected a decision")
        };
        assert_eq!(decision.rule, Some(0));
    }
    let error = RuleSet::parse(
        RuleSetFormat::MihomoText(Classical),
        b"GEOIP,CN\nGEOIP,US\nbad",
    )
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "no recognized mihomo entries; skipped GEOIP: 2, malformed: 1"
    );
    let set = RuleSet::parse(
        RuleSetFormat::MihomoYaml(Classical),
        b"payload: [null, false, {[bad, key]: item}, 'DOMAIN,ok.example']",
    )
    .unwrap();
    assert_eq!(set.import_report().unwrap().skipped["malformed"], 3);
    let text = RuleSet::parse(
        RuleSetFormat::MihomoText(Classical),
        b"\xff\nDOMAIN,ok.example",
    )
    .unwrap();
    assert_eq!(text.import_report().unwrap().skipped["malformed"], 1);
    assert_eq!(text.lookup("ok.example")[0].line, Some(2));
    assert!(RuleSet::parse(RuleSetFormat::MihomoYaml(Classical), b"payload: not-a-list").is_err());
}

#[test]
#[ignore = "downloads pinned public providers with curl"]
fn mihomo_public_providers() {
    use RuleSetFormat::{MihomoText, MihomoYaml};
    use rivulet_config::rules::MihomoBehavior::*;
    // Upstreams: Loyalsoldier/clash-rules (GPL-3.0), blackmatrix7/ios_rule_script
    // (GPL-2.0), MetaCubeX/meta-rules-dat (GPL-3.0). No provider is vendored.
    let root = "https://raw.githubusercontent.com";
    for (path, format, count, skipped) in [
        (
            "Loyalsoldier/clash-rules/cec50d048ba4efa76d12e7a994e96aa6649b5cd4/apple.txt",
            MihomoYaml(Domain),
            165,
            &[][..],
        ),
        (
            "Loyalsoldier/clash-rules/cec50d048ba4efa76d12e7a994e96aa6649b5cd4/lancidr.txt",
            MihomoYaml(Ipcidr),
            28,
            &[][..],
        ),
        (
            "blackmatrix7/ios_rule_script/0b6897dc17e0c513d25449c935a9694818e32f0c/rule/Clash/Telegram/Telegram.yaml",
            MihomoYaml(Classical),
            41,
            &[("IP-ASN", 5)][..],
        ),
        (
            "MetaCubeX/meta-rules-dat/d937cf3145c4e086d941df59fe718ae4b583e2a8/geo/geosite/apple.list",
            MihomoText(Domain),
            1673,
            &[][..],
        ),
    ] {
        let output = std::process::Command::new("curl")
            .args([
                "--fail",
                "--silent",
                "--show-error",
                "--location",
                "--max-time",
                "30",
                &format!("{root}/{path}"),
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{path}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let set = RuleSet::parse(format, &output.stdout).unwrap();
        let report = set.import_report().unwrap();
        assert_eq!(set.rules(), count, "{path}: {report:?}");
        assert_eq!(
            report
                .skipped
                .iter()
                .map(|(s, &n)| (s.as_str(), n))
                .collect::<Vec<_>>(),
            skipped,
            "{path}"
        );
        mihomo_table(set, false);
    }
}

#[test]
fn process_lookup_waits_for_other_conditions_and_is_reused() {
    let table = compile(
        json!([
            {"process_name":["test"],"port":80,"action":"reject"},
            {"all":[{"process_path":["/bin/test"]},{"ip_cidr":"192.0.2.0/24"}],
                "resolve":true,"action":"reject"},
            {"any":[{"package_name":["dev.test"]},{"port":8443}],"action":"reject"},
            {"process_name":["Test","other"],"action":"reject"},
            {"process_path":["/bin/test"],"action":"reject"},
        ]),
        None,
    )
    .unwrap();

    for explain in [false, true] {
        let mut f = facts("example.test", 443);
        f.can_lookup_process = true;
        let mut eval = table.evaluate(&f, explain);
        assert_eq!(eval.step(), Step::Need(Need::Resolve));
        eval.supply(Answer::Resolved {
            result: Resolution::Addresses(vec!["198.51.100.1".parse().unwrap()]),
            server: None,
            elapsed_ms: 0,
        })
        .unwrap();
        assert_eq!(eval.step(), Step::Need(Need::Process));
        eval.supply(Answer::Process(
            ProcessObservation {
                result: Ok(ProcessIdentity {
                    name: Some("test".into()),
                    path: Some("/bin/test".into()),
                    ..ProcessIdentity::default()
                }),
                elapsed_ms: 3,
            }
            .into(),
        ))
        .unwrap();
        // Only Windows takes `Test` and `test` for the same file.
        let rule = if cfg!(windows) { 3 } else { 4 };
        assert_eq!(done(&mut eval).rule, Some(rule));

        let mut f = facts("198.51.100.1", 8443);
        f.can_lookup_process = true;
        assert_eq!(done(&mut table.evaluate(&f, explain)).rule, Some(2));
    }
}

#[test]
fn unavailable_process_fields_follow_first_use_across_resumed_lookups() {
    for count in [1, 32, 512] {
        let mut rules = vec![json!({"process_name":["other"],"action":"reject"}); count];
        // The first field is visited again after the lookup. A successful
        // alternative skips its sibling, and a winning rule stops the scan.
        rules.push(json!({"any":[{"port":443},{"process_path":["hidden"]}],"action":"reject"}));
        rules.push(json!({"process_name":["hidden"],"action":"reject"}));
        let table = compile(Value::Array(rules), None).unwrap();
        let mut f = facts("198.51.100.1", 443);
        f.can_lookup_process = true;
        for explain in [false, true] {
            let mut eval = table.evaluate(&f, explain);
            eval.track_process_support(false, true);
            assert_eq!(eval.step(), Step::Need(Need::Process));
            eval.supply(Answer::Process(
                ProcessObservation {
                    result: Ok(ProcessIdentity {
                        package: Some("dev.app".into()),
                        ..Default::default()
                    }),
                    elapsed_ms: 1,
                }
                .into(),
            ))
            .unwrap();
            let decision = done(&mut eval);
            assert_eq!(decision.rule, Some(count));
            let paths = eval.take_unavailable_fields();
            assert_eq!(paths.len(), count);
            for (i, path) in paths.iter().enumerate() {
                assert_eq!(path, &format!("/route/rules/{i}/process_name"));
            }
            assert!(eval.take_unavailable_fields().is_empty());
        }
    }
}

#[test]
fn a_failed_process_lookup_is_a_miss_with_an_explanation() {
    let table = compile(
        json!([
            {"process_name":["test"],"action":"reject"},
            {"package_name":["dev.test"],"action":"reject"},
        ]),
        None,
    )
    .unwrap();
    let mut f = facts("198.51.100.1", 443);
    f.can_lookup_process = true;
    let mut eval = table.evaluate(&f, true);
    assert_eq!(eval.step(), Step::Need(Need::Process));
    eval.supply(Answer::Process(
        ProcessObservation {
            result: Err("process_permission_denied"),
            elapsed_ms: 4,
        }
        .into(),
    ))
    .unwrap();
    assert_eq!(done(&mut eval).rule, None);
    assert!(eval.trace().unwrap().events.iter().any(|event| matches!(
        event,
        TraceEvent::Process {
            identity: None,
            reason: Some("process_permission_denied"),
            elapsed_ms: 4
        }
    )));
    assert_eq!(
        eval.trace()
            .unwrap()
            .events
            .iter()
            .filter(|event| matches!(
                event,
                TraceEvent::Rule {
                    reason: Some("process_permission_denied"),
                    ..
                }
            ))
            .count(),
        2
    );
}

#[test]
fn an_unidentified_process_is_not_another_process() {
    let table = compile(
        json!([{"not":{"process_name":["test"]},"action":"reject"}]),
        None,
    )
    .unwrap();
    // No lookup can be made, as for another device on the LAN.
    let mut f = facts("198.51.100.1", 443);
    decided(&table, &f, None);
    let observed = |result| {
        Some(std::sync::Arc::new(ProcessObservation {
            result,
            elapsed_ms: 1,
        }))
    };
    f.process = observed(Err("process_not_found"));
    decided(&table, &f, None);
    f.process = observed(Ok(ProcessIdentity {
        name: Some("other".into()),
        ..Default::default()
    }));
    decided(&table, &f, Some(0));
}

#[test]
fn an_app_is_matched_by_its_package_or_bundle() {
    let table = compile(
        json!([{"package_name":["org.example.browser"],"action":"reject"}]),
        None,
    )
    .unwrap();
    let mut f = facts("198.51.100.1", 443);
    for (identity, expected) in [
        (
            ProcessIdentity {
                name: Some("Browser Helper".into()),
                bundle: Some("org.example.browser".into()),
                ..Default::default()
            },
            Some(0),
        ),
        (
            ProcessIdentity {
                package: Some("org.example.browser".into()),
                ..Default::default()
            },
            Some(0),
        ),
        // A program without a bundle has a name, not an identifier.
        (
            ProcessIdentity {
                name: Some("org.example.browser".into()),
                ..Default::default()
            },
            None,
        ),
    ] {
        f.process = Some(std::sync::Arc::new(ProcessObservation {
            result: Ok(identity),
            elapsed_ms: 1,
        }));
        decided(&table, &f, expected);
    }
}

#[test]
fn surge_domain_lists_include_the_suffix_itself() {
    let set = RuleSet::parse(
        RuleSetFormat::SurgeDomain,
        b"// comment\nexact.example\n.suffix.example\n",
    )
    .unwrap();
    assert_eq!(set.rules(), 2);
    assert_eq!(set.lookup("suffix.example")[0].line, Some(3));
    let table = mihomo_table(set, false);
    for (name, expected) in [
        ("exact.example", Some(0)),
        ("not.exact.example", None),
        ("suffix.example", Some(0)),
        ("a.suffix.example", Some(0)),
        ("notsuffix.example", None),
    ] {
        decided(&table, &facts(name, 443), expected);
    }
}

#[test]
fn only_matching_original_targets_override_local_defaults() {
    let table = compile(
        json!([
            {"mode":"global","to":"final"},
            {"network":"udp","to":"final"},
            {"not":{"ip_cidr":"10.0.0.0/8"},"action":"reject"},
            {"any":[{"network":"udp"},{"ip_cidr":"10.0.0.0/8"}],"action":"reject"},
            {"domain":"nas.example.com","to":"final"},
            {"ip_cidr":"192.168.1.0/24","port":22,"action":"reject"},
            {"not":{"not":{"domain_suffix":"dept.local"}},"action":"reject"},
            {"process_name":["client"],"action":"reject"},
            {"protocol":["tls"],"action":"reject"},
            {"resolve":true,"ip_cidr":"192.168.2.0/24","action":"reject"}
        ]),
        None,
    )
    .unwrap();
    for (host, port, expected) in [
        ("192.168.1.5", 22, Some(5)),
        ("192.168.1.5", 80, None),
        ("nas.lan", 80, None),
        ("nas.dept.local", 80, Some(6)),
        ("10.0.0.1", 80, Some(3)),
    ] {
        let mut f = facts(host, port);
        f.network = Some(Network::Udp);
        f.mode = Some("global".into());
        f.can_sniff = true;
        f.can_sniff_protocol = true;
        f.can_lookup_process = true;
        for observed in [false, true] {
            if observed {
                f.domain = DomainFact::Exact {
                    name: DomainName::new("nas.example.com").unwrap(),
                    source: DomainSource::Sniff,
                };
                f.resolved = Some(Resolution::Addresses(vec!["192.168.2.1".parse().unwrap()]));
            }
            for explain in [false, true] {
                let mut eval = table.evaluate(&f, explain);
                let Step::Done(d) = eval.step() else {
                    panic!("unnecessary observation for {host}")
                };
                assert_eq!(d.rule, expected, "{host}");
                assert_eq!(
                    d.inferred.as_deref(),
                    expected.is_none().then_some(LAN_DIRECT)
                );
                if expected.is_none() {
                    assert_eq!(d.action, Some(Action::Route(Tag::new("direct").unwrap())));
                }
                if explain {
                    assert!(eval.trace().unwrap().events.iter().any(|e| matches!(
                        e,
                        TraceEvent::Rule {
                            result: "skipped",
                            reason: Some("LAN target not specified"),
                            ..
                        }
                    )));
                }
            }
        }
    }
}

#[test]
fn explicit_targets_still_wait_for_their_other_conditions() {
    use rivulet_config::rules::Protocol;
    let table = compile(
        json!([
            {"domain_wildcard":"*.lan","action":"reject"},
            {"domain_regex":"^printer[0-9]+[.]local$","action":"reject"},
            {"ip_cidr":"192.168.1.0/24","protocol":["tls"],"action":"reject"}
        ]),
        None,
    )
    .unwrap();
    decided(&table, &facts("device.lan", 80), Some(0));
    decided(&table, &facts("printer1.local", 80), Some(1));
    let mut f = candidates(
        "192.168.1.2",
        443,
        &[("device.lan", true), ("other.test", true)],
        true,
    );
    f.can_sniff_protocol = true;
    for explain in [false, true] {
        for (protocol, expected) in [(Protocol::Tls, Some(2)), (Protocol::Http, None)] {
            let mut eval = table.evaluate(&f, explain);
            assert_eq!(eval.step(), Step::Need(Need::Protocol));
            eval.supply(Answer::Protocol(ProtocolSniff {
                protocol: Some(protocol),
                name: Some(DomainName::new("device.lan").unwrap()),
                elapsed_ms: 1,
            }))
            .unwrap();
            let d = done(&mut eval);
            assert_eq!(d.rule, expected);
            assert_eq!(
                d.inferred.as_deref(),
                expected.is_none().then_some(LAN_DIRECT)
            );
        }
    }
}

#[test]
fn only_blocking_sets_can_override_local_defaults() {
    let set = RuleSet::parse(
        RuleSetFormat::Json,
        br#"{"version":3,"rules":[
      {"ip_cidr":"192.168.0.0/16"},{"domain_suffix":"home.arpa"},{"port":80},
      {"ip_cidr":"10.0.0.0/8","port":22}
    ]}"#,
    )
    .unwrap();
    for action in [
        json!({"action":"reject","method":"drop"}),
        json!({"to":"block"}),
    ] {
        let mut rule = action;
        rule["rule_set"] = json!("set");
        let table = compile(
            json!([{"rule_set":"set","to":"final"},rule]),
            Some(set.clone()),
        )
        .unwrap();
        for (host, port, hit) in [
            ("192.168.1.1", 80, true),
            ("nas.home.arpa", 80, true),
            ("nas.lan", 80, false),
            ("10.1.2.3", 80, false),
            ("10.1.2.3", 22, true),
        ] {
            decided(&table, &facts(host, port), hit.then_some(1));
        }
    }
}

#[test]
fn local_block_reports_the_target_entry_even_with_other_conditions() {
    use rivulet_config::rules::MihomoBehavior::Classical;
    let set = mihomo_fixture(Classical, false, &["DST-PORT,80", "IP-CIDR,10.0.0.0/8"]);
    let table = compile(
        json!([{"port":80,"rule_set":"set","action":"reject"}]),
        Some(set),
    )
    .unwrap();
    let f = facts("10.2.3.4", 80);
    let mut eval = table.evaluate(&f, true);
    assert_eq!(done(&mut eval).rule, Some(0));
    assert_eq!(
        events(&eval).last().unwrap()["rule_set_entries"],
        json!([{"name":"set","line":4}])
    );
    decided(&table, &facts("192.168.1.1", 80), None);
}

fn on(kind: NetworkType, name: Option<&str>) -> Option<std::sync::Arc<CurrentNetwork>> {
    Some(
        CurrentNetwork {
            network_type: kind,
            wifi_ssid: name.map(Into::into),
            on_link: Vec::new(),
        }
        .into(),
    )
}

#[test]
fn rules_match_the_network_the_device_is_on() {
    let table = compile(
        json!([
            {"network_type":"wifi","wifi_ssid":["Office","Lab"],"action":"reject"},
            {"any":[{"network_type":["cellular"]},{"port":1}],"action":"reject"},
            {"not":{"network_type":["wifi","other"]},"action":"reject"},
            {"not":{"wifi_ssid":"Home"},"action":"reject"},
        ]),
        None,
    )
    .unwrap();
    assert!(table.has_current_network() && table.has_wifi_ssid());
    for (network, expected) in [
        (on(NetworkType::Wifi, Some("Lab")), Some(0)),
        // Compared exactly.
        (on(NetworkType::Wifi, Some("lab")), Some(3)),
        (on(NetworkType::Wifi, Some("Home")), None),
        (on(NetworkType::Cellular, None), Some(1)),
        (on(NetworkType::Wired, None), Some(2)),
        // Not on Wi-Fi is not on this Wi-Fi either.
        (on(NetworkType::Other, None), Some(3)),
        // Unknown: neither the condition nor its negation holds.
        (on(NetworkType::Wifi, None), None),
        (None, None),
    ] {
        let mut f = facts("198.51.100.1", 443);
        f.current_network = network;
        decided(&table, &f, expected);
    }
}

#[test]
fn an_unknown_network_is_explained_and_asks_for_nothing_else() {
    let table = compile(
        json!([
            {"wifi_ssid":"Home","action":"reject"},
            {"wifi_ssid":"Home","protocol":["tls"],"action":"reject"},
            {"not":{"any":[{"wifi_ssid":"Home"},{"protocol":["tls"]}]},"action":"reject"},
            {"not":{"not":{"wifi_ssid":"Home"}},"action":"reject"},
            {"not":{"all":[{"wifi_ssid":"Home"},{"port":80}]},"action":"reject"},
        ]),
        None,
    )
    .unwrap();
    for (network, reason) in [
        (on(NetworkType::Wifi, None), "wifi_name_unavailable"),
        (None, "network_unknown"),
        (on(NetworkType::Cellular, None), "wifi_ssid"),
    ] {
        let mut f = facts("198.51.100.1", 443);
        f.current_network = network.clone();
        f.can_sniff_protocol = network
            .as_ref()
            .is_none_or(|n| n.network_type == NetworkType::Wifi);
        // Settled by the port, whatever the network.
        let expected = if f.can_sniff_protocol { 4 } else { 2 };
        decided(&table, &f, Some(expected));
        let mut eval = table.evaluate(&f, true);
        eval.step();
        let trace = serde_json::to_value(eval.trace()).unwrap();
        let events = trace["events"].as_array().unwrap();
        assert_eq!(trace["current_network"], json!(network.as_deref()));
        let first = events.iter().find(|e| e["event"] == "rule").unwrap();
        assert_eq!(first["reason"], reason);
    }
    // A child which can still decide the rule is asked for.
    let table = compile(
        json!([{"any":[{"wifi_ssid":"Home"},{"protocol":["tls"]}],"action":"reject"}]),
        None,
    )
    .unwrap();
    let mut f = facts("198.51.100.1", 443);
    f.can_sniff_protocol = true;
    assert_eq!(table.evaluate(&f, false).step(), Step::Need(Need::Protocol));
}

#[test]
fn local_plan_bounds_prior_rules_and_preserves_unreachable_public_warnings() {
    let config = parse_config(
        &json!({"final":"direct", "rules":[
            {"to":"block"},
            {"domain_wildcard":"*.example.com","to":"block"},
            {"ip_cidr":"192.168.1.0/24","port":22,"name":"ssh","action":"reject"},
            {"domain_wildcard":"*.lan","to":"direct"},
            {"domain":"a.local","to":"direct"},
            {"domain":"b.local","to":"direct"},
            {"domain":"c.local","to":"direct"},
            {"domain":"d.local","to":"direct"},
            {"domain":"e.local","to":"direct"},
            {"ip_cidr":"192.0.2.0/24","to":"direct"}
        ]})
        .to_string(),
        &Registry,
    )
    .unwrap();
    let policy = &config.route().policy;
    let table = Table::traffic(policy, &BTreeMap::new()).unwrap();
    let warnings: Vec<_> = table
        .diagnostics()
        .iter()
        .filter(|d| d.level == Level::Warning)
        .map(|d| d.rule)
        .collect();
    assert_eq!(warnings, [1, 9]);
    let local = table.inference_facts(policy, &BTreeMap::new()).0.unwrap();
    assert_eq!(local.rules, [2, 3, 4, 5, 6]);
    assert_eq!(
        local.reason.params["first_rules"],
        json!(["#3 ssh", "#4", "#5", "#6", "#7", "… (+2)"])
    );
}
