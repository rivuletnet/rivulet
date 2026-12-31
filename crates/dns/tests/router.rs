mod common;
use common::*;
use rivulet_config::{ComponentSettings, Config, parse_config, rules::Origin};
use rivulet_core::{
    addr::DomainName,
    component::{ComponentKind, Dialer, ResolveStrategy},
    error::{FlowError, FlowErrorKind},
    flow::Network,
};
use rivulet_dns::{
    Cache, CacheStatus, ClientInfo, Dns, DnsInbound, DnsOptions, FlowFacts, HostsSource, Outcome,
    Query, Question, ReverseMap, ReverseOptions, Selection, ServerEntry, SystemHosts,
    build_servers, factories,
    hickory_proto::{
        op::{Edns, Message, MessageType, OpCode, Query as HQuery, ResponseCode},
        rr::RecordType,
    },
};
use rivulet_route::{DomainFact, RuleSet};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    net::IpAddr,
    sync::{Arc, RwLock},
    time::Duration,
};

struct Setup {
    dns: Dns,
    config: Config,
}
fn setup(text: &str, options: DnsOptions) -> Setup {
    setup_with_sets(text, options, BTreeMap::new())
}
fn setup_with_sets(
    text: &str,
    options: DnsOptions,
    sets: BTreeMap<rivulet_core::tag::Tag, RuleSet>,
) -> Setup {
    let lookup = Lookup(factories());
    let config = parse_config(text, &lookup).unwrap_or_else(|e| panic!("{e:?}"));
    let cache = Cache::default();
    let dialer: Arc<dyn Dialer> = CountingDialer::new();
    let entries: Vec<_> = config
        .components()
        .iter()
        .filter(|(id, _)| id.kind == ComponentKind::DnsServer)
        .map(|(id, c)| {
            let ComponentSettings::Protocol(settings) = &c.settings else {
                panic!("builtin DNS server")
            };
            ServerEntry {
                tag: &id.tag,
                protocol: &c.protocol,
                detour: c.detour.as_ref(),
                settings,
            }
        })
        .collect();
    let sets = Arc::new(sets);
    let servers = build_servers(
        &entries,
        &|name| factories().into_iter().find(|f| f.type_name() == name),
        &|e| {
            rivulet_dns::ServerContext::new(
                e.tag.clone(),
                e.detour.cloned(),
                build_context(dialer.clone()),
                cache.clone(),
            )
            .with_rule_sets(sets.clone())
        },
    )
    .unwrap();
    let children = entries
        .iter()
        .map(|e| {
            let spec = rivulet_dns::describe(e.settings).unwrap();
            (
                e.tag.clone(),
                spec.members.into_iter().chain(spec.otherwise).collect(),
            )
        })
        .collect();
    let dns = Dns::new(
        &config.dns().policy,
        &sets,
        servers,
        children,
        cache,
        options,
    )
    .unwrap();
    Setup { dns, config }
}
fn query(n: &str, t: RecordType, origin: Origin) -> Query {
    Query {
        question: Question::new(&name(n), t),
        origin,
        flow: FlowFacts::default(),
    }
}
fn answer_ips(outcome: &Outcome) -> Vec<IpAddr> {
    match outcome {
        Outcome::Answer { message, .. } => rivulet_dns::addresses(message),
        other => panic!("{other:?}"),
    }
}
fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

const CONFIG: &str = r#"{
  "nodes": [{"type": "direct", "name": "direct"}],
  "final": "direct",
  "dns": {
    "servers": [
      {"type": "udp", "name": "local", "server": "127.0.0.1", "port": LOCAL},
      {"type": "udp", "name": "remote", "server": "127.0.0.1", "port": REMOTE},
      {"type": "group", "name": "cn", "servers": ["local"], "otherwise": "remote",
       "accept": {"all_ips": {"ip_cidr": "10.0.0.0/8"}}}
    ],
    "rules": [
      {"name": "no txt", "query_type": ["TXT"], "action": "reject"},
      {"domain_suffix": ["blocked.test"], "action": "reject", "method": "drop"},
      {"origin": ["outbound"], "server": "local"},
      {"domain_suffix": ["cn.test"], "server": "cn"}
    ],
    "final": "remote"
  }
}"#;

async fn servers() -> (TestServer, TestServer, String) {
    let local = TestServer::start().await;
    let remote = TestServer::start().await;
    let text = CONFIG
        .replace("LOCAL", &local.addr.port().to_string())
        .replace("REMOTE", &remote.addr.port().to_string());
    (local, remote, text)
}

#[tokio::test]
async fn rules_select_servers_by_origin_type_and_name() {
    let (local, remote, text) = servers().await;
    local.behavior.set("node.test", Reply::ips(&["192.0.2.10"]));
    remote
        .behavior
        .set("node.test", Reply::ips(&["192.0.2.20"]));
    local.behavior.set("www.cn.test", Reply::ips(&["10.9.9.9"]));
    remote
        .behavior
        .set("www.cn.test", Reply::ips(&["198.51.100.9"]));
    local
        .behavior
        .set("poisoned.cn.test", Reply::ips(&["203.0.113.66"]));
    remote
        .behavior
        .set("poisoned.cn.test", Reply::ips(&["198.51.100.66"]));
    let s = setup(&text, DnsOptions::default());
    let dns = &s.dns;
    // origin outbound goes to the local server; route goes to the final server.
    let out = dns
        .query(&query("node.test", RecordType::A, Origin::Outbound))
        .await;
    assert_eq!(answer_ips(&out), [ip("192.0.2.10")]);
    let route = dns
        .query(&query("node.test", RecordType::A, Origin::Route))
        .await;
    assert_eq!(answer_ips(&route), [ip("192.0.2.20")]);
    // A group accepts the local answer only inside 10.0.0.0/8.
    let cn = dns
        .query(&query("www.cn.test", RecordType::A, Origin::Route))
        .await;
    assert_eq!(answer_ips(&cn), [ip("10.9.9.9")]);
    let poisoned = dns
        .query(&query("poisoned.cn.test", RecordType::A, Origin::Route))
        .await;
    assert_eq!(answer_ips(&poisoned), [ip("198.51.100.66")]);
    // Reject actions.
    assert!(matches!(
        dns.query(&query("x.test", RecordType::TXT, Origin::Route))
            .await,
        Outcome::Refused
    ));
    assert!(matches!(
        dns.query(&query("a.blocked.test", RecordType::A, Origin::Route))
            .await,
        Outcome::Dropped
    ));
    // Through the Resolver trait, by origin.
    let resolver = dns.resolver(Origin::Outbound);
    let node = DomainName::new("node.test").unwrap();
    let ips = resolver
        .resolve(&node, ResolveStrategy::PreferIpv4)
        .await
        .unwrap();
    assert_eq!(ips, [ip("192.0.2.10")]);
    let e = dns
        .resolver(Origin::Route)
        .resolve(
            &DomainName::new("x.blocked.test").unwrap(),
            ResolveStrategy::Ipv4Only,
        )
        .await
        .unwrap_err();
    assert_eq!(e.kind, FlowErrorKind::Rejected);
    let e = dns
        .resolver(Origin::Route)
        .resolve(
            &DomainName::new("missing.test").unwrap(),
            ResolveStrategy::PreferIpv6,
        )
        .await
        .unwrap_err();
    assert_eq!(e.kind, FlowErrorKind::Dns);
    let _ = &s.config;
}

#[tokio::test]
async fn batches_arrive_per_family() {
    use futures_util::StreamExt;
    let (_local, remote, text) = servers().await;
    let mut slow_v6 = Reply::ips(&["192.0.2.1", "2001:db8::1"]);
    slow_v6.delay = Duration::from_millis(150);
    remote.behavior.set("dual.test", slow_v6);
    let s = setup(&text, DnsOptions::default());
    let resolver = s.dns.resolver(Origin::Route);
    let name = DomainName::new("dual.test").unwrap();
    let batches: Vec<_> = resolver
        .resolve_batches(&name, ResolveStrategy::PreferIpv6)
        .collect()
        .await;
    assert_eq!(batches.len(), 2);
    let mut all: Vec<IpAddr> = batches.into_iter().flat_map(|b| b.unwrap()).collect();
    all.sort();
    assert_eq!(all, [ip("192.0.2.1"), ip("2001:db8::1")]);
    let only = resolver
        .resolve_batches(&name, ResolveStrategy::Ipv4Only)
        .collect::<Vec<_>>()
        .await;
    assert_eq!(only.len(), 1);
}

#[tokio::test]
async fn traced_lookups_report_the_server_answer_and_cache() {
    use futures_util::StreamExt;
    use std::sync::Mutex;
    let (_local, remote, text) = servers().await;
    remote
        .behavior
        .set("traced.test", Reply::ips(&["192.0.2.7"]));
    let s = setup(&text, DnsOptions::default());
    let resolver = s.dns.resolver(Origin::Route);
    let name = DomainName::new("traced.test").unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    let trace: rivulet_core::flow::LookupTrace =
        Arc::new(move |lookup| sink.lock().unwrap().push(lookup));
    let batches: Vec<_> = resolver
        .resolve_batches_traced(&name, ResolveStrategy::Ipv4Only, Some(trace.clone()))
        .collect()
        .await;
    assert_eq!(batches.len(), 1);
    let again = resolver
        .resolve_traced(&name, ResolveStrategy::Ipv4Only, Some(trace))
        .await
        .unwrap();
    assert_eq!(again, [ip("192.0.2.7")]);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    let (first, second) = (&seen[0], &seen[1]);
    assert_eq!(first.query_type, "A");
    assert_eq!(first.server.as_ref().map(|t| t.as_str()), Some("remote"));
    assert_eq!(first.addresses, [ip("192.0.2.7")]);
    assert!(first.ttl.is_some());
    assert!(!first.cached, "asked upstream");
    assert!(second.cached, "answered from the cache");
}

fn request(n: &str, t: RecordType, edns: bool) -> Message {
    let mut m = Message::new(4242, MessageType::Query, OpCode::Query);
    m.metadata.recursion_desired = true;
    m.add_query(HQuery::query(name(n), t));
    if edns {
        m.set_edns(Edns::new());
    }
    m
}
fn client() -> ClientInfo {
    ClientInfo {
        inbound: Some(tag("dns-in")),
        source: "127.0.0.1:5000".parse().unwrap(),
        network: Network::Udp,
        mode: None,
    }
}

#[tokio::test]
async fn unknown_edns_versions_are_refused_with_the_known_one() {
    let (_local, remote, text) = servers().await;
    let s = setup(&text, DnsOptions::default());
    let mut future = request("site.test", RecordType::A, true);
    future.edns.as_mut().unwrap().set_version(1);
    let reply = s.dns.handle(&future, &client()).await.unwrap();
    // The code does not fit the header; its upper bits travel in OPT.
    let reply = Message::from_vec(&reply.to_vec().unwrap()).unwrap();
    assert_eq!(u16::from(reply.metadata.response_code), 16);
    assert_eq!(reply.edns.as_ref().map(|e| e.version()), Some(0));
    assert!(reply.answers.is_empty());
    assert_eq!(remote.behavior.queries(), 0, "nothing was resolved");
}

#[tokio::test]
async fn hijacked_queries_follow_strategy_and_reject_https() {
    let (_local, remote, text) = servers().await;
    remote
        .behavior
        .set("site.test", Reply::ips(&["192.0.2.30", "2001:db8::30"]));
    let reverse = Arc::new(ReverseMap::new(ReverseOptions::default()));
    let options = DnsOptions {
        hijack_strategy: Some(ResolveStrategy::Ipv4Only),
        reverse: Some(reverse.clone()),
        ..Default::default()
    };
    let s = setup(&text, options);
    let dns = &s.dns;
    let reply = dns
        .handle(&request("Site.Test", RecordType::A, true), &client())
        .await
        .unwrap();
    assert_eq!(reply.metadata.id, 4242);
    assert_eq!(reply.queries[0].name().to_ascii(), "Site.Test");
    assert!(reply.edns.is_some() && reply.metadata.recursion_available);
    assert_eq!(rivulet_dns::addresses(&reply), [ip("192.0.2.30")]);
    // The answer feeds the reverse mapping.
    let DomainFact::Candidates(list) = reverse.lookup(ip("192.0.2.30")) else {
        panic!("no candidates")
    };
    assert_eq!(list[0].name.as_str(), "site.test");
    // ipv4_only: AAAA gets an empty NOERROR answer without an upstream query.
    let before = remote.behavior.queries();
    let aaaa = dns
        .handle(&request("site.test", RecordType::AAAA, false), &client())
        .await
        .unwrap();
    assert_eq!(aaaa.metadata.response_code, ResponseCode::NoError);
    assert!(aaaa.answers.is_empty() && aaaa.edns.is_none());
    let https = dns
        .handle(&request("site.test", RecordType::HTTPS, false), &client())
        .await
        .unwrap();
    assert!(https.answers.is_empty());
    assert_eq!(remote.behavior.queries(), before);
    // Outside hijack the strategy does not apply.
    let route = dns
        .query(&query("site.test", RecordType::AAAA, Origin::Route))
        .await;
    assert_eq!(answer_ips(&route), [ip("2001:db8::30")]);
    // Rejections map to REFUSED or no reply; failures to SERVFAIL.
    let refused = dns
        .handle(&request("t.test", RecordType::TXT, false), &client())
        .await
        .unwrap();
    assert_eq!(refused.metadata.response_code, ResponseCode::Refused);
    assert!(
        dns.handle(&request("a.blocked.test", RecordType::A, false), &client())
            .await
            .is_none()
    );
    // HTTPS can be allowed.
    let s = setup(
        &text,
        DnsOptions {
            reject_https: false,
            ..Default::default()
        },
    );
    let explanation = s
        .dns
        .explain(&query("site.test", RecordType::HTTPS, Origin::Hijack))
        .await
        .1;
    assert_eq!(explanation.shortcut, None);
}

#[tokio::test]
async fn hosts_answer_before_rules_for_every_origin() {
    let reverse = Arc::new(ReverseMap::new(ReverseOptions::default()));
    let options = DnsOptions {
        hosts: BTreeMap::from([
            (
                "fixed.test".into(),
                vec![ip("192.0.2.10"), ip("2001:db8::10")],
            ),
            ("empty.test".into(), vec![]),
        ]),
        system_hosts: Some(Arc::new(RwLock::new(SystemHosts::parse(
            b"192.0.2.20 fixed.test empty.test system.test\n2001:db8::20 system.test\n",
        )))),
        reverse: Some(reverse.clone()),
        ..Default::default()
    };
    let config = r#"{
        "nodes": [{"type": "direct", "name": "direct"}],
        "final": "direct",
        "dns": {"rules": [{"domain_suffix": "test", "action": "reject"}]}
    }"#;
    let s = setup(config, options.clone());
    for origin in [Origin::Hijack, Origin::Route, Origin::Outbound] {
        for (name, kind, source, expected) in [
            (
                "Fixed.Test.",
                RecordType::A,
                HostsSource::Config,
                vec![ip("192.0.2.10")],
            ),
            (
                "fixed.test",
                RecordType::AAAA,
                HostsSource::Config,
                vec![ip("2001:db8::10")],
            ),
            ("fixed.test", RecordType::HTTPS, HostsSource::Config, vec![]),
            ("empty.test", RecordType::A, HostsSource::Config, vec![]),
            (
                "system.test",
                RecordType::A,
                HostsSource::System { lines: vec![1] },
                vec![ip("192.0.2.20")],
            ),
            (
                "system.test",
                RecordType::AAAA,
                HostsSource::System { lines: vec![2] },
                vec![ip("2001:db8::20")],
            ),
            (
                "system.test",
                RecordType::TXT,
                HostsSource::System { lines: vec![1, 2] },
                vec![],
            ),
        ] {
            let (answer, trace) = s.dns.explain(&query(name, kind, origin)).await;
            assert_eq!(answer_ips(&answer), expected);
            assert_eq!(trace.hosts, Some(source));
            assert_eq!(trace.result.rcode.as_deref(), Some("noerror"));
            assert_eq!(trace.result.ttl, (!expected.is_empty()).then_some(10));
            assert!(trace.rules.is_none() && trace.cache.is_none());
        }
        assert!(matches!(
            s.dns
                .query(&query("sub.fixed.test", RecordType::A, origin))
                .await,
            Outcome::Refused
        ));
    }
    let DomainFact::Candidates(names) = reverse.lookup(ip("192.0.2.20")) else {
        panic!("missing reverse mapping")
    };
    assert_eq!(names[0].name.as_str(), "system.test");

    for (strategy, excluded, allowed) in [
        (ResolveStrategy::Ipv4Only, RecordType::AAAA, RecordType::A),
        (ResolveStrategy::Ipv6Only, RecordType::A, RecordType::AAAA),
    ] {
        let s = setup(
            config,
            DnsOptions {
                hijack_strategy: Some(strategy),
                ..options.clone()
            },
        );
        for origin in [Origin::Hijack, Origin::Route, Origin::Outbound] {
            for name in ["fixed.test", "system.test"] {
                let (answer, trace) = s.dns.explain(&query(name, excluded, origin)).await;
                assert!(answer_ips(&answer).is_empty());
                assert_eq!(trace.result.rcode.as_deref(), Some("noerror"));
                assert!(trace.hosts.is_some());
                let answer = s.dns.query(&query(name, allowed, origin)).await;
                assert_eq!(answer_ips(&answer).len(), 1);
            }
        }
    }
}

#[tokio::test]
async fn explanations_show_rules_servers_cache_and_group() {
    let (local, remote, text) = servers().await;
    local
        .behavior
        .set("poisoned.cn.test", Reply::ips(&["203.0.113.66"]));
    remote
        .behavior
        .set("poisoned.cn.test", Reply::ips(&["198.51.100.66"]));
    let s = setup(&text, DnsOptions::default());
    let q = query("poisoned.cn.test", RecordType::A, Origin::Route);
    let (_, first) = s.dns.explain(&q).await;
    assert!(
        matches!(&first.selection, Some(Selection::Server { server }) if server.as_str() == "cn")
    );
    assert_eq!(first.cache, Some(CacheStatus::Miss));
    let servers: Vec<_> = first.servers.iter().map(|v| v.info.tag.as_str()).collect();
    assert_eq!(servers, ["cn", "local", "remote"]);
    assert!(first.servers[1].plaintext_direct && first.servers[1].egress == "direct");
    let json = serde_json::to_value(&first).unwrap();
    assert_eq!(json["group"]["outcome"], "otherwise");
    assert_eq!(json["group"]["members"][0]["accepted"], false);
    assert_eq!(json["result"]["addresses"][0], "198.51.100.66");
    let rules = json["rules"]["events"].as_array().unwrap();
    assert_eq!(rules.len(), 4);
    assert_eq!(rules[3]["result"], "matched");
    let (_, second) = s.dns.explain(&q).await;
    assert_eq!(second.cache, Some(CacheStatus::Hit));
    assert!(second.group.is_none());
    assert_eq!(first.answer_server.as_ref().unwrap().as_str(), "remote");
    assert_eq!(second.answer_server, first.answer_server);
    // Underscore labels are domain names, so service names go through the
    // rules: the TXT rejection now applies to them.
    let (_, odd) = s
        .dns
        .explain(&query(
            "_dmarc.example.test",
            RecordType::TXT,
            Origin::Hijack,
        ))
        .await;
    assert_eq!(odd.shortcut, None);
    assert!(odd.rules.is_some());
    assert!(matches!(
        &odd.selection,
        Some(Selection::Reject { method: "refused" })
    ));
    let value: Value = serde_json::to_value(&odd).unwrap();
    assert_eq!(value["origin"], "hijack");
}

#[tokio::test]
async fn nested_groups_and_network_change() {
    let a = TestServer::start().await;
    let b = TestServer::start().await;
    a.behavior.set("x.test", Reply::ips(&["203.0.113.1"]));
    b.behavior.set("x.test", Reply::ips(&["198.51.100.2"]));
    let text = format!(
        r#"{{"nodes": [{{"type": "direct", "name": "direct"}}], "final": "direct",
            "dns": {{"servers": [
              {{"type": "udp", "name": "a", "server": "127.0.0.1", "port": {}}},
              {{"type": "tcp", "name": "b", "server": "127.0.0.1", "port": {}}},
              {{"type": "group", "name": "inner", "servers": ["b"], "accept": {{"any_ip": {{"ip_cidr": "198.51.100.0/24"}}}}}},
              {{"type": "group", "name": "outer", "servers": ["a"], "otherwise": "inner",
                "accept": {{"all_ips": {{"ip_is_private": true}}}}}}
            ], "final": "outer"}}}}"#,
        a.addr.port(),
        b.addr.port()
    );
    let s = setup(&text, DnsOptions::default());
    let (outcome, explanation) = s
        .dns
        .explain(&query("x.test", RecordType::A, Origin::Route))
        .await;
    assert_eq!(answer_ips(&outcome), [ip("198.51.100.2")]);
    let json = serde_json::to_value(&explanation).unwrap();
    assert_eq!(json["group"]["otherwise"]["group"]["outcome"], "selected");
    assert_eq!(explanation.answer_server.as_ref().unwrap().as_str(), "b");
    assert_eq!(s.dns.cache().stats().entries, 1);
    s.dns.network_changed();
    assert_eq!(s.dns.cache().stats().entries, 0);
}

#[tokio::test]
async fn inbound_answers_udp_and_tcp() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (_local, remote, text) = servers().await;
    remote
        .behavior
        .set("site.test", Reply::ips(&["192.0.2.40"]));
    let many: Vec<String> = (1..=60).map(|i| format!("192.0.2.{i}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    remote.behavior.set("big.test", Reply::ips(&many));
    let s = setup(&text, DnsOptions::default());
    let ctx = build_context(CountingDialer::new()).with_tag(tag("dns-in"));
    let cancel = ctx.cancel.clone();
    let inbound = Arc::new(
        DnsInbound::new(
            "127.0.0.1:0".parse().unwrap(),
            &ctx,
            Arc::new(s.dns.clone()),
        )
        .unwrap(),
    );
    let addr = inbound.local_addr();
    let task = tokio::spawn({
        let inbound = inbound.clone();
        async move { inbound.serve().await }
    });
    let udp = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    udp.send_to(
        &request("site.test", RecordType::A, false).to_vec().unwrap(),
        addr,
    )
    .await
    .unwrap();
    let mut buf = vec![0; 4096];
    let n = udp.recv(&mut buf).await.unwrap();
    let reply = Message::from_vec(&buf[..n]).unwrap();
    assert_eq!(rivulet_dns::addresses(&reply), [ip("192.0.2.40")]);
    // Too large for 512 bytes: truncated over UDP, complete over TCP.
    udp.send_to(
        &request("big.test", RecordType::A, false).to_vec().unwrap(),
        addr,
    )
    .await
    .unwrap();
    let n = udp.recv(&mut buf).await.unwrap();
    let reply = Message::from_vec(&buf[..n]).unwrap();
    assert!(reply.metadata.truncation && n <= 512);
    let mut tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    for _ in 0..2 {
        let bytes = request("big.test", RecordType::A, false).to_vec().unwrap();
        tcp.write_all(&(bytes.len() as u16).to_be_bytes())
            .await
            .unwrap();
        tcp.write_all(&bytes).await.unwrap();
    }
    for _ in 0..2 {
        let len = tcp.read_u16().await.unwrap();
        let mut frame = vec![0; len.into()];
        tcp.read_exact(&mut frame).await.unwrap();
        assert_eq!(
            rivulet_dns::addresses(&Message::from_vec(&frame).unwrap()).len(),
            60
        );
    }
    cancel.cancel();
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn dns_inbound_hands_its_sockets_to_the_replacement() {
    use rivulet_core::component::Inbound;
    let (_local, _remote, text) = servers().await;
    let s = setup(&text, DnsOptions::default());
    let handler: Arc<dyn rivulet_dns::QueryHandler> = Arc::new(s.dns.clone());
    let ctx = build_context(CountingDialer::new());
    let first = DnsInbound::new("127.0.0.1:0".parse().unwrap(), &ctx, handler.clone()).unwrap();
    let resource = first.handoff().unwrap();
    // The configured port 0 and the bound port both match the inherited sockets.
    for listen in ["127.0.0.1:0".parse().unwrap(), first.local_addr()] {
        let next = DnsInbound::new(
            listen,
            &ctx.clone().with_inherited(resource.clone()),
            handler.clone(),
        )
        .unwrap();
        assert_eq!(next.local_addr(), first.local_addr());
        assert!(Arc::ptr_eq(&next.handoff().unwrap(), &resource));
    }
    // Another address binds its own sockets.
    let other = DnsInbound::new(
        "127.0.0.1:0".parse().unwrap(),
        &ctx.clone().with_inherited(Arc::new(5u8)),
        handler,
    )
    .unwrap();
    assert_ne!(other.local_addr(), first.local_addr());
}

#[tokio::test]
async fn dns_inbound_stop_listening_releases_udp_and_tcp() {
    use rivulet_core::component::Inbound;
    let (_local, remote, text) = servers().await;
    remote
        .behavior
        .set("site.test", Reply::ips(&["192.0.2.40"]));
    let s = setup(&text, DnsOptions::default());
    let ctx = build_context(CountingDialer::new());
    let inbound = Arc::new(
        DnsInbound::new(
            "127.0.0.1:0".parse().unwrap(),
            &ctx,
            Arc::new(s.dns.clone()),
        )
        .unwrap(),
    );
    let addr = inbound.local_addr();
    let task = tokio::spawn({
        let inbound = inbound.clone();
        async move { inbound.serve().await }
    });
    let udp = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let query = request("site.test", RecordType::A, false).to_vec().unwrap();
    udp.send_to(&query, addr).await.unwrap();
    let mut buf = vec![0; 4096];
    udp.recv(&mut buf).await.unwrap();
    inbound.stop_listening();
    // Both loops end, although the lifetime token never fired.
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("serve did not end")
        .unwrap()
        .unwrap();
    assert!(!ctx.cancel.is_cancelled());
    assert!(tokio::net::TcpStream::connect(addr).await.is_err());
    // The UDP port is free again: it can be bound while the instance lives.
    std::net::UdpSocket::bind(addr).expect("UDP port still bound");
    // A later run serves nothing and returns at once.
    tokio::time::timeout(Duration::from_secs(5), inbound.serve())
        .await
        .expect("serve after stop_listening did not return")
        .unwrap();
}

#[tokio::test]
async fn routing_uses_the_first_nonempty_family_without_waiting_for_slow_dns() {
    let (a, aaaa, text) = servers().await;
    let name = DomainName::new("dual.test").unwrap();
    a.behavior.set(name.as_str(), Reply::ips(&["192.0.2.1"]));
    let mut slow = Reply::ips(&["2001:db8::1"]);
    slow.delay = Duration::from_secs(2);
    aaaa.behavior.set(name.as_str(), slow);
    let cfg = text.replace(
        r#"{"name": "no txt""#,
        r#"{"query_type":"A","server":"local"},{"name": "no txt""#,
    );
    let s = setup(&cfg, DnsOptions::default());
    let answer = tokio::time::timeout(
        Duration::from_secs(1),
        s.dns.lookup(
            &name,
            ResolveStrategy::PreferIpv6,
            Origin::Route,
            &FlowFacts::default(),
        ),
    )
    .await
    .unwrap();
    assert_eq!(answer.result.unwrap(), [ip("192.0.2.1")]);
    assert_eq!(answer.servers, [tag("local")]);
    assert!(!answer.network_only);
    let bounded = s
        .dns
        .lookup_until(
            &name,
            ResolveStrategy::PreferIpv6,
            Origin::Route,
            &FlowFacts::default(),
            Some(tokio::time::Instant::now() + Duration::from_millis(20)),
        )
        .await;
    assert_eq!(bounded.result.unwrap(), [ip("192.0.2.1")]);
}

/// A server that filters turns some names away and answers the others; one
/// that turns everything away does not work.
#[tokio::test]
async fn a_name_a_working_server_turns_away_is_blocked() {
    let (local, remote, text) = servers().await;
    let s = setup(&text, DnsOptions::default());
    let refused = Reply {
        rcode: ResponseCode::Refused,
        ..Reply::ips(&[])
    };
    local.behavior.set("ads.test", refused.clone());
    local.behavior.set("early.test", refused);
    local.behavior.set("nowhere.test", Reply::ips(&["0.0.0.0"]));
    local.behavior.set("site.test", Reply::ips(&["192.0.2.7"]));
    // The rules ask the other server.
    remote.behavior.set(
        "ads.test",
        Reply {
            rcode: ResponseCode::Refused,
            ..Reply::ips(&[])
        },
    );
    remote
        .behavior
        .set("nowhere.test", Reply::ips(&["0.0.0.0"]));
    remote.behavior.set("site.test", Reply::ips(&["192.0.2.7"]));
    let resolve = async |name: &str, origin: Origin| {
        s.dns
            .resolve(
                &DomainName::new(name).unwrap(),
                ResolveStrategy::Ipv4Only,
                origin,
                &FlowFacts::default(),
            )
            .await
    };
    let code = |result: Result<Vec<IpAddr>, FlowError>| {
        let error = result.unwrap_err();
        assert_eq!(error.kind, FlowErrorKind::Dns);
        error.reason().map(|r| r.code.as_str().to_owned())
    };
    // It may refuse everything as far as anyone knows.
    assert_eq!(
        code(resolve("early.test", Origin::Outbound).await).as_deref(),
        Some("dns.response_error")
    );
    assert_eq!(
        resolve("site.test", Origin::Outbound).await.unwrap(),
        [ip("192.0.2.7")]
    );
    for name in ["ads.test", "nowhere.test"] {
        assert_eq!(
            code(resolve(name, Origin::Outbound).await).as_deref(),
            Some("dns.blocked"),
            "{name}"
        );
    }
    // For the rules a refusal says no less, and an address is an address.
    assert_eq!(
        resolve("site.test", Origin::Route).await.unwrap(),
        [ip("192.0.2.7")]
    );
    assert_eq!(
        code(resolve("ads.test", Origin::Route).await).as_deref(),
        Some("dns.blocked")
    );
    assert_eq!(
        resolve("nowhere.test", Origin::Route).await.unwrap(),
        [ip("0.0.0.0")]
    );
    // A node's own name is no advertisement: that is a failure.
    let node = s
        .dns
        .for_purpose(rivulet_core::flow::ResolvePurpose::NodeServer);
    let error = node
        .resolve(
            &DomainName::new("ads.test").unwrap(),
            ResolveStrategy::Ipv4Only,
            Origin::Outbound,
            &FlowFacts::default(),
        )
        .await;
    assert_eq!(code(error).as_deref(), Some("dns.response_error"));
}

#[tokio::test]
async fn implicit_proxy_dns_is_scoped_to_the_concrete_dialer() {
    use rivulet_core::flow::ResolvePurpose;
    use rivulet_dns::{Destination, DestinationPolicy, FakeIpStore};
    let local = Fake::new("network-dns", FakeReply::ips(&["192.0.2.99"]));
    let options = DnsOptions {
        network_dns: Some(local.clone()),
        destination: Some(DestinationPolicy {
            routes: rivulet_route::Table::traffic(
                &rivulet_config::rules::Policy {
                    fallback: Some(tag("one")),
                    ..Default::default()
                },
                &BTreeMap::new(),
            )
            .unwrap(),
            pool: Arc::new(FakeIpStore::destination_pool()),
            outbound: Arc::new(|_| Destination::Proxy),
        }),
        ..Default::default()
    };
    let dns = Dns::new(
        &Default::default(),
        &BTreeMap::new(),
        Default::default(),
        Default::default(),
        Cache::default(),
        options,
    )
    .unwrap();
    let a = Fake::new(
        "doh",
        FakeReply::ips(&["192.0.2.1", "2001:db8::1"]).after(10),
    );
    let b = Fake::new("doh", FakeReply::ips(&["192.0.2.2"]).after(10));
    let name = DomainName::new("video.example").unwrap();
    let bind = |id, via, server: Arc<Fake>| {
        dns.clone()
            .for_proxy(id, &tag(via), || Ok(server))
            .unwrap()
            .resolver(Origin::Outbound)
    };
    let lookup = async |resolver: Arc<dyn rivulet_core::component::Resolver>| {
        resolver.resolve(&name, ResolveStrategy::Ipv4Only).await
    };
    let direct = dns.resolver(Origin::Outbound);
    assert_eq!(lookup(direct.clone()).await.unwrap(), [ip("192.0.2.99")]);
    let first = bind(1, "one", a.clone());
    let second = bind(2, "two", b.clone());
    let (left, right) = tokio::join!(lookup(first.clone()), lookup(second));
    assert_eq!(left.unwrap(), [ip("192.0.2.1")]);
    assert_eq!(right.unwrap(), [ip("192.0.2.2")]);
    let trace: rivulet_core::flow::LookupTrace = Arc::new(|facts| {
        assert_eq!(facts.server, Some(tag("doh")));
        assert_eq!(facts.via, Some(tag("one")));
        assert!(facts.cached);
    });
    assert_eq!(
        first
            .resolve_traced(&name, ResolveStrategy::Ipv4Only, Some(trace))
            .await
            .unwrap(),
        [ip("192.0.2.1")]
    );
    assert_eq!(
        first
            .resolve(&name, ResolveStrategy::Ipv6Only)
            .await
            .unwrap(),
        [ip("2001:db8::1")]
    );
    assert_eq!((local.calls(), a.calls(), b.calls()), (1, 2, 1));
    assert_eq!(
        lookup(bind(3, "one", b.clone())).await.unwrap(),
        [ip("192.0.2.2")]
    );
    assert_eq!(lookup(direct).await.unwrap(), [ip("192.0.2.99")]);
    assert_eq!(dns.cache().export().len(), 1);
    let failed = Fake::new(
        "doh",
        FakeReply {
            error: Some(FlowErrorKind::Timeout),
            ..FakeReply::ips(&[])
        },
    );
    assert!(lookup(bind(4, "offline", failed)).await.is_err());
    assert_eq!(local.calls(), 1);
    let node = dns
        .for_purpose(ResolvePurpose::NodeServer)
        .resolver(Origin::Outbound);
    assert_eq!(lookup(node).await.unwrap(), [ip("192.0.2.99")]);
    assert_eq!(local.calls(), 2);
}

#[tokio::test]
async fn explicit_dns_does_not_build_an_implicit_proxy_server() {
    let (local, _remote, text) = servers().await;
    local
        .behavior
        .set("explicit.test", Reply::ips(&["192.0.2.17"]));
    let dns = setup(&text, DnsOptions::default())
        .dns
        .for_proxy(1, &tag("leaf"), || panic!("unexpected default"))
        .unwrap();
    let answer = dns
        .resolver(Origin::Outbound)
        .resolve(
            &DomainName::new("explicit.test").unwrap(),
            ResolveStrategy::Ipv4Only,
        )
        .await
        .unwrap();
    assert_eq!(answer, [ip("192.0.2.17")]);
}
