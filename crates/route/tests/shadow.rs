//! Shadowed-rule detection, rule-set item counts and rule-set lookup.
use rivulet_config::{FactoryLookup, parse_config, rules::RuleSetFormat};
use rivulet_core::{
    component::{ComponentKind, SettingsFactory},
    tag::Tag,
};
use rivulet_route::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;

struct Registry;
impl FactoryLookup for Registry {
    fn lookup(&self, _: ComponentKind, _: &str) -> Option<&dyn SettingsFactory> {
        None
    }
}

fn source(rules: Value) -> RuleSet {
    RuleSet::parse(
        RuleSetFormat::Json,
        json!({"version": 3, "rules": rules}).to_string().as_bytes(),
    )
    .unwrap()
}

/// `(rule, by)` pairs for route rules, with rule sets `a` and `b`.
fn found(rules: Value, a: Option<RuleSet>, b: Option<RuleSet>) -> Vec<(usize, usize)> {
    let config = parse_config(
        &json!({
            "nodes": [{"type": "direct", "name": "d"}],
            "final": "d", "rules": rules, "rule_sets": [
                {"name": "a", "format": "source", "path": "a.json"},
                {"name": "b", "format": "source", "path": "b.json"},
            ],
        })
        .to_string(),
        &Registry,
    )
    .unwrap();
    let mut sets = BTreeMap::new();
    for (tag, set) in [("a", a), ("b", b)] {
        if let Some(set) = set {
            sets.insert(Tag::new(tag).unwrap(), set);
        }
    }
    shadowed(&config.route().policy, &sets)
        .into_iter()
        .map(|s| (s.rule, s.by))
        .collect()
}
fn rules(rules: Value) -> Vec<(usize, usize)> {
    found(rules, None, None)
}

#[test]
fn a_longer_suffix_is_shadowed_by_a_shorter_one() {
    assert_eq!(
        rules(json!([
            {"domain_suffix": ["example.com"], "to": "d"},
            {"domain_suffix": ["www.example.com"], "to": "d"},
            {"domain": ["a.example.com"], "to": "d"},
            {"domain_suffix": [".example.com"], "to": "d"},
        ])),
        [(1, 0), (2, 0), (3, 0)]
    );
    // Label boundaries: `badexample.com` is not under `example.com`.
    assert!(
        rules(json!([
            {"domain_suffix": ["example.com"], "to": "d"},
            {"domain_suffix": ["badexample.com"], "to": "d"},
        ]))
        .is_empty()
    );
}

/// Some providers write a rule for every name.
#[test]
fn many_rules_of_one_name_each_are_compared_in_no_time() {
    let mut list: Vec<Value> = (0..100_000)
        .map(|i| json!({"domain_suffix": format!("site{i}.example"), "to": "d"}))
        .collect();
    list[70_000] = json!({"domain": ["a.site7.example", "site9.example"], "to": "d"});
    list[80_000] = json!({"domain": "a.site7.example", "network": "tcp", "to": "d"});
    list[90_000] = json!({"domain_suffix": "site5.example", "to": "d"});
    assert_eq!(rules(Value::Array(list)), [(80_000, 7), (90_000, 5)]);
}

#[test]
fn a_subset_of_conditions_is_shadowed() {
    assert_eq!(
        rules(json!([
            {"network": ["tcp", "udp"], "port_range": ["400:500"], "to": "d"},
            {"network": "tcp", "port": [443, 450], "domain_suffix": "x.test", "to": "d"},
            {"ip_cidr": ["10.0.0.0/8", "11.0.0.0/8"], "to": "d"},
            {"ip_cidr": ["10.1.0.0/16", "11.255.0.0/16"], "to": "d"},
            {"ip_cidr": ["10.255.0.0/16", "12.0.0.0/16"], "to": "d"},
        ])),
        [(1, 0), (3, 2)]
    );
    assert_eq!(
        rules(json!([
            {"mode": ["global", "work"], "to": "d"},
            {"all": [{"mode": "work"}, {"port": 80}], "to": "d"},
            {"any": [{"mode": "global"}, {"mode": "work"}], "to": "d"},
            {"any": [{"mode": "global"}, {"port": 80}], "to": "d"},
        ])),
        [(1, 0), (2, 0)]
    );
}

#[test]
fn what_is_not_certain_is_not_reported() {
    assert!(
        rules(json!([
            // Different fields.
            {"domain_suffix": "example.com", "to": "d"},
            {"ip_cidr": "10.0.0.0/8", "to": "d"},
            // A conjunction is narrower than its parts, not wider.
            {"domain_suffix": "a.test", "network": "tcp", "to": "d"},
            {"domain_suffix": "a.test", "to": "d"},
            // Keywords and regular expressions are not compared with domains.
            {"domain_regex": "^www\\.", "to": "d"},
            {"domain": "www.b.test", "to": "d"},
            // A later rule that resolves can match a domain target an earlier
            // IP rule without `resolve` never sees.
            {"ip_cidr": "192.0.2.0/24", "to": "d"},
            {"ip_cidr": "192.0.2.0/25", "resolve": true, "to": "d"},
            // Negations only by the contrapositive.
            {"not": {"domain_suffix": "c.test"}, "to": "d"},
            {"domain_suffix": "d.test", "to": "d"},
        ]))
        .is_empty()
    );
    // A disabled rule shadows nothing and is not reported.
    assert!(
        rules(json!([
            {"domain_suffix": "example.com", "disabled": true, "to": "d"},
            {"domain_suffix": "www.example.com", "to": "d"},
            {"domain_suffix": "example.com", "to": "d"},
            {"domain_suffix": "a.example.com", "disabled": true, "to": "d"},
        ]))
        .is_empty()
    );
    // Rules after an unconditional rule are the compiler's warning.
    assert!(rules(json!([{"to": "d"}, {"port": 1, "to": "d"}])).is_empty());
    // Resolving on the earlier side is fine.
    assert_eq!(
        rules(json!([
            {"ip_cidr": "192.0.2.0/24", "resolve": true, "to": "d"},
            {"ip_cidr": "192.0.2.0/25", "to": "d"},
        ])),
        [(1, 0)]
    );
    // The contrapositive of negations.
    assert_eq!(
        rules(json!([
            {"not": {"domain_suffix": "www.e.test"}, "to": "d"},
            {"not": {"domain_suffix": "e.test"}, "to": "d"},
        ])),
        [(1, 0)]
    );
}

#[test]
fn rule_set_contents_take_part() {
    let a = source(json!([
        {"domain_suffix": ["google.com", "youtube.com"]},
        {"ip_cidr": ["8.8.8.0/24"]},
    ]));
    let b = source(json!([{"domain": ["www.google.com"]}, {"domain_suffix": [".youtube.com"]}]));
    assert_eq!(
        found(
            json!([
                {"rule_set": "a", "to": "d"},
                {"domain_suffix": ["mail.google.com"], "to": "d"},
                {"ip_cidr": "8.8.8.8", "to": "d"},
                {"rule_set": "b", "to": "d"},
                {"domain_suffix": "example.com", "to": "d"},
            ]),
            Some(a),
            Some(b),
        ),
        [(1, 0), (2, 0), (3, 0)]
    );
    // An entry with another condition only holds with it.
    let a = source(json!([{"domain_suffix": ["google.com"], "port": [443]}]));
    assert!(
        found(
            json!([
                {"rule_set": "a", "to": "d"},
                {"domain_suffix": ["mail.google.com"], "to": "d"},
            ]),
            Some(a),
            None,
        )
        .is_empty()
    );
    // A rule set that is not loaded (a remote one without a cache) is
    // unknown, not empty: it neither shadows nor is shadowed.
    assert_eq!(
        found(
            json!([
                {"domain_suffix": "com", "to": "d"},
                {"rule_set": "a", "to": "d"},
                {"rule_set": "b", "to": "d"},
                {"domain_suffix": "x.com", "to": "d"},
            ]),
            None,
            Some(RuleSet::empty()),
        ),
        [(3, 0)]
    );
}

#[test]
fn rule_set_items_and_lookup() {
    let set = source(json!([
        {"domain": ["exact.test"], "domain_suffix": ["google.com", ".youtube.com"]},
        {"domain_keyword": ["ads"], "domain_regex": ["^track[0-9]+\\."]},
        {"ip_cidr": ["10.0.0.0/8", "192.0.2.1"], "port": [443]},
        {"source_ip_cidr": ["172.16.0.0/12"]},
        {"type": "logical", "mode": "and", "rules": [
            {"domain_suffix": ["inner.test"]}, {"domain_suffix": ["x.inner.test"], "invert": true}
        ]},
    ]));
    assert_eq!(
        set.items(),
        RuleSetItems {
            rules: 5,
            domain: 1,
            domain_suffix: 4,
            domain_keyword: 1,
            domain_regex: 1,
            ip_cidr: 2,
            source_ip_cidr: 1,
        }
    );
    let hit = |entry, field, value: &str, other_conditions| EntryHit {
        entry,
        line: None,
        field,
        value: value.into(),
        other_conditions,
    };
    assert_eq!(
        set.lookup("mail.google.com"),
        [hit(0, "domain_suffix", "google.com", false)]
    );
    assert_eq!(
        set.lookup("Google.com."),
        [hit(0, "domain_suffix", "google.com", false)]
    );
    assert!(set.lookup("youtube.com").is_empty());
    assert_eq!(
        set.lookup("m.youtube.com"),
        [hit(0, "domain_suffix", ".youtube.com", false)]
    );
    assert_eq!(
        set.lookup("track12.ads.test"),
        [
            hit(1, "domain_keyword", "ads", false),
            hit(1, "domain_regex", "^track[0-9]+\\.", false)
        ]
    );
    assert_eq!(
        set.lookup("10.1.2.3"),
        [hit(2, "ip_cidr", "10.0.0.0/8", true)]
    );
    assert_eq!(
        set.lookup("192.0.2.1"),
        [hit(2, "ip_cidr", "192.0.2.1/32", true)]
    );
    assert!(set.lookup("172.16.0.1").is_empty());
    // A value under an inversion does not count.
    assert_eq!(
        set.lookup("a.inner.test"),
        [hit(4, "domain_suffix", "inner.test", true)]
    );
}

#[test]
fn binary_rule_sets_count_and_look_up_like_their_source() {
    let srs = RuleSet::parse(RuleSetFormat::Srs, include_bytes!("fixtures/headless.srs")).unwrap();
    let json = RuleSet::parse(
        RuleSetFormat::Json,
        include_bytes!("fixtures/headless.json"),
    )
    .unwrap();
    assert_eq!(srs.items(), json.items());
    for target in [
        "a.unit.example",
        "x.child.example",
        "192.0.2.70",
        "r7.example",
    ] {
        assert_eq!(srs.lookup(target), json.lookup(target), "{target}");
        assert!(!srs.lookup(target).is_empty(), "{target}");
    }
}

#[test]
fn only_rules_eligible_for_the_same_local_targets_can_shadow() {
    let a = source(json!([{"ip_cidr":"192.168.0.0/16"},{"domain_suffix":"lan"}]));
    assert_eq!(
        found(
            json!([
                {"network":"udp","to":"d"},
                {"rule_set":"a","to":"direct"},
                {"ip_cidr":"192.168.1.0/24","network":"udp","action":"reject"},
                {"domain":"nas.lan","network":"udp","action":"reject"},
                {"ip_cidr":"192.168.1.1","network":"udp","port":22,"to":"d"},
                {"domain":"www.example.org","network":"udp","to":"d"},
                {"rule_set":"a","to":"block"},
                {"domain":"other.lan","action":"reject"}
            ]),
            Some(a),
            None
        ),
        [(4, 2), (5, 0), (7, 6)]
    );
}

#[test]
fn a_mixed_sets_port_entry_cannot_shadow_another_sets_local_destination() {
    let a = source(json!([{"ip_cidr":"10.0.0.0/8"},{"port":80}]));
    let b = source(json!([{"ip_cidr":"192.168.1.0/24","port":80}]));
    assert!(
        found(
            json!([
                {"rule_set":"a","action":"reject"},
                {"rule_set":"b","action":"reject"}
            ]),
            Some(a),
            Some(b)
        )
        .is_empty()
    );
}
