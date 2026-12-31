//! DNS inside the engine: routing resolutions, cache flushing on reload, the
//! DNS inbound with the reverse mapping, `dns.query` and the DNS checks of
//! `config.plan`.
mod support;
use rivulet_control::{
    Event, EventKind, EventSource, Handler, Notice, RoutingProblem, Update,
    methods::{Reply, Request},
    types::{
        ConfigInput, DnsOrigin, DnsQuery, DomainSource, Explain, ExplainSubject, FlowFilter,
        FlowPage, FlowScope,
    },
};
use rivulet_core::{
    component::{
        BoxFuture,
        ComponentKind::{DnsServer as Dns, Inbound, Outbound},
    },
    error::FlowError,
};
use rivulet_dns::{
    PlatformAnswer, PlatformRecord, PlatformResolver, Question,
    hickory_proto::{
        op::{Message, MessageType, OpCode, Query},
        rr::{Name, RecordType},
    },
};
use rivulet_engine::{Engine, EngineError, Platform, PlatformNetwork, Registry};
use rivulet_proto_socks::SocksFactory;
use serde_json::{Value, json};
use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
};
use support::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
};

/// A port free for both UDP and TCP a moment ago.
fn free_port() -> u16 {
    loop {
        let udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = udp.local_addr().unwrap().port();
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

fn query(engine: &Engine, domain: &str) -> impl Future<Output = Value> {
    let engine = engine.clone();
    let request = DnsQuery {
        domain: domain.into(),
        query_type: None,
        origin: None,
    };
    async move { engine.dns_query(&request).await.unwrap() }
}

/// Asks a DNS inbound over UDP; none when it does not answer in time.
async fn ask(addr: SocketAddr, name: &str) -> Option<Vec<IpAddr>> {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut m = Message::new(7, MessageType::Query, OpCode::Query);
    m.metadata.recursion_desired = true;
    m.add_query(Query::query(Name::from_ascii(name).unwrap(), RecordType::A));
    socket.send_to(&m.to_vec().unwrap(), addr).await.unwrap();
    let mut buf = vec![0; 4096];
    let n = tokio::time::timeout(std::time::Duration::from_millis(500), socket.recv(&mut buf))
        .await
        .ok()?
        .unwrap();
    Some(rivulet_dns::addresses(
        &Message::from_vec(&buf[..n]).unwrap(),
    ))
}

#[tokio::test]
async fn route_resolution_goes_through_dns_and_is_explained() {
    let dns = DnsServer::start().await;
    dns.set("app.test", &["127.0.0.1"]);
    let config = json!({

        "nodes": [{"type": "fake", "name": "a", "label": "a"}, {"type": "fake", "name": "b", "label": "b"}],
        "rules": [{"ip_cidr": "127.0.0.0/8", "resolve": true, "to": "a"}], "final": "b",
        "dns": {
            "servers": [dns.entry("local")],
            "rules": [{"origin": ["outbound"], "action": "reject"}],
            "final": "local",
        },
    });
    let f = start_listening(&config.to_string()).await;
    let (_client, remote) = f.connect("L1", domain("app.test", 80)).await;
    assert_eq!(remote.name, "a");
    let Reply::FlowsList(list) = f
        .engine
        .handle(Request::FlowsList(FlowPage {
            scope: Default::default(),
            offset: 0,
            limit: 10,
            filter: FlowFilter::default(),
            sort: Default::default(),
            since_ms: None,
            until_ms: None,
        }))
        .await
        .unwrap()
    else {
        unreachable!()
    };
    let Reply::RouteExplain(explain) = f
        .engine
        .handle(Request::RouteExplain(Explain::from(
            ExplainSubject::FlowId(list.flows[0].id),
        )))
        .await
        .unwrap()
    else {
        unreachable!()
    };
    let resolution = &explain["resolution"];
    assert_eq!(resolution["name"], "app.test");
    assert_eq!(resolution["servers"], json!(["local"]));
    assert_eq!(resolution["result"]["addresses"], json!(["127.0.0.1"]));
    // The query carried origin `route`: the rule rejecting `outbound` did not apply.
    assert!(dns.queries("app.test") >= 1);
}

/// The log has a line for a name the rules could not have resolved, and one
/// only until it is. A name that is not there is an answer.
#[tokio::test]
async fn a_name_that_fails_is_said_once_and_one_that_is_not_there_never() {
    let dns = DnsServer::start().await;
    let config = json!({
        "nodes": [{"type": "fake", "name": "a", "label": "a"}],
        "rules": [{"ip_cidr": "127.0.0.0/8", "resolve": true, "to": "a"}], "final": "a",
        "dns": {"servers": [dns.entry("local")], "final": "local"},
    });
    let f = start_listening(&config.to_string()).await;
    let mut problems = f.engine.events().subscribe(&[EventKind::RoutingProblem]);
    drop(f.connect("L1", domain("nowhere.test", 80)).await);
    dns.fail(true);
    for name in ["one.test", "two.test", "one.test", "two.test"] {
        drop(f.connect("L1", domain(name, 80)).await);
    }
    dns.fail(false);
    drop(f.connect("L1", domain("one.test", 80)).await);
    let mut said = Vec::new();
    while let Ok(update) =
        tokio::time::timeout(std::time::Duration::from_millis(50), problems.recv()).await
    {
        let Update::Event(Notice {
            event: Event::RoutingProblem(RoutingProblem::ResolveFailed { name, .. }),
            ..
        }) = update
        else {
            panic!("{update:?}")
        };
        said.push(name);
    }
    assert_eq!(said, ["one.test", "two.test"]);
}

fn two_servers(a: &DnsServer, b: &DnsServer, b_timeout: &str) -> String {
    let mut b_entry = b.entry("b");
    b_entry["timeout"] = json!(b_timeout);
    json!({
        "nodes": [{"type": "fake", "name": "out", "label": "out"}],
        "final": "out",
        "dns": {
            "servers": [a.entry("a"), b_entry],
            "rules": [{"domain_suffix": ["a.test"], "server": "a"}],
            "final": "b",
        },
    })
    .to_string()
}

#[tokio::test]
async fn reload_flushes_only_the_changed_server() {
    let (a, b) = (DnsServer::start().await, DnsServer::start().await);
    a.set("x.a.test", &["192.0.2.1"]);
    b.set("y.b.test", &["192.0.2.2"]);
    let f = start_listening(&two_servers(&a, &b, "5s")).await;
    for name in ["x.a.test", "y.b.test"] {
        let first = query(&f.engine, name).await;
        assert_eq!(first["cache"], "miss", "{first}");
        assert_eq!(query(&f.engine, name).await["cache"], "hit");
    }
    let server_a = f.instance(Dns, "a");
    f.apply(&two_servers(&a, &b, "4s"), None).await.unwrap();
    assert_eq!(
        server_a,
        f.instance(Dns, "a"),
        "unchanged servers are reused"
    );
    let after = query(&f.engine, "x.a.test").await;
    assert_eq!(after["cache"], "hit", "{after}");
    let after = query(&f.engine, "y.b.test").await;
    assert_eq!(after["cache"], "miss", "{after}");
    assert_eq!(after["result"]["addresses"], json!(["192.0.2.2"]));
    assert_eq!((a.queries("x.a.test"), b.queries("y.b.test")), (1, 2));
    // dns.query takes a record type and an origin.
    let explanation = f
        .engine
        .dns_query(&DnsQuery {
            domain: "x.a.test".into(),
            query_type: Some("aaaa".into()),
            origin: Some(DnsOrigin::Hijack),
        })
        .await
        .unwrap();
    assert_eq!(
        (&explanation["query_type"], &explanation["origin"]),
        (&json!("AAAA"), &json!("hijack"))
    );
    assert_eq!(explanation["servers"][0]["name"], "a");
    assert!(matches!(
        f.engine
            .dns_query(&DnsQuery {
                domain: "x.a.test".into(),
                query_type: Some("NOPE".into()),
                origin: None,
            })
            .await,
        Err(EngineError::InvalidRequest(_))
    ));
}

fn inbound_device(dns_port: u16, socks_port: u16) -> serde_json::Value {
    json!({
        "inbounds": [
            {"type": "dns", "name": "dns-in", "listen": "127.0.0.1", "listen_port": dns_port},
            {"type": "socks", "name": "socks-in", "listen": "127.0.0.1", "listen_port": socks_port},
        ]
    })
}

fn inbound_config(upstream: &DnsServer) -> String {
    json!({
        "nodes": [{"type": "direct", "name": "direct"}, {"type": "block", "name": "block"}],
        "rules": [{"domain_suffix": ["site.test"], "to": "direct"}], "final": "block",
        "dns": {"servers": [upstream.entry("up")], "final": "up"},
    })
    .to_string()
}

/// SOCKS5 CONNECT to a numeric IPv4 target without authentication; returns
/// the reply code.
async fn socks_connect(proxy: SocketAddr, target: SocketAddr) -> (TcpStream, u8) {
    let mut client = tokio::time::timeout(WAIT, async {
        loop {
            if let Ok(s) = TcpStream::connect(proxy).await {
                return s;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    client.write_all(&[5, 1, 0]).await.unwrap();
    let mut reply = [0; 2];
    client.read_exact(&mut reply).await.unwrap();
    let SocketAddr::V4(target) = target else {
        unreachable!()
    };
    let mut request = vec![5, 1, 0, 1];
    request.extend_from_slice(&target.ip().octets());
    request.extend_from_slice(&target.port().to_be_bytes());
    client.write_all(&request).await.unwrap();
    let mut reply = [0; 10];
    client.read_exact(&mut reply).await.unwrap();
    (client, reply[1])
}

#[tokio::test]
async fn dns_inbound_feeds_the_reverse_mapping_for_numeric_targets() {
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = server.local_addr().unwrap();
    let upstream = DnsServer::start().await;
    upstream.set("www.site.test", &["127.0.0.1"]);
    let (dns_port, socks_port) = (free_port(), free_port());
    let mut registry = Registry::new();
    registry.register_inbound(SocksFactory).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let opts = options(&dir);
    support::write_device(&opts, &inbound_device(dns_port, socks_port));
    let engine = Engine::start(registry, opts, &inbound_config(&upstream))
        .await
        .unwrap();
    let socks: SocketAddr = ([127, 0, 0, 1], socks_port).into();
    let dns_in: SocketAddr = ([127, 0, 0, 1], dns_port).into();
    // The client asks for an IP the mapping does not know: final blocks it.
    let (_c, code) = socks_connect(socks, target).await;
    assert_ne!(code, 0);
    // The DNS inbound answers through the engine's DNS and records the answer.
    assert_eq!(
        ask(dns_in, "www.site.test").await,
        Some(vec!["127.0.0.1".parse().unwrap()])
    );
    let Ok(Reply::StatsGet(stats)) = engine
        .handle(Request::StatsGet(rivulet_control::types::StatsQuery {
            memory: Some(true),
        }))
        .await
    else {
        unreachable!()
    };
    let estimates = stats.memory_estimates.unwrap();
    assert!(estimates.dns_answers > 0 && estimates.dns_reverse > 0);
    // Now the same IP is routed by the name it was resolved from, and the
    // flow still connects to the IP.
    let (mut client, code) = socks_connect(socks, target).await;
    assert_eq!(code, 0);
    let (mut accepted, _) = tokio::time::timeout(WAIT, server.accept())
        .await
        .unwrap()
        .unwrap();
    client.write_all(b"hi").await.unwrap();
    let mut buf = [0; 2];
    accepted.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"hi");
    // The flow shows the name the mapping knows for its address; the
    // refused one before had none.
    let page = |scope| {
        Request::FlowsList(FlowPage {
            scope,
            offset: 0,
            limit: 10,
            filter: FlowFilter::default(),
            sort: Default::default(),
            since_ms: None,
            until_ms: None,
        })
    };
    let Ok(Reply::FlowsList(active)) = engine.handle(page(FlowScope::Active)).await else {
        unreachable!()
    };
    assert_eq!(
        (
            active.flows[0].domain.as_deref(),
            active.flows[0].domain_source
        ),
        (Some("www.site.test"), Some(DomainSource::Reverse))
    );
    let Ok(Reply::FlowsList(rejected)) = engine.handle(page(FlowScope::Rejected)).await else {
        unreachable!()
    };
    assert_eq!(rejected.flows[0].domain, None);

    // Changing the DNS servers keeps the inbound; it answers with the new one.
    let id = |kind, tag: &str| {
        engine
            .snapshot()
            .instance_id(&rivulet_config::ComponentId {
                kind,
                tag: rivulet_core::tag::Tag::new(tag).unwrap(),
            })
            .unwrap()
    };
    let inbound = id(Inbound, "dns-in");
    let other = DnsServer::start().await;
    other.set("new.site.test", &["192.0.2.80"]);
    let apply = |text: String| {
        let engine = engine.clone();
        async move {
            engine
                .apply(engine.generation(), &ConfigInput::Config(text), None, None)
                .await
                .unwrap()
        }
    };
    apply(inbound_config(&other)).await;
    assert_eq!(inbound, id(Inbound, "dns-in"));
    assert_eq!(
        ask(dns_in, "new.site.test").await,
        Some(vec!["192.0.2.80".parse().unwrap()])
    );
    // A new port rebuilds it there.
    let moved = free_port();
    engine
        .set_device(rivulet_control::types::DeviceUpdate {
            base_generation: engine.generation(),
            changes: inbound_device(moved, socks_port)
                .as_object()
                .unwrap()
                .clone(),
        })
        .await
        .unwrap();
    assert_ne!(inbound, id(Inbound, "dns-in"));
    let moved: SocketAddr = ([127, 0, 0, 1], moved).into();
    let answer = tokio::time::timeout(WAIT, async {
        loop {
            if let Some(ips) = ask(moved, "new.site.test").await {
                return ips;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(answer, ["192.0.2.80".parse::<IpAddr>().unwrap()]);
    let _ = id(Outbound, "direct");
    engine.shutdown();
}

fn proxied(rules: Value) -> String {
    json!({
        "nodes": [
            {"type": "fake", "name": "node", "label": "node", "server": "node.example:443"},
            {"type": "direct", "name": "direct"},
        ],
        "final": "node",
        "dns": {
            "servers": [
                {"type": "udp", "name": "local", "server": "192.168.1.1"},
                {"type": "doh", "name": "remote", "server": "dns.example", "detour": "node"},
                {"type": "group", "name": "cn", "servers": ["local"], "otherwise": "remote",
                 "accept": {"all_ips": {"not": {"ip_is_private": true}}}},
            ],
            "rules": rules,
            "final": "remote",
        },
    })
    .to_string()
}

#[tokio::test]
async fn plan_reports_dns_checks_and_cycles_are_rejected() {
    let f = start_listening(&proxied(
        json!([{"origin": ["outbound"], "server": "local"}]),
    ))
    .await;
    // An implicit network lookup has no edge to the proxied default server.
    let ordinary = proxied(json!([{"domain_suffix":["cn"],"server":"cn"}]));
    let preview = f.engine.plan(&ConfigInput::Config(ordinary)).await.unwrap();
    assert_eq!(preview.dns.unwrap()["dependencies"]["errors"], json!([]));
    // An explicit outbound rule can still create a cycle through the node.
    let cyclic = proxied(
        json!([{"domain_suffix": ["cn"], "server": "cn"},{"origin":"outbound","server":"remote"}]),
    );
    let preview = f
        .engine
        .plan(&ConfigInput::Config(cyclic.clone()))
        .await
        .unwrap();
    let dns = preview.dns.unwrap();
    let errors = dns["dependencies"]["errors"].as_array().unwrap();
    assert!(errors.iter().any(|e| e["error"] == "cycle"), "{errors:?}");
    // Leak report: the plaintext direct server and what reaches it.
    let leaks = dns["leaks"]["servers"].as_array().unwrap();
    assert_eq!(leaks.len(), 1);
    assert_eq!(leaks[0]["server"], "local");
    assert_eq!(leaks[0]["routes"][0]["rule"], 0);
    assert_eq!(leaks[0]["routes"][0]["via"], json!(["cn"]));
    // The cn group rejects private answers and no LAN rule comes first.
    let hints = dns["hints"].as_array().unwrap();
    assert_eq!(hints.len(), 1);
    assert_eq!(hints[0]["group"], "cn");
    match f.apply(&cyclic, None).await {
        Err(EngineError::Policy(m)) => assert!(m.contains("cycle"), "{m}"),
        other => panic!("{other:?}"),
    }
    // A LAN rule first removes the hint; the running configuration has no cycle.
    let fine = proxied(json!([
        {"origin": ["outbound"], "server": "local"},
        {"domain_suffix": ["lan", "local"], "server": "local"},
        {"domain_suffix": ["cn"], "server": "cn"},
    ]));
    let dns = f
        .engine
        .plan(&ConfigInput::Config(fine.clone()))
        .await
        .unwrap()
        .dns
        .unwrap();
    assert_eq!(dns["dependencies"]["errors"], json!([]));
    assert_eq!(dns["hints"], json!([]));
    f.apply(&fine, None).await.unwrap();
    // Startup refuses a cyclic configuration as well.
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(
        Engine::start(Hub::new().registry(), options(&dir), &cyclic).await,
        Err(EngineError::Policy(_))
    ));
}

#[tokio::test]
async fn accept_rule_set_changes_rebuild_the_group() {
    let a = DnsServer::start().await;
    a.set("x.test", &["192.0.2.1"]);
    let f = start_listening(
        &json!({
            "nodes": [{"type": "fake", "name": "out", "label": "out"}],
            "final": "out",
        })
        .to_string(),
    )
    .await;
    std::fs::write(
        f.dir.path().join("ok.json"),
        r#"{"version": 3, "rules": [{"ip_cidr": ["192.0.2.0/24"]}]}"#,
    )
    .unwrap();
    let config = json!({
        "nodes": [{"type": "fake", "name": "out", "label": "out"}],
        "final": "out", "rule_sets": [{"name": "ok", "type": "local", "format": "source", "path": "ok.json"}],
        "dns": {
            "servers": [a.entry("a"), {"type": "group", "name": "g", "servers": ["a"],
                "accept": {"all_ips": {"rule_set": "ok"}}}],
            "final": "g",
        },
    })
    .to_string();
    f.apply(&config, None).await.unwrap();
    let group = f.instance(Dns, "g");
    let member = f.instance(Dns, "a");
    assert_eq!(
        query(&f.engine, "x.test").await["group"]["outcome"],
        "selected"
    );
    // The rule set no longer admits the answer: the group is rebuilt, its
    // cache flushed, and the member is kept.
    std::fs::write(
        f.dir.path().join("ok.json"),
        r#"{"version": 3, "rules": [{"ip_cidr": ["198.51.100.0/24"]}]}"#,
    )
    .unwrap();
    assert!(f.engine.reload_files().await.unwrap());
    assert_ne!(group, f.instance(Dns, "g"));
    assert_eq!(member, f.instance(Dns, "a"));
    let after = query(&f.engine, "x.test").await;
    assert_eq!(after["cache"], "miss", "{after}");
    assert_eq!(after["group"]["outcome"], "not_accepted");
}

#[tokio::test]
async fn static_check_reports_counts_and_unknown_accept_rule_sets() {
    let registry = Hub::new().registry();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("ok.json"),
        r#"{"version": 3, "rules": [{"ip_cidr": ["192.0.2.0/24"]}]}"#,
    )
    .unwrap();
    let config = |set: &str| {
        format!(
            r#"{{
  "nodes": [{{"type": "fake", "name": "out", "label": "out"}}],
  "final": "out",
    "rule_sets": [{{"name": "ok", "type": "local", "format": "source", "path": "ok.json"}}],
  "dns": {{
    "servers": [
      {{"type": "udp", "name": "a", "server": "192.0.2.53"}},
      {{"type": "group", "name": "g", "servers": ["a"],
        "accept": {{"all_ips": {{"rule_set": "{set}"}}}}}}
    ],
    "final": "g"
  }}
}}"#
        )
    };
    let report = rivulet_engine::check(&registry, &config("ok"), Some(dir.path()))
        .await
        .unwrap();
    assert_eq!(
        (report.outbounds, report.dns_servers, report.rule_sets),
        (3, 2, 1)
    );
    assert!(report.dns["dependencies"].is_object());
    // An unknown rule set is a validation error with its location.
    match rivulet_engine::check(&registry, &config("missing"), Some(dir.path())).await {
        Err(EngineError::Invalid(list)) => {
            assert_eq!(list.len(), 1, "{list:?}");
            assert_eq!(list[0].path, "/dns/servers/1/accept/all_ips/rule_set");
            assert_eq!(list[0].line, 9);
            assert_eq!(list[0].message, "unknown rule set 'missing'");
        }
        other => panic!("{other:?}"),
    }
    // A cycle and an unreadable rule set are policy errors.
    let cyclic = proxied(json!([{"origin": "outbound", "server": "remote"}]));
    assert!(matches!(
        rivulet_engine::check(&registry, &cyclic, None).await,
        Err(EngineError::Policy(m)) if m.contains("cycle")
    ));
    let elsewhere = tempfile::tempdir().unwrap();
    assert!(matches!(
        rivulet_engine::check(&registry, &config("ok"), Some(elsewhere.path())).await,
        Err(EngineError::Policy(m)) if m.contains("rule set 'ok'")
    ));
}

#[tokio::test]
async fn suppress_https_records_can_be_turned_off() {
    let upstream = DnsServer::start().await;
    let config = |reject: Option<bool>| {
        let mut config = json!({
            "nodes": [{"type": "fake", "name": "out", "label": "out"}],
            "final": "out",
            "dns": {"servers": [upstream.entry("up")], "final": "up"},
        });
        if let Some(reject) = reject {
            config["dns"]["suppress_https_records"] = json!(reject);
        }
        config.to_string()
    };
    let f = start_listening(&config(None)).await;
    let https = DnsQuery {
        domain: "svc.test".into(),
        query_type: Some("HTTPS".into()),
        origin: Some(DnsOrigin::Hijack),
    };
    let answer = f.engine.dns_query(&https).await.unwrap();
    assert_eq!(answer["shortcut"], "https_rejected", "{answer}");
    assert_eq!(upstream.queries("svc.test"), 0);
    let preview = f
        .engine
        .plan(&ConfigInput::Config(config(Some(false))))
        .await
        .unwrap();
    assert!(preview.diff.dns_settings_changed);
    f.apply(&config(Some(false)), None).await.unwrap();
    let answer = f.engine.dns_query(&https).await.unwrap();
    assert!(answer["shortcut"].is_null(), "{answer}");
    assert_eq!(answer["selection"]["server"], "up");
    assert_eq!(upstream.queries("svc.test"), 1);
}

#[tokio::test]
async fn explanations_resolve_only_when_allowed() {
    let dns = DnsServer::start().await;
    dns.set("app.test", &["127.0.0.1"]);
    let config = json!({

        "nodes": [{"type": "fake", "name": "a", "label": "a"}, {"type": "fake", "name": "b", "label": "b"}],
        "rules": [{"ip_cidr": "127.0.0.0/8", "resolve": true, "to": "a"}], "final": "b",
        "dns": {"servers": [dns.entry("local")], "final": "local"},
    });
    let f = start_listening(&config.to_string()).await;
    let explain = |resolve| {
        let request = Explain {
            resolve,
            ..Explain::from(ExplainSubject::Destination("app.test:80".into()))
        };
        assert_eq!(
            Request::RouteExplain(request.clone()).level(),
            if resolve {
                rivulet_control::methods::OperationLevel::TestTraffic
            } else {
                rivulet_control::methods::OperationLevel::ReadOnly
            }
        );
        let engine = f.engine.clone();
        async move {
            match engine.handle(Request::RouteExplain(request)).await.unwrap() {
                Reply::RouteExplain(v) => v,
                _ => unreachable!(),
            }
        }
    };
    let pending = explain(false).await;
    assert_eq!(pending["pending"], "resolve");
    assert!(pending["route"].is_null());
    assert_eq!(dns.queries("app.test"), 0);
    let resolved = explain(true).await;
    assert!(resolved["pending"].is_null(), "{resolved}");
    assert_eq!(resolved["route"]["outbound"], "a");
    assert_eq!(resolved["resolution"]["name"], "app.test");
    assert_eq!(resolved["resolution"]["servers"], json!(["local"]));
    assert!(dns.queries("app.test") >= 1);
}

#[tokio::test]
async fn dns_inbound_on_port_zero_reports_its_address() {
    let upstream = DnsServer::start().await;
    upstream.set("zero.site.test", &["192.0.2.9"]);
    let mut registry = Registry::new();
    registry.register_inbound(SocksFactory).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let opts = options(&dir);
    support::write_device(&opts, &inbound_device(0, 0));
    let engine = Engine::start(registry, opts, &inbound_config(&upstream))
        .await
        .unwrap();
    let Reply::DaemonInfoMethod(info) = engine
        .handle(Request::DaemonInfoMethod(Default::default()))
        .await
        .unwrap()
    else {
        unreachable!()
    };
    let listener = info.listeners.iter().find(|l| l.tag == "dns-in").unwrap();
    assert_eq!(listener.protocol, "dns");
    let addr: SocketAddr = listener.addresses[0].parse().unwrap();
    assert_ne!(addr.port(), 0);
    assert_eq!(
        ask(addr, "zero.site.test").await,
        Some(vec!["192.0.2.9".parse().unwrap()])
    );
    engine.shutdown();
}

/// Answers for the current network: its interface's index as the last octet.
struct Scoped;
impl PlatformResolver for Scoped {
    fn lookup<'a>(
        &'a self,
        index: u32,
        q: &'a Question,
    ) -> BoxFuture<'a, Result<PlatformAnswer, FlowError>> {
        Box::pin(async move {
            let name = q.name().to_ascii();
            let data = if name == "loop.test." {
                vec![198, 18, 0, 5]
            } else {
                vec![192, 0, 2, u8::try_from(index).unwrap()]
            };
            Ok(PlatformAnswer::Records(vec![PlatformRecord {
                name,
                kind: 1,
                ttl: 60,
                data,
            }]))
        })
    }
}

fn on_interface(index: u32) -> PlatformNetwork {
    let mut network = PlatformNetwork::default();
    network.routes.ipv4 = Some(rivulet_tun::DefaultInterface {
        index,
        name: format!("if{index}"),
        gateway: None,
    });
    network
}

#[tokio::test]
async fn current_network_dns_changes_plan_and_answers_without_a_reload() {
    let config = r#"{"nodes":[{"type":"direct","name":"a"}],"final":"a"}"#;
    let candidate = ConfigInput::Config(config.into());
    let dir = tempfile::tempdir().unwrap();
    let hub = Hub::new();
    let mut opts = listener_options(&dir);
    opts.platform = Some(
        Platform::new(Arc::new(|_| Ok(())), None, PlatformNetwork::default())
            .with_dns_resolver(Arc::new(Scoped)),
    );
    let engine = Engine::start(hub.registry(), opts, config).await.unwrap();
    let plan = engine.plan(&candidate).await.unwrap();
    let direct = plan
        .facts
        .iter()
        .find(|f| f.key == "dns.answer.direct")
        .unwrap();
    assert_eq!(
        json!(direct.status)["unavailable"]["params"]["cause"],
        "no_physical_path"
    );
    assert_eq!(
        plan.dns.as_ref().unwrap()["advisories"][0]["reason"]["code"],
        "dns.system_resolver_unavailable"
    );
    assert_eq!(
        query(&engine, "underlay.test").await["result"]["code"],
        "dns.system_resolver_unavailable"
    );
    let (_, sink) = hub.sink("L1", None).await;
    let (_client, answer) = offer_stream(&hub, &sink, "in", domain("underlay.test", 443));
    assert!(matches!(outcome(answer).await, Outcome::Rejected(_)));
    let Reply::FlowsList(closed) = engine
        .handle(Request::FlowsList(FlowPage {
            scope: FlowScope::Closed,
            offset: 0,
            limit: 1,
            filter: FlowFilter::default(),
            sort: Default::default(),
            since_ms: None,
            until_ms: None,
        }))
        .await
        .unwrap()
    else {
        unreachable!()
    };
    let why = closed.flows[0]
        .end
        .as_ref()
        .unwrap()
        .details
        .as_ref()
        .unwrap();
    assert_eq!(why.code.as_str(), "dns.system_resolver_unavailable");
    assert_eq!(why.params["cause"], "no_physical_path");
    for index in [4, 7] {
        engine.platform_network_changed(on_interface(index));
        let answer = query(&engine, "underlay.test").await;
        assert_eq!(
            answer["result"]["addresses"],
            json!([format!("192.0.2.{index}")]),
            "{answer}"
        );
    }
    let recovered = engine.plan(&candidate).await.unwrap();
    let direct = recovered
        .facts
        .iter()
        .find(|f| f.key == "dns.answer.direct")
        .unwrap();
    assert!(json!(direct.status).get("active").is_some());
    assert_eq!(
        query(&engine, "loop.test").await["result"]["code"],
        "dns.system_resolver_self_answer"
    );
}

#[tokio::test]
async fn only_the_overlapping_family_gets_a_local_address() {
    let dns = DnsServer::start().await;
    let name = "direct.example.test";
    dns.set(name, &["192.0.2.7", "2001:2::f0"]);
    dns.set("login.example.test", &["198.18.0.120"]);
    dns.set("router.lan", &["198.18.0.119"]);
    let mut network = on_interface(4);
    network.dns_servers.push(dns.addr);
    let config = json!({"final":"block", "rules":[{"domain":name, "to":"direct"}]});
    let f = start_with_listener(&config.to_string(), |opts| {
        opts.platform = Some(Platform::new(Arc::new(|_| Ok(())), None, network.clone()));
    })
    .await;
    let ask = async |host: &str, kind: &str, origin| {
        let answer = f
            .engine
            .dns_query(&DnsQuery {
                domain: host.into(),
                query_type: Some(kind.into()),
                origin: Some(origin),
            })
            .await
            .unwrap();
        answer["result"].clone()
    };
    let real = ask(name, "A", DnsOrigin::Hijack).await;
    assert_eq!(real["addresses"], json!(["192.0.2.7"]), "{real}");
    let ours = ask(name, "AAAA", DnsOrigin::Hijack).await;
    assert_eq!(ours["kind"], "fake_ip", "{ours}");
    let theirs = ask(name, "AAAA", DnsOrigin::Route).await;
    assert_eq!(theirs["addresses"], json!(["2001:2::f0"]), "{theirs}");
    assert_eq!(theirs["kind"], "real");
    assert_ne!(ours["addresses"], theirs["addresses"]);
    dns.set(name, &["192.0.2.7", "2001:2::f1"]);
    // Past the DNS TTL and the day that a stale answer can still be used.
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(86400 + 301)).await;
    tokio::time::resume();
    let next = ask(name, "AAAA", DnsOrigin::Route).await;
    assert_eq!(next["addresses"], json!(["2001:2::f1"]), "{next}");
    let stable = ask(name, "AAAA", DnsOrigin::Hijack).await;
    assert_eq!(stable["addresses"], ours["addresses"]);
    let login = "login.example.test";
    let blocked = ask(login, "A", DnsOrigin::Hijack).await;
    assert_eq!(blocked["kind"], "empty");
    network.captive_portal = Some(true);
    network.portal_url = Some(format!("http://{login}/login"));
    f.engine.platform_network_changed(network);
    let portal = ask(login, "A", DnsOrigin::Hijack).await;
    assert_ne!(portal["addresses"], json!(["198.18.0.120"]));
    assert_eq!(portal["kind"], "fake_ip", "{portal}");
    let lan = ask("router.lan", "A", DnsOrigin::Hijack).await;
    assert_eq!(lan["kind"], "fake_ip", "{lan}");
}

/// Whatever `dns` says, names resolve: without servers of its own it only
/// adjusts the answers by destination.
#[tokio::test]
async fn dns_settings_without_servers_keep_the_answers_by_destination() {
    let hub = Hub::new();
    for dns in [
        json!({}),
        json!({"servers": []}),
        json!({"strategy": "ipv4_only"}),
        json!({"suppress_https_records": false, "system_hosts": false}),
        json!({"hosts": {"fixed.test": ["192.0.2.77"]}}),
        json!({"rules": [{"domain": "no.test", "action": "reject"}]}),
    ] {
        let config = json!({
            "nodes": [{"type": "direct", "name": "a"}, {"type": "fake", "name": "b", "label": "b"}],
            "rules": [{"domain_suffix": "direct.test", "to": "a"}],
            "final": "b",
            "dns": dns,
        })
        .to_string();
        let dir = tempfile::tempdir().unwrap();
        let mut opts = listener_options(&dir);
        opts.platform = Some(
            Platform::new(Arc::new(|_| Ok(())), None, on_interface(4))
                .with_dns_resolver(Arc::new(Scoped)),
        );
        let engine = Engine::start(hub.registry(), opts, &config).await.unwrap();
        let direct = query(&engine, "www.direct.test").await;
        assert_eq!(direct["result"]["addresses"], json!(["192.0.2.4"]), "{dns}");
        let proxied = query(&engine, "proxied.test").await;
        assert_eq!(proxied["result"]["kind"], "fake_ip", "{dns}: {proxied}");
        if dns.get("hosts").is_some() {
            // Fixed by the profile, wherever the connection goes.
            let fixed = query(&engine, "fixed.test").await;
            assert_eq!(fixed["result"]["addresses"], json!(["192.0.2.77"]));
        }
        if dns.get("rules").is_some() {
            let refused = query(&engine, "no.test").await;
            assert_ne!(refused["result"]["kind"], "fake_ip", "{refused}");
        }
        let plan = engine.plan(&ConfigInput::Config(config)).await.unwrap();
        assert!(plan.dns.unwrap().get("advisories").is_none(), "{dns}");
        engine.shutdown();
    }
}

/// FakeIP serves applications. The kernel's own lookups get real addresses
/// even when nothing else is configured.
#[tokio::test]
async fn a_lone_fakeip_server_leaves_direct_connections_resolving() {
    let hub = Hub::new();
    let config = json!({
        "nodes": [{"type": "direct", "name": "a"}],
        "final": "a",
        "dns": {"servers": [{"type": "fakeip", "name": "fake"}], "final": "fake"},
    })
    .to_string();
    let dir = tempfile::tempdir().unwrap();
    let mut opts = listener_options(&dir);
    opts.platform = Some(
        Platform::new(Arc::new(|_| Ok(())), None, on_interface(4))
            .with_dns_resolver(Arc::new(Scoped)),
    );
    let engine = Engine::start(hub.registry(), opts, &config).await.unwrap();
    for (origin, address) in [
        (DnsOrigin::Hijack, "198.18."),
        (DnsOrigin::Route, "192.0.2.4"),
    ] {
        let answer = engine
            .dns_query(&DnsQuery {
                domain: "site.test".into(),
                query_type: None,
                origin: Some(origin),
            })
            .await
            .unwrap();
        let first = answer["result"]["addresses"][0]
            .as_str()
            .unwrap_or_default();
        assert!(first.starts_with(address), "{answer}");
    }
    engine.shutdown();
}

#[tokio::test]
async fn local_names_keep_their_resolver_unless_an_explicit_rule_matches() {
    let hub = Hub::new();
    let dir = tempfile::tempdir().unwrap();
    let mut opts = listener_options(&dir);
    opts.platform = Some(
        Platform::new(Arc::new(|_| Ok(())), None, on_interface(4))
            .with_dns_resolver(Arc::new(Scoped)),
    );
    let mut config = json!({
        "rules":[{"mode":"global","to":"block"},{"domain":"nas.lan","mode":"work","action":"reject"}],
        "final":"block"
    });
    let engine = Engine::start(hub.registry(), opts, &config.to_string())
        .await
        .unwrap();
    engine.set_mode("global").await.unwrap();
    let local = query(&engine, "nas.lan").await;
    assert_eq!(local["fact_key"], "dns.lan_resolver", "{local}");
    engine.set_mode("work").await.unwrap();
    let blocked = query(&engine, "nas.lan").await;
    assert_eq!(blocked["fact_key"], "dns.answer.block", "{blocked}");
    assert_eq!(blocked["result"]["kind"], "empty");
    assert_eq!(blocked["route"]["rule"], 1);
    config["dns"] = json!({"servers":[{"name":"fake","type":"fakeip"}],"final":"fake","rules":[
        {"query_type":"A","server":"fake"},
        {"domain_suffix":"lan","query_type":"AAAA","action":"reject"}
    ]});
    engine
        .apply(
            engine.generation(),
            &ConfigInput::Config(config.to_string()),
            None,
            None,
        )
        .await
        .unwrap();
    for (family, expected) in [("A", None), ("AAAA", Some(1))] {
        let answer = engine
            .dns_query(&DnsQuery {
                domain: "nas.lan".into(),
                query_type: Some(family.into()),
                origin: Some(DnsOrigin::Hijack),
            })
            .await
            .unwrap();
        assert_eq!(
            answer["rules"]["decision"]["rule"],
            json!(expected),
            "{answer}"
        );
        if expected.is_none() {
            assert_eq!(answer["fact_key"], "dns.lan_resolver");
            assert_eq!(answer["result"]["addresses"], json!(["192.0.2.4"]));
        }
    }
    engine.shutdown();
}

#[tokio::test]
async fn a_restored_name_uses_the_selected_leaf_even_when_its_dns_fails() {
    let local = DnsServer::start().await;
    let host = "video.example";
    local.set(host, &["192.0.2.99"]);
    let mut network = on_interface(4);
    network.dns_servers.push(local.addr);
    let config = json!({
        "nodes":[{"name":"a","type":"fake","label":"a","mode":"ip_only"},
                 {"name":"b","type":"fake","label":"b","mode":"ip_only"}],
        "groups":[{"name":"pick","type":"selector","members":["a","b"]}],
        "final":"pick"
    });
    let f = start_with_listener(&config.to_string(), |opts| {
        opts.platform = Some(Platform::new(Arc::new(|_| Ok(())), None, network));
    })
    .await;
    let answer = query(&f.engine, host).await;
    assert_eq!(answer["result"]["kind"], "fake_ip");
    let ip: IpAddr = answer["result"]["addresses"][0]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let (_, sink) = f.hub.sink("L1", None).await;
    for member in ["a", "b"] {
        f.engine.select("pick", member).await.unwrap();
        let (_client, mut reply) = offer_stream(
            &f.hub,
            &sink,
            "in",
            rivulet_core::addr::Target::Socket((ip, 80).into()),
        );
        let mut attempts = 0;
        loop {
            tokio::select! {
                result = &mut reply => {
                    assert!(matches!(result.unwrap(), Outcome::Rejected(_)));
                    break;
                }
                remote = f.hub.remote() => {
                    if matches!(remote.target, rivulet_core::addr::Target::Socket(a) if a.port() == 53) {
                        continue; // Background negative confirmation.
                    }
                    assert_eq!(remote.name, member);
                    let bootstrap = [socket("1.1.1.1:443"), socket("[2606:4700:4700::1111]:443")];
                    assert!(bootstrap.contains(&remote.target), "{:?}", remote.target);
                    attempts += 1;
                    assert!(attempts < 8);
                    // Close the mock transport during the TLS handshake.
                }
            }
        }
        assert!(attempts > 0);
        assert_eq!(local.queries(host), 0);
        assert_eq!(local.queries("cloudflare-dns.com"), 0);
    }
}
