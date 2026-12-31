use rivulet_config::subscriptions::{SkipReason, UserInfo, parse};
use serde_json::json;

#[test]
fn maps_clash_protocols_and_ignores_the_provider_policy() {
    let input = r#"
proxies:
  - {name: socks, type: socks5, server: SOCKS.example, port: 1082, username: user, password: pass, udp: true}
  - {name: https, type: http, server: https.example, port: 443, tls: true, sni: tls.example}
  - {name: naive, type: naive, server: naive.example, port: 443, username: user, password: pass}
  - {name: any, type: anytls, server: any.example, port: 443, password: secret, sni: tls.example}
  - {name: snell, type: snell, server: snell.example, port: 443, psk: abcdefghijkl, version: 6}
  - {name: obfs, type: ss, server: ss.example, port: 443, cipher: aes-128-gcm, password: secret, plugin: obfs, plugin-opts: {mode: http, host: cdn.example}}
  - {name: ws, type: ss, server: ss.example, port: 443, cipher: aes-128-gcm, password: secret, plugin: v2ray-plugin, plugin-opts: {mode: websocket, host: cdn.example, path: /stream, tls: true}}
  - {name: vless, type: vless, server: vless.example, port: 443, uuid: 123e4567-e89b-12d3-a456-426614174000, tls: true, network: ws, ws-opts: {path: /stream, headers: {Host: cdn.example}}}
  - {name: unsupported, type: hysteria}
  - {name: insecure, type: anytls, server: bad.example, password: secret, client-fingerprint: chrome, skip-cert-verify: true}
  - {name: invalid, type: socks5, server: bad.example, port: 0}
proxy-groups: [{name: ignored, type: select, proxies: [socks]}]
rules: [MATCH, ignored]
"#;
    let result = parse(input, &rivulet_cli::registry()).unwrap();
    assert_eq!(
        result.skipped.iter().map(|s| s.reason).collect::<Vec<_>>(),
        [SkipReason::UnsupportedType, SkipReason::InvalidField]
    );
    let nodes = result
        .nodes
        .iter()
        .map(|node| &node.outbound)
        .collect::<Vec<_>>();
    assert_eq!(nodes.len(), 9, "{:?}", result.skipped);
    assert_eq!(
        nodes[0],
        &json!({"type":"socks", "server":"socks.example", "server_port":1082, "username":"user", "password":"pass"})
    );
    assert_eq!(
        nodes[1]["tls"],
        json!({"enabled":true,"server_name":"tls.example"})
    );
    assert_eq!(nodes[2]["type"], "naive");
    assert_eq!(nodes[3]["tls"]["server_name"], "tls.example");
    assert_eq!(nodes[4]["version"], 6);
    assert_eq!(nodes[5]["plugin_opts"], "obfs-host=cdn.example;obfs=http");
    assert_eq!(nodes[6]["plugin_opts"], "host=cdn.example;path=/stream;tls");
    assert_eq!(
        nodes[7]["transport"],
        json!({"type":"ws","path":"/stream","headers":{"Host":"cdn.example"}})
    );
    assert_eq!(nodes[8]["tls"]["insecure"], true);
}

#[test]
fn imports_sing_box_json_and_share_links_through_real_validators() {
    let registry = rivulet_cli::registry();
    let sing = r#"{"outbounds":[
        {"type":"http","tag":"HTTP","server":"proxy.example","tls":{"enabled":true,"insecure":false}},
        {"type":"shadowsocks","tag":"SS","server":"proxy.example","server_port":443,"method":"aes-128-gcm","password":"secret","plugin":"v2ray-plugin","plugin_opts":"tls;host=cdn.example"},
        {"type":"vless","tag":"VLESS","server":"proxy.example","server_port":443,"uuid":"123E4567-E89B-12D3-A456-426614174000","transport":{"type":"httpupgrade","path":"/"}},
        {"type":"vless","tag":"REALITY","server":"proxy.example","server_port":443,"uuid":"123e4567-e89b-12d3-a456-426614174000","tls":{"enabled":true,"reality":{"enabled":true}}},
        {"type":"naive","tag":"Naive","server":"proxy.example","username":"user","password":"secret","udp_over_tcp":{"enabled":true,"version":1}}
    ]}"#;
    let result = parse(sing, &registry).unwrap();
    assert_eq!(result.nodes.len(), 4, "{:?}", result.skipped);
    assert_eq!(
        result.nodes[3].outbound["udp_over_tcp"],
        json!({"enabled": true, "version": 1})
    );
    assert_eq!(result.nodes[0].outbound["server_port"], 443);
    assert_eq!(result.nodes[1].outbound["plugin"], "v2ray-plugin");
    assert_eq!(result.nodes[2].outbound["transport"]["type"], "httpupgrade");
    assert_eq!(result.skipped[0].reason, SkipReason::InvalidField);
    assert_eq!(result.skipped[0].example, "/tls/reality/public_key");

    let links = "ss://YWVzLTEyOC1nY206c2VjcmV0@proxy.example:443/?plugin=obfs-local%3Bobfs%3Dhttp#SS
ss://YWVzLTEyOC1nY206c2VjcmV0QHByb3h5LmV4YW1wbGU6NDQz#legacy
anytls://s%40ecret@proxy.example/?sni=tls.example#AnyTLS
naive+https://user:secret@proxy.example/#Naive
socks5://user:secret@[::1]:1080#SOCKS
https://user:secret@proxy.example/#HTTPS
snell://abcdefghijkl@proxy.example:443/?version=6#Snell
vless://123e4567-e89b-12d3-a456-426614174000@proxy.example:443/?type=httpupgrade&host=cdn.example#%E9%A6%99%E6%B8%AF";
    let links = parse(links, &registry).unwrap();
    assert_eq!(links.nodes.len(), 8, "{:?}", links.skipped);
    assert_eq!(links.nodes[2].outbound["password"], "s@ecret");
    assert_eq!(links.nodes[4].outbound["server"], "::1");
    assert_eq!(links.nodes[6].outbound["version"], 6);
    assert_eq!(links.nodes[7].name, "香港");
    assert_eq!(links.nodes[7].fingerprint(), result.nodes[2].fingerprint());
}

#[test]
fn tsubasa_links_are_checked_by_the_protocol_factory() {
    let registry = rivulet_cli::registry();
    let input = "tsubasa://a%40b@proxy.example:15300?ip=10.9.0.0%2F24&paths=3&obfs=tls#Tunnel
tsubasa://password@proxy.example:15300?ip=10.9.0.255%2F24#Broadcast";
    let parsed = parse(input, &registry).unwrap();
    assert_eq!(parsed.nodes.len(), 1, "{:?}", parsed.skipped);
    assert_eq!(
        parsed.nodes[0].outbound,
        json!({
            "type":"tsubasa", "server":"proxy.example", "server_port":15300,
            "password":"a@b", "address":"10.9.0.0/24", "paths":3, "fec":true, "obfs":true
        })
    );
    assert_eq!(parsed.skipped.len(), 1);
    assert_eq!(parsed.skipped[0].reason, SkipReason::InvalidField);
}

#[test]
fn tsubasa_entries_are_validated_by_the_registered_protocol() {
    let registry = rivulet_cli::registry();
    for extra in [
        "bad%40secret",
        "host:1",
        "0.0.0.0",
        "example.com:65536",
        "host",
    ] {
        let input = format!("tsubasa://secret@host:1?also={extra}");
        let result = parse(&input, &registry).unwrap();
        assert!(result.nodes.is_empty());
        assert_eq!(result.skipped[0].reason, SkipReason::InvalidField);
        assert!(!format!("{result:?}").contains("secret"));
    }
}

#[test]
fn imports_reality_from_all_three_subscription_formats() {
    let registry = rivulet_cli::registry();
    let public_key = "hSDwCYkwp1R0i33LQ-daDb86DSY4GvTrSpjqqbTmagI";
    let uuid = "123e4567-e89b-12d3-a456-426614174000";
    let tls = json!({
        "enabled": true, "server_name": "front.example",
        "reality": {"enabled": true, "public_key": public_key, "short_id": "0012"}
    });
    let inputs = [
        format!(
            "vless://{uuid}@proxy.example:443?security=reality&pbk={public_key}&sid=0012&sni=front.example&fp=firefox&spx=%2F"
        ),
        format!(
            r#"
proxies:
  - {{name: reality, type: vless, server: proxy.example, port: 443, uuid: {uuid}, servername: front.example, client-fingerprint: firefox, reality-opts: {{public-key: {public_key}, short-id: "0012"}}}}
"#
        ),
        json!({"type":"vless","server":"proxy.example","server_port":443,"uuid":uuid,"tls":tls})
            .to_string(),
    ];
    for input in inputs {
        let parsed = parse(&input, &registry).unwrap();
        assert!(parsed.skipped.is_empty(), "{:?}", parsed.skipped);
        assert_eq!(parsed.nodes[0].outbound["tls"], tls);
    }

    let link = format!(
        "vless://{uuid}@proxy.example:443?security=reality&type=ws&pbk={public_key}&sni=front.example"
    );
    let parsed = parse(&link, &registry).unwrap();
    assert_eq!(parsed.skipped[0].reason, SkipReason::UnsupportedField);
    assert_eq!(parsed.skipped[0].example, "transport");
}

#[test]
fn imports_vision_from_links_clash_and_sing_box() {
    let registry = rivulet_cli::registry();
    let uuid = "123e4567-e89b-12d3-a456-426614174000";
    for flow in ["xtls-rprx-vision", "xtls-rprx-vision-udp443"] {
        let inputs = [
            format!("vless://{uuid}@proxy.example:443?security=tls&flow={flow}"),
            format!(
                "proxies:\n  - {{name: vision, type: vless, server: proxy.example, port: 443, uuid: {uuid}, tls: true, flow: {flow}}}"
            ),
            json!({"type":"vless", "server":"proxy.example", "server_port":443, "uuid":uuid,
                "tls":{"enabled":true}, "flow":flow})
            .to_string(),
        ];
        for input in inputs {
            let parsed = parse(&input, &registry).unwrap();
            assert!(parsed.skipped.is_empty(), "{:?}", parsed.skipped);
            assert_eq!(parsed.nodes[0].outbound["flow"], flow);
        }
    }
}

#[test]
fn reads_subscription_userinfo_without_requiring_every_field() {
    assert_eq!(
        UserInfo::parse(" upload=1; download=20 ; total=300; expire=1700000000; ignored=weird"),
        Some(UserInfo {
            upload: Some(1),
            download: Some(20),
            total: Some(300),
            expire: Some(1700000000)
        }),
    );
    assert_eq!(UserInfo::parse("total=0").unwrap().total, Some(0));
    assert_eq!(UserInfo::parse("download=-1"), None);
    assert_eq!(UserInfo::parse("error"), None);
    let info = UserInfo::parse("upload=1; download=2; total=3.5E10; expire=").unwrap();
    assert_eq!((info.total, info.expire), (Some(35_000_000_000), None));
}

#[test]
fn imports_hysteria2_with_port_hopping_obfuscation_and_tls() {
    let registry = rivulet_cli::registry();
    let examples = [
        "hy2://user:p%40ss@[2001:db8::1]:443,2000-2002/?sni=example.org&insecure=1&obfs=salamander&obfs-password=key#test",
        r#"
proxies:
  - name: test
    type: hysteria2
    server: "2001:db8::1"
    ports: "443,2000-2002"
    password: "user:p@ss"
    sni: example.org
    skip-cert-verify: true
    obfs: salamander
    obfs-password: key
"#,
        r#"{"outbounds":[{
            "tag":"test","type":"hysteria2","server":"2001:db8::1","server_ports":["443","2000:2002"],
            "password":"user:p@ss","tls":{"server_name":"example.org","insecure":true},
            "obfs":{"type":"salamander","password":"key"}
        }]}"#,
    ];
    for example in examples {
        let parsed = rivulet_config::subscriptions::parse(example, &registry).unwrap();
        assert!(parsed.skipped.is_empty(), "{:?}", parsed.skipped);
        let [node] = parsed.nodes.as_slice() else {
            panic!("expected one Hysteria2 node")
        };
        assert_eq!(
            node.outbound["server_ports"],
            serde_json::json!(["443", "2000:2002"])
        );
        assert_eq!(node.outbound["password"], "user:p@ss");
        assert_eq!(node.outbound["tls"]["insecure"], true);
        assert_eq!(node.outbound["obfs"]["password"], "key");
    }
}

#[test]
fn processes_steps_in_order_and_preserves_original_names_and_identities() {
    use rivulet_config::subscriptions::Process;

    let mut import = parse(
        "http://proxy.example:81#keep-Zebra
http://proxy.example:81#keep-Apple
http://proxy.example:82#keep-Banana
http://proxy.example:83#keep-drop
http://proxy.example:84#ignore
http://proxy.example:85#keep-empty",
        &rivulet_cli::registry(),
    )
    .unwrap();
    let original = import.nodes[0].fingerprint();
    let process = Process::compile(
        serde_json::from_value(json!([
            {"rename":[{"pattern":"^keep-(.+)$","replace":"$1-new"},{"pattern":"^empty-new$","replace":""}]},
            {"include":"^keep-"},
            {"exclude":"drop"},
            {"dedupe":true},
            {"sort":"name"},
            {"sort":"original"}
        ]))
        .unwrap(),
    )
    .unwrap();
    process.apply(&mut import);

    assert_eq!(
        import
            .nodes
            .iter()
            .map(|node| node.name.as_str())
            .collect::<Vec<_>>(),
        ["Zebra-new", "Banana-new"]
    );
    assert_eq!(import.nodes[0].original_name(), "keep-Zebra");
    assert_eq!(import.nodes[0].fingerprint(), original);
    assert_eq!(import.skipped[0].index, 6);
    assert_eq!(import.skipped[0].reason, SkipReason::InvalidField);
    assert_eq!(
        serde_json::to_value(&import.process).unwrap(),
        json!([
            {"rename":{"changed":[
                {"before":"keep-Zebra","after":"Zebra-new"},
                {"before":"keep-Apple","after":"Apple-new"},
                {"before":"keep-Banana","after":"Banana-new"},
                {"before":"keep-drop","after":"drop-new"}
            ], "errors":1}},
            {"include":1},
            {"exclude":1},
            {"dedupe":1},
            {"sort":{"order":"name","moved":2}},
            {"sort":{"order":"original","moved":2}}
        ])
    );
}

#[test]
fn deduplication_uses_the_preceding_sort_and_distinguishes_credentials() {
    use rivulet_config::subscriptions::{Process, ProcessStep, SortOrder};

    let mut import = parse(
        "http://user:pass@proxy.example:81#Z
http://user:pass@proxy.example:81#A
http://user:other@proxy.example:81#B",
        &rivulet_cli::registry(),
    )
    .unwrap();
    Process::compile(vec![
        ProcessStep::Sort(SortOrder::Name),
        ProcessStep::Dedupe(true),
    ])
    .unwrap()
    .apply(&mut import);
    assert_eq!(
        import
            .nodes
            .iter()
            .map(|node| node.name.as_str())
            .collect::<Vec<_>>(),
        ["A", "B"]
    );
}

#[test]
fn maps_new_protocols_across_structured_and_share_formats() {
    let registry = rivulet_cli::registry();
    let uuid = "123e4567-e89b-12d3-a456-426614174000";
    let key = "hSDwCYkwp1R0i33LQ-daDb86DSY4GvTrSpjqqbTmagI";
    let encryption = format!("mlkem768x25519plus.native.1rtt.{key}");
    let clash = format!(
        r#"
proxies:
  - name: x
    type: vless
    server: proxy.example
    port: 443
    uuid: {uuid}
    encryption: {encryption}
    network: xhttp
    xhttp-opts: {{host: cdn.example, path: /api, mode: stream-up, no-grpc-header: true}}
  - name: vm
    type: vmess
    server: proxy.example
    port: 443
    uuid: {uuid}
    alterId: 0
    cipher: aes-128-gcm
    tls: true
    servername: front.example
    network: grpc
    grpc-opts: {{grpc-service-name: work}}
  - {{name: tr, type: trojan, server: proxy.example, port: 443, password: "a:b", network: h2, h2-opts: {{host: [cdn.example], path: /api}}}}
  - {{name: q, type: tuic, server: proxy.example, port: 443, uuid: {uuid}, password: "a@b", congestion-controller: bbr, udp-relay-mode: quic, heartbeat-interval: 5000, alpn: [h3]}}
"#
    );
    let sing = json!({"outbounds":[
        {"type":"vless","server":"proxy.example","server_port":443,"uuid":uuid,"encryption":encryption,
            "transport":{"type":"xhttp","host":"cdn.example","path":"/api","mode":"stream-up","no_grpc_header":true}},
        {"type":"vmess","server":"proxy.example","server_port":443,"uuid":uuid,"security":"aes-128-gcm",
            "tls":{"enabled":true,"server_name":"front.example"},"transport":{"type":"grpc","service_name":"work"}},
        {"type":"trojan","server":"proxy.example","server_port":443,"password":"a:b",
            "transport":{"type":"http","host":["cdn.example"],"path":"/api"}},
        {"type":"tuic","uuid":uuid,"server":"proxy.example","server_port":443,"password":"a@b","congestion_control":"bbr",
            "heartbeat":"5000ms","udp_relay_mode":"quic","tls":{"enabled":true,"alpn":["h3"]}}
    ]}).to_string();
    let links = format!("vless://{uuid}@proxy.example:443?type=xhttp&encryption={encryption}&mode=stream-up&host=cdn.example&path=%2Fapi&extra=%7B%22noGRPCHeader%22%3Atrue%7D#x
vmess://eyJ2IjogIjIiLCAicHMiOiAidm0iLCAiYWRkIjogInByb3h5LmV4YW1wbGUiLCAicG9ydCI6ICI0NDMiLCAiaWQiOiAiMTIzZTQ1NjctZTg5Yi0xMmQzLWE0NTYtNDI2NjE0MTc0MDAwIiwgImFpZCI6IDAsICJzY3kiOiAiYWVzLTEyOC1nY20iLCAibmV0IjogImdycGMiLCAidHlwZSI6ICJndW4iLCAicGF0aCI6ICJ3b3JrIiwgInRscyI6ICJ0bHMiLCAic25pIjogImZyb250LmV4YW1wbGUifQ==
trojan://a%3Ab@proxy.example:443?type=h2&host=cdn.example&path=%2Fapi#tr
tuic://{uuid}:a%40b@proxy.example:443?congestion_control=bbr&udp_relay_mode=quic&heartbeat=5000ms&alpn=h3#q");
    for input in [clash, sing, links] {
        let parsed = parse(&input, &registry).unwrap();
        assert_eq!(parsed.nodes.len(), 4, "{:?}", parsed.skipped);
        let [x, vm, tr, q]: [&serde_json::Value; 4] = parsed
            .nodes
            .iter()
            .map(|n| &n.outbound)
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        assert_eq!(x["encryption"], encryption);
        assert_eq!(
            x["transport"],
            json!({"type":"xhttp","host":"cdn.example","path":"/api","mode":"stream-up","no_grpc_header":true})
        );
        assert_eq!(vm["security"], "aes-128-gcm");
        assert_eq!(
            vm["transport"],
            json!({"type":"grpc","service_name":"work"})
        );
        assert_eq!(vm["tls"]["server_name"], "front.example");
        assert_eq!(tr["password"], "a:b");
        assert_eq!(
            tr["transport"],
            json!({"type":"http","host":["cdn.example"],"path":"/api"})
        );
        assert_eq!(q["password"], "a@b");
        assert_eq!(q["congestion_control"], "bbr");
        assert_eq!(q["udp_relay_mode"], "quic");
        assert_eq!(q["heartbeat"], "5000ms");
    }
}

#[test]
fn rejects_unsupported_carriers_and_security_without_downgrading_or_reporting_secrets() {
    let registry = rivulet_cli::registry();
    let uuid = "123e4567-e89b-12d3-a456-426614174000";
    let links = format!(
        "vless://{uuid}@proxy.example:443?encryption=secret
vless://{uuid}@proxy.example:443?type=xhttp&extra=%7B%22downloadSettings%22%3A%22secret%22%7D
vless://{uuid}@proxy.example:443?type=grpc&serviceName=s&mode=unknown
trojan://secret@proxy.example:443?security=none
trojan://secret@proxy.example:443?security=tls&security=none
tuic://secret@proxy.example:443?alpn=h3
vmess://{uuid}@proxy.example:443?alterId=1"
    );
    let parsed = parse(&links, &registry).unwrap();
    assert!(parsed.nodes.is_empty());
    assert_eq!(parsed.skipped.len(), links.lines().count());
    let messages = format!("{:?}", parsed.skipped);
    assert!(!messages.contains("secret") && !messages.contains(uuid));
    let clash = format!(
        "proxies:\n  - {{name: tr, server: proxy.example, type: trojan, password: secret, tls: false}}\n  - {{name: vm, server: proxy.example, port: 443, type: vmess, uuid: {uuid}, alterId: 32}}\n  - {{name: x, server: proxy.example, port: 443, type: vless, uuid: {uuid}, network: xhttp, xhttp-opts: {{path: /a, download-settings: {{}}}}}}"
    );
    let parsed = parse(&clash, &registry).unwrap();
    assert!(parsed.nodes.is_empty());
    assert_eq!(parsed.skipped.len(), 3);
}

#[test]
fn keeps_selected_transports_and_distinguishes_encryption_keys() {
    let uuid = "123e4567-e89b-12d3-a456-426614174000";
    let key = "hSDwCYkwp1R0i33LQ-daDb86DSY4GvTrSpjqqbTmagI";
    let registry = rivulet_cli::registry();
    let parsed = parse(
        &format!("naive+quic://user:p%40ss@proxy.example/#Naive
trojan://pass@proxy.example?type=grpc&serviceName=work&mode=multi#Trojan
vmess://{uuid}@proxy.example:443?security=tls&type=ws&host=front.example&encryption=chacha20-poly1305
vless://{uuid}@proxy.example:443?security=reality&pbk={key}&sni=front.example&type=xhttp&mode=stream-one
vless://{uuid}@proxy.example:443?encryption=mlkem768x25519plus.native.1rtt.{key}
vless://{uuid}@proxy.example:443?encryption=none"), &registry,
    ).unwrap();
    assert_eq!(parsed.nodes.len(), 6, "{:?}", parsed.skipped);
    assert_eq!(parsed.nodes[0].outbound["quic"], true);
    assert_eq!(parsed.nodes[0].outbound["password"], "p@ss");
    assert_eq!(
        parsed.nodes[1].outbound["transport"],
        json!({"type":"grpc", "service_name":"work","multi_mode":true})
    );
    assert_eq!(parsed.nodes[2].outbound["security"], "chacha20-poly1305");
    assert_eq!(
        parsed.nodes[3].outbound["tls"]["reality"]["public_key"],
        key
    );
    assert_eq!(parsed.nodes[3].outbound["transport"]["mode"], "stream-one");
    assert_ne!(parsed.nodes[4].fingerprint(), parsed.nodes[5].fingerprint());
    let sing = parse(r#"{"type":"naive","server":"proxy.example","username":"user","password":"p@ss","quic":true}"#,&registry).unwrap();
    assert_eq!(sing.nodes[0].outbound, parsed.nodes[0].outbound);
}

#[test]
fn tunnel_imports_preserve_transport_and_reject_device_credentials() {
    let registry = rivulet_cli::registry();
    let clash = r#"
proxies:
  - {name: good, type: trusttunnel, server: 192.0.2.1, port: 443, sni: tt.example, username: me, password: test, quic: true, alpn: [h3], health-check: true}
  - {name: mismatch, type: trusttunnel, server: tt.example, port: 443, username: me, password: secret, quic: true, alpn: [h2]}
  - {name: insecure, type: trusttunnel, server: tt.example, port: 443, username: me, password: secret, skip-cert-verify: true}
  - {name: device, type: masque, server: warp.example, port: 443, private-key: secret}
"#;
    let parsed = parse(clash, &registry).unwrap();
    assert_eq!(parsed.nodes.len(), 2, "{:?}", parsed.skipped);
    assert_eq!(parsed.nodes[0].outbound["quic"], true);
    assert_eq!(parsed.nodes[0].outbound["tls"]["server_name"], "tt.example");
    assert_eq!(parsed.nodes[1].outbound["tls"]["insecure"], true);
    assert_eq!(parsed.skipped.len(), 2);
    assert!(!format!("{:?}", parsed.skipped).contains("secret"));

    let json = json!({"outbounds":[
        {"type":"masque","server":"m.example","server_port":443,"username":"u","password":"p","quic":false,"path":"/ip/","mtu":1280},
        {"type":"masque","server":"m.example","server_port":443,"username":"u","password":"p","tls":{"certificate_path":"/private/file"}}
    ]});
    let parsed = parse(&json.to_string(), &registry).unwrap();
    assert_eq!(parsed.nodes.len(), 1, "{:?}", parsed.skipped);
    assert_eq!(parsed.nodes[0].outbound["path"], "/ip/");
    assert_eq!(parsed.nodes[0].outbound["quic"], false);
    assert_eq!(parsed.skipped.len(), 1);
}
