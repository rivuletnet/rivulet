//! End-to-end: a very short run with only the minimal forwarder, no external programs.

use serde_json::Value;
use std::{fs, process::Command};

#[path = "../src/guard/host.rs"]
mod host;

const BIN: &str = env!("CARGO_BIN_EXE_rivulet-ruler");
const SHORT_SCENARIOS: &str = "idle-memory,upload-1,download-1,upload-8,download-8,rtt-64b,setup,held-memory,tcp-small,udp-rtt";

/// A run with its own lock file next to `out`, and the quiet checks relaxed:
/// tests run while the machine is busy (and while other tests measure).
fn command(out: &std::path::Path, extra: &[&str]) -> Command {
    let mut command = Command::new(BIN);
    command
        .env("RIVULET_RULER_LOCK", out.with_extension("lock"))
        .args([
            "run",
            "--profile",
            "quick",
            "--clients",
            "minimal",
            "--rounds",
            "3",
            "--scale",
            "0.01",
            "--scenarios",
            SHORT_SCENARIOS,
            "--allow-debug",
            "--relax",
            "all",
            "--out",
        ])
        .arg(out)
        .args(extra);
    command
}

fn run(out: &std::path::Path, extra: &[&str]) -> std::process::Output {
    command(out, extra).output().unwrap()
}

fn results(out: &std::path::Path) -> Value {
    serde_json::from_str(&fs::read_to_string(out.join("results.json")).unwrap()).unwrap()
}

#[test]
fn short_run_writes_results_and_summary() {
    if let Err(reason) = host::check(false) {
        eprintln!("skipping loopback measurement: {reason}");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("run");
    let output = run(&out, &[]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let r = results(&out);
    assert_eq!(r["schema_version"], 1);
    assert_eq!(r["profile"]["rounds"], 3);
    let slots: Vec<&str> = r["clients"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["slot"].as_str().unwrap())
        .collect();
    assert_eq!(slots, ["minimal", "minimal.aa"]);
    assert_eq!(r["clients"][1]["aa_of"], "minimal");
    assert!(r["clients"][0]["program"]["sha256"].as_str().unwrap().len() == 64);
    assert!(
        r["clients"][0]["params"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["aligned"] == true)
    );
    for key in [
        "os",
        "kernel",
        "machine",
        "power_source",
        "pinning",
        "method_version",
        "profile",
    ] {
        assert!(
            r["fingerprint"]["strict"][key].is_string(),
            "fingerprint lacks {key}"
        );
    }
    assert!(r["voided"].as_array().unwrap().is_empty());

    // The guard: the lock, the relaxed checks, one judged window per round.
    let guard = &r["guard"];
    assert!(
        guard["lock"].as_str().unwrap().ends_with("run.lock"),
        "{guard}"
    );
    assert_eq!(guard["relaxed"].as_array().unwrap().len(), 6);
    assert_eq!(guard["windows"].as_array().unwrap().len(), 3);
    assert!(guard["void"].is_null());
    assert!(guard["quiet"]["readings"]["cpus"].as_u64().unwrap() >= 1);

    // Every scenario's main metric is there for both slots, with the A/A noise.
    let scenarios = r["profile"]["scenarios"].as_array().unwrap();
    let metrics = r["metrics"].as_array().unwrap();
    for scenario in scenarios {
        let id = scenario["id"].as_str().unwrap();
        let m = metrics
            .iter()
            .find(|m| m["scenario"] == id)
            .unwrap_or_else(|| panic!("no metric for {id}"));
        for slot in &slots {
            assert_eq!(m["slots"][slot]["n"], 3, "{id} {slot}");
        }
        assert!(m["noise"].as_f64().unwrap() >= 0.01);
    }
    let cpu = metrics
        .iter()
        .find(|m| m["scenario"] == "direct/upload-1" && m["metric"] == "cpu_ms_per_gib")
        .unwrap();
    assert!(cpu["slots"]["minimal"]["median"].as_f64().unwrap() > 0.0);

    // Raw samples: rounds x slots x scenarios, all verified.
    let samples = fs::read_to_string(out.join("samples.jsonl")).unwrap();
    let lines: Vec<Value> = samples
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 3 * 2 * scenarios.len());
    assert!(lines.iter().all(|s| s["ok"] == true));
    let tcp_small = lines
        .iter()
        .find(|s| s["scenario"] == "direct/tcp-small")
        .unwrap();
    let messages = 300.0; // 100 connections, with 3 exchanges each at this scale.
    let rate = tcp_small["values"]["messages_per_s"].as_f64().unwrap();
    let seconds = tcp_small["elapsed_s"].as_f64().unwrap();
    let cpu = tcp_small["values"]["cpu_ms_per_million_messages"]
        .as_f64()
        .unwrap();
    let ns = tcp_small["cpu"]["ns"].as_f64().unwrap();
    assert!((rate * seconds - messages).abs() < 1e-6);
    assert!((cpu * messages - ns).abs() < 1e-6);

    // The summary is short and names every scenario.
    let lines = stdout.lines().count();
    assert!(
        (15..=60).contains(&lines),
        "summary has {lines} lines:\n{stdout}"
    );
    assert!(stdout.contains("voided samples: 0"));
    assert!(
        stdout.contains("RELAXED checks: load, cpu, steal, memory, thermal, power"),
        "{stdout}"
    );
    assert!(stdout.contains("up x1") && stdout.contains("rtt 64B"));
    assert_eq!(fs::read_to_string(out.join("summary.txt")).unwrap(), stdout);

    // Comparing a run with itself: everything within noise.
    let compare = Command::new(BIN)
        .arg("compare")
        .arg(&out)
        .arg(&out)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&compare.stdout);
    assert!(compare.status.success(), "{text}");
    assert!(text.contains("same executable"));
    assert!(text.contains("within noise"), "{text}");
    assert!(
        text.contains("TCP small") && text.contains("UDP RTT"),
        "{text}"
    );
    assert!(
        !text.contains("better") && !text.contains("worse"),
        "{text}"
    );
}

#[test]
fn corrupted_transfers_are_voided() {
    if let Err(reason) = host::check(false) {
        eprintln!("skipping loopback measurement: {reason}");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("run");
    let output = run(&out, &["--no-aa", "--corrupt-minimal-at", "1000"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(3),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("VOIDED SAMPLES"), "{stdout}");

    let r = results(&out);
    let voided = r["voided"].as_array().unwrap();
    // Every transfer, echo and setup sample crossed the corrupted offset.
    for scenario in [
        "warm-up",
        "direct/upload-1",
        "direct/download-1",
        "direct/rtt-64b",
    ] {
        assert!(
            voided.iter().any(|v| v["scenario"] == scenario),
            "{scenario} not voided"
        );
    }
    let errors: Vec<&str> = voided
        .iter()
        .map(|v| v["error"].as_str().unwrap())
        .collect();
    assert!(
        errors
            .iter()
            .any(|e| e.contains("target found corrupted upload")),
        "{errors:?}"
    );
    assert!(
        errors.iter().any(|e| e.contains("corrupted download")),
        "{errors:?}"
    );
    // Voided samples never reach the statistics.
    let metrics = r["metrics"].as_array().unwrap();
    assert!(!metrics.iter().any(|m| m["scenario"] == "direct/upload-1"));
}

#[test]
fn compare_refuses_different_fingerprints() {
    if let Err(reason) = host::check(false) {
        eprintln!("skipping loopback measurement: {reason}");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("run");
    assert!(run(&out, &["--no-aa"]).status.success());
    let mut other = results(&out);
    // A value this machine cannot report, whatever it is running on.
    other["fingerprint"]["strict"]["power_source"] = "Not This Machine".into();
    let other_path = dir.path().join("other.json");
    fs::write(&other_path, other.to_string()).unwrap();

    let refused = Command::new(BIN)
        .arg("compare")
        .arg(&out)
        .arg(&other_path)
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("power_source"));

    let forced = Command::new(BIN)
        .arg("compare")
        .arg(&out)
        .arg(&other_path)
        .arg("--force")
        .output()
        .unwrap();
    assert!(forced.status.success());
    assert!(String::from_utf8_lossy(&forced.stdout).starts_with("FORCED COMPARISON"));

    other["fingerprint"]["strict"]["link"] =
        "RTT 80 ms, jitter ±0 ms, loss 0.50% per direction, rate unlimited".into();
    fs::write(&other_path, other.to_string()).unwrap();
    let refused = Command::new(BIN)
        .arg("compare")
        .arg(&out)
        .arg(&other_path)
        .arg("--force")
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("client-to-server links differ"));

    other["fingerprint"]["strict"]
        .as_object_mut()
        .unwrap()
        .remove("link");
    other["fingerprint"]["strict"]["shape"] = "ios/2".into();
    fs::write(&other_path, other.to_string()).unwrap();
    let refused = Command::new(BIN)
        .arg("compare")
        .arg(&out)
        .arg(&other_path)
        .arg("--force")
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("resource shapes differ"));
}

#[test]
fn a_second_run_waits_for_the_lock() {
    if let Err(reason) = host::check(false) {
        eprintln!("skipping loopback measurement: {reason}");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let lock = dir.path().join("shared.lock");
    let start = |name: &str| {
        command(&dir.path().join(name), &["--no-aa"])
            .env("RIVULET_RULER_LOCK", &lock)
            .spawn()
            .unwrap()
    };
    let first = start("first");
    // Let the first take the lock.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while fs::read_to_string(&lock).unwrap_or_default().is_empty() {
        assert!(
            std::time::Instant::now() < deadline,
            "the first run did not take the lock"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let second = command(&dir.path().join("second"), &["--no-aa"])
        .env("RIVULET_RULER_LOCK", &lock)
        .output()
        .unwrap();
    let first = first.wait_with_output().unwrap();
    assert!(first.status.success());
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(second.status.success(), "{stderr}");
    assert!(
        stderr.contains("waiting for the measurement lock"),
        "{stderr}"
    );
    let r = results(&dir.path().join("second"));
    assert!(
        r["guard"]["lock_waited_for"]
            .as_str()
            .unwrap()
            .contains("run --suite"),
        "{}",
        r["guard"]
    );
}

#[cfg(target_os = "macos")]
#[test]
fn host_refuses_all_measurement_commands_before_starting() {
    if host::check(false).is_ok() {
        return;
    }
    for args in [
        &["run"][..],
        &["resilience"],
        &["soak"],
        &["probe", "--host", "127.0.0.1", "--duration-s", "0"],
        &["minimal", "--listen", "127.0.0.1:0", "--splice"],
    ] {
        let result = Command::new(BIN).args(args).output().unwrap();
        assert!(!result.status.success(), "{args:?}");
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(error.contains("measurement refused"), "{args:?}: {error}");
        assert!(error.contains("--allow-macos-host"), "{args:?}: {error}");
    }
    // The invalid Linux-only option verifies that the override reaches the
    // subcommand without starting a listener or any measurement.
    let result = Command::new(BIN)
        .args([
            "minimal",
            "--listen",
            "127.0.0.1:0",
            "--splice",
            "--allow-macos-host",
        ])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&result.stderr).contains("splice needs Linux"));
}
