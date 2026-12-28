//! Proxying to loopback services through each inbound, flow inspection and
//! route explanations.
mod support;
use serde_json::json;
use std::{
    io::{Read, Write},
    net::TcpStream,
};
use support::*;

#[test]
fn socks5_relays_bulk_data_intact() {
    let echo = echo_server();
    let daemon = start_listening(&standard_profile(json!([])));
    let ports = daemon.ports();
    let payload = pattern(4 << 20);
    for proxy in [ports.socks(), ports.mixed()] {
        echo_bulk(socks5(proxy, echo).expect("tunnel"), &payload);
    }
    let stats = daemon.json(&["insight", "traffic"]);
    assert!(stats["uploaded_bytes"].as_u64().unwrap() >= 2 * payload.len() as u64);
}

#[test]
fn http_proxy_forwards_requests_and_tunnels() {
    let echo = echo_server();
    let web = http_server("hello through rivulet");
    let daemon = start_listening(&standard_profile(json!([])));
    let ports = daemon.ports();
    for proxy in [ports.http(), ports.mixed()] {
        assert_eq!(
            http_get(proxy, web, "/index.html"),
            (200, "hello through rivulet".to_string())
        );
        assert_eq!(
            get_over(http_connect(proxy, web).expect("tunnel"), web),
            "hello through rivulet"
        );
        echo_bulk(
            http_connect(proxy, echo).expect("tunnel"),
            &pattern(1 << 20),
        );
    }
    // A SOCKS5 tunnel to the web server works the same way.
    assert_eq!(
        get_over(socks5(ports.socks(), web).unwrap(), web),
        "hello through rivulet"
    );
}

/// A client that half-closes after its request (`printf ... | nc`) still
/// gets the whole answer through every inbound, even from a server that
/// answers only after the end of the request; a plain HTTP request
/// forwarded by the HTTP inbound too.
#[test]
fn half_closed_clients_get_the_answer() {
    let server = eof_reply_server();
    let web = http_server("answer after the half-close");
    let daemon = start_listening(&standard_profile(json!([])));
    let ports = daemon.ports();
    for (proxy, name) in [(ports.socks(), "socks"), (ports.mixed(), "mixed")] {
        half_close(socks5(proxy, server).unwrap(), name.as_bytes());
    }
    for (proxy, name) in [(ports.http(), "http"), (ports.mixed(), "mixed http")] {
        half_close(http_connect(proxy, server).unwrap(), name.as_bytes());
        let mut s = TcpStream::connect(proxy).unwrap();
        s.set_read_timeout(Some(WAIT)).unwrap();
        write!(
            s,
            "GET http://{web}/ HTTP/1.1\r\nHost: {web}\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        s.shutdown(std::net::Shutdown::Write).unwrap();
        let mut response = String::new();
        s.read_to_string(&mut response).unwrap();
        assert!(
            response.starts_with("HTTP/1.1 200")
                && response.ends_with("answer after the half-close"),
            "{name}: {response}"
        );
    }
}

#[test]
fn flows_are_listed_and_closed() {
    let echo = echo_server();
    let daemon = start_listening(&standard_profile(json!([])));
    let ports = daemon.ports();
    let mut tunnel = socks5(ports.socks(), echo).unwrap();
    roundtrip(&mut tunnel, b"ping");
    let list = daemon.json(&["flows", "list", "--via", "a"]);
    assert_eq!(list["total"], 1, "{list}");
    let flow = &list["flows"][0];
    assert_eq!(flow["destination"], echo.to_string());
    assert_eq!(flow["network"], "tcp");
    assert!(daemon.ok(&["flows", "list"]).contains(&echo.to_string()));
    assert_eq!(daemon.json(&["flows", "list", "--via", "b"])["total"], 0);
    let id = flow["id"].as_u64().unwrap().to_string();
    assert_eq!(daemon.ok(&["flows", "close", &id]), "closed 1 flow\n");
    assert!(closed(&mut tunnel));
    wait_until("the flow table to empty", || {
        daemon.json(&["flows", "list"])["total"] == 0
    });
    // A direct flow connects to the destination itself: no node, so no
    // round trip to one and no time from it to the site.
    let timing = answered_timing(&daemon, "a");
    assert!(timing["connect_ms"].is_number(), "{timing}");
    assert!(timing.get("node_rtt_ms").is_none(), "{timing}");
    assert!(timing.get("site_ms").is_none(), "{timing}");
    let shown = daemon.ok(&["flows", "closed", "--timing"]);
    assert!(
        shown.contains("CONNECT") && shown.contains("FIRST BYTE"),
        "{shown}"
    );
    // Closing it again reports that it is gone.
    let again = daemon.cli(&["flows", "close", &id]);
    assert!(!again.status.success());
    assert!(String::from_utf8_lossy(&again.stderr).contains("no open flow"));

    // With filters, every open flow they match, counted first; a filter
    // that matches none closes none.
    let mut tunnels: Vec<_> = (0..3)
        .map(|_| {
            let mut tunnel = socks5(ports.socks(), echo).unwrap();
            roundtrip(&mut tunnel, b"ping");
            tunnel
        })
        .collect();
    assert_eq!(
        daemon.ok(&["flows", "close", "--via", "b"]),
        "0 open flows match\nclosed 0 flows\n"
    );
    assert_eq!(daemon.json(&["flows", "list"])["total"], 3);
    assert_eq!(
        daemon.ok(&["flows", "close", "--via", "a", "--transport", "tcp"]),
        "3 open flows match\nclosed 3 flows\n"
    );
    assert!(tunnels.iter_mut().all(closed));
    // Without either it closes nothing.
    let bare = daemon.cli(&["flows", "close"]);
    assert_eq!(bare.status.code(), Some(2), "{bare:?}");
}

/// Every configured node is listed, those without a flow or a test apart.
#[test]
fn nodes_without_data_are_listed_too() {
    let mut profile = standard_profile(json!([]));
    let idle = json!({"name": "idle", "type": "socks", "server": "127.0.0.1:1"});
    profile["nodes"].as_array_mut().unwrap().push(idle);
    let daemon = start_listening(&profile);
    let list = daemon.json(&["nodes", "list"]);
    let idle = list["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["outbound"] == "idle")
        .unwrap_or_else(|| panic!("{list}"));
    assert_eq!(idle["flows"]["attempts"], 0);
    let text = daemon.ok(&["nodes", "list"]);
    assert!(
        text.contains("no flows or tests") && text.contains("idle"),
        "{text}"
    );
}

#[test]
fn explain_names_the_matching_rule() {
    let echo = echo_server();
    let rules = json!([
        {"name": "web only", "port": [80, 443], "to": "b"},
        {"name": "to echo", "port": [echo.port()], "to": "proxy"},
    ]);
    let daemon = start_listening(&standard_profile(rules));
    let ports = daemon.ports();
    let target = format!("127.0.0.1:{}", echo.port());
    let text = daemon.ok(&["why", "-v", &target]);
    assert!(text.contains("rule 1 \"web only\": missed"), "{text}");
    assert!(text.contains("rule 2 \"to echo\": matched"), "{text}");
    assert!(
        text.contains("=> outbound a via proxy -> a (rule 2 \"to echo\")"),
        "{text}"
    );

    let explained = daemon.json(&["why", "-v", &echo.to_string()]);
    assert_eq!(explained["trace"]["decision"]["rule"], 1);
    assert_eq!(explained["route"]["outbound"], "a");
    assert_eq!(explained["route"]["chain"], json!(["proxy", "a"]));

    let fallback = daemon.ok(&["why", "-v", "127.0.0.1:9"]);
    assert!(fallback.contains("=> outbound a (final)"), "{fallback}");

    // An existing flow is explained with the route it was given.
    let mut tunnel = socks5(ports.socks(), echo).unwrap();
    roundtrip(&mut tunnel, b"x");
    let id = daemon.json(&["flows", "list"])["flows"][0]["id"].to_string();
    let text = daemon.ok(&["why", "--flow", &id]);
    assert!(text.contains("rule 2 \"to echo\": matched"), "{text}");
}

#[test]
fn routing_rules_reject_and_block() {
    let echo = echo_server();
    let web = http_server("ok");
    let rules = json!([
        {"name": "no echo", "port": [echo.port()], "action": "reject"},
        {"name": "web blocked", "port": [web.port()], "to": "block"},
    ]);
    let daemon = start_listening(&standard_profile(rules));
    let ports = daemon.ports();
    assert!(socks5(ports.socks(), echo).is_err());
    assert!(socks5(ports.socks(), web).is_err());
    assert!(http_connect(ports.http(), echo).is_err());
    let (status, _) = http_get(ports.http(), web, "/");
    assert!(status >= 400, "{status}");
}

#[test]
fn protocol_rules_sniff_after_proxy_handshakes() {
    let echo = echo_server();
    let original = standard_profile(json!([{ "protocol": ["tls"], "to": "b" }]));
    let daemon = start_listening(&original);
    let ports = daemon.ports();
    // A ClientHello without SNI. The echo server verifies the payload the
    // sniffer read still reaches the chosen outbound in order.
    let mut hello = vec![0x16, 3, 1, 0, 45, 1, 0, 0, 41, 3, 3];
    hello.extend_from_slice(&[0; 32]);
    hello.extend_from_slice(&[0, 0, 2, 0xc0, 0x2f, 1, 0]);
    let mut tunnels = [
        socks5(ports.socks(), echo).unwrap(),
        http_connect(ports.http(), echo).unwrap(),
        socks5(ports.mixed(), echo).unwrap(),
        http_connect(ports.mixed(), echo).unwrap(),
    ];
    for tunnel in &mut tunnels {
        roundtrip(tunnel, &hello);
    }
    let list = daemon.json(&["flows", "list", "--via", "b"]);
    assert_eq!(list["total"], 4, "{list}");
    for flow in list["flows"].as_array().unwrap() {
        assert_eq!(flow["sniff"]["protocol"], "tls", "{flow}");
    }
    let id = list["flows"][0]["id"].to_string();
    let explained = daemon.json(&["why", "--flow", &id]);
    assert_eq!(explained["trace"]["decision"]["rule"], 0, "{explained}");
    assert_eq!(explained["sniff"]["protocol"], "tls", "{explained}");
    assert!(explained["sniff"]["elapsed_ms"].is_u64(), "{explained}");

    let mut candidate = original;
    candidate["rules"][0]["action"] = json!("reject");
    candidate["rules"][0].as_object_mut().unwrap().remove("to");
    let preview = daemon.rpc("route.preview", json!({"config": candidate.to_string()}));
    let changes = preview["changed"].as_array().unwrap();
    assert_eq!(changes.len(), 4, "{preview}");
    assert!(
        changes.iter().all(|c| c["sniff"]["protocol"] == "tls"
            && c["sniff"]["elapsed_ms"].is_u64()
            && c["after"]["reject"] == "default"),
        "{preview}"
    );

    let mut plain = socks5(ports.socks(), echo).unwrap();
    roundtrip(&mut plain, b"plain TCP!");
    // An incomplete ClientHello also falls through after the sniff deadline.
    let mut partial = http_connect(ports.http(), echo).unwrap();
    roundtrip(&mut partial, &hello[..11]);
    let direct = daemon.json(&["flows", "list", "--via", "a"]);
    assert_eq!(direct["total"], 2, "{direct}");
    let flows = direct["flows"].as_array().unwrap();
    assert!(
        flows.iter().all(|f| f["sniff"]["protocol"].is_null()),
        "{direct}"
    );
    let waited = flows.iter().find(|f| f["inbound"] == "http-in").unwrap();
    assert!(
        waited["sniff"]["elapsed_ms"].as_u64().unwrap() >= 290,
        "{waited}"
    );
}

#[test]
fn socks5_delays_success_until_outbound_connects_without_protocol_rule() {
    // The near end of a connection: it refuses others, and no other test can get the port.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let held = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let target = held.local_addr().unwrap();
    let daemon = start_listening(&standard_profile(json!([])));
    assert_eq!(socks5(daemon.ports().socks(), target).unwrap_err(), 5);
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn process_rules_route_a_local_socks_client() {
    let echo = echo_server();
    let executable = std::env::current_exe().unwrap();
    let name = executable.file_name().unwrap().to_str().unwrap();
    let daemon = start_listening(&standard_profile(json!([
        {"process_path": ["/missing/executable"], "to": "a"},
        {"process_name": ["missing", name], "port": [echo.port()], "to": "b"},
    ])));
    let mut tunnel = socks5(daemon.ports().socks(), echo).unwrap();
    roundtrip(&mut tunnel, b"local client");

    let list = daemon.json(&["flows", "list"]);
    assert_eq!(list["total"], 1, "{list}");
    let flow = &list["flows"][0];
    let explained = daemon.json(&["why", "--flow", &flow["id"].to_string()]);
    assert_eq!(flow["route"]["outbound"], "b", "{flow}\n{explained}");
    assert_eq!(flow["process"], name, "{flow}");
    let events = explained["trace"]["events"].as_array().unwrap();
    let lookup = events
        .iter()
        .find(|event| event["event"] == "process")
        .unwrap();
    assert_eq!(lookup["identity"]["name"], name);
    assert!(lookup["elapsed_ms"].is_u64());
    let stats = daemon.json(&["insight", "traffic"]);
    assert_eq!(stats["process_lookups"], 1);
    assert_eq!(stats["process_lookup_failures"], 0);
    assert_eq!(stats["process_lookup_batches"], 0, "routing found it");
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn a_local_client_is_attributed_without_process_rules() {
    let echo = echo_server();
    let executable = std::env::current_exe().unwrap();
    let name = executable.file_name().unwrap().to_str().unwrap();
    let daemon = start_listening(&standard_profile(json!([])));
    let mut tunnel = socks5(daemon.ports().socks(), echo).unwrap();
    roundtrip(&mut tunnel, b"local client");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let flow = loop {
        let list = daemon.json(&["flows", "list", "--app", name]);
        if list["total"] == 1 {
            break list["flows"][0].clone();
        }
        assert!(std::time::Instant::now() < deadline, "{list}");
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    assert_eq!(flow["process"], name, "{flow}");
    assert_eq!(flow["app"], name, "test binaries are not in a bundle");
    let stats = daemon.json(&["insight", "traffic"]);
    assert_eq!(stats["process_lookup_batches"], 1, "{stats}");
    assert_eq!(stats["process_lookup_failures"], 0, "{stats}");
    drop(tunnel);
    assert_eq!(
        daemon.json(&["flows", "list", "--app", "missing"])["total"],
        0
    );
}
