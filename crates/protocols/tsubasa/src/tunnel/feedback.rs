//! Authenticated feedback for our sending direction (§5.3).
use crate::control::Report;
use std::time::Duration;
use tokio::time::Instant;

const HISTORY: usize = 512;
const FRESH: Duration = Duration::from_secs(30);

#[derive(Default)]
struct Estimate {
    first: u64,
    last: Option<(u64, u64, Instant)>,
    base: Option<(u64, u64)>,
    loss: Option<u16>,
    rtt_ms: Option<u32>,
    // Only multipath sessions need relative RTTs. Don't allocate a history
    // or take a timestamp per packet for the common single-path case.
    times: Vec<Instant>,
    waiting: Option<Instant>,
    credit: i32,
}

impl Estimate {
    fn observe(&mut self, report: Report, sent: u64, same_path: bool, now: Instant) -> bool {
        let Some((number, received)) =
            report.counts(sent, self.last.map(|(n, count, _)| (n, count)))
        else {
            return false;
        };
        if number < self.first || number >= sent || received == 0 || received > number + 1 {
            return false;
        }
        if let Some((n, count, time)) = self.last {
            if number <= n || received <= count {
                return false;
            }
            if now.duration_since(time) > FRESH {
                self.base = None;
                self.rtt_ms = None;
                self.loss = None;
            }
        }
        self.waiting = None;
        self.last = Some((number, received, now));
        if same_path && !self.times.is_empty() && sent - number <= HISTORY as u64 {
            let start = self.times[number as usize % HISTORY];
            if let Some(rtt) = now.duration_since(start).checked_sub(report.held) {
                let ms = rtt.as_millis().clamp(1, 10_000) as u32;
                self.rtt_ms = Some(self.rtt_ms.map_or(ms, |old| (3 * old + ms + 2) / 4));
            }
        }
        // Difference cumulative counters over a batch. Late packets can
        // bring the number received above the number sent in this interval.
        let (start, count) = *self.base.get_or_insert((number, received));
        let span = number - start;
        if span < 128 {
            return false;
        }
        let missed = span.saturating_sub(received - count);
        let sample = (u128::from(missed) * 1000 / u128::from(span)) as u16;
        self.loss = Some(self.loss.map_or(sample, |old| (3 * old + sample + 2) / 4));
        self.base = Some((number, received));
        true
    }

    fn weight(&self) -> i32 {
        // A small delay floor keeps jitter from dominating on a LAN. Keep
        // a positive share on a worse path so recovery remains observable.
        let cost = 10 + self.rtt_ms.unwrap_or(50) + u32::from(self.loss.unwrap_or(0)) * 2;
        (4096 / cost).max(1) as i32
    }
}

pub(super) struct Feedback {
    paths: Vec<Estimate>,
}

impl Feedback {
    pub(super) fn new(count: usize) -> Self {
        let paths = (0..count)
            .map(|_| Estimate {
                times: if count > 1 {
                    vec![Instant::now(); HISTORY]
                } else {
                    Vec::new()
                },
                ..Estimate::default()
            })
            .collect();
        Self { paths }
    }

    pub(super) fn replaced(&mut self, index: usize, first: u64) {
        let path = &mut self.paths[index];
        *path = Estimate {
            first,
            times: std::mem::take(&mut path.times),
            ..Estimate::default()
        };
    }

    pub(super) fn sent(&mut self, path: usize, number: u64, expects_report: bool) {
        if self.paths.len() > 1 {
            let now = Instant::now();
            self.paths[path].times[number as usize % HISTORY] = now;
            if expects_report {
                self.paths[path].waiting.get_or_insert(now);
            }
        }
    }

    pub(super) fn observe(&mut self, report: Report, sent: u64, via: usize, now: Instant) -> bool {
        self.paths[report.path].observe(report, sent, via == report.path, now)
    }

    pub(super) fn answered(&self, index: usize, now: Instant) -> bool {
        let path = &self.paths[index];
        path.last
            .is_some_and(|(_, _, at)| now.duration_since(at) <= FRESH)
            && path
                .waiting
                .is_none_or(|t| now.duration_since(t) <= Duration::from_secs(2))
    }

    pub(super) fn loss(&self, now: Instant) -> Option<u16> {
        let mut total = 0;
        let mut sum = 0;
        for path in &self.paths {
            if let Some(loss) = path.loss
                && path
                    .last
                    .is_some_and(|(_, _, at)| now.duration_since(at) <= FRESH)
            {
                let weight = path.weight() as u32;
                total += weight;
                sum += u32::from(loss) * weight;
            }
        }
        sum.checked_div(total).map(|v| v as u16)
    }

    // Smooth weighted round robin. Until a second path proves reachable,
    // prefer the path that completed the handshake. Keepalives use all paths.
    pub(super) fn choose(&mut self, live: impl Fn(usize) -> bool, now: Instant) -> Option<usize> {
        if self.paths.len() == 1 {
            return live(0).then_some(0);
        }
        let mut best = None;
        let mut highest = i32::MIN;
        let mut total = 0;
        for (i, path) in self.paths.iter_mut().enumerate() {
            if !live(i)
                || path
                    .waiting
                    .is_some_and(|at| now.duration_since(at) > Duration::from_secs(2))
            {
                path.credit = 0;
                continue;
            }
            let weight = match path.last {
                Some((_, _, at)) if now.duration_since(at) <= FRESH => path.weight(),
                None if i == 0 => path.weight(),
                _ => {
                    path.credit = 0;
                    continue;
                }
            };
            total += weight;
            path.credit += weight;
            if path.credit > highest {
                best = Some(i);
                highest = path.credit;
            }
        }
        if let Some(i) = best {
            self.paths[i].credit -= total;
            Some(i)
        } else {
            (0..self.paths.len()).find(|&i| live(i))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(path: usize, n: u64, packets: u64) -> Report {
        Report {
            path,
            bytes: 0,
            short: false,
            counter: ((path as u64) << 56) | n,
            packets,
            held: Duration::ZERO,
        }
    }

    #[test]
    fn cumulative_loss_ignores_reordering_stale_and_impossible_counts() {
        let mut f = Feedback::new(1);
        let now = Instant::now();
        for (n, count) in [
            (0, 1),
            (90, 82),
            (89, 83),
            (200, 160),
            (120, 100),
            (115, 116),
        ] {
            assert!(!f.observe(report(0, n, count), 129, 0, now));
        }
        assert_eq!(f.loss(now), None);
        assert!(f.observe(report(0, 128, 113), 129, 0, now));
        assert_eq!(f.loss(now), Some(125));
        assert!(!f.observe(report(0, 128, 114), 129, 0, now));
        let later = now + FRESH + Duration::from_secs(1);
        assert_eq!(f.loss(later), None);
        f.observe(report(0, 300, 285), 301, 0, later);
        assert_eq!(f.loss(later), None);
    }

    #[test]
    fn short_reports_cross_a_wrap_on_the_reported_path_only() {
        let mut f = Feedback::new(2);
        let now = Instant::now();
        let wrap = 1 << 24;
        let short = |counter, packets| Report {
            short: true,
            counter,
            ..report(1, 0, packets)
        };
        assert!(!f.observe(short(wrap - 64, wrap - 64), wrap + 65, 0, now));
        assert!(f.observe(short(64, 48), wrap + 65, 0, now));
        assert!(!f.observe(short(wrap - 32, wrap - 32), wrap + 65, 0, now));
        assert!(!f.observe(short(65, 67), wrap + 66, 0, now));
        assert_eq!(f.paths[1].last, Some((wrap + 64, wrap + 48, now)));
        assert_eq!(f.paths[1].loss, Some(125));
        assert_eq!(f.paths[1].rtt_ms, None);
        assert_eq!(f.paths[0].last, None);

        f.replaced(1, wrap + 80);
        assert!(!f.observe(short(79, 63), wrap + 81, 1, now));
        assert!(f.paths[1].last.is_none());
        f.observe(short(80, 64), wrap + 81, 1, now);
        assert_eq!(f.paths[1].last, Some((wrap + 80, wrap + 64, now)));
    }

    #[test]
    fn replacing_a_socket_forgets_only_its_estimate_and_ignores_late_reports() {
        let mut f = Feedback::new(2);
        let now = Instant::now();
        for i in 0..2 {
            f.observe(report(i, 0, 1), 1, i, now);
            assert!(f.observe(report(i, 128, 65), 129, i, now));
        }
        f.replaced(1, 200);
        f.observe(report(1, 199, 80), 201, 1, now);
        assert!(f.paths[1].last.is_none());
        assert_eq!(f.paths[1].loss, None);
        assert_eq!(f.paths[0].loss, Some(500));
        f.observe(report(1, 200, 81), 201, 0, now);
        assert!(f.observe(report(1, 328, 209), 329, 0, now));
        assert_eq!(f.paths[1].loss, Some(0));
    }

    #[test]
    fn path_reports_can_travel_on_a_different_path() {
        let mut f = Feedback::new(2);
        let now = Instant::now();
        assert_eq!(f.choose(|_| true, now), Some(0));
        f.observe(report(1, 0, 1), 1, 0, now);
        f.observe(report(1, 128, 65), 129, 0, now);
        assert_eq!(f.paths[1].rtt_ms, None);
        assert_eq!(f.paths[1].loss, Some(500));
        assert_eq!(f.paths[0].loss, None);
        let slow = (0..100)
            .filter(|_| f.choose(|_| true, now) == Some(1))
            .count();
        assert!((1..15).contains(&slow));
        assert_eq!(f.choose(|i| i == 1, now), Some(1));
        assert_eq!(f.choose(|_| false, now), None);
    }

    #[test]
    fn subtracts_receiver_delay_and_stops_using_a_silent_path_until_it_recovers() {
        let mut f = Feedback::new(2);
        let start = Instant::now();
        let now = start + Duration::from_millis(100);
        for i in 0..2 {
            f.paths[i].times[0] = start;
            let mut r = report(i, 0, 1);
            if i == 1 {
                r.held = Duration::from_millis(90);
            }
            f.observe(r, 1, i, now);
        }
        assert_eq!(f.paths[1].rtt_ms, Some(10));
        let fast = (0..100)
            .filter(|_| f.choose(|_| true, now) == Some(1))
            .count();
        assert!(fast > 75);
        f.sent(1, 1, true);
        let later = now + Duration::from_secs(3);
        for _ in 0..10 {
            assert_eq!(f.choose(|_| true, later), Some(0));
        }
        f.observe(report(1, 1, 2), 2, 1, later);
        assert!((0..50).any(|_| f.choose(|_| true, later) == Some(1)));
    }
}
