//! Effective configuration reports and behavioral acceptance cases for configuration inference.
#![cfg(target_os = "linux")]
mod support;
#[path = "config_exam/test_authority.rs"]
mod test_authority;
use serde_json::{Value, json};
use std::{
    fs,
    net::{Ipv4Addr, SocketAddr, UdpSocket},
};
use support::*;

fn fact<'a>(report: &'a Value, key: &str) -> &'a Value {
    report["facts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["key"] == key)
        .unwrap_or_else(|| panic!("missing {key}: {report}"))
}

#[test]
fn explicit_dns_strategy_and_tun_exclusions_survive_preview() {
    let mut candidate = standard_profile(json!([]));
    candidate["dns"] = json!({"strategy":"ipv6_only"});
    let daemon = FixtureConfig { profile:standard_profile(json!([])), device:json!({"capture":{},"tun":{"name":"a.b","address":["172.20.0.1/30"],"auto_route":true,"system_dns":false,"route_address":["10.0.0.0/8"],"route_exclude_address":["10.0.0.0/9"]}}) }.start();
    let path = daemon.path("candidate.jsonc");
    fs::write(&path, serde_json::to_string_pretty(&candidate).unwrap()).unwrap();
    let args = ["config", "plan", path.to_str().unwrap()];
    let p = daemon.json(&args);
    let strategy = fact(&p, "dns.strategy");
    assert_eq!(strategy["value"]["text"], "ipv6_only");
    assert_eq!(strategy["source"]["explicit"]["path"], "/dns/strategy");
    assert!(strategy["source"]["explicit"]["line"].as_u64().unwrap() > 1);
    let routes = fact(&p, "device.tun.routes");
    assert_eq!(routes["value"]["list"], json!(["10.128.0.0/9"]));
    assert_eq!(routes["scope"], "device");
    let dns = fact(&p, "device.tun.system_dns");
    assert_eq!(dns["value"]["flag"], false);
    assert_eq!(dns["supersedes"]["value"]["flag"], true);
    assert!(
        dns["supersedes"]["inference"]["basis"]
            .as_array()
            .unwrap()
            .contains(&json!({"key":"device.tun.auto_route"}))
    );
    let current = daemon.rpc("config.facts", json!({}));
    assert_eq!(current["generation"], p["base_generation"]);
    assert_eq!(
        fact(&current, "dns.strategy")["value"]["text"],
        "prefer_ipv4"
    );
    assert!(!daemon.ok(&args).contains("dns.strategy = ipv6_only"));
    assert!(
        daemon
            .ok(&["config", "plan", "--all", path.to_str().unwrap()])
            .contains("dns.strategy = ipv6_only")
    );
}

#[test]
fn rule_order_explains_which_correction_wins() {
    let broad = json!({"name":"suffix","domain_suffix":"example.test","to":"b"});
    let correction = json!({"name":"exception","domain":"x.example.test","to":"a"});
    let unrelated = json!({"name":"other","domain":"other.test","to":"block"});
    for (rules, outbound, winner) in [
        (json!([unrelated, broad, correction]), "b", "suffix"),
        (json!([unrelated, correction, broad]), "a", "exception"),
    ] {
        let daemon = start_listening(&standard_profile(rules));
        let report = daemon.json(&["why", "-v", "x.example.test:443"]);
        assert_eq!(report["route"]["outbound"], outbound);
        let trace = &report["trace"];
        assert_eq!(trace["decision"]["rule"], 1);
        let events = trace["events"].as_array().unwrap();
        assert!(
            events
                .iter()
                .any(|e| e["name"] == "other" && e["result"] == "missed")
        );
        assert!(
            events
                .iter()
                .any(|e| e["name"] == winner && e["result"] == "matched")
        );
    }
}

#[test]
fn tailscale_identity_is_device_local() {
    let daemon = start_listening(&standard_profile(json!([])));
    for hostname in ["workstation", "phone"] {
        let mut cfg = standard_profile(json!([]));
        daemon.set_device(
            json!({"endpoints":{"mesh":{"hostname":hostname,"auth_key":"tskey-test-private"}}}),
        );
        cfg["endpoints"] = json!([{"type":"tailscale","name":"mesh"}]);
        let p = daemon.rpc(
            "config.plan",
            json!({"config":cfg.to_string(),"facts":"all"}),
        );
        let host = fact(&p, "device.endpoints.mesh.hostname");
        assert_eq!(host["scope"], "device");
        assert_eq!(host["value"]["text"], hostname);
        assert!(
            host["supersedes"]["value"]["text"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
        );
        let key = fact(&p, "device.endpoints.mesh.auth_key");
        assert_eq!(key["scope"], "device");
        assert_eq!(key["value"]["flag"], true);
        assert!(!p["facts"].to_string().contains("tskey-test-private"));
        assert_eq!(fact(&p, "endpoints.mesh.type")["scope"], "shared");
    }
}

#[test]
fn a_blocked_control_connection_is_reported_before_it_runs() {
    let daemon = start_listening(&standard_profile(json!([])));
    daemon.set_device(json!({"endpoints":{"mesh":{"auth_key":"tskey-test-private"}}}));
    let deny = json!({"name":"deny","domain_suffix":"example.test","to":"block"});
    for (rules, last, detour, refused) in [
        (json!([]), "block", None, Some("final")),
        (json!([deny]), "a", None, Some("rule 1 (deny)")),
        (json!([deny]), "a", Some("b"), None),
        (json!([]), "a", None, None),
    ] {
        let mut cfg = standard_profile(rules);
        cfg["final"] = json!(last);
        cfg["endpoints"] = json!([{"type":"tailscale","name":"mesh","control_url":"https://control.example.test"}]);
        if let Some(detour) = detour {
            cfg["endpoints"][0]["detour"] = json!(detour);
        }
        let p = daemon.rpc(
            "config.plan",
            json!({"config":cfg.to_string(),"facts":"all"}),
        );
        let status = &fact(&p, "endpoints.mesh.control_route")["status"];
        match refused {
            Some(rule) => assert_eq!(
                status["invalid"],
                json!({"code":"config.kernel_request_blocked","params":{"policy":rule}}),
                "{cfg}"
            ),
            None => assert!(status.get("active").is_some(), "{cfg}: {status}"),
        }
    }
}

#[test]
fn unavailable_app_condition_is_linked_only_if_evaluated() {
    let daemon = start_listening(&standard_profile(json!([
        {"all":[{"port":1},{"package_name":["not.reached"]}],"to":"a"},
        {"not":{"package_name":["example.app"]},"to":"b"}
    ])));
    let report = daemon.rpc("config.facts", json!({}));
    let key = "rules.1.not.package_name";
    assert_eq!(
        fact(&report, key)["status"]["unavailable"]["code"],
        "config.device_unsupported"
    );
    let mut stream = socks5(daemon.ports().socks(), echo_server()).unwrap();
    roundtrip(&mut stream, b"route");
    let flows = daemon.json(&["flows", "list"]);
    let route = &flows["flows"][0]["route"];
    assert_eq!(route["outbound"], "b");
    assert_eq!(route["fact_keys"], json!([key, "rules.1.action"]));
}

// Re-enter the current test with permission to create isolated mounts and interfaces.
fn rerun_as_namespace_root() -> bool {
    if rustix::process::geteuid().is_root() {
        return false;
    }
    let current = std::thread::current();
    assert!(
        std::process::Command::new("unshare")
            .args(["--user", "--map-root-user"])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", current.name().unwrap(), "--nocapture"])
            .status()
            .unwrap()
            .success()
    );
    true
}

fn isolated(run: impl FnOnce() + Send + 'static) {
    if rerun_as_namespace_root() {
        return;
    }
    netns::isolated("nameserver 127.0.0.54\n", move || {
        serve_dns(
            UdpSocket::bind("127.0.0.54:53").unwrap(),
            Ipv4Addr::LOCALHOST,
        );
        run();
    });
}

fn dns(daemon: &Daemon, name: &str, kind: &str) -> Value {
    daemon.rpc(
        "dns.query",
        json!({"domain":name,"origin":"hijack","query_type":kind}),
    )
}

fn proxy(tag: &str, server: &str, port: u16) -> Value {
    json!({"type":"socks","name":tag,"server":format!("{server}:{port}")})
}

fn client(nodes: Vec<Value>, rules: Value, target: &str) -> Daemon {
    let mut cfg = standard_profile(rules);
    for component in nodes {
        let section = if component.get("members").is_some() {
            "groups"
        } else {
            "nodes"
        };
        cfg[section].as_array_mut().unwrap().push(component);
    }
    cfg["final"] = json!(target);
    start_listening(&cfg)
}

#[test]
fn direct_and_block_require_no_declarations() {
    let allowed = echo_server();
    let refused = echo_server();
    let upstream = dns_server(Ipv4Addr::LOCALHOST);
    let mut cfg = standard_profile(json!([{"port":refused.port(),"to":"block"}]));
    cfg.as_object_mut().unwrap().remove("nodes");
    cfg.as_object_mut().unwrap().remove("groups");
    cfg["final"] = json!("direct");
    cfg["dns"] = json!({
        "servers":[
            {"type":"udp","name":"block","server":"127.0.0.1","port":upstream.port(),"detour":"direct"},
            {"type":"udp","name":"direct","server":"127.0.0.1","port":upstream.port(),"detour":"block"}
        ],
        "rules":[{"domain":"ok.test","server":"block"}],
        "final":"direct"
    });
    let daemon = start_listening(&cfg);
    for report in [
        daemon.rpc(
            "config.plan",
            json!({"config":cfg.to_string(),"facts":"all"}),
        ),
        daemon.rpc("config.facts", json!({})),
    ] {
        for tag in ["direct", "block"] {
            let f = fact(&report, &format!("nodes.{tag}.type"));
            assert_eq!(f["value"]["text"], tag);
            assert_eq!(f["source"]["default"]["code"], "config.builtin_outbound");
            assert_eq!(f["scope"], "shared");
            assert!(f["supersedes"].is_null());
        }
    }
    let mut stream = socks5(daemon.ports().socks(), allowed).unwrap();
    roundtrip(&mut stream, b"through the built-in direct");
    assert!(socks5(daemon.ports().socks(), refused).is_err());
    let flows = daemon.json(&["flows", "list"]);
    assert!(
        flows["flows"][0]["route"]["fact_keys"]
            .as_array()
            .unwrap()
            .contains(&json!("nodes.direct.type"))
    );
    let answer = dns(&daemon, "ok.test", "A");
    assert_eq!(answer["answer_server"], "block");
    assert_eq!(answer["result"]["addresses"], json!(["127.0.0.1"]));
    let denied = dns(&daemon, "denied.test", "A");
    assert_eq!(denied["selection"]["server"], "direct");
    assert_eq!(denied["servers"][0]["detour"], "block");
    assert_eq!(denied["result"]["code"], "dns.failed");
    assert!(
        denied["result"]["error"]
            .as_str()
            .unwrap()
            .contains("blocked by outbound")
    );
}

#[test]
fn matching_declarations_preserve_builtins_on_reload() {
    let unrelated = echo_server();
    let member = echo_server();
    let mut cfg = standard_profile(json!([{"port":unrelated.port(),"to":"other"}]));
    cfg["nodes"] = json!([{"name":"other","type":"direct"}]);
    cfg["groups"] = json!([{"name":"group","members":["direct","block"]}]);
    cfg["final"] = json!("group");
    let daemon = start_listening(&cfg);
    let mut held = socks5(daemon.ports().socks(), unrelated).unwrap();
    let mut candidate = cfg.clone();
    candidate["nodes"].as_array_mut().unwrap().extend([
        json!({"type":"direct","name":"direct"}),
        json!({"type":"block","name":"block"}),
    ]);
    for config in [&candidate, &cfg] {
        let plan = daemon.rpc(
            "config.plan",
            json!({"config":config.to_string(),"facts":"all"}),
        );
        daemon.rpc(
            "config.apply",
            json!({"base_generation":daemon.generation(),"input":{"config":config.to_string()}}),
        );
        let facts = daemon.rpc("config.facts", json!({}));
        for tag in ["direct", "block"] {
            let key = format!("nodes.{tag}.type");
            let candidate_fact = fact(&plan, &key);
            let active = fact(&facts, &key);
            assert_eq!(active["value"], candidate_fact["value"]);
            if config == &candidate {
                assert_eq!(active["value"]["text"], tag);
                for f in [candidate_fact, active] {
                    assert!(
                        f["source"]["explicit"]["path"]
                            .as_str()
                            .unwrap()
                            .starts_with("/nodes/")
                    );
                    assert_eq!(f["supersedes"]["value"]["text"], tag);
                    assert_eq!(
                        f["supersedes"]["inference"]["reason"]["code"],
                        "config.builtin_outbound"
                    );
                }
            } else {
                assert_eq!(
                    active["source"]["default"]["code"],
                    "config.builtin_outbound"
                );
                assert_eq!(active["value"]["text"], tag);
            }
            daemon.ok(&["groups", "select", "group", tag]);
            let conn = socks5(daemon.ports().socks(), member);
            if active["value"]["text"] == "direct" {
                roundtrip(&mut conn.unwrap(), b"selected member");
            } else {
                assert!(conn.is_err());
            }
        }
        roundtrip(&mut held, b"same unrelated connection");
    }
}

#[test]
fn node_domains_connect_without_bootstrap_rules() {
    if rerun_as_namespace_root() {
        return;
    }
    netns::isolated("nameserver 127.0.0.54\n", || {
        serve_dns_records(UdpSocket::bind("127.0.0.54:53").unwrap(), |name| {
            (name == "first.node.test").then_some(Ipv4Addr::LOCALHOST)
        });
        // The previous hop resolves its application destination. Only it knows this name.
        let mut entry_cfg = standard_profile(json!([]));
        entry_cfg["dns"] = json!({"hosts":{"second.node.test":["127.0.0.1"]}});
        let entry = start_listening(&entry_cfg);
        let exit = start_listening(&standard_profile(json!([])));
        let echo = echo_server();
        let node = proxy("entry", "first.node.test", entry.ports().socks);
        let mut chained = proxy("exit", "second.node.test", exit.ports().socks);
        chained["detour"] = json!("entry");
        let daemon = client(vec![node, chained], json!([]), "exit");
        let mut s = socks5(daemon.ports().socks(), echo)
            .expect("both node names must resolve without a DNS section");
        roundtrip(&mut s, b"two proxy hops");
        assert_eq!(
            entry.json(&["flows", "list"])["flows"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            exit.json(&["flows", "list"])["flows"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let forwarded = daemon.json(&["dns", "query", "second.node.test", "--origin", "outbound"]);
        assert_eq!(forwarded["selection"]["detour"], "entry");
        assert_eq!(forwarded["fact_key"], "nodes.exit.resolver");
        assert!(forwarded["cache"].is_null() && forwarded["result"]["rcode"].is_null());
        wireguard_node_addresses(&entry, echo);
        // A configured server can use the display tag of the implicit server.
        let upstream = serve_dns(
            UdpSocket::bind("127.0.0.1:0").unwrap(),
            Ipv4Addr::new(192, 0, 2, 33),
        );
        let mut cache_cfg = standard_profile(json!([]));
        cache_cfg["dns"] = json!({"servers":[{"type":"udp","name":"network-dns","server":"127.0.0.1","port":upstream.port()}],"final":"network-dns"});
        let cache = start_listening(&cache_cfg);
        for (origin, last) in [
            ("route", "192.0.2.33"),
            ("outbound", "127.0.0.1"),
            ("route", "192.0.2.33"),
        ] {
            let report = cache.json(&["dns", "query", "first.node.test", "--origin", origin]);
            assert_eq!(report["result"]["addresses"], json!([last]));
        }
        let before = daemon.rpc("config.facts", json!({}));
        let key = "nodes.entry.resolver";
        let f = fact(&before, key);
        assert_eq!(
            f["source"]["derived"]["reason"]["code"],
            "config.node_domain_resolution"
        );
        assert_eq!(f["value"]["text"], "system");
        assert_eq!(
            fact(&before, "nodes.exit.resolver")["value"]["text"],
            "detour:entry"
        );
        let flows = daemon.json(&["flows", "list"]);
        let keys = flows["flows"][0]["route"]["fact_keys"].as_array().unwrap();
        for k in [key, "nodes.exit.resolver"] {
            assert!(keys.contains(&json!(k)), "{flows}");
        }
        let diagnostic = daemon.json(&["dns", "query", "first.node.test", "--origin", "outbound"]);
        assert_eq!(diagnostic["fact_key"], key);
        assert_eq!(diagnostic["result"]["addresses"], json!(["127.0.0.1"]));
        assert_eq!(
            diagnostic["reason"]["code"],
            "config.node_domain_resolution"
        );
        assert_eq!(diagnostic["result"]["kind"], "real");

        let mut cfg = standard_profile(json!([{"domain":"first.node.test","to":"a"}]));
        cfg["nodes"].as_array_mut().unwrap().push(proxy(
            "entry",
            "first.node.test",
            entry.ports().socks,
        ));
        cfg["final"] = json!("entry");
        cfg["dns"] = json!({"servers":[{"type":"fakeip","name":"fake"}],"rules":[
            {"domain":"first.node.test","server":"fake"},
            {"any":[{"domain":"first.node.test"},{"all":[{"origin":"outbound"},{"domain":"other.test"}]}],"action":"reject"}],
            "final":"fake"});
        let other = start_listening(&cfg);
        let mut stream = socks5(other.ports().socks(), echo).unwrap();
        roundtrip(&mut stream, b"node bypasses generic rules and fake DNS");
        assert!(
            socks5_domain(other.ports().socks(), "first.node.test", echo.port()).is_err(),
            "ordinary direct dialing must still use its own DNS policy"
        );
        assert_eq!(
            dns(&other, "first.node.test", "A")["result"]["kind"],
            "fake_ip"
        );
        cfg["dns"]["rules"]
            .as_array_mut()
            .unwrap()
            .push(json!({"origin":"outbound","action":"reject"}));
        let applied = start_listening(&cfg);
        assert!(socks5(applied.ports().socks(), echo).is_err());
        let explicit = applied.rpc("config.facts", json!({}));
        let f = fact(&explicit, key);
        assert_eq!(f["source"]["explicit"]["path"], "/dns/rules/2/action");
        assert_eq!(f["supersedes"]["value"]["text"], "system");
        let report = applied.json(&["dns", "query", "first.node.test", "--origin", "outbound"]);
        assert_eq!(report["rules"]["decision"]["rule"], 2);
        assert_eq!(report["fact_key"], key);
        // A resource URL and a node can share a name. Hosts apply to the download.
        let feed = http_server(
            r#"{"outbounds":[{"type":"socks","tag":"downloaded","server":"127.0.0.1","server_port":1080}]}"#,
        );
        let mut resource = standard_profile(json!([]));
        resource["dns"] = json!({"hosts":{"second.node.test":["127.0.0.1"]}});
        resource["nodes"]
            .as_array_mut()
            .unwrap()
            .push(proxy("node", "second.node.test", 443));
        resource["subscriptions"] = json!([{"type":"remote","name":"source","url":format!("http://second.node.test:{}/sub",feed.port()),"update_interval":"1d"}]);
        let downloader = start_listening(&resource);
        let updated = downloader.json(&["subscriptions", "update", "source"]);
        assert_eq!(updated["nodes"], 1, "{updated}");
        let local = downloader.json(&["dns", "query", "second.node.test", "--origin", "outbound"]);
        assert_eq!(local["result"]["rcode"], "nxdomain");
    });
}

// Exercise the peer address through the real UDP transport, both directly
// and through SOCKS. Only the SOCKS server knows the second name.
fn wireguard_node_addresses(entry: &Daemon, echo: SocketAddr) {
    let port = UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut remote = standard_profile(json!([]));
    remote["endpoints"] = json!([{"type":"wireguard","name":"remote","peers":[{"public_key":"E75P6uryBMf9M1j8nAByGIHRdCeBKCJ+xnTzf3/pe20=","allowed_ips":["10.9.0.1/32"]}]}]);

    for (name, detour) in [("first.node.test", false), ("second.node.test", true)] {
        let mut device = standard_device();
        device["endpoints"] = json!({"remote":{"address":["10.9.0.2/32"],"listen_port":port,"private_key":"CAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAg="}});
        let _remote = FixtureConfig {
            profile: remote.clone(),
            device,
        }
        .start();
        let mut cfg = standard_profile(json!([]));
        cfg["nodes"].as_array_mut().unwrap().push(proxy(
            "previous",
            "127.0.0.1",
            entry.ports().socks,
        ));
        cfg["final"] = json!("wg");
        cfg["rules"] = json!([{"ip_cidr":["10.9.0.0/24"],"port":echo.port(),"to":"wg"}]);
        cfg["endpoints"] = json!([{"type":"wireguard","name":"wg","peers":[
            {"public_key":"E75P6uryBMf9M1j8nAByGIHRdCeBKCJ+xnTzf3/pe20=","address":"unused.node.test","port":port,"allowed_ips":["10.9.0.0/24"]},
            {"public_key":"MdSras7slhE3kXA3k25gcW+sVzr+lNnahKgCBEjfwRI=","address":name,"port":port,"allowed_ips":["10.9.0.2/32"]}]}]);
        if detour {
            cfg["endpoints"][0]["detour"] = json!("previous");
            cfg["dns"] = json!({"hosts":{"service.test":["10.9.0.2"]}});
        }
        let mut device = standard_device();
        device["endpoints"] = json!({"wg":{"address":["10.9.0.1/32"],"private_key":"BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc="}});
        let local = FixtureConfig {
            profile: cfg.clone(),
            device,
        }
        .start();
        let other = if echo.port() == 22 { 80 } else { 22 };
        let why = local.json(&["why", "-v", &format!("10.9.0.2:{other}")]);
        assert_eq!(why["trace"]["decision"]["inferred"], "route.lan_direct");
        let key = "endpoints.wg.peers.1.resolver";
        let facts = local.rpc("config.facts", json!({}));
        assert_eq!(
            fact(&facts, key)["value"]["text"],
            if detour { "detour:previous" } else { "system" }
        );
        let mut stream = if detour {
            socks5_domain(local.ports().socks(), "service.test", echo.port())
        } else {
            socks5(
                local.ports().socks(),
                SocketAddr::new("10.9.0.2".parse().unwrap(), echo.port()),
            )
        }
        .expect("WireGuard peer reachable by domain");
        roundtrip(&mut stream, b"WireGuard node domain");
        let flows = local.json(&["flows", "list"]);
        let all = flows["flows"].as_array().unwrap();
        let application = all
            .iter()
            .find(|flow| flow["inbound"] == "socks-in")
            .unwrap();
        let keys = application["route"]["fact_keys"].as_array().unwrap();
        let peer_key = "endpoints.wg.peer_route";
        let peer = all
            .iter()
            .find(|flow| flow["route"]["kernel"]["key"] == peer_key)
            .unwrap();
        assert_eq!(
            peer["route"]["outbound"],
            if detour { "previous" } else { "direct" }
        );
        assert!(fact(&facts, peer_key)["supersedes"].is_null());
        assert!(keys.contains(&json!(key)), "{flows}");
        assert!(
            !keys.contains(&json!("endpoints.wg.peers.0.resolver")),
            "{flows}"
        );
    }
}

#[test]
fn local_suffixes_use_the_lan_resolver() {
    isolated(|| {
        let daemon = client(
            vec![],
            json!([{"domain":"nas.lan","port":22,"to":"block"},{"domain":"hits.lan","to":"direct"}]),
            "block",
        );
        for name in ["lan", "router.lan", "printer.local", "NAS.Home.Arpa."] {
            let report = dns(&daemon, name, "A");
            assert_eq!(
                report["result"]["addresses"],
                json!(["127.0.0.1"]),
                "{report}"
            );
            assert_eq!(report["result"]["kind"], "real");
            assert_eq!(report["fact_key"], "dns.lan_resolver");
            assert_eq!(report["reason"]["code"], "config.lan_resolver");
            assert_eq!(report["servers"][0]["kind"], "system");
            assert_eq!(report["servers"][0]["egress"], "direct");
            assert!(report["rules"]["decision"]["rule"].is_null());
        }
        let echo = echo_server();
        let mut conn = socks5_domain(daemon.ports().socks(), "nas.lan", echo.port()).unwrap();
        roundtrip(&mut conn, b"SOCKS passes the original LAN name");
        let flow = &daemon.json(&["flows", "list"])["flows"][0];
        let detail = daemon.json(&["why", "--flow", &flow["id"].to_string()]);
        assert_eq!(detail["trace"]["decision"]["inferred"], "route.lan_direct");
        assert_eq!(detail["summary"]["outbound"], "direct");
        assert!(
            detail["summary"]["fact_keys"]
                .as_array()
                .unwrap()
                .contains(&json!("route.lan_direct"))
        );
        assert!(
            detail["summary"]["reason"]
                .as_str()
                .unwrap()
                .contains("default for this target")
        );
        let mut explicit = socks5_domain(daemon.ports().socks(), "hits.lan", echo.port()).unwrap();
        roundtrip(&mut explicit, b"Explicit LAN rule");
        let hits = daemon.rpc("route.hits", json!({}));
        assert_eq!(hits["rules"][0]["hits"], 0);
        assert_eq!(hits["rules"][1]["hits"], 1);
        assert_eq!(hits["inferred"]["route.lan_direct"]["hits"], 1);
        assert_eq!(hits["final"]["hits"], 0);
    });
}

#[test]
fn lan_addresses_use_direct_before_final() {
    isolated(|| {
        let daemon = client(
            vec![],
            json!([
                {"mode":"global","to":"block"},
                {"network":"udp","to":"block"}
            ]),
            "block",
        );
        daemon.ok(&["mode", "global"]);
        let facts = daemon.rpc("config.facts", json!({}));
        for (key, value, code) in [
            ("route.lan_direct", "direct", "config.lan_direct"),
            ("dns.lan_resolver", "system", "config.lan_resolver"),
        ] {
            let f = fact(&facts, key);
            assert_eq!(f["value"]["text"], value);
            assert_eq!(f["source"]["derived"]["reason"]["code"], code);
        }
        for address in [
            "10.0.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.1.1",
            "[fc00::1]",
            "[fd00::1]",
            "[febf::1]",
            "[::ffff:192.168.1.1]",
        ] {
            let result = daemon.json(&["why", "-v", &format!("{address}:80")]);
            assert_eq!(result["route"]["outbound"], "direct", "{address}: {result}");
            assert_eq!(result["trace"]["decision"]["inferred"], "route.lan_direct");
            assert!(result["trace"]["decision"]["rule"].is_null());
        }
        for other in [
            "100.64.0.1",
            "172.32.0.1",
            "127.0.0.1",
            "[::1]",
            "203.0.113.1",
            "notlan",
            "nas.lan.example",
            "nothome.arpa",
        ] {
            let result = daemon.json(&["why", "-v", &format!("{other}:80")]);
            assert_eq!(result["route"]["outbound"], "block", "{other}: {result}");
            assert!(result["trace"]["decision"]["inferred"].is_null());
        }
        let ip = Ipv4Addr::new(10, 42, 0, 1);
        assert!(
            std::process::Command::new("ip")
                .args(["addr", "add", "10.42.0.1/32", "dev", "lo"])
                .status()
                .unwrap()
                .success()
        );
        let listener = std::net::TcpListener::bind((ip, 0)).unwrap();
        let peer = listener.local_addr().unwrap();
        let echo = std::thread::spawn(move || {
            let (mut reader, _) = listener.accept().unwrap();
            let mut writer = reader.try_clone().unwrap();
            std::io::copy(&mut reader, &mut writer).unwrap();
        });
        let mut conn = socks5(daemon.ports().socks(), peer).unwrap();
        roundtrip(&mut conn, b"private address before block final");
        drop(conn);
        echo.join().unwrap();
        daemon.ok(&["mode", "rule"]);
        let socket = UdpSocket::bind((ip, 0)).unwrap();
        let port = socket.local_addr().unwrap().port();
        let udp = std::thread::spawn(move || {
            let mut buf = [0; 64];
            let (size, client) = socket.recv_from(&mut buf).unwrap();
            socket.send_to(&buf[..size], client).unwrap();
        });
        assert_eq!(
            socks5_udp(
                daemon.ports().socks(),
                &ip.to_string(),
                port,
                b"private UDP"
            )
            .unwrap(),
            b"private UDP"
        );
        udp.join().unwrap();
    });
}

#[test]
fn only_explicit_matching_rules_override_local_defaults() {
    isolated(|| {
        let mut cfg = standard_profile(json!([
            {"domain":"unused.test","to":"a"},
            {"name":"web","ip_cidr":["10.0.0.0/8"],"port":80,"to":"b"},
            {"domain_suffix":["local"],"to":"block"}
        ]));
        cfg["final"] = json!("block");
        cfg["dns"] = json!({"servers":[{"type":"fakeip","name":"network-dns"}], "rules":[
            {"domain_keyword":"printer", "server":"network-dns"},
            {"domain_suffix":"lan", "query_type":"A", "server":"network-dns"}
        ],"final":"network-dns"});
        let daemon = start_listening(&cfg);
        for (dest, outbound, index) in [("10.1.2.3:80", "b", 1), ("printer.local:80", "block", 2)] {
            let r = daemon.json(&["why", "-v", dest]);
            assert_eq!(r["route"]["outbound"], outbound);
            assert_eq!(r["trace"]["decision"]["rule"], index);
            assert!(r["trace"]["decision"]["inferred"].is_null());
        }
        let explicit = daemon.ok(&["why", "-v", "10.1.2.3:80"]);
        assert!(explicit.contains("LAN target not specified"), "{explicit}");
        let file = daemon.write_file("candidate.jsonc", &cfg);
        let plan = daemon.ok(&["config", "plan", "--all", file.to_str().unwrap()]);
        assert!(plan.contains("check #2 web, #3 first"), "{plan}");
        let r = daemon.json(&["why", "-v", "10.1.2.3:443"]);
        assert_eq!(r["route"]["outbound"], "direct");
        assert!(r["trace"]["decision"]["rule"].is_null());
        assert_eq!(r["trace"]["decision"]["inferred"], "route.lan_direct");
        let r = daemon.json(&["why", "-v", "192.168.1.2:443"]);
        assert_eq!(r["trace"]["decision"]["inferred"], "route.lan_direct");
        for report in [
            daemon.rpc("config.facts", json!({})),
            daemon.rpc(
                "config.plan",
                json!({"config":cfg.to_string(),"facts":"all"}),
            ),
        ] {
            let route = &fact(&report, "route.lan_direct")["source"]["derived"];
            let dns = &fact(&report, "dns.lan_resolver")["source"]["derived"];
            assert_eq!(route["basis"][0]["location"]["path"], "/rules/1");
            assert_eq!(route["basis"][1]["location"]["path"], "/rules/2");
            assert_eq!(route["basis"].as_array().unwrap().len(), 2);
            assert_eq!(dns["basis"][0]["location"]["path"], "/dns/rules/0");
            assert_eq!(dns["basis"].as_array().unwrap().len(), 2);
            assert_eq!(
                route["reason"]["params"]["first_rules"],
                json!(["#2 web", "#3"])
            );
            assert_eq!(dns["reason"]["params"]["first_rules"], json!(["#1", "#2"]));
        }
        let r = daemon.json(&["why", "-v", "nas.home.arpa:80"]);
        assert_eq!(r["trace"]["decision"]["inferred"], "route.lan_direct");
        let overridden = dns(&daemon, "nas.lan", "A");
        assert_eq!(overridden["result"]["kind"], "fake_ip");
        assert_eq!(overridden["rules"]["decision"]["rule"], 1);
        assert!(overridden["fact_key"].is_null());
        assert_eq!(
            dns(&daemon, "nas.lan", "AAAA")["fact_key"],
            "dns.lan_resolver"
        );
        for other in ["notlocal", "corp.internal", "lan.example"] {
            let final_ = dns(&daemon, other, "A");
            assert_eq!(final_["result"]["kind"], "fake_ip");
            assert_eq!(final_["fact_key"], "dns.final");
        }
        let inferred = dns(&daemon, "printer.local", "A");
        assert_eq!(inferred["rules"]["decision"]["rule"], 0);
        assert_eq!(inferred["result"]["kind"], "fake_ip");

        // Remove the explicit overrides while the configured FakeIP answer is cached.
        cfg["dns"]["rules"] = json!([]);
        cfg["rules"] = json!([]);
        daemon.rpc(
            "config.apply",
            json!({"base_generation":daemon.generation(),"input":{"config":cfg.to_string()}}),
        );
        let restored = dns(&daemon, "nas.lan", "A");
        assert_eq!(restored["result"]["addresses"], json!(["127.0.0.1"]));
        assert_eq!(restored["fact_key"], "dns.lan_resolver");
        let route = daemon.json(&["why", "-v", "10.1.2.3:80"]);
        assert_eq!(route["trace"]["decision"]["inferred"], "route.lan_direct");
    });
}

fn occupy(prefix: &str) {
    assert!(
        std::process::Command::new("ip")
            .args(["route", "add", prefix, "dev", "lo"])
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn tun_address_avoids_existing_routes() {
    isolated(|| {
        occupy("172.19.0.0/30");
        let cfg = standard_profile(json!([]));
        let daemon = FixtureConfig {
            profile: cfg.clone(),
            device: json!({"capture":{"tun":true},"tun":{"name":"vpn","auto_route":true}}),
        }
        .start();
        let report = daemon.rpc("config.facts", json!({}));
        let f = fact(&report, "device.tun.address");
        assert_eq!(
            f["value"]["list"],
            json!(["172.30.255.253/30", "fdfe:dcba:9876::1/126"])
        );
        assert_eq!(
            f["source"]["derived"]["basis"],
            json!([{"network_prefix":"172.19.0.0/30"}])
        );
        assert!(f["status"]["active"].is_object(), "{f}");
        let dns = fact(&report, "device.tun.dns_servers");
        assert_eq!(
            dns["value"]["list"],
            json!(["172.30.255.254", "fdfe:dcba:9876::2"])
        );
        assert_eq!(
            dns["source"]["derived"]["basis"][0]["key"],
            "device.tun.address"
        );
        let routes = std::process::Command::new("ip")
            .args(["route", "get", "172.19.0.2"])
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&routes.stdout).contains("dev lo"));
        let interfaces = std::process::Command::new("ip")
            .args(["-o", "addr"])
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&interfaces.stdout).contains("172.30.255.253/30"));
    });
}

#[test]
fn explicit_tun_address_keeps_overlap_and_reports_alternative() {
    isolated(|| {
        for prefix in [
            "0.0.0.0/1",
            "128.0.0.0/1",
            "::/1",
            "8000::/1",
            "172.19.0.0/16",
        ] {
            occupy(prefix);
        }
        let cfg = standard_profile(json!([]));
        let daemon = FixtureConfig {
            profile: cfg.clone(),
            device: json!({"capture":{},"tun":{"name":"vpn","address":["172.19.0.1/30"]}}),
        }
        .start();
        let path = daemon.path("candidate.json");
        std::fs::write(&path, cfg.to_string()).unwrap();
        let check: Value = serde_json::from_str(&daemon.ok(&[
            "--json",
            "config",
            "check",
            path.to_str().unwrap(),
        ]))
        .unwrap();
        assert!(
            check["notes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|note| note["message"]
                    == "TUN address overlaps existing prefixes: 172.19.0.0/16"),
            "{check}"
        );
        let report = daemon.rpc(
            "config.plan",
            json!({"config":cfg.to_string(),"facts":"all"}),
        );
        let f = fact(&report, "device.tun.address");
        assert!(f["source"]["explicit"].is_object());
        assert_eq!(f["value"]["list"], json!(["172.19.0.1/30"]));
        assert_eq!(f["supersedes"]["value"]["list"][0], "172.30.255.253/30");
        assert_eq!(
            f["status"]["invalid"]["params"]["overlap"],
            json!(["172.19.0.0/16"])
        );

        daemon.set_device(json!({"capture":{},"tun":{"name":"vpn"}}));
        daemon.ok(&["config", "check", path.to_str().unwrap()]);
        let current = daemon.rpc("config.facts", json!({}));
        let address = fact(&current, "device.tun.address");
        assert_eq!(
            address["value"]["list"],
            json!(["172.30.255.253/30", "fdfe:dcba:9876::1/126"])
        );
        assert!(address["status"]["active"].is_object(), "{address}");
    });
}

#[test]
fn tun_conflict_keeps_device_until_config_is_reapplied() {
    isolated(|| {
        let cfg = standard_profile(json!([]));
        let daemon = FixtureConfig {
            profile: cfg.clone(),
            device: json!({"capture":{"tun":true},"tun":{"name":"vpn","auto_route":true}}),
        }
        .start();
        occupy("172.19.0.2/32");
        let report = daemon.rpc("config.facts", json!({}));
        let f = fact(&report, "device.tun.address");
        assert_eq!(f["value"]["list"][0], "172.19.0.1/30");
        assert_eq!(
            f["status"]["invalid"]["code"],
            "config.tun_address_conflict"
        );
        let preview = daemon.rpc(
            "config.plan",
            json!({"config":cfg.to_string(),"facts":"all"}),
        );
        assert_eq!(
            fact(&preview, "device.tun.address")["value"]["list"][0],
            "172.30.255.253/30"
        );
        daemon.rpc(
            "config.apply",
            json!({"base_generation":daemon.generation(),"input":{"config":cfg.to_string()}}),
        );
        let applied = daemon.rpc("config.facts", json!({}));
        let f = fact(&applied, "device.tun.address");
        assert_eq!(f["value"]["list"][0], "172.30.255.253/30");
        assert!(f["status"]["active"].is_object(), "{f}");
        assert_eq!(
            fact(&applied, "device.tun.dns_servers")["value"]["list"][0],
            "172.30.255.254"
        );
        wait_until("new TUN DNS is installed", || {
            fs::read_to_string("/etc/resolv.conf")
                .is_ok_and(|s| s.lines().any(|line| line == "nameserver 172.30.255.254"))
        });
    });
}

#[test]
fn named_tun_reports_restart_before_switching_prefix() {
    isolated(|| {
        let cfg = standard_profile(json!([]));
        let daemon = FixtureConfig {profile:cfg.clone(),device:json!({"capture":{"tun":true},"tun":{"name":"vpn","interface_name":"rv-named"}})}.start();
        occupy("172.19.0.2/32");
        let preview = daemon.rpc(
            "config.plan",
            json!({"config":cfg.to_string(),"facts":"all"}),
        );
        let f = fact(&preview, "device.tun.address");
        assert_eq!(f["value"]["list"][0], "172.30.255.253/30");
        assert_eq!(
            f["status"]["invalid"]["code"],
            "config.tun_restart_required"
        );
        let result = daemon.cli(&[
            "--json",
            "config",
            "apply",
            daemon.config_file().to_str().unwrap(),
        ]);
        assert!(!result.status.success());
        let reply: Value = serde_json::from_slice(&result.stderr).unwrap();
        assert_eq!(
            reply["error"]["reason_code"], "config.tun_restart_required",
            "{reply}"
        );
        let running = daemon.rpc("config.facts", json!({}));
        assert_eq!(
            fact(&running, "device.tun.address")["value"]["list"][0],
            "172.19.0.1/30"
        );
    });
}

#[test]
fn dns_answers_follow_the_destination() {
    isolated(|| {
        let mut cfg = standard_profile(json!([]));
        cfg["dns"] = json!({"hosts":{"proxied.test":["127.0.0.1"]}});
        let node = start_listening(&cfg);
        let daemon = client(
            vec![proxy("node", "127.0.0.1", node.ports().socks)],
            json!([
                {"domain":"direct.test","to":"a"},
                {"domain":"blocked.test","action":"reject"}
            ]),
            "node",
        );
        assert_eq!(
            dns(&daemon, "direct.test", "A")["result"]["addresses"],
            json!(["127.0.0.1"])
        );
        let blocked = dns(&daemon, "blocked.test", "A");
        assert_eq!(blocked["result"]["addresses"], json!([]));
        assert_eq!(blocked["result"]["kind"], "empty");
        assert_eq!(blocked["result"]["rcode"], "noerror");
        assert_fake_delivery(&daemon, &node, "proxied.test");
    });
}

#[test]
fn destination_answers_follow_mode_reload_and_explicit_dns() {
    isolated(|| {
        let mut cfg = standard_profile(json!([{"mode":"global","to":"block"}]));
        let mut device = standard_device();
        device["inbounds"].as_array_mut().unwrap().push(json!({
            "type":"dns", "name":"dns-in", "listen":"127.0.0.1","listen_port":0
        }));
        let daemon = FixtureConfig {
            profile: cfg.clone(),
            device,
        }
        .start();
        let name = "mode-change.test";
        let initial = dns(&daemon, name, "A");
        assert_eq!(initial["fact_key"], "dns.answer.direct");
        assert_eq!(initial["route"]["outbound"], "a");
        let inbound = daemon.listen_addr("dns-in");
        assert!(dns_ask_type(inbound, name, 1).ends_with(&Ipv4Addr::LOCALHOST.octets()));
        daemon.ok(&["mode", "global"]);
        let empty = dns_ask_type(inbound, name, 1);
        assert_eq!(empty[3] & 15, 0);
        assert_eq!(&empty[6..8], &[0, 0]);
        let blocked = dns(&daemon, name, "A");
        assert_eq!(blocked["fact_key"], "dns.answer.block");
        assert_eq!(blocked["route"]["rule"], 0);
        assert_eq!(blocked["result"]["kind"], "empty");

        // Settings without a server leave the answers to the destination.
        for (section, file) in [
            (json!({}), "empty.jsonc"),
            (json!({"strategy":"ipv4_only"}), "strategy.jsonc"),
        ] {
            cfg["dns"] = section;
            let file = daemon.write_file(file, &cfg);
            daemon.ok(&["config", "apply", file.to_str().unwrap()]);
            assert_eq!(dns(&daemon, name, "A")["fact_key"], "dns.answer.block");
        }

        cfg["dns"] = json!({"servers":[{"type":"fakeip","name":"fake"}],"final":"fake"});
        let file = daemon.write_file("explicit.jsonc", &cfg);
        daemon.ok(&["config", "apply", file.to_str().unwrap()]);
        let explicit = dns(&daemon, name, "A");
        assert!(explicit["route"].is_null(), "{explicit}");
        assert_eq!(explicit["result"]["kind"], "fake_ip", "{explicit}");
        let facts = daemon.rpc("config.facts", json!({}));
        let overridden = fact(&facts, "dns.answer.block");
        assert_eq!(overridden["source"]["explicit"]["path"], "/dns");
        assert_eq!(overridden["supersedes"]["value"]["text"], "empty");
        cfg["dns"] = json!({"hosts":{(name):["192.0.2.7"]}});
        let file = daemon.write_file("fixed.jsonc", &cfg);
        daemon.ok(&["config", "apply", file.to_str().unwrap()]);
        assert_eq!(
            dns(&daemon, name, "A")["result"]["addresses"],
            json!(["192.0.2.7"])
        );
    });
}

fn assert_fake_delivery(daemon: &Daemon, node: &Daemon, name: &str) {
    let report = dns(daemon, name, "A");
    assert_eq!(report["result"]["kind"], "fake_ip", "{report}");
    assert_eq!(report["result"]["ttl"], 1);
    let ip = report["result"]["addresses"][0]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let echo = echo_server();
    let mut stream = socks5(daemon.ports().socks(), SocketAddr::new(ip, echo.port())).unwrap();
    roundtrip(&mut stream, b"fake address to domain");
    let client_flows = daemon.json(&["flows", "list"]);
    let destination = format!("{name}:{}", echo.port());
    assert!(
        client_flows["flows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["destination"] == destination
                && f["domain"] == name
                && f["domain_source"] == "fakeip"),
        "{client_flows}"
    );
    let flows = node.json(&["flows", "list"]);
    assert!(
        flows["flows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["domain"] == name && f["domain_source"] == "request"),
        "{flows}"
    );
}

#[test]
fn ip_rule_delays_resolution_and_node_receives_domain() {
    isolated(|| {
        let mut cfg = standard_profile(json!([]));
        cfg["dns"] = json!({"hosts":{"ip-rule.test":["127.0.0.1"]}});
        let node = start_listening(&cfg);
        let daemon = client(
            vec![proxy("node", "127.0.0.1", node.ports().socks)],
            json!([
                {"ip_cidr":["127.0.0.1/32"],"resolve":true,"to":"node"}
            ]),
            "block",
        );
        assert_fake_delivery(&daemon, &node, "ip-rule.test");
    });
}

#[test]
fn application_dns_signals_are_nxdomain_and_https_is_empty() {
    isolated(|| {
        let mut cfg = standard_profile(json!([]));
        let mut device = standard_device();
        device["inbounds"].as_array_mut().unwrap().push(json!({
            "type":"dns","name":"dns-in","listen":"127.0.0.1","listen_port":0
        }));
        let daemon = FixtureConfig {
            profile: cfg.clone(),
            device,
        }
        .start();
        let inbound = daemon.listen_addr("dns-in");
        for name in [
            "Use-Application-DNS.Net.",
            "mask.icloud.com",
            "mask-h2.icloud.com",
        ] {
            for (rr, code) in [("A", 1), ("AAAA", 28)] {
                let report = dns(&daemon, name, rr);
                assert_eq!(report["result"]["rcode"], "nxdomain");
                assert_eq!(report["fact_key"], "dns.application_signals");
                assert_eq!(report["reason"]["code"], "config.dns_application_signals");
                let reply = dns_ask_type(inbound, name.trim_end_matches('.'), code);
                assert_eq!(reply[3] & 15, 3);
                assert_eq!(&reply[6..8], &[0, 0]);
            }
        }
        for name in ["ordinary.test", "mask.icloud.com"] {
            let https = dns(&daemon, name, "HTTPS");
            assert_eq!(https["result"]["rcode"], "noerror");
            assert_eq!(https["result"]["addresses"], json!([]));
            assert_eq!(https["fact_key"], "dns.suppress_https_records");
        }
        for name in ["other.mask.icloud.com", "dns.google"] {
            assert_eq!(
                dns(&daemon, name, "A")["result"]["addresses"],
                json!(["127.0.0.1"])
            );
        }
        let output = daemon.ok(&["dns", "query", "mask.icloud.com"]);
        assert!(
            output.contains("dns.application_signals") && output.contains("NXDOMAIN"),
            "{output}"
        );
        let facts = daemon.rpc("config.facts", json!({}));
        assert_eq!(
            fact(&facts, "dns.application_signals")["source"]["derived"]["reason"]["code"],
            "config.dns_application_signals"
        );

        cfg["dns"] = json!({"servers":[{"type":"system","name":"local"}],"final":"local"});
        let file = daemon.write_file("explicit-dns.jsonc", &cfg);
        let plan = daemon.rpc(
            "config.plan",
            json!({"config":cfg.to_string(),"facts":"all"}),
        );
        let signal = fact(&plan, "dns.application_signals");
        assert_eq!(signal["source"]["explicit"]["path"], "/dns");
        assert_eq!(
            signal["supersedes"]["value"]["list"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        daemon.ok(&["config", "apply", file.to_str().unwrap()]);
        for name in [
            "use-application-dns.net",
            "mask.icloud.com",
            "mask-h2.icloud.com",
        ] {
            let reply = dns_ask_type(inbound, name, 1);
            assert_eq!(reply[3] & 15, 0);
            assert!(reply.ends_with(&Ipv4Addr::LOCALHOST.octets()));
        }
    });
}

#[test]
fn manual_tcp_selection_delegates_udp() {
    isolated(|| {
        let tcp = start_listening(&standard_profile(json!([])));
        let relay = start_listening(&standard_profile(json!([])));
        let udp = udp_echo();
        let nodes = vec![
            json!({"type":"http","name":"tcp","server":format!("127.0.0.1:{}", tcp.ports().http)}),
            proxy("relay", "127.0.0.1", relay.ports().socks),
            json!({"type":"selector","name":"choose","members":["tcp","direct","relay"],"default":"tcp"}),
        ];
        let daemon = client(nodes, json!([]), "choose");
        assert_eq!(
            socks5_udp(
                daemon.ports().socks(),
                "127.0.0.1",
                udp.port(),
                b"delegated"
            )
            .unwrap(),
            b"delegated"
        );
        let mut stream = socks5(daemon.ports().socks(), echo_server()).unwrap();
        roundtrip(&mut stream, b"still tcp");
        assert_eq!(
            tcp.json(&["flows", "list"])["flows"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let state = daemon.json(&["groups", "list"]);
        assert_eq!(state["selectors"]["choose"], "tcp");
        assert_eq!(state["groups"]["choose"]["udp"], "relay");
        let text = daemon.ok(&["groups", "list"]);
        assert!(
            text.lines().any(|l| l
                .split_whitespace()
                .take(4)
                .eq(["choose", "manual", "tcp", "relay"])),
            "{text}"
        );
        let why = json!({"code":"config.group_udp_member","params":{"group":"choose","selected":"tcp","member":"relay"}});
        let explain = daemon.json(&["why", "-v", "127.0.0.1:53", "--transport", "udp"]);
        assert_eq!(explain["route"]["selectors"][0]["decision"], why);
        let mut id = None;
        wait_until("the delegated UDP session to close", || {
            let recent = daemon.json(&["flows", "closed"]);
            id = recent["flows"]
                .as_array()
                .unwrap()
                .iter()
                .find(|flow| {
                    flow["network"] == "udp" && flow["route"]["selectors"][0]["decision"] == why
                })
                .and_then(|flow| flow["id"].as_u64());
            id.is_some()
        });
        let detail = daemon.ok(&["why", "--flow", &id.unwrap().to_string()]);
        assert!(detail.contains("config.group_udp_member"), "{detail}");
        let facts = daemon.ok(&["config", "facts"]);
        assert!(
            facts.contains("groups.choose.udp") && facts.contains("config.group_udp_member"),
            "{facts}"
        );
        // Nothing changes, so a preview only counts what stays.
        let plan = daemon.ok(&["config", "plan"]);
        assert!(!plan.contains("groups.choose.udp"), "{plan}");
        assert!(
            plan.contains(" more settings unchanged; --all lists them"),
            "{plan}"
        );
    });
}

#[test]
fn nested_groups_follow_udp_capability_and_refuse_without_a_member() {
    isolated(|| {
        let mut cfg = standard_profile(json!([]));
        cfg["nodes"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"http","name":"tcp","server":"127.0.0.1:9"}));
        cfg["nodes"].as_array_mut().unwrap().push(json!({"type":"shadowsocks","name":"ss","server":"127.0.0.1:9","method":"aes-128-gcm","password":"secret"}));
        cfg["groups"].as_array_mut().unwrap().extend([
            json!({"type":"selector","name":"inner","members":["tcp","direct","ss","a"]}),
            json!({"type":"selector","name":"outer","members":["tcp","inner"]}),
            json!({"type":"fallback","name":"auto","members":["tcp","outer"]}),
        ]);
        cfg["final"] = json!("auto");
        let daemon = start_listening(&cfg);
        let route =
            || daemon.json(&["why", "-v", "127.0.0.1:53", "--transport", "udp"])["route"].clone();
        assert_eq!(route()["chain"], json!(["auto", "outer", "inner", "ss"]));
        daemon.ok(&["groups", "select", "inner", "a"]);
        assert_eq!(route()["code"], "group.no_udp_member");
        daemon.ok(&["groups", "select", "inner", "tcp"]);
        // A failed SOCKS relay remains the manual group's UDP choice.
        let mut unavailable = cfg.clone();
        let inner = unavailable["groups"].as_array().unwrap().len() - 3;
        unavailable["nodes"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"socks","name":"offline","server":"127.0.0.1:9"}));
        unavailable["groups"][inner]["members"] = json!(["tcp", "offline", "direct"]);
        let file = daemon.write_file("offline.jsonc", &unavailable);
        daemon.ok(&["config", "apply", file.to_str().unwrap()]);
        let echo = udp_echo();
        assert!(socks5_udp(daemon.ports().socks(), "127.0.0.1", echo.port(), b"offline").is_err());
        assert_eq!(route()["outbound"], "offline");
        assert_eq!(
            daemon.json(&["groups", "list"])["selectors"]["inner"],
            "tcp"
        );
        let index = cfg["groups"].as_array().unwrap().len() - 3;
        cfg["groups"][index]["members"] = json!(["tcp", "direct"]);
        let preview = daemon.rpc(
            "config.plan",
            json!({"config":cfg.to_string(),"facts":"all"}),
        );
        for tag in ["inner", "outer", "auto"] {
            let fact = fact(&preview, &format!("groups.{tag}.udp"));
            assert_eq!(
                fact["status"]["invalid"]["code"], "group.no_udp_member",
                "{fact}"
            );
        }
        let file = daemon.write_file("no-udp.jsonc", &cfg);
        daemon.ok(&["config", "apply", file.to_str().unwrap()]);
        let rejected = route();
        assert_eq!(rejected["code"], "group.no_udp_member", "{rejected}");
        assert_eq!(rejected["params"], json!({"group":"auto","selected":"tcp"}));
        let udp = udp_echo();
        assert!(socks5_udp(daemon.ports().socks(), "127.0.0.1", udp.port(), b"rejected").is_err());
        let recent = daemon.json(&["flows", "rejected"]);
        assert!(
            recent["flows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["rejection"]["code"] == "group.no_udp_member"
                    && f["rejection"]["params"] == rejected["params"]),
            "{recent}"
        );
        let id = recent["flows"][0]["id"].to_string();
        assert!(
            daemon
                .ok(&["why", "--flow", &id])
                .contains("group.no_udp_member")
        );
        assert!(daemon.json(&["groups", "list"])["groups"]["outer"]["udp"].is_null());
        cfg["final"] = json!("outer");
        let file = daemon.write_file("manual.jsonc", &cfg);
        daemon.ok(&["config", "apply", file.to_str().unwrap()]);
        assert_eq!(route()["params"]["group"], "outer");
        cfg["final"] = json!("inner");
        let file = daemon.write_file("inner.jsonc", &cfg);
        daemon.ok(&["config", "apply", file.to_str().unwrap()]);
        assert_eq!(route()["code"], "group.no_udp_member");
        daemon.ok(&["groups", "select", "inner", "direct"]);
        assert_eq!(route()["outbound"], "direct");
        assert_eq!(
            socks5_udp(daemon.ports().socks(), "127.0.0.1", udp.port(), b"selected").unwrap(),
            b"selected"
        );
    });
}

#[test]
fn subscription_uses_policy_then_retries_direct_once() {
    isolated(|| {
        let mut proxy_daemon = start_listening(&standard_profile(json!([])));
        let feed = http_server(
            r#"{"outbounds":[{"type":"socks","tag":"fixture","server":"127.0.0.1","server_port":1080}]}"#,
        );
        let mut cfg = standard_profile(
            json!([{"ip_cidr":"127.0.0.1/32","port":[feed.port()],"to":"download"}]),
        );
        cfg["nodes"].as_array_mut().unwrap().push(proxy(
            "download",
            "127.0.0.1",
            proxy_daemon.ports().socks,
        ));
        cfg["subscriptions"] = json!([{"type":"remote","name":"source","url":format!("http://{feed}/sub"),"update_interval":"1d"}]);
        let daemon = start_listening(&cfg);
        assert_eq!(daemon.json(&["subscriptions", "list"])[0]["nodes"], 1);
        let served = proxy_daemon.json(&["flows", "closed"]);
        assert!(
            served["flows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["destination"] == feed.to_string()),
            "{served}"
        );
        proxy_daemon.signal(Signal::TERM);
        assert!(proxy_daemon.wait_exit(WAIT).success());
        let updated = daemon.json(&["subscriptions", "update", "source"]);
        assert!(updated["error"].is_null(), "{updated}");
        assert_eq!(
            updated["kernel_decision"]["code"], "kernel.direct_retry",
            "{updated}"
        );
        let closed = daemon.json(&["flows", "closed"]);
        let flow = closed["flows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["route"]["kernel"]["decision"]["code"] == "kernel.direct_retry")
            .unwrap();
        let id = flow["id"].to_string();
        let detail = daemon.json(&["why", "--flow", &id]);
        assert_eq!(
            detail["summary"]["kernel"]["key"], "subscriptions.source.download_route",
            "{detail}"
        );
        println!("subscription retry\n{}", daemon.ok(&["why", "--flow", &id]));
    });
}

#[test]
fn negative_dns_requires_proxy_confirmation() {
    use std::{
        io::Read,
        net::TcpListener,
        sync::{Arc, Mutex},
    };

    if rerun_as_namespace_root() {
        return;
    }
    netns::isolated("nameserver 127.0.0.54\n", || {
        let local = Arc::new(Mutex::new(Vec::new()));
        let local_queries = local.clone();
        serve_dns_records(UdpSocket::bind("127.0.0.54:53").unwrap(), move |name| {
            local_queries.lock().unwrap().push(name.to_owned());
            Some(Ipv4Addr::LOCALHOST)
        });

        let authority = test_authority::Hierarchy::start();
        let names = [
            "present",
            "absent",
            "nodata",
            "broken",
            "non-aa",
            "short",
            "alias",
            "eof",
            "explicit",
            "glueless",
            "concurrent",
        ]
        .map(|label| format!("{label}.example.test"));
        let mut cfg = standard_profile(json!([]));
        cfg["dns"] = json!({"hosts": names.iter().map(|name| (name.clone(),json!(["127.0.0.1"]))).collect::<serde_json::Map<_,_>>()});
        let node = start_listening(&cfg);
        let mut cfg = standard_profile(json!([
            {"port":53,"action":"reject"},
            {"domain":"eof.example.test","to":"egress"}
        ]));
        cfg["groups"].as_array_mut().unwrap().push(json!({
            "type":"selector","name":"egress","members":["node","block"]
        }));
        cfg["nodes"]
            .as_array_mut()
            .unwrap()
            .push(proxy("node", "127.0.0.1", node.ports().socks));
        cfg["final"] = json!("node");
        let mut device = standard_device();
        device["inbounds"].as_array_mut().unwrap().push(json!({
            "type":"dns","name":"dns-in","listen":"127.0.0.1","listen_port":0
        }));
        let daemon = FixtureConfig {
            profile: cfg.clone(),
            device,
        }
        .start();
        let inbound = daemon.listen_addr("dns-in");
        let trigger = |name: &str, port| {
            let report = dns(&daemon, name, "A");
            assert_eq!(report["result"]["kind"], "fake_ip", "{report}");
            let ip = report["result"]["addresses"][0]
                .as_str()
                .unwrap()
                .parse()
                .unwrap();
            socks5(daemon.ports().socks(), SocketAddr::new(ip, port))
        };
        for name in &names[..7] {
            assert!(trigger(name, 1).is_err());
            wait_until("a query at the authority", || {
                authority.received("192.0.2.53", name)
            });
            if name.starts_with("absent.")
                || name.starts_with("alias.")
                || name.starts_with("short.")
            {
                wait_until("authoritative negative", || {
                    dns(&daemon, name, "A")["result"]["rcode"] == "nxdomain"
                });
                for ty in ["A", "AAAA", "HTTPS"] {
                    let report = dns(&daemon, name, ty);
                    assert_eq!(report["result"]["rcode"], "nxdomain", "{report}");
                    assert_eq!(
                        report["reason"],
                        json!({"code":"dns.authoritative_nxdomain","params":{"outbound":"node","authority":"192.0.2.53"}})
                    );
                    assert!(report["result"]["ttl"].as_u64().unwrap() <= 300);
                }
            } else {
                assert_eq!(dns(&daemon, name, "A")["result"]["kind"], "fake_ip");
            }
        }
        let name = "alias.example.test";
        for rr in [1, 28, 65] {
            let bytes = dns_ask_type(inbound, name, rr);
            let reply = hickory_proto::op::Message::from_vec(&bytes).unwrap();
            assert_eq!(
                reply.metadata.response_code,
                hickory_proto::op::ResponseCode::NXDomain
            );
            assert_eq!(reply.answers[0].name.to_ascii(), format!("{name}."));
            assert_eq!(
                reply.answers[0].record_type(),
                hickory_proto::rr::RecordType::CNAME
            );
            assert_eq!(reply.authorities[0].name.to_ascii(), "example.test.");
            assert!(reply.authorities[0].ttl <= 60);
        }
        let printed = daemon.ok(&["dns", "query", "absent.example.test", "--origin", "hijack"]);
        assert!(
            printed.contains("dns.authoritative_nxdomain") && printed.contains("192.0.2.53"),
            "{printed}"
        );
        println!("{printed}");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut stream = trigger(&names[7], port).unwrap();
        let (remote, _) = listener.accept().unwrap();
        daemon.ok(&[
            "groups", "select", "egress", "block", "--policy", "preserve",
        ]);
        drop(remote);
        assert_eq!(stream.read(&mut [0]).unwrap(), 0);
        drop(stream);
        wait_until("confirmation after an empty stream", || {
            dns(&daemon, &names[7], "A")["result"]["rcode"] == "nxdomain"
        });
        assert!(trigger(&names[9], 1).is_err());
        wait_until("glueless referral resolved through the node", || {
            dns(&daemon, &names[9], "A")["result"]["rcode"] == "nxdomain"
        });
        assert!(authority.received("192.0.2.52", "nameserver.test"));

        assert!(trigger(&names[10], 1).is_err());
        wait_until("one authoritative query in flight", || {
            authority.received("192.0.2.53", &names[10])
        });
        for _ in 0..3 {
            assert!(trigger(&names[10], 1).is_err());
        }
        authority.release();
        wait_until("shared negative result", || {
            dns(&daemon, &names[10], "A")["result"]["rcode"] == "nxdomain"
        });
        assert_eq!(authority.count("198.41.0.4", &names[10]), 1);
        let kernel = daemon.json(&["flows", "closed"]);
        assert!(
            kernel["flows"]
                .as_array()
                .unwrap()
                .iter()
                .any(
                    |f| f["route"]["kernel"]["key"] == "dns.negative_confirmation"
                        && f["route"]["outbound"] == "node"
                )
        );
        let through_node = node.json(&["flows", "closed"]);
        for addr in ["198.41.0.4:53", "192.0.2.52:53", "192.0.2.53:53"] {
            assert!(
                through_node["flows"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|f| f["destination"] == addr),
                "{through_node}"
            );
        }
        wait_until("SOA minimum to expire", || {
            dns(&daemon, &names[5], "A")["result"]["kind"] == "fake_ip"
        });
        daemon.ok(&["mode", "global"]);
        assert_eq!(dns(&daemon, &names[1], "A")["result"]["kind"], "fake_ip");

        assert!(trigger(&names[1], 1).is_err());
        wait_until("a fresh negative in the new mode", || {
            dns(&daemon, &names[1], "A")["result"]["rcode"] == "nxdomain"
        });
        cfg["rules"] = json!([{"port":54,"action":"reject"}]);
        let file = daemon.write_file("changed.jsonc", &cfg);
        daemon.ok(&["config", "apply", file.to_str().unwrap()]);
        assert_eq!(dns(&daemon, &names[1], "A")["result"]["kind"], "fake_ip");
        cfg["dns"] = json!({"servers":[{"name":"fake","type":"fakeip"}],"final":"fake"});
        let file = daemon.write_file("explicit-dns.jsonc", &cfg);
        daemon.ok(&["config", "apply", file.to_str().unwrap()]);
        assert!(trigger(&names[8], 1).is_err());
        assert_eq!(dns(&daemon, &names[1], "A")["result"]["kind"], "fake_ip");
        assert!(!authority.received("198.41.0.4", &names[8]));
        let local = local.lock().unwrap();
        assert!(local.is_empty(), "{local:?}");
    });
}

#[test]
fn kernel_downloads_respect_policy_and_bootstrap_an_empty_group() {
    isolated(|| {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/resource", server.local_addr().unwrap());
        for (rule, final_tag, expected) in [
            (
                json!({"ip_cidr":"127.0.0.1/32","action":"reject","name":"denied"}),
                "a",
                "rule 1 (denied)",
            ),
            (
                json!({"ip_cidr":"127.0.0.1/32","action":"reject","method":"drop"}),
                "a",
                "rule 1",
            ),
            (
                json!({"ip_cidr":"127.0.0.1/32","port":1,"to":"a"}),
                "block",
                "final",
            ),
        ] {
            let mut cfg = standard_profile(json!([rule]));
            cfg["final"] = json!(final_tag);
            cfg["subscriptions"] = json!([{"type":"remote","name":"source","url":url}]);
            cfg["rule_sets"] = json!([{"name":"list","type":"remote","format":"source","url":url}]);
            let daemon = start_listening(&cfg);
            let rejected = daemon.json(&["flows", "rejected"]);
            let refused = rejected["flows"]
                .as_array()
                .unwrap()
                .iter()
                .find(|f| f["route"]["kernel"]["key"] == "subscriptions.source.download_route")
                .expect("subscription refusal");
            let detail = daemon.json(&["why", "--flow", &refused["id"].to_string()]);
            assert!(
                detail["rejection"]["reason"]
                    .as_str()
                    .unwrap()
                    .contains(expected),
                "{detail}"
            );
            for command in ["subscriptions", "rule-sets"] {
                let args = [command, "list"];
                let report = daemon.json(&args);
                assert!(daemon.ok(&args).contains(expected));
                assert_eq!(
                    report[0]["kernel_decision"]["code"], "kernel.policy_denied",
                    "{report}"
                );
                assert!(
                    report[0]["kernel_decision"]["params"]["policy"]
                        .as_str()
                        .unwrap()
                        .contains(expected),
                    "{report}"
                );
            }
        }
        server.set_nonblocking(true).unwrap();
        assert_eq!(
            server.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        let feed = http_server(
            r#"{"outbounds":[{"type":"socks","tag":"fixture","server":"127.0.0.1","server_port":1080}]}"#,
        );
        let mut cfg =
            standard_profile(json!([{"ip_cidr":"127.0.0.1/32","port":feed.port(),"to":"source"}]));
        cfg["subscriptions"] =
            json!([{"type":"remote","name":"source","url":format!("http://{feed}/sub")}]);
        let daemon = start_listening(&cfg);
        let status = daemon.json(&["subscriptions", "list"]);
        assert_eq!(status[0]["nodes"], 1, "{status}");
        assert_eq!(
            status[0]["kernel_decision"]["code"], "kernel.direct_retry",
            "{status}"
        );
    });
}

fn serve_doh(
    runtime: &tokio::runtime::Runtime,
    bind: Ipv4Addr,
    answer: Ipv4Addr,
) -> (String, u16, std::sync::mpsc::Receiver<SocketAddr>) {
    let (ca, cert, key) = naive::pki();
    let tls = std::sync::Arc::new(
        rivulet_tls::ServerConfig::builder(&cert, &key)
            .alpn(&[b"h2"])
            .build()
            .unwrap(),
    );
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind((bind, 0)))
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    let (seen, queries) = std::sync::mpsc::channel();
    runtime.spawn(async move {
        while let Ok((tcp, peer)) = listener.accept().await {
            let tls = tls.clone();
            let seen = seen.clone();
            tokio::spawn(async move {
                let Ok(tls) = tls.accept(tcp).await else {
                    return;
                };
                let Ok(mut conn) = h2::server::handshake(tls).await else {
                    return;
                };
                while let Some(Ok((req, mut respond))) = conn.accept().await {
                    let seen = seen.clone();
                    tokio::spawn(async move {
                        let mut body = req.into_body();
                        let mut query = Vec::new();
                        while let Some(Ok(bytes)) = body.data().await {
                            body.flow_control().release_capacity(bytes.len()).unwrap();
                            query.extend_from_slice(&bytes);
                        }
                        // Echo the question and append a single IPv4 answer.
                        query[2..4].copy_from_slice(&[0x81, 0x80]);
                        query[6..12].fill(0);
                        let mut end = 12;
                        while query[end] != 0 {
                            end += 1 + usize::from(query[end]);
                        }
                        query.truncate(end + 5);
                        if query[end + 1..end + 3] == [0, 1] {
                            let _ = seen.send(peer);
                            query[7] = 1;
                            query.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
                            query.extend_from_slice(&answer.octets());
                        }
                        let head = http::Response::builder()
                            .header("content-type", "application/dns-message")
                            .body(())
                            .unwrap();
                        if let Ok(mut stream) = respond.send_response(head, false) {
                            let _ = stream.send_data(query.into(), true);
                        }
                    });
                }
            });
        }
    });
    (ca, port, queries)
}

#[test]
fn node_dns_uses_a_separate_direct_connection_in_global_mode() {
    isolated(|| {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let resolver = Ipv4Addr::new(223, 5, 5, 5);
        assert!(
            std::process::Command::new("ip")
                .args(["addr", "add", "223.5.5.5/32", "dev", "lo"])
                .status()
                .unwrap()
                .success()
        );
        let (ca, port, queries) = serve_doh(&runtime, resolver, Ipv4Addr::LOCALHOST);
        let (proxy_port, proxy_ca, tunnels) = naive::start_proxy(&runtime);
        let name = "cold.example.com";
        let mut cfg = json!({
            "nodes":[{"name":"node","type":"naive","server":format!("{name}:{proxy_port}"),
                      "username":"user","password":"test-password","tls":{"server_name":"127.0.0.1","certificate":proxy_ca}}],
            "groups":[{"name":"proxy","members":["node"]}], "final":"proxy",
            "dns":{"servers":[{"name":"ali-dns","type":"doh","server":resolver,"port":port,
                               "tls":{"server_name":"127.0.0.1","certificate":ca}}],
                   "rules":[{"origin":"outbound","server":"ali-dns"}],"final":"ali-dns"}
        });
        let daemon = start_listening(&cfg);
        daemon.ok(&["mode", "global"]);
        let plan = daemon.rpc("config.facts", json!({}));
        let node_route = "dns.servers.ali-dns.node_route";
        assert_eq!(fact(&plan, node_route)["value"]["text"], "node");
        assert_eq!(
            fact(&plan, "dns.servers.ali-dns.route")["value"]["text"],
            "request"
        );
        let lookup = |domain, origin| daemon.json(&["dns", "query", domain, "--origin", origin]);
        let first = lookup(name, "outbound");
        assert_eq!(first["cache"], "miss", "{first}");
        assert_eq!(
            first["result"]["addresses"],
            json!(["127.0.0.1"]),
            "{first}"
        );
        assert_eq!(
            first["servers"][0]["kernel_decision"]["code"],
            "config.kernel_node_route"
        );
        assert_eq!(first["servers"][0]["egress"], "direct");
        assert!(first["elapsed_ms"].as_u64().unwrap() < 1000, "{first}");
        assert!(tunnels.lock().unwrap().is_empty());
        let node_connection = queries.try_recv().unwrap();
        let flows = daemon.json(&["flows", "list"]);
        let transport = flows["flows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["route"]["kernel"]["key"] == node_route)
            .expect("node DNS transport");
        assert_eq!(transport["route"]["kernel"]["class"], "node");
        assert_eq!(transport["route"]["outbound"], "direct");

        // The same question must not borrow a cached answer or an HTTP/2 connection from the other route.
        let ordinary = lookup(name, "hijack");
        assert_eq!(ordinary["cache"], "miss", "{ordinary}");
        assert_eq!(
            ordinary["result"]["addresses"],
            json!(["127.0.0.1"]),
            "{ordinary}"
        );
        assert_eq!(ordinary["servers"][0]["egress"], "node", "{ordinary}");
        assert_ne!(queries.try_recv().unwrap(), node_connection);
        let upstream = format!("{resolver}:{port}");
        assert!(tunnels.lock().unwrap().contains(&upstream));
        let again = lookup("next.example.com", "outbound");
        assert_eq!(again["servers"][0]["egress"], "direct", "{again}");
        assert_eq!(again["result"]["addresses"], json!(["127.0.0.1"]));

        assert_eq!(queries.try_recv().unwrap(), node_connection);
        assert!(!daemon.log().contains("direct retry"));

        cfg["dns"]["servers"][0]["detour"] = json!("proxy");
        let path = daemon.write_file("cycle.jsonc", &cfg);
        let check = daemon.cli(&["config", "check", path.to_str().unwrap()]);
        let error = String::from_utf8(check.stderr).unwrap();
        assert!(!check.status.success());
        assert!(
            error.contains("DNS dependency cycle")
                && error.contains("DNS server 'ali-dns'")
                && error.contains("outbound 'node'")
                && error.contains("outbound 'proxy'"),
            "{error}"
        );

        cfg["nodes"][0]["server"] = json!(format!("127.0.0.1:{proxy_port}"));
        let pinned = start_listening(&cfg);
        let report = pinned.json(&["dns", "query", name, "--origin", "outbound"]);
        assert_eq!(report["result"]["addresses"], json!(["127.0.0.1"]));
        assert_eq!(report["servers"][0]["egress"], "proxy");
        let flows = pinned.json(&["flows", "list"]);
        assert!(
            flows["flows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["route"]["kernel"]["key"] == node_route
                    && f["route"]["outbound"] == "proxy"),
            "{flows}"
        );
    });
}

#[test]
fn doh_routes_its_server_name_and_retries_the_exchange_directly() {
    isolated(|| {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (ca, port, _) = serve_doh(&runtime, Ipv4Addr::LOCALHOST, Ipv4Addr::new(192, 0, 2, 17));
        let mut proxy_daemon = start_listening(&standard_profile(json!([])));
        let mut cfg = standard_profile(json!([{"domain":"resolver.test","to":"hop"}]));
        cfg["nodes"].as_array_mut().unwrap().push(proxy(
            "hop",
            "127.0.0.1",
            proxy_daemon.ports().socks,
        ));
        cfg["final"] = json!("block");
        cfg["dns"] = json!({"servers":[{"type":"doh","name":"remote","server":"resolver.test","port":port,"bootstrap":["127.0.0.1"],"tls":{"server_name":"127.0.0.1","certificate":ca}}],"final":"remote"});
        let daemon = start_listening(&cfg);
        let first = dns(&daemon, "first.test", "A");
        assert_eq!(first["result"]["addresses"], json!(["192.0.2.17"]));
        assert_eq!(first["servers"][0]["egress"], "hop", "{first}");
        let flows = proxy_daemon.json(&["flows", "list"]);
        assert!(
            flows["flows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["destination"] == format!("127.0.0.1:{port}")),
            "{flows}"
        );
        // A policy change must also invalidate the existing HTTP/2 connection.
        let rules = cfg["rules"].clone();
        cfg["rules"] = json!([{"domain":"resolver.test","action":"reject","name":"denied"}]);
        for (name, blocked) in [("blocked.test", true), ("allowed.test", false)] {
            daemon.rpc(
                "config.apply",
                json!({"base_generation":daemon.generation(),"input":{"config":cfg.to_string()}}),
            );
            let result = dns(&daemon, name, "A");
            if blocked {
                assert_eq!(result["result"]["code"], "dns.failed", "{result}");
                assert_eq!(result["result"]["addresses"], json!([]));
                let state = daemon.json(&["groups", "list"]);
                let server = state["components"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|c| c["name"] == "remote")
                    .unwrap();
                assert_eq!(
                    server["kernel_decision"]["code"], "kernel.policy_denied",
                    "{state}"
                );
                assert!(
                    server["kernel_decision"]["params"]["policy"]
                        .as_str()
                        .unwrap()
                        .contains("rule 1 (denied)")
                );
                cfg["rules"] = rules.clone();
            } else {
                assert_eq!(result["result"]["addresses"], json!(["192.0.2.17"]));
            }
        }
        proxy_daemon.signal(Signal::KILL);
        let _ = proxy_daemon.wait_exit(WAIT);
        assert_eq!(
            dns(&daemon, "second.test", "A")["result"]["addresses"],
            json!(["192.0.2.17"])
        );
        let state = daemon.json(&["groups", "list"]);
        assert!(
            state["components"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["name"] == "remote"
                    && c["kernel_decision"]["code"] == "kernel.direct_retry"),
            "{state}"
        );
    });
}

/// Behind a router that hands out fake addresses of the same range, an answer
/// for a direct name would be taken for one of ours that was never issued.
#[test]
fn a_direct_name_the_network_fakes_gets_an_address_of_ours() {
    if rerun_as_namespace_root() {
        return;
    }
    netns::isolated("nameserver 127.0.0.54\n", || {
        let theirs = Ipv4Addr::new(198, 18, 0, 119);
        serve_dns_records(UdpSocket::bind("127.0.0.54:53").unwrap(), move |name| {
            Some(if name.starts_with("faked") {
                theirs
            } else {
                Ipv4Addr::LOCALHOST
            })
        });
        let mut cfg = standard_profile(json!([]));
        cfg["final"] = json!("direct");
        let daemon = start_listening(&cfg);
        let real = dns(&daemon, "real.example.test", "A");
        assert_eq!(real["result"]["kind"], "real", "{real}");
        assert_eq!(real["result"]["addresses"], json!(["127.0.0.1"]));
        let ours = dns(&daemon, "faked.example.test", "A");
        assert_eq!(ours["result"]["kind"], "fake_ip", "{ours}");
        let ours = ours["result"]["addresses"][0].as_str().unwrap().to_owned();
        assert!(
            ours.starts_with("198.18.") && ours != theirs.to_string(),
            "{ours}"
        );
        // The address is the name's, and only the direct connection learns theirs.
        let route = daemon.rpc(
            "route.explain",
            json!({"destination": format!("{ours}:443")}),
        );
        assert_eq!(route["route"]["outbound"], "direct", "{route}");
        let _ = socks5(
            daemon.ports().socks(),
            SocketAddr::new(ours.parse().unwrap(), 9),
        );
        wait_until("the flow to go to the network's own address", || {
            let flows = daemon.json(&["flows", "closed"]);
            flows.to_string().contains(&theirs.to_string())
        });
    });
}

#[test]
fn inferred_fakeip_moves_away_from_a_new_route_without_closing_flows() {
    isolated(|| {
        occupy("198.18.1.0/24");
        let node = start_listening(&standard_profile(json!([])));
        let mut cfg = standard_profile(json!([]));
        cfg["nodes"] = json!([proxy("node", "127.0.0.1", node.ports().socks)]);
        cfg["final"] = json!("node");
        cfg.as_object_mut().unwrap().remove("groups");
        let daemon = start_listening(&cfg);
        let facts = daemon.rpc("config.facts", json!({}));
        let chosen = fact(&facts, "dns.fakeip_range");
        assert_eq!(chosen["value"]["list"][0], "10.252.0.0/15");
        assert_eq!(
            chosen["source"]["derived"]["basis"][0]["network_prefix"],
            "198.18.1.0/24"
        );
        let query = |kind| {
            dns(&daemon, "live.example.test", kind)["result"]["addresses"][0]
                .as_str()
                .unwrap()
                .to_owned()
        };
        let addr = query("A");
        let v6 = query("AAAA");
        let mut stream = socks5(
            daemon.ports().socks(),
            SocketAddr::new(addr.parse().unwrap(), echo_server().port()),
        )
        .unwrap();
        roundtrip(&mut stream, b"before rotation");
        occupy("10.253.1.0/24");
        wait_until("a specific route to move the fake pool", || {
            query("A").starts_with("172.28.")
        });
        assert_eq!(v6, query("AAAA"));
        roundtrip(&mut stream, b"after rotation");
        let log = daemon.ok(&["logs"]);
        assert!(log.contains("dns.fakeip_range_changed"), "{log}");
        occupy("172.28.1.0/24");
        occupy("10.248.1.0/24");
        wait_until(
            "the exhausted IPv4 family to return an empty answer",
            || dns(&daemon, "live.example.test", "A")["result"]["addresses"] == json!([]),
        );
        assert_eq!(v6, query("AAAA"));
        let facts = daemon.rpc("config.facts", json!({}));
        assert_eq!(
            fact(&facts, "dns.fakeip_range")["status"]["invalid"]["code"],
            "config.fakeip_conflict"
        );

        cfg["dns"] = json!({"servers":[{"type":"fakeip","name":"chosen"}],"final":"chosen"});
        let path = daemon.write_file("specified.json", &cfg);
        for command in ["check", "plan"] {
            let report = daemon.ok(&["config", command, path.to_str().unwrap()]);
            assert!(
                report.contains("config.fakeip_conflict") && report.contains("198.18.1.0/24"),
                "{report}"
            );
        }
        daemon.ok(&["config", "apply", path.to_str().unwrap()]);
        assert!(query("A").starts_with("198.18."));
    });
}
