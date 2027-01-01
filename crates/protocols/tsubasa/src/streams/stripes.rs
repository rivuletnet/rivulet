//! Each stripe codes either whole numbered sections or their two halves.
//! A late repair can describe the group before its first original arrives.
mod diagnostics;
#[cfg(test)]
mod tests;

use super::packet::{self, Packet, put};
use crate::coding::Generation;
use diagnostics::Stats;
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::task::{JoinError, JoinHandle};

const MAX_SYMBOL: usize = 1024;
const MAX_GROUPS: usize = 128;
const REPORT_LIMIT: usize = 32;
const MAX_ROWS: usize = 4096;
const MIN_BATCH: usize = 16;
// Keep small gaps on the receive path. At 32 missing packets even
// the first half-rank batch has at least 32 dense repair equations.
const BACKGROUND_MISSING: usize = 32;

enum Symbol<'a> {
    Original(usize, &'a [u8]),
    Repair(u32, &'a [u8]),
}

#[derive(Default)]
struct Batch {
    originals: Vec<(usize, Arc<[u8]>)>,
    waiting: Vec<(u32, Box<[u8]>)>,
    matrix: Option<Generation>,
}

struct Solution {
    whole: bool,
    first: u64,
    k: usize,
    missing: usize,
    matrix: Generation,
    rows: Vec<(usize, Vec<u8>)>,
    timing: Option<(Duration, usize)>,
}

#[derive(Default)]
struct Stripe {
    batch: Batch,
    whole: bool,
    priority: Option<bool>,
    // A sender may replace a whole-packet repair set with split repairs.
    retained: Vec<(usize, Arc<[u8]>)>,
    // Dropping this token retires the outstanding work with the group.
    background: Option<Arc<()>>,
    members: [u64; 4],
    known: usize,
    repairs: BTreeSet<u32>,
    shape: Option<(u64, usize, usize)>,
    slots: usize,
    done: bool,
}
pub(super) struct Stripes {
    stats: Option<Box<Stats>>,
    groups: BTreeMap<u64, Stripe>,
    job: Option<JoinHandle<Option<Solution>>>,
    slots: usize,
}

impl Drop for Stripes {
    fn drop(&mut self) {
        if let Some(job) = &self.job {
            // Abort queued work. A running batch checks its stripe token.
            job.abort();
        }
        if let Some(stats) = &mut self.stats {
            stats.flush();
        }
    }
}

impl Default for Stripes {
    fn default() -> Self {
        Self {
            stats: std::env::var_os("RIVULET_TSUBASA_DIAG").map(|_| Box::default()),
            groups: BTreeMap::new(),
            job: None,
            slots: 0,
        }
    }
}

// Section 5.12 supplies coefficients, in member order, low byte first.
fn coefficients(seed: u32, count: usize) -> Vec<u8> {
    const STEP: u64 = 0x9e3779b97f4a7c15;
    let mut x = u64::from(seed).wrapping_mul(STEP);
    let mut out = Vec::with_capacity(count);
    while out.len() < count {
        x = x.wrapping_add(STEP);
        let mut y = x;
        y = (y ^ (y >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        y = (y ^ (y >> 27)).wrapping_mul(0x94d049bb133111eb);
        y ^= y >> 31;
        out.extend(
            y.to_le_bytes()
                .into_iter()
                .take(count - out.len())
                .map(|b| b.max(1)),
        );
    }
    out
}
impl Stripes {
    fn group(&mut self, first: u64, size: usize) -> Option<(&mut Stripe, Option<&mut Stats>)> {
        let full = self.groups.len() >= MAX_GROUPS;
        let entry = self.groups.entry(first);
        let extra = match &entry {
            Entry::Occupied(e) if e.get().done => return None,
            Entry::Occupied(e) => size.saturating_sub(e.get().slots),
            Entry::Vacant(_) if full => {
                if let Some(stats) = &mut self.stats {
                    stats.group_rejects += 1;
                }
                return None;
            }
            Entry::Vacant(_) => size,
        };
        if self.slots + extra > MAX_ROWS {
            if let Some(stats) = &mut self.stats {
                stats.row_rejects += 1;
            }
            return None;
        }
        // A rejected reservation must not leave an empty group in reports.
        let group = entry.or_default();
        group.slots += extra;
        self.slots += extra;
        if let Some(stats) = &mut self.stats {
            stats.reserve_rows(self.slots);
        }
        Some((group, self.stats.as_deref_mut()))
    }
    pub fn retire(&mut self, floor: u64) {
        while self
            .groups
            .first_key_value()
            .is_some_and(|(&n, _)| n < floor)
        {
            self.slots -= self.groups.pop_first().unwrap().1.slots;
        }
    }

    pub fn accept(&mut self, p: &Packet<'_>, floor: u64) -> Vec<Vec<u8>> {
        if let Some(stats) = &mut self.stats {
            stats.begin(p);
        }
        self.retire(floor);
        let mut out = Vec::new();
        let mut schedule = false;
        if let Some((first, i)) = p.member
            && first >= floor
            && p.numbered.len() <= 2 * (MAX_SYMBOL - 2)
            && let Some((s, stats)) = self.group(first, 2 * (i + 1))
            && *s.priority.get_or_insert(p.priority) == p.priority
            && s.shape.is_none_or(|(_, k, _)| i < k)
            && s.mark(i)
        {
            schedule = s.accept(first, Symbol::Original(i, p.numbered), &mut out, stats);
            self.slots -= s.release_completed();
        }
        if let Some(r) = &p.repair
            && r.first >= floor
            && (3..=if r.whole { 2 * MAX_SYMBOL } else { MAX_SYMBOL }).contains(&r.data.len())
            && let Some((s, stats)) = self.group(r.first, 2 * r.count)
            && s.slots <= 2 * r.count
            && s.configure(r)
            && s.repairs.len() < 2 * r.count + 8
            && (s.known == r.count || s.repairs.insert(r.seed))
        {
            schedule |= s.accept(r.first, Symbol::Repair(r.seed, r.data), &mut out, stats);
            self.slots -= s.release_completed();
        }
        if schedule {
            self.start_next();
        }
        if let Some(stats) = &mut self.stats {
            stats.end(out.len(), self.groups.len(), self.slots);
        }
        out
    }
    // Only one batch leaves the receive loop. Other ready groups keep
    // their input in the existing bounded stripe table, oldest gap first.
    fn start_next(&mut self) {
        if self.job.is_some() {
            return;
        }
        for (&first, stripe) in &mut self.groups {
            let Some(token) = &stripe.background else {
                continue;
            };
            let (_, k, _) = stripe.shape.unwrap();
            let missing = k - stripe.known;
            let batch = &stripe.batch;
            let whole = stripe.whole;
            let parts = if whole { 1 } else { 2 };
            let rows = parts * batch.originals.len() + batch.waiting.len();
            if rows == 0 || (rows < MIN_BATCH && stripe.repairs.len() < parts * missing) {
                continue;
            }
            let token = Arc::downgrade(token);
            let batch = stripe.take_batch();
            let timed = self.stats.is_some();
            self.job = Some(tokio::task::spawn_blocking(move || {
                batch.solve(first, k, missing, whole, timed, || {
                    token.strong_count() == 0
                })
            }));
            break;
        }
    }

    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    pub fn finished(&self) -> bool {
        self.job.as_ref().is_some_and(JoinHandle::is_finished)
    }

    // Await by reference so that losing a select to a read, timer or
    // network change leaves the job attached to the stream session.
    pub async fn finish(&mut self) -> Result<Vec<Vec<u8>>, JoinError> {
        let result = self.job.as_mut().unwrap().await?;
        self.job = None;
        let mut out = Vec::new();
        if let Some(solution) = result
            && let Some(s) = self.groups.get_mut(&solution.first)
            && !s.done
            && s.whole == solution.whole
        {
            s.apply(solution, &mut out, self.stats.as_deref_mut());
            self.slots -= s.release_completed();
            if let Some(stats) = &mut self.stats {
                stats.end(out.len(), self.groups.len(), self.slots);
            }
        }
        self.start_next();
        Ok(out)
    }

    pub fn report_hint(&self) -> usize {
        // Allow a two-byte delta and one byte each for state and repairs.
        // Wider varints can still grow the buffer.
        4 * self.groups.len().min(REPORT_LIMIT)
    }

    pub fn report(&self, next: u64, last: u64, out: &mut Vec<u8>) {
        let mut prev = None;
        let header = out.len();
        out.push(0);
        let mut count = 0;
        let mut more = false;
        for (&first, s) in &self.groups {
            if first > last || s.shape.is_some_and(|(span, _, _)| first + span < next) {
                continue;
            }
            if count == REPORT_LIMIT {
                more = true;
                break;
            }
            put(out, prev.map_or(last - first, |n| first - n));
            prev = Some(first);
            if s.done {
                put(out, 0)
            } else {
                put(out, s.known as u64 + 1);
                put(out, s.repairs.len() as u64);
            }
            count += 1;
        }
        out[header] = count as u8 * 2 + u8::from(more);
    }
}
impl Batch {
    fn solve(
        self,
        first: u64,
        k: usize,
        missing: usize,
        whole: bool,
        timed: bool,
        cancelled: impl Fn() -> bool,
    ) -> Option<Solution> {
        if cancelled() {
            return None;
        }
        let parts = if whole { 1 } else { 2 };
        let count = parts * self.originals.len() + self.waiting.len();
        let start = timed.then(Instant::now);
        let mut matrix = self.matrix.unwrap_or_default();
        let mut rows = if whole {
            matrix.sources(self.originals.iter().map(|(i, bytes)| (*i, bytes.as_ref())))
        } else {
            matrix.sources(self.originals.iter().flat_map(|(i, bytes)| {
                let (a, b) = bytes.split_at(bytes.len().div_ceil(2));
                [(2 * i, a), (2 * i + 1, b)]
            }))
        };
        drop(self.originals);
        for (seed, bytes) in self.waiting {
            if cancelled() {
                return None;
            }
            if !rows.is_empty() {
                break;
            }
            rows = matrix.repair(coefficients(seed, parts * k), &bytes);
        }
        Some(Solution {
            whole,
            first,
            k,
            missing,
            matrix,
            rows,
            timing: start.map(|t| (t.elapsed(), count)),
        })
    }
}

impl Stripe {
    fn configure(&mut self, r: &packet::Repair<'_>) -> bool {
        if *self.priority.get_or_insert(r.priority) != r.priority {
            return false;
        }
        if let Some((span, k, width)) = self.shape {
            if (span, k) != (r.span, r.count) {
                return false;
            }
            if self.whole == r.whole {
                return width == r.data.len();
            }
            if r.whole || r.priority {
                return false;
            }
            self.background = None;
            self.batch.matrix = None;
            self.batch.waiting.clear();
            self.batch.originals.append(&mut self.retained);
            self.repairs.clear();
        }
        self.whole = r.whole;
        self.shape = Some((r.span, r.count, r.data.len()));
        true
    }

    fn take_batch(&mut self) -> Batch {
        let batch = std::mem::take(&mut self.batch);
        if self.whole && self.priority == Some(false) {
            self.retained.extend_from_slice(&batch.originals);
        }
        batch
    }

    fn mark(&mut self, i: usize) -> bool {
        let word = &mut self.members[i / 64];
        let bit = 1 << (i % 64);
        if *word & bit != 0 {
            return false;
        }
        *word |= bit;
        self.known += 1;
        true
    }

    // Keep the report entry until the floor passes it, but return the row
    // budget and drop all heap storage as soon as this stripe is complete.
    fn release_completed(&mut self) -> usize {
        if !self.done {
            return 0;
        }
        let slots = self.slots;
        *self = Self {
            shape: self.shape,
            done: true,
            ..Self::default()
        };
        slots
    }

    // Defer small or sparse repair sets: reordered originals may fill the
    // gap for free. For larger gaps, start forward elimination halfway to
    // full rank.
    fn defer(&self) -> bool {
        let Some((_, k, _)) = self.shape else {
            return true;
        };
        let missing = k - self.known;
        let repairs = self.repairs.len();
        if self.whole {
            return repairs < missing;
        }
        repairs < 2 * missing
            && (repairs < MIN_BATCH || repairs < missing || !repairs.is_multiple_of(2))
    }

    fn accept(
        &mut self,
        first: u64,
        symbol: Symbol<'_>,
        out: &mut Vec<Vec<u8>>,
        mut stats: Option<&mut Stats>,
    ) -> bool {
        if let Some(stats) = stats.as_deref_mut()
            && matches!(symbol, Symbol::Repair(..))
            && self.repairs.len() <= 1
            && let Some((_, k, _)) = self.shape
        {
            stats.shape(k, k - self.known);
        }
        if self.shape.is_some_and(|(_, k, _)| self.known == k) {
            self.done = true;
            return false;
        }
        match symbol {
            Symbol::Original(i, bytes) => self.batch.originals.push((i, bytes.into())),
            Symbol::Repair(seed, bytes) => self.batch.waiting.push((seed, bytes.into())),
        }
        if self.background.is_some() {
            return true;
        }
        if self.defer() {
            return false;
        }
        let (_, k, _) = self.shape.unwrap();
        let missing = k - self.known;
        if missing >= BACKGROUND_MISSING {
            self.background = Some(Arc::new(()));
            return true;
        }
        let solution = self
            .take_batch()
            .solve(first, k, missing, self.whole, stats.is_some(), || false)
            .unwrap();
        self.apply(solution, out, stats);
        false
    }

    fn apply(&mut self, solution: Solution, out: &mut Vec<Vec<u8>>, stats: Option<&mut Stats>) {
        let Solution {
            whole,
            first,
            k,
            missing,
            matrix,
            rows,
            timing,
        } = solution;
        if let (Some(stats), Some((elapsed, count))) = (stats, timing) {
            stats.solve(elapsed, count, k, missing, self.background.is_some());
        }
        self.batch.matrix = Some(matrix);
        let (span, _, _) = self.shape.unwrap();
        let parts = if whole { 1 } else { 2 };
        if rows.len() != parts * missing {
            return;
        }
        let mut rows = rows.into_iter();
        while let Some((i, mut bytes)) = rows.next() {
            if !whole {
                let Some((j, tail)) = rows.next() else { return };
                if i % 2 != 0 || j != i + 1 || !(tail.len()..=tail.len() + 1).contains(&bytes.len())
                {
                    return;
                }
                bytes.extend(tail);
            }
            let index = i / parts;
            let Some(p) = packet::parse(&bytes) else {
                return;
            };
            if p.numbered.len() != bytes.len()
                || p.member != Some((first, index))
                || p.number > first + span
                || Some(p.priority) != self.priority
            {
                return;
            }
            if self.mark(index) {
                out.push(bytes);
            }
        }
        self.done = self.known == k;
    }
}
