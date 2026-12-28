use std::collections::VecDeque;
use std::fmt::{Debug, Display, Formatter};

use super::min_max::MinMax;
use crate::{Duration, Instant};

/// Estimates the path's bandwidth from how fast it delivers, as in
/// <https://datatracker.ietf.org/doc/html/draft-cheng-iccrg-delivery-rate-estimation>:
/// each sample covers what was delivered between the sending of a packet and its acknowledgement,
/// about a round trip, over which bunched acknowledgements even out.
#[derive(Clone, Debug, Default)]
pub(crate) struct BandwidthEstimation {
    total_acked: u64,
    /// When `total_acked` last grew
    acked_time: Option<Instant>,
    /// The state at each time packets were sent, oldest first
    sent: VecDeque<Sent>,
    /// The state when the latest sent of the packets acknowledged in this batch was sent
    acked: Option<Sent>,
    max_filter: MinMax,
    acked_at_last_window: u64,
}

/// The state when packets were sent
#[derive(Clone, Copy, Debug)]
struct Sent {
    time: Instant,
    total_acked: u64,
    acked_time: Instant,
    /// When the latest packet acknowledged by then was sent
    first_time: Instant,
}

impl BandwidthEstimation {
    pub(crate) fn on_sent(&mut self, now: Instant, in_flight: bool) {
        if self.sent.back().is_some_and(|last| last.time == now) {
            return;
        }
        // With nothing in flight, time has passed that says nothing about the path.
        let acked_time = match self.acked_time {
            Some(time) if in_flight => time,
            _ => *self.acked_time.insert(now),
        };
        let first_time = match self.acked {
            Some(acked) if in_flight => acked.time,
            _ => now,
        };
        self.sent.push_back(Sent {
            time: now,
            total_acked: self.total_acked,
            acked_time,
            first_time,
        });
    }

    pub(crate) fn on_ack(&mut self, now: Instant, sent: Instant, bytes: u64) {
        self.total_acked += bytes;
        self.acked_time = Some(now);
        while self.sent.front().is_some_and(|state| state.time <= sent) {
            self.acked = self.sent.pop_front();
        }
    }

    pub(crate) fn bytes_acked_this_window(&self) -> u64 {
        self.total_acked - self.acked_at_last_window
    }

    pub(crate) fn end_acks(
        &mut self,
        now: Instant,
        round: u64,
        app_limited: bool,
        min_rtt: Duration,
    ) {
        if self.total_acked == self.acked_at_last_window {
            return;
        }
        self.acked_at_last_window = self.total_acked;
        let Some(sent) = self.acked else {
            return;
        };
        let interval = now
            .saturating_duration_since(sent.acked_time)
            .max(sent.time.saturating_duration_since(sent.first_time));
        // Less than a round trip is too short to be true
        if interval < min_rtt {
            return;
        }
        let Some(bandwidth) = Self::bw_from_delta(self.total_acked - sent.total_acked, interval)
        else {
            return;
        };
        if !app_limited || bandwidth >= self.max_filter.get() {
            self.max_filter.update_max(round, bandwidth);
        }
    }

    pub(crate) fn get_estimate(&self) -> u64 {
        self.max_filter.get()
    }

    pub(crate) const fn bw_from_delta(bytes: u64, delta: Duration) -> Option<u64> {
        let window_duration_ns = delta.as_nanos();
        if window_duration_ns == 0 {
            return None;
        }
        let bytes_per_second = bytes as u128 * 1_000_000_000 / window_duration_ns;
        Some(bytes_per_second as u64)
    }
}

impl Display for BandwidthEstimation {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{:.3} MB/s",
            self.get_estimate() as f32 / (1024 * 1024) as f32
        )
    }
}
