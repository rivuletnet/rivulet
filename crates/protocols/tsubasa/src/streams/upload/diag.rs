//! Opt-in tunnel totals. The most recent writer identifies the transfer,
//! while a shared window and cumulative ACKs can cover multiple flows.
use super::{Ack, Sent, Upload};
use crate::streams::Flow;
use std::{io::Write, time::Duration};
use tokio::time::Instant;

#[derive(Default)]
struct Stall {
    polls: u64,
    since: Option<Instant>,
    elapsed: Duration,
}

impl Stall {
    fn observe(&mut self, blocked: bool) {
        if blocked {
            self.polls += 1;
            self.since.get_or_insert_with(Instant::now);
        } else if let Some(start) = self.since.take() {
            self.elapsed += start.elapsed();
        }
    }

    fn ms(&self, now: Instant) -> u128 {
        (self.elapsed + self.since.map_or(Duration::ZERO, |t| now.duration_since(t))).as_millis()
    }
}

#[derive(Default)]
pub(in crate::streams) struct Stats {
    writer: u64,
    written: u64,
    reported: u64,
    drained: u64,
    peak: usize,
    span: u64,
    window: Stall,
    pinned: Stall,
    flow_credit: u64,
    total_credit: u64,
    reports: u64,
    truncated: u64,
    uncovered: u64,
    entries: u64,
    highest: u64,
    covered: u64,
    samples: u64,
    max_rtt: Duration,
    fast: u64,
    fast_bytes: u64,
    timeouts: u64,
    timeout_bytes: u64,
    tail: u64,
    unconfirmed: u64,
    repeated: u64,
}

impl Stats {
    pub(in crate::streams) fn output(&mut self, id: u64, flow: &Flow, before: u64, total: bool) {
        if flow.sent > before {
            self.writer = id;
            self.written = flow.sent;
        } else if (flow.sent >= flow.limit || total) && flow.pipe.lock().unwrap().write.is_some() {
            self.flow_credit += u64::from(flow.sent >= flow.limit);
            self.total_credit += u64::from(total);
        }
    }

    pub(super) fn blocked(&mut self, full: bool, pinned: bool) {
        self.window.observe(full);
        self.pinned.observe(pinned);
    }

    pub(super) fn issued(&mut self, pending: usize, span: u64) {
        self.peak = self.peak.max(pending);
        self.span = self.span.max(span);
    }

    pub(super) fn retry(&mut self, n: u64, p: &Sent) {
        self.repeated += u64::from(p.attempts > 0);
        if matches!(p.due, super::Retry::Fast(_)) {
            self.fast += 1;
            self.fast_bytes += p.bytes.len() as u64;
        } else {
            self.timeouts += 1;
            self.timeout_bytes += p.bytes.len() as u64;
            if n > self.highest {
                self.tail += 1;
            } else if n >= self.covered {
                self.unconfirmed += 1;
            }
        }
    }

    pub(super) fn ack(
        &mut self,
        ack: &Ack,
        sample: Option<Duration>,
        before: usize,
        upload: &Upload,
        sent: u64,
        now: Instant,
    ) {
        self.reports += 1;
        self.truncated += u64::from(ack.truncated);
        self.uncovered += ack.last + 1 - ack.settled;
        self.entries += ack.stripes.len() as u64;
        self.highest = self.highest.max(ack.last);
        self.covered = self.covered.max(ack.settled);
        if let Some(rtt) = sample {
            self.samples += 1;
            self.max_rtt = self.max_rtt.max(rtt);
        }
        let pending = upload.deadlines.len();
        let drained = pending == 0 && before > 0 && sent - self.drained >= 16384;
        if drained {
            self.drained = sent;
        } else if sent - self.reported < 256 * 1024 {
            return;
        }
        self.reported = sent;
        let _ = writeln!(
            std::io::stderr().lock(),
            "TSUBASA_UPLOAD flow={} flow_bytes={} bytes={} window={} pending={} peak={} span_peak={} full={} full_ms={} pinned={} pinned_ms={} flow_credit={} total_credit={} srtt_us={} min_us={} max_us={} rto_us={} samples={} acks={} truncated={} entries={} uncovered={} last={} settled={} next={} fast={} fast_bytes={} timeout={} timeout_bytes={} tail={} unconfirmed={} repeated={}",
            self.writer,
            self.written,
            sent,
            upload.window,
            pending,
            self.peak,
            self.span,
            self.window.polls,
            self.window.ms(now),
            self.pinned.polls,
            self.pinned.ms(now),
            self.flow_credit,
            self.total_credit,
            upload.smoothed.unwrap_or_default().as_micros(),
            if self.samples == 0 {
                0
            } else {
                upload.minimum.as_micros()
            },
            self.max_rtt.as_micros(),
            upload.timeout().as_micros(),
            self.samples,
            self.reports,
            self.truncated,
            self.entries,
            self.uncovered,
            ack.last,
            ack.settled,
            ack.next,
            self.fast,
            self.fast_bytes,
            self.timeouts,
            self.timeout_bytes,
            self.tail,
            self.unconfirmed,
            self.repeated
        );
    }
}

#[test]
fn retries_distinguish_a_confirmed_gap_from_truncation_and_the_tail() {
    let (_, mut s) = crate::streams::channel(rivulet_core::buf::BufPool::new(1 << 20));
    s.diag = Some(Box::default());
    for _ in 0..5 {
        s.issue(vec![6]);
    }
    // ACK through 4, truncated after stripe 2. Only gap 1 is confirmed.
    s.input(&s.frame(&[0, 7, 13, 4, 0, 4, 3, 2, 0]));
    let stats = s.diag.as_ref().unwrap();
    assert_eq!((stats.truncated, stats.uncovered, stats.fast), (1, 2, 0));
    s.upload.smoothed = Some(Duration::from_millis(250));
    for _ in 0..4 {
        s.retry(s.upload.deadline().unwrap()).unwrap();
    }
    let stats = s.diag.as_ref().unwrap();
    assert_eq!(
        (stats.fast, stats.timeouts, stats.unconfirmed, stats.tail),
        (1, 3, 2, 1)
    );
    assert_eq!((stats.fast_bytes, stats.timeout_bytes), (6, 18));
}
