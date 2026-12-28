//! What the flows of an aggregate moved in bulk, how often they stalled and
//! what their paths counted: [`Transfer`] per aggregate key,
//! [`OutboundTransfer`] per outbound.
//!
//! Both are fed every sampling second with what changed in it, not once
//! when a flow ends, so a long flow's speed, stalls and path counts land in
//! the interval and hour they happened in. An aggregate of a flow that has
//! not ended yet therefore has a [`Transfer`] and no flows: every ratio by
//! flow count treats such an aggregate as having no samples.
//!
//! Speeds go into the stage histograms ([`Hist`]) with the value in units
//! of 100 kbit/s, a second each: bucket 0 is under 100 kbit/s and the last
//! one starts at about 2.58 Gbit/s.
#![allow(
    dead_code,
    reason = "the sampler (insight step 3) and the outbound hour table feed these"
)]

use super::{
    codec::{self, Reader, Writer},
    hist::Hist,
};
use std::io;

/// Bits per second in one unit of a speed histogram.
const RATE_UNIT_BPS: f64 = 100_000.0;

/// The histogram value of `bps`.
fn rate_value(bps: u64) -> f64 {
    bps as f64 / RATE_UNIT_BPS
}

/// What one flow added in a sampling second, in one direction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DirectionDelta {
    /// The speeds of the bulk seconds confirmed in this second: a second
    /// is confirmed by the one after it, and a bulk run that just
    /// qualified hands over its earlier ones too.
    pub interior_bps: [Option<u64>; 2],
    pub bulk_ms: u64,
    pub stalls: u32,
    pub stall_ms: u64,
    pub unrecovered: u32,
}

/// What one flow added in a sampling second.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Delta {
    pub up: DirectionDelta,
    pub down: DirectionDelta,
    /// The path counters since they were last taken; zero without
    /// readings.
    pub path: PathCounts,
    /// The queueing delay read in this second, in milliseconds.
    pub queue_ms: Option<f64>,
}

/// TCP or QUIC counters of the paths of some flows, summed. A flow
/// without readings adds nothing, so the ratios compare counts of the
/// same flows. Apple's byte counts are converted to segments first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PathCounts {
    pub in_segments: u64,
    pub in_out_of_order: u64,
    pub out_segments: u64,
    pub out_retransmitted: u64,
}

impl PathCounts {
    fn values(&mut self) -> [&mut u64; 4] {
        [
            &mut self.in_segments,
            &mut self.in_out_of_order,
            &mut self.out_segments,
            &mut self.out_retransmitted,
        ]
    }
    pub fn is_empty(&self) -> bool {
        *self == PathCounts::default()
    }
    /// Adds `other`, multiplied by `scale`.
    pub fn merge(&mut self, other: &PathCounts, scale: u32) {
        let mut other = *other;
        for (a, b) in self.values().into_iter().zip(other.values()) {
            *a = a.saturating_add(b.saturating_mul(u64::from(scale)));
        }
    }
    pub fn decay(&mut self) {
        for v in self.values() {
            *v = *v * 4 / 5;
        }
    }
    fn encode(&self, w: &mut Writer) {
        let mut me = *self;
        for v in me.values() {
            w.uint(*v);
        }
    }
    fn decode(r: &mut Reader<'_>) -> io::Result<Self> {
        let mut counts = PathCounts::default();
        for v in counts.values() {
            *v = r.uint()?;
        }
        Ok(counts)
    }
}

/// The counts of a direction that add up across flows and outbounds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Stalls {
    /// How long the flows moved in bulk, first and last seconds included:
    /// the denominator of stalls per minute.
    pub bulk_ms: u64,
    pub stalls: u64,
    pub stall_ms: u64,
    /// Stalls the flows ended in, counted in `stalls` too.
    pub unrecovered: u64,
}

impl Stalls {
    fn values(&mut self) -> [&mut u64; 4] {
        [
            &mut self.bulk_ms,
            &mut self.stalls,
            &mut self.stall_ms,
            &mut self.unrecovered,
        ]
    }
    fn add(&mut self, delta: &DirectionDelta) {
        self.bulk_ms = self.bulk_ms.saturating_add(delta.bulk_ms);
        self.stalls = self.stalls.saturating_add(u64::from(delta.stalls));
        self.stall_ms = self.stall_ms.saturating_add(delta.stall_ms);
        self.unrecovered = self
            .unrecovered
            .saturating_add(u64::from(delta.unrecovered));
    }
    fn merge(&mut self, other: &Stalls, scale: u32) {
        let mut other = *other;
        for (a, b) in self.values().into_iter().zip(other.values()) {
            *a = a.saturating_add(b.saturating_mul(u64::from(scale)));
        }
    }
    fn decay(&mut self) {
        for v in self.values() {
            *v = *v * 4 / 5;
        }
    }
    fn is_empty(&self) -> bool {
        *self == Stalls::default()
    }
    fn encode(&self, w: &mut Writer) {
        let mut me = *self;
        for v in me.values() {
            w.uint(*v);
        }
    }
    fn decode(r: &mut Reader<'_>) -> io::Result<Self> {
        let mut stalls = Stalls::default();
        for v in stalls.values() {
            *v = r.uint()?;
        }
        Ok(stalls)
    }
}

/// A direction of the flows of an aggregate key.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct DirectionTransfer {
    /// The flows' bulk seconds by speed, a second each (sixteenths in what
    /// is usual).
    pub rate: Hist,
    pub stalls: Stalls,
}

impl DirectionTransfer {
    fn add(&mut self, delta: &DirectionDelta) {
        for bps in delta.interior_bps.into_iter().flatten() {
            self.rate.add_ms(rate_value(bps), 1);
        }
        self.stalls.add(delta);
    }
    pub fn is_empty(&self) -> bool {
        self.rate.is_empty() && self.stalls.is_empty()
    }
    fn encode(&self, w: &mut Writer) {
        self.rate.encode(w);
        self.stalls.encode(w);
    }
    fn decode(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(DirectionTransfer {
            rate: Hist::decode(r)?,
            stalls: Stalls::decode(r)?,
        })
    }
}

/// Bits of the flag byte that starts an encoded [`Transfer`] or
/// [`OutboundTransfer`].
const UP: u8 = 1;
const DOWN: u8 = 1 << 1;
const PATH: u8 = 1 << 2;
const QUEUE: u8 = 1 << 3;

/// What the flows of an aggregate key moved, per direction, and their
/// path counts. `Stats` and `Tally` carry it as `Option<Box<Transfer>>`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Transfer {
    pub up: DirectionTransfer,
    pub down: DirectionTransfer,
    pub path: PathCounts,
}

impl Transfer {
    /// Takes in a flow's second; its queueing delay goes to the queue
    /// stage instead.
    pub fn add(&mut self, delta: &Delta) {
        self.up.add(&delta.up);
        self.down.add(&delta.down);
        self.path.merge(&delta.path, 1);
    }
    /// Adds `other`, its counts multiplied by `scale`.
    pub fn merge(&mut self, other: &Transfer, scale: u32) {
        for (mine, theirs) in [(&mut self.up, &other.up), (&mut self.down, &other.down)] {
            mine.rate.merge(&theirs.rate, scale);
            mine.stalls.merge(&theirs.stalls, scale);
        }
        self.path.merge(&other.path, scale);
    }
    /// Multiplies every count by 0.8, rounded down like the histograms.
    pub fn decay(&mut self) {
        for d in [&mut self.up, &mut self.down] {
            d.rate.decay();
            d.stalls.decay();
        }
        self.path.decay();
    }
    pub fn is_empty(&self) -> bool {
        self.up.is_empty() && self.down.is_empty() && self.path.is_empty()
    }
    /// A flag byte (up, down, path), then the parts it names; an empty
    /// one, and none, is the single byte 0.
    pub fn encode(transfer: Option<&Transfer>, w: &mut Writer) {
        let Some(t) = transfer.filter(|t| !t.is_empty()) else {
            w.byte(0);
            return;
        };
        let flags = flag(UP, !t.up.is_empty())
            | flag(DOWN, !t.down.is_empty())
            | flag(PATH, !t.path.is_empty());
        w.byte(flags);
        for (bit, d) in [(UP, &t.up), (DOWN, &t.down)] {
            if flags & bit != 0 {
                d.encode(w);
            }
        }
        if flags & PATH != 0 {
            t.path.encode(w);
        }
    }
    pub fn decode(r: &mut Reader<'_>) -> io::Result<Option<Box<Transfer>>> {
        let flags = r.byte()?;
        if flags & !(UP | DOWN | PATH) != 0 {
            return Err(codec::corrupt("transfer flags"));
        }
        if flags == 0 {
            return Ok(None);
        }
        let mut t = Transfer::default();
        for (bit, d) in [(UP, &mut t.up), (DOWN, &mut t.down)] {
            if flags & bit != 0 {
                *d = DirectionTransfer::decode(r)?;
            }
        }
        if flags & PATH != 0 {
            t.path = PathCounts::decode(r)?;
        }
        Ok(Some(Box::new(t)))
    }
}

fn flag(bit: u8, set: bool) -> u8 {
    if set { bit } else { 0 }
}

/// A direction of an outbound's flows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct OutboundDirection {
    /// The outbound's seconds by total speed, all its flows together, a
    /// second each; only seconds of at least 64 KiB/s.
    pub rate: Hist,
    /// The fastest second, and how many flows moved at least 64 KiB in
    /// it.
    pub peak_bps: u64,
    pub peak_flows: u32,
    /// Summed over its flows.
    pub stalls: Stalls,
}

impl OutboundDirection {
    fn second(&mut self, bps: u64, bulk_flows: u32) {
        self.rate.add_ms(rate_value(bps), 1);
        if bps > self.peak_bps {
            self.peak_bps = bps;
            self.peak_flows = bulk_flows;
        }
    }
    fn merge(&mut self, other: &OutboundDirection) {
        self.rate.merge(&other.rate, 1);
        if other.peak_bps > self.peak_bps {
            self.peak_bps = other.peak_bps;
            self.peak_flows = other.peak_flows;
        }
        self.stalls.merge(&other.stalls, 1);
    }
    pub fn is_empty(&self) -> bool {
        self.rate.is_empty() && self.peak_bps == 0 && self.stalls.is_empty()
    }
    fn encode(&self, w: &mut Writer) {
        self.rate.encode(w);
        w.uint(self.peak_bps);
        w.uint(u64::from(self.peak_flows));
        self.stalls.encode(w);
    }
    fn decode(r: &mut Reader<'_>) -> io::Result<Self> {
        Ok(OutboundDirection {
            rate: Hist::decode(r)?,
            peak_bps: r.uint()?,
            peak_flows: u32::try_from(r.uint()?)
                .map_err(|_| codec::corrupt("transfer peak flows"))?,
            stalls: Stalls::decode(r)?,
        })
    }
}

/// What the flows of an outbound moved, keyed by network × outbound ×
/// transport whichever group chose it: the five-minute outbound table in
/// memory, and the real flows' and speed tests' rows of the outbound hour
/// table, as `Option<Box<OutboundTransfer>>`. Nothing usual is kept
/// of it, so it only merges at scale 1.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct OutboundTransfer {
    pub up: OutboundDirection,
    pub down: OutboundDirection,
    pub path: PathCounts,
    /// Queueing delay readings in milliseconds, in the stage buckets.
    pub queue: Hist,
}

/// Which way a second's bytes went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Direction {
    Up,
    Down,
}

/// An outbound second counts once its flows moved this many bytes per
/// second, as a flow's second counts as bulk.
const BULK_BYTES_PER_SECOND: u64 = 64 << 10;

impl OutboundTransfer {
    fn direction(&mut self, dir: Direction) -> &mut OutboundDirection {
        match dir {
            Direction::Up => &mut self.up,
            Direction::Down => &mut self.down,
        }
    }
    /// Takes in a second of the outbound: its flows moved `bytes` in
    /// `elapsed_ms` that way, `bulk_flows` of them at least 64 KiB each.
    /// Only seconds of at least 64 KiB/s count. A speed test adds its
    /// seconds the same way.
    pub fn add_second(&mut self, dir: Direction, bytes: u64, elapsed_ms: u64, bulk_flows: u32) {
        let elapsed_ms = elapsed_ms.max(1);
        if u128::from(bytes) * 1000 < u128::from(BULK_BYTES_PER_SECOND) * u128::from(elapsed_ms) {
            return;
        }
        let bps = (u128::from(bytes) * 8000 / u128::from(elapsed_ms)) as u64;
        self.direction(dir).second(bps, bulk_flows);
    }
    /// Takes in a second of one of its flows: stalls, bulk time, path
    /// counts and queueing delay (its speeds count in the outbound's
    /// seconds instead).
    pub fn add_flow(&mut self, delta: &Delta) {
        self.up.stalls.add(&delta.up);
        self.down.stalls.add(&delta.down);
        self.path.merge(&delta.path, 1);
        if let Some(ms) = delta.queue_ms {
            self.queue.add_ms(ms, 1);
        }
    }
    /// Adds `other`: counts and histograms add, the fastest second is the
    /// faster one with its flow count, the earlier one on a tie.
    pub fn merge(&mut self, other: &OutboundTransfer) {
        self.up.merge(&other.up);
        self.down.merge(&other.down);
        self.path.merge(&other.path, 1);
        self.queue.merge(&other.queue, 1);
    }
    pub fn is_empty(&self) -> bool {
        self.up.is_empty() && self.down.is_empty() && self.path.is_empty() && self.queue.is_empty()
    }
    /// A flag byte (up, down, path, queue), then the parts it names; an
    /// empty one, and none, is the single byte 0.
    pub fn encode(transfer: Option<&OutboundTransfer>, w: &mut Writer) {
        let Some(t) = transfer.filter(|t| !t.is_empty()) else {
            w.byte(0);
            return;
        };
        let flags = flag(UP, !t.up.is_empty())
            | flag(DOWN, !t.down.is_empty())
            | flag(PATH, !t.path.is_empty())
            | flag(QUEUE, !t.queue.is_empty());
        w.byte(flags);
        for (bit, d) in [(UP, &t.up), (DOWN, &t.down)] {
            if flags & bit != 0 {
                d.encode(w);
            }
        }
        if flags & PATH != 0 {
            t.path.encode(w);
        }
        if flags & QUEUE != 0 {
            t.queue.encode(w);
        }
    }
    pub fn decode(r: &mut Reader<'_>) -> io::Result<Option<Box<OutboundTransfer>>> {
        let flags = r.byte()?;
        if flags & !(UP | DOWN | PATH | QUEUE) != 0 {
            return Err(codec::corrupt("outbound transfer flags"));
        }
        if flags == 0 {
            return Ok(None);
        }
        let mut t = OutboundTransfer::default();
        for (bit, d) in [(UP, &mut t.up), (DOWN, &mut t.down)] {
            if flags & bit != 0 {
                *d = OutboundDirection::decode(r)?;
            }
        }
        if flags & PATH != 0 {
            t.path = PathCounts::decode(r)?;
        }
        if flags & QUEUE != 0 {
            t.queue = Hist::decode(r)?;
        }
        Ok(Some(Box::new(t)))
    }
}

#[cfg(test)]
mod tests;
