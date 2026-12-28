//! The last hour through the daemon: closed flows by time from the state
//! directory, the timeline of occasional events and what is inferred,
//! with the size of a flow's line on disk.
mod support;
use serde_json::json;
use std::time::Duration;
use support::*;

/// Flows through SOCKS by name to a loopback echo server.
const FLOWS: usize = 20;

#[test]
fn closed_flows_and_events_of_the_last_hour() {
    let mut daemon = start_listening(&standard_profile(json!([])));
    let echo = echo_server();
    for _ in 0..FLOWS {
        let mut tunnel = socks5_domain(daemon.ports().socks(), "localhost", echo.port()).unwrap();
        roundtrip(&mut tunnel, b"hello");
    }
    wait_until("the flows to close", || {
        daemon.json(&["flows", "closed", "--since", "10m"])["flows"]
            .as_array()
            .is_some_and(|f| f.len() == FLOWS)
    });
    let text = daemon.ok(&["flows", "closed", "--since", "10m"]);
    assert!(text.contains("localhost"), "{text}");
    daemon.ok(&["mode", "global"]);

    let timeline = daemon.json(&["insight", "timeline"]);
    let entries = timeline["entries"].as_array().unwrap();
    assert!(
        entries
            .iter()
            .any(|e| e["event"]["kind"] == "mode_changed" && e["event"]["data"]["mode"] == "global"),
        "{timeline}"
    );
    let text = daemon.ok(&["insight", "timeline", "--since", "10m"]);
    assert!(text.contains("mode_changed"), "{text}");

    // Nothing to infer without a reference hour, said as such.
    let conclusions = daemon.json(&["networks", "conclusions"]);
    assert!(
        conclusions.as_array().unwrap().iter().all(|c| ![
            "slower",
            "failing_more",
            "always_failing"
        ]
        .contains(&c["kind"].as_str().unwrap())),
        "{conclusions}"
    );
    assert!(daemon.ok(&["status"]).ends_with("\nnothing needs you\n"));

    // What a flow takes on disk, written at exit.
    daemon.signal(Signal::TERM);
    daemon.wait_exit(Duration::from_secs(10));
    let mut bytes = 0;
    let mut flows = 0;
    for file in std::fs::read_dir(daemon.path("state/timeline")).unwrap() {
        let text = std::fs::read_to_string(file.unwrap().path()).unwrap();
        for line in text.lines().filter(|l| l.starts_with("{\"flow\"")) {
            bytes += line.len() + 1;
            flows += 1;
        }
    }
    assert_eq!(flows, FLOWS);
    println!("{flows} flows: {} bytes per line on average", bytes / flows);
}
