//! Outstanding stream packets, indexed by number and by retry time.
pub(super) mod diag;
use super::{
    Streams,
    packet::{Ack, put},
};
use std::{collections::BTreeSet, time::Duration};
use tokio::time::Instant;

// One window per tunnel, not per flow. At most ~420 KiB of payload.
// Also bound how long a gap can pin selectively acknowledged stripes
// at the receiver, even if every subsequent packet gets through.
const INITIAL: usize = 64;
const MAX_PENDING: usize = 384;
const MAX_SPAN: u64 = 768;
const MAX_TIMEOUT: Duration = Duration::from_millis(2800);

// A confirmed hole must preempt expired timers, including when the
// receiver has finally advanced past a truncated report.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Retry {
    Fast(Instant),
    Timeout(Instant),
}

pub(super) struct Sent {
    bytes: Vec<u8>,
    sent: Instant,
    pub(super) due: Retry,
    attempts: u8,
    // Only a report covering packets sent after this transmission can
    // establish a new gap. Reordered reports must not burn retry attempts.
    after: u64,
}

pub(super) struct Upload {
    deadlines: BTreeSet<(Retry, u64)>,
    probe_at: Option<Instant>,
    paced: Option<Instant>,
    window: usize,
    smoothed: Option<Duration>,
    minimum: Duration,
    minimum_at: Instant,
    reduced_at: u64,
    highest: u64,
    next: u64,
    grouped_from: u64,
}

impl Default for Upload {
    fn default() -> Self {
        Self {
            deadlines: BTreeSet::new(),
            probe_at: None,
            paced: None,
            window: INITIAL,
            smoothed: None,
            minimum: Duration::MAX,
            minimum_at: Instant::now(),
            reduced_at: 0,
            highest: 0,
            next: 0,
            grouped_from: u64::MAX,
        }
    }
}

impl Upload {
    pub(super) fn deadline(&self) -> Option<Instant> {
        self.deadlines.first().map(|&(retry, _)| match retry {
            Retry::Fast(at) => at,
            Retry::Timeout(at) => self.probe_at.map_or(at, |probe| probe.max(at)),
        })
    }

    // During recovery or queuing, budget both new data and repairs at
    // 1.5 windows per RTT. Keep one UDP batch available and allow for
    // timer granularity, without banking credit while idle.
    fn spacing(&self) -> Duration {
        self.smoothed.unwrap_or_default().min(MAX_TIMEOUT / 2) / (self.window as u32 * 3 / 2)
    }

    fn charge(&mut self, now: Instant) {
        if let Some(at) = self.paced {
            self.paced = Some(at.max(now) + self.spacing());
        }
    }

    pub(super) fn resume_at(&self, now: Instant) -> Option<Instant> {
        let at = self.paced?;
        let spacing = self.spacing();
        let burst = (spacing * 8)
            .max(Duration::from_millis(2))
            .min(spacing * 32);
        (at > now && at - now >= burst).then_some(at)
    }

    // A peer may fit only 32 stripes in a report. Once that hides a
    // gap, pack subsequent flights into eight-member stripes. Never
    // change the membership of packets already issued.
    fn stripe(&self, n: u64) -> u64 {
        if n < self.grouped_from {
            n
        } else {
            n - (n - self.grouped_from) % 8
        }
    }

    fn end(&self, first: u64, sent: u64) -> u64 {
        if first < self.grouped_from {
            first
        } else {
            (first + 7).min(sent)
        }
    }

    fn fast_retry(&self, n: u64, p: &Sent, ack: &Ack, sent: u64) -> bool {
        if matches!(p.due, Retry::Fast(_)) || p.attempts >= 2 || p.after + 3 > ack.last {
            return false;
        }
        if n == ack.next {
            return true;
        }
        let first = self.stripe(n);
        if self.end(first, sent) >= ack.settled {
            return false;
        }
        // A partial stripe has no member bitmap. Repair its known head
        // hole first. Farther ahead, allow one speculative pass, but
        // never replay the whole stripe twice on the strength of a count.
        first < self.grouped_from
            || (first > ack.next && p.attempts == 0)
            || ack
                .stripes
                .binary_search_by_key(&first, |&(k, _)| k)
                .is_err()
    }

    fn timeout(&self) -> Duration {
        self.smoothed.map_or(Duration::from_millis(350), |rtt| {
            (rtt * 2).clamp(Duration::from_millis(50), MAX_TIMEOUT)
        })
    }

    fn feedback(
        &mut self,
        now: Instant,
        sample: Duration,
        last: u64,
        number: u64,
        pending: usize,
        acked: usize,
    ) {
        let rtt = self.smoothed.map_or(sample, |old| (7 * old + sample) / 8);
        self.smoothed = Some(rtt);
        // A stream can survive a network change. Age out the old path's floor.
        if sample <= self.minimum || now.duration_since(self.minimum_at) >= Duration::from_secs(10)
        {
            self.minimum = sample;
            self.minimum_at = now;
        }
        // Grow only on delivery under load. Leave room for delayed reports
        // on a LAN; back off at most once per flight on sustained queuing.
        let delay = rtt.saturating_sub(self.minimum);
        let target = (self.minimum / 4).max(Duration::from_millis(10));
        if delay > target {
            self.paced.get_or_insert(now);
        } else if self.next > last {
            self.paced = None;
        }
        if last > self.reduced_at {
            if delay > target * 2 {
                self.window = (self.window * 3 / 4).max(16);
                self.reduced_at = number;
            } else if delay <= target && pending >= self.window / 2 {
                self.window = (self.window + acked).min(MAX_PENDING);
            }
        }
    }
}

impl Streams {
    pub(super) fn can_send(&mut self) -> bool {
        let full = self.outgoing.len() >= self.upload.window;
        if full && self.diag.is_none() {
            return false;
        }
        let pinned = self
            .outgoing
            .first_key_value()
            .is_some_and(|(&first, _)| self.number + 1 - self.upload.stripe(first) >= MAX_SPAN);
        if let Some(stats) = &mut self.diag {
            stats.blocked(full, pinned);
        }
        !full && !pinned
    }

    pub(super) fn issue(&mut self, body: Vec<u8>) -> Vec<u8> {
        self.number += 1;
        let mut out = Vec::with_capacity(body.len() + 23);
        put(&mut out, self.number);
        let floor = self
            .upload
            .stripe(self.outgoing.keys().next().copied().unwrap_or(self.number));
        put(&mut out, self.number - floor);
        out.extend(body);
        let index = (self.number - self.upload.stripe(self.number)) as u8;
        out.extend([11, index, index]);
        let frame = self.frame(&out);
        let sent = Instant::now();
        let due = Retry::Timeout(sent + self.upload.timeout());
        self.upload.charge(sent);
        self.upload.deadlines.insert((due, self.number));
        self.outgoing.insert(
            self.number,
            Sent {
                bytes: out,
                sent,
                due,
                attempts: 0,
                after: self.number,
            },
        );
        if let Some(stats) = &mut self.diag {
            stats.issued(self.outgoing.len(), self.number + 1 - floor);
        }
        frame
    }

    pub(super) fn retry(&mut self, now: Instant) -> Option<Vec<u8>> {
        let (_, n) = self.upload.deadlines.pop_first()?;
        let p = self.outgoing.get_mut(&n)?;
        if p.attempts >= 8 {
            return None;
        }
        if let Some(stats) = &mut self.diag {
            stats.retry(n, p);
        }
        let timeout = self.upload.timeout();
        if matches!(p.due, Retry::Timeout(_)) {
            // Without cumulative progress, spread probes across the RTT
            // (normally half the timeout), even if every timer expired.
            self.upload.probe_at = Some(now + (timeout / 16).min(Duration::from_millis(50)));
        }
        // Sub-millisecond sleeps can cost a whole round trip on a LAN.
        if self
            .upload
            .smoothed
            .is_some_and(|rtt| rtt >= Duration::from_millis(10))
        {
            self.upload.paced.get_or_insert(now);
        }
        self.upload.charge(now);
        let wait = timeout * (1 << p.attempts);
        p.attempts += 1;
        p.after = self.number;
        p.due = Retry::Timeout(now + wait.min(MAX_TIMEOUT));
        self.upload.deadlines.insert((p.due, n));
        Some(self.frame(&self.outgoing[&n].bytes))
    }

    pub(super) fn acknowledge(&mut self, ack: &Ack, now: Instant) {
        let before = self.outgoing.len();
        // Reordered reports can still supply positive receipts. Neither
        // their gaps nor their timing describe the current flight.
        let stale = ack.last < self.upload.highest || ack.next < self.upload.next;
        let sample = self
            .outgoing
            .get(&ack.last)
            .filter(|p| !stale && ack.last > self.upload.highest && p.attempts == 0)
            .map(|p| now.duration_since(p.sent));
        while self
            .outgoing
            .first_key_value()
            .is_some_and(|(&n, _)| n < ack.next)
        {
            let (n, p) = self.outgoing.pop_first().unwrap();
            self.upload.deadlines.remove(&(p.due, n));
        }
        // Reports can repeat a long prefix already covered by the cumulative ACK.
        if let Some((&first, _)) = self.outgoing.first_key_value() {
            let floor = self.upload.stripe(first);
            let start = ack.stripes.partition_point(|&(n, _)| n < floor);
            for &(n, state) in &ack.stripes[start..] {
                let end = self.upload.end(n, self.number);
                if n != self.upload.stripe(n)
                    || end > ack.last
                    || (state != 0 && u64::from(state) != end - n + 2)
                {
                    continue;
                }
                for i in n..=end {
                    if let Some(p) = self.outgoing.remove(&i) {
                        self.upload.deadlines.remove(&(p.due, i));
                    }
                }
            }
        }
        if ack.next > self.upload.next {
            self.upload.next = ack.next;
            self.upload.probe_at = None;
        }
        self.upload.highest = self.upload.highest.max(ack.last);
        if !stale && ack.truncated && ack.next <= ack.last && self.upload.grouped_from == u64::MAX {
            self.upload.grouped_from = self.number + 1;
        }
        if let Some(rtt) = sample {
            self.upload.feedback(
                now,
                rtt,
                ack.last,
                self.number,
                before,
                before - self.outgoing.len(),
            );
        }

        if let Some(stats) = &mut self.diag {
            stats.ack(ack, sample, before, &self.upload, self.sent, now);
        }

        if self.outgoing.is_empty() {
            self.upload.paced = None;
            self.upload.probe_at = None;
            return;
        }
        if stale {
            return;
        }

        // Only confirmed gaps qualify, never the tail of a truncated report.
        for (&n, p) in self.outgoing.range_mut(..ack.settled) {
            if !self.upload.fast_retry(n, p, ack, self.number) {
                continue;
            }
            self.upload.deadlines.remove(&(p.due, n));
            p.due = Retry::Fast(now);
            self.upload.deadlines.insert((p.due, n));
        }
    }
}

#[cfg(test)]
mod tests;
