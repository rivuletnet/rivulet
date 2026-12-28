//! What a flow's transfer did once it was connected: bulk transfer rates and
//! stalls (which also gives the measurements the constants rest on).
//!
//! The relay records, per direction, when payload last moved ([`Moves`]):
//! one relaxed load and store per chunk, on the clock reading the relay
//! already takes for its idle timeout. Only when a direction resumes after
//! [`GAP_MIN_MS`] of silence does it write a gap record. Everything else
//! happens in the once-a-second traffic sample ([`Tracker`]), which runs
//! only while payload moves: it follows bulk runs and judges each gap.
//!
//! - A **bulk second** is a sampling interval in which a direction moved
//!   at least [`BULK_BYTES`].
//! - A **bulk run** is at least [`RUN_TICKS`] consecutive bulk seconds
//!   moving at least [`RUN_BYTES`]. Its rate leaves out its first and last
//!   intervals, which are partial (and the first holds slow start).
//! - A **stall** is a gap in a direction that (1) lasts at least
//!   [`stall_threshold`], (2) starts right after a bulk second, (3) was not
//!   ended by a new request: the other direction did not move within
//!   [`prompt_window`] before it ended, (4) ends in a bulk second and (5)
//!   lasts at most [`STALL_MAX_MS`]. A gap still open when the flow ends
//!   because the remote end failed counts as an unrecovered stall if it
//!   meets (1), (2), (3) and (5).
//! - A sustained drop in the rate of a continuous transfer is tracked
//!   separately from pauses. Neither determines which hop caused it.
use rivulet_control::types::{FlowRateDrop, FlowTransfer, FlowTransferDirection};
use std::{
    sync::atomic::{AtomicU32, AtomicU64, Ordering},
    time::Duration,
};

/// Silence after which a direction's next movement records a gap. Loss
/// alone leaves gaps of at most about 160 ms downstream and 650 ms
/// upstream (1–3 % loss, measured with netem).
pub(crate) const GAP_MIN_MS: u32 = 500;
/// A bulk second moves at least this much (about 0.5 Mbit/s): push
/// channels, keepalives and interactive traffic move a few kilobytes.
pub(crate) const BULK_BYTES: u64 = 64 << 10;
/// A bulk run lasts at least this many sampling intervals...
pub(crate) const RUN_TICKS: u32 = 3;
/// ...and moves at least this much.
pub(crate) const RUN_BYTES: u64 = 1 << 20;
/// A stall lasts at least this long, or four round trips on the path if
/// that is longer.
const STALL_MIN_MS: u32 = 1000;
/// A movement of the other direction this long before a gap ended (or
/// four round trips) asked for what ended it: a new request.
const PROMPT_MIN_MS: u32 = 500;
/// Longer gaps are not stalls: retransmission timeouts recover a 10 s
/// outage within about 25 s; beyond that it is an application's pause.
pub(crate) const STALL_MAX_MS: u32 = 60_000;

/// The direction a flow's payload moves in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Dir {
    /// From the client toward the destination.
    Up = 0,
    /// From the destination back to the client.
    Down = 1,
}

impl Dir {
    fn other(self) -> Dir {
        match self {
            Dir::Up => Dir::Down,
            Dir::Down => Dir::Up,
        }
    }
}

/// When each direction last moved, and its latest gap; written by the
/// relay. Times are milliseconds on the flow's activity clock
/// ([`crate::relay::Activity`]), zero for never.
#[derive(Debug, Default)]
pub(crate) struct Moves {
    lanes: [Lane; 2],
    /// Of a stream; of a datagram session only its first handshake.
    pub turns: Turns,
}

/// An upload of at least this much asks for something. The control frames
/// of HTTP/2 in a TLS record of their own (an acknowledged ping or settings,
/// one or two window updates) take 31 to 48 bytes, and nothing answers them.
const ASKS: u64 = 64;
/// An answer is complete enough to be one from this many bytes on: about a
/// packet, more than a session ticket or an acknowledgement.
const ANSWERS: u32 = 1200;

/// How long the requests on a stream wait for their answers, whatever the
/// protocol: what goes up asks, what comes down answers. Datagrams do so
/// only as a QUIC handshake, which is padded to a full packet both ways. Times as in
/// [`Moves`]. Sixteen bytes a flow; a chunk up stores twice, one down only
/// loads once unless an answer is awaited.
#[derive(Debug, Default)]
pub(crate) struct Turns {
    /// When the request not answered yet left; zero for none.
    asked: AtomicU32,
    /// The bytes that came since.
    got: AtomicU32,
    /// The longest wait since the last [`Turns::take`], plus one.
    worst: AtomicU32,
    /// The request last told of as unanswered, by when it left. It waits for
    /// a word, not for an answer: any ends the silence.
    told: AtomicU32,
}

impl Turns {
    /// `n` bytes moved in `dir` at `at`.
    #[inline]
    pub fn moved(&self, dir: Dir, at: u32, n: u64) {
        if dir == Dir::Up {
            if n >= ASKS {
                self.asked.store(at.max(1), Ordering::Relaxed);
                self.got.store(0, Ordering::Relaxed);
            }
            return;
        }
        let asked = self.asked.load(Ordering::Relaxed);
        if asked != 0 {
            self.came(asked, at, n);
        }
    }
    fn came(&self, asked: u32, at: u32, n: u64) {
        let got = u64::from(self.got.load(Ordering::Relaxed)) + n;
        let got = u32::try_from(got).unwrap_or(u32::MAX);
        self.got.store(got, Ordering::Relaxed);
        if got >= ANSWERS || self.told.load(Ordering::Relaxed) == asked {
            self.asked.store(0, Ordering::Relaxed);
            self.worst
                .fetch_max(silence(asked, at).saturating_add(1), Ordering::Relaxed);
        }
    }
    /// The longest an answer took since the last call, in milliseconds.
    pub fn take(&self) -> Option<u32> {
        self.worst.swap(0, Ordering::Relaxed).checked_sub(1)
    }
    /// How long a request has waited at `at` without a word.
    pub fn waiting(&self, at: u32) -> Option<u32> {
        let asked = self.asked.load(Ordering::Relaxed);
        (asked != 0 && self.got.load(Ordering::Relaxed) == 0).then(|| silence(asked, at))
    }
    /// The same, until it is told of.
    pub fn unanswered(&self, at: u32) -> Option<u32> {
        let told = self.told.load(Ordering::Relaxed);
        self.waiting(at)
            .filter(|_| told != self.asked.load(Ordering::Relaxed))
    }
    /// The request that waits is told of as unanswered.
    pub fn tell(&self) {
        self.told
            .store(self.asked.load(Ordering::Relaxed), Ordering::Relaxed);
    }
}

#[derive(Debug, Default)]
struct Lane {
    last: AtomicU32,
    /// The latest gap, [`Gap::pack`]ed; zero for none.
    gap: AtomicU64,
}

impl Moves {
    /// `dir` moved payload at `at`.
    #[inline]
    pub fn moved(&self, dir: Dir, at: u32) {
        let lane = &self.lanes[dir as usize];
        let at = at.max(1);
        let last = lane.last.load(Ordering::Relaxed);
        if last != 0 && silence(last, at) >= GAP_MIN_MS {
            self.resumed(dir, last, at);
        }
        lane.last.store(at, Ordering::Relaxed);
    }
    #[cold]
    fn resumed(&self, dir: Dir, last: u32, at: u32) {
        let other = self.lanes[dir.other() as usize]
            .last
            .load(Ordering::Relaxed);
        let gap = Gap {
            end: at,
            len: silence(last, at),
            since_other: if other == 0 {
                u32::MAX
            } else {
                silence(other, at)
            },
        };
        self.lanes[dir as usize]
            .gap
            .store(gap.pack(), Ordering::Relaxed);
    }
    /// When `dir` last moved, if it did.
    pub fn last(&self, dir: Dir) -> Option<u32> {
        Some(self.lanes[dir as usize].last.load(Ordering::Relaxed)).filter(|&at| at != 0)
    }
    fn gap(&self, dir: Dir) -> u64 {
        self.lanes[dir as usize].gap.load(Ordering::Relaxed)
    }
    /// The latest gap of `dir`, if it had one.
    #[cfg(test)]
    pub fn latest_gap(&self, dir: Dir) -> Option<Gap> {
        Gap::unpack(self.gap(dir))
    }
}

/// Milliseconds from `from` to `to` on a clock that wraps; zero when `to`
/// is not after `from` (the other direction's task may be a moment ahead).
fn silence(from: u32, to: u32) -> u32 {
    let d = to.wrapping_sub(from);
    if d >= 1 << 31 { 0 } else { d }
}

/// A silence of a direction that ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Gap {
    /// When the direction moved again.
    pub end: u32,
    /// How long it was silent.
    pub len: u32,
    /// How long before `end` the other direction last moved.
    pub since_other: u32,
}

impl Gap {
    /// One word, so a reader never sees parts of two gaps: the end, then
    /// the length and the time since the other direction moved, each
    /// saturating at about 65 s (longer than any stall).
    fn pack(self) -> u64 {
        let sat = |ms: u32| u64::from(ms.min(u32::from(u16::MAX)));
        u64::from(self.end) << 32 | sat(self.len) << 16 | sat(self.since_other)
    }
    fn unpack(word: u64) -> Option<Gap> {
        (word != 0).then_some(Gap {
            end: (word >> 32) as u32,
            len: (word >> 16 & 0xffff) as u32,
            since_other: (word & 0xffff) as u32,
        })
    }
    fn start(&self) -> u32 {
        self.end.wrapping_sub(self.len)
    }
}

/// How long a gap must last to be a stall on a path with round trip `rtt`.
pub(crate) fn stall_threshold(rtt: Option<Duration>) -> u32 {
    STALL_MIN_MS.max(four_round_trips(rtt))
}

/// How long before a gap ends the other direction's movement counts as the
/// request that ended it.
pub(crate) fn prompt_window(rtt: Option<Duration>) -> u32 {
    PROMPT_MIN_MS.max(four_round_trips(rtt))
}

fn four_round_trips(rtt: Option<Duration>) -> u32 {
    rtt.map_or(0, |rtt| {
        u32::try_from(rtt.as_millis().saturating_mul(4)).unwrap_or(u32::MAX)
    })
}

/// One sampling interval of a flow, as the traffic sample sees it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Tick {
    /// Bytes moved upward and downward in the interval.
    pub bytes: [u64; 2],
    /// Its length; `None` for the last, partial one when the flow ends.
    pub elapsed_ms: Option<u64>,
    /// Its end on the flow's activity clock.
    pub at: u32,
}

/// What the sample follows of a flow's transfer, per direction; kept in
/// the flow's meter.
#[derive(Debug, Default)]
pub(crate) struct Tracker {
    dirs: [Direction; 2],
}

#[derive(Debug, Default)]
struct Direction {
    run: Run,
    /// The end of the interval after the latest bulk second (or of the
    /// bulk second itself while it is the latest interval): a gap that
    /// starts by then started right after bulk transfer.
    bulk_reach: Option<u32>,
    /// The latest interval was a bulk second.
    was_bulk: bool,
    /// The gap record already looked at.
    seen: u64,
    /// The gap in `seen` needs the next interval to confirm a bulk resumption.
    waiting: bool,
    totals: Totals,
    /// Allocated only after consecutive bulk intervals, off the relay path.
    rates: Option<Box<slowdown::Rates>>,
}

#[derive(Debug, Default)]
struct Run {
    ticks: u32,
    bytes: u64,
    ms: u64,
    /// The latest interval, interior once another bulk second follows it.
    last: Option<(u64, u64)>,
    interior_bytes: u64,
    interior_ms: u64,
    peak_bps: u64,
}

/// A direction's transfer over the flow's life.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Totals {
    /// Time in bulk runs.
    pub bulk_ms: u64,
    /// Bytes and time of the interior intervals of bulk runs.
    pub interior_bytes: u64,
    pub interior_ms: u64,
    /// The fastest interior interval, in bits per second.
    pub peak_bps: u64,
    pub stalls: u32,
    pub stall_ms: u64,
    /// Stalls the flow ended in.
    pub unrecovered: u32,
}

impl Totals {
    /// The rate of the bulk runs' interior, in bits per second.
    pub fn rate_bps(&self) -> Option<u64> {
        (self.interior_ms > 0).then(|| bits_per_second(self.interior_bytes, self.interior_ms))
    }
    fn is_empty(&self) -> bool {
        self.bulk_ms == 0 && self.stalls == 0
    }
    fn to_wire(self, slowdown: Option<FlowRateDrop>) -> Option<FlowTransferDirection> {
        (!self.is_empty()).then(|| FlowTransferDirection {
            bulk_ms: self.bulk_ms,
            rate_bps: self.rate_bps(),
            peak_bps: (self.peak_bps > 0).then_some(self.peak_bps),
            stalls: self.stalls,
            stall_ms: self.stall_ms,
            unrecovered: self.unrecovered,
            slowdown,
        })
    }
}

fn bits_per_second(bytes: u64, ms: u64) -> u64 {
    (u128::from(bytes) * 8000 / u128::from(ms.max(1))) as u64
}

impl Tracker {
    /// Takes in one sampling interval: the gaps that ended in it and the
    /// bytes it moved. `rtt` is the path's round trip, asked for only when
    /// a gap needs judging.
    pub fn tick(&mut self, moves: &Moves, tick: Tick, rtt: impl Fn() -> Option<Duration>) {
        for dir in [Dir::Up, Dir::Down] {
            let bytes = tick.bytes[dir as usize];
            let state = &mut self.dirs[dir as usize];
            let word = moves.gap(dir);
            let gap = word != state.seen;
            if gap {
                // A second gap breaks continuity. Its response cannot
                // confirm that a small message resumed the earlier one.
                state.waiting = false;
                state.seen = word;
                if let Some(gap) = Gap::unpack(word) {
                    state.judge(gap, bytes, &rtt);
                }
            } else {
                state.judge_waiting(bytes, moves, dir);
            }
            match tick.elapsed_ms {
                Some(ms) => state.interval(bytes, ms, tick.at, gap),
                None => state.end_run(bytes >= BULK_BYTES),
            }
        }
    }
    /// Takes in the flow's last, partial interval when it ends; with
    /// `remote_failed`, a qualifying gap still open is an unrecovered stall.
    pub fn finish(
        &mut self,
        moves: &Moves,
        bytes: [u64; 2],
        at: u32,
        remote_failed: bool,
        rtt: impl Fn() -> Option<Duration>,
    ) {
        self.tick(
            moves,
            Tick {
                bytes,
                elapsed_ms: None,
                at,
            },
            &rtt,
        );
        if !remote_failed {
            return;
        }
        for dir in [Dir::Up, Dir::Down] {
            let Some(last) = moves.last(dir) else {
                continue;
            };
            let gap = Gap {
                end: at,
                len: silence(last, at),
                since_other: moves.last(dir.other()).map_or(u32::MAX, |o| silence(o, at)),
            };
            let state = &mut self.dirs[dir as usize];
            if state.qualifies(gap, &rtt) {
                state.stalled(gap.len);
                state.totals.unrecovered += 1;
            }
        }
    }
    pub fn totals(&self, dir: Dir) -> Totals {
        let state = &self.dirs[dir as usize];
        let mut totals = state.totals;
        // Snapshot a qualifying run without committing it to the lifetime
        // totals. A read never changes the next sample or the final result.
        state.run.add_to(&mut totals);
        totals
    }
    /// Match a list filter without serializing a snapshot for every active flow.
    pub fn has_issue(&self) -> bool {
        self.dirs
            .iter()
            .any(|d| d.totals.stalls != 0 || d.rates.as_ref().is_some_and(|r| r.latest.is_some()))
    }

    /// What the flow's transfer did, with `path` (what was read of the
    /// path its connection runs over), for its wire records.
    pub fn to_wire(
        &self,
        path: Option<rivulet_control::types::FlowTransferPath>,
    ) -> Option<Box<FlowTransfer>> {
        let direction = |dir| {
            let rates = self.dirs[dir as usize].rates.as_deref();
            self.totals(dir)
                .to_wire(rates.and_then(|r| r.latest.clone()))
        };
        let up = direction(Dir::Up);
        let down = direction(Dir::Down);
        (up.is_some() || down.is_some() || path.is_some())
            .then(|| Box::new(FlowTransfer { up, down, path }))
    }
}

impl Direction {
    fn judge_waiting(&mut self, bytes: u64, moves: &Moves, dir: Dir) {
        // A request after a small message can account for the following
        // bulk even if they were too close together to record a new gap.
        if std::mem::take(&mut self.waiting)
            && bytes >= BULK_BYTES
            && let Some(gap) = Gap::unpack(self.seen)
            && moves
                .last(dir.other())
                .is_none_or(|at| silence(gap.end, at) == 0)
        {
            self.stalled(gap.len);
        }
    }
    /// Conditions 1, 2, 3 and 5 of a stall; judged before this interval's
    /// bytes change the bulk state, which is that of before the gap.
    fn qualifies(&self, gap: Gap, rtt: &impl Fn() -> Option<Duration>) -> bool {
        // The gap started no later than the reach of the latest bulk second.
        let after_bulk = self
            .bulk_reach
            .is_some_and(|reach| reach.wrapping_sub(gap.start()) < 1 << 31);
        if !after_bulk || gap.len > STALL_MAX_MS {
            return false;
        }
        let rtt = rtt();
        gap.len >= stall_threshold(rtt) && gap.since_other >= prompt_window(rtt)
    }
    fn judge(&mut self, gap: Gap, bytes: u64, rtt: &impl Fn() -> Option<Duration>) {
        if !self.qualifies(gap, rtt) {
            return;
        }
        if bytes >= BULK_BYTES {
            self.stalled(gap.len);
        } else {
            self.waiting = true;
        }
    }
    fn stalled(&mut self, len: u32) {
        self.totals.stalls += 1;
        self.totals.stall_ms += u64::from(len);
    }
    fn interval(&mut self, bytes: u64, ms: u64, at: u32, gap: bool) {
        if bytes >= BULK_BYTES {
            self.bulk_reach = Some(at);
            self.was_bulk = true;
            let run = &mut self.run;
            if let Some((b, m)) = run.last.take()
                && run.ticks >= 2
            {
                run.interior_bytes += b;
                run.interior_ms += m;
                run.peak_bps = run.peak_bps.max(bits_per_second(b, m));
            }
            run.ticks += 1;
            run.bytes += bytes;
            run.ms += ms;
            run.last = Some((bytes, ms));
        } else {
            if self.was_bulk {
                self.bulk_reach = Some(at);
                self.was_bulk = false;
            }
            self.end_run(false);
        }
        // Ignore slow start, discontinuities and atypically timed samples,
        // including the first one after the sampler was delayed.
        if self.run.ticks > 1 && !gap && (750..=1250).contains(&ms) {
            self.rates
                .get_or_insert_with(Default::default)
                .sample(bytes, ms, self.run.qualifies());
        } else if let Some(rates) = &mut self.rates {
            rates.reset();
        }
    }
    /// Ends the current run; `continued` when the interval after its last
    /// one was still bulk transfer (the flow ended mid-run), which makes
    /// that last interval interior.
    fn end_run(&mut self, continued: bool) {
        let mut run = std::mem::take(&mut self.run);
        if continued
            && run.ticks >= 2
            && let Some((b, m)) = run.last
        {
            run.interior_bytes += b;
            run.interior_ms += m;
            run.peak_bps = run.peak_bps.max(bits_per_second(b, m));
        }
        run.add_to(&mut self.totals);
    }
}

impl Run {
    fn qualifies(&self) -> bool {
        self.ticks >= RUN_TICKS && self.bytes >= RUN_BYTES
    }

    fn add_to(&self, totals: &mut Totals) {
        if self.qualifies() {
            totals.bulk_ms += self.ms;
            totals.interior_bytes += self.interior_bytes;
            totals.interior_ms += self.interior_ms;
            totals.peak_bps = totals.peak_bps.max(self.peak_bps);
        }
    }
}

pub(crate) mod path;
mod slowdown;

#[cfg(test)]
mod tests;
