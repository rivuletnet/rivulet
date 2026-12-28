//! Sets of sequence ranges, for the SACK scoreboard and loss marks.

/// Disjoint, non-adjacent half-open ranges `[start, end)` in ascending order.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct RangeSet {
    ranges: Vec<(u64, u64)>,
}

impl RangeSet {
    pub(crate) fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }
    pub(crate) fn len(&self) -> usize {
        self.ranges.len()
    }
    pub(crate) fn clear(&mut self) {
        self.ranges.clear();
    }
    #[cfg(test)]
    pub(crate) fn iter(&self) -> impl DoubleEndedIterator<Item = (u64, u64)> + '_ {
        self.ranges.iter().copied()
    }
    pub(crate) fn first(&self) -> Option<(u64, u64)> {
        self.ranges.first().copied()
    }
    pub(crate) fn last(&self) -> Option<(u64, u64)> {
        self.ranges.last().copied()
    }
    /// Total bytes covered.
    pub(crate) fn bytes(&self) -> u64 {
        self.ranges.iter().map(|&(s, e)| e - s).sum()
    }
    /// Bytes covered at or above `at`.
    pub(crate) fn bytes_above(&self, at: u64) -> u64 {
        self.ranges
            .iter()
            .rev()
            .take_while(|&&(_, e)| e > at)
            .map(|&(s, e)| e - s.max(at))
            .sum()
    }
    /// The highest start of a range from which on more than `bytes` are
    /// covered.
    pub(crate) fn covered_from(&self, bytes: u64) -> Option<u64> {
        let mut above = 0;
        self.ranges.iter().rev().find_map(|&(s, e)| {
            above += e - s;
            (above > bytes).then_some(s)
        })
    }
    pub(crate) fn contains(&self, at: u64) -> bool {
        let i = self.ranges.partition_point(|&(_, e)| e <= at);
        self.ranges.get(i).is_some_and(|&(s, _)| s <= at)
    }
    /// Adds `[start, end)`, merging with overlapping or adjacent ranges.
    pub(crate) fn insert(&mut self, start: u64, end: u64) {
        if start >= end {
            return;
        }
        // First range that ends at or after `start` (could merge).
        let i = self.ranges.partition_point(|&(_, e)| e < start);
        // First range that starts after `end` (cannot merge).
        let j = self.ranges.partition_point(|&(s, _)| s <= end);
        if i == j {
            self.ranges.insert(i, (start, end));
            return;
        }
        let merged = (start.min(self.ranges[i].0), end.max(self.ranges[j - 1].1));
        self.ranges.splice(i..j, [merged]);
    }
    /// Removes `[start, end)`.
    pub(crate) fn remove(&mut self, start: u64, end: u64) {
        if start >= end {
            return;
        }
        let i = self.ranges.partition_point(|&(_, e)| e <= start);
        let j = self.ranges.partition_point(|&(s, _)| s < end);
        if i >= j {
            return;
        }
        let mut keep = Vec::with_capacity(2);
        let (first, last) = (self.ranges[i], self.ranges[j - 1]);
        if first.0 < start {
            keep.push((first.0, start));
        }
        if last.1 > end {
            keep.push((end, last.1));
        }
        self.ranges.splice(i..j, keep);
    }
    /// Removes everything below `at`.
    pub(crate) fn remove_below(&mut self, at: u64) {
        if let Some(&(first, _)) = self.ranges.first() {
            self.remove(first, at);
        }
    }
    /// The parts of `[start, end)` not covered, in order.
    pub(crate) fn gaps(&self, start: u64, end: u64) -> Vec<(u64, u64)> {
        let mut out = Vec::new();
        let mut at = start;
        let first = self.ranges.partition_point(|&(_, e)| e <= at);
        for &(s, e) in &self.ranges[first..] {
            if s >= end {
                break;
            }
            if s > at {
                out.push((at, s));
            }
            at = at.max(e);
        }
        if at < end {
            out.push((at, end));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(ranges: &[(u64, u64)]) -> RangeSet {
        let mut s = RangeSet::default();
        for &(a, b) in ranges {
            s.insert(a, b);
        }
        s
    }

    #[test]
    fn insert_merges_overlaps_and_neighbours() {
        let mut s = set(&[(10, 20), (30, 40)]);
        s.insert(20, 25);
        assert_eq!(s.iter().collect::<Vec<_>>(), [(10, 25), (30, 40)]);
        s.insert(5, 50);
        assert_eq!(s.iter().collect::<Vec<_>>(), [(5, 50)]);
        s.insert(60, 70);
        s.insert(55, 58);
        assert_eq!(s.iter().collect::<Vec<_>>(), [(5, 50), (55, 58), (60, 70)]);
        assert_eq!(s.bytes(), 45 + 3 + 10);
        assert_eq!(s.bytes_above(57), 1 + 10);
        assert_eq!(s.covered_from(9), Some(60));
        assert_eq!(s.covered_from(10), Some(55));
        assert_eq!(s.covered_from(57), Some(5));
        assert_eq!(s.covered_from(58), None);
        assert!(s.contains(5) && !s.contains(50) && s.contains(69) && !s.contains(70));
    }

    #[test]
    fn remove_splits_and_trims() {
        let mut s = set(&[(0, 100)]);
        s.remove(10, 20);
        assert_eq!(s.iter().collect::<Vec<_>>(), [(0, 10), (20, 100)]);
        s.remove(5, 30);
        assert_eq!(s.iter().collect::<Vec<_>>(), [(0, 5), (30, 100)]);
        s.remove_below(50);
        assert_eq!(s.iter().collect::<Vec<_>>(), [(50, 100)]);
        s.remove(0, 200);
        assert!(s.is_empty());
    }

    #[test]
    fn gaps_are_the_uncovered_parts() {
        let s = set(&[(10, 20), (30, 40)]);
        assert_eq!(s.gaps(0, 50), [(0, 10), (20, 30), (40, 50)]);
        assert_eq!(s.gaps(15, 35), [(20, 30)]);
        assert_eq!(s.gaps(12, 18), []);
    }
}
