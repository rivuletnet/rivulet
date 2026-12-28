//! What the panel reads besides telemetry, from the command line and the
//! control socket: recently closed and rejected flows, selections with a
//! policy, the log level at run time, rule patches, the history's sources,
//! the configuration file's text, the names shown for flows and the
//! daemon's resident memory.
mod support;
use serde_json::json;
use std::io::Write;
use support::*;

#[test]
fn conclusions_cli_lists_and_reports_unknown_names() {
    let daemon = start_listening(&standard_profile(json!([])));
    assert_eq!(daemon.json(&["networks", "conclusions"]), json!([]));
    assert_eq!(
        daemon.ok(&["networks", "conclusions"]).trim(),
        "no conclusions"
    );
    let missing = daemon.cli(&["networks", "clear", "nowhere"]);
    assert!(!missing.status.success());
    let error = String::from_utf8_lossy(&missing.stderr);
    assert!(error.contains("no network named 'nowhere'"), "{error}");
}

#[test]
fn closed_and_rejected_flows_are_listed() {
    let echo = echo_server();
    let daemon = start_listening(&standard_profile(json!([
        {"name": "no echo", "port": [echo.port()], "network": ["udp"], "action": "reject"},
        {"name": "nine", "port": [9], "action": "reject"},
    ])));
    let ports = daemon.ports();
    let mut tunnel = socks5(ports.socks(), echo).unwrap();
    roundtrip(&mut tunnel, b"hello");
    let active = daemon.json(&["flows", "list"]);
    assert!(
        active["flows"][0]["started_ms"].as_u64().unwrap() > 0,
        "{active}"
    );
    drop(tunnel);
    wait_until("the flow to be listed as closed", || {
        daemon.json(&["flows", "closed"])["total"] == 1
    });
    let closed = daemon.json(&["flows", "closed"]);
    let flow = &closed["flows"][0];
    assert_eq!(flow["state"], "closed");
    assert_eq!(flow["uploaded_bytes"], 5);
    assert_eq!(flow["end"]["reason"], "completed", "{flow}");
    let text = daemon.ok(&["flows", "closed", "--wide"]);
    assert!(
        text.contains("LASTED") && text.contains("completed"),
        "{text}"
    );
    let text = daemon.ok(&["flows", "closed"]);
    assert!(text.lines().nth(1).unwrap().ends_with("  ok"), "{text}");

    let refused = socks5(ports.socks(), "127.0.0.1:9".parse().unwrap());
    assert!(refused.is_err());
    let rejected = daemon.json(&["flows", "rejected"]);
    assert_eq!(
        rejected["flows"][0]["rejection"]["reason"], "rule 2 (nine)",
        "{rejected}"
    );
    let text = daemon.ok(&["flows", "rejected"]);
    assert!(text.contains("rule   rule 2 (nine)"), "{text}");
}

/// A SOCKS5 UDP association: its control connection and a socket sending to
/// its relay.
fn associate(proxy: std::net::SocketAddr) -> (std::net::TcpStream, std::net::UdpSocket) {
    use std::io::{Read, Write};
    let mut control = std::net::TcpStream::connect(proxy).unwrap();
    control.write_all(&[5, 1, 0]).unwrap();
    control.read_exact(&mut [0; 2]).unwrap();
    control.write_all(&[5, 3, 0, 1, 0, 0, 0, 0, 0, 0]).unwrap();
    let mut reply = [0; 10];
    control.read_exact(&mut reply).unwrap();
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.set_read_timeout(Some(WAIT)).unwrap();
    socket
        .connect((
            "127.0.0.1",
            u16::from_be_bytes(reply[8..10].try_into().unwrap()),
        ))
        .unwrap();
    (control, socket)
}

fn send_through(socket: &std::net::UdpSocket, port: u16) {
    let mut packet = vec![0, 0, 0, 1, 127, 0, 0, 1];
    packet.extend_from_slice(&port.to_be_bytes());
    packet.extend_from_slice(b"hello");
    socket.send(&packet).unwrap();
}

/// A datagram session is one flow to several destinations, which rules
/// refuse one by one. `flows show` agrees with `flows rejected` while the
/// session is open and after it.
#[test]
fn refused_datagrams_are_shown_as_refused() {
    let daemon = start_listening(&standard_profile(json!([
        {"name": "nine", "port": [9], "action": "reject"},
    ])));
    let udp = udp_echo();
    let refused_id = |count: u64| {
        wait_until("the refusal", || {
            daemon.json(&["flows", "rejected"])["total"] == count
        });
        daemon.json(&["flows", "rejected"])["flows"][0]["id"].to_string()
    };
    let shown_refused = |id: &str| {
        let text = daemon.ok(&["flows", "show", id]);
        assert!(
            text.contains("to 127.0.0.1:9\n")
                && text.contains("rule 1 (nine)")
                && !text.contains("0.0.0.0:0"),
            "{text}"
        );
        let json = daemon.json(&["flows", "show", id]);
        assert_eq!(json["destination"], "127.0.0.1:9", "{json}");
    };
    // Only refused: open, then over.
    let (control, socket) = associate(daemon.ports().socks());
    send_through(&socket, 9);
    let id = refused_id(1);
    shown_refused(&id);
    drop(control);
    wait_until("the session to end", || {
        daemon.json(&["flows", "list"])["total"] == 0
    });
    shown_refused(&id);
    let closed = daemon.json(&["flows", "closed"]);
    assert_eq!(closed["total"], 0, "{closed}");

    // One destination refused, one reached.
    let (control, socket) = associate(daemon.ports().socks());
    send_through(&socket, 9);
    let id = refused_id(2);
    send_through(&socket, udp.port());
    socket.recv(&mut [0; 64]).unwrap();
    drop(control);
    wait_until("the session to be listed as closed", || {
        daemon.json(&["flows", "closed"])["total"] == 1
    });
    let text = daemon.ok(&["flows", "show", &id]);
    assert!(
        text.contains("traffic") && text.contains("rule 1 (nine)"),
        "{text}"
    );
}

#[test]
fn a_selection_can_keep_old_flows() {
    let echo = echo_server();
    let daemon = start_listening(&standard_profile(json!([
        {"port": [echo.port()], "to": "proxy"},
    ])));
    let mut tunnel = socks5(daemon.ports().socks(), echo).unwrap();
    roundtrip(&mut tunnel, b"before");
    daemon.ok(&["groups", "select", "proxy", "b", "--policy", "preserve"]);
    roundtrip(&mut tunnel, b"kept");
    // Back to a (the flow's member), then to b with the configured policy.
    daemon.ok(&["groups", "select", "proxy", "a"]);
    daemon.ok(&["groups", "select", "proxy", "b"]);
    // An already reset socket refuses a timeout on macOS.
    let _ = tunnel.set_read_timeout(Some(WAIT));
    assert!(closed(&mut tunnel), "the selector's own policy disconnects");
}

#[test]
fn the_log_level_changes_without_a_restart() {
    let mut daemon = listening(&standard_profile(json!([]))).spawn(&["--log-level", "info"]);
    daemon.wait_ready();
    let echo = echo_server();
    roundtrip(&mut socks5(daemon.ports().socks(), echo).unwrap(), b"x");
    assert!(!daemon.ok(&["logs"]).contains("flow opened"));
    let out = daemon.ok(&["logs", "level", "debug"]);
    assert_eq!(
        out,
        "keeping debug and more severe (was info; the daemon started with info)\n"
    );
    roundtrip(&mut socks5(daemon.ports().socks(), echo).unwrap(), b"y");
    wait_until("the flow in the log", || {
        daemon.ok(&["logs"]).contains("DEBUG flow opened #")
    });
    assert_eq!(daemon.json(&["logs", "level", "default"])["level"], "info");
}

#[test]
fn rule_patches_and_the_history_and_file_text() {
    let mut daemon = start_listening(&standard_profile(json!([
        {"name": "first", "port": [1], "to": "b"},
    ])));
    // A comment alone leaves the generation equal to the one before, which
    // the history folds into it; the hand edit also changes the final node.
    let mut edited = standard_profile(json!([
        {"name": "first", "port": [1], "to": "b"},
    ]));
    edited["final"] = json!("b");
    let commented = format!(
        "// written by hand\n{}",
        serde_json::to_string_pretty(&edited).unwrap()
    );
    std::fs::write(daemon.config_file(), &commented).unwrap();
    daemon.ok(&["config", "apply"]);
    // A temporary rule in front, then a written rule at the end.
    daemon.ok(&[
        "overlays",
        "add",
        "--inline",
        r#"[{"op": "insert_rule", "section": "rules", "before": 0,
             "value": {"name": "temp", "port": [2], "to": "b"}}]"#,
    ]);
    let listed = daemon.ok(&["overlays", "list"]);
    assert!(
        listed.contains("insert_rule 'temp' in rules before rule 1"),
        "{listed}"
    );
    daemon.ok(&[
        "config",
        "edit",
        "--inline",
        r#"[{"op": "insert_rule", "section": "rules", "after": "first",
             "value": {"name": "last", "port": [3], "to": "a"}}]"#,
    ]);
    let file = std::fs::read_to_string(daemon.config_file()).unwrap();
    assert!(file.starts_with("// written by hand\n"), "{file}");
    assert!(
        file.contains("\"last\"") && !file.contains("\"temp\""),
        "{file}"
    );
    let view = daemon.config();
    let names: Vec<_> = view["config"]["rules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["temp", "first", "last"]);
    assert_eq!(view["file"]["text"], file);
    let history = daemon.ok(&["config", "history"]);
    for source in ["startup", "apply", "overlay added", "write"] {
        assert!(history.contains(source), "{source}: {history}");
    }
    let entries = daemon.json(&["config", "history"]);
    let last = entries.as_array().unwrap().last().unwrap().clone();
    assert_eq!(last["source"], "write", "{last}");
    // Decimal units in the human output.
    let mut tunnel = socks5(daemon.ports().socks(), echo_server()).unwrap();
    tunnel.write_all(&pattern(1500)).unwrap();
    let mut back = vec![0; 1500];
    std::io::Read::read_exact(&mut tunnel, &mut back).unwrap();
    wait_until("the bytes in the stats", || {
        daemon
            .ok(&["insight", "traffic"])
            .starts_with("up 1.50 KB, ")
    });
    let _ = daemon.running();
}

#[test]
fn flows_show_their_domain_and_where_it_came_from() {
    let echo = echo_server();
    let upstream = dns_server(std::net::Ipv4Addr::LOCALHOST);
    let mut config = standard_profile(json!([{"port": [echo.port()], "to": "proxy"}]));
    let mut device = standard_device();
    device["inbounds"].as_array_mut().unwrap().push(json!(
        {"type": "dns", "name": "dns-in", "listen": "127.0.0.1", "listen_port": 0}
    ));
    config["dns"] = json!({
        "servers": [{"type": "udp", "name": "local", "server": "127.0.0.1", "port": upstream.port()}],
        "final": "local",
    });
    let daemon = FixtureConfig {
        profile: config,
        device,
    }
    .start();
    let ports = daemon.ports();
    let flow_to = |destination: String| {
        let flows = daemon.json(&["flows", "list"]);
        flows["flows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["destination"] == destination.as_str())
            .unwrap_or_else(|| panic!("no flow to {destination} in {flows}"))
            .clone()
    };

    // Through mixed with a name: the one the inbound was given.
    let mut named = http_connect_to(ports.mixed(), &format!("echo.test:{}", echo.port())).unwrap();
    roundtrip(&mut named, b"named");
    let flow = flow_to(format!("echo.test:{}", echo.port()));
    assert_eq!(
        (&flow["domain"], &flow["domain_source"]),
        (&json!("echo.test"), &json!("request")),
        "{flow}"
    );
    assert_eq!(
        flow["route"]["selectors"],
        json!([{"group": "proxy", "member": "a"}])
    );

    // Through SOCKS with only the address, after a query through the DNS
    // inbound answered with it: the reverse mapping names it.
    dns_ask(daemon.listen_addr("dns-in"), "www.site.test");
    let mut numeric = socks5(ports.socks(), echo).unwrap();
    roundtrip(&mut numeric, b"numeric");
    let flow = flow_to(echo.to_string());
    assert_eq!(
        (&flow["domain"], &flow["domain_source"]),
        (&json!("www.site.test"), &json!("reverse")),
        "{flow}"
    );
    let text = daemon.ok(&["flows", "list", "--wide"]);
    assert!(text.contains("www.site.test (reverse)"), "{text}");

    let stats = daemon.json(&["insight", "traffic"]);
    assert!(stats["resident_bytes"].as_u64().unwrap() > 0, "{stats}");
    // Either may be zero: Linux splices these flows between their sockets,
    // and then nothing they moved has to pass through the pool.
    let pool = &stats["buffer_pool"];
    assert!(pool["used_bytes"].is_u64(), "{stats}");
    assert!(pool["idle_bytes"].is_u64(), "{stats}");
    let text = daemon.ok(&["insight", "traffic", "--wide"]);
    assert!(
        text.contains("memory") && text.contains("buffers"),
        "{text}"
    );
}
