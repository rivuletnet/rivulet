use super::*;
use crate::{Decision, Step};
use rivulet_config::rules::{Condition, Matcher, Rule, RuleSetFormat};
use rivulet_core::addr::DomainName;

fn tag(name: &str) -> Tag {
    Tag::new(name).unwrap()
}
fn table(endpoints: &[&str], rules: Vec<Rule>, traffic: bool) -> Table {
    let sets = BTreeMap::from([(
        tag("lancidr"),
        crate::RuleSet::parse(
            RuleSetFormat::Json,
            br#"{"version":3,"rules":[{"ip_cidr":"100.64.0.0/10"}]}"#,
        )
        .unwrap(),
    )]);
    let policy = Policy {
        rules,
        fallback: Some(tag("fallback")),
    };
    let mut table = if traffic {
        Table::traffic(&policy, &sets)
    } else {
        Table::dns(&policy, &sets)
    }
    .unwrap();
    for name in endpoints {
        let endpoint = tag(name);
        Arc::get_mut(&mut table.0)
            .unwrap()
            .tailnets
            .push(TailnetRule {
                key: tailnet_key(traffic, &endpoint),
                preferred: vec![endpoint.clone()],
                target: endpoint.clone(),
                endpoint,
                traffic,
                implicit_server: !traffic,
                index: Default::default(),
            });
    }
    table
}
fn map(prefixes: &[&str]) -> TailnetMap {
    TailnetMap {
        live: true,
        usable: true,
        networks: prefixes.iter().map(|s| s.parse().unwrap()).collect(),
        ..Default::default()
    }
}
fn evaluate(
    table: &Table,
    target: &str,
    maps: &BTreeMap<Tag, Arc<TailnetMap>>,
) -> (Decision, Option<String>) {
    evaluate_on(table, target, maps, &[])
}
/// Evaluates on a network with the subnets `on_link`.
fn evaluate_on(
    table: &Table,
    target: &str,
    maps: &BTreeMap<Tag, Arc<TailnetMap>>,
    on_link: &[IpNet],
) -> (Decision, Option<String>) {
    let target = target
        .parse()
        .map(|ip| Target::Socket(std::net::SocketAddr::new(ip, 443)))
        .unwrap_or_else(|_| Target::Domain(DomainName::new(target).unwrap(), 443));
    let mut f = Facts::new(target);
    f.tailnet_maps = Some(maps.clone());
    f.current_network = Some(Arc::new(crate::CurrentNetwork {
        network_type: rivulet_config::rules::NetworkType::Wifi,
        wifi_ssid: None,
        on_link: on_link.to_vec(),
    }));
    let mut eval = table.evaluate(&f, true);
    let Step::Done(decision) = eval.step() else {
        panic!("unexpected request")
    };
    (decision, eval.trace().unwrap().inference_note.clone())
}

#[test]
fn longest_prefix_wins_across_tailnets_and_lan() {
    let table = table(&["z", "a"], Vec::new(), true);
    let maps = BTreeMap::from([
        (
            tag("z"),
            Arc::new(map(&[
                "10.0.0.0/7",
                "192.168.0.0/16",
                "192.168.2.128/25",
                "100.100.0.0/16",
            ])),
        ),
        (
            tag("a"),
            Arc::new(map(&["192.168.2.0/24", "100.100.0.0/16"])),
        ),
    ]);
    for (addr, winner, why) in [
        ("10.2.3.4", "direct", "LAN 10.0.0.0/8 is more specific"),
        ("192.168.1.1", "z", "ties LAN"),
        ("192.168.2.1", "a", "more specific than z"),
        ("192.168.2.200", "z", "more specific than a"),
        ("100.100.3.4", "z", "declaration order"),
    ] {
        let (decision, note) = evaluate(&table, addr, &maps);
        assert_eq!(decision.action, Some(Action::Route(tag(winner))), "{addr}");
        assert!(note.unwrap().contains(why));
    }
}

fn nets(nets: &[&str]) -> Vec<IpNet> {
    nets.iter().map(|s| s.parse().unwrap()).collect()
}

/// At home, where another device publishes the home's subnet, the printer is a
/// neighbour; elsewhere it is reached through the tailnet.
#[test]
fn a_subnet_the_device_is_on_is_its_neighbourhood() {
    let table = table(&["ts"], Vec::new(), true);
    let mut offline = map(&["192.168.1.0/24"]);
    offline.usable = false;
    for (map, on_link, addr, winner, why) in [
        (
            map(&["192.168.1.0/24"]),
            "192.168.1.0/24",
            "192.168.1.9",
            "direct",
            "directly connected",
        ),
        (
            map(&["fd12:1::/64"]),
            "fd12:1::/64",
            "fd12:1::9",
            "direct",
            "directly connected",
        ),
        // Not logged in, it is as reachable as ever.
        (
            offline,
            "192.168.1.0/24",
            "192.168.1.9",
            "direct",
            "directly connected",
        ),
        // A published range around it.
        (
            map(&["192.168.0.0/16"]),
            "192.168.1.0/24",
            "192.168.1.9",
            "direct",
            "directly connected",
        ),
        (
            map(&["192.168.0.0/16"]),
            "192.168.1.0/24",
            "192.168.2.9",
            "ts",
            "ties LAN",
        ),
        // Published host by host, or on another network.
        (
            map(&["192.168.1.9/32"]),
            "192.168.1.0/24",
            "192.168.1.9",
            "ts",
            "more specific",
        ),
        (
            map(&["192.168.1.0/24"]),
            "10.0.0.0/24",
            "192.168.1.9",
            "ts",
            "more specific",
        ),
        // A carrier's shared addresses are no home: the tailnet's own are in them.
        (
            map(&["100.64.0.0/10"]),
            "100.64.0.0/10",
            "100.64.0.9",
            "ts",
            "",
        ),
    ] {
        let maps = BTreeMap::from([(tag("ts"), Arc::new(map))]);
        let on_link = nets(&[on_link]);
        let (decision, note) = evaluate_on(&table, addr, &maps, &on_link);
        assert_eq!(decision.action, Some(Action::Route(tag(winner))), "{addr}");
        assert!(
            note.clone().unwrap_or_default().contains(why),
            "{addr} {note:?}"
        );
    }
}

fn rule(fields: Vec<Matcher>, to: &str) -> Rule {
    Rule {
        condition: Condition::All(fields.into_iter().map(Condition::Field).collect()),
        name: None,
        resolve: false,
        disabled: false,
        action: Action::Route(tag(to)),
    }
}

#[test]
fn tailnet_defaults_survive_unrelated_rules_and_partial_matches() {
    let mut live = map(&["100.64.0.0/10", "10.2.0.0/16"]);
    live.zones = vec!["example.test".into()];
    live.peers = BTreeSet::from(["host.example.test".into()]);
    let maps = BTreeMap::from([(tag("ts"), Arc::new(live))]);
    let route = table(
        &["ts"],
        vec![
            rule(vec![Matcher::RuleSet(vec![tag("lancidr")])], "direct"),
            rule(vec![Matcher::IpIsPrivate(true)], "direct"),
            rule(
                vec![
                    Matcher::IpCidr(nets(&["100.64.0.1/32", "10.2.0.0/16"])),
                    Matcher::Port(vec![22]),
                ],
                "block",
            ),
            rule(vec![Matcher::IpCidr(nets(&["100.64.0.2/32"]))], "block"),
        ],
        true,
    );
    for addr in ["100.64.0.1", "10.2.3.4", "host.example.test"] {
        assert_eq!(
            evaluate(&route, addr, &maps).0.inferred.as_deref(),
            Some("route.tailnet.ts")
        );
    }
    assert_eq!(evaluate(&route, "100.64.0.2", &maps).0.rule, Some(3));
    assert_eq!(
        evaluate_on(&route, "10.2.3.4", &maps, &nets(&["10.2.0.0/16"]))
            .0
            .rule,
        Some(1)
    );

    let mut dns_rule = rule(
        vec![
            Matcher::DomainSuffix(vec!["example.test".into()]),
            Matcher::QueryType(vec![1]),
        ],
        "block",
    );
    dns_rule.action = Action::Reject(RejectMethod::Refused);
    let dns = table(&["ts"], vec![dns_rule.clone()], false);
    let mut facts = Facts::new(Target::Domain(
        DomainName::new("sub.example.test").unwrap(),
        0,
    ));
    facts.tailnet_maps = Some(maps.clone());
    for (query, expected) in [(1, Some(0)), (28, None)] {
        facts.query_type = Some(query);
        let Step::Done(d) = dns.evaluate(&facts, false).step() else {
            panic!()
        };
        assert_eq!(d.rule, expected);
        if expected.is_none() {
            assert_eq!(d.inferred.as_deref(), Some("dns.tailnet.ts"));
            assert_eq!(d.action, Some(Action::Server(tag("ts"))));
        }
    }
    let (_, report) = dns.inference_facts(
        &Policy {
            rules: vec![dns_rule],
            fallback: None,
        },
        &maps,
    );
    assert_eq!(report[0].rules, vec![0]);
}

#[test]
fn preferred_by_uses_the_same_peer_map_as_the_default() {
    let mut live = map(&["100.64.0.0/10", "10.2.0.0/16"]);
    live.peers.insert("host.example.test".into());
    let maps = BTreeMap::from([(tag("ts"), Arc::new(live))]);
    let route = table(
        &["ts"],
        vec![rule(vec![Matcher::PreferredBy(vec![tag("ts")])], "block")],
        true,
    );
    for target in ["host.example.test", "100.64.0.1", "10.2.3.4"] {
        assert_eq!(evaluate(&route, target, &maps).0.rule, Some(0));
    }
    assert_eq!(
        evaluate_on(&route, "10.2.3.4", &maps, &nets(&["10.2.0.0/16"]))
            .0
            .rule,
        Some(0)
    );
    assert_eq!(evaluate(&route, "10.3.0.1", &maps).0.rule, None);
}

#[test]
fn a_tailnet_without_its_control_server_keeps_routing() {
    let table = table(&["ts"], Vec::new(), true);
    let mut last = map(&["198.18.0.5/32"]);
    last.live = false;
    let maps = BTreeMap::from([(tag("ts"), Arc::new(last))]);
    assert_eq!(
        evaluate(&table, "198.18.0.5", &maps).0.action,
        Some(Action::Route(tag("ts")))
    );
    let (_, facts) = table.inference_facts(&Policy::default(), &maps);
    assert_eq!(facts[0].invalid, None);
    assert_eq!(facts[0].reason.params["map_source"], "last_known");
}

#[test]
fn an_unusable_tailnet_reserves_only_its_last_known_scope() {
    let table = table(&["ts"], Vec::new(), true);
    let mut maps = BTreeMap::new();
    let source = |maps: &BTreeMap<Tag, Arc<TailnetMap>>| {
        table.inference_facts(&Policy::default(), maps).1[0]
            .invalid
            .as_ref()
            .unwrap()
            .params["map_source"]
            .clone()
    };
    assert_eq!(source(&maps), "none");
    let mut last = map(&["198.18.0.5/32"]);
    last.live = false;
    last.usable = false;
    maps.insert(tag("ts"), Arc::new(last));
    assert_eq!(source(&maps), "last_known");
    assert_eq!(
        evaluate(&table, "198.18.0.5", &maps).0.action,
        Some(Action::Reject(RejectMethod::Default))
    );
    assert_eq!(evaluate(&table, "100.64.0.1", &maps).0.inferred, None);
    maps.insert(tag("ts"), Arc::new(map(&["198.18.0.6/32"])));
    assert_eq!(evaluate(&table, "198.18.0.5", &maps).0.inferred, None);
    assert_eq!(
        evaluate(&table, "198.18.0.6", &maps).0.inferred.as_deref(),
        Some("route.tailnet.ts")
    );
}
