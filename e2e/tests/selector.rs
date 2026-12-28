//! Switching selector members and the routing mode at runtime.
mod support;
use serde_json::json;
use support::*;

#[test]
fn switching_disconnects_flows_on_the_old_member() {
    let echo = echo_server();
    let rules = json!([{"name": "via group", "port": [echo.port()], "to": "proxy"}]);
    let daemon = start_listening(&standard_profile(rules));
    let ports = daemon.ports();
    let groups = daemon.ok(&["groups", "list"]);
    assert!(
        groups
            .lines()
            .any(|l| l.split_whitespace().take(3).eq(["proxy", "manual", "a"])),
        "{groups}"
    );
    let mut old = socks5(ports.socks(), echo).unwrap();
    roundtrip(&mut old, b"on a");
    let mut other = http_connect(ports.http(), echo_server()).unwrap();
    roundtrip(&mut other, b"not through the group");

    assert_eq!(
        daemon.ok(&["groups", "select", "proxy", "b"]),
        "proxy: selected b\n"
    );
    assert!(closed(&mut old), "flow on the old member survived");
    // A flow that does not pass the group is untouched.
    roundtrip(&mut other, b"still open");

    let mut new = socks5(ports.socks(), echo).unwrap();
    roundtrip(&mut new, b"on b");
    let flows = daemon.json(&["flows", "list"]);
    let via_group: Vec<_> = flows["flows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["destination"] == echo.to_string())
        .collect();
    assert_eq!(via_group.len(), 1, "{flows}");
    assert_eq!(via_group[0]["route"]["outbound"], "b");
    assert_eq!(daemon.json(&["groups", "list"])["selectors"]["proxy"], "b");

    // Unknown members are refused and change nothing.
    let bad = daemon.cli(&["groups", "select", "proxy", "block"]);
    assert!(!bad.status.success());
    roundtrip(&mut new, b"unchanged");
}

#[test]
fn selection_and_mode_survive_restarts() {
    let echo = echo_server();
    let rules = json!([
        {"name": "global", "mode": "global", "to": "block"},
        {"name": "via group", "port": [echo.port()], "to": "proxy"},
    ]);
    let config = standard_profile(rules);
    let daemon = start_listening(&config);
    let ports = daemon.ports();
    daemon.ok(&["groups", "select", "proxy", "b"]);
    assert_eq!(daemon.ok(&["mode", "global"]), "mode: global\n");
    assert!(socks5(ports.socks(), echo).is_err(), "global mode blocks");
    let explain = daemon.ok(&["why", "-v", &echo.to_string()]);
    assert!(explain.contains("in mode global"), "{explain}");

    // Same directories, new process.
    let mut daemon = daemon;
    daemon.signal(Signal::TERM);
    assert!(daemon.wait_exit(WAIT).success());
    let dir = std::mem::replace(&mut daemon.dir, tempfile::tempdir().unwrap());
    drop(daemon);
    let mut daemon = Daemon::spawn_in(dir, &config.to_string(), &[]);
    daemon.wait_ready();
    let state = daemon.json(&["groups", "list"]);
    assert_eq!(state["mode"], "global");
    assert_eq!(state["selectors"]["proxy"], "b");
    daemon.ok(&["mode", "rule"]);
    let explain = daemon.json(&["why", "-v", &echo.to_string()]);
    assert_eq!(explain["route"]["outbound"], "b");
}
