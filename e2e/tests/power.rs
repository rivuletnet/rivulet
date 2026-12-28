//! The daemon never keeps the system awake. macOS lists
//! power assertions with `pmset`; Linux has no equivalent to check.
#![cfg(target_os = "macos")]
mod support;
use serde_json::json;
use support::*;

/// `pmset -g assertions` lists no assertion owned by the daemon or
/// created on its behalf, while it runs and moves traffic. Its sleep
/// notification registered (there is no log line saying it did not).
#[test]
fn no_power_assertions() {
    let echo = echo_server();
    let daemon = start_listening(&standard_profile(json!([])));
    let mut flow = socks5(daemon.ports().socks(), echo).unwrap();
    roundtrip(&mut flow, b"busy");
    let pid = daemon.pid();
    let out = std::process::Command::new("pmset")
        .args(["-g", "assertions"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    for mark in [
        format!("pid {pid}("),
        format!("PID: {pid}."),
        format!("Process ID {pid}"),
    ] {
        assert!(!text.contains(&mark), "{mark} in:\n{text}");
    }
    roundtrip(&mut flow, b"still busy");
    assert!(
        !daemon.log().contains("no sleep notification"),
        "{}",
        daemon.log()
    );
}
