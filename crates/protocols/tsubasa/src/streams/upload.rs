//! Outstanding stream packets, indexed by number and by retry time.
pub(super) mod diag;
use super::{
    Streams,
    packet::{Ack, put},
};
use std::{collections::BTreeSet, time::Duration};
use tokio::time::Instant;

// One window per tunnel, not per flow. Start small and grow on delivery
// up to about 1.6 MiB of outstanding payload per busy tunnel.
// Also bound how long a gap can pin selectively acknowledged stripes
// at the receiver, even if every subsequent packet gets through.
const INITIAL: usize = 64;
const MAX_PENDING: usize = 1536;
const MAX_SPAN: u64 = 2 * MAX_PENDING as u64;
const RETRIES: u8 = 8;
const MAX_TIMEOUT: Duration = Duration::from_millis(2800);

pub(super) struct Sent {
    bytes: Vec<u8>,
    sent: Instant,
    pub(super) due: Instant,
    attempts: u8,
    fast: bool,
    probed: bool,
    // Only a report covering packets sent after this transmission can
    // establish a new gap. Reordered reports must not burn retry attempts.
    after: u64,
}

pub(super) struct Upload {
    deadlines: BTreeSet<(Instant, u64)>,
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
        self.deadlines.first().map(|&(time, _)| time)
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
        let due = sent + self.upload.timeout();
        self.upload.deadlines.insert((due, self.number));
        self.outgoing.insert(
            self.number,
            Sent {
                bytes: out,
                sent,
                due,
                attempts: 0,
                fast: false,
                probed: false,
                after: self.number,
            },
        );
        if let Some(stats) = &mut self.diag {
            stats.issued(self.outgoing.len(), self.number + 1 - floor);
        }
        frame
    }

    pub(super) fn retry(&mut self, now: Instant) -> Option<Vec<u8>> {
        let &(_, n) = self.upload.deadlines.first()?;
        let p = self.outgoing.get_mut(&n)?;
        if p.attempts >= RETRIES {
            return None;
        }
        self.upload.deadlines.pop_first();
        if let Some(stats) = &mut self.diag {
            stats.retry(n, p);
        }
        p.fast = false;
        let wait = self.upload.timeout() * (1 << p.attempts);
        p.sent = now;
        p.attempts += 1;
        p.after = self.number;
        p.due = now + wait.min(MAX_TIMEOUT);
        self.upload.deadlines.insert((p.due, n));
        Some(self.frame(&self.outgoing[&n].bytes))
    }

    // The retry budget normally terminates the driver. A silent path may
    // instead be probed while the original numbered packet stays pending.
    pub(crate) fn stalled(&self, heard: Instant) -> bool {
        !self.ended
            && self.upload.deadlines.first().is_some_and(|&(due, n)| {
                let packet = &self.outgoing[&n];
                due <= Instant::now()
                    && packet.attempts >= RETRIES
                    && !packet.probed
                    && heard <= packet.sent
            })
    }

    pub(crate) fn resume(&mut self, limit: usize) -> bool {
        // A numbered packet cannot be split or renumbered. Do not cycle
        // through successful probes and failed sends on a smaller route.
        if self.outgoing.values().any(|p| p.bytes.len() + 7 > limit) {
            return false;
        }
        // Only unacknowledged packets can be issued again. Keep their bytes,
        // numbers, stripe membership, flow offsets and credit unchanged.
        let now = Instant::now();
        self.upload.deadlines.clear();
        for (&n, packet) in &mut self.outgoing {
            // A peer answering only keepalives cannot reset the retry
            // budget indefinitely for this same gap.
            packet.probed |= packet.attempts >= RETRIES;
            packet.attempts = 0;
            packet.sent = now;
            packet.due = now;
            self.upload.deadlines.insert((now, n));
        }
        self.report |= self.received.last != 0;
        true
    }

    pub(super) fn acknowledge(&mut self, ack: &Ack, now: Instant) {
        let before = self.outgoing.len();
        // A late report can acknowledge more bytes, but its gaps and
        // timing no longer describe the current flight.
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
        self.upload.next = self.upload.next.max(ack.next);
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

        if stale {
            return;
        }
        // Only confirmed gaps qualify, never the tail of a truncated report.
        for (&n, p) in self.outgoing.range_mut(..ack.settled) {
            if n != ack.next && self.upload.end(self.upload.stripe(n), self.number) >= ack.settled {
                continue;
            }
            if p.attempts < 2 && p.after + 3 <= ack.last && p.due > now {
                self.upload.deadlines.remove(&(p.due, n));
                p.fast = true;
                p.due = now;
                self.upload.deadlines.insert((now, n));
            }
        }
    }
}

#[cfg(test)]
mod tests;
