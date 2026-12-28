//! Rate changes within a single uninterrupted bulk transfer. A previous
//! peak or a different connection is not comparable. No inference about
//! the application, the peer or the network follows from throughput alone.
use super::bits_per_second;
use rivulet_control::types::FlowRateDrop;

/// Three consecutive samples at no more than a third of the earlier
/// rate. Require three seconds too, in case ticks were slightly short.
const RATIO: u64 = 3;
const MIN_TICKS: u8 = 3;
const MIN_MS: u64 = 3000;

#[derive(Debug, Default)]
pub(super) struct Rates {
    /// Three samples for the baseline plus one possible transition.
    previous: [u64; 4],
    /// Zero until a slower sequence starts. Freeze the reference then.
    before_bps: u64,
    bytes: u64,
    ms: u64,
    ticks: u8,
    /// Keep the last confirmed observation across recovery and pauses.
    pub(super) latest: Option<FlowRateDrop>,
}

/// The median of three positive rates whose largest is at most 1.5 times
/// their smallest. A single burst cannot set a high reference.
fn stable(mut rates: [u64; 3]) -> Option<u64> {
    rates.sort_unstable();
    let [low, mid, high] = rates;
    (low != 0 && high - low <= low / 2).then_some(mid)
}

impl Rates {
    pub(super) fn reset(&mut self) {
        *self = Self {
            latest: self.latest.take(),
            ..Self::default()
        };
    }

    pub(super) fn sample(&mut self, bytes: u64, ms: u64, bulk: bool) {
        let bps = bits_per_second(bytes, ms);
        if self.before_bps != 0 && bps > self.before_bps / RATIO {
            self.reset();
        }
        if self.before_bps == 0 {
            let [a, b, c, d] = self.previous;
            // A change halfway through a tick leaves one mixed reading
            // between the two rates. It counts toward neither duration.
            let before = stable([b, c, d])
                .or_else(|| stable([a, b, c]).filter(|&rate| d > rate / RATIO && d < rate));
            let Some(before) = before.filter(|rate| bps <= rate / RATIO) else {
                self.previous = [b, c, d, bps];
                return;
            };
            self.before_bps = before;
        }
        self.bytes = self.bytes.saturating_add(bytes);
        self.ms = self.ms.saturating_add(ms);
        self.ticks = self.ticks.saturating_add(1);
        if bulk && self.ticks >= MIN_TICKS && self.ms >= MIN_MS {
            self.latest = Some(FlowRateDrop {
                before_bps: self.before_bps,
                after_bps: bits_per_second(self.bytes, self.ms),
                duration_ms: self.ms,
            });
        }
    }
}
