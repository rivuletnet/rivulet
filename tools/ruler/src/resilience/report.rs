//! Result files and the summary of the resilience suite.

use super::{
    analysis::{self, AbsDifference, AbsJudgement, METRICS, Marks},
    scenario::{Access, Profile},
};
use crate::{adapter::Program, fingerprint::Fingerprint, stats::Summary};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt::Write as _};

/// Version of the result layout.
pub const SCHEMA_VERSION: u32 = 1;

/// One trial: one scenario, one repetition, one slot.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Trial {
    /// Scenario id.
    pub scenario: String,
    /// Repetition, from 1.
    pub rep: u32,
    /// Slot: `<client>[.aa]/<access>`.
    pub slot: String,
    /// Client kind.
    pub client: String,
    /// Access.
    pub access: Access,
    /// Whether the trial counts: the setup worked and the baseline was clean.
    pub ok: bool,
    /// Why it does not count.
    pub error: Option<String>,
    /// The timeline.
    pub marks: Marks,
    /// Metric values (see [`analysis::trial_metrics`]).
    pub metrics: BTreeMap<String, f64>,
    /// The probe's raw records, relative to the run directory.
    pub raw: String,
    /// Seconds the client took to become ready.
    pub ready_s: f64,
    /// Left out because background load disturbed its repetition; a
    /// resumed run repeats it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disturbed: bool,
}

impl Trial {
    /// Key used to resume.
    pub fn key(&self) -> (String, u32, String) {
        (self.scenario.clone(), self.rep, self.slot.clone())
    }
}

/// One metric of one scenario and access, across slots.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Row {
    /// Scenario id.
    pub scenario: String,
    /// Access.
    pub access: Access,
    /// Metric key.
    pub metric: String,
    /// Per slot client name (without the access).
    pub slots: BTreeMap<String, Summary>,
    /// The A/A difference, if there was an A/A pair.
    pub aa: Option<AbsDifference>,
    /// The comparison of the first client (b) against each other client (a),
    /// keyed by the other client's name.
    pub judgements: BTreeMap<String, AbsJudgement>,
}

/// The whole result file.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Results {
    /// Layout version.
    pub schema_version: u32,
    /// When the run started.
    pub started_at: String,
    /// Seconds the run took (this invocation, for resumed runs).
    pub duration_s: f64,
    /// The profile.
    pub profile: Profile,
    /// The environment.
    pub fingerprint: Fingerprint,
    /// Programs under test and the node, by name.
    pub programs: BTreeMap<String, Program>,
    /// Clients in order; the first is compared against the others.
    pub clients: Vec<String>,
    /// Accesses measured.
    pub accesses: Vec<Access>,
    /// Configuration differences that cannot be aligned.
    pub differences: Vec<String>,
    /// Every trial.
    pub trials: Vec<Trial>,
    /// Aggregated rows.
    pub rows: Vec<Row>,
    /// The lock, the quiet check and the background during each repetition.
    #[serde(default)]
    pub guard: Option<crate::guard::GuardRecord>,
}

/// Aggregates the trials: per scenario, access and metric.
pub fn aggregate(
    profile: &Profile,
    clients: &[String],
    accesses: &[Access],
    trials: &[Trial],
) -> Vec<Row> {
    let mut rows = Vec::new();
    let first = clients.first().cloned().unwrap_or_default();
    let aa_name = format!("{first}.aa");
    for scenario in &profile.scenarios {
        for &access in accesses {
            for metric in METRICS {
                let values = |client: &str| -> Vec<f64> {
                    let mut t: Vec<&Trial> = trials
                        .iter()
                        .filter(|t| {
                            t.ok && t.scenario == scenario.id
                                && t.access == access
                                && t.client == client
                        })
                        .collect();
                    t.sort_by_key(|t| t.rep);
                    t.iter()
                        .filter_map(|t| t.metrics.get(metric.key).copied())
                        .filter(|v| v.is_finite())
                        .collect()
                };
                let mut slots = BTreeMap::new();
                for client in clients.iter().chain(std::iter::once(&aa_name)) {
                    let v = values(client);
                    if !v.is_empty() {
                        slots.insert(client.clone(), crate::stats::summarize(&v));
                    }
                }
                if slots.is_empty() {
                    continue;
                }
                let base = values(&first);
                let aa_values = values(&aa_name);
                let statistic = if metric.mean {
                    analysis::mean
                } else {
                    crate::stats::median
                };
                let aa = (!aa_values.is_empty() && !base.is_empty())
                    .then(|| analysis::abs_difference_by(&base, &aa_values, statistic));
                let threshold = analysis::abs_noise(aa.as_ref(), metric.floor);
                let mut judgements = BTreeMap::new();
                for other in clients.iter().skip(1) {
                    let a = values(other);
                    judgements.insert(
                        other.clone(),
                        analysis::abs_judge_by(&a, &base, metric.better, threshold, statistic),
                    );
                }
                rows.push(Row {
                    scenario: scenario.id.clone(),
                    access,
                    metric: metric.key.into(),
                    slots,
                    aa,
                    judgements,
                });
            }
        }
    }
    rows
}

fn fmt(value: f64) -> String {
    if !value.is_finite() {
        "-".into()
    } else if value.abs() >= 100.0 || value.fract() == 0.0 {
        format!("{value:.0}")
    } else {
        format!("{value:.1}")
    }
}

/// The summary: one line per scenario and access, every metric as
/// `first/other verdict`, where the verdict is about the first client.
pub fn summary(results: &Results, out: &str) -> String {
    let mut s = String::new();
    let first = results.clients.first().cloned().unwrap_or_default();
    let others: Vec<&String> = results.clients.iter().skip(1).collect();
    let version = |name: &str| {
        results
            .programs
            .get(name)
            .map(|p| {
                let git = p
                    .build
                    .get("git")
                    .map(|g| format!(" ({g})"))
                    .unwrap_or_default();
                format!("{}{git}", p.version)
            })
            .unwrap_or_default()
    };
    let _ = writeln!(
        s,
        "resilience {} x{}  {}",
        results.profile.name,
        results.profile.reps,
        results
            .clients
            .iter()
            .map(|c| format!("{c} {}", version(c)))
            .collect::<Vec<_>>()
            .join(" | ")
    );
    if let Some(guard) = &results.guard {
        s.push_str(&guard.summary("repetitions"));
    }
    let _ = writeln!(
        s,
        "node: sing-box naive inbound {}; values are medians, {first}/{}; mark = {first}: + better, - worse, = within noise (A/A), ? too few",
        version("node"),
        others
            .iter()
            .map(|o| o.as_str())
            .collect::<Vec<_>>()
            .join("/")
    );
    let mut header = format!("{:<22}", "scenario/access");
    for m in METRICS {
        let _ = write!(header, " {:>17}", m.label);
    }
    let _ = writeln!(s, "{header}");
    for scenario in &results.profile.scenarios {
        for &access in &results.accesses {
            let mut line = format!("{:<22}", format!("{}/{}", scenario.id, access.name()));
            let mut any = false;
            for m in METRICS {
                let row = results
                    .rows
                    .iter()
                    .find(|r| r.scenario == scenario.id && r.access == access && r.metric == m.key);
                let cell = match row {
                    Some(row) => {
                        any = true;
                        let value = |c: &str| {
                            row.slots.get(c).map_or(f64::NAN, |x| {
                                if m.mean {
                                    analysis::mean(&x.values)
                                } else {
                                    x.median
                                }
                            })
                        };
                        let mut cell = fmt(value(&first));
                        for o in &others {
                            let _ = write!(cell, "/{}", fmt(value(o)));
                        }
                        let marks: String = others
                            .iter()
                            .map(|o| {
                                row.judgements
                                    .get(*o)
                                    .map_or("?", |j| analysis::mark(j.verdict))
                            })
                            .collect();
                        format!("{cell} {marks}")
                    }
                    None => "-".into(),
                };
                let _ = write!(line, " {cell:>17}");
            }
            if any {
                let _ = writeln!(s, "{line}");
            }
        }
    }
    let not_recovered: Vec<String> = results
        .trials
        .iter()
        .filter(|t| t.ok && t.metrics.get("recovered") == Some(&0.0))
        .map(|t| format!("{}#{} {}", t.scenario, t.rep, t.slot))
        .collect();
    if !not_recovered.is_empty() {
        let _ = writeln!(
            s,
            "never recovered within the window ({}): {}",
            not_recovered.len(),
            not_recovered.join(", ")
        );
    }
    let voided: Vec<String> = results
        .trials
        .iter()
        .filter(|t| !t.ok)
        .map(|t| {
            format!(
                "{}#{} {}: {}",
                t.scenario,
                t.rep,
                t.slot,
                t.error.as_deref().unwrap_or("?")
            )
        })
        .collect();
    if !voided.is_empty() {
        let _ = writeln!(s, "voided trials ({}):", voided.len());
        for v in voided.iter().take(10) {
            let _ = writeln!(s, "  {v}");
        }
    }
    let _ = writeln!(s, "not aligned:");
    for d in &results.differences {
        let _ = writeln!(s, "  {d}");
    }
    let _ = writeln!(
        s,
        "full results: {out}/results.json, raw probe records in {out}/raw/"
    );
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trial(client: &str, rep: u32, recovery: f64) -> Trial {
        Trial {
            scenario: "node-restart".into(),
            rep,
            slot: format!("{client}/socks"),
            client: client.into(),
            access: Access::Socks,
            ok: true,
            error: None,
            marks: Marks::default(),
            metrics: BTreeMap::from([
                ("recovery_ms".to_owned(), recovery),
                ("failed_after".to_owned(), 0.0),
                ("recovered".to_owned(), 1.0),
            ]),
            raw: String::new(),
            ready_s: 0.1,
            disturbed: false,
        }
    }

    #[test]
    fn aggregate_and_summarize() {
        let profile = Profile::resolve("quick", None, &["node-restart".into()]).unwrap();
        let clients = vec!["rivulet".to_owned(), "sing-box".to_owned()];
        let mut trials = Vec::new();
        for rep in 1..=3 {
            trials.push(trial("rivulet", rep, 100.0 + f64::from(rep)));
            trials.push(trial("rivulet.aa", rep, 110.0 - f64::from(rep)));
            trials.push(trial("sing-box", rep, 3000.0 + f64::from(rep)));
        }
        let rows = aggregate(&profile, &clients, &[Access::Socks], &trials);
        let recovery = rows.iter().find(|r| r.metric == "recovery_ms").unwrap();
        assert_eq!(
            recovery.judgements["sing-box"].verdict,
            crate::stats::Verdict::Better
        );
        let failed = rows.iter().find(|r| r.metric == "failed_after").unwrap();
        assert_eq!(
            failed.judgements["sing-box"].verdict,
            crate::stats::Verdict::WithinNoise
        );
        let results = Results {
            schema_version: SCHEMA_VERSION,
            started_at: String::new(),
            duration_s: 0.0,
            profile,
            fingerprint: Fingerprint::default(),
            programs: BTreeMap::new(),
            clients,
            accesses: vec![Access::Socks],
            differences: vec!["x".into()],
            trials,
            rows,
            guard: None,
        };
        let text = summary(&results, "out");
        assert!(text.contains("node-restart/socks"), "{text}");
        assert!(text.contains("102/3002 +"), "{text}");
        assert!(text.lines().count() < 20, "{text}");
    }
}
