//! Statistics: medians, bootstrap confidence intervals and verdicts.
//!
//! Method (see the ruler brief's execution record):
//! - Each client gets one value per round; the point estimate is the median.
//! - Uncertainty comes from a percentile bootstrap: resample each group with
//!   replacement, recompute the statistic, take the 2.5 % and 97.5 % quantiles.
//! - Two groups are compared by the relative difference of medians,
//!   `median(b) / median(a) - 1`, with its own bootstrap interval.
//! - The noise of a run is the largest relative difference its A/A pair (two
//!   processes of the same program) still allows: `max(|low|, |high|)` of the
//!   A/A interval, at least [`NOISE_FLOOR`].
//! - A difference is "better" or "worse" only if its interval excludes zero and
//!   its point estimate exceeds the noise; otherwise it is "within noise".
//! - Within one run, where every round measures each client in turn, the
//!   comparison is paired by round: the median of the per-round ratios
//!   `b_r / a_r - 1`, bootstrapped over rounds. A round that is slow for
//!   everyone then cancels out instead of widening the interval. The noise
//!   is the same statistic for the A/A pair. Both the paired and the
//!   unpaired comparison are made and the more conservative one stands
//!   ([`conservative`]): on a quiet machine pairing does not narrow the
//!   noise, it only guards against rounds that are slow for everyone.

use crate::rng::SplitMix64;
use serde::{Deserialize, Serialize};

/// Bootstrap resamples per interval.
pub const RESAMPLES: usize = 2000;
/// Smallest relative difference ever reported as a change.
pub const NOISE_FLOOR: f64 = 0.01;
/// Fewest values per group for a verdict.
pub const MIN_SAMPLES: usize = 3;
/// Fixed seed: the same samples always produce the same intervals.
const SEED: u64 = 0x5275_6c65_7253_7461;

/// Serde helpers that write non-finite numbers as `null` and read `null` back as `NaN`.
pub mod nullable {
    use serde::{Deserialize, Deserializer, Serializer};

    /// Serializes `NaN` and infinities as `null`.
    pub fn serialize<S: Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
        if value.is_finite() {
            serializer.serialize_f64(*value)
        } else {
            serializer.serialize_none()
        }
    }

    /// Deserializes `null` as `NaN`.
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
        Ok(Option::<f64>::deserialize(deserializer)?.unwrap_or(f64::NAN))
    }
}

/// Whether smaller or larger values are better.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Better {
    /// Smaller is better (time, CPU, memory).
    Lower,
    /// Larger is better (throughput).
    Higher,
}

/// Median of `values`; `NaN` when empty.
pub fn median(values: &[f64]) -> f64 {
    if values.is_empty() {
        return f64::NAN;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        sorted[mid]
    } else {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    }
}

/// Nearest-rank percentile of `values` (`fraction` in 0..=1); `NaN` when empty.
pub fn percentile(values: &[f64], fraction: f64) -> f64 {
    if values.is_empty() {
        return f64::NAN;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let rank = (sorted.len() as f64 * fraction).ceil() as usize;
    sorted[rank.saturating_sub(1).min(sorted.len() - 1)]
}

fn resample(rng: &mut SplitMix64, values: &[f64], into: &mut Vec<f64>) {
    into.clear();
    into.extend((0..values.len()).map(|_| values[rng.below(values.len())]));
}

fn interval(mut estimates: Vec<f64>) -> (f64, f64) {
    estimates.retain(|v| v.is_finite());
    if estimates.is_empty() {
        return (f64::NAN, f64::NAN);
    }
    (percentile(&estimates, 0.025), percentile(&estimates, 0.975))
}

/// A group of values summarized.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Summary {
    /// Number of values.
    pub n: usize,
    /// Median.
    #[serde(with = "nullable")]
    pub median: f64,
    /// Lower end of the 95 % bootstrap interval of the median.
    #[serde(with = "nullable")]
    pub low: f64,
    /// Upper end of the 95 % bootstrap interval of the median.
    #[serde(with = "nullable")]
    pub high: f64,
    /// The values, in round order.
    pub values: Vec<f64>,
    /// The round of each value, where the values come from rounds.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rounds: Vec<u32>,
}

impl Summary {
    /// Values of `self` and `other` from the same rounds, `(self, other)`.
    pub fn pairs(&self, other: &Summary) -> Vec<(f64, f64)> {
        if self.rounds.len() != self.values.len() || other.rounds.len() != other.values.len() {
            return Vec::new();
        }
        self.rounds
            .iter()
            .zip(&self.values)
            .filter_map(|(r, a)| {
                let i = other.rounds.iter().position(|x| x == r)?;
                Some((*a, other.values[i]))
            })
            .collect()
    }
}

/// Summarizes `values` with a bootstrap interval of the median.
pub fn summarize(values: &[f64]) -> Summary {
    let mut rng = SplitMix64::new(SEED);
    let mut scratch = Vec::with_capacity(values.len());
    let estimates = if values.is_empty() {
        Vec::new()
    } else {
        (0..RESAMPLES)
            .map(|_| {
                resample(&mut rng, values, &mut scratch);
                median(&scratch)
            })
            .collect()
    };
    let (low, high) = interval(estimates);
    Summary {
        n: values.len(),
        median: median(values),
        low,
        high,
        values: values.to_vec(),
        rounds: Vec::new(),
    }
}

/// [`summarize`], remembering the round of each value.
pub fn summarize_rounds(values: &[(u32, f64)]) -> Summary {
    let only: Vec<f64> = values.iter().map(|v| v.1).collect();
    Summary {
        rounds: values.iter().map(|v| v.0).collect(),
        ..summarize(&only)
    }
}

/// Relative difference of `b` against `a`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct Difference {
    /// `median(b) / median(a) - 1`.
    #[serde(with = "nullable")]
    pub point: f64,
    /// Lower end of the 95 % bootstrap interval.
    #[serde(with = "nullable")]
    pub low: f64,
    /// Upper end of the 95 % bootstrap interval.
    #[serde(with = "nullable")]
    pub high: f64,
}

/// Bootstrap interval of the relative difference of medians, `b` against `a`.
pub fn difference(a: &[f64], b: &[f64]) -> Difference {
    let mut rng = SplitMix64::new(SEED ^ 1);
    let (mut sa, mut sb) = (Vec::new(), Vec::new());
    let mut estimates = Vec::with_capacity(RESAMPLES);
    if !a.is_empty() && !b.is_empty() {
        for _ in 0..RESAMPLES {
            resample(&mut rng, a, &mut sa);
            resample(&mut rng, b, &mut sb);
            estimates.push(median(&sb) / median(&sa) - 1.0);
        }
    }
    let (low, high) = interval(estimates);
    Difference {
        point: median(b) / median(a) - 1.0,
        low,
        high,
    }
}

/// Relative difference of `b` against `a` from per-round pairs `(a_r, b_r)`:
/// the median of `b_r / a_r - 1`, with a bootstrap interval over the pairs.
pub fn paired_difference(pairs: &[(f64, f64)]) -> Difference {
    let ratios: Vec<f64> = pairs
        .iter()
        .map(|(a, b)| b / a - 1.0)
        .filter(|r| r.is_finite())
        .collect();
    let mut rng = SplitMix64::new(SEED ^ 2);
    let mut scratch = Vec::with_capacity(ratios.len());
    let estimates = if ratios.is_empty() {
        Vec::new()
    } else {
        (0..RESAMPLES)
            .map(|_| {
                resample(&mut rng, &ratios, &mut scratch);
                median(&scratch)
            })
            .collect()
    };
    let (low, high) = interval(estimates);
    Difference {
        point: median(&ratios),
        low,
        high,
    }
}

/// Noise estimate from an A/A pair: the largest relative difference the
/// interval allows, never below [`NOISE_FLOOR`].
pub fn noise(aa: &Difference) -> f64 {
    let bound = aa.low.abs().max(aa.high.abs());
    if bound.is_finite() {
        bound.max(NOISE_FLOOR)
    } else {
        NOISE_FLOOR
    }
}

/// Conclusion about `b` relative to `a`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// `b` is better beyond the noise.
    Better,
    /// `b` is worse beyond the noise.
    Worse,
    /// The difference is not distinguishable from noise.
    WithinNoise,
    /// Too few values to judge.
    Insufficient,
}

impl Verdict {
    /// Short label for tables.
    pub fn label(self) -> &'static str {
        match self {
            Self::Better => "better",
            Self::Worse => "worse",
            Self::WithinNoise => "within noise",
            Self::Insufficient => "n/a",
        }
    }
}

/// A judged comparison.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct Judgement {
    /// The measured difference, `b` against `a`.
    pub difference: Difference,
    /// The noise threshold applied.
    pub threshold: f64,
    /// The conclusion.
    pub verdict: Verdict,
}

/// Judges `b` against `a` for a metric where `better` says which way is good,
/// with `threshold` the noise (use [`noise`]; at least [`NOISE_FLOOR`] applies).
pub fn judge(a: &[f64], b: &[f64], better: Better, threshold: f64) -> Judgement {
    decide(difference(a, b), a.len().min(b.len()), better, threshold)
}

/// Judges `b` against `a` from per-round pairs `(a_r, b_r)`, with
/// `threshold` the paired A/A noise.
pub fn judge_paired(pairs: &[(f64, f64)], better: Better, threshold: f64) -> Judgement {
    decide(paired_difference(pairs), pairs.len(), better, threshold)
}

/// Which comparison decided a [`Decision`].
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DecidedBy {
    /// The per-round pairs.
    Paired,
    /// The two groups' medians.
    Unpaired,
    /// Both gave the same verdict.
    Both,
}

/// The verdict that stands for one comparison within a run.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct Decision {
    /// The conclusion.
    pub verdict: Verdict,
    /// The relative difference shown with it.
    #[serde(with = "nullable")]
    pub point: f64,
    /// Which comparison decided.
    pub decided_by: DecidedBy,
    /// The paired comparison, when enough rounds had both values.
    pub paired: Option<Judgement>,
    /// The comparison of the two groups.
    pub unpaired: Judgement,
}

/// The more conservative of the paired and the unpaired verdict: "within
/// noise" (or too few values) if either says so, "better" or "worse" only
/// if both agree. Without a paired comparison the unpaired one decides.
pub fn conservative(paired: Option<Judgement>, unpaired: Judgement) -> Decision {
    let decision = |j: &Judgement, by| Decision {
        verdict: j.verdict,
        point: j.difference.point,
        decided_by: by,
        paired,
        unpaired,
    };
    let Some(p) = paired else {
        return decision(&unpaired, DecidedBy::Unpaired);
    };
    let rank = |v: Verdict| match v {
        Verdict::Insufficient => 0,
        Verdict::WithinNoise => 1,
        Verdict::Better | Verdict::Worse => 2,
    };
    match rank(p.verdict).cmp(&rank(unpaired.verdict)) {
        std::cmp::Ordering::Less => decision(&p, DecidedBy::Paired),
        std::cmp::Ordering::Greater => decision(&unpaired, DecidedBy::Unpaired),
        std::cmp::Ordering::Equal if p.verdict == unpaired.verdict => {
            decision(&unpaired, DecidedBy::Both)
        }
        // One says better, the other worse: neither stands.
        std::cmp::Ordering::Equal => Decision {
            verdict: Verdict::WithinNoise,
            ..decision(&unpaired, DecidedBy::Both)
        },
    }
}

fn decide(difference: Difference, n: usize, better: Better, threshold: f64) -> Judgement {
    let threshold = threshold.max(NOISE_FLOOR);
    let verdict = if n < MIN_SAMPLES || !difference.point.is_finite() {
        Verdict::Insufficient
    } else {
        let excludes_zero = difference.low > 0.0 || difference.high < 0.0;
        if excludes_zero && difference.point.abs() > threshold {
            let lower = difference.point < 0.0;
            if lower == (better == Better::Lower) {
                Verdict::Better
            } else {
                Verdict::Worse
            }
        } else {
            Verdict::WithinNoise
        }
    };
    Judgement {
        difference,
        threshold,
        verdict,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn normal(seed: u64, n: usize, mean: f64, sd: f64) -> Vec<f64> {
        let mut rng = SplitMix64::new(seed);
        (0..n).map(|_| mean + sd * rng.normal()).collect()
    }

    #[test]
    fn median_and_percentile() {
        assert_eq!(median(&[3.0, 1.0, 2.0]), 2.0);
        assert_eq!(median(&[4.0, 1.0, 2.0, 3.0]), 2.5);
        assert!(median(&[]).is_nan());
        assert_eq!(percentile(&[1.0, 2.0, 3.0, 4.0], 0.5), 2.0);
        assert_eq!(percentile(&[1.0, 2.0, 3.0, 4.0], 0.99), 4.0);
    }

    #[test]
    fn interval_covers_the_median() {
        let values = normal(1, 10, 100.0, 2.0);
        let s = summarize(&values);
        assert!(s.low <= s.median && s.median <= s.high, "{s:?}");
        assert!(s.high - s.low < 5.0, "{s:?}");
    }

    #[test]
    fn identical_distributions_are_within_noise() {
        // Many independent A/A draws: with the noise from a separate A/A pair,
        // identical programs must almost never be called different.
        let mut false_alarms = 0;
        for trial in 0..200 {
            let aa = difference(
                &normal(trial, 10, 100.0, 3.0),
                &normal(trial + 1000, 10, 100.0, 3.0),
            );
            let a = normal(trial + 2000, 10, 100.0, 3.0);
            let b = normal(trial + 3000, 10, 100.0, 3.0);
            if judge(&a, &b, Better::Lower, noise(&aa)).verdict != Verdict::WithinNoise {
                false_alarms += 1;
            }
        }
        assert!(false_alarms <= 4, "{false_alarms} false alarms in 200");
    }

    #[test]
    fn clear_shifts_are_detected_in_the_right_direction() {
        let a = normal(7, 10, 100.0, 2.0);
        let aa = difference(&a, &normal(8, 10, 100.0, 2.0));
        let threshold = noise(&aa);
        assert!(threshold < 0.05, "noise {threshold}");
        let faster = normal(9, 10, 80.0, 2.0);
        let slower = normal(10, 10, 120.0, 2.0);
        assert_eq!(
            judge(&a, &faster, Better::Lower, threshold).verdict,
            Verdict::Better
        );
        assert_eq!(
            judge(&a, &slower, Better::Lower, threshold).verdict,
            Verdict::Worse
        );
        // For throughput, larger is better.
        assert_eq!(
            judge(&a, &faster, Better::Higher, threshold).verdict,
            Verdict::Worse
        );
        assert_eq!(
            judge(&a, &slower, Better::Higher, threshold).verdict,
            Verdict::Better
        );
        let j = judge(&a, &slower, Better::Lower, threshold);
        assert!((j.difference.point - 0.2).abs() < 0.05, "{j:?}");
    }

    #[test]
    fn small_shift_below_noise_is_not_reported() {
        // A consistent 2 % shift with 5 % noise: real, but not beyond the noise.
        let a = normal(11, 10, 100.0, 1.0);
        let b = normal(12, 10, 102.0, 1.0);
        assert_eq!(
            judge(&a, &b, Better::Lower, 0.05).verdict,
            Verdict::WithinNoise
        );
        assert_eq!(judge(&a, &b, Better::Lower, 0.01).verdict, Verdict::Worse);
    }

    #[test]
    fn too_few_samples_get_no_verdict() {
        assert_eq!(
            judge(&[1.0, 2.0], &[5.0, 6.0], Better::Lower, 0.01).verdict,
            Verdict::Insufficient
        );
        assert_eq!(
            judge(&[], &[], Better::Lower, 0.01).verdict,
            Verdict::Insufficient
        );
    }

    #[test]
    fn pairing_cancels_rounds_that_are_slow_for_everyone() {
        // Each round has its own speed (background load); b is 3 % slower
        // than a in every round.
        let mut rng = SplitMix64::new(21);
        let rounds: Vec<f64> = (0..10).map(|_| 100.0 + 20.0 * rng.normal()).collect();
        let jitter = |seed| {
            let mut r = SplitMix64::new(seed);
            move || 1.0 + 0.002 * r.normal()
        };
        let (mut ja, mut jb, mut jc) = (jitter(1), jitter(2), jitter(3));
        let a: Vec<f64> = rounds.iter().map(|r| r * ja()).collect();
        let aa: Vec<f64> = rounds.iter().map(|r| r * jc()).collect();
        let b: Vec<f64> = rounds.iter().map(|r| r * 1.03 * jb()).collect();
        let pairs =
            |x: &[f64], y: &[f64]| x.iter().copied().zip(y.iter().copied()).collect::<Vec<_>>();
        let noise_paired = noise(&paired_difference(&pairs(&a, &aa)));
        let paired = judge_paired(&pairs(&a, &b), Better::Lower, noise_paired);
        assert_eq!(paired.verdict, Verdict::Worse, "{paired:?}");
        assert!((paired.difference.point - 0.03).abs() < 0.005, "{paired:?}");
        // Unpaired, the round-to-round spread hides it.
        let unpaired = judge(&a, &b, Better::Lower, noise(&difference(&a, &aa)));
        assert_eq!(unpaired.verdict, Verdict::WithinNoise, "{unpaired:?}");
    }

    #[test]
    fn identical_programs_paired_are_within_noise() {
        let mut false_alarms = 0;
        for trial in 0..200 {
            let mut rng = SplitMix64::new(trial);
            let rounds: Vec<f64> = (0..10).map(|_| 100.0 + 10.0 * rng.normal()).collect();
            let draw = |seed: u64| {
                let mut r = SplitMix64::new(seed);
                rounds
                    .iter()
                    .map(|x| x * (1.0 + 0.02 * r.normal()))
                    .collect::<Vec<_>>()
            };
            let (a, aa, b) = (draw(trial + 1000), draw(trial + 2000), draw(trial + 3000));
            let zip =
                |x: &[f64], y: &[f64]| x.iter().copied().zip(y.iter().copied()).collect::<Vec<_>>();
            let threshold = noise(&paired_difference(&zip(&a, &aa)));
            if judge_paired(&zip(&a, &b), Better::Lower, threshold).verdict != Verdict::WithinNoise
            {
                false_alarms += 1;
            }
        }
        assert!(false_alarms <= 4, "{false_alarms} false alarms in 200");
    }

    #[test]
    fn the_more_conservative_verdict_stands() {
        let j = |verdict, point| Judgement {
            difference: Difference {
                point,
                low: point - 0.01,
                high: point + 0.01,
            },
            threshold: 0.02,
            verdict,
        };
        let better = j(Verdict::Better, -0.10);
        let noise = j(Verdict::WithinNoise, -0.03);
        let worse = j(Verdict::Worse, 0.05);
        let d = conservative(Some(better), noise);
        assert_eq!(
            (d.verdict, d.decided_by),
            (Verdict::WithinNoise, DecidedBy::Unpaired)
        );
        assert_eq!(d.point, -0.03);
        let d = conservative(Some(noise), better);
        assert_eq!(
            (d.verdict, d.decided_by),
            (Verdict::WithinNoise, DecidedBy::Paired)
        );
        let d = conservative(Some(better), j(Verdict::Better, -0.12));
        assert_eq!(
            (d.verdict, d.decided_by),
            (Verdict::Better, DecidedBy::Both)
        );
        assert_eq!(d.point, -0.12);
        assert_eq!(
            conservative(Some(better), worse).verdict,
            Verdict::WithinNoise
        );
        let d = conservative(None, better);
        assert_eq!(
            (d.verdict, d.decided_by),
            (Verdict::Better, DecidedBy::Unpaired)
        );
        let few = j(Verdict::Insufficient, 0.0);
        assert_eq!(
            conservative(Some(few), better).verdict,
            Verdict::Insufficient
        );
    }

    #[test]
    fn noise_has_a_floor() {
        let d = Difference {
            point: 0.0,
            low: -0.001,
            high: 0.002,
        };
        assert_eq!(noise(&d), NOISE_FLOOR);
        let d = Difference {
            point: 0.01,
            low: -0.03,
            high: 0.04,
        };
        assert_eq!(noise(&d), 0.04);
    }
}
