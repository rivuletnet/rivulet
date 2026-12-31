use rivulet_config::{
    Change, ComponentSettings, FactoryLookup, apply_patch, diff, parse_config, parse_patch,
};
use rivulet_core::{component::*, tag::Tag};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
const DAILY: &str = include_str!("fixtures/daily.jsonc");
const DEVICE: &str = include_str!("fixtures/daily.device.json");
struct Registry;
impl FactoryLookup for Registry {
    fn lookup(&self, kind: ComponentKind, name: &str) -> Option<&dyn SettingsFactory> {
        use ComponentKind::*;
        matches!(
            (kind, name),
            (Inbound, "mixed")
                | (Outbound, "naive" | "tsubasa")
                | (Endpoint, "test-endpoint")
                | (
                    DnsServer,
                    "doh" | "udp" | "system" | "group" | "fakeip" | "tailscale"
                )
        )
        .then_some(self)
    }
}
impl SettingsFactory for Registry {
    fn type_name(&self) -> &'static str {
        "test"
    }
    fn validate(&self, v: &Value) -> Result<ValidatedSettings, Vec<SettingsError>> {
        assert!(
            !["type", "name", "tag", "detour"]
                .iter()
                .any(|k| v.get(k).is_some())
        );
        let mut errors = Vec::new();
        if v.get("server_port")
            .is_some_and(|p| p.as_u64().is_none_or(|n| n > 65535))
        {
            errors.push(SettingsError {
                path: "/server_port".into(),
                message: "invalid port".into(),
            });
        }
        if v.get("a~/b").is_some() {
            errors.push(SettingsError {
                path: "/a~0~1b".into(),
                message: "invalid setting".into(),
            });
        }
        if errors.is_empty() {
            Ok(Box::new(v.clone()))
        } else {
            Err(errors)
        }
    }
    fn capabilities(&self, _: &ValidatedSettings) -> Capabilities {
        Capabilities {
            tcp: true,
            udp: UdpSupport::None,
            multiplexed: false,
            requires_privilege: false,
        }
    }
    fn references(&self, s: &ValidatedSettings) -> Vec<ComponentRef> {
        let v = s.downcast_ref::<Value>().unwrap();
        let via = v["via"].as_str().map(|s| ComponentRef {
            kind: ComponentKind::Outbound,
            tag: Tag::new(s).unwrap(),
            path: "/via".into(),
        });
        let set = v["rule_set"].as_str().map(|s| ComponentRef {
            kind: ComponentKind::RuleSet,
            tag: Tag::new(s).unwrap(),
            path: "/rule_set".into(),
        });
        via.into_iter().chain(set).collect()
    }
    fn files(&self, s: &ValidatedSettings) -> Vec<FileRef> {
        let v = s.downcast_ref::<Value>().unwrap();
        v["tls"]["certificate_path"]
            .as_str()
            .map(|p| FileRef {
                file: p.into(),
                path: "/tls/certificate_path".into(),
            })
            .into_iter()
            .collect()
    }
}
#[test]
fn daily_configuration() {
    let converted =
        rivulet_config::structure::convert(include_str!("fixtures/legacy-daily.jsonc"), &Registry)
            .unwrap();
    assert_eq!(
        converted.config,
        rivulet_config::structure::document(DAILY).unwrap()
    );
    assert_eq!(
        converted.device,
        rivulet_config::structure::document(DEVICE).unwrap()
    );
    let c = rivulet_config::parse_config_with_device(DAILY, DEVICE, &Registry).unwrap();
    assert_eq!(c.components().len(), 11);
    assert_eq!(c.route().policy.rules.len(), 3);
    assert_eq!(c.dns().policy.rules.len(), 2);
    assert_eq!(c.route().rule_sets.len(), 2);
    let comp = c
        .components()
        .iter()
        .find(|(id, _)| id.tag.as_str() == "first")
        .unwrap()
        .1;
    let ComponentSettings::Protocol(s) = &comp.settings else {
        panic!()
    };
    assert_eq!(s.downcast_ref::<Value>().unwrap()["password"], "REPLACE_ME");
    let same = rivulet_config::parse_config_with_device(&c.value().to_string(), DEVICE, &Registry)
        .unwrap();
    let plan = diff(&c, &same);
    assert!(plan.affected.is_empty());
    assert!(plan.is_empty());
}
#[test]
fn patches_and_transitive_diff() {
    let old = rivulet_config::parse_config_with_device(DAILY, DEVICE, &Registry).unwrap();
    let ops=parse_patch(r#"[
        {"op":"upsert","section":"nodes","name":"first","value":{"type":"naive","name":"first","server":"203.0.113.20"}},
        {"op":"remove","section":"nodes","name":"block"},
        {"op":"upsert","section":"dns.servers","name":"new","value":{"type":"udp","name":"new"}},
        {"op":"set","section":"rule_sets","value":[{"name":"local-rules","path":"sample.json","format":"source"}]},{"op":"set","section":"rules","value":[]},{"op":"set","section":"final","value":"direct"}
    ]"#).unwrap();
    let new = apply_patch(&old, &ops, &Registry).unwrap();
    let p = diff(&old, &new);
    let changes: BTreeMap<_, _> = p
        .components
        .iter()
        .map(|c| (c.id.tag.as_str(), c.change))
        .collect();
    for (id, status) in [
        ("first", Some(Change::Modified)),
        ("block", None),
        ("new", Some(Change::Added)),
        ("direct", None),
    ] {
        assert_eq!(changes.get(id).copied(), status, "{id}");
    }
    let affected: BTreeSet<_> = p.affected.iter().map(|a| a.id.tag.as_str()).collect();
    assert_eq!(
        affected,
        BTreeSet::from([
            "first",
            "second",
            "group",
            "🚀 节点选择",
            "secure",
            "new",
            // The patched route section drops one rule set and rewrites the other.
            "local-rules",
            "binary-rules"
        ])
    );
    assert!(
        p.affected
            .iter()
            .find(|a| a.id.tag.as_str() == "second")
            .unwrap()
            .reasons[0]
            .contains("/detour")
    );
    assert!(p.route_rules_changed && !p.dns_rules_changed);
    assert_eq!(
        serde_json::to_value(p).unwrap()["dns_settings_changed"],
        false
    );
    let ops = parse_patch(r#"[{"op":"remove","section":"nodes","name":"first"}]"#).unwrap();
    let errors = apply_patch(&old, &ops, &Registry).unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| e.path == "/nodes/0/detour" && e.line > 1 && e.column > 1)
    );
    assert_eq!(old.value()["nodes"][0]["name"], "first");
}
#[test]
fn rule_set_definitions_are_part_of_the_diff() {
    let config = |sets: Value| {
        let text = json!({
            "nodes": [{"type": "direct", "name": "direct"}],
            "dns": {
                "servers": [{"type": "udp", "name": "lan", "rule_set": "lan-sets"}],
                "final": "lan"
            },
            "rule_sets": sets, "final": "direct"
        });
        parse_config(&text.to_string(), &Registry).unwrap()
    };
    let set = |tag: &str, path: &str, format: &str| json!({"name": tag, "type": "local", "format": format, "path": path});
    let old = config(json!([
        set("lan-sets", "lan.json", "source"),
        set("ads", "ads.json", "source"),
        set("gone", "gone.json", "source")
    ]));
    let new = config(json!([
        // Same definition with its keys in another order.
        {"path": "lan.json", "format": "source", "type": "local", "name": "lan-sets"},
        set("ads", "ads.srs", "binary"),
        set("fresh", "fresh.json", "source")
    ]));
    let changes = |plan: &rivulet_config::Plan| -> BTreeMap<String, Change> {
        plan.components
            .iter()
            .filter(|c| c.id.kind == ComponentKind::RuleSet)
            .map(|c| (c.id.tag.to_string(), c.change))
            .collect()
    };
    let plan = diff(&old, &new);
    assert_eq!(
        changes(&plan),
        BTreeMap::from([
            ("ads".to_owned(), Change::Modified),
            ("fresh".to_owned(), Change::Added),
            ("gone".to_owned(), Change::Removed),
        ])
    );
    // Rule sets sort after every component kind, by tag.
    let wire = serde_json::to_value(&plan).unwrap();
    let last = wire["components"]
        .as_array()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    assert_eq!(
        last,
        json!({"kind": "rule_set", "name": "gone", "change": "removed"})
    );
    let affected: BTreeSet<_> = plan
        .affected
        .iter()
        .map(|a| (a.id.kind, a.id.tag.as_str()))
        .collect();
    assert_eq!(
        affected,
        BTreeSet::from([
            (ComponentKind::RuleSet, "ads"),
            (ComponentKind::RuleSet, "fresh"),
            (ComponentKind::RuleSet, "gone"),
        ])
    );
    assert!(plan.route_settings_changed);
    let reasons = |tag: &str| {
        plan.affected
            .iter()
            .find(|a| a.id.tag.as_str() == tag)
            .unwrap()
            .reasons
            .clone()
    };
    assert_eq!(reasons("ads"), ["rule set modified"]);
    assert_eq!(reasons("gone"), ["rule set removed"]);

    // A component referencing a modified rule set is affected through it.
    let moved = config(json!([
        set("lan-sets", "elsewhere/lan.json", "source"),
        set("ads", "ads.json", "source"),
        set("gone", "gone.json", "source")
    ]));
    let plan = diff(&old, &moved);
    let lan = plan
        .affected
        .iter()
        .find(|a| a.id.kind == ComponentKind::DnsServer)
        .expect("the DNS server using the rule set is affected");
    assert_eq!(lan.id.tag.as_str(), "lan");
    assert_eq!(
        lan.reasons,
        ["/rule_set references affected RuleSet 'lan-sets'"]
    );
    assert!(diff(&old, &old).affected.is_empty());
}
// Find the exact source position independently from the parser. A marker identifies
// the value, or the enclosing object for missing fields.
fn location(text: &str, marker: &str) -> (usize, usize) {
    let before = &text[..text.find(marker).unwrap()];
    (
        before.matches('\n').count() + 1,
        before.rsplit('\n').next().unwrap().chars().count() + 1,
    )
}
#[test]
fn accumulated_errors_point_at_source_values() {
    let text = r#"{
      "nodes": [{"name":"chain","type":"naive","detour":"missing-hop"},
        {"name":"bad","type":"naive","a~/b":12345},
        {"name":"via","type":"naive","via":"missing-factory-ref"}],
      "groups": [{"name":"x","type":"selector","members":["missing-member"],"default":"nonmember"}],
      "endpoints":[{"type":"test-endpoint","name":"direct"}],
      "rules":[{"inbound":"missing-in","to":"missing-out","rule_set":"missing-set"}],"final":"missing-final",
      "dns":{"rules":[{"server":"missing-server"}],"final":"missing-dns","strategy":"bad-strategy"}
    }"#;
    let errors = parse_config(text, &Registry).unwrap_err();
    for (path, marker) in [
        ("/groups/0/members/0", "\"missing-member\""),
        ("/groups/0/default", "\"nonmember\""),
        ("/nodes/0/detour", "\"missing-hop\""),
        ("/nodes/1/a~0~1b", "12345"),
        ("/nodes/2/via", "\"missing-factory-ref\""),
        ("/rules/0/to", "\"missing-out\""),
        ("/rules/0/rule_set", "\"missing-set\""),
        ("/final", "\"missing-final\""),
        ("/dns/rules/0/server", "\"missing-server\""),
        ("/dns/final", "\"missing-dns\""),
        ("/dns/strategy", "\"bad-strategy\""),
        ("/endpoints/0/name", "\"direct\"}]"),
    ] {
        let (line, column) = location(text, marker);
        assert!(
            errors
                .iter()
                .any(|e| e.path == path && (e.line, e.column) == (line, column)),
            "{path}: {errors:?}"
        );
    }
}
#[test]
fn cycles_and_duplicate_tags() {
    for text in [
        r#"{"nodes":[{"type":"naive","name":"a","detour":"a"}]}"#,
        r#"{"nodes": [{"type":"naive","name":"a","detour":"b"}], "groups": [{"type":"selector","name":"b","members":["a"]}]}"#,
        r#"{"groups": [{"type":"selector","name":"a","members":["b"]},   {"type":"selector","name":"b","members":["a"]}]}"#,
    ] {
        let e = parse_config(text, &Registry).unwrap_err().pop().unwrap();
        assert!(e.message.contains("cyclic"));
        assert_eq!(e.line, 1);
        assert_eq!(e.column, text.rfind("\"a\"").unwrap() + 1);
        assert!(e.path.ends_with("/detour") || e.path.ends_with("/members/0"));
    }
    let text = r#"{"nodes":[{"name":"a","type":"direct"},{"type":"direct","name":"a"}]}"#;
    let e = parse_config(text, &Registry)
        .unwrap_err()
        .into_iter()
        .find(|e| e.path == "/nodes/1/name")
        .unwrap();
    assert_eq!(
        (e.path.as_str(), e.line, e.column),
        ("/nodes/1/name", 1, text.rfind("\"a\"").unwrap() + 1)
    );
}
#[test]
fn syntax_and_patch_diagnostics() {
    for (text, path, marker) in [
        ("{\n \"dns\":{\"rules\":[,]}}", "/dns/rules/0", ","),
        (r#"{"rules":+1}"#, "/rules", "+"),
        (r#"{"nodes":[{},{} {}]}"#, "/nodes", "{}]"),
        (r#"{"a/b":{"x":1,"x":2}}"#, "/a~1b/x", "\"x\":2"),
        (r#"{"nodes":[{'type':'test'}]}"#, "/nodes/0", "'type'"),
    ] {
        let e = parse_config(text, &Registry).unwrap_err().pop().unwrap();
        assert_eq!(e.path, path);
        assert_eq!((e.line, e.column), location(text, marker));
    }
    for (text, path, marker) in [
        (r#"[{"op":"add"}]"#, "/0/op", "\"add\""),
        (
            r#"[{"op":"set","section":"bad","value":{}}]"#,
            "/0/section",
            "\"bad\"",
        ),
        (
            r#"[{"op":"remove","section":"bad","name":"a"}]"#,
            "/0/section",
            "\"bad\"",
        ),
        (
            r#"[{"op":"upsert","section":"nodes","name":"a","value":{"name":"other"}}]"#,
            "/0/value/name",
            "\"other\"",
        ),
        (
            r#"[{"op":"remove","section":"rules","name":"a"}]"#,
            "/0/section",
            "\"rules\"",
        ),
    ] {
        let e = parse_patch(text).unwrap_err().pop().unwrap();
        assert_eq!(e.path, path);
        assert_eq!((e.line, e.column), location(text, marker));
    }
}
#[test]
fn malformed_matchers_report_each_field() {
    let cases = [
        ("domain", json!("a..b")),
        ("domain_suffix", json!("..")),
        ("domain_regex", json!("[")),
        ("ip_cidr", json!("example.com")),
        ("port_range", json!("80:10")),
        ("network", json!("bad")),
        ("port", json!(65536)),
        ("ip_is_private", json!("true")),
        ("invert", json!(1)),
        ("mode", json!([])),
        ("domain_keyword", json!(42)),
        ("unknown", json!("x")),
        ("action", json!("bad")),
        ("type", json!("other")),
    ];
    for (field, value) in cases {
        let mut rule = json!({"action":"reject"});
        rule[field] = value.clone();
        let text = format!("{{\n \"rules\":[{rule}]}}");
        let errors = parse_config(&text, &Registry).unwrap_err();
        let p = format!("/rules/0/{field}");
        let marker = format!("\"{field}\":");
        let column = text.lines().nth(1).unwrap().find(&marker).unwrap() + marker.len() + 1;
        assert!(
            errors
                .iter()
                .any(|e| e.path == p && e.line == 2 && e.column == column)
        );
    }
}

#[test]
fn structural_errors_and_missing_fields() {
    for (text, path, marker) in [
        ("[]", "", "[]"),
        (r#"{"nodes":{}}"#, "/nodes", "{}"),
        (r#"{"extra":true}"#, "/extra", "true"),
        (r#"{"route":42}"#, "/route", "42"),
        (r#"{"dns":"bad"}"#, "/dns", "\"bad\""),
        (r#"{"nodes":[123]}"#, "/nodes/0", "123"),
        (
            r#"{"nodes":[{"name":"local"}]}"#,
            "/nodes/0/type",
            r#"{"name""#,
        ),
        (
            r#"{"nodes":[{"type":"direct"}]}"#,
            "/nodes/0/name",
            r#"{"type""#,
        ),
        (
            r#"{"nodes":[{"name":"a","type":"block","unknown":true}]}"#,
            "/nodes/0/unknown",
            "true",
        ),
        (
            r#"{"groups": [{"name":"a","type":"selector","members":[]}]}"#,
            "/groups/0/members",
            "[]",
        ),
        (
            r#"{"rule_sets":[{"type":"cloud"}]}"#,
            "/rule_sets/0/type",
            "\"cloud\"",
        ),
        (
            r#"{"rule_sets":[{"format":"bad"}]}"#,
            "/rule_sets/0/format",
            "\"bad\"",
        ),
        (
            r#"{"rule_sets":[{"path":""}]}"#,
            "/rule_sets/0/path",
            "\"\"",
        ),
        (
            r#"{"rule_sets":[{"name":"a","path":"p","format":"json"},{"name":"a","format":"srs","path":"q"}]}"#,
            "/rule_sets/1/name",
            r#""a","format""#,
        ),
        (
            r#"{"rules":[{"type":"logical","rules":[],"action":"reject"}]}"#,
            "/rules/0/rules",
            "[]",
        ),
        (
            r#"{"rules":[{"any":[],"action":"reject"}]}"#,
            "/rules/0/any",
            "[]",
        ),
        (
            r#"{"rules":[{"all":[1],"action":"reject"}]}"#,
            "/rules/0/all/0",
            "1",
        ),
        (
            r#"{"rules":[{"not":{"action":"reject"}}]}"#,
            "/rules/0/not/action",
            "\"reject\"",
        ),
        (
            r#"{"rules":[{"action":"reject","to":"x"}]}"#,
            "/rules/0/to",
            "\"x\"",
        ),
        (
            r#"{"dns":{"rules":[{"to":"x"}]}}"#,
            "/dns/rules/0/to",
            "\"x\"",
        ),
        (
            r#"{"dns":{"rules":[{"action":"reject","method":"default"}]}}"#,
            "/dns/rules/0/method",
            "\"default\"",
        ),
        (
            r#"{"dns":{"servers":[{"type":"udp","name":"a"},{"type":"doh","name":"a","server":"example.com"}]}}"#,
            "/dns/servers/1/name",
            r#""a","server""#,
        ),
    ] {
        let errors = parse_config(text, &Registry).unwrap_err();
        let pos = location(text, marker);
        assert!(
            errors
                .iter()
                .any(|e| e.path == path && (e.line, e.column) == pos),
            "{text} {errors:?}"
        );
    }
}
#[test]
fn jsonc_extensions_and_unicode_positions() {
    let text = "{\r\"dns\": {\"rules\":[{\"domain\":\"🚀\",\"server\":\"bad\"}]}}";
    let errors = parse_config(text, &Registry).unwrap_err();
    let col = text
        .split_once('\r')
        .unwrap()
        .1
        .split_once("\"bad\"")
        .unwrap()
        .0
        .chars()
        .count()
        + 1;
    assert!(
        errors
            .iter()
            .any(|e| e.path == "/dns/rules/0/server" && (e.line, e.column) == (2, col))
    );
    for (text, path, marker) in [
        ("{ \"dns\": \u{000b}{} }", "/dns", "\u{000b}"),
        (
            "{\"nodes\":[{\"name\":\"unescaped\nnewline\",\"type\":\"mixed\"}]}",
            "/nodes/0/name",
            "\n",
        ),
        (r#"{"route":{/* unterminated"#, "/route", "/*"),
        (r#"{"nodes":[01]}"#, "/nodes", "1"),
        (r#"{"nodes":[0x10]}"#, "/nodes/0", "0x"),
    ] {
        let errors = parse_config(text, &Registry).unwrap_err();
        assert!(
            errors
                .iter()
                .any(|e| e.path == path && (e.line, e.column) == location(text, marker)),
            "{text} {errors:?}"
        );
    }
}
#[test]
fn opaque_numbers_survive_parse_and_diff() {
    let a =
        r#"{"nodes":[{"type":"naive","name":"a","n":100000000000000000000000000001}],"final":"a"}"#;
    let b = a.replace("0001", "0002");
    let old = parse_config(a, &Registry).unwrap();
    let new = parse_config(&b, &Registry).unwrap();
    assert_eq!(
        new.value()["nodes"][0]["n"].to_string(),
        "100000000000000000000000000002"
    );
    assert_eq!(diff(&old, &new).components[0].change, Change::Modified);
}
#[test]
fn patch_validates_final_snapshot_and_preserves_order() {
    let old = parse_config(
        r#"{"nodes":[{"type":"direct","name":"direct"}],"final":"direct"}"#,
        &Registry,
    )
    .unwrap();
    let patch = parse_patch(
        r#"[
        {"op":"set","section":"dns","value":{"final":"local"}},
        {"op":"upsert","section":"dns.servers","name":"local","value":{"type":"udp","name":"local"}},
        {"op":"upsert","section":"dns.servers","name":"other","value":{"type":"udp","name":"other"}},
        {"op":"upsert","section":"dns.servers","name":"local","value":{"type":"system","name":"local"}},
        {"op":"remove","section":"nodes","name":"gone"}
    ]"#,
    )
    .unwrap();
    let new = apply_patch(&old, &patch, &Registry).unwrap();
    assert_eq!(new.value()["dns"]["servers"][0]["type"], "system");
    assert_eq!(new.value()["dns"]["servers"][1]["name"], "other");
    assert_eq!(new.value()["nodes"], old.value()["nodes"]);
    let ops=parse_patch(r#"[{"op":"set","section":"dns","value":{"servers":[{"type":"udp","name":"local"}],"final":"local","rules":[{"server":"local"}]}}]"#).unwrap();
    let changed = apply_patch(&new, &ops, &Registry).unwrap();
    assert!(diff(&new, &changed).dns_rules_changed);
    assert!(!diff(&new, &changed).route_rules_changed);
}

#[test]
fn explicit_fallbacks_and_dns_detour() {
    for (text, path) in [
        ("{}", "/final"),
        (
            r#"{"dns":{"servers":[{"type":"system","name":"local"}]}}"#,
            "/dns/final",
        ),
        (
            r#"{"dns":{"servers":[{"type":"system","name":"local","via":"proxy"}]}}"#,
            "/dns/servers/0/via",
        ),
        (
            r#"{"rules":[{"not":{"resolve":true},"action":"reject"}]}"#,
            "/rules/0/not/resolve",
        ),
        (
            r#"{"rules":[{"any":[{"query_type":"A"}],"action":"reject"}]}"#,
            "/rules/0/any/0/query_type",
        ),
    ] {
        assert!(
            parse_config(text, &Registry)
                .unwrap_err()
                .iter()
                .any(|e| e.path == path)
        );
    }
}

#[test]
fn selector_connection_policy_is_validated() {
    let text = |policy: &str| {
        format!(
            r#"{{"nodes": [{{"type":"direct","name":"d"}}],
            "groups": [{{"type":"selector","name":"s","members":["d"],"connection_policy":{policy}}}],
              "final":"s"}}"#
        )
    };
    for ok in ["\"disconnect\"", "\"preserve\"", "\"drain\""] {
        assert!(parse_config(&text(ok), &Registry).is_ok(), "{ok}");
    }
    let errors = parse_config(&text("\"sometimes\""), &Registry).unwrap_err();
    assert!(
        errors
            .iter()
            .any(|d| d.path.ends_with("/connection_policy")),
        "{errors:?}"
    );
}

#[test]
fn rule_sets_referenced_by_components_must_exist() {
    let text = r#"{
  "nodes": [{"type": "direct", "name": "d"}],
  "rule_sets": [{"name": "cn", "format": "source", "path": "cn.json"}],
    "final": "d",
  "dns": {
    "servers": [
      {"type": "udp", "name": "known", "rule_set": "cn"},
      {"type": "udp", "name": "unknown",
       "rule_set": "missing"}
    ],
    "final": "known"
  }
}"#;
    let errors = parse_config(text, &Registry).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].path, "/dns/servers/1/rule_set");
    assert_eq!(errors[0].line, location(text, r#""missing""#).0);
    assert_eq!(errors[0].message, "unknown rule set 'missing'");
    // The reference is kept as a dependency edge without becoming a component.
    let fixed = text.replace("\"missing\"", "\"cn\"");
    let config = parse_config(&fixed, &Registry).unwrap();
    assert!(config.components().keys().all(|id| id.tag.as_str() != "cn"));
}

#[test]
fn suppress_https_records_is_a_boolean_dns_setting() {
    let base = |extra: &str| {
        format!(
            r#"{{"nodes": [{{"type": "direct", "name": "d"}}], "final": "d",
                "dns": {{"servers": [{{"type": "udp", "name": "s"}}], "final": "s"{extra}}}}}"#
        )
    };
    let config = parse_config(&base(""), &Registry).unwrap();
    assert_eq!(config.dns().suppress_https_records, None);
    let config = parse_config(&base(r#", "suppress_https_records": false"#), &Registry).unwrap();
    assert_eq!(config.dns().suppress_https_records, Some(false));
    let errors = parse_config(&base(r#", "suppress_https_records": "no""#), &Registry).unwrap_err();
    assert_eq!(errors[0].path, "/dns/suppress_https_records");
}

#[test]
fn reported_files_keep_their_paths_and_locations() {
    let text = r#"{
  "nodes": [
    {"type": "direct", "name": "d"},
    {"type": "naive", "name": "node", "server": "node.example",
     "tls": {"certificate_path": "certs/ca.pem"}}
  ],
  "final": "d"
}"#;
    let config = parse_config(text, &Registry).unwrap();
    let id = |tag: &str| rivulet_config::ComponentId {
        kind: ComponentKind::Outbound,
        tag: Tag::new(tag).unwrap(),
    };
    assert!(config.components()[&id("d")].files.is_empty());
    let files = &config.components()[&id("node")].files;
    assert_eq!(files.len(), 1);
    // Relative paths are kept as configured.
    assert_eq!(files[0].file, std::path::Path::new("certs/ca.pem"));
    assert_eq!(files[0].field, "/tls/certificate_path");
    let d = files[0].diagnostic("cannot read");
    assert_eq!(d.path, "/nodes/1/tls/certificate_path");
    assert_eq!((d.line, d.column), location(text, "\"certs/ca.pem\""));
    assert_eq!(d.message, "cannot read");
}

#[test]
fn control_section() {
    use rivulet_config::control::{AccessLevel, ControlSettings, UnixUser};
    use std::time::Duration;
    let hash = "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHRzb21lc2FsdA$AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
    let config = |control: Value| {
        rivulet_config::parse_config_with_device(
            r#"{"final":"direct"}"#,
            &json!({"control":control}).to_string(),
            &Registry,
        )
    };

    let absent = parse_config(
        r#"{"nodes": [{"type": "direct", "name": "d"}], "final": "d"}"#,
        &Registry,
    )
    .unwrap();
    assert_eq!(*absent.control(), ControlSettings::default());

    let parsed = config(json!({
        "unix_users": ["alice", 501],
        "http": {"listen_port": 9091},
        "accounts": [{"username": "phone", "password_hash": hash, "level": "read_only"}],
    }))
    .unwrap();
    let control = parsed.control();
    assert_eq!(
        control.unix_users,
        [UnixUser::Name("alice".into()), UnixUser::Id(501)]
    );
    let http = control.http.as_ref().unwrap();
    assert_eq!(
        http.listen,
        "127.0.0.1:9091".parse().unwrap(),
        "loopback by default"
    );
    assert_eq!(http.session_ttl, Duration::from_secs(86400));
    assert!(http.tls.is_none());
    assert_eq!(control.accounts[0].username, "phone");
    assert_eq!(control.accounts[0].level, AccessLevel::ReadOnly);
    assert_eq!(control.accounts[0].password_hash.to_string(), hash);

    let parsed = config(
        json!({"http": {"listen": "::1", "listen_port": 0, "session_ttl": "60s",
            "tls": {"certificate_path": "c.pem", "key_path": "k.pem"}}}),
    )
    .unwrap();
    let http = parsed.control().http.clone().unwrap();
    assert_eq!(http.listen, "[::1]:0".parse().unwrap());
    assert_eq!(http.session_ttl, Duration::from_secs(60));
    assert_eq!(
        http.tls.unwrap().key_path,
        std::path::PathBuf::from("k.pem")
    );

    let errors = config(json!({
            "unix_users": [""],
            "http": {"listen": "localhost", "session_ttl": "0s", "tls": {"certificate_path": ""}, "x": 1},
            "accounts": [
                {"username": "a b", "password_hash": "plain", "level": "root"},
                {"username": "dup", "password_hash": hash, "level": "destructive"},
                {"username": "dup", "password_hash": hash, "level": "destructive"},
                {"username": "short"},
            ],
            "other": true,
        }))
    .unwrap_err();
    let paths: BTreeSet<&str> = errors.iter().map(|e| e.path.as_str()).collect();
    for path in [
        "/device/control/unix_users/0",
        "/device/control/http/listen",
        "/device/control/http",
        "/device/control/http/session_ttl",
        "/device/control/http/tls",
        "/device/control/http/tls/certificate_path",
        "/device/control/http/x",
        "/device/control/accounts/0/username",
        "/device/control/accounts/0/password_hash",
        "/device/control/accounts/2/username",
        "/device/control/accounts/3",
        "/device/control/other",
    ] {
        assert!(paths.contains(path), "{path} missing from {errors:#?}");
    }
    let hash_error = errors
        .iter()
        .find(|e| e.path == "/device/control/accounts/0/password_hash")
        .unwrap();
    assert!(
        hash_error.message.contains("rivulet passwd"),
        "{hash_error:?}"
    );
}

#[test]
fn control_changes_and_files() {
    let hash = "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHRzb21lc2FsdA$AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
    let config = |control: Value| {
        rivulet_config::parse_config_with_device(
            r#"{"final":"direct"}"#,
            &json!({"control":control}).to_string(),
            &Registry,
        )
        .unwrap()
    };
    let base = config(json!({"http": {"listen_port": 9091}}));
    let same = config(
        json!({"http": {"listen": "127.0.0.1", "listen_port": 9091, "session_ttl": "86400s"}}),
    );
    assert!(!diff(&base, &same).control_changed, "spelled-out defaults");
    let account = config(json!({"http": {"listen_port": 9091},
        "accounts": [{"username": "a", "password_hash": hash, "level": "read_only"}]}));
    let plan = diff(&base, &account);
    assert!(plan.control_changed);
    assert!(plan.components.is_empty());
    assert_eq!(
        serde_json::to_value(&plan).unwrap()["control_changed"],
        true
    );

    assert!(base.control_files().is_empty());
    let tls = rivulet_config::parse_config_with_device(
        r#"{"final":"direct"}"#,
        "{\n\
         \"control\": {\"http\": {\"listen_port\": 1, \"tls\": {\n\
         \"certificate_path\": \"c.pem\", \"key_path\": \"/abs/k.pem\"}}}}",
        &Registry,
    )
    .unwrap();
    let files = tls.control_files();
    assert_eq!(files.len(), 2);
    assert_eq!(files[0].file, std::path::PathBuf::from("c.pem"));
    assert_eq!(files[0].field, "/http/tls/certificate_path");
    assert_eq!(files[1].field, "/http/tls/key_path");
    let d = files[1].diagnostic("cannot read");
    assert_eq!(
        (d.line, d.path.as_str()),
        (3, "/device/control/http/tls/key_path")
    );
}

#[test]
fn rule_operations_address_one_rule() {
    let old = parse_config(
        r#"{"nodes":[{"type":"direct","name":"a"},{"type":"direct","name":"b"}],
            "rules":[
                {"name":"ads","domain_suffix":["ads.example"],"action":"reject"},
                {"name":"video","domain_suffix":["video.example"],"to":"b"}
            ],"final":"a"}"#,
        &Registry,
    )
    .unwrap();
    let rule =
        |name: &str| json!({"name": name, "domain_suffix": [format!("{name}.example")], "to": "b"});
    let names = |config: &rivulet_config::Config| -> Vec<String> {
        config.value()["rules"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["name"].as_str().unwrap().to_owned())
            .collect()
    };
    let run = |ops: Value| {
        let ops = parse_patch(&ops.to_string()).unwrap();
        apply_patch(&old, &ops, &Registry)
    };
    let cases = [
        (
            json!([{"op": "insert_rule", "section": "rules", "before": 0, "value": rule("first")}]),
            vec!["first", "ads", "video"],
        ),
        (
            json!([{"op": "insert_rule", "section": "rules", "value": rule("last")}]),
            vec!["ads", "video", "last"],
        ),
        (
            json!([{"op": "insert_rule", "section": "rules", "after": "ads", "value": rule("mid")}]),
            vec!["ads", "mid", "video"],
        ),
        (
            json!([{"op": "insert_rule", "section": "rules", "before": "video", "value": rule("mid")}]),
            vec!["ads", "mid", "video"],
        ),
        (
            json!([{"op": "replace_rule", "section": "rules", "rule": "ads", "value": rule("new")}]),
            vec!["new", "video"],
        ),
        (
            json!([{"op": "replace_rule", "section": "rules", "rule": 1, "value": rule("new")}]),
            vec!["ads", "new"],
        ),
        (
            json!([{"op": "remove_rule", "section": "rules", "rule": "video"}]),
            vec!["ads"],
        ),
        (
            json!([{"op": "remove_rule", "section": "rules", "rule": 0}]),
            vec!["video"],
        ),
    ];
    for (ops, expected) in cases {
        let new = run(ops.clone()).unwrap_or_else(|e| panic!("{ops}: {e:?}"));
        assert_eq!(names(&new), expected, "{ops}");
        assert_eq!(new.value()["final"], "a", "the rest of the section stays");
    }
    // A missing or ambiguous rule is located in the patch.
    for (ops, path_part, message) in [
        (
            json!([{"op": "remove_rule", "section": "rules", "rule": "gone"}]),
            "rule",
            "no rule named 'gone'",
        ),
        (
            json!([{"op": "remove_rule", "section": "rules", "rule": 5}]),
            "rule",
            "there is no rule 5",
        ),
        (
            json!([{"op": "insert_rule", "section": "rules", "after": "gone", "value": rule("x")}]),
            "after",
            "no rule named 'gone'",
        ),
    ] {
        let errors = run(ops.clone()).unwrap_err();
        assert!(errors[0].message.contains(message), "{ops}: {errors:?}");
        assert!(errors[0].path.ends_with(path_part), "{ops}: {errors:?}");
    }
    let twice = parse_patch(
        &json!([{"op": "insert_rule", "section": "rules", "value": rule("ads")},
                {"op": "remove_rule", "section": "rules", "rule": "ads"}])
        .to_string(),
    )
    .unwrap();
    let errors = apply_patch(&old, &twice, &Registry).unwrap_err();
    assert!(
        errors[0]
            .message
            .contains("more than one rule is named 'ads'"),
        "{errors:?}"
    );
    // DNS rules, created when the section has none.
    let dns = parse_patch(
        r#"[{"op": "upsert", "section": "dns.servers", "name": "local", "value": {"type": "system", "name": "local"}},
            {"op": "set", "section": "dns", "value": {"servers": [{"type": "system", "name": "local"}], "final": "local"}},
            {"op": "insert_rule", "section": "dns.rules", "value": {"domain_suffix": ["lan"], "server": "local"}}]"#,
    )
    .unwrap();
    let new = apply_patch(&old, &dns, &Registry).unwrap();
    assert_eq!(new.value()["dns"]["rules"][0]["server"], "local");
    // Rule 0 is where a first rule goes, also when there is none yet.
    let dns_only = parse_patch(
        r#"[{"op": "upsert", "section": "dns.servers", "name": "local", "value": {"type": "system", "name": "local"}},
            {"op": "set", "section": "dns", "value": {"servers": [{"type": "system", "name": "local"}], "final": "local"}},
            {"op": "insert_rule", "section": "dns.rules", "before": 0, "value": {"domain_suffix": ["lan"], "server": "local"}}]"#,
    )
    .unwrap();
    let new = apply_patch(&old, &dns_only, &Registry).unwrap();
    assert_eq!(new.value()["dns"]["rules"][0]["server"], "local");
}

#[test]
fn rule_operations_are_checked_when_parsed() {
    for (patch, message) in [
        (
            r#"[{"op": "insert_rule", "section": "rules", "before": 0, "after": 1, "value": {}}]"#,
            "not both",
        ),
        (
            r#"[{"op": "replace_rule", "section": "rules", "value": {}}]"#,
            "",
        ),
        (
            r#"[{"op": "remove_rule", "section": "rules", "rule": true}]"#,
            "",
        ),
        (
            r#"[{"op": "remove_rule", "section": "inbounds", "rule": 0}]"#,
            "",
        ),
        (
            r#"[{"op": "remove_rule", "section": "rules", "rule": 0, "value": {}}]"#,
            "unknown field",
        ),
    ] {
        let errors = parse_patch(patch).unwrap_err();
        assert!(
            errors.iter().any(|e| e.message.contains(message)),
            "{patch}: {errors:?}"
        );
    }
}

#[test]
fn latency_test_settings() {
    use rivulet_config::latency::{DEFAULT_TIMEOUT, DEFAULT_URL};
    use std::time::Duration;
    let config = |section: Option<Value>| {
        let mut value = json!({"nodes": [{"type": "direct", "name": "d"}], "final": "d"});
        if let Some(section) = section {
            value["latency_test"] = section;
        }
        parse_config(&value.to_string(), &Registry)
    };
    let base = config(None).unwrap();
    assert_eq!(base.latency_test().url.to_string(), DEFAULT_URL);
    assert_eq!(base.latency_test().timeout, DEFAULT_TIMEOUT);
    let same = config(Some(json!({"url": DEFAULT_URL, "timeout": "5s"}))).unwrap();
    assert!(
        !diff(&base, &same).latency_test_changed,
        "spelled-out defaults"
    );
    let custom = config(Some(
        json!({"url": "http://127.0.0.1:8080/204", "timeout": "1500ms"}),
    ))
    .unwrap();
    assert_eq!(custom.latency_test().timeout, Duration::from_millis(1500));
    assert_eq!(custom.latency_test().url.path, "/204");
    let plan = diff(&base, &custom);
    assert!(plan.latency_test_changed);
    assert!(
        plan.affected.is_empty(),
        "nothing is rebuilt: {:?}",
        plan.affected
    );

    let errors = config(Some(
        json!({"url": "ftp://example.com/", "timeout": "0s", "interval": "1m"}),
    ))
    .unwrap_err();
    let paths: BTreeSet<_> = errors.iter().map(|d| d.path.as_str()).collect();
    assert_eq!(
        paths,
        BTreeSet::from([
            "/latency_test/url",
            "/latency_test/timeout",
            "/latency_test/interval"
        ]),
        "{errors:?}"
    );
}

#[test]
fn latency_test_timeout_is_at_most_a_minute() {
    let config = |timeout: &str| {
        parse_config(
            &json!({"nodes": [{"type": "direct", "name": "d"}], "final": "d",
                "latency_test": {"timeout": timeout}})
            .to_string(),
            &Registry,
        )
    };
    assert!(config("1m").is_ok());
    assert!(config("61s").is_err());
}

#[test]
fn mihomo_rule_set_behavior_is_conditional() {
    use rivulet_config::rules::{MihomoBehavior, RuleSetFormat};

    let doc = |set: Value| {
        json!({
            "nodes": [{"type": "direct", "name": "direct"}],
            "final": "direct", "rule_sets": [set],
        })
        .to_string()
    };
    let mut set = json!({"name": "provider", "format": "mihomo-text", "path": "provider.list"});
    for format in ["mihomo-text", "mihomo-yaml"] {
        set["format"] = json!(format);
        set["behavior"] = json!("ipcidr");
        let c = parse_config(&doc(set.clone()), &Registry).unwrap();
        let format_value = c.route().rule_sets[&Tag::new("provider").unwrap()].format;
        assert_eq!(format_value.name(), format);
        assert!(matches!(
            format_value,
            RuleSetFormat::MihomoText(MihomoBehavior::Ipcidr)
                | RuleSetFormat::MihomoYaml(MihomoBehavior::Ipcidr)
        ));
    }
    for (format, behavior) in [
        ("source", Some("domain")),
        ("mihomo-text", None),
        ("mihomo-yaml", Some("invalid")),
        ("mihomo-mrs", Some("classical")),
    ] {
        set["format"] = json!(format);
        if let Some(behavior) = behavior {
            set["behavior"] = json!(behavior);
        } else {
            set.as_object_mut().unwrap().remove("behavior");
        }
        let error = parse_config(&doc(set.clone()), &Registry).unwrap_err();
        assert!(
            error.iter().any(|e| e.path == "/rule_sets/0/behavior"),
            "{error:?}"
        );
    }
    set["format"] = json!("mihomo-mrs");
    for (behavior, expected) in [(None, None), (Some("domain"), Some(MihomoBehavior::Domain))] {
        if let Some(behavior) = behavior {
            set["behavior"] = json!(behavior);
        } else {
            set.as_object_mut().unwrap().remove("behavior");
        }
        let c = parse_config(&doc(set.clone()), &Registry).unwrap();
        assert_eq!(
            c.route().rule_sets[&Tag::new("provider").unwrap()].format,
            RuleSetFormat::MihomoMrs(expected),
        );
    }
}

#[test]
fn remote_rule_sets() {
    use rivulet_config::rules::{DEFAULT_UPDATE_INTERVAL, HttpUrl, RuleSetSource};
    use std::time::Duration;
    let doc = |sets: Value| {
        json!({
            "nodes": [{"type": "direct", "name": "direct"}],
            "rule_sets": sets, "final": "direct",
        })
        .to_string()
    };
    let c = parse_config(
        &doc(json!([
            {"name": "a", "type": "remote", "format": "binary", "url": "https://Example.com/a.srs"},
            {"name": "b", "type": "remote", "format": "source", "url": "http://[::1]:8080/b.json?x=1#f",
             "update_interval": "12h", "download_detour": "direct"},
        ])),
        &Registry,
    )
    .unwrap();
    let remote = |tag: &str| match &c.route().rule_sets[&Tag::new(tag).unwrap()].source {
        RuleSetSource::Remote(r) => r.clone(),
        other => panic!("{other:?}"),
    };
    let a = remote("a");
    assert_eq!(a.update_interval, DEFAULT_UPDATE_INTERVAL);
    assert_eq!(a.download_detour, None);
    assert_eq!(
        (
            a.parsed.tls,
            a.parsed.host.as_str(),
            a.parsed.port,
            a.parsed.path.as_str()
        ),
        (true, "example.com", 443, "/a.srs")
    );
    let b = remote("b");
    assert_eq!(b.update_interval, Duration::from_secs(12 * 3600));
    assert_eq!(b.download_detour.as_ref().map(Tag::as_str), Some("direct"));
    assert_eq!(b.parsed.authority(), "[::1]:8080");
    assert_eq!(b.parsed.path, "/b.json?x=1");
    // Field errors.
    let errors = parse_config(
        &doc(json!([
            {"name": "c", "type": "remote", "format": "binary", "url": "ftp://example.com/c"},
            {"name": "d", "type": "remote", "format": "binary", "url": "https://example.com/d",
             "update_interval": "0s", "download_detour": "nope", "path": "d.srs"},
            {"name": "e", "type": "cloud", "format": "binary"},
        ])),
        &Registry,
    )
    .unwrap_err();
    let messages: Vec<(&str, &str)> = errors
        .iter()
        .map(|d| (d.path.as_str(), d.message.as_str()))
        .collect();
    for expected in [
        ("/rule_sets/0/url", "expected an http:// or https:// URL"),
        (
            "/rule_sets/1/update_interval",
            "expected a positive duration such as 12h or 1d",
        ),
        (
            "/rule_sets/1/download_detour",
            "unknown outbound or endpoint 'nope'",
        ),
        ("/rule_sets/2/type", "expected local or remote rule set"),
    ] {
        assert!(messages.contains(&expected), "{expected:?} in {messages:?}");
    }
    assert!(
        messages.iter().any(|(p, _)| *p == "/rule_sets/1/path"),
        "{messages:?}"
    );
    // URLs and redirects.
    let url = HttpUrl::parse("https://example.com/dir/a.srs?x").unwrap();
    for (location, joined) in [
        ("b.srs", "https://example.com/dir/b.srs"),
        ("/top.srs", "https://example.com/top.srs"),
        ("//cdn.example.net/c", "https://cdn.example.net/c"),
        ("http://other.example:81/d", "http://other.example:81/d"),
    ] {
        assert_eq!(url.join(location).unwrap(), HttpUrl::parse(joined).unwrap());
    }
    for bad in [
        "example.com/a",
        "https://user:pw@example.com/",
        "https:///a",
        "https://example.com:0/",
        "https://example.com/a b",
        "https://[::1/",
    ] {
        assert!(HttpUrl::parse(bad).is_err(), "{bad}");
    }
    assert_eq!(
        rivulet_config::rules::parse_duration("1d"),
        Some(Duration::from_secs(86_400))
    );
    assert_eq!(
        rivulet_config::rules::parse_duration("90m"),
        Some(Duration::from_secs(5400))
    );
    assert_eq!(rivulet_config::rules::parse_duration("1w"), None);
}

#[test]
fn inbound_conditions_name_inbounds_or_endpoints() {
    let config = |inbound: &str| {
        json!({
            "endpoints": [{"type": "test-endpoint", "name": "ts"}],
            "rules": [{"inbound": [inbound], "to": "ts"}], "final": "ts"
        })
        .to_string()
    };
    let parse = |profile: &str| {
        rivulet_config::parse_config_with_device(
            profile,
            r#"{"proxy":{"name":"in","port":1080}}"#,
            &Registry,
        )
    };
    assert!(parse(&config("in")).is_ok());
    assert!(parse(&config("ts")).is_ok());
    // A portable profile can refer to a listener supplied on another device.
    assert!(parse_config(&config("other-device"), &Registry).is_ok());
}

#[test]
fn the_schema_field_is_ignored_and_inbounds_have_no_detour() {
    let config = r#"{
        "$schema": "./schema/config.json",
        "nodes": [{"type": "direct", "name": "direct"}],
        "final": "direct"
    }"#;
    let device = r#"{"inbounds": [{"type": "mixed", "name": "in", "listen": "127.0.0.1", "listen_port": 1}]}"#;
    rivulet_config::parse_config_with_device(config, device, &Registry).unwrap();
    let with_detour = device.replace(
        r#""listen_port": 1"#,
        r#""listen_port": 1, "detour": "direct""#,
    );
    let errors =
        rivulet_config::parse_config_with_device(config, &with_detour, &Registry).unwrap_err();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].path, "/device/inbounds/0/detour");
    assert_eq!(errors[0].message, "unknown field");
}

#[test]
fn the_checked_in_schema_is_current() {
    assert!(
        include_str!("../schema/config.json") == rivulet_config::schema::schema_text(),
        "Regenerate with cargo run -p rivulet-config --example export-schema > crates/config/schema/config.json"
    );
}

#[test]
fn subscription_process_rejects_invalid_steps_at_their_config_positions() {
    let config = json!({
        "subscriptions": [{
            "type": "local", "name": "feed", "path": "nodes",
            "process": [
                {"exclude":"("},
                {"rename":[{"pattern":"x","replace":"y","extra":true}]},
                {"sort":"other"},
                {"include":"a","exclude":"b"},
                {"dedupe":false}
            ]
        }],
        "final": "feed"
    });
    let errors = parse_config(&config.to_string(), &Registry).unwrap_err();
    for (index, message) in [
        "unclosed group",
        "unknown field",
        "unknown variant",
        "expected map with a single key",
        "dedupe must be true",
    ]
    .into_iter()
    .enumerate()
    {
        let path = format!("/subscriptions/0/process/{index}");
        assert!(
            errors
                .iter()
                .any(|e| e.path == path && e.message.contains(message)),
            "{errors:?}"
        );
    }
}

#[test]
fn per_service_is_an_unknown_field_on_every_group() {
    for kind in ["urltest", "fallback", "selector"] {
        for value in [true, false] {
            let config = json!({
                "nodes": [{"type": "direct", "name": "direct"}],
                "groups": [{"type": kind, "name": "g", "members": ["direct"], "per_service": value}],
                "final": "g"
            });
            let errors = parse_config(&config.to_string(), &Registry).unwrap_err();
            assert_eq!(errors.len(), 1, "{errors:?}");
            assert_eq!(errors[0].path, "/groups/0/per_service");
            assert_eq!(errors[0].message, "unknown field");
        }
    }
}

#[test]
fn components_without_a_next_hop_reject_detour() {
    let config = r#"{
        "nodes": [{"type": "direct", "name": "direct", "detour": "via"},
          {"type": "direct", "name": "via"},
          {"type": "block", "name": "block", "detour": "via"},
          {"type": "tsubasa", "name": "t", "server": "server.example:15300", "password": "test", "detour": "via"}],
        "groups": [{"type": "selector", "name": "s", "members": ["direct"], "detour": "via"}],
        "final": "direct"
    }"#;
    let errors = parse_config(config, &Registry).unwrap_err();
    let paths: Vec<_> = errors
        .iter()
        .map(|e| (e.path.as_str(), e.message.as_str()))
        .collect();
    assert_eq!(
        paths,
        [
            (
                "/nodes/0/detour",
                "unknown field 'detour' on direct or block. To use another hop, route to the node or group itself"
            ),
            (
                "/nodes/2/detour",
                "unknown field 'detour' on direct or block. To use another hop, route to the node or group itself"
            ),
            ("/nodes/3/detour", "unknown field"),
            ("/groups/0/detour", "unknown field")
        ]
    );
}

#[test]
fn protocol_is_a_nonempty_list_of_known_traffic_protocols() {
    let mut cfg = json!({
        "nodes": [{"type": "direct", "name": "direct"}],
        "final": "direct",
            "rules": [{"protocol": ["tls", "http", "quic", "bittorrent", "dns", "stun"], "action": "reject"}],
    });
    parse_config(&cfg.to_string(), &Registry).unwrap();
    for invalid in [json!(["smtp"]), json!("tls"), json!([])] {
        cfg["rules"][0]["protocol"] = invalid;
        let errors = parse_config(&cfg.to_string(), &Registry).unwrap_err();
        assert!(
            errors
                .iter()
                .any(|e| e.path.starts_with("/rules/0/protocol")),
            "{errors:?}"
        );
    }
}

#[test]
fn managed_owns_every_routing_section() {
    let local = serde_json::json!({"managed": {"url": "https://example.test/profile"}});
    let config = parse_config(&local.to_string(), &Registry).unwrap();
    assert_eq!(
        config.managed().unwrap().download.update_interval,
        std::time::Duration::from_secs(12 * 60 * 60)
    );
    for section in rivulet_config::managed::SECTIONS {
        let mut mixed = local.clone();
        mixed[section] = serde_json::Value::Null;
        let errors = parse_config(&mixed.to_string(), &Registry).unwrap_err();
        assert!(
            errors.iter().any(|error| {
                error.path == format!("/{section}")
                    && error.message.contains("the provider supplies this section")
            }),
            "{errors:?}"
        );
    }
}

#[test]
fn managed_native_merge_and_takeover_preserve_the_device_configuration() {
    let local = r#"{
        "managed": {"url": "https://example.test/profile"},
        // Keep this device's settings.
        "latency_test": {"timeout": "3s"}
    }"#;
    let provider = r#"{
        "$schema": "rivulet",
        "inbounds": [{"type":"unavailable","name":"ignored"}],
        "control": {"unix_users":[123]},
        "latency_test": {"timeout":"9s"},
        "nodes": [{"type":"direct","name":"via"}],
        "final":"via",
    }"#;
    let converted = rivulet_config::managed::convert(provider, local, &Registry).unwrap();
    assert_eq!(converted.format, rivulet_config::import::Format::Rivulet);
    let effective = rivulet_config::managed::merge(local, &converted.fragment, &Registry).unwrap();
    assert_eq!(effective.value()["latency_test"]["timeout"], "3s");
    assert!(effective.value().get("inbounds").is_none());
    assert!(effective.value().get("control").is_none());
    assert_eq!(effective.value()["final"], "via");
    let legacy = r#"{
        "$schema": "rivulet",
        "inbounds": [{"type":"unavailable","tag":"ignored"}],
        "outbounds": [{"type":"direct","tag":"via"}],
        "route": {"final":"via"}
    }"#;
    let legacy = rivulet_config::managed::convert(legacy, local, &Registry).unwrap();
    assert_eq!(legacy.format, rivulet_config::import::Format::Rivulet);
    assert_eq!(json!(legacy.fragment), json!(converted.fragment));
    let takeover = rivulet_config::edit_takeover(local, &converted.fragment).unwrap();
    assert!(takeover.contains("// Keep this device's settings."));
    assert!(
        parse_config(&takeover, &Registry)
            .unwrap()
            .managed()
            .is_none()
    );
    assert_eq!(
        parse_config(&takeover, &Registry).unwrap().value(),
        effective.value()
    );
}

/// A file that held nothing but the provider's address has no layout to follow.
#[test]
fn a_takeover_is_written_over_lines() {
    let provider = r#"{"$schema": "rivulet", "nodes": [{"type":"direct","name":"via"}],
        "rules": [{"domain": ["a.example", "b.example"], "to": "via"}], "final": "via"}"#;
    let laid_out = r#"{
  "nodes": [
    {
      "name": "via",
      "type": "direct"
    }
  ],
  "rules": [
    {
      "domain": ["a.example", "b.example"],
      "to": "via"
    }
  ],
  "final": "via"
}"#;
    let taken = |local: &str| {
        let converted = rivulet_config::managed::convert(provider, local, &Registry).unwrap();
        rivulet_config::edit_takeover(local, &converted.fragment).unwrap()
    };
    let url = r#""url": "https://example.test/profile""#;
    assert_eq!(taken(&format!(r#"{{"managed": {{{url}}}}}"#)), laid_out);
    let generated = format!("{{\n  \"managed\": {{\n    {url}\n  }}\n}}\n");
    assert_eq!(taken(&generated), format!("{laid_out}\n"));
    // What somebody wrote stays, and says how to go on.
    let header = format!("// Mine: {{}}\n{{\"managed\": {{{url}}}}} // end\n");
    assert_eq!(
        taken(&header),
        format!("// Mine: {{}}\n{laid_out} // end\n")
    );
    let noted = format!("{{\n    \"managed\": {{{url}}},\n    // Keep.\n}}\n");
    let kept = taken(&noted);
    assert!(kept.contains("    // Keep.\n"), "{kept}");
    assert!(kept.contains("\n    \"nodes\": ["), "{kept}");
}

#[test]
fn subscription_and_managed_operations_validate_the_final_configuration() {
    let initial = parse_config(
        r#"{"nodes":[{"type":"direct","name":"direct"}],"final":"direct"}"#,
        &Registry,
    )
    .unwrap();
    let patch = |config: &_, text| apply_patch(config, &parse_patch(text).unwrap(), &Registry);

    let with_subscription = patch(&initial, r#"[
        {"op":"upsert", "section":"subscriptions","name":"feed","value":{"type":"local","name":"feed","path":"nodes"}},
        {"op":"upsert", "section":"subscriptions","name":"feed","value":{"type":"local","name":"feed","path":"nodes","process":[{"dedupe":true}]}},
        {"op":"set","section":"final","value":"feed"}
    ]"#).unwrap();
    assert_eq!(with_subscription.subscriptions().len(), 1);
    assert_eq!(
        with_subscription.value()["subscriptions"][0]["process"],
        json!([{"dedupe":true}])
    );
    assert!(
        patch(
            &with_subscription,
            r#"[{"op":"remove", "section":"subscriptions","name":"feed"}]"#
        )
        .is_err()
    );
    assert!(
        patch(
            &initial,
            r#"[{"op":"set_managed","value":{"url":"https://example.test/profile"}}]"#
        )
        .is_err()
    );

    let managed = patch(
        &with_subscription,
        r#"[
        {"op":"set_managed","value":{"url":"https://example.test/profile"},"replace_sections":true}
    ]"#,
    )
    .unwrap();
    assert!(managed.managed().is_some());
    assert!(managed.subscriptions().is_empty());
    let local = patch(
        &managed,
        r#"[
        {"op":"remove_managed"},
        {"op":"upsert","section":"nodes","name":"direct","value":{"type":"direct","name":"direct"}},
        {"op":"set","section":"final","value":"direct"}
    ]"#,
    )
    .unwrap();
    assert_eq!(local.value(), initial.value());

    let error = parse_patch(
        r#"[
        {"op":"upsert", "section":"subscriptions","name":"feed","value":{"name":"other"}}
    ]"#,
    )
    .unwrap_err();
    assert_eq!(error[0].path, "/0/value/name");
}

#[test]
fn source_patches_restore_redacted_urls_from_the_addressed_section() {
    use rivulet_config::control::{hide_query, restore_ops};

    let original = "https://example.test/config?token=example";
    let masked = hide_query(original);
    let source = json!({
        "managed": {"url": original},
        "subscriptions": [{"type":"remote","name":"feed","url":original}],
        "rule_sets":[{"type":"remote","name":"feed","url":"https://example.test/config?token=other"}],
    });
    let mut ops = parse_patch(&json!([
        {"op":"upsert", "section":"subscriptions","name":"feed","value":{"type":"remote","name":"feed","url":masked}},
        {"op":"set_managed","value":{"url":masked}},
    ]).to_string()).unwrap();
    restore_ops(&mut ops, &[&source]);
    let ops = serde_json::to_value(ops).unwrap();
    assert_eq!(ops[0]["value"]["url"], original);
    assert_eq!(ops[1]["value"]["url"], original);
}

#[test]
fn a_rename_keeps_an_endpoints_identity() {
    let rename = |old: &rivulet_config::Config, name: &str, to: &str| {
        let ops = parse_patch(
            &json!([{"op": "rename", "section": "endpoints", "name": name, "to": to}]).to_string(),
        )
        .unwrap();
        apply_patch(old, &ops, &Registry)
    };
    let profile = json!({
        "endpoints": [{"type": "test-endpoint", "name": "home"}],
        "rules": [{"inbound": ["home"], "to": "home"}],
        "final": "direct",
    });
    let device = json!({"endpoints": {"home": {"hostname": "k"}, "old": {"hostname": "o"}}});
    let parse = |profile: &Value| {
        rivulet_config::parse_config_with_device(
            &profile.to_string(),
            &device.to_string(),
            &Registry,
        )
        .unwrap()
    };
    let before = parse(&profile);
    let after = rename(&before, "home", "lab").unwrap();
    assert_eq!(after.value()["endpoints"][0]["name"], "lab");
    assert_eq!(
        after.value()["rules"][0],
        json!({"inbound": ["lab"], "to": "lab"})
    );
    assert_eq!(after.device()["endpoints"]["lab"], json!({"hostname": "k"}));
    // Back again: this device still knows it under that name.
    let back = rename(&after, "lab", "home").unwrap();
    assert_eq!(back.value(), before.value());
    // Another identity is never overwritten.
    let errors = rename(&before, "home", "old").unwrap_err();
    assert_eq!(errors[0].path, "/0/to", "{errors:?}");
}

#[test]
fn a_setting_of_the_device_in_a_shared_configuration_says_where_it_goes() {
    let profile = json!({
        "endpoints": [{"type": "tailscale", "name": "ts", "exit_node": "office"}],
        "final": "direct",
    });
    let errors = rivulet_config::parse_config_with_device(&profile.to_string(), "{}", &Registry)
        .unwrap_err();
    let error = errors
        .iter()
        .find(|e| e.path == "/endpoints/0/exit_node")
        .unwrap_or_else(|| panic!("{errors:?}"));
    assert!(
        error
            .message
            .contains(r#"{"endpoints": {"ts": {"exit_node": …}}} in the device settings"#),
        "{error:?}"
    );
}

/// DNS servers wired so that ordinary names could never resolve are reported.
#[test]
fn dns_that_cannot_answer_is_an_error() {
    let errors = |dns: Value| {
        let text = json!({"nodes": [{"type": "direct", "name": "a"}], "final": "a", "dns": dns});
        match parse_config(&text.to_string(), &Registry) {
            Ok(_) => Vec::new(),
            Err(errors) => errors.into_iter().map(|e| e.path).collect::<Vec<_>>(),
        }
    };
    let (real, fake, ts) = (
        json!({"name": "r", "type": "system"}),
        json!({"name": "f", "type": "fakeip"}),
        json!({"name": "t", "type": "tailscale"}),
    );
    assert_eq!(
        errors(json!({"servers": [ts], "final": "t"})),
        ["/dns/final"]
    );
    assert_eq!(errors(json!({"servers": [real]})), ["/dns/final"]);
    assert_eq!(
        errors(json!({
            "servers": [real, fake, {"name": "g", "type": "group", "servers": ["r", "f"]}],
            "final": "g",
        })),
        ["/dns/servers/2/servers/1"]
    );
    let mut upstream = ts.clone();
    upstream["accept_default_resolvers"] = json!(true);
    for dns in [
        json!({}),
        json!({"strategy": "ipv4_only"}),
        json!({"servers": [fake], "final": "f"}),
        json!({"servers": [upstream], "final": "t"}),
        json!({"servers": [ts, real], "rules": [{"query_type": "A", "server": "r"}], "final": "t"}),
    ] {
        assert!(errors(dns.clone()).is_empty(), "{dns}");
    }
}

#[test]
fn managed_native_rejects_unknown_sections_before_extracting_routes() {
    for text in [
        r#"{"final":"direct","format_version":2}"#,
        r#"{"nodes":[],"future":true,"final":"direct"}"#,
        r#"{"$schema":"rivulet","route":{"final":"direct"},"future":{}}"#,
    ] {
        assert!(matches!(
            rivulet_config::managed::convert(text, "{}", &Registry),
            Err(rivulet_config::import::ContentError::Invalid(_))
        ));
    }
}
