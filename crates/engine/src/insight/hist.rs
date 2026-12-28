//! Log-bucketed histograms of stage durations.
//!
//! Bucket 0 holds everything under 1 ms; bucket `i` above it holds
//! `[2^((i-1)/3), 2^(i/3))` ms, so neighbouring buckets differ by about
//! 26 % and the last one, which also takes everything longer, starts at
//! about 25.8 s. Histograms add bucket by bucket, and quantiles come from
//! the buckets, interpolated within the one the rank falls in.
use super::codec::{Reader, Writer};
use std::io;

/// Number of buckets.
pub(crate) const BUCKETS: usize = 46;
/// Buckets per doubling.
const PER_DOUBLING: f64 = 3.0;

/// The bucket of a duration in milliseconds.
pub(crate) fn bucket(ms: f64) -> usize {
    if ms.is_nan() || ms < 1.0 {
        return 0;
    }
    let i = 1.0 + (ms.log2() * PER_DOUBLING).floor();
    (i as usize).min(BUCKETS - 1)
}

/// The lower bound of bucket `i` in milliseconds.
pub(crate) fn lower_ms(i: usize) -> f64 {
    if i == 0 {
        0.0
    } else {
        ((i - 1) as f64 / PER_DOUBLING).exp2()
    }
}

/// The upper bound of bucket `i` in milliseconds (the last bucket's is
/// nominal: it also holds longer durations).
pub(crate) fn upper_ms(i: usize) -> f64 {
    (i as f64 / PER_DOUBLING).exp2()
}

/// Counts per bucket, kept for the run of buckets from the first to the
/// last with samples (most stages spread over a few buckets). Counts are
/// whole samples in the five-minute and hour aggregates and sixteenths of
/// a sample in the reference.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Hist {
    first: u8,
    /// Bucket `first + i`; empty without samples, otherwise without zeros
    /// at either end.
    counts: Box<[u32]>,
}

impl Hist {
    /// The count of bucket `i`.
    #[cfg(test)]
    pub fn count(&self, i: usize) -> u32 {
        i.checked_sub(usize::from(self.first))
            .and_then(|j| self.counts.get(j))
            .copied()
            .unwrap_or(0)
    }
    /// The non-zero buckets and their counts.
    fn iter(&self) -> impl Iterator<Item = (usize, u32)> + '_ {
        let first = usize::from(self.first);
        self.counts
            .iter()
            .enumerate()
            .filter(|(_, c)| **c != 0)
            .map(move |(j, c)| (first + j, *c))
    }
    /// Widens the run to buckets `lo..=hi`.
    fn cover(&mut self, lo: usize, hi: usize) {
        if self.counts.is_empty() {
            self.first = lo as u8;
            self.counts = vec![0; hi - lo + 1].into();
            return;
        }
        let first = usize::from(self.first);
        let last = first + self.counts.len() - 1;
        let (lo, hi) = (lo.min(first), hi.max(last));
        if (lo, hi) == (first, last) {
            return;
        }
        let mut counts = Vec::with_capacity(hi - lo + 1);
        counts.resize(first - lo, 0);
        counts.extend_from_slice(&self.counts);
        counts.resize(hi - lo + 1, 0);
        self.first = lo as u8;
        self.counts = counts.into();
    }
    /// Drops zeros at either end.
    fn trim(&mut self) {
        let Some(start) = self.counts.iter().position(|&c| c != 0) else {
            *self = Hist::default();
            return;
        };
        let end = self.counts.iter().rposition(|&c| c != 0).unwrap() + 1;
        if (start, end) != (0, self.counts.len()) {
            self.counts = self.counts[start..end].into();
            self.first += start as u8;
        }
    }
    /// Adds `weight` samples of `ms`.
    pub fn add_ms(&mut self, ms: f64, weight: u32) {
        let i = bucket(ms);
        self.cover(i, i);
        let slot = &mut self.counts[i - usize::from(self.first)];
        *slot = slot.saturating_add(weight);
    }
    /// Adds `other`, each count multiplied by `scale`.
    pub fn merge(&mut self, other: &Hist, scale: u32) {
        let Some((lo, run)) = other.run() else {
            return;
        };
        self.cover(lo, lo + run.len() - 1);
        let first = usize::from(self.first);
        for (i, c) in other.iter() {
            let slot = &mut self.counts[i - first];
            *slot = slot.saturating_add(c.saturating_mul(scale));
        }
    }
    /// Removes `other` (which was added before).
    pub fn subtract(&mut self, other: &Hist) {
        let first = usize::from(self.first);
        for (i, c) in other.iter() {
            if let Some(slot) = i.checked_sub(first).and_then(|j| self.counts.get_mut(j)) {
                *slot = slot.saturating_sub(c);
            }
        }
        self.trim();
    }
    /// Multiplies every count by 0.8, rounded down so that old counts
    /// end at zero.
    pub fn decay(&mut self) {
        for c in &mut self.counts {
            *c = (u64::from(*c) * 4 / 5) as u32;
        }
        self.trim();
    }
    pub fn total(&self) -> u64 {
        self.counts.iter().map(|&c| u64::from(c)).sum()
    }
    /// Those in the bucket of `ms` and above.
    pub fn at_least_ms(&self, ms: f64) -> u64 {
        let from = bucket(ms);
        let above = self.iter().filter(|(i, _)| *i >= from);
        above.map(|(_, n)| u64::from(n)).sum()
    }
    pub fn is_empty(&self) -> bool {
        self.counts.is_empty()
    }
    /// The `q` quantile (0 to 1) in milliseconds, if there are samples.
    pub fn quantile(&self, q: f64) -> Option<f64> {
        let total = self.total();
        if total == 0 {
            return None;
        }
        let rank = q.clamp(0.0, 1.0) * total as f64;
        let mut before = 0.0;
        for (i, c) in self.iter() {
            let c = f64::from(c);
            if before + c >= rank {
                let within = ((rank - before) / c).clamp(0.0, 1.0);
                return Some(if i == 0 {
                    within
                } else {
                    // Geometric interpolation within the bucket.
                    let (lo, hi) = (lower_ms(i), upper_ms(i));
                    lo * (hi / lo).powf(within)
                });
            }
            before += c;
        }
        // Rounding: the rank is at the very top.
        Some(upper_ms(BUCKETS - 1))
    }

    /// The first bucket with samples and the counts from it to the last
    /// one with samples.
    pub fn run(&self) -> Option<(usize, &[u32])> {
        (!self.counts.is_empty()).then_some((usize::from(self.first), &self.counts[..]))
    }

    /// Writes the histogram sparsely: the number of non-zero buckets, then
    /// for each the gap from the previous one and its count.
    pub fn encode(&self, w: &mut Writer) {
        w.uint(self.iter().count() as u64);
        let mut previous = 0;
        for (i, c) in self.iter() {
            w.uint((i - previous) as u64);
            w.uint(u64::from(c));
            previous = i;
        }
    }
    pub fn decode(r: &mut Reader<'_>) -> io::Result<Self> {
        let mut hist = Hist::default();
        let n = r.uint()?;
        if n > BUCKETS as u64 {
            return Err(super::codec::corrupt("histogram size"));
        }
        let mut at = 0usize;
        for _ in 0..n {
            at = at
                .checked_add(usize::try_from(r.uint()?).unwrap_or(usize::MAX))
                .filter(|&i| i < BUCKETS)
                .ok_or_else(|| super::codec::corrupt("histogram bucket"))?;
            let count =
                u32::try_from(r.uint()?).map_err(|_| super::codec::corrupt("histogram count"))?;
            if count != 0 {
                hist.cover(at, at);
                let first = usize::from(hist.first);
                hist.counts[at - first] = count;
            }
        }
        Ok(hist)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets_cover_a_millisecond_to_thirty_seconds_in_small_steps() {
        assert_eq!(bucket(0.0), 0);
        assert_eq!(bucket(0.99), 0);
        assert_eq!(bucket(1.0), 1);
        assert_eq!(bucket(1.25), 1);
        assert_eq!(bucket(1.26), 2);
        assert_eq!(bucket(2.0), 4);
        assert_eq!(bucket(30_000.0), BUCKETS - 1);
        assert_eq!(bucket(1e9), BUCKETS - 1);
        assert_eq!(bucket(f64::NAN), 0);
        assert!(lower_ms(BUCKETS - 1) < 30_000.0 && upper_ms(BUCKETS - 1) > 30_000.0);
        for i in 1..BUCKETS {
            let ratio = upper_ms(i) / lower_ms(i);
            assert!((1.25..1.27).contains(&ratio), "{i}: {ratio}");
            // Every bucket's bounds fall in it.
            assert_eq!(bucket(lower_ms(i) * 1.0001), i);
            assert_eq!(bucket(upper_ms(i) * 0.9999), i);
        }
        // 30 % apart lands in different buckets.
        for ms in [3.0, 47.0, 180.0, 950.0, 12_000.0] {
            assert_ne!(bucket(ms), bucket(ms * 1.3), "{ms}");
        }
    }

    #[test]
    fn quantiles_come_from_the_buckets() {
        let mut h = Hist::default();
        assert_eq!(h.quantile(0.5), None);
        for ms in 1..=100 {
            h.add_ms(f64::from(ms), 1);
        }
        let median = h.quantile(0.5).unwrap();
        let p90 = h.quantile(0.9).unwrap();
        assert!((40.0..63.0).contains(&median), "{median}");
        assert!((80.0..101.0).contains(&p90), "{p90}");
        // One value: both quantiles in its bucket.
        let mut one = Hist::default();
        one.add_ms(200.0, 3);
        let b = bucket(200.0);
        for q in [0.5, 0.9] {
            let v = one.quantile(q).unwrap();
            assert!(v >= lower_ms(b) && v <= upper_ms(b));
        }
        // Under a millisecond.
        let mut fast = Hist::default();
        fast.add_ms(0.2, 1);
        assert!(fast.quantile(0.5).unwrap() < 1.0);
    }

    #[test]
    fn histograms_merge_and_decay() {
        let (mut a, mut b) = (Hist::default(), Hist::default());
        a.add_ms(10.0, 2);
        b.add_ms(10.0, 1);
        b.add_ms(500.0, 1);
        a.merge(&b, 1);
        assert_eq!(a.total(), 4);
        assert_eq!(a.count(bucket(10.0)), 3);
        let mut scaled = Hist::default();
        scaled.merge(&a, 16);
        assert_eq!(scaled.total(), 64);
        scaled.decay();
        assert_eq!(scaled.count(bucket(10.0)), 38, "48 * 0.8 = 38.4");
        assert_eq!(scaled.count(bucket(500.0)), 12, "16 * 0.8 = 12.8");
        scaled.subtract(&a);
        assert_eq!(scaled.count(bucket(10.0)), 35);
        // Decay ends at zero.
        let mut tail = Hist::default();
        tail.add_ms(5.0, 2);
        for _ in 0..10 {
            tail.decay();
        }
        assert!(tail.is_empty());
    }

    #[test]
    fn sparse_encoding_round_trips() {
        let mut h = Hist::default();
        h.add_ms(0.5, 1);
        h.add_ms(30.0, 700);
        h.add_ms(60_000.0, 1);
        let mut w = Writer::default();
        h.encode(&mut w);
        Hist::default().encode(&mut w);
        let bytes = w.into_bytes();
        assert!(bytes.len() <= 10, "{}", bytes.len());
        let mut r = Reader::new(&bytes);
        assert_eq!(Hist::decode(&mut r).unwrap(), h);
        assert!(Hist::decode(&mut r).unwrap().is_empty());
        // A bucket past the end is refused.
        let mut w = Writer::default();
        w.uint(1);
        w.uint(BUCKETS as u64);
        w.uint(1);
        assert!(Hist::decode(&mut Reader::new(&w.into_bytes())).is_err());
    }
}
