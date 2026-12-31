//! Source-level quality checks. Only engine tests have a synthetic clock,
//! controlled outbounds and isolated history. Never use the live daemon.
use crate::util;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::PathBuf, process::Command, time::SystemTime};

#[derive(Deserialize)]
struct Label {
    expected: Option<String>,
    observed: Option<String>,
}

#[derive(Deserialize)]
struct Check {
    metric: String,
    expected: Value,
    observed: Value,
}

#[derive(Deserialize)]
struct Report {
    labels: Vec<Label>,
    checks: Vec<Check>,
    detection_ms: Option<u64>,
    recovery_ms: Option<u64>,
    #[serde(default)]
    short_faults: Vec<Value>,
}

fn ratio(n: usize, total: usize) -> Value {
    let rate = if total == 0 {
        None
    } else {
        Some(n as f64 / total as f64)
    };
    json!({"count": n, "total": total, "rate": rate})
}

fn summarize(report: &Report) -> Value {
    let mut metrics = BTreeMap::new();
    let assigned = report
        .labels
        .iter()
        .filter(|l| l.observed.is_some())
        .count();
    let correct = report
        .labels
        .iter()
        .filter(|l| l.expected.is_some() && l.observed == l.expected)
        .count();
    metrics.insert("domain_precision", ratio(correct, assigned));
    metrics.insert("domain_coverage", ratio(assigned, report.labels.len()));
    metrics.insert(
        "domain_recall",
        ratio(
            correct,
            report
                .labels
                .iter()
                .filter(|l| l.expected.is_some())
                .count(),
        ),
    );
    for (kind, name) in [
        ("stage", "setup_failure_stage"),
        ("observed_host", "observed_host_attribution"),
        ("icon_source", "correct_icon_source"),
        ("counts", "count_mismatches"),
        ("negative", "false_alarms"),
        ("detection", "detected"),
        ("cause", "correct_cause"),
        ("abstention", "correct_abstention"),
        ("evidence", "evidence_checks"),
        ("timing", "timing_checks"),
    ] {
        let mut total = 0;
        let mut matches = 0;
        for c in report.checks.iter().filter(|c| c.metric == kind) {
            total += 1;
            matches += usize::from(c.expected == c.observed);
        }
        let n = if matches!(kind, "counts" | "negative") {
            total - matches
        } else {
            matches
        };
        metrics.insert(name, ratio(n, total));
    }
    // A late notice is a miss for a short fault. Keep the raw delays and
    // score the deliberately sparse controls independently.
    let eligible = |f: &&Value| f["expected_alert"] == true;
    let coverage = |field: &str| {
        ratio(
            report
                .short_faults
                .iter()
                .filter(eligible)
                .filter(|f| {
                    f[field]
                        .as_u64()
                        .zip(f["duration_ms"].as_u64())
                        .is_some_and(|(elapsed, duration)| elapsed < duration)
                })
                .count(),
            report.short_faults.iter().filter(eligible).count(),
        )
    };
    let sparse = report
        .short_faults
        .iter()
        .filter(|f| f["expected_alert"] == false);
    let quiet = sparse
        .clone()
        .filter(|f| {
            ["detection_ms", "recovery_ms"]
                .iter()
                .all(|k| f[*k].is_null())
        })
        .count();
    metrics.insert("short_fault_abstention", ratio(quiet, sparse.count()));
    json!({"metrics": metrics, "detection_ms":report.detection_ms, "recovery_ms":report.recovery_ms,
        "short_faults":report.short_faults, "short_fault_detection":coverage("detection_ms"),
        "short_fault_recovery":coverage("recovery_ms")})
}

pub fn run(out: Option<PathBuf>, apple: bool, android: bool) -> Result<(), String> {
    let root = util::workspace_root();
    let out = out.unwrap_or_else(|| {
        root.join("target/agent/ruler")
            .join(format!("insight-{}", util::compact(SystemTime::now())))
    });
    // Never pick up a previous run's report if compilation or a test fails.
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::create_dir(&out).map_err(|e| format!("create {}: {e}", out.display()))?;
    let out = out.canonicalize().map_err(|e| e.to_string())?;
    let replay = out.join("replay.json");
    let sites = out.join("sites.json");
    let mut suites = BTreeMap::new();
    let mut run = |name, cmd: &mut Command| {
        let result = cmd.status();
        if let Err(e) = &result {
            eprintln!("start {name}: {e}");
        }
        suites.insert(name, result.is_ok_and(|s| s.success()));
    };
    let cargo = || {
        let mut c = Command::new("cargo");
        c.current_dir(&root)
            .args(["test", "--locked", "-p", "rivulet-engine"]);
        c
    };
    run(
        "engine",
        cargo().env("RIVULET_INSIGHT_OUTPUT", &out).args([
            "--test",
            "insight_findings",
            "--test",
            "insight",
            "--test",
            "timing",
            "--test",
            "quic_unreachable",
            "--test",
            "telemetry",
            "--test",
            "transfer",
            "--no-fail-fast",
        ]),
    );
    run(
        "invariants",
        cargo().args([
            "--lib",
            "--",
            "insight::",
            "icons::",
            "timeline::tests::",
            "upgrade::tests::",
            "telemetry::tests::",
            "transfer::tests::",
            "report::tests::",
        ]),
    );
    if apple {
        run(
            "apple",
            Command::new("swift")
                .current_dir(root.join("apps/macos"))
                .env("RIVULET_INSIGHT_REPLAY", &replay)
                .env("RIVULET_INSIGHT_ACK", out.join("apple.ok"))
                .args([
                    "test",
                    "-j",
                    "4",
                    "--filter",
                    "Insight.*Tests|SiteIconsTests|HomeLayersTests|HomeDataTests|Traffic.*Tests|ConnectionListTests|PageModelTests|FlowRowTests|FlowMergeTests",
                ]),
        );
    }
    if android {
        run(
            "android",
            Command::new("./gradlew")
                .current_dir(root.join("apps/android"))
                .env("RIVULET_INSIGHT_REPLAY", &replay)
                .env("RIVULET_INSIGHT_ACK", out.join("android.ok"))
                .args([
                    "--max-workers=3",
                    ":app:testDebugUnitTest",
                    "--tests",
                    "*Insight*Test",
                    "--tests",
                    "*LinkInvestigationTest",
                    "--tests",
                    "*ProblemsTest",
                    "--tests",
                    "*SubjectReportTest",
                    "--tests",
                    "*HomeLayersTest",
                    "--tests",
                    "*FlowsTest",
                    "--tests",
                    "*SiteIcon*Test",
                    "--tests",
                    "*ConnectionsTest",
                ]),
        );
    }
    // A successful filtered test command does not prove that the replay
    // test ran. Require an acknowledgment from inside each requested test.
    for name in ["apple", "android"] {
        if let Some(ok) = suites.get_mut(name) {
            *ok &= out.join(format!("{name}.ok")).is_file();
        }
    }
    let measured =
        fs::read(out.join("quality.json")).map_err(|e| format!("quality report missing: {e}"))?;
    let report: Report = serde_json::from_slice(&measured).map_err(|e| e.to_string())?;
    let mut result = summarize(&report);
    // Independently labelled positives in the host replay. No live network
    // request is needed to measure decoding, display and cold-cache reuse.
    let expected = report
        .checks
        .iter()
        .filter(|c| c.metric == "icon_source")
        .filter_map(|c| c.expected.as_str())
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    for name in ["apple", "android"] {
        if let Some(ok) = suites.get_mut(name) {
            let counts = fs::read(out.join(format!("{name}.icons")))
                .ok()
                .and_then(|bytes| serde_json::from_slice::<[usize; 2]>(&bytes).ok())
                .unwrap_or_default();
            result["metrics"][format!("{name}_fixture_images")] = ratio(counts[0], expected);
            result["metrics"][format!("{name}_fixture_cache_hits")] = ratio(counts[1], expected);
            *ok &= expected > 0 && counts == [expected; 2];
        }
    }
    let passed = suites.values().all(|&passed| passed)
        && replay.is_file()
        && sites.is_file()
        && report.labels.iter().all(|l| l.observed == l.expected)
        && report.checks.iter().all(|c| c.expected == c.observed)
        && result["metrics"]
            .as_object()
            .unwrap()
            .values()
            .all(|v| v["total"] != 0)
        && ["short_fault_detection", "short_fault_recovery"]
            .iter()
            .all(|field| result[*field]["rate"] == 1.0)
        && result["metrics"]["short_fault_abstention"]["rate"] == 1.0
        && report.detection_ms.is_some()
        && report.recovery_ms.is_some();
    result["suites"] = json!(suites);
    result["passed"] = json!(passed);
    let text = serde_json::to_string_pretty(&result).unwrap();
    fs::write(out.join("summary.json"), &text).map_err(|e| e.to_string())?;
    println!("{text}\n{}", out.display());
    if !passed {
        return Err("network insight quality checks failed".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_alert_is_a_miss_and_low_volume_is_a_separate_control() {
        let report: Report = serde_json::from_value(json!({
            "labels":[], "checks":[],
            "short_faults":[
                {"expected_alert":true,"duration_ms":30000,"detection_ms":6000,"recovery_ms":9000},
                {"expected_alert":true,"duration_ms":30000,"detection_ms":300000,"recovery_ms":1470000},
                {"expected_alert":false,"duration_ms":30000,"detection_ms":null,"recovery_ms":null},
                {"expected_alert":false,"duration_ms":30000,"detection_ms":600000,"recovery_ms":null},
            ]
        })).unwrap();
        let measured = summarize(&report);
        assert_eq!(measured["short_fault_detection"], ratio(1, 2));
        assert_eq!(measured["short_fault_recovery"], ratio(1, 2));
        assert_eq!(measured["metrics"]["short_fault_abstention"], ratio(1, 2));
    }

    #[test]
    fn an_extra_label_raises_coverage_but_lowers_precision() {
        let report: Report = serde_json::from_value(json!({
            "labels":[{"expected":"a","observed":"a"},{"expected":null,"observed":"b"}],
            "checks":[{"metric":"negative","expected":0,"observed":1}]
        }))
        .unwrap();
        let metrics = &summarize(&report)["metrics"];
        assert_eq!(metrics["domain_coverage"], ratio(2, 2));
        assert_eq!(metrics["domain_precision"], ratio(1, 2));
        assert_eq!(metrics["false_alarms"], ratio(1, 1));
        assert_eq!(metrics["correct_cause"]["rate"], Value::Null);
    }
}
