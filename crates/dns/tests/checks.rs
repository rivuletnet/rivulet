mod common;
use common::*;
use rivulet_config::{ComponentSettings, parse_config};
use rivulet_core::{addr::DomainName, component::ComponentKind, tag::Tag};
use rivulet_dns::{
    ReverseMap, ReverseOptions, ServerKind, describe, factories,
    graph::{
        GraphError, Node, OutboundNode, ServerNode, Via, dependencies, leak_report, private_hints,
    },
};
use rivulet_route::{DomainFact, Table, UnknownReason};
use std::{collections::BTreeMap, net::IpAddr, time::Duration};

struct Parsed {
    servers: BTreeMap<Tag, ServerNode>,
    table: Table,
    config: rivulet_config::Config,
}
fn parse(text: &str) -> Parsed {
    let config = parse_config(text, &Lookup(factories())).unwrap_or_else(|e| panic!("{e:?}"));
    let servers = config
        .components()
        .iter()
        .filter(|(id, _)| id.kind == ComponentKind::DnsServer)
        .map(|(id, c)| {
            let ComponentSettings::Protocol(s) = &c.settings else {
                panic!()
            };
            (
                id.tag.clone(),
                ServerNode {
                    spec: describe(s).unwrap(),
                    detour: c.detour.clone(),
                },
            )
        })
        .collect();
    let table = Table::dns(&config.dns().policy, &BTreeMap::new()).unwrap();
    Parsed {
        servers,
        table,
        config,
    }
}

const PROXIED: &str = r#"{
  "nodes": [{"type": "direct", "name": "direct"}, {"type": "direct", "name": "node"}],
  "final": "direct",
  "dns": {
    "servers": [
      {"type": "udp", "name": "local", "server": "192.168.1.1"},
      {"type": "doh", "name": "remote", "server": "dns.example", "detour": "node"},
      {"type": "dot", "name": "direct-dot", "server": "dot.example", "bootstrap": "local"},
      {"type": "doh", "name": "orphan", "server": "doh.example"},
      {"type": "group", "name": "cn", "servers": ["local"], "otherwise": "remote"}
    ],
    "rules": [
      {"name": "cn", "domain_suffix": ["cn"], "server": "cn"},
      {"name": "lan", "domain_suffix": ["lan"], "server": "local"}
    ],
    "final": "remote"
  }
}"#;

#[test]
fn missing_bootstrap_and_node_resolution_cycle() {
    let cyclic = PROXIED.replace(
        r#""rules": ["#,
        r#""rules": [{"origin":"outbound","server":"remote"},"#,
    );
    let p = parse(&cyclic);
    // The proxy node's server is a host name, explicitly resolved through the remote
    // server, which itself goes through the node.
    let outbounds = BTreeMap::from([
        (tag("direct"), OutboundNode::default()),
        (
            tag("node"),
            OutboundNode {
                node_domains: vec![DomainName::new("node.example").unwrap()],
                ..Default::default()
            },
        ),
    ]);
    let report = dependencies(&p.servers, &outbounds, &p.table);
    assert!(!report.errors.contains(&GraphError::MissingBootstrap {
        server: tag("orphan")
    }));
    let cycles: Vec<_> = report
        .errors
        .iter()
        .filter_map(|e| match e {
            GraphError::Cycle { path } => Some(path),
            _ => None,
        })
        .collect();
    assert_eq!(cycles.len(), 1, "{:?}", report.errors);
    let path = cycles[0];
    assert_eq!(path.len(), 2);
    assert_eq!(path[0].from, Node::DnsServer(tag("remote")));
    assert_eq!(path[0].to, Node::Outbound(tag("node")));
    assert_eq!(path[0].via, Via::Detour);
    assert!(matches!(&path[1].via, Via::Resolve { rule: Some(0), .. }));
    assert_eq!(path[1].to, Node::DnsServer(tag("remote")));
    let json = serde_json::to_value(&report).unwrap();
    assert!(
        json["errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["error"] == "cycle")
    );
    // A rule sending origin outbound to the local server breaks the cycle.
    let fixed = PROXIED.replace(
        r#""rules": ["#,
        r#""rules": [{"origin": ["outbound"], "server": "local"},"#,
    );
    let p = parse(&fixed);
    let report = dependencies(&p.servers, &outbounds, &p.table);
    assert!(
        !report
            .errors
            .iter()
            .any(|e| matches!(e, GraphError::Cycle { .. }))
    );
    assert!(
        report
            .edges
            .iter()
            .any(|e| e.from == Node::Outbound(tag("node"))
                && e.to == Node::DnsServer(tag("local"))
                && matches!(&e.via, Via::Resolve { rule: Some(0), .. }))
    );
}

#[test]
fn host_names_go_to_proxy_detours_and_resolve_through_direct_ones() {
    let text = r#"{
      "nodes": [{"type": "direct", "name": "direct"},
        {"type": "direct", "name": "proxy"},
        {"type": "direct", "name": "chained"}],
      "groups": [{"type": "selector", "name": "pick", "members": ["proxy", "direct"]}],
      "final": "direct",
      "dns": {"servers": [
        {"type": "udp", "name": "local", "server": "192.168.1.1"},
        {"type": "doh", "name": "via-proxy", "server": "dns.example", "detour": "proxy"},
        {"type": "doh", "name": "via-direct", "server": "dns.example", "detour": "direct"},
        {"type": "doh", "name": "via-pick", "server": "dns.example", "detour": "pick"},
        {"type": "doh", "name": "both", "server": "dns.example", "detour": "proxy", "bootstrap": ["192.0.2.1"]}
      ], "final": "local"}
    }"#;
    let p = parse(text);
    let outbounds = BTreeMap::from([
        (
            tag("direct"),
            OutboundNode {
                resolves_locally: true,
                ..Default::default()
            },
        ),
        (
            tag("proxy"),
            OutboundNode {
                node_domains: vec![DomainName::new("node.example").unwrap()],
                ..Default::default()
            },
        ),
        // A proxy chained through another proxy hands its name to it.
        (
            tag("chained"),
            OutboundNode {
                node_domains: vec![DomainName::new("hop.example").unwrap()],
                detour: Some(tag("proxy")),
                ..Default::default()
            },
        ),
        (
            tag("pick"),
            OutboundNode {
                members: vec![tag("proxy"), tag("direct")],
                ..Default::default()
            },
        ),
    ]);
    let report = dependencies(&p.servers, &outbounds, &p.table);
    let resolves = |from: Node| {
        report
            .edges
            .iter()
            .any(|e| e.from == from && matches!(e.via, Via::Resolve { .. }))
    };
    // No bootstrap is needed behind a detour; a proxy receives the name.
    assert!(
        !report
            .errors
            .iter()
            .any(|e| matches!(e, GraphError::MissingBootstrap { .. }))
    );
    assert!(!resolves(Node::DnsServer(tag("via-proxy"))));
    // A direct detour (or a selector that may pick one) resolves it locally.
    assert!(resolves(Node::DnsServer(tag("via-direct"))));
    assert!(resolves(Node::DnsServer(tag("via-pick"))));
    assert!(!resolves(Node::Outbound(tag("proxy"))));
    assert!(!resolves(Node::Outbound(tag("chained"))));
    assert_eq!(
        report
            .errors
            .iter()
            .filter(|e| matches!(e, GraphError::BootstrapWithDetour { .. }))
            .collect::<Vec<_>>(),
        [&GraphError::BootstrapWithDetour {
            server: tag("both")
        }]
    );
}

#[test]
fn hints_for_groups_rejecting_private_answers() {
    let base = r#"{
      "nodes": [{"type": "direct", "name": "direct"}],
      "final": "direct",
      "dns": {"servers": [
        {"type": "udp", "name": "lan", "server": "192.168.1.1"},
        {"type": "udp", "name": "remote", "server": "192.0.2.53"},
        {"type": "group", "name": "cn", "servers": ["lan"], "otherwise": "remote",
         "accept": {"all_ips": {"not": {"ip_is_private": true}}}},
        {"type": "group", "name": "lenient", "servers": ["lan"], "otherwise": "remote",
         "accept": {"all_ips": {"ip_cidr": ["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "fc00::/7", "203.0.113.0/24"]}}}
      ], RULES "final": "cn"}
    }"#;
    let hints = |rules: &str| {
        let p = parse(&base.replace("RULES", rules));
        private_hints(
            &p.servers,
            &p.config.dns().policy,
            &p.table,
            &BTreeMap::new(),
        )
    };
    // No rule at all: dns.final reaches the rejecting group.
    let found = hints("");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].group, tag("cn"));
    assert_eq!(found[0].rule, None);
    assert!(found[0].message.contains("host.internal"));
    assert!(!found[0].message.contains("router.lan"));
    // A LAN rule before the group's routes removes the hint.
    let lan = r#""rules": [{"domain_suffix": ["lan", "local", "home.arpa"], "server": "lan"}],"#;
    assert!(hints(lan).is_empty());
    // A rule reaching the group before the LAN rule still gets one.
    let early = r#""rules": [
        {"domain_suffix": ["cn"], "server": "cn"},
        {"domain_suffix": ["lan"], "server": "lan"}
    ],"#;
    let found = hints(early);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].rule, Some(0));
    // A LAN rule sending names into the rejecting group does not count.
    let wrong = r#""rules": [{"domain_suffix": ["lan"], "server": "cn"}],"#;
    assert_eq!(hints(wrong).len(), 2);
    // A group that keeps private addresses never gets a hint.
    let p = parse(
        &base
            .replace("RULES", "")
            .replace(r#""final": "cn""#, r#""final": "lenient""#),
    );
    assert!(
        private_hints(
            &p.servers,
            &p.config.dns().policy,
            &p.table,
            &BTreeMap::new()
        )
        .is_empty()
    );
}

#[test]
fn group_and_bootstrap_cycles() {
    let text = r#"{
      "nodes": [{"type": "direct", "name": "direct"}],
      "final": "direct",
      "dns": {"servers": [
        {"type": "group", "name": "g1", "servers": ["a"], "otherwise": "g2"},
        {"type": "group", "name": "g2", "servers": ["g1"]},
        {"type": "dot", "name": "a", "server": "a.example", "bootstrap": "b"},
        {"type": "dot", "name": "b", "server": "b.example", "bootstrap": "a"}
      ], "final": "g1"}
    }"#;
    let p = parse(text);
    let report = dependencies(&p.servers, &BTreeMap::new(), &p.table);
    let mut cycles: Vec<Vec<String>> = report
        .errors
        .iter()
        .filter_map(|e| match e {
            GraphError::Cycle { path } => Some(
                path.iter()
                    .map(|e| match &e.from {
                        Node::DnsServer(t) | Node::Outbound(t) => t.to_string(),
                    })
                    .collect(),
            ),
            _ => None,
        })
        .collect();
    cycles.sort();
    assert_eq!(cycles, [vec!["a", "b"], vec!["g1", "g2"]]);
}

#[test]
fn leak_report_lists_plaintext_direct_servers_and_routes() {
    let p = parse(PROXIED);
    let report = leak_report(&p.servers, &p.config.dns().policy);
    assert_eq!(report.servers.len(), 1);
    let local = &report.servers[0];
    assert_eq!(local.server, tag("local"));
    assert_eq!(local.kind, ServerKind::Udp);
    assert_eq!(local.address.as_deref(), Some("192.168.1.1:53"));
    let routes: Vec<_> = local
        .routes
        .iter()
        .map(|r| {
            (
                r.rule,
                r.name.as_deref(),
                r.via.iter().map(Tag::as_str).collect::<Vec<_>>(),
            )
        })
        .collect();
    assert_eq!(
        routes,
        [
            (Some(0), Some("cn"), vec!["cn"]),
            (Some(1), Some("lan"), vec![])
        ]
    );
    assert_eq!(local.bootstrap_for, [tag("direct-dot")]);
}

#[tokio::test(start_paused = true)]
async fn reverse_mapping_candidates_limit_and_grace() {
    let map = ReverseMap::new(ReverseOptions {
        max_candidates: 2,
        grace: Duration::from_secs(60),
        capacity: 3,
    });
    let ip: IpAddr = "203.0.113.5".parse().unwrap();
    let d = |s: &str| DomainName::new(s).unwrap();
    map.record(&d("a.test"), &[(ip, 30)]);
    map.record(&d("b.test"), &[(ip, 90)]);
    let DomainFact::Candidates(list) = map.lookup(ip) else {
        panic!()
    };
    assert_eq!(list.len(), 2);
    assert!(list.iter().all(|c| c.reliable));
    // After a.test's TTL it is kept, marked unreliable, until the grace ends.
    tokio::time::advance(Duration::from_secs(40)).await;
    let DomainFact::Candidates(list) = map.lookup(ip) else {
        panic!()
    };
    assert_eq!((list[0].name.as_str(), list[0].reliable), ("a.test", false));
    assert!(list[1].reliable);
    tokio::time::advance(Duration::from_secs(60)).await;
    let DomainFact::Candidates(list) = map.lookup(ip) else {
        panic!()
    };
    assert_eq!(list.len(), 1);
    // More names than the limit: unknown until the extra name's grace ends.
    map.record(&d("c.test"), &[(ip, 100)]);
    map.record(&d("e.test"), &[(ip, 10)]);
    assert_eq!(
        map.lookup(ip),
        DomainFact::Unknown(UnknownReason::TooManyCandidates)
    );
    tokio::time::advance(Duration::from_secs(75)).await;
    let DomainFact::Candidates(list) = map.lookup(ip) else {
        panic!()
    };
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].name.as_str(), "c.test");
    // Capacity evicts the address that would be dropped first.
    for (i, ttl) in [(1u8, 500), (2, 5), (3, 500)] {
        map.record(&d("x.test"), &[(IpAddr::from([198, 51, 100, i]), ttl)]);
    }
    assert_eq!(
        map.lookup(IpAddr::from([198, 51, 100, 2])),
        DomainFact::Unknown(UnknownReason::NoMapping)
    );
    assert!(matches!(
        map.lookup(IpAddr::from([198, 51, 100, 3])),
        DomainFact::Candidates(_)
    ));
    let stats = map.stats();
    assert_eq!(stats.too_many, 1);
    assert!(stats.no_mapping >= 1);
}
