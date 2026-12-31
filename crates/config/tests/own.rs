//! Routing that came from a provider becomes this device's own while its
//! nodes keep coming from there.
use rivulet_config::{
    ComponentSettings, Config, FactoryLookup, import, managed, parse_config, resolve_subscriptions,
    subscriptions::{Import, Process, ProcessStep, SkipReason, parse},
};
use rivulet_core::{component::*, tag::Tag};
use serde_json::{Value, json};
use std::collections::BTreeMap;

struct Registry;
impl FactoryLookup for Registry {
    fn lookup(&self, kind: ComponentKind, name: &str) -> Option<&dyn SettingsFactory> {
        matches!(
            (kind, name),
            (ComponentKind::Outbound, "socks" | "tsubasa")
                | (ComponentKind::DnsServer, "doh" | "udp")
        )
        .then_some(self)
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
    fn references(&self, _: &ValidatedSettings) -> Vec<ComponentRef> {
        Vec::new()
    }
}

fn tag(name: &str) -> Tag {
    Tag::new(name).unwrap()
}

#[test]
fn tsubasa_links_preserve_the_client_network_and_credentials() {
    use base64ct::{Base64, Encoding};
    let text =
        "tsubasa://p%40ss%3A%23%2F%25%2B@Server.example:15300?obfs=tls&ip=10.9.0.0/24#%E5%AE%B6%20A
tsubasa://secret@[2001:db8::1]:80
tsubasa://secret@[2001:db8::1]:80/?transport=udp&fec=0&paths=16&ip=10.9.0.2%2F24
tsubasa://secret@[2001:db8::1]:80?ip=10.9.0.2/24";
    let imported = parse(text, &Registry).unwrap();
    assert_eq!(
        imported,
        parse(&Base64::encode_string(text.as_bytes()), &Registry).unwrap()
    );
    assert!(imported.skipped.is_empty());
    let nodes = &imported.nodes;
    assert_eq!(nodes.len(), 4);
    assert_eq!(nodes[0].name, "家 A");
    assert_eq!(
        nodes[0].outbound,
        json!({
            "type":"tsubasa","server":"server.example","server_port":15300,
            "password":"p@ss:#/%+","address":"10.9.0.0/24","obfs":true,"fec":true,"paths":1
        })
    );
    assert_eq!(
        nodes[1].outbound,
        json!({
            "type":"tsubasa","server":"2001:db8::1","server_port":80,
            "password":"secret","obfs":false,"fec":true,"paths":1
        })
    );
    assert_eq!(nodes[2].outbound["address"], "10.9.0.2/24");
    assert_eq!(nodes[2].outbound["fec"], false);
    assert_eq!(nodes[2].outbound["paths"], 16);
    assert_ne!(nodes[1].fingerprint(), nodes[3].fingerprint());
    assert_ne!(nodes[2].fingerprint(), nodes[3].fingerprint());
    let preview = import::parse(text, &Registry).unwrap();
    assert_eq!(preview.fragment.nodes[0]["address"], "10.9.0.0/24");
    assert_eq!(preview.fragment.nodes[1]["server"], "[2001:db8::1]:80");
    let structured = json!({"outbounds": [nodes[0].outbound]}).to_string();
    assert_eq!(
        parse(&structured, &Registry).unwrap().nodes[0].outbound,
        nodes[0].outbound
    );
}

#[test]
fn tsubasa_dual_stack_links_keep_both_networks_for_deduplication() {
    let imported = parse(
        "tsubasa://end@host:1?ip=10.9.0.0/24,fd09::/64
tsubasa://end@host:1?ip=10.9.0.0%2F24%2Cfd09%3A%3A%2F64
tsubasa://end@host:1?ip=10.9.0.0/24,fd09::2/64",
        &Registry,
    )
    .unwrap();
    let nodes = imported.nodes;
    assert_eq!(nodes.len(), 3);
    assert_eq!(nodes[0].outbound["address"], "10.9.0.0/24,fd09::/64");
    assert_eq!(nodes[2].outbound["address"], "10.9.0.0/24,fd09::2/64");
    assert_eq!(nodes[0].fingerprint(), nodes[1].fingerprint());
    assert_ne!(nodes[0].fingerprint(), nodes[2].fingerprint());
}

#[test]
fn tsubasa_deduplication_distinguishes_handshakes_and_entry_passwords() {
    let text = [
        "",
        "?pq=1&transport=udp",
        "?pq=false",
        "?pq=0",
        "?look=quic",
        "?look=quic&hello=browser&pq=true&sni=www.example.com",
        "?look=quic&sni=site.example",
        "?transport=faketcp&look=tls",
        "?via=relay%2B%26%40",
        "?via=another",
    ]
    .map(|options| format!("tsubasa://end@host:15300{options}"))
    .join("\n");
    let mut imported = parse(&text, &Registry).unwrap();
    assert!(imported.skipped.is_empty(), "{:?}", imported.skipped);
    let nodes = &imported.nodes;
    assert_eq!(nodes[8].outbound["relay_password"], "relay+&@");
    assert_eq!(nodes[8].outbound["password"], "end");
    assert_eq!(nodes[2].outbound["pq"], false);
    assert_eq!(nodes[7].outbound["transport"], "faketcp");
    assert_eq!(nodes[7].outbound["look"], "tls");
    assert_eq!(nodes[0].fingerprint(), nodes[1].fingerprint());
    assert_eq!(nodes[2].fingerprint(), nodes[3].fingerprint());
    assert_eq!(nodes[4].fingerprint(), nodes[5].fingerprint());
    let unique: std::collections::HashSet<_> = nodes.iter().map(|n| n.fingerprint()).collect();
    assert_eq!(unique.len(), 7);
    Process::compile(vec![ProcessStep::Dedupe(true)])
        .unwrap()
        .apply(&mut imported);
    assert_eq!(
        imported
            .nodes
            .iter()
            .map(|n| n.source_index())
            .collect::<Vec<_>>(),
        [1, 3, 5, 7, 8, 9, 10]
    );
}

#[test]
fn tsubasa_streams_distinguishes_tcp_modes_and_normalizes_boolean_spellings() {
    let links = [
        "",
        "?streams=0",
        "?streams=false",
        "?streams=1",
        "?streams=true",
    ]
    .map(|query| format!("tsubasa://end@server.example:15300{query}"))
    .join("\n");
    let mut imported = parse(&links, &Registry).unwrap();
    assert!(imported.skipped.is_empty());
    let nodes = &imported.nodes;
    assert_eq!(nodes[1].outbound["streams"], false);
    assert_eq!(nodes[3].outbound["streams"], true);
    assert!(nodes[0].outbound.get("streams").is_none());
    assert_ne!(nodes[0].fingerprint(), nodes[2].fingerprint());
    assert_eq!(nodes[1].fingerprint(), nodes[2].fingerprint());
    assert_eq!(nodes[3].fingerprint(), nodes[4].fingerprint());
    assert_ne!(nodes[0].fingerprint(), nodes[3].fingerprint());
    Process::compile(vec![ProcessStep::Dedupe(true)])
        .unwrap()
        .apply(&mut imported);
    assert_eq!(imported.nodes.len(), 3);
    assert!(imported.nodes[0].outbound.get("streams").is_none());
    assert_eq!(imported.nodes[1].outbound["streams"], false);
    assert_eq!(imported.nodes[2].outbound["streams"], true);
}

#[test]
fn tsubasa_also_keeps_multiple_entries_in_links_and_structured_sources() {
    let imported = parse(
        "tsubasa://end@host:15300?also=2001:db8::7%2Cforward.example:9000&paths=2
tsubasa://end@host:15300?paths=2",
        &Registry,
    )
    .unwrap();
    assert!(imported.skipped.is_empty());
    let [node, single] = imported.nodes.as_slice() else {
        panic!()
    };
    assert_eq!(
        node.outbound["also"],
        json!(["2001:db8::7", "forward.example:9000"])
    );
    assert_ne!(node.fingerprint(), single.fingerprint());
    let json = json!({"outbounds":[node.outbound]}).to_string();
    let yaml = "proxies:
  - {type: tsubasa, server: host, port: 15300, password: end, paths: 2, also: ['2001:db8::7', 'forward.example:9000']}
  - {type: tsubasa, server: host, port: 15300, password: end, also: []}";
    for input in [&json[..], yaml] {
        let data = parse(input, &Registry).unwrap();
        assert_eq!(data.nodes.len(), 1);
        assert_eq!(data.nodes[0].outbound, node.outbound);
    }
}

#[test]
fn tsubasa_structured_sources_keep_the_relay_and_reject_conflicting_options() {
    let text = "proxies:
  - {type: tsubasa, name: home, server: host, port: 15300, password: end, relay-password: entry, transport: faketcp, look: tls, sni: site.example, streams: true}
  - {type: tsubasa, name: bad, server: host, port: 15300, password: end, relay_password: secret, paths: 2}
  - {type: tsubasa, name: ambiguous, server: host, port: 15300, password: end, relay_password: secret, relay-password: other}
  - {type: tsubasa, name: invalid, server: host, port: 15300, password: end, streams: 1}";
    let imported = parse(text, &Registry).unwrap();
    assert_eq!(imported.nodes.len(), 1);
    assert_eq!(imported.skipped.len(), 3);
    assert!(
        !serde_json::to_string(&imported.skipped)
            .unwrap()
            .contains("secret")
    );
    let outbound = &imported.nodes[0].outbound;
    assert_eq!(outbound["relay_password"], "entry");
    assert_eq!(outbound["sni"], "site.example");
    assert_eq!(outbound["streams"], true);
    let structured =
        json!({"outbounds": [outbound, {"type": "tsubasa", "server": "host", "server_port": 1,
        "password": "end", "look": "quic", "pq": false}]})
        .to_string();
    let parsed = parse(&structured, &Registry).unwrap();
    assert_eq!(parsed.nodes[0].outbound, *outbound);
    assert_eq!(parsed.skipped.len(), 1);
    let profile = import::parse(text, &Registry).unwrap();
    assert_eq!(profile.fragment.nodes[0]["relay_password"], "entry");
    assert_eq!(profile.fragment.nodes[0]["transport"], "faketcp");
}

#[test]
fn tsubasa_cannot_be_carried_by_an_imported_proxy_chain() {
    let text = "proxies:
  - {type: socks5, name: first, server: proxy.example, port: 1080}
  - {type: tsubasa, name: second, server: host, port: 15300, password: end}
proxy-groups:
  - {type: relay, name: chain, proxies: [first, second]}
rules: ['MATCH,chain']";
    let profile = import::parse(text, &Registry).unwrap();
    assert_eq!(profile.fragment.nodes.len(), 2);
    assert!(
        profile
            .fragment
            .nodes
            .iter()
            .all(|n| n.get("detour").is_none())
    );
    assert!(
        profile
            .report
            .items
            .iter()
            .any(|i| i.name.as_deref() == Some("chain") && i.status == import::Status::Skipped)
    );
}

#[test]
fn tsubasa_rejects_unsupported_routes_and_bad_links_without_disclosing_secrets() {
    for option in [
        "transport=faketcp-auto",
        "look=unknown",
        "hello=legacy&look=quic",
        "obfs=quic",
        "ip=fd00::2/64",
        "ip=10.9.0.2/24,fd00::2/64,fd00::3/64",
        "ip=10.9.0.2/24,10.9.0.3/24",
        "secret-key=secret",
        "insecure=",
        "network=tcp",
    ] {
        let link = format!("tsubasa://secret@host:15300?{option}#test");
        let imported = parse(&link, &Registry).unwrap();
        assert!(imported.nodes.is_empty());
        assert_eq!(imported.skipped[0].reason, SkipReason::UnsupportedField);
        assert_eq!(imported.skipped[0].name.as_deref(), Some("test"));
        assert!(!format!("{imported:?}").contains("secret"));
    }
    for body in [
        "secret@host",
        "@host:15300",
        "secret@host:0",
        "secret@host:65536",
        "secret@host:1?paths=0",
        "secret@host:1?paths=17",
        "secret@host:1?also=",
        "secret@host:1?also=secret,",
        "secret@host:1?also=secret&also=other",
        "secret@host:1?also=secret&via=entry",
        "secret@host:1?also=secret&look=quic",
        "secret@host:1?also=secret&paths=16",
        "secret@host:1?fec=",
        "secret@host:1?pq=off",
        "secret@host:1?streams=on",
        "secret@host:1?streams=",
        "secret@host:1?streams=0&streams=1",
        "secret@host:1?transport=faketcp",
        "secret@host:1?transport=faketcp&look=quic",
        "secret@host:1?transport=udp&look=tls",
        "secret@host:1?look=tls",
        "secret@host:1?look=quic&paths=2",
        "secret@host:1?look=quic&pq=0",
        "secret@host:1?look=quic&obfs=tls",
        "secret@host:1?hello=browser",
        "secret@host:1?sni=secret",
        "secret@host:1?look=quic&sni=127.0.0.1",
        "secret@host:1?look=quic&sni=site.example,other.example",
        "secret@host:1?via=",
        "secret@host:1?via=%ff",
        "end@host:1?via=secret&paths=2",
        "end@host:1?via=secret&%76ia=other",
        "secret@host:1?ip=10.9.0.2",
        "secret@host:1?ip=10.9.0.2/33",
        "secret@host:1?ip=10.9.0.2/24,fd09::1/129",
        "secret@host:1?ip=10.9.0.2/24,fd09::1::2/64",
        "secret@host:1?ip=10.9.0.2/24,fd09::2",
        "secret@host:1?ip=010.9.0.2/24",
        "secret@host:1?obfs=tls&%6Fbfs=tls",
        "secret@host:1?ip=10.9.0.0/24&ip=10.9.0.1/24",
        "secret%GG@host:1",
        "secret%ff@host:1",
        "x#secret@host:1",
        "secret@host:1/../",
        "secret@a@host:1",
        "x:secret@host:1",
    ] {
        let link = format!("tsubasa://{body}");
        let imported = parse(&link, &Registry).unwrap();
        assert!(imported.nodes.is_empty());
        assert_eq!(imported.skipped[0].reason, SkipReason::InvalidField);
        assert!(!format!("{imported:?}").contains("secret"));
    }
}

/// The configuration once its subscription `name` holds what `text` has.
fn loaded(source: &str, name: &str, text: &str) -> Config {
    let config = parse_config(source, &Registry).unwrap_or_else(|e| panic!("{e:?}\n{source}"));
    let mut import: Import = parse(text, &Registry).unwrap();
    config.subscriptions()[&tag(name)]
        .process
        .apply(&mut import);
    resolve_subscriptions(&config, &Registry, &BTreeMap::from([(tag(name), &import)])).unwrap()
}

fn group(config: &Config, name: &str) -> (Vec<String>, Option<String>) {
    let component = config
        .components()
        .iter()
        .find(|(id, _)| id.tag.as_str() == name)
        .unwrap_or_else(|| panic!("no group {name}"))
        .1;
    match &component.settings {
        ComponentSettings::Selector { members, default } => (members, default.as_ref()),
        ComponentSettings::AutoGroup { members, .. } => (members, None),
        other => panic!("{name} is {other:?}"),
    }
    .clone_names()
}

trait CloneNames {
    fn clone_names(self) -> (Vec<String>, Option<String>);
}
impl CloneNames for (&Vec<Tag>, Option<&Tag>) {
    fn clone_names(self) -> (Vec<String>, Option<String>) {
        (
            self.0.iter().map(ToString::to_string).collect(),
            self.1.map(ToString::to_string),
        )
    }
}

fn clash(nodes: &[&str], rest: &str) -> String {
    let nodes: String = nodes
        .iter()
        .map(|name| {
            format!("  - {{name: {name}, type: socks5, server: {name}.example, port: 1080}}\n")
        })
        .collect();
    format!("proxies:\n{nodes}{rest}")
}

const FEED: &str = r#"{
  "subscriptions": [{"type": "remote", "name": "feed", "url": "https://feed.example/a",
    "create_group": false, "prefix": false}],
  "groups": [
    {"name": "g", "default": "b2", "members": [
      {"subscription": "feed", "include": "^b"}, "direct", {"subscription": "feed", "sort": "name"}]},
    {"name": "auto", "type": "urltest", "members": [{"subscription": "feed", "exclude": "b"}]}
  ],
  "final": "g"
}"#;

#[test]
fn a_group_takes_nodes_of_a_subscription_where_it_names_them() {
    let config = loaded(FEED, "feed", &clash(&["c", "b2", "a", "b1"], ""));
    assert_eq!(
        group(&config, "g"),
        (
            ["b2", "b1", "direct", "a", "c"].map(str::to_owned).to_vec(),
            Some("b2".into())
        )
    );
    assert_eq!(group(&config, "auto").0, ["c", "a"]);
}

#[test]
fn missing_nodes_never_leave_their_place_to_what_comes_next() {
    // Nothing downloaded yet, and a download without a node that matches.
    let empty = parse_config(FEED, &Registry).unwrap();
    let gone = loaded(FEED, "feed", &clash(&["c"], ""));
    for config in [&empty, &gone] {
        let (members, default) = group(config, "g");
        assert_eq!(members[..2], ["block", "direct"]);
        assert_eq!(default, None);
    }
}

#[test]
fn members_of_a_subscription_are_checked() {
    for (from, to, path) in [
        (
            r#""subscription": "feed", "include""#,
            r#""subscription": "other", "include""#,
            "/groups/0/members/0/subscription",
        ),
        (
            r#""include": "^b""#,
            r#""include": "(""#,
            "/groups/0/members/0/include",
        ),
        (
            r#""include": "^b""#,
            r#""filter": "b""#,
            "/groups/0/members/0/filter",
        ),
        (
            r#""sort": "name""#,
            r#""sort": "size""#,
            "/groups/0/members/2/sort",
        ),
        (
            r#""prefix": false"#,
            r#""prefix": "no""#,
            "/subscriptions/0/prefix",
        ),
    ] {
        let source = FEED.replacen(from, to, 1);
        assert_ne!(source, FEED);
        let errors = parse_config(&source, &Registry).unwrap_err();
        assert!(errors.iter().any(|e| e.path == path), "{errors:?}");
    }
}

#[test]
fn a_renamed_subscription_is_renamed_in_group_members() {
    let edited = rivulet_config::edit_source(
        FEED,
        &[serde_json::from_value(
            json!({"op": "rename", "section": "subscriptions", "name": "feed", "to": "new"}),
        )
        .unwrap()],
        &Registry,
    )
    .unwrap();
    assert!(!edited.contains("\"feed\""), "{edited}");
    parse_config(&edited, &Registry).unwrap();
}

fn take(preview: &import::Preview, text: Option<&str>, ops: Value) -> import::Own {
    import::Provided {
        preview,
        text,
        name: "Provider",
    }
    .own_source(
        LOCAL,
        &serde_json::from_value::<Vec<_>>(ops).unwrap(),
        &Default::default(),
        &Registry,
    )
    .unwrap()
}

const LOCAL: &str = r#"{
  "managed": {"url": "https://provider.example/p?token=t", "user_agent": "clash"},
  // Mine.
  "latency_test": {"timeout": "3s"}
}"#;

/// What the provider's `text` gives while it is followed, and after the
/// rules became this device's own and the subscription read `next`.
fn own(text: &str, next: &str, ops: Value) -> (Config, Config, import::Own) {
    let preview = managed::convert(text, LOCAL, &Registry).unwrap();
    let followed = managed::merge_preview(LOCAL, &preview, &Registry).unwrap();
    let own = take(&preview, Some(text), ops);
    assert!(own.source.contains("// Mine."), "{}", own.source);
    let config = loaded(
        &own.source,
        own.subscription.as_ref().expect("a subscription").as_str(),
        next,
    );
    (followed, config, own)
}

const GROUPS: &str = r#"
proxy-groups:
  - {name: pick, type: select, proxies: [auto, hk1, hk2, jp1, DIRECT]}
  - {name: auto, type: url-test, proxies: [hk1, hk2, jp1]}
  - {name: hk, type: select, proxies: [hk2, hk1, DIRECT]}
  - {name: filtered, type: select, include-all: true, filter: hk, proxies: [DIRECT]}
rules:
  - DOMAIN,one.example,jp1
  - DOMAIN,two.example,hk
  - MATCH,pick
"#;

#[test]
fn nodes_stay_the_same_and_keep_coming_from_the_provider() {
    let text = clash(&["hk1", "hk2", "jp1"], GROUPS);
    let (followed, config, own) = own(&text, &text, json!([]));
    assert_eq!(own.fixed_nodes, 0);
    assert_eq!(own.subscription, Some(tag("Provider")));
    // The rule that names a node goes to a group of that node; nothing else
    // is different.
    let plan = rivulet_config::diff(&followed, &config);
    let changed: Vec<_> = plan.components.iter().map(|c| c.id.tag.as_str()).collect();
    assert_eq!(changed, ["Provider/jp1"], "{}", own.source);
    assert_eq!(group(&config, "Provider/jp1").0, ["jp1"]);
    let source = &config.value()["subscriptions"][0];
    assert_eq!(source["url"], "https://provider.example/p?token=t");
    assert_eq!(source["user_agent"], "clash");
    // How often is the provider's to say, unless this device does.
    assert!(source.get("update_interval").is_none());

    // A node more, one with another address and one less.
    let next = clash(&["hk1", "hk3", "jp1"], GROUPS).replace("jp1.example", "jp9.example");
    let config = loaded(&own.source, "Provider", &next);
    assert_eq!(group(&config, "auto").0, ["hk1", "hk3", "jp1"]);
    assert_eq!(
        group(&config, "pick").0,
        ["auto", "hk1", "hk3", "jp1", "direct"]
    );
    assert_eq!(group(&config, "filtered").0, ["direct", "hk1", "hk3"]);
    // One the provider listed by name has what is left of its list.
    assert_eq!(group(&config, "hk").0, ["block", "hk1", "direct"]);
    // And when everything is gone, nothing goes direct by itself.
    let config = loaded(&own.source, "Provider", &clash(&["us1"], GROUPS));
    assert_eq!(group(&config, "hk").0[0], "block");
}

#[test]
fn sing_box_nodes_keep_coming_from_the_provider() {
    let text = json!({
        "outbounds": [
            {"type": "selector", "tag": "pick", "outbounds": ["b", "a", "direct"], "default": "a"},
            {"type": "socks", "tag": "a", "server": "a.example", "server_port": 1080},
            {"type": "socks", "tag": "b", "server": "b.example", "server_port": 1080},
            {"type": "direct", "tag": "direct"}
        ],
        "route": {"final": "pick"}
    })
    .to_string();
    let (followed, config, own) = own(&text, &text, json!([]));
    assert_eq!(own.fixed_nodes, 0);
    let plan = rivulet_config::diff(&followed, &config);
    assert!(plan.components.is_empty(), "{:?}", plan.components);
    assert_eq!(
        group(&config, "pick"),
        (
            ["b", "a", "direct"].map(str::to_owned).to_vec(),
            Some("a".into())
        )
    );
}

#[test]
fn nodes_a_subscription_cannot_read_are_written_down_and_counted() {
    let surge = "[Proxy]\na = socks5, a.example, 1080\nb = socks5, b.example, 1080\n\
                 [Proxy Group]\npick = select, a, b\n[Rule]\nFINAL,pick\n";
    let clash = clash(&["hk1", "hk2", "jp1"], GROUPS);
    for (text, kept, nodes) in [
        (surge, Some(surge), 2),
        // The provider's text is not at hand.
        (&*clash, None, 3),
    ] {
        let preview = managed::convert(text, LOCAL, &Registry).unwrap();
        let own = take(&preview, kept, json!([]));
        assert_eq!((own.fixed_nodes, own.subscription), (nodes, None));
        let config = parse_config(&own.source, &Registry).unwrap();
        assert_eq!(config.value()["nodes"].as_array().unwrap().len(), nodes);
        assert!(config.managed().is_none());
    }
}

#[test]
fn the_first_change_is_made_to_what_the_provider_gave() {
    let text = clash(&["hk1", "hk2", "jp1"], GROUPS);
    let (_, config, own) = own(
        &text,
        &clash(&["hk1", "hk2", "jp1", "jp2"], GROUPS),
        json!([
            // To a node, as the provider's own rules can.
            {"op": "insert_rule", "section": "rules", "before": 0,
             "value": {"domain": "mine.example", "to": "hk1"}},
            {"op": "upsert", "section": "groups", "name": "hk",
             "value": {"name": "hk", "members": ["hk2", "mine", "direct"]}},
            {"op": "upsert", "section": "nodes", "name": "mine",
             "value": {"name": "mine", "type": "socks", "server": "mine.example:1"}},
            {"op": "upsert", "section": "nodes", "name": "hk2",
             "value": {"name": "hk2", "type": "socks", "server": "other.example:1"}},
        ]),
    );
    // One node of the provider's was changed here; `mine` never was theirs.
    assert_eq!(own.fixed_nodes, 1, "{}", own.source);
    assert_eq!(config.value()["rules"][0]["to"], "Provider/hk1");
    assert_eq!(group(&config, "Provider/hk1").0, ["hk1"]);
    assert_eq!(group(&config, "hk").0, ["hk2", "mine", "direct"]);
    // What takes every node still does, `hk2` from here in its place.
    assert_eq!(
        group(&config, "pick").0,
        ["auto", "hk1", "hk2", "jp1", "jp2", "direct"]
    );
    let ids: Vec<_> = config
        .components()
        .keys()
        .filter(|id| id.tag.as_str().starts_with("hk2"))
        .collect();
    assert_eq!(ids.len(), 1, "{ids:?}");
}

#[test]
fn a_node_removed_with_the_first_change_stays_removed() {
    let text = clash(
        &["hk1", "hk2", "jp1"],
        &GROUPS
            .replace("jp1, DIRECT", "DIRECT")
            .replace("[hk1, hk2, jp1]", "[hk1, hk2]")
            .replace("DOMAIN,one.example,jp1", "DOMAIN,one.example,hk"),
    );
    let next = text.replace(
        "proxies:\n",
        "proxies:\n  - {name: us1, type: socks5, server: us1.example, port: 1080}\n",
    );
    let (_, config, own) = own(
        &text,
        &next,
        json!([{"op": "remove", "section": "nodes", "name": "jp1"}]),
    );
    assert_eq!(own.fixed_nodes, 0, "{}", own.source);
    assert_eq!(group(&config, "auto").0, ["us1", "hk1", "hk2"]);
}
