//! Metrics of one trial from the probe's records, and the verdicts across
//! repetitions.
//!
//! Most metrics are small counts or times that are often zero, so unlike the
//! performance suites the comparison uses the **absolute** difference of
//! medians (`median(b) - median(a)`), with a percentile bootstrap interval.
//! The noise is the largest absolute difference the A/A pair's interval
//! allows, never below the metric's floor (the smallest difference worth
//! reporting). A difference is "better" or "worse" only if its interval
//! excludes zero and it exceeds the noise.

use crate::{
    probe::Record,
    rng::SplitMix64,
    stats::{self, Better, Verdict, percentile},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The moments of a trial, on `CLOCK_MONOTONIC`.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Marks {
    /// The probe started.
    pub probe_ns: u64,
    /// The fault started.
    pub fault_ns: u64,
    /// The network was usable again.
    pub restore_ns: u64,
    /// The probe was told to stop.
    pub end_ns: u64,
}

/// A metric of the resilience suite.
#[derive(Clone, Copy, Debug)]
pub struct Metric {
    /// Key in results.
    pub key: &'static str,
    /// Column label.
    pub label: &'static str,
    /// Which way is good.
    pub better: Better,
    /// Smallest absolute difference ever reported as a change.
    pub floor: f64,
    /// Compared by the mean rather than the median (a share of trials).
    pub mean: bool,
}

/// A trial whose recovery took longer than this counts as slow.
pub const SLOW_MS: f64 = 1000.0;

/// The metrics, in summary order.
pub const METRICS: [Metric; 8] = [
    Metric {
        key: "recovery_ms",
        label: "recovery ms",
        better: Better::Lower,
        floor: 250.0,
        mean: false,
    },
    Metric {
        key: "failed_during",
        label: "fail during",
        better: Better::Lower,
        floor: 2.0,
        mean: false,
    },
    Metric {
        key: "failed_after",
        label: "fail after",
        better: Better::Lower,
        floor: 2.0,
        mean: false,
    },
    Metric {
        key: "gap_ms",
        label: "gap ms",
        better: Better::Lower,
        floor: 200.0,
        mean: false,
    },
    Metric {
        key: "first_request_ms",
        label: "first req ms",
        better: Better::Lower,
        floor: 100.0,
        mean: false,
    },
    Metric {
        key: "long_alive",
        label: "long alive",
        better: Better::Higher,
        floor: 1.0,
        mean: false,
    },
    Metric {
        key: "p99_during_ms",
        label: "p99 during ms",
        better: Better::Lower,
        floor: 100.0,
        mean: false,
    },
    Metric {
        key: "slow",
        label: "slow share",
        better: Better::Lower,
        floor: 0.2,
        mean: true,
    },
];

fn ms(ns: u64) -> f64 {
    ns as f64 / 1e6
}

/// Metrics of one trial. `after_s` is the observation window after the
/// restore moment: a probe that never succeeds again recovers after exactly
/// that long (reported as not recovered).
pub fn trial_metrics(records: &[Record], marks: &Marks, after_s: u64) -> BTreeMap<String, f64> {
    struct Fresh {
        start: u64,
        end: u64,
        ok: bool,
    }
    let mut fresh: Vec<Fresh> = records
        .iter()
        .filter_map(|r| match r {
            Record::Request {
                long: None,
                start_ns,
                end_ns,
                ok,
                ..
            } => Some(Fresh {
                start: *start_ns,
                end: *end_ns,
                ok: *ok,
            }),
            _ => None,
        })
        .collect();
    fresh.sort_by_key(|f| f.start);
    let restore = marks.restore_ns;
    let after: Vec<&Fresh> = fresh.iter().filter(|f| f.start >= restore).collect();
    let during: Vec<&Fresh> = fresh
        .iter()
        .filter(|f| f.start >= marks.fault_ns && f.start < restore)
        .collect();
    let baseline: Vec<&Fresh> = fresh.iter().filter(|f| f.start < marks.fault_ns).collect();
    let mut out = BTreeMap::new();
    let recovered = after.iter().filter(|f| f.ok).map(|f| f.end).min();
    out.insert(
        "recovery_ms".into(),
        recovered.map_or(after_s as f64 * 1000.0, |end| {
            ms(end.saturating_sub(restore))
        }),
    );
    out.insert("recovered".into(), f64::from(u8::from(recovered.is_some())));
    let slow = recovered.is_none_or(|end| ms(end.saturating_sub(restore)) > SLOW_MS);
    out.insert("slow".into(), f64::from(u8::from(slow)));
    out.insert(
        "failed_during".into(),
        during.iter().filter(|f| !f.ok).count() as f64,
    );
    out.insert(
        "failed_after".into(),
        after.iter().filter(|f| !f.ok).count() as f64,
    );
    // The longest time without a new connection completing a request,
    // from the last success before the fault to the end.
    let successes: Vec<u64> = {
        let mut ends: Vec<u64> = fresh.iter().filter(|f| f.ok).map(|f| f.end).collect();
        ends.sort_unstable();
        ends
    };
    let from = successes
        .iter()
        .copied()
        .filter(|&e| e < marks.fault_ns)
        .max()
        .unwrap_or(marks.fault_ns);
    let mut gap = 0;
    let mut last = from;
    for &end in successes.iter().filter(|&&e| e >= marks.fault_ns) {
        gap = gap.max(end.saturating_sub(last));
        last = end;
    }
    if marks.end_ns > last {
        gap = gap.max(marks.end_ns - last);
    }
    out.insert("gap_ms".into(), ms(gap));
    out.insert(
        "first_request_ms".into(),
        after
            .first()
            .map_or(f64::NAN, |f| ms(f.end.saturating_sub(f.start))),
    );
    let durations: Vec<f64> = during
        .iter()
        .map(|f| ms(f.end.saturating_sub(f.start)))
        .collect();
    out.insert("p99_during_ms".into(), percentile(&durations, 0.99));
    out.insert("requests".into(), fresh.len() as f64);
    out.insert("baseline_requests".into(), baseline.len() as f64);
    out.insert(
        "baseline_failed".into(),
        baseline.iter().filter(|f| !f.ok).count() as f64,
    );
    // A keep-alive connection survived if it is still open at the end and
    // completed a round trip that started after the restore moment.
    let mut alive = 0;
    let mut longs = 0;
    for r in records {
        if let Record::Long { index, open, .. } = r {
            longs += 1;
            let later = records.iter().any(|q| {
                matches!(q, Record::Request { long: Some(i), ok: true, start_ns, .. }
                    if i == index && *start_ns >= restore)
            });
            if *open && later {
                alive += 1;
            }
        }
    }
    out.insert("long_alive".into(), f64::from(alive));
    out.insert("long_total".into(), f64::from(longs));
    // Undefined values (no request in a window) are left out: JSON has no NaN.
    out.retain(|_, v| v.is_finite());
    out
}

/// Absolute difference of medians, `b - a`, with a 95 % bootstrap interval.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct AbsDifference {
    /// `median(b) - median(a)`.
    #[serde(with = "stats::nullable")]
    pub point: f64,
    /// Lower end.
    #[serde(with = "stats::nullable")]
    pub low: f64,
    /// Upper end.
    #[serde(with = "stats::nullable")]
    pub high: f64,
}

/// Mean of `values`; `NaN` when empty.
pub fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

/// Bootstrap interval of the absolute difference of medians.
#[cfg(test)]
pub fn abs_difference(a: &[f64], b: &[f64]) -> AbsDifference {
    abs_difference_by(a, b, stats::median)
}

/// Bootstrap interval of the absolute difference of `statistic`.
pub fn abs_difference_by(a: &[f64], b: &[f64], statistic: fn(&[f64]) -> f64) -> AbsDifference {
    let mut rng = SplitMix64::new(0x7265_7369_6c69_656e);
    let mut estimates = Vec::with_capacity(stats::RESAMPLES);
    if !a.is_empty() && !b.is_empty() {
        let (mut sa, mut sb) = (Vec::new(), Vec::new());
        for _ in 0..stats::RESAMPLES {
            sa.clear();
            sb.clear();
            sa.extend((0..a.len()).map(|_| a[rng.below(a.len())]));
            sb.extend((0..b.len()).map(|_| b[rng.below(b.len())]));
            estimates.push(statistic(&sb) - statistic(&sa));
        }
    }
    estimates.retain(|v| v.is_finite());
    let (low, high) = if estimates.is_empty() {
        (f64::NAN, f64::NAN)
    } else {
        (percentile(&estimates, 0.025), percentile(&estimates, 0.975))
    };
    AbsDifference {
        point: statistic(b) - statistic(a),
        low,
        high,
    }
}

/// A judged comparison of `b` against `a`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct AbsJudgement {
    /// The difference.
    pub difference: AbsDifference,
    /// The noise threshold applied.
    pub threshold: f64,
    /// The conclusion.
    pub verdict: Verdict,
}

/// The noise an A/A difference implies, at least `floor`.
pub fn abs_noise(aa: Option<&AbsDifference>, floor: f64) -> f64 {
    aa.map(|d| d.low.abs().max(d.high.abs()))
        .filter(|v| v.is_finite())
        .map_or(floor, |v| v.max(floor))
}

/// Judges `b` against `a` by the difference of medians.
#[cfg(test)]
pub fn abs_judge(a: &[f64], b: &[f64], better: Better, threshold: f64) -> AbsJudgement {
    abs_judge_by(a, b, better, threshold, stats::median)
}

/// Judges `b` against `a` by the difference of `statistic`.
pub fn abs_judge_by(
    a: &[f64],
    b: &[f64],
    better: Better,
    threshold: f64,
    statistic: fn(&[f64]) -> f64,
) -> AbsJudgement {
    let a: Vec<f64> = a.iter().copied().filter(|v| v.is_finite()).collect();
    let b: Vec<f64> = b.iter().copied().filter(|v| v.is_finite()).collect();
    let difference = abs_difference_by(&a, &b, statistic);
    let verdict = if a.len() < stats::MIN_SAMPLES || b.len() < stats::MIN_SAMPLES {
        Verdict::Insufficient
    } else if (difference.low > 0.0 || difference.high < 0.0) && difference.point.abs() > threshold
    {
        if (difference.point < 0.0) == (better == Better::Lower) {
            Verdict::Better
        } else {
            Verdict::Worse
        }
    } else {
        Verdict::WithinNoise
    };
    AbsJudgement {
        difference,
        threshold,
        verdict,
    }
}

/// Short mark for a verdict in the summary table: `+` better, `-` worse,
/// `=` within noise, `?` too few values.
pub fn mark(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::Better => "+",
        Verdict::Worse => "-",
        Verdict::WithinNoise => "=",
        Verdict::Insufficient => "?",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(long: Option<u32>, start: u64, end: u64, ok: bool) -> Record {
        Record::Request {
            long,
            seq: 0,
            start_ns: start * 1_000_000,
            end_ns: end * 1_000_000,
            wall_ms: 0,
            ok,
            error: None,
            bytes: 0,
        }
    }

    #[test]
    fn metrics_of_a_trial() {
        let marks = Marks {
            probe_ns: 0,
            fault_ns: 1000 * 1_000_000,
            restore_ns: 2000 * 1_000_000,
            end_ns: 5000 * 1_000_000,
        };
        let records = vec![
            req(None, 100, 105, true),
            req(None, 900, 950, false),
            req(None, 1100, 1500, false),
            req(None, 1200, 6200, false),
            req(None, 2000, 2700, false),
            req(None, 2100, 2400, true),
            req(None, 2200, 2210, true),
            req(Some(0), 2500, 2510, true),
            req(Some(1), 1500, 1600, true),
            Record::Long {
                index: 0,
                open: true,
                pending_since_ns: None,
                ok_rounds: 5,
            },
            Record::Long {
                index: 1,
                open: true,
                pending_since_ns: Some(3000),
                ok_rounds: 2,
            },
        ];
        let m = trial_metrics(&records, &marks, 30);
        assert_eq!(m["recovery_ms"], 210.0);
        assert_eq!(m["recovered"], 1.0);
        assert_eq!(m["slow"], 0.0);
        assert_eq!(m["failed_during"], 2.0);
        assert_eq!(m["failed_after"], 1.0);
        assert_eq!(m["first_request_ms"], 700.0);
        // Successes end at 105, 2210 and 2400; then nothing until 5000.
        assert_eq!(m["gap_ms"], 2600.0);
        assert_eq!(m["p99_during_ms"], 5000.0);
        assert_eq!(m["baseline_failed"], 1.0);
        assert_eq!(m["long_alive"], 1.0);
        assert_eq!(m["long_total"], 2.0);
        // Never recovering counts as the whole window.
        let m = trial_metrics(&records[..5], &marks, 30);
        assert_eq!(m["recovery_ms"], 30_000.0);
        assert_eq!(m["recovered"], 0.0);
        assert_eq!(m["slow"], 1.0);
    }

    #[test]
    fn absolute_verdicts() {
        let zeros = [0.0; 5];
        let many = [40.0, 50.0, 45.0, 55.0, 50.0];
        assert_eq!(
            abs_judge(&many, &zeros, Better::Lower, 2.0).verdict,
            Verdict::Better
        );
        assert_eq!(
            abs_judge(&zeros, &many, Better::Lower, 2.0).verdict,
            Verdict::Worse
        );
        assert_eq!(
            abs_judge(&zeros, &zeros, Better::Lower, 2.0).verdict,
            Verdict::WithinNoise
        );
        assert_eq!(
            abs_judge(&[0.0, 1.0, 0.0], &[1.0, 1.0, 2.0], Better::Lower, 2.0).verdict,
            Verdict::WithinNoise
        );
        assert_eq!(
            abs_judge(&[1.0, 2.0], &[5.0, 6.0], Better::Lower, 2.0).verdict,
            Verdict::Insufficient
        );
        // A share of slow trials compares by the mean.
        let fast = [0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let slow = [1.0, 1.0, 1.0, 0.0, 1.0, 1.0, 1.0, 1.0, 0.0, 1.0];
        let j = abs_judge_by(&slow, &fast, Better::Lower, 0.2, mean);
        assert!((j.difference.point + 0.6).abs() < 1e-9, "{j:?}");
        assert_eq!(j.verdict, Verdict::Better);
        let aa = abs_difference(&[100.0, 120.0, 110.0], &[150.0, 90.0, 130.0]);
        assert!(abs_noise(Some(&aa), 10.0) >= 10.0);
        assert_eq!(abs_noise(None, 10.0), 10.0);
    }
}
