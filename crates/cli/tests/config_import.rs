use rivulet_cli::registry;
use rivulet_config::{
    edit_import,
    import::{Format, Preview, Status, parse},
    parse_config,
};
use serde_json::{Value, json};

fn convert(text: &str, format: Format) -> (Preview, Value) {
    let registry = registry();
    let preview = parse(text, &registry).unwrap();
    assert_eq!(preview.format, format);
    let text = edit_import(
        "{\n  // retained comment\n  \"endpoints\": [],\n}\n",
        &preview.fragment,
    )
    .unwrap();
    assert!(text.contains("// retained comment"));
    let validated = parse_config(&text, &registry).unwrap_or_else(|errors| panic!("{errors:?}"));
    (preview, validated.value().clone())
}

fn reported(preview: &Preview, location: &str, status: Status) -> bool {
    preview
        .report
        .items
        .iter()
        .any(|i| i.location == location && i.status == status)
}

#[test]
fn clash_maps_nodes_sources_groups_rules_and_dns() {
    let (preview, value) = convert(
        r##"
mixed-port: 7890
proxies:
  - {name: A, type: http, server: proxy.example, port: 8080, password: fixture-password, username: user}
  - {name: B, type: vmess, server: unsupported.example}
  - {name: C, type: http, server: proxy.example, port: 70000}
  - {name: D, type: http, server: proxy.example, port: 80, unknown-option: true}
proxy-providers:
  subscription:
    type: http
    url: https://example.org/nodes?token=fixture-token
    interval: 600
    header: {User-Agent: [FixtureAgent]}
  disk: {type: file, path: nodes.yaml, interval: 600}
  unsupported: {type: inline, payload: []}
proxy-groups:
  - {name: Choice, type: select, proxies: [Auto, DIRECT, B], use: [disk]}
  - {name: Auto, type: url-test, use: [subscription], interval: 60, tolerance: 100}
  - {name: Backup, type: fallback, proxies: [A, DIRECT]}
  - {name: Invalid, type: load-balance, proxies: [A]}
  - {name: Cycle A, type: select, proxies: [Cycle B]}
  - {name: Cycle B, type: select, proxies: [Cycle A]}
rule-providers:
  yaml: {type: file, path: rules.yaml, behavior: classical}
  text: {type: http, url: https://example.org/rules.txt, format: text, behavior: ipcidr, proxy: Choice}
  mrs: {type: http, url: https://example.org/rules.mrs, format: mrs, behavior: domain}
  wrong: {type: file, path: bad.mrs, format: mrs, behavior: classical}
rules:
  - 'AND,((DOMAIN-SUFFIX,example.org),(DST-PORT,80/443)),Choice'
  - 'RULE-SET,text,Auto,no-resolve'
  - 'IP-CIDR,192.0.2.0/24,Backup'
  - 'RULE-SET,wrong,Auto'
  - 'GEOIP,CN,Choice'
  - 'GEOSITE,private,fixture-password'
  - 'PROCESS-NAME,browser,A'
  - 'DOMAIN,bad#name,A'
  - 'MATCH,DIRECT'
  - 'DOMAIN,unreachable.example,A'
hosts:
  fixture.example: [192.0.2.1, '2001:db8::1']
  alias.example: other.example
dns:
  enable: true
  use-system-hosts: false
  default-nameserver: [192.0.2.2]
  nameserver: [https://dns.example/dns-query, quic://unsupported.example]
  nameserver-policy:
    '+.internal.example': 'tcp://192.0.2.3:5353'
  proxy-server-nameserver: [192.0.2.4]
  fake-ip-range: 198.18.0.1/16
"##,
        Format::Clash,
    );
    assert_eq!(value["final"], "direct");
    assert_eq!(
        value["rules"][0]["all"][1]["port_range"],
        json!(["80:80", "443:443"])
    );
    assert_eq!(value["rules"][1]["rule_set"], "text");
    assert!(value["rules"][1].get("resolve").is_none());
    assert_eq!(value["rules"][2]["resolve"], true);
    let sets: Vec<_> = value["rule_sets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|set| set["name"].as_str().unwrap())
        .collect();
    assert_eq!(sets, ["mrs", "text", "yaml", "geoip:cn", "geosite:private"]);
    // mihomo looks a name up for GEOIP; the policy of a rule that has none stays "block".
    assert_eq!(
        value["rules"][3],
        json!({"rule_set": "geoip:cn", "resolve": true, "to": "Choice"})
    );
    assert_eq!(
        value["rules"][4],
        json!({"rule_set": "geosite:private", "to": "block"})
    );
    assert_eq!(value["rules"][5]["process_name"], json!(["browser"]));
    let choice = value["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == "Choice")
        .unwrap();
    assert_eq!(
        choice["members"],
        json!(["Auto", "direct", {"subscription":"disk"}])
    );
    assert_eq!(value["subscriptions"][1]["user_agent"], "FixtureAgent");
    assert_eq!(value["dns"]["rules"][0]["origin"], "outbound");
    assert_eq!(
        value["dns"]["hosts"]["fixture.example"],
        json!(["192.0.2.1", "2001:db8::1"])
    );
    assert_eq!(value["dns"]["system_hosts"], false);
    for location in [
        "/proxies/1",
        "/proxies/2",
        "/proxies/3",
        "/proxy-providers/unsupported",
        "/proxy-groups/4",
        "/proxy-groups/5",
        "/rule-providers/wrong",
        "/rules/3",
        "/rules/5",
        "/rules/7",
        "/rules/9",
        "/hosts/alias.example",
        "/dns/nameserver/1",
    ] {
        assert!(reported(&preview, location, Status::Skipped), "{location}");
    }
    // What this device sets for itself is nothing missing.
    for location in ["/mixed-port", "/dns/fake-ip-range"] {
        assert!(reported(&preview, location, Status::Local), "{location}");
    }
    let name = |location: &str| {
        let item = preview.report.items.iter().find(|i| i.location == location);
        item.unwrap().name.clone().unwrap_or_default()
    };
    assert_eq!(name("/proxies/2"), "C");
    assert_eq!(name("/proxy-providers/unsupported"), "unsupported");
    assert_eq!(name("/rules/7"), "DOMAIN,bad#name,A");
    assert!(reported(&preview, "/proxy-groups/3", Status::Rewritten));
    assert!(reported(&preview, "/rules/4", Status::Rewritten));
    assert!(preview.report.geo_rules.is_empty());
    let report = serde_json::to_string(&preview.report).unwrap();
    assert!(!report.contains("fixture-password"));
    assert!(!report.contains("fixture-token"));
    assert!(!format!("{preview:?}").contains("fixture-password"));
}

#[test]
fn sing_box_preserves_rule_alternatives_references_and_defaults() {
    let long_tag = "x".repeat(70);
    let source = json!({
        "inbounds":[{"type":"tun","tag":"platform"}],
        "outbounds":[
            {"type":"selector","tag":long_tag,"outbounds":["up","local"],"default":"up","interrupt_exist_connections":true},
            {"type":"http","tag":"up","server":"proxy.example","server_port":8080},
            {"type":"direct","tag":"local"},
            {"type":"urltest","tag":"auto","outbounds":["up","local"],"interval":"2m","idle_timeout":"5m","tolerance":80,"url":"https://test.example"},
            {"type":"trojan","tag":"unsupported","password":"fixture-password"}
        ],
        "route":{
            "auto_detect_interface":true,
            "rule_set":[
                {"type":"local","tag":"local-rules","path":"fixture.json","format":"source"},
                {"type":"remote","tag":"binary","url":"https://example.org/list.srs?token=fixture-token","update_interval":"1d","download_detour":"up"},
                {"type":"inline","tag":"inline","rules":[]}
            ],
            "rules":[
                {"domain_suffix":["example.net"],"ip_cidr":["192.0.2.0/24"],"port":443,"port_range":"8000:9000","outbound":long_tag},
                {"type":"logical","mode":"or","invert":true,"rules":[{"domain":["example.org"]},{"rule_set":"binary"}],"action":"reject","method":"drop"},
                {"geoip":["cn"],"outbound":"up"},
                {"source_geoip":"private","action":"reject"},
                {"network":"tcp","action":"sniff"},
                {"outbound":"unsupported"},
                {"rule_set":"inline","outbound":"local"},
                {"inbound":"platform","outbound":"local"}
            ]
        },
        "dns":{
            "strategy":"prefer_ipv6",
            "servers":[
                {"type":"https","tag":"encrypted","server":"dns.example","domain_resolver":"resolver","path":"/resolve"},
                {"type":"udp","tag":"resolver","server":"192.0.2.8"},
                {"type":"quic","tag":"unsupported","server":"192.0.2.9"},
                {"type":"tls","tag":"dangling","server":"dns2.example","domain_resolver":"unsupported"}
            ],
            "rules":[{"domain_suffix":"corp.example","server":"resolver"},{"query_type":["HTTPS"],"action":"reject"},{"server":"unsupported"}]
        }
    });
    let (preview, value) = convert(&source.to_string(), Format::SingBox);
    assert_eq!(value["final"], &long_tag[..64]);
    assert_eq!(value["rules"][0]["to"], &long_tag[..64]);
    assert_eq!(
        value["rules"][0]["all"][0]["any"][1]["ip_cidr"][0],
        "192.0.2.0/24"
    );
    assert_eq!(
        value["rules"][0]["all"][1]["any"][1]["port_range"][0],
        "8000:9000"
    );
    assert_eq!(value["rules"][1]["not"]["any"][1]["rule_set"][0], "binary");
    assert_eq!(value["rules"][1]["method"], "drop");
    assert_eq!(
        value["rules"][2],
        json!({"all": [{"rule_set": "geoip:cn"}], "to": "up"})
    );
    assert_eq!(value["rules"][3]["to"], "block");
    assert!(reported(&preview, "/route/rules/2", Status::Rewritten));
    assert!(reported(&preview, "/route/rules/3", Status::Skipped));
    assert_eq!(value["rule_sets"][1]["format"], "binary");
    assert_eq!(value["dns"]["final"], "encrypted");
    assert_eq!(value["dns"]["servers"][1]["bootstrap"], "resolver");
    assert_eq!(value["dns"]["rules"][1]["method"], "refused");
    for location in [
        "/outbounds/4",
        "/route/rule_set/2",
        "/route/rules/5",
        "/route/rules/6",
        "/route/rules/7",
        "/dns/servers/2",
        "/dns/servers/3",
        "/dns/rules/2",
    ] {
        assert!(reported(&preview, location, Status::Skipped), "{location}");
    }
    for location in [
        "/inbounds",
        "/route/auto_detect_interface",
        "/route/rules/4",
    ] {
        assert!(reported(&preview, location, Status::Local), "{location}");
    }
    assert_eq!(preview.report.geo_rules.len(), 1);
    assert_eq!(preview.report.geo_rules[0].policy, "reject");
}

#[test]
fn surge_maps_profile_and_reports_line_numbers() {
    let (preview, value) = convert(
        r#"; fixture
[General]
dns-server = system, 192.0.2.53
encrypted-dns-server = https://dns.example/dns-query
skip-proxy = 192.0.2.0/24
[Proxy]
Local = direct
Proxy = http, proxy.example, 8080, username=user, password=fixture-password
Nope = trojan, proxy.example, 443
Bad = socks5, proxy.example, 99999
[Proxy Group]
Manual = select, Proxy, Local, policy-path=https://example.org/nodes?token=fixture-token, update-interval=600
Auto = url-test, Manual, interval=60, tolerance=100
Fallback = fallback, Auto, DIRECT
Unsupported = load-balance, DIRECT
[Host]
host.example = 192.0.2.1, 2001:db8::1
*.lan.example = server:192.0.2.3
[Rule]
AND,((SRC-IP,192.0.2.10),(DEST-PORT,443)),Manual
RULE-SET,https://example.org/rules.txt,Auto,no-resolve,update-interval=600
DOMAIN-SET,https://example.org/domains.txt,Fallback
RULE-SET,LAN,DIRECT
URL-REGEX,^https://example.org,Proxy
GEOIP,US,fixture-password
FINAL,Local
"#,
        Format::Surge,
    );
    assert_eq!(value["final"], "Local");
    assert_eq!(
        value["rules"][0]["all"][0]["source_ip_cidr"][0],
        "192.0.2.10/32"
    );
    assert_eq!(value["rule_sets"][0]["update_interval"], "600s");
    assert_eq!(value["rule_sets"][1]["format"], "surge-domain");
    assert_eq!(value["subscriptions"][0]["name"], "Manual source");
    assert_eq!(value["dns"]["final"], "encrypted-dns-1");
    assert_eq!(value["dns"]["rules"][0]["domain_suffix"], ".lan.example");
    for line in [9, 10, 24, 25] {
        assert!(
            reported(&preview, &format!("line {line}"), Status::Skipped),
            "{line}"
        );
    }
    assert!(reported(&preview, "line 15", Status::Rewritten));
    assert!(preview.report.geo_rules.is_empty());
    assert!(
        !serde_json::to_string(&preview.report)
            .unwrap()
            .contains("fixture-password")
    );
}

#[test]
fn malformed_input_and_missing_final_policy_do_not_leak_or_route_directly() {
    let registry = registry();
    let malformed = "proxies: [password: fixture-secret";
    assert!(
        !parse(malformed, &registry)
            .unwrap_err()
            .to_string()
            .contains("fixture-secret")
    );
    let (preview, value) = convert("rules: ['MATCH,missing']", Format::Clash);
    assert_eq!(value["final"], "block");
    assert_eq!(value["nodes"], json!([]));
    assert!(reported(&preview, "/rules/0", Status::Skipped));
    // What Clash does without one is known; what one says that cannot be read
    // is not.
    let (preview, value) = convert("rules: ['DOMAIN,a.example,REJECT']", Format::Clash);
    assert_eq!(value["final"], "direct");
    assert!(reported(&preview, "/rules", Status::Skipped));
    let (preview, value) = convert("rules: ['MATCH,DIRECT,extra']", Format::Clash);
    assert_eq!(value["final"], "block");
    assert!(!reported(&preview, "/rules", Status::Skipped));
    let (_, value) = convert("[Rule]\nDOMAIN,a.example,REJECT", Format::Surge);
    assert_eq!(value["final"], "block");
    assert!(
        serde_json::from_value::<rivulet_config::import::Input>(
            json!({"text":"a","url":"https://example.org"})
        )
        .is_err()
    );
}

#[test]
fn imports_omit_only_redundant_outbounds_and_keep_foreign_policy_targets_distinct() {
    let source = json!({
        "outbounds":[{"tag":"direct","type":"direct"},{"tag":"block","type":"block"},{"tag":"home","type":"direct"}],
        "route":{"rules":[{"domain":"ads.test","outbound":"block"}],"final":"direct"}
    });
    let (_, value) = convert(&source.to_string(), Format::SingBox);
    assert_eq!(value["nodes"], json!([{"name":"home","type":"direct"}]));
    assert_eq!(value["final"], "direct");
    assert_eq!(value["rules"][0]["to"], "block");

    let (_, value) = convert(
        "proxies: [{name: block, type: http, server: proxy.test, port: 8080}]\nrules: ['DOMAIN,proxy.test,block','DOMAIN,ads.test,REJECT','MATCH,REJECT-DROP']",
        Format::Clash,
    );
    assert_eq!(value["final"], "block");
    assert_eq!(value["rules"][0]["to"], "block (2)");
    assert_eq!(value["rules"][1]["to"], "block");
    assert_eq!(value["nodes"][0]["name"], "block (2)");
    assert_eq!(value["nodes"][0]["server"], "proxy.test:8080");

    let native = json!({"$schema":"rivulet","outbounds":[{"tag":"direct","type":"direct","detour":"block"},{"tag":"block","type":"block"}],"route":{"final":"direct"}});
    let preview = rivulet_config::managed::convert(&native.to_string(), "{}", &registry()).unwrap();
    assert!(preview.fragment.nodes.is_empty());
    assert_eq!(preview.fragment.fallback, "block");
    assert!(reported(&preview, "/nodes/0/detour", Status::Skipped));
}

#[test]
fn direct_with_a_previous_hop_becomes_a_single_member_group() {
    for (source, format) in [
        (
            r#"{"outbounds":[{"type":"direct","tag":"direct","detour":"exit"},{"tag":"exit","type":"http","server":"proxy.test","server_port":8080}],"route":{"final":"direct"}}"#,
            Format::SingBox,
        ),
        (
            "[Proxy]\ndirect = direct, underlying-proxy=exit\nexit = http, proxy.test, 8080\n[Rule]\nFINAL,direct",
            Format::Surge,
        ),
        (
            "proxies: [{name: direct, type: direct, dialer-proxy: exit}, {name: exit, type: http, server: proxy.test, port: 8080}]\nrules: ['MATCH,direct']",
            Format::Clash,
        ),
    ] {
        let (_, value) = convert(source, format);
        assert_eq!(
            value["groups"],
            json!([{"name":"direct (2)","members":["exit"]}])
        );
        assert_eq!(value["final"], "direct (2)");
        let remote = rivulet_config::managed::convert(source, "{}", &registry()).unwrap();
        assert_eq!(remote.fragment.fallback, "block");
        assert!(
            remote
                .report
                .items
                .iter()
                .any(|i| i.kind == "node" && i.status == Status::Skipped)
        );
    }
}

#[test]
fn reserved_node_names_follow_their_references_on_import() {
    for (source, format) in [
        (
            r#"{"outbounds":[{"tag":"direct","type":"http","server":"proxy.test","server_port":8080}],"route":{"final":"direct"}}"#,
            Format::SingBox,
        ),
        (
            "[Proxy]\ndirect = http, proxy.test, 8080\n[Rule]\nFINAL,direct",
            Format::Surge,
        ),
    ] {
        let (_, value) = convert(source, format);
        assert_eq!(value["nodes"][0]["name"], "direct (2)");
        assert_eq!(value["final"], "direct (2)");
    }
    let provider = json!({
        "nodes":[{"name":"direct","type":"http","server":"proxy.test:8080"},
                 {"name":"direct (2)","type":"direct"}],
        "groups":[{"name":"pick","members":["direct","block"],"default":"direct"}],
        "rules":[{"domain":"test.org","to":"direct"}],"final":"pick"
    });
    let local = r#"{"managed":{"url":"https://provider.test/file"}}"#;
    let registry = registry();
    let preview =
        rivulet_config::managed::convert(&provider.to_string(), local, &registry).unwrap();
    let config = rivulet_config::managed::merge_preview(local, &preview, &registry).unwrap();
    let value = config.value();
    assert_eq!(value["nodes"][0]["name"], "direct (3)");
    assert_eq!(
        value["groups"][0]["members"],
        json!(["direct (3)", "block"])
    );
    assert_eq!(value["groups"][0]["default"], "direct (3)");
    assert_eq!(value["rules"][0]["to"], "direct (3)");
}

#[test]
fn only_matching_nodes_can_declare_builtin_names() {
    let registry = registry();
    for (section, item) in [
        (
            "nodes",
            json!({"name":"direct","type":"http","server":"proxy.test:8080"}),
        ),
        ("nodes", json!({"name":"block","type":"direct"})),
        ("groups", json!({"name":"direct","members":["block"]})),
        ("endpoints", json!({"name":"block","type":"tailscale"})),
        (
            "subscriptions",
            json!({"name":"direct","type":"remote","url":"https://provider.test/nodes"}),
        ),
    ] {
        let cfg = json!({(section):[item],"final":"direct"});
        let errors = parse_config(&cfg.to_string(), &registry).unwrap_err();
        assert!(
            errors.iter().any(|e| e.path == format!("/{section}/0/name")
                && e.message.contains("Choose another name")),
            "{errors:?}"
        );
    }
    let errors = parse_config(
        r#"{"nodes":[{"type":"direct","name":"direct","detour":"block"}],"final":"direct"}"#,
        &registry,
    )
    .unwrap_err();
    assert!(
        errors.iter().any(
            |e| e.path == "/nodes/0/detour" && e.message.contains("route to the node or group")
        )
    );
}

#[test]
fn first_profile_reads_private_stdin_and_follows_the_address() {
    use std::{
        io::{Read, Write},
        net::TcpListener,
        process::{Command, Stdio},
    };
    for (status, body, nodes_only) in [
        ("200 OK", "http://node.example:8080#A", true),
        ("200 OK", "rules: ['MATCH,DIRECT']", false),
        ("503 Unavailable", "http://node.example:8080#A", false),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/fixture-secret", listener.local_addr().unwrap());
        let _server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0_u8; 8192];
            let _ = stream.read(&mut buf).unwrap();
            // In one piece: the client may hang up as soon as it has the head.
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
        });
        let mut command = Command::new(env!("CARGO_BIN_EXE_rivulet"))
            .args(["config", "import", "--first-profile", "--json", "-"])
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = json!({"url":url,"user_agent":"FixtureAgent"});
        command
            .stdin
            .take()
            .unwrap()
            .write_all(input.to_string().as_bytes())
            .unwrap();
        let output = command.wait_with_output().unwrap();
        assert!(!String::from_utf8_lossy(&output.stderr).contains("fixture-secret"));
        if !status.starts_with("200") {
            assert!(!output.status.success());
            assert!(output.stdout.is_empty());
            continue;
        }
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["nodes_only"], nodes_only);
        let profile = result["config_text"].as_str().unwrap();
        let source: Value = serde_json::from_str(profile).unwrap();
        assert_eq!(result["name"], "127.0.0.1");
        let download: Value = serde_json::from_str(result["download"].as_str().unwrap()).unwrap();
        assert_eq!(download["text"], body);
        if !nodes_only {
            assert_eq!(
                source,
                json!({"managed":{"url":url,"user_agent":"FixtureAgent"}})
            );
            assert_eq!(result["preview"]["fragment"]["final"], "direct");
        } else {
            assert_eq!(source["subscriptions"][0]["url"], url);
            assert_eq!(source["subscriptions"][0]["user_agent"], "FixtureAgent");
            // The fastest node unless another one is chosen.
            let name = &source["subscriptions"][0]["name"];
            let groups = json!([
                {"name": "节点选择", "members": ["自动选择", {"subscription":name}]},
                {"name": "自动选择", "type": "urltest", "interval": "10m",
                    "members": [{"subscription":name}]},
            ]);
            assert_eq!(source["groups"], groups);
            assert_eq!(source["final"], "节点选择");
            assert_eq!(result["preview"]["fragment"]["nodes"][0]["name"], "A");
            assert!(!profile.contains("node.example"));
        }
    }
}

#[tokio::test]
async fn running_import_checks_the_download_before_offering_a_subscription() {
    use rivulet_config::import::Input;
    use rivulet_control::{
        Handler,
        methods::{Reply, Request},
    };
    use rivulet_engine::{Engine, EngineOptions};
    use std::{
        io::{Read, Write},
        net::TcpListener,
    };
    let dir = tempfile::tempdir().unwrap();
    let opts = EngineOptions::new(dir.path().join("state"), dir.path().join("cache"));
    let engine = Engine::start(registry(), opts, r#"{"final":"direct"}"#)
        .await
        .unwrap();
    let initial = engine.generation();
    for (status, body, nodes) in [
        (
            "200 OK",
            "http://node.example:8080#A\nunknown://fixture-token@host.example",
            Some(1),
        ),
        (
            "200 OK",
            "proxies: [{type: http, name: A, server: node.example, port: 8080}]",
            Some(1),
        ),
        ("200 OK", "rules: ['MATCH,DIRECT']", Some(0)),
        ("403 Forbidden", "http://node.example:8080#A", None),
        ("200 OK", "", None),
        ("200 OK", "<html>not available</html>", None),
        ("200 OK", "proxies: []", None),
        // Nothing says where traffic goes, but there is a node.
        (
            "200 OK",
            "proxies: [{type: http, name: A, server: node.example, port: 8080}]\nrules: [broken]",
            Some(1),
        ),
        (
            "200 OK",
            "proxy-providers: {P: {type: http, url: 'https://example.org/url'}}",
            None,
        ),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/fixture-secret", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0_u8; 8192];
            let _ = stream.read(&mut buf).unwrap();
            // In one piece: the client may hang up as soon as it has the head.
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
        });
        let result = engine
            .handle(Request::ConfigImport(Input::Url {
                url,
                user_agent: None,
            }))
            .await;
        server.join().unwrap();
        match nodes {
            None => {
                let Err(error) = result else {
                    panic!("unexpected preview for {body}")
                };
                assert!(!error.message.contains("fixture-secret"));
            }
            Some(expected) => {
                let Reply::ConfigImport(preview) = result.unwrap() else {
                    unreachable!()
                };
                assert_eq!(preview.fragment.nodes.len(), expected);
                if body.contains("unknown://") {
                    assert_eq!(preview.report.items[0].status, Status::Skipped);
                    assert!(
                        !serde_json::to_string(&preview.report)
                            .unwrap()
                            .contains("fixture-token")
                    );
                }
            }
        }
        assert_eq!(engine.generation(), initial);
    }
    engine.shutdown();
}

/// A running kernel reads its own format, and says where a broken text of it breaks.
#[tokio::test]
async fn running_import_reads_its_own_format() {
    use rivulet_config::import::Input;
    use rivulet_control::{
        Handler,
        methods::{Reply, Request},
    };
    use rivulet_engine::{Engine, EngineOptions};
    let dir = tempfile::tempdir().unwrap();
    let opts = EngineOptions::new(dir.path().join("state"), dir.path().join("cache"));
    let engine = Engine::start(registry(), opts, r#"{"final":"direct"}"#)
        .await
        .unwrap();
    let import = async |text: &str| {
        let text = text.to_owned();
        engine
            .handle(Request::ConfigImport(Input::Text { text }))
            .await
    };
    // `rules` and `dns` are Clash's words too.
    let own = r#"// mine
{
  "nodes": [{"name": "a", "type": "http", "server": "node.example:8080"}],
  "groups": [{"name": "proxy", "members": ["a"]}],
  "rules": [{"domain_suffix": ["example.org"], "to": "direct"}], // here too
  "dns": {},
  "final": "proxy",
}"#;
    let preview = match import(own).await {
        Ok(Reply::ConfigImport(preview)) => preview,
        Ok(_) => unreachable!(),
        Err(error) => panic!("{error:?}"),
    };
    assert_eq!(preview.format, Format::Rivulet);
    assert_eq!(preview.fragment.nodes.len(), 1);
    assert_eq!(preview.fragment.rules.len(), 1);
    let line = async |text: &str| {
        let error = import(text).await.expect_err("an error");
        error.data.expect("diagnostics")["diagnostics"][0]["line"].clone()
    };
    assert_eq!(
        line(&own.replace("\"final\": \"proxy\",", "\"final\" \"proxy\"")).await,
        7
    );
    assert_eq!(line(&own.replace("[\"a\"]", "[\"b\"]")).await, 4);
    engine.shutdown();
}

/// A `dns` section is written only for what the source says about DNS.
#[test]
fn a_source_without_dns_servers_keeps_names_resolving() {
    let node =
        "proxies: [{name: a, type: http, server: 192.0.2.1, port: 80}]\nrules: ['MATCH,a']\n";
    for (text, format) in [
        (node.to_owned(), Format::Clash),
        (
            format!("{node}dns: {{enable: false, nameserver: [192.0.2.53]}}\n"),
            Format::Clash,
        ),
        (
            r#"{"outbounds":[{"type":"http","tag":"a","server":"192.0.2.1","server_port":80}],"route":{"final":"a"}}"#.to_owned(),
            Format::SingBox,
        ),
        (
            "[Proxy]\na = http, 192.0.2.1, 80\n[Rule]\nFINAL,a\n".to_owned(),
            Format::Surge,
        ),
    ] {
        let (_, value) = convert(&text, format);
        assert!(value.get("dns").is_none(), "{text}: {}", value["dns"]);
    }
    for more in [
        "hosts: {fixture.example: 192.0.2.7}\n",
        "dns: {enable: false, ipv6: false}\n",
    ] {
        let (_, value) = convert(&format!("{node}{more}"), Format::Clash);
        assert!(value["dns"].is_object(), "{more}");
        assert!(value["dns"].get("servers").is_none(), "{more}");
        assert!(value["dns"].get("final").is_none(), "{more}");
    }
}

#[test]
fn missing_group_blocks_only_matching_traffic_before_a_direct_fallback() {
    let (preview, value) = convert(
        r#"
proxies:
  - {name: block, type: socks5, server: 192.0.2.1, port: 1080}
  - {name: b, type: socks5, server: 192.0.2.2, port: 1080}
proxy-groups:
  - {name: pool, type: unknown, proxies: [block, b]}
rules:
  - 'DOMAIN,allow.example.org,DIRECT'
  - 'DOMAIN-SUFFIX,example.org,pool'
  - 'MATCH,DIRECT'
"#,
        Format::Clash,
    );
    assert_eq!(value["rules"][0]["to"], "direct");
    let blocked = &value["rules"][1];
    assert!(
        blocked["domain_suffix"].to_string().contains("example.org"),
        "{blocked}"
    );
    assert_eq!(blocked["to"], "block");
    assert_eq!(value["final"], "direct");
    assert!(reported(&preview, "/rules/1", Status::Skipped));
}

/// A parameter Rivulet has no counterpart for must not cost the whole rule:
/// what it matched would fall to the rules after it.
#[test]
fn surge_rule_refinements_do_not_drop_the_rule() {
    let (preview, value) = convert(
        "[Proxy]
Good = ss, 192.0.2.1, 443, encrypt-method=aes-128-gcm, password=x
[Rule]
DOMAIN-SUFFIX,good.test,Good,extended-matching
DOMAIN-SUFFIX,gone.test,Gone,extended-matching
IP-CIDR,198.51.100.0/24,Gone,no-resolve,extended-matching
IP-CIDR,203.0.113.0/24,Good,extended-matching,no-resolve
DOMAIN,ads.test,REJECT,pre-matching
FINAL,Good,dns-failed
",
        Format::Surge,
    );
    let rules = value["rules"].as_array().unwrap();
    let to: Vec<_> = rules.iter().map(|r| r["to"].as_str().unwrap()).collect();
    assert_eq!(to, ["Good", "block", "block", "Good", "block"]);
    assert_eq!(rules[2]["ip_cidr"][0], "198.51.100.0/24");
    assert_eq!(value["final"], "Good");
    for line in 4..=9 {
        // Its policy is gone, so what it matches is blocked.
        let status = if matches!(line, 5 | 6) {
            Status::Skipped
        } else {
            Status::Rewritten
        };
        assert!(
            reported(&preview, &format!("line {line}"), status),
            "{line}"
        );
    }
}

#[test]
fn network_conditions_are_imported() {
    let source = json!({
        "outbounds": [{"type":"shadowsocks","tag":"Good","server":"192.0.2.1","server_port":443,"method":"aes-128-gcm","password":"x"}],
        "dns": {
            "servers": [{"type":"udp","tag":"up","server":"192.0.2.53"}],
            "rules": [{"wifi_ssid":"Office","server":"up"}],
        },
        "route": {"rules": [
            {"network_type":["wifi","ethernet"],"outbound":"Good"},
            {"type":"logical","mode":"or","rules":[{"network_type":"cellular"},{"wifi_ssid":["Cafe","Lab"],"invert":true}],"outbound":"Good"},
            {"network_type":"satellite","outbound":"Good"},
            {"wifi_bssid":"00:00:5e:00:53:01","outbound":"Good"},
        ], "final":"Good"},
    });
    let (preview, value) = convert(&source.to_string(), Format::SingBox);
    let rules = value["rules"].as_array().unwrap();
    assert_eq!(rules.len(), 2, "{rules:#?}");
    assert_eq!(rules[0]["network_type"], json!(["wifi", "wired"]));
    assert_eq!(
        rules[1]["any"],
        json!([{"network_type":["cellular"]},{"not":{"wifi_ssid":["Cafe","Lab"]}}])
    );
    assert_eq!(value["dns"]["rules"][0]["wifi_ssid"], json!(["Office"]));
    for path in ["/route/rules/2", "/route/rules/3"] {
        assert!(reported(&preview, path, Status::Skipped), "{path}");
    }

    let (preview, value) = convert(
        "[Proxy]
Good = ss, 192.0.2.1, 443, encrypt-method=aes-128-gcm, password=x
[Rule]
SUBNET,SSID:My Office,Good
SUBNET,TYPE:wifi,Good
SUBNET,TYPE:CELLULAR,DIRECT
AND,((SUBNET,TYPE:WIRED),(NOT,((SUBNET,SSID:Lab)))),Good
SUBNET,SSID:Office-*,Good
SUBNET,BSSID:00:00:5E:00:53:01,Good
SUBNET,ROUTER:192.0.2.1,Good
SUBNET,TYPE:SATELLITE,Good
FINAL,Good
",
        Format::Surge,
    );
    let rules = value["rules"].as_array().unwrap();
    assert_eq!(rules.len(), 4, "{rules:#?}");
    assert_eq!(rules[0]["wifi_ssid"], json!(["My Office"]));
    assert_eq!(rules[1]["network_type"], json!(["wifi"]));
    assert_eq!(rules[2]["network_type"], json!(["cellular"]));
    assert_eq!(
        rules[3]["all"],
        json!([{"network_type":["wired"]},{"not":{"wifi_ssid":["Lab"]}}])
    );
    for line in 8..=11 {
        assert!(
            reported(&preview, &format!("line {line}"), Status::Skipped),
            "line {line}"
        );
    }
}

/// sing-box names the browser whose ClientHello to send. Rivulet sends
/// Chrome's, and REALITY servers do not look at which one it is.
#[test]
fn sing_box_browser_fingerprints_do_not_cost_the_node() {
    let node = |tag: &str, tls: Value| {
        json!({"type":"vless","tag":tag,"server":"192.0.2.1","server_port":443,
            "uuid":"00000000-0000-4000-8000-000000000001","tls":tls})
    };
    let utls = |name: &str| json!({"enabled":true,"fingerprint":name});
    let reality = json!({"enabled":true,"public_key":"jNXHt1yRo0vDuchQlIP6Z0ZvjT3KtzVI-T4E7RoLJS0","short_id":"0123456789abcdef"});
    let source = json!({
        "outbounds": [
            node("chrome", json!({"enabled":true,"server_name":"a.example","utls":utls("chrome")})),
            node("reality", json!({"enabled":true,"server_name":"a.example","utls":utls("firefox"),"reality":reality})),
            node("off", json!({"enabled":true,"utls":{"enabled":false,"fingerprint":"safari"}})),
            node("safari", json!({"enabled":true,"utls":utls("safari")})),
            node("insecure", json!({"enabled":true,"insecure":true})),
            node("secret", json!({"enabled":true,"fixture-password":true})),
        ],
        "route": {"final":"chrome"},
    });
    let (preview, value) = convert(&source.to_string(), Format::SingBox);
    let names: Vec<_> = value["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["chrome", "reality", "off", "safari", "insecure"]);
    assert_eq!(
        value["nodes"][4]["tls"],
        json!({"enabled": true, "insecure": true})
    );
    let reason = |path: &str| {
        let item = preview.report.items.iter().find(|i| i.location == path);
        item.unwrap().reason.clone()
    };
    // The report names the option in the way, unless the source made it up.
    assert_eq!(
        reason("/outbounds/5"),
        "unsupported outbound option: unrecognized TLS option"
    );
}

#[test]
fn importing_prints_a_configuration_and_keeps_the_report_apart() {
    use std::process::Command;
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("clash.yaml");
    std::fs::write(
        &source,
        "proxies: [{name: A, type: http, server: a.example, port: 8080}, {name: B, type: ssr}]\nrules: ['MATCH,A']",
    )
    .unwrap();
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_rivulet"))
            .args(["config", "import"])
            .arg(&source)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        (
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    let (config, report) = run(&[]);
    let parsed = parse_config(&config, &registry()).unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(parsed.value()["final"], "A");
    assert!(
        report.contains("skipped node 'B' at /proxies/1"),
        "{report}"
    );
    // Written to a file, only the report is left to show.
    let target = dir.path().join("config.jsonc");
    std::fs::write(&target, "{}").unwrap();
    let (printed, report) = run(&["--write", target.to_str().unwrap()]);
    assert_eq!(printed, "");
    assert!(
        report.contains("skipped node 'B' at /proxies/1"),
        "{report}"
    );
    assert!(
        std::fs::read_to_string(&target)
            .unwrap()
            .contains("a.example")
    );
}
