//! Long-form streams code the two halves of each numbered section separately.
//! A late repair can describe the group before its first original arrives.
mod diagnostics;
#[cfg(test)]
mod tests;

use super::packet::{self, Packet, put};
use crate::coding::Generation;
use diagnostics::Stats;
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::time::Instant;

const MAX_SYMBOL: usize = 1024;
const MAX_GROUPS: usize = 128;
const MAX_ROWS: usize = 4096;
const MIN_BATCH: usize = 16;

enum Symbol<'a> {
    Original(usize, &'a [u8]),
    Repair(u32, &'a [u8]),
}

#[derive(Default)]
struct Stripe {
    originals: Vec<(usize, Box<[u8]>)>,
    waiting: Vec<(u32, Box<[u8]>)>,
    matrix: Option<Generation>,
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
    slots: usize,
}

impl Default for Stripes {
    fn default() -> Self {
        Self {
            stats: std::env::var_os("RIVULET_TSUBASA_DIAG").map(|_| Box::default()),
            groups: BTreeMap::new(),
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
    pub fn accept(&mut self, p: &Packet<'_>, floor: u64) -> Vec<Vec<u8>> {
        if let Some(stats) = &mut self.stats {
            stats.begin(p);
        }
        while self
            .groups
            .first_key_value()
            .is_some_and(|(&n, _)| n < floor)
        {
            self.slots -= self.groups.pop_first().unwrap().1.slots;
        }
        let mut out = Vec::new();
        if let Some((first, i)) = p.member
            && first >= floor
            && p.numbered.len() <= 2 * (MAX_SYMBOL - 2)
            && let Some((s, stats)) = self.group(first, 2 * (i + 1))
            && s.shape.is_none_or(|(_, k, _)| i < k)
            && s.mark(i)
        {
            s.accept(first, Symbol::Original(i, p.numbered), &mut out, stats);
            let freed = s.release_completed();
            self.slots -= freed;
        }
        if let Some(r) = &p.repair
            && r.first >= floor
            && (3..=MAX_SYMBOL).contains(&r.data.len())
            && let Some((s, stats)) = self.group(r.first, 2 * r.count)
            && s.slots <= 2 * r.count
            && s.repairs.len() < 2 * r.count + 8
            && *s.shape.get_or_insert((r.span, r.count, r.data.len()))
                == (r.span, r.count, r.data.len())
            && (s.known == r.count || s.repairs.insert(r.seed))
        {
            s.accept(r.first, Symbol::Repair(r.seed, r.data), &mut out, stats);
            let freed = s.release_completed();
            self.slots -= freed;
        }
        if let Some(stats) = &mut self.stats {
            stats.end(out.len(), self.groups.len(), self.slots);
        }
        out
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
            if count == 32 {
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
        out[header] = count * 2 + u8::from(more);
    }
}
fn source(matrix: &mut Generation, i: usize, bytes: &[u8]) -> Vec<(usize, Vec<u8>)> {
    let (a, b) = bytes.split_at(bytes.len().div_ceil(2));
    let mut rows = matrix.source(2 * i, a);
    rows.extend(matrix.source(2 * i + 1, b));
    rows
}

impl Stripe {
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
    // full rank. Feed repairs in pairs while short so a late original's
    // first half cannot alone complete the matrix.
    fn defer(&self) -> bool {
        let Some((_, k, _)) = self.shape else {
            return true;
        };
        let missing = k - self.known;
        let repairs = self.repairs.len();
        repairs < 2 * missing
            && (repairs < MIN_BATCH || repairs < missing || !repairs.is_multiple_of(2))
    }

    fn accept(
        &mut self,
        first: u64,
        symbol: Symbol<'_>,
        out: &mut Vec<Vec<u8>>,
        mut stats: Option<&mut Stats>,
    ) {
        if let Some(stats) = stats.as_deref_mut()
            && matches!(symbol, Symbol::Repair(..))
            && self.repairs.len() <= 1
            && let Some((_, k, _)) = self.shape
        {
            stats.shape(k, k - self.known);
        }
        if self.defer() {
            match symbol {
                Symbol::Original(i, bytes) => self.originals.push((i, bytes.into())),
                Symbol::Repair(seed, bytes) => self.waiting.push((seed, bytes.into())),
            }
            return;
        }
        let (span, k, _) = self.shape.unwrap();
        if self.known == k {
            self.done = true;
            return;
        }
        // Insert originals first, including the one that closed the gap.
        // Keep the matrix for further input if some repairs are dependent.
        let timing = stats.map(|stats| {
            let rows = 2 * self.originals.len()
                + self.waiting.len()
                + if matches!(symbol, Symbol::Original(..)) {
                    2
                } else {
                    1
                };
            (stats, rows, Instant::now())
        });
        let matrix = self.matrix.get_or_insert_default();
        for (i, bytes) in std::mem::take(&mut self.originals) {
            source(matrix, i, &bytes);
        }
        let mut rows = match symbol {
            Symbol::Original(i, bytes) => source(matrix, i, bytes),
            Symbol::Repair(seed, bytes) => matrix.repair(coefficients(seed, 2 * k), bytes),
        };
        for (seed, bytes) in std::mem::take(&mut self.waiting) {
            rows.extend(matrix.repair(coefficients(seed, 2 * k), &bytes));
        }
        if let Some((stats, batch, start)) = timing {
            stats.solve(start.elapsed(), batch, k, k - self.known);
        }
        // Each original contributes two rows together. Never deliver a half,
        // or allow malformed repairs to inject a member into another stripe.
        if rows.len() != 2 * (k - self.known) {
            return;
        }
        let mut pairs = rows.into_iter();
        while let (Some((i, mut a)), Some((j, b))) = (pairs.next(), pairs.next()) {
            if i % 2 != 0 || j != i + 1 || !(b.len()..=b.len() + 1).contains(&a.len()) {
                return;
            }
            a.extend(b);
            let Some(p) = packet::parse(&a) else { return };
            if p.ack.is_some() || p.member != Some((first, i / 2)) || p.number > first + span {
                return;
            }
            self.mark(i / 2);
            out.push(a);
        }
        self.done = self.known == k;
    }
}
