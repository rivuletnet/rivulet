//! Structural edits of configuration source keep comments, blank lines, key
//! order and trailing commas.
use rivulet_config::{FactoryLookup, edit_source, parse_config, parse_patch};
use rivulet_core::component::{
    Capabilities, ComponentKind, ComponentRef, SettingsError, SettingsFactory, UdpSupport,
    ValidatedSettings,
};
use serde_json::Value;

/// Accepts every protocol; `via` in its settings names another outbound.
struct Registry;
impl FactoryLookup for Registry {
    fn lookup(&self, _: ComponentKind, _: &str) -> Option<&dyn SettingsFactory> {
        Some(self)
    }
}
impl SettingsFactory for Registry {
    fn type_name(&self) -> &'static str {
        "test"
    }
    fn validate(&self, v: &Value) -> Result<ValidatedSettings, Vec<SettingsError>> {
        Ok(Box::new(v.clone()))
    }
    fn capabilities(&self, _: &ValidatedSettings) -> Capabilities {
        Capabilities {
            tcp: true,
            udp: UdpSupport::None,
            multiplexed: false,
            requires_privilege: false,
        }
    }
    fn references(&self, settings: &ValidatedSettings) -> Vec<ComponentRef> {
        let settings = settings.downcast_ref::<Value>().unwrap();
        settings["via"]
            .as_str()
            .map(|via| ComponentRef {
                kind: ComponentKind::Outbound,
                tag: rivulet_core::tag::Tag::new(via).unwrap(),
                path: "/via".into(),
            })
            .into_iter()
            .collect()
    }
}

fn edit(text: &str, patch: &str) -> String {
    let ops = parse_patch(patch).expect("valid patch");
    edit_source(text, &ops, &Registry).expect("editable source")
}

const SOURCE: &str = r#"{
  // Local endpoint.
  "endpoints": [
    {"type": "test-endpoint", "name": "in", "listen": "127.0.0.1", "listen_port": 7890}, // same line
  ],

  /* Exits. */
  "nodes": [
    {
      "type": "direct", // the plain exit
      "name": "a",
      "zeta": 1,
      "alpha": 2,
    },

    // Second exit.
    {
      "type": "direct",
      "name": "b",
    },
  ],
  "rules": [
      // ads
      {"domain_suffix": ["ads.example"], "action": "reject"},
      // video
      {"domain_suffix": ["video.example"], "to": "b"},
    ],
  "final": "a", // fallback
}
"#;

#[test]
fn a_modified_component_keeps_its_comments_and_key_order() {
    let out = edit(
        SOURCE,
        r#"[{"op": "upsert", "section": "nodes", "name": "a",
             "value": {"type": "direct", "name": "a", "zeta": 1, "alpha": 3, "beta": "b"}}]"#,
    );
    let expected = SOURCE.replace(r#""alpha": 2,"#, "\"alpha\": 3,\n      \"beta\": \"b\",");
    assert_eq!(out, expected);
}

#[test]
fn removing_a_component_leaves_everything_else() {
    let out = edit(
        SOURCE,
        r#"[{"op": "remove", "section": "nodes", "name": "b"}]"#,
    );
    assert!(!out.contains(r#""name": "b""#), "{out}");
    for kept in [
        "// Local endpoint.",
        "// same line",
        "/* Exits. */",
        "// the plain exit",
        "// ads",
        "// fallback",
        "\"zeta\": 1,\n      \"alpha\": 2,",
    ] {
        assert!(out.contains(kept), "lost {kept:?}:\n{out}");
    }
    // The blank line between the two top-level sections stays.
    assert!(out.contains("],\n\n  /* Exits. */"), "{out}");
    // The last remaining element keeps its trailing comma.
    assert!(out.contains("      \"alpha\": 2,\n    },\n"), "{out}");
}

#[test]
fn a_new_component_follows_the_file_style() {
    let out = edit(
        SOURCE,
        r#"[{"op": "upsert", "section": "nodes", "name": "c",
             "value": {"name": "c", "type": "socks", "detour": "b"}}]"#,
    );
    let expected = SOURCE.replace(
        "      \"name\": \"b\",\n    },\n  ],",
        "      \"name\": \"b\",\n    },\n    {\n      \"name\": \"c\",\n      \"type\": \"socks\",\n      \"detour\": \"b\",\n    },\n  ],",
    );
    assert_eq!(out, expected);
}

#[test]
fn new_values_match_their_neighbours_without_trailing_commas() {
    let text = "{\n  \"nodes\": [\n    {\"type\": \"direct\", \"name\": \"a\"}\n  ]\n}\n";
    let out = edit(
        text,
        r#"[{"op": "upsert", "section": "nodes", "name": "b", "value": {"type": "block", "name": "b"}}]"#,
    );
    assert_eq!(
        out,
        "{\n  \"nodes\": [\n    {\"type\": \"direct\", \"name\": \"a\"},\n    {\"name\": \"b\", \"type\": \"block\"}\n  ]\n}\n"
    );
}

#[test]
fn a_section_set_keeps_the_comments_of_unchanged_rules() {
    let out = edit(
        SOURCE,
        r#"[{"op": "set", "section": "rules", "value": [
                {"domain_suffix": ["new.example"], "to": "a"},
                {"domain_suffix": ["ads.example"], "action": "reject"},
                {"domain_suffix": ["video.example", "tv.example"], "to": "b"}
            ]}, {"op": "set", "section": "final", "value": "b"}]"#,
    );
    assert!(
        out.contains(
            "      // ads\n      {\"domain_suffix\": [\"ads.example\"], \"action\": \"reject\"},"
        ),
        "{out}"
    );
    assert!(out.contains("// video"), "{out}");
    assert!(out.contains(r#"["video.example", "tv.example"]"#), "{out}");
    assert!(out.contains(r#""final": "b", // fallback"#), "{out}");
    let new = out.find("new.example").unwrap();
    assert!(new < out.find("// ads").unwrap(), "{out}");
}

#[test]
fn missing_groups_are_created() {
    let text = "{\n  // only a route\n  \"final\": \"a\"\n}\n";
    let out = edit(
        text,
        r#"[
            {"op": "upsert", "section": "nodes", "name": "a", "value": {"type": "direct", "name": "a"}},
            {"op": "upsert", "section": "dns.servers", "name": "d", "value": {"type": "udp", "name": "d", "server": "192.0.2.53"}}
        ]"#,
    );
    let value: serde_json::Value =
        serde_json::from_str(&out.replace("// only a route", "")).unwrap();
    assert_eq!(value["nodes"][0]["name"], "a");
    assert_eq!(value["dns"]["servers"][0]["server"], "192.0.2.53");
    assert!(out.starts_with("{\n  // only a route\n"), "{out}");
}

#[test]
fn operations_apply_in_order() {
    let out = edit(
        SOURCE,
        r#"[
            {"op": "upsert", "section": "nodes", "name": "c", "value": {"type": "block", "name": "c"}},
            {"op": "remove", "section": "nodes", "name": "c"},
            {"op": "remove", "section": "endpoints", "name": "missing"}
        ]"#,
    );
    assert_eq!(out, SOURCE);
}

#[test]
fn strings_and_numbers_round_trip() {
    let out = edit(
        SOURCE,
        r#"[{"op": "upsert", "section": "endpoints", "name": "in",
             "value": {"type": "test-endpoint", "name": "in", "listen": "127.0.0.1", "listen_port": 7891,
                       "users": [{"username": "u\"1", "password": "p\\wé"}]}}]"#,
    );
    assert!(out.contains(r#""listen_port": 7891"#), "{out}");
    assert!(out.contains(r#""username": "u\"1""#), "{out}");
    assert!(out.contains("// same line"), "{out}");
}

#[test]
fn uneditable_source_is_located() {
    let text = "{\n  \"nodes\": {}\n}";
    let ops = parse_patch(r#"[{"op": "remove", "section": "nodes", "name": "a"}]"#).unwrap();
    let errors = edit_source(text, &ops, &Registry).unwrap_err();
    assert_eq!(errors[0].path, "/nodes");
    assert_eq!(errors[0].line, 2);
    let errors = edit_source("{,}", &ops, &Registry).unwrap_err();
    assert_eq!(errors[0].line, 1);
}

#[test]
fn new_content_in_a_one_line_container_stays_on_one_line() {
    let text = "{\"rules\": [], \"final\": \"a\"}\n";
    let out = edit(
        text,
        r#"[{"op": "set", "section": "rules", "value": [{"port": [80], "to": "a"}]}]"#,
    );
    assert_eq!(
        out,
        "{\"rules\": [{\"port\": [80], \"to\": \"a\"}], \"final\": \"a\"}\n"
    );
    // A scalar replaced by a container next to one-line values.
    let text = "{\n  \"endpoints\": [\n    {\"type\": \"test-endpoint\", \"name\": \"in\", \"users\": null},\n  ],\n}\n";
    let out = edit(
        text,
        r#"[{"op": "upsert", "section": "endpoints", "name": "in",
             "value": {"type": "test-endpoint", "name": "in", "users": [{"username": "u", "password": "p"}]}}]"#,
    );
    assert!(
        out.contains(
            r#"{"type": "test-endpoint", "name": "in", "users": [{"password": "p", "username": "u"}]},"#
        ),
        "{out}"
    );
}

#[test]
fn padded_braces_are_followed() {
    let text = r#"{
  "nodes": [
    { "type": "direct", "name": "direct" },
    { "type": "block", "name": "block" }
  ],
  "final": "direct",
  "rules": [{ "action": "reject" }]
}
"#;
    let out = edit(
        text,
        r#"[
            {"op": "upsert", "section": "nodes", "name": "b", "value": {"type": "direct", "name": "b"}},
            {"op": "set", "section": "rules", "value": [{"action":"reject"}, {"to": "b", "port": [80]}]}
        ]"#,
    );
    assert!(
        out.contains("    { \"type\": \"block\", \"name\": \"block\" },\n    { \"name\": \"b\", \"type\": \"direct\" }\n  ],"),
        "{out}"
    );
    assert!(out.contains(r#"{ "port": [80], "to": "b" }"#), "{out}");
}

#[test]
fn comments_above_a_removed_item_go_with_it() {
    let text = r#"{
  "endpoints": [
    { "type": "test-endpoint", "name": "a", "listen": "127.0.0.1" }, // about a
    // About b,
    /* on two comments. */
    { "type": "test-endpoint", "name": "b", "listen": "127.0.0.1" },
    // About c.
    { "type": "test-endpoint", "name": "c", "listen": "127.0.0.1" }
  ],
  // The fallback.
  "final": "x",
  "rules": []
}
"#;
    let out = edit(
        text,
        r#"[
            {"op": "remove", "section": "endpoints", "name": "b"},
            {"op": "remove_section", "section": "final"}
        ]"#,
    );
    assert_eq!(
        out,
        r#"{
  "endpoints": [
    { "type": "test-endpoint", "name": "a", "listen": "127.0.0.1" }, // about a
    // About c.
    { "type": "test-endpoint", "name": "c", "listen": "127.0.0.1" }
  ],
  "rules": []
}
"#
    );
    let out = edit(
        text,
        r#"[{"op": "remove", "section": "endpoints", "name": "c"}]"#,
    );
    assert!(
        out.contains("// about a\n    // About b,") && !out.contains("About c"),
        "{out}"
    );
    assert!(
        out.contains("\"name\": \"b\", \"listen\": \"127.0.0.1\" }\n  ],"),
        "{out}"
    );
}

#[test]
fn rule_operations_edit_only_that_rule() {
    let out = edit(
        SOURCE,
        r#"[{"op": "insert_rule", "section": "rules", "before": 0,
             "value": {"domain_suffix": ["first.example"], "to": "a"}}]"#,
    );
    let first = out.find("first.example").unwrap();
    assert!(first < out.find("// ads").unwrap(), "{out}");
    assert!(
        out.contains("      // ads\n      {\"domain_suffix\": [\"ads.example\"]"),
        "{out}"
    );
    assert!(
        out.contains("// video") && out.contains("// fallback"),
        "{out}"
    );

    let out = edit(
        SOURCE,
        r#"[{"op": "replace_rule", "section": "rules", "rule": 1,
             "value": {"domain_suffix": ["video.example", "tv.example"], "to": "b"}}]"#,
    );
    assert!(out.contains("      // video\n      {\"domain_suffix\": [\"video.example\", \"tv.example\"], \"to\": \"b\"},"), "{out}");
    assert!(out.contains("// ads"), "{out}");

    let out = edit(
        SOURCE,
        r#"[{"op": "remove_rule", "section": "rules", "rule": 0}]"#,
    );
    assert!(
        !out.contains("ads.example") && !out.contains("// ads"),
        "{out}"
    );
    assert!(out.contains("// video"), "{out}");

    // A file without the section gets one.
    let out = edit(
        "{}",
        r#"[{"op": "insert_rule", "section": "dns.rules", "value": {"server": "local"}}]"#,
    );
    let value: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(value["dns"]["rules"][0]["server"], "local", "{out}");
    // A rule that is not there is located in the file.
    let ops =
        parse_patch(r#"[{"op": "remove_rule", "section": "rules", "rule": "gone"}]"#).unwrap();
    let errors = edit_source(SOURCE, &ops, &Registry).unwrap_err();
    assert_eq!(errors[0].path, "/rules");
    assert!(errors[0].message.contains("no rule named 'gone'"));
}

/// [`edit`] keeping the patch's own key order in new objects.
fn edit_in_order(text: &str, patch: &str) -> String {
    let ops = parse_patch(patch).expect("valid patch");
    rivulet_config::edit_source_ordered(
        text,
        &ops,
        &rivulet_config::patch_key_order(patch),
        &Registry,
    )
    .expect("editable source")
}

#[test]
fn new_objects_keep_the_order_they_were_submitted_in() {
    let patch = r#"[
      {"op": "upsert", "section": "nodes", "name": "n",
       "value": {"name": "n", "type": "naive", "server": "s.example", "username": "u",
                 "password": "p", "tls": {"server_name": "s.example", "enabled": true}}},
      {"op": "insert_rule", "section": "rules", "before": 0,
       "value": {"name": "first", "domain_suffix": ["x.example"], "to": "n"}},
      {"op": "replace_rule", "section": "rules", "rule": 2,
       "value": {"domain_suffix": ["video.example"], "to": "b", "name": "video", "disabled": true}}
    ]"#;
    let out = edit_in_order(SOURCE, patch);
    let at = |needle: &str| {
        out.find(needle)
            .unwrap_or_else(|| panic!("{needle} in {out}"))
    };
    // As submitted, `name` before `type` included.
    assert!(at("\"name\": \"n\"") < at("\"type\": \"naive\""), "{out}");
    assert!(
        at("\"server\": \"s.example\"") < at("\"username\"")
            && at("\"username\"") < at("\"password\""),
        "{out}"
    );
    assert!(at("\"server_name\"") < at("\"enabled\""), "{out}");
    assert!(
        at("\"name\": \"first\"") < at("\"domain_suffix\": [\"x.example\"]"),
        "{out}"
    );
    // Fields added to an existing object come after it, in their order.
    assert!(
        at("\"name\": \"video\"") < at("\"disabled\": true"),
        "{out}"
    );
    assert!(out.contains("// video"), "{out}");
    // Without the order, new objects put `type` and `name` first.
    let sorted = edit(SOURCE, patch);
    assert!(sorted.find("\"name\": \"n\"").unwrap() < sorted.find("\"type\": \"naive\"").unwrap());
}

#[test]
fn new_source_operations_keep_neighbouring_comments_and_key_order() {
    let text = r#"{
  "endpoints": [], // endpoint policies
  "subscriptions": [
    {"name": "keep", /* path stays */ "path": "a", "type": "local"},
    // removed source
    {"name": "drop", "path": "b", "type": "local"},
  ],
  "final": "direct",
}
"#;
    let out = edit(
        text,
        r#"[
        {"op":"upsert", "section":"subscriptions","name":"keep","value":{"type":"local","name":"keep","path":"a","process":[{"dedupe":true}]}},
        {"op":"remove", "section":"subscriptions","name":"drop"}
    ]"#,
    );
    assert!(
        out.contains(
            r#"{"name": "keep", /* path stays */ "path": "a", "type": "local", "process":"#
        ),
        "{out}"
    );
    assert!(!out.contains("removed source"), "{out}");

    let managed = edit(
        &out,
        r#"[{"op":"set_managed","value":{"url":"https://example.test/profile"},"replace_sections":true}]"#,
    );
    assert!(managed.contains("// endpoint policies"), "{managed}");
    assert!(!managed.contains("subscriptions"), "{managed}");
    assert!(!managed.contains("route"), "{managed}");

    let managed = r#"{
  "endpoints": [], // endpoint policies
  "managed": {
    "user_agent": "Test",
    "url": "https://example.test/profile", // provider address
  },
}
"#;
    let changed = edit(
        managed,
        r#"[{"op":"set_managed","value":{"url":"https://example.test/new","user_agent":"Test"}}]"#,
    );
    assert_eq!(changed, managed.replace("/profile", "/new"));
    let removed = edit(&changed, r#"[{"op":"remove_managed"}]"#);
    assert!(removed.contains("// endpoint policies"), "{removed}");
    assert!(!removed.contains("managed"), "{removed}");
}

#[test]
fn removing_a_section_preserves_other_sections_and_is_idempotent() {
    let source = r#"{
  // First section.
  "nodes": [{ "type": "direct", "name": "direct" }], // keep
  // About DNS.
  "dns": {
    // Inside the removed section.
    "strategy": "ipv4_only",
  },
  // About routes.
  "final": "direct",
}
"#;
    let patch = r#"[{"op":"remove_section","section":"dns"}]"#;
    let once = edit(source, patch);
    assert_eq!(
        once,
        r#"{
  // First section.
  "nodes": [{ "type": "direct", "name": "direct" }], // keep
  // About routes.
  "final": "direct",
}
"#
    );
    assert_eq!(edit(&once, patch), once);

    let ops = parse_patch(patch).unwrap();
    let wire = serde_json::to_value(&ops).unwrap();
    assert_eq!(
        wire,
        serde_json::from_str::<serde_json::Value>(patch).unwrap()
    );
    assert!(matches!(
        serde_json::from_value::<Vec<rivulet_config::PatchOp>>(wire)
            .unwrap()
            .as_slice(),
        [rivulet_config::PatchOp::RemoveSection(_)]
    ));
    for invalid in [
        r#"[{"op":"remove_section","section":"outbounds"}]"#,
        r#"[{"op":"remove_section","section":"dns","value":{}}]"#,
        r#"[{"op":"remove_section"}]"#,
    ] {
        assert!(parse_patch(invalid).is_err(), "{invalid}");
    }
}

/// Everything here that names `b`, `s`, `local` or `ads` does so once.
const NAMED: &str = r#"{
  "nodes": [
    // The first.
    {"type": "direct", "name": "a"},
    { "type": "x", "name" : "b", /* mine */ "via": "a" }, // the second
    {"type": "x", "name": "c", "detour": "b"},
  ],
  "endpoints": [{"type": "x", "name": "home"}],
  "groups": [
    {"type": "selector", "name": "s", "members": ["a", "b", // still b
      "c"], "default": "b"},
  ],
  "rule_sets": [
    {"type": "remote", "name": "ads", "url": "https://b/b.json", "download_detour": "b"},
  ],
  "rules": [
    {"name": "b", "domain_suffix": ["b"], "to": "b"},
    {"any": [{"rule_set": ["ads"]}, {"inbound": ["home"]}], "to": "s"},
  ],
  "dns": {
    "servers": [{"type": "x", "name": "local"}, {"type": "x", "name": "b", "detour": "b"}],
    "rules": [{"rule_set": ["ads"], "server": "local"}],
    "final": "b",
  },
  "final": "b",
}
"#;

#[test]
fn a_rename_changes_only_the_name_and_what_refers_to_it() {
    let renamed = |section: &str, name: &str, to: &str| {
        edit(
            NAMED,
            &serde_json::json!([{"op": "rename", "section": section, "name": name, "to": to}])
                .to_string(),
        )
    };
    let expect = |changes: &[(&str, &str)]| {
        changes.iter().fold(NAMED.to_owned(), |text, (old, new)| {
            assert_eq!(text.matches(old).count(), 1, "{old}");
            text.replace(old, new)
        })
    };
    // Not the rule, the DNS server, the domain or the address of that name.
    assert_eq!(
        renamed("nodes", "b", "b \"2\""),
        expect(&[
            (r#""name" : "b""#, r#""name" : "b \"2\"""#),
            (
                r#""name": "c", "detour": "b""#,
                r#""name": "c", "detour": "b \"2\"""#
            ),
            (r#""b", // still"#, r#""b \"2\"", // still"#),
            (r#""default": "b""#, r#""default": "b \"2\"""#),
            (
                r#""download_detour": "b""#,
                r#""download_detour": "b \"2\"""#
            ),
            (r#"["b"], "to": "b""#, r#"["b"], "to": "b \"2\"""#),
            (
                r#""name": "b", "detour": "b""#,
                r#""name": "b", "detour": "b \"2\"""#
            ),
            (
                "  \"final\": \"b\",\n}\n",
                "  \"final\": \"b \\\"2\\\"\",\n}\n"
            ),
        ])
    );
    assert_eq!(
        renamed("groups", "s", "t"),
        expect(&[
            (r#""name": "s""#, r#""name": "t""#),
            (r#""to": "s""#, r#""to": "t""#)
        ])
    );
    assert_eq!(
        renamed("endpoints", "home", "lab"),
        expect(&[
            (r#""name": "home""#, r#""name": "lab""#),
            (r#"["home"]"#, r#"["lab"]"#)
        ])
    );
    assert_eq!(
        renamed("dns.servers", "b", "remote"),
        expect(&[
            (r#""name": "b", "detour""#, r#""name": "remote", "detour""#),
            ("    \"final\": \"b\"", "    \"final\": \"remote\""),
        ])
    );
    assert_eq!(
        renamed("rule_sets", "ads", "trackers"),
        NAMED.replace("\"ads\"", "\"trackers\"")
    );
    // A protocol's own reference.
    assert_eq!(
        renamed("nodes", "a", "z"),
        expect(&[
            (r#""direct", "name": "a""#, r#""direct", "name": "z""#),
            (r#""via": "a""#, r#""via": "z""#),
            (r#"["a""#, r#"["z""#),
        ])
    );
    assert_eq!(renamed("nodes", "a", "a"), NAMED);
}

#[test]
fn a_refused_rename_says_where() {
    let refused = |section: &str, name: &str, to: &str| {
        let ops = parse_patch(
            &serde_json::json!([{"op": "rename", "section": section, "name": name, "to": to}])
                .to_string(),
        )
        .unwrap();
        edit_source(NAMED, &ops, &Registry).unwrap_err().remove(0)
    };
    // Nodes, groups, endpoints and subscriptions share their names.
    let taken = refused("nodes", "b", "s");
    assert_eq!((taken.path.as_str(), taken.line), ("/groups/0/name", 10));
    assert_eq!(taken.message, "the name 's' is already used by /groups/0");
    assert_eq!(refused("groups", "s", "home").path, "/endpoints/0/name");
    assert_eq!(refused("nodes", "b", "direct").path, "/nodes/1/name");
    assert_eq!(refused("nodes", "gone", "x").path, "/nodes");
    assert_eq!(
        refused("dns.servers", "b", "local").path,
        "/dns/servers/0/name"
    );
    for to in ["", "a\nb"] {
        let patch =
            serde_json::json!([{"op": "rename", "section": "nodes", "name": "b", "to": to}]);
        let errors = parse_patch(&patch.to_string()).unwrap_err();
        assert_eq!(errors[0].path, "/0/to", "{errors:?}");
    }
}

/// Both places want the name; which one lacks it, and the name to write.
#[test]
fn an_upsert_says_where_its_name_is_missing() {
    for (patch, path, message) in [
        (
            r#"[{"op": "upsert", "section": "nodes", "value": {"name": "a"}}]"#,
            "/0",
            r#"expected "name": "a" here as well as in "value""#,
        ),
        (
            r#"[{"op": "upsert", "section": "nodes", "name": "a", "value": {}}]"#,
            "/0/value/name",
            r#"expected the operation's name: "name": "a""#,
        ),
        (
            r#"[{"op": "remove", "section": "nodes"}]"#,
            "/0/name",
            "missing, expected a string",
        ),
    ] {
        let errors = parse_patch(patch).unwrap_err();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(
            (errors[0].path.as_str(), errors[0].message.as_str()),
            (path, message)
        );
    }
}

/// What the clients make of deleting something (`apps/cases/removals.json`) can be written, and
/// what they say has to be changed first cannot.
#[test]
fn what_is_left_after_a_client_deletes_something_is_valid() {
    let path = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("../../apps/cases/removals.json");
    let file: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let cases = file["cases"].as_array().unwrap();
    assert!(!cases.is_empty());
    for case in cases {
        let config = serde_json::to_string_pretty(&case["config"]).unwrap();
        parse_config(&config, &Registry).unwrap_or_else(|e| panic!("{}: {e:?}", case["name"]));
        let ops = parse_patch(&case["ops"].to_string()).unwrap();
        let left = parse_config(&edit_source(&config, &ops, &Registry).unwrap(), &Registry);
        let free = case["places"].as_array().unwrap().is_empty();
        assert_eq!(left.is_ok(), free, "{}: {left:?}", case["name"]);
    }
}

/// A rule can name as many domains as a list somebody publishes.
#[test]
fn a_change_in_a_long_list_takes_no_table_of_all_pairs() {
    let names = |of: &str, n: usize| (0..n).map(|i| format!("{of}{i}.test")).collect::<Vec<_>>();
    let rule = |domains: &[String]| serde_json::json!({"domain": domains, "to": "a"});
    let source = |domains: &[String]| {
        let config = serde_json::json!({
            "nodes": [{"name": "a", "type": "test"}], "rules": [rule(domains)], "final": "a",
        });
        serde_json::to_string_pretty(&config).unwrap()
    };
    let long = names("a", 50_000);
    let mut changed = long.clone();
    changed.remove(30_000);
    changed.insert(20_000, "new.test".into());
    let (four, other) = (names("a", 4_000), names("b", 4_100));
    let few = names("c", 2);
    let mut one = long.clone();
    one[40_000] = "new.test".into();
    for (old, new) in [
        (&long, &one),
        (&long, &changed),
        (&four, &other),
        (&other, &four),
        (&few, &long),
        (&long, &few),
    ] {
        let patch = serde_json::json!([
            {"op": "replace_rule", "section": "rules", "rule": 0, "value": rule(new)},
        ]);
        let started = std::time::Instant::now();
        let text = edit(&source(old), &patch.to_string());
        let value: Value = serde_json::from_str(&text).unwrap();
        assert!(value["rules"][0] == rule(new));
        let took = started.elapsed();
        assert!(took.as_secs() < 20, "{took:?}");
        println!("{took:?}");
    }
}
