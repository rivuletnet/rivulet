//! Hot reload through `rivulet config apply` and `SIGHUP`, history and rollback.
mod support;
use serde_json::{Value, json};
use std::time::Duration;
use support::*;

fn allow(echo: u16) -> Value {
    json!([{"name": "echo allowed", "port": [echo], "to": "a"}])
}
fn deny(echo: u16) -> Value {
    json!([{"name": "echo blocked", "port": [echo], "action": "reject"}])
}

#[test]
fn apply_changes_routing_for_new_flows_and_keeps_old_ones() {
    let echo = echo_server();
    let web = http_server("still here");
    let daemon = start_listening(&standard_profile(allow(echo.port())));
    let ports = daemon.ports();
    assert_eq!(daemon.generation(), 1);
    let mut kept = socks5(ports.socks(), echo).unwrap();
    roundtrip(&mut kept, b"before");

    let blocked = daemon.write_file("blocked.jsonc", &standard_profile(deny(echo.port())));
    let blocked = blocked.to_str().unwrap();
    let plan = daemon.ok(&["config", "plan", blocked]);
    assert!(
        plan.contains("plan against generation 1: route rules"),
        "{plan}"
    );
    assert!(
        plan.contains("0 active flows use affected components"),
        "{plan}"
    );
    assert_eq!(
        daemon.ok(&["config", "apply", blocked]),
        "applied generation 2 (based on 1)\n"
    );

    // Established flows are kept; new ones follow the new rules at once.
    roundtrip(&mut kept, b"after");
    assert!(socks5(ports.socks(), echo).is_err());
    assert_eq!(
        get_over(socks5(ports.socks(), web).unwrap(), web),
        "still here"
    );
    let explain = daemon.ok(&["why", "-v", &echo.to_string()]);
    assert!(
        explain.contains("rule 1 \"echo blocked\": matched"),
        "{explain}"
    );

    // A stale base generation is refused without changing anything.
    let stale = daemon.cli(&["config", "apply", blocked, "--base", "1"]);
    assert!(!stale.status.success());
    let stderr = String::from_utf8_lossy(&stale.stderr);
    assert!(stderr.contains("now generation 2"), "{stderr}");
    assert_eq!(daemon.generation(), 2);
}

#[test]
fn invalid_configurations_are_rejected_with_locations() {
    let daemon = start_listening(&standard_profile(json!([])));
    let bad = daemon.path("bad.jsonc");
    std::fs::write(
        &bad,
        "{\n  \"nodes\": [{\"type\": \"direct\", \"name\": \"a\"}],\n  \"final\": \"nowhere\"\n}\n",
    )
    .unwrap();
    let bad = bad.to_str().unwrap();
    for command in ["plan", "apply"] {
        let out = daemon.cli(&["config", command, bad]);
        assert!(!out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(&format!(
                "{bad}:3:12: /final: unknown outbound or endpoint 'nowhere'"
            )),
            "{stderr}"
        );
    }
    // The error as JSON carries the same diagnostics.
    let out = daemon.cli(&["--json", "config", "apply", bad]);
    assert!(!out.status.success());
    let reply: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert!(out.stdout.is_empty());
    assert_eq!(reply["error"]["code"], -32002);
    assert_eq!(reply["error"]["data"]["diagnostics"][0]["line"], 3);
    assert_eq!(daemon.generation(), 1);
}

#[test]
fn history_and_rollback() {
    let echo = echo_server();
    let daemon = start_listening(&standard_profile(allow(echo.port())));
    let ports = daemon.ports();
    let blocked = daemon.write_file("blocked.jsonc", &standard_profile(deny(echo.port())));
    daemon.ok(&["config", "apply", blocked.to_str().unwrap()]);
    assert!(socks5(ports.socks(), echo).is_err());

    let history = daemon.json(&["config", "history"]);
    let entries = history.as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["generation"], 1);
    assert_eq!(entries[0]["actor"], "startup");
    assert_eq!(entries[1]["generation"], 2);
    assert_eq!(entries[1]["actor"], "rivulet config apply");
    assert_eq!(entries[1]["changes"]["route_rules_changed"], true);
    let table = daemon.ok(&["config", "history"]);
    assert!(table.starts_with("GEN "), "{table}");
    assert!(
        table.contains("rivulet config apply  route rules"),
        "{table}"
    );

    assert_eq!(
        daemon.ok(&["config", "rollback", "1"]),
        "restored generation 1 as generation 3\n"
    );
    assert_eq!(daemon.generation(), 3);
    roundtrip(&mut socks5(ports.socks(), echo).unwrap(), b"allowed again");
    let history = daemon.json(&["config", "history"]);
    assert_eq!(history[2]["actor"], "rollback to 1");

    let missing = daemon.cli(&["config", "rollback", "99"]);
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("generation 99"));
}

#[test]
fn sighup_reloads_the_configuration_file() {
    let echo = echo_server();
    let daemon = start_listening(&standard_profile(allow(echo.port())));
    let ports = daemon.ports();
    let mut kept = socks5(ports.socks(), echo).unwrap();
    roundtrip(&mut kept, b"before");

    daemon.write_config(&standard_profile(deny(echo.port())));
    daemon.signal(Signal::HUP);
    wait_until("the reload", || daemon.generation() == 2);
    assert_eq!(daemon.json(&["config", "history"])[1]["actor"], "SIGHUP");
    roundtrip(&mut kept, b"kept");
    assert!(socks5(ports.socks(), echo).is_err());

    // A broken file is reported and leaves the running configuration alone.
    std::fs::write(daemon.config_file(), "{ not json").unwrap();
    daemon.signal(Signal::HUP);
    wait_until("the failed reload to be logged", || {
        daemon.log().contains("reload failed")
    });
    assert_eq!(daemon.generation(), 2);
    roundtrip(&mut kept, b"still kept");

    // Back to the original file.
    daemon.write_config(&standard_profile(allow(echo.port())));
    daemon.signal(Signal::HUP);
    wait_until("the second reload", || daemon.generation() == 3);
    roundtrip(&mut socks5(ports.socks(), echo).unwrap(), b"allowed");
}

#[test]
fn events_stream_until_interrupted() {
    let daemon = start_listening(&standard_profile(json!([])));
    let mut events = daemon
        .command()
        .args(["events", "--kind", "selector_changed"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let stdout = events.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        use std::io::BufRead;
        for line in std::io::BufReader::new(stdout).lines() {
            if tx.send(line.unwrap()).is_err() {
                return;
            }
        }
    });
    // The subscription starts at some point after spawning; keep switching
    // until a change is reported.
    let mut member = "a";
    let deadline = std::time::Instant::now() + WAIT;
    let line = loop {
        assert!(std::time::Instant::now() < deadline, "no event arrived");
        assert!(
            events.try_wait().unwrap().is_none(),
            "rivulet events exited"
        );
        member = if member == "a" { "b" } else { "a" };
        daemon.ok(&["groups", "select", "proxy", member]);
        if let Ok(line) = rx.recv_timeout(Duration::from_millis(200)) {
            break line;
        }
    };
    assert!(line.contains("selector_changed proxy -> "), "{line}");
    rustix::process::kill_process(
        rustix::process::Pid::from_raw(events.id() as i32).unwrap(),
        Signal::INT,
    )
    .unwrap();
    assert!(events.wait().unwrap().success());
}

#[test]
fn moving_an_inbound_closes_its_old_port_and_rule_sets_show_in_the_plan() {
    let echo = echo_server();
    let daemon = start_listening(&standard_profile(json!([{"port": [9], "to": "block"}])));
    let ports = daemon.ports();
    let mut kept = socks5(ports.socks(), echo).unwrap();
    roundtrip(&mut kept, b"before");

    // Changing the loopback address forces a new listener, on a kernel-selected port.
    assert!(daemon.owns_tcp_listener(ports.socks()));
    std::fs::write(
        daemon.path("listed.json"),
        json!({"version": 3, "rules": [{"domain": ["example.com"]}]}).to_string(),
    )
    .unwrap();
    let mut moved = standard_profile(json!([
        {"port": [9], "to": "block"},
        {"rule_set": "listed", "to": "b"},
    ]));
    moved["rule_sets"] =
        json!([{"name": "listed", "type": "local", "format": "source", "path": "listed.json"}]);
    let moved = daemon.write_file("moved.jsonc", &moved);
    let moved = moved.to_str().unwrap();
    let plan = daemon.ok(&["config", "plan", moved]);
    assert!(plan.contains("+ rule set 'listed'"), "{plan}");
    daemon.ok(&["config", "apply", moved]);

    let mut device = standard_device();
    device["inbounds"][1]["listen"] = json!("::1");
    daemon.set_device(device);
    // The old port refuses at once; the flow admitted there continues.
    assert!(
        !daemon.owns_tcp_listener(ports.socks()),
        "the old port still accepts connections"
    );
    roundtrip(&mut kept, b"after");
    assert_eq!(
        daemon.listen_addr("socks-in").ip(),
        std::net::Ipv6Addr::LOCALHOST
    );
    let mut fresh = socks5(daemon.listen_addr("socks-in"), echo).unwrap();
    roundtrip(&mut fresh, b"new port");

    // A flow routed to the block outbound is announced and counted.
    let blocked: std::net::SocketAddr = "127.0.0.1:9".parse().unwrap();
    assert!(socks5(daemon.listen_addr("socks-in"), blocked).is_err());
    let stats = daemon.json(&["insight", "traffic"]);
    assert_eq!(stats["rejected_flows"], 1, "{stats}");
}
