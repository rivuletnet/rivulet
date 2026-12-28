//! A real probe through the daemon, with destination DNS and route attribution.
mod support;

use serde_json::json;
use std::net::{Ipv4Addr, TcpListener};
use support::{Daemon, FixtureConfig};

#[test]
fn direct_hosts_probe_and_cli_report() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let target = format!("diagnose.test:{}", listener.local_addr().unwrap().port());
    let daemon = Daemon::start(&json!({
        "nodes": [{"type": "direct", "name": "direct"}],
        "dns": {"strategy": "ipv4_only", "hosts": {"diagnose.test": ["127.0.0.1"]}},
        "final": "direct"
    }));

    let report = daemon.json(&["diagnose", &target]);
    for name in ["capture", "dns", "route", "probe", "events"] {
        assert!(report[name]["elapsed_ms"].is_u64(), "{report}");
        assert!(report[name]["skipped"].is_null(), "{report}");
        assert!(
            report[name]["result"].is_object() || report[name]["result"].is_array(),
            "{report}"
        );
    }
    assert_eq!(report["dns"]["result"]["origin"], "route", "{report}");
    assert_eq!(
        report["dns"]["result"]["queries"][0]["hosts"]["source"], "dns.hosts",
        "{report}"
    );
    assert_eq!(
        report["dns"]["result"]["addresses"],
        json!(["127.0.0.1"]),
        "{report}"
    );
    assert_eq!(
        report["route"]["result"]["chain"],
        json!(["direct"]),
        "{report}"
    );
    assert_eq!(report["probe"]["result"]["tcp_connected"], true, "{report}");
    assert!(
        report["probe"]["result"]["segments"]["connect_ms"].is_u64(),
        "{report}"
    );
    assert!(report["probe"]["failure"].is_null(), "{report}");
    for (step, code) in [
        ("route", "diagnose.route_context_unavailable"),
        ("probe", "diagnose.synthetic_route"),
    ] {
        let note = &report[step]["assumption_details"][0];
        assert_eq!(note["code"], code, "{report}");
        assert_eq!(note["params"], json!({}), "{report}");
        assert_eq!(note["message"], report[step]["assumptions"][0], "{report}");
    }
    listener.accept().expect("a real TCP connection");
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );

    let text = daemon.ok(&["diagnose", &target]);
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines.len(), 6, "{text}");
    assert!(lines[1].contains("dns.hosts"), "{text}");
    assert!(lines[3].contains("TCP connected"), "{text}");
    assert_eq!(
        lines[5],
        format!("how its recent flows went: rivulet why {target}")
    );
    assert_eq!(daemon.rpc("flows.list", json!({}))["total"], 0);
    assert_eq!(daemon.json(&["rules", "list"])["final"]["hits"], 0);
}

#[test]
fn unreachable_node_and_rejecting_rule_are_distinguished() {
    let reserved = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let node_port = reserved.local_addr().unwrap().port();
    drop(reserved);
    let daemon = Daemon::start(&json!({
        "nodes": [{"type": "socks", "name": "node", "server":format!("127.0.0.1:{node_port}")},
          {"type": "direct", "name": "direct"}],
        "groups": [{"type": "selector", "name": "pool", "members": ["direct", "node"]}],
        "rules": [{"name": "deny loopback", "ip_cidr": "127.0.0.1/32", "action": "reject"}],
            "final": "pool"
    }));
    daemon.rpc(
        "selector.select",
        json!({"group": "pool", "member": "node"}),
    );
    let failed = daemon.rpc("diagnose.run", json!({"target": "192.0.2.1"}));
    assert_eq!(failed["target"], "192.0.2.1:443", "{failed}");
    assert!(failed["dns"]["skipped"].is_string(), "{failed}");
    assert_eq!(
        failed["route"]["result"]["chain"],
        json!(["pool", "node"]),
        "{failed}"
    );
    assert_eq!(
        failed["probe"]["failure"]["class"], "connect_node",
        "{failed}"
    );
    assert!(
        failed["probe"]["result"]["segments"]["connect_ms"].is_null(),
        "{failed}"
    );
    assert!(
        failed["events"]["result"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| {
                event["kind"] == "selector_changed" && event["names"] == json!(["pool", "node"])
            }),
        "{failed}"
    );

    let rejected = daemon.rpc("diagnose.run", json!({"target": "127.0.0.1:8080"}));
    assert_eq!(rejected["route"]["result"]["rule"], 0, "{rejected}");
    assert_eq!(
        rejected["route"]["result"]["rule_name"], "deny loopback",
        "{rejected}"
    );
    assert_eq!(
        rejected["route"]["failure"]["class"], "rejected",
        "{rejected}"
    );
    assert!(rejected["probe"]["skipped"].is_string(), "{rejected}");
    assert!(rejected["events"]["result"].is_array(), "{rejected}");
}

#[test]
fn dns_failure_still_allows_synthetic_udp_routing() {
    let daemon = FixtureConfig {device:json!({"proxy":{"name":"client","port":0}}), profile:json!({
        "nodes": [{"type": "direct", "name": "direct"}, {"type": "block", "name": "block"}],
        "dns": {"strategy": "ipv4_only", "rules": [{"origin": "route", "action": "reject"}]},
        "rules": [
                {"name": "requires an address", "ip_cidr": "127.0.0.1/32", "resolve": true, "to": "block"},
                {"name": "requires a process", "process_name": ["browser"], "to": "block"},
                {"name": "simulated ingress", "network": "udp", "inbound": "client", "to": "direct"}
            ],
            "final": "block"
    })}.start();
    let report = daemon.json(&[
        "diagnose",
        "unresolved.test",
        "--transport",
        "udp",
        "--inbound",
        "client",
    ]);
    assert_eq!(report["dns"]["failure"]["class"], "rejected", "{report}");
    assert_eq!(
        report["route"]["result"]["rule_name"], "simulated ingress",
        "{report}"
    );
    assert!(
        report["route"]["assumptions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a.as_str().unwrap().contains("DNS")),
        "{report}"
    );
    assert_eq!(report["probe"]["result"]["udp_supported"], true, "{report}");
    assert_eq!(
        report["probe"]["result"]["tcp_connected"], false,
        "{report}"
    );
    assert!(report["probe"]["result"]["segments"].is_null(), "{report}");
}

#[test]
fn port_443_probes_target_tls_with_the_destination_name() {
    use std::{
        io::{BufRead, BufReader, Read, Write},
        time::Duration,
    };

    let proxy = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = proxy.local_addr().unwrap().port();
    let serving = std::thread::spawn(move || {
        let (socket, _) = proxy.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut stream = BufReader::new(socket);
        let mut line = String::new();
        stream.read_line(&mut line).unwrap();
        assert!(line.starts_with("CONNECT tls.test:443 "), "{line}");
        loop {
            line.clear();
            assert_ne!(stream.read_line(&mut line).unwrap(), 0);
            if line == "\r\n" {
                break;
            }
        }
        stream
            .get_mut()
            .write_all(b"HTTP/1.1 200 OK\r\n\r\n")
            .unwrap();
        let mut header = [0; 5];
        stream.read_exact(&mut header).unwrap();
        assert_eq!(header[0], 0x16, "TLS handshake record");
        let mut hello = vec![0; usize::from(u16::from_be_bytes([header[3], header[4]]))];
        stream.read_exact(&mut hello).unwrap();
        assert!(
            hello.windows(8).any(|bytes| bytes == b"tls.test"),
            "ClientHello SNI"
        );
        // End the TLS handshake without replying.
    });
    let daemon = Daemon::start(&json!({
        "nodes": [{"type": "http", "name": "http", "server":format!("127.0.0.1:{port}")}],
        // No local answer, whatever the network's resolver says about the name.
        "dns": {"rules": [{"origin": "route", "action": "reject"}]},
        "final": "http",
        "latency_test": {"timeout": "3s"}
    }));
    let report = daemon.rpc("diagnose.run", json!({"target": "tls.test"}));
    assert_eq!(report["dns"]["failure"]["class"], "rejected", "{report}");
    assert_eq!(report["probe"]["result"]["tcp_connected"], true, "{report}");
    assert_eq!(
        report["probe"]["result"]["tls_handshake"], false,
        "{report}"
    );
    assert_eq!(report["probe"]["failure"]["class"], "handshake", "{report}");
    serving.join().unwrap();
}
