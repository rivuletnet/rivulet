//! Per-flow and per-outbound traffic, the traffic history, the log and the
//! generation in events, from the command line and the control socket.
mod support;
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    time::Duration,
};
use support::*;

/// The first line from `lines` satisfying `wanted`, calling `poke` between
/// waits so something happens.
fn line_where(
    lines: &std::sync::mpsc::Receiver<String>,
    mut poke: impl FnMut(),
    wanted: impl Fn(&str) -> bool,
) -> String {
    let deadline = std::time::Instant::now() + WAIT;
    loop {
        assert!(std::time::Instant::now() < deadline, "no matching line");
        poke();
        while let Ok(line) = lines.recv_timeout(Duration::from_millis(200)) {
            if wanted(&line) {
                return line;
            }
        }
    }
}

#[test]
fn flows_and_outbounds_report_traffic() {
    let echo = echo_server();
    let daemon = start_listening(&standard_profile(json!([
        {"port": [echo.port()], "to": "proxy"},
    ])));
    daemon.ok(&["groups", "select", "proxy", "b"]);
    let mut tunnel = socks5(daemon.ports().socks(), echo).unwrap();
    roundtrip(&mut tunnel, &pattern(3000));
    // The speed shows once the flow has been sampled, within a second.
    let mut flow = Value::Null;
    wait_until("the flow's speed", || {
        flow = daemon.json(&["flows", "list"])["flows"][0].clone();
        flow["upload_rate"].as_u64().unwrap_or(0) > 0
    });
    assert_eq!(flow["uploaded_bytes"], 3000, "{flow}");
    assert_eq!(flow["downloaded_bytes"], 3000, "{flow}");
    let text = daemon.ok(&["flows", "list"]);
    assert!(
        text.contains("DOWN/S") && text.contains("3.00 KB"),
        "{text}"
    );
    // The selector's traffic counts toward the member it chose.
    let stats = daemon.json(&["insight", "traffic"]);
    let outbounds = stats["outbounds"].as_array().unwrap();
    let tags: Vec<_> = outbounds
        .iter()
        .map(|o| o["name"].as_str().unwrap())
        .collect();
    // The others carried nothing.
    assert_eq!(tags, ["b"], "{stats}");
    assert_eq!(outbounds[0]["uploaded_bytes"], 3000);
    assert_eq!(outbounds[0]["active_flows"], 1);
    let text = daemon.ok(&["insight", "traffic"]);
    assert!(text.contains("OUTBOUND  UP"), "{text}");
    // The history has the bytes at every resolution, once sampled (a
    // sample may have split them).
    let sums = |resolution: &str| {
        let history = daemon.rpc("traffic.history", json!({"resolution": resolution}));
        let points = history["points"].as_array().unwrap().clone();
        let up: u64 = points
            .iter()
            .map(|p| p["uploaded_bytes"].as_u64().unwrap())
            .sum();
        let via_b: u64 = points
            .iter()
            .filter_map(|p| p["outbounds"]["b"]["uploaded_bytes"].as_u64())
            .sum();
        (up, via_b)
    };
    wait_until("the bytes to be sampled", || sums("second") == (3000, 3000));
    for resolution in ["minute", "quarter_hour", "hour"] {
        assert_eq!(sums(resolution), (3000, 3000), "{resolution}");
    }
    // A time range in the future selects nothing.
    let none = daemon.rpc(
        "traffic.history",
        json!({"resolution": "minute", "since_ms": u64::MAX / 2}),
    );
    assert_eq!(none["points"], json!([]));
}

#[test]
fn traffic_events_are_sent_every_second_when_asked_for() {
    let echo = echo_server();
    let daemon = start_listening(&standard_profile(json!([])));
    let mut tunnel = socks5(daemon.ports().socks(), echo).unwrap();
    let (mut events, lines) = daemon.stream(&["--json", "events", "--kind", "traffic"]);
    let line = line_where(
        &lines,
        || roundtrip(&mut tunnel, b"ping"),
        |line| line.contains("\"flows\":[{"),
    );
    let notice: Value = serde_json::from_str(&line).unwrap();
    let event = &notice["event"];
    assert_eq!(event["kind"], "traffic");
    assert_eq!(event["generation"], daemon.generation());
    assert!(
        event["data"]["point"]["uploaded_bytes"].as_u64().unwrap() >= 4,
        "{line}"
    );
    events.interrupt();
    assert!(events.wait().unwrap().success());
}

#[test]
fn events_show_their_generation() {
    let daemon = start_listening(&standard_profile(json!([])));
    let generation = daemon.generation();
    let (mut events, lines) = daemon.stream(&["events", "--kind", "selector_changed"]);
    let mut member = "a";
    let line = line_where(
        &lines,
        || {
            member = if member == "a" { "b" } else { "a" };
            daemon.ok(&["groups", "select", "proxy", member]);
        },
        |_| true,
    );
    assert!(
        line.contains(&format!("gen {generation} selector_changed proxy -> ")),
        "{line}"
    );
    events.interrupt();
    assert!(events.wait().unwrap().success());
}

#[test]
fn logs_show_recent_entries_and_follow_new_ones() {
    let daemon = start_listening(&standard_profile(json!([])));
    let recent = daemon.ok(&["logs"]);
    assert!(recent.contains(" INFO  rivulet "), "{recent}");
    assert!(recent.contains("started: generation"), "{recent}");
    // The daemon runs at debug in these tests, so flows are logged too.
    let echo = echo_server();
    roundtrip(&mut socks5(daemon.ports().socks(), echo).unwrap(), b"x");
    wait_until("the flow in the log", || {
        daemon.ok(&["logs"]).contains("DEBUG flow opened #")
    });
    let warnings = daemon.ok(&["logs", "--level", "warn"]);
    assert!(
        !warnings.contains("INFO") && !warnings.contains("DEBUG"),
        "{warnings}"
    );
    let json = daemon.json(&["logs", "-n", "1"]);
    assert_eq!(json["entries"].as_array().unwrap().len(), 1, "{json}");
    assert_eq!(json["level"], "debug");

    // Once catch-up output is visible, an interrupt must exit successfully.
    let (mut catch_up, lines) = daemon.stream(&["logs", "-f"]);
    lines.recv_timeout(WAIT).expect("first catch-up entry");
    catch_up.interrupt();
    assert!(catch_up.wait().unwrap().success());

    // Following prints the recent entries, then new ones as they come.
    let (mut follow, lines) = daemon.stream(&["logs", "-f", "-n", "1", "--level", "info"]);
    // Drain the historical entry before producing a new one, so it
    // cannot be printed by the catch-up read before the live loop starts.
    lines.recv_timeout(WAIT).expect("recent log entry");
    daemon.ok(&["groups", "select", "proxy", "b"]);
    let deadline = std::time::Instant::now() + WAIT;
    loop {
        let line = lines
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            .expect("live selector log entry");
        if line.contains("selector proxy selects") {
            assert!(line.contains(" INFO  selector proxy selects b"), "{line}");
            break;
        }
    }
    follow.interrupt();
    assert!(follow.wait().unwrap().success());
}

#[test]
fn todays_traffic_survives_a_restart() {
    let echo = echo_server();
    let config = standard_profile(json!([]));
    let mut daemon = start_listening(&config);
    let mut tunnel = socks5(daemon.ports().socks(), echo).unwrap();
    tunnel.write_all(&pattern(5000)).unwrap();
    let mut back = vec![0; 5000];
    tunnel.read_exact(&mut back).unwrap();
    drop(tunnel);
    wait_until("the flow to end", || {
        daemon.json(&["insight", "traffic"])["active_flows"] == 0
    });
    daemon.signal(Signal::TERM);
    assert!(daemon.wait_exit(WAIT).success());
    let dir = std::mem::replace(&mut daemon.dir, tempfile::tempdir().unwrap());
    drop(daemon);
    let mut daemon = Daemon::spawn_in(dir, &config.to_string(), &[]);
    daemon.wait_ready();
    let quarters = daemon.rpc("traffic.history", json!({"resolution": "quarter_hour"}));
    let up: u64 = quarters["points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["uploaded_bytes"].as_u64().unwrap())
        .sum();
    assert_eq!(up, 5000, "{quarters}");
    // Totals and the finer resolutions count from the restart.
    assert_eq!(daemon.json(&["insight", "traffic"])["uploaded_bytes"], 0);
}

#[test]
fn mode_changes_are_events_and_status_names_the_build() {
    let daemon = start_listening(&standard_profile(json!([])));
    let status = daemon.ok(&["status"]);
    assert!(
        status.starts_with(&format!("kernel   {}, process ", rivulet_cli::BUILD)),
        "{status}"
    );
    assert!(rivulet_cli::BUILD.starts_with(env!("CARGO_PKG_VERSION")));
    assert_eq!(
        daemon.rpc("daemon.info", json!({}))["build"],
        rivulet_cli::BUILD
    );
    let (mut events, lines) = daemon.stream(&["events", "--kind", "mode_changed,config_applied"]);
    let mut mode = "rule";
    let line = line_where(
        &lines,
        || {
            mode = if mode == "rule" { "global" } else { "rule" };
            daemon.ok(&["mode", mode]);
        },
        |l| l.contains("mode_changed"),
    );
    assert!(line.contains(" -> "), "{line}");
    events.interrupt();
    assert!(events.wait().unwrap().success());
}

#[test]
fn rules_show_their_hits_and_preview_another_configuration() {
    let echo = echo_server();
    let rules = json!([
        {"name": "echo", "port": [echo.port()], "to": "a"},
        {"name": "unused", "port": [1], "to": "b"},
    ]);
    let daemon = start_listening(&standard_profile(rules));
    roundtrip(&mut socks5(daemon.ports().socks(), echo).unwrap(), b"x");
    let hits = daemon.json(&["rules", "list"]);
    assert_eq!(hits["rules"][0]["name"], "echo");
    assert_eq!(hits["rules"][0]["hits"], 1, "{hits}");
    assert_eq!(hits["rules"][1]["hits"], 0, "{hits}");
    let text = daemon.ok(&["rules", "list"]);
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[0].starts_with("RULE"), "{text}");
    assert!(
        lines[2].contains("echo") && lines[2].contains("-> a") && lines[2].contains(" 1 "),
        "{text}"
    );
    assert!(lines[3].contains("never"), "{text}");
    assert!(
        lines[1].starts_with("inferred") && lines[1].contains("route.lan_direct"),
        "{text}"
    );
    assert!(lines[4].starts_with("final"), "{text}");
    // Without the rule, the kept flow would go to the final outbound.
    let mut candidate = standard_profile(json!([]));
    candidate["final"] = json!("b");
    let file = daemon.write_file("candidate.jsonc", &candidate);
    let file = file.to_str().unwrap();
    let preview = daemon.json(&["rules", "preview", file]);
    assert_eq!(
        preview["changed"][0]["before"]["outbound"], "a",
        "{preview}"
    );
    assert_eq!(preview["changed"][0]["after"]["outbound"], "b", "{preview}");
    let text = daemon.ok(&["rules", "preview", file]);
    assert!(text.contains("would be routed differently"), "{text}");
    assert!(
        text.contains("rule 1 (echo) -> a") && text.contains("final -> b"),
        "{text}"
    );
}

#[test]
fn timing_and_filters_use_the_registrable_domain() {
    let echo = echo_server();
    let mut profile = standard_profile(json!([]));
    profile["dns"] = json!({"hosts": {"www.svc.test": ["127.0.0.1"]}});
    let daemon = start_listening(&profile);
    assert!(daemon.json(&["status"])["service_catalog"].is_null());
    let authority = format!("www.svc.test:{}", echo.port());
    let mut tunnel = http_connect_to(daemon.ports().http(), &authority).unwrap();
    roundtrip(&mut tunnel, b"hello");
    let active = daemon.json(&["flows", "list", "--site", "svc.test"]);
    assert_eq!(
        active["flows"][0]["registrable_domain"], "svc.test",
        "{active}"
    );
    let shouted = daemon.json(&["flows", "list", "--site", "SVC.test"]);
    assert_eq!(shouted["total"], 1, "{shouted}");
    // A host below the site is told apart from a site without flows, by
    // every command alike, and closes nothing.
    for command in [
        &["flows", "list", "--site", "www.svc.test"][..],
        &["flows", "closed", "--site", "www.svc.test"],
        &["flows", "rejected", "--site", "www.svc.test"],
        &["flows", "close", "--site", "www.svc.test"],
    ] {
        let refused = daemon.cli(command);
        let text = String::from_utf8_lossy(&refused.stderr);
        assert!(
            !refused.status.success()
                && text.contains("www.svc.test belongs to the site svc.test: use svc.test"),
            "{refused:?}"
        );
    }
    roundtrip(&mut tunnel, b"still open");
    let text = daemon.ok(&["flows", "list", "--timing", "--wide"]);
    assert!(
        text.contains("REGISTRABLE") && text.contains(" svc.test "),
        "{text}"
    );
    drop(tunnel);
    let mut flow = Value::Null;
    wait_until("the flow to close", || {
        flow = daemon.json(&["flows", "closed"])["flows"][0].clone();
        !flow.is_null()
    });
    assert_eq!(flow["domain"], "www.svc.test", "{flow}");
    assert_eq!(flow["registrable_domain"], "svc.test", "{flow}");
    assert!(flow["service"].is_null(), "{flow}");
}

#[test]
fn insight_summarizes_finished_flows() {
    let echo = echo_server();
    let daemon = start_listening(&standard_profile(json!([
        {"port": [echo.port()], "to": "a"},
    ])));
    let mut tunnel = socks5(daemon.ports().socks(), echo).unwrap();
    roundtrip(&mut tunnel, &pattern(1000));
    drop(tunnel);
    wait_until("the flow to end", || {
        daemon.json(&["flows", "list"])["flows"]
            .as_array()
            .is_some_and(Vec::is_empty)
    });
    // Flows are aggregated only on an identified network, which depends on
    // the machine the test runs on; the engine tests cover both cases.
    let known = daemon.json(&["status"])["network"].is_object();
    let outbounds = daemon.json(&["insight", "outbounds"]);
    let sites = daemon.json(&["insight", "sites"]);
    let text = daemon.ok(&["insight", "sites"]);
    if known {
        let row = &outbounds["outbounds"][0];
        assert_eq!(row["outbound"], "a", "{outbounds}");
        assert_eq!(row["flows"], 1, "{outbounds}");
        assert_eq!(row["uploaded_bytes"], 1000, "{outbounds}");
        // An address is no site.
        assert_eq!(sites["total"], 0, "{sites}");
        assert_eq!(sites["other"]["flows"], 1, "{sites}");
        assert!(text.contains("(other)"), "{text}");
    } else {
        assert_eq!(outbounds["outbounds"], json!([]), "{outbounds}");
        assert!(text.contains("no flows"), "{text}");
    }
    let export: Value = serde_json::from_str(&daemon.ok(&["insight", "export"])).unwrap();
    assert_eq!(export["bucket_bounds_ms"].as_array().unwrap().len(), 47);
    assert!(export["next"].is_null(), "{export}");
    assert!(!export.to_string().contains("127.0.0.1"), "{export}");
}
