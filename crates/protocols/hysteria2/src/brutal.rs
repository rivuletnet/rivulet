use quinn::congestion::{Controller, ControllerFactory, ControllerMetrics};
use quinn_proto::RttEstimator;
use std::{
    any::Any,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

pub(crate) struct Rate {
    bytes_per_second: AtomicU64,
    ordinary: Arc<dyn ControllerFactory + Send + Sync>,
}

impl Rate {
    pub(crate) fn new(ordinary: Arc<dyn ControllerFactory + Send + Sync>) -> Self {
        Self {
            bytes_per_second: AtomicU64::new(0),
            ordinary,
        }
    }

    pub(crate) fn negotiate(&self, upload: Option<u64>, peer: Option<u64>) {
        let rate = upload.zip(peer).map_or(
            0,
            |(upload, peer)| {
                if peer == 0 { upload } else { upload.min(peer) }
            },
        );
        self.bytes_per_second.store(rate, Ordering::Relaxed);
    }
}

impl ControllerFactory for Rate {
    fn build(self: Arc<Self>, now: Instant, mtu: u16) -> Box<dyn Controller> {
        Box::new(Brutal {
            ordinary: self.ordinary.clone().build(now, mtu),
            rate: self,
            rtt: Duration::from_millis(333),
            mtu,
        })
    }
}

struct Brutal {
    rate: Arc<Rate>,
    ordinary: Box<dyn Controller>,
    rtt: Duration,
    mtu: u16,
}

impl Brutal {
    fn rate(&self) -> u64 {
        self.rate.bytes_per_second.load(Ordering::Relaxed)
    }
}

impl Controller for Brutal {
    fn on_sent(&mut self, now: Instant, bytes: u64, number: u64) {
        if self.rate() == 0 {
            self.ordinary.on_sent(now, bytes, number);
        }
    }

    fn on_ack(
        &mut self,
        now: Instant,
        sent: Instant,
        bytes: u64,
        app_limited: bool,
        rtt: &RttEstimator,
    ) {
        self.rtt = rtt.get();
        if self.rate() == 0 {
            self.ordinary.on_ack(now, sent, bytes, app_limited, rtt);
        }
    }

    fn on_end_acks(
        &mut self,
        now: Instant,
        in_flight: u64,
        app_limited: bool,
        largest: Option<u64>,
    ) {
        if self.rate() == 0 {
            self.ordinary
                .on_end_acks(now, in_flight, app_limited, largest);
        }
    }

    fn on_congestion_event(&mut self, now: Instant, sent: Instant, persistent: bool, lost: u64) {
        if self.rate() == 0 {
            self.ordinary
                .on_congestion_event(now, sent, persistent, lost);
        }
    }

    fn on_mtu_update(&mut self, mtu: u16) {
        self.mtu = mtu;
        self.ordinary.on_mtu_update(mtu);
    }

    fn window(&self) -> u64 {
        let rate = self.rate();
        if rate == 0 {
            return self.ordinary.window();
        }
        // Quinn paces using this window and the path RTT. Leave room for
        // multiple full packets so a small BDP does not stall on delayed ACKs.
        let bdp = u128::from(rate) * self.rtt.as_nanos() / 1_000_000_000;
        bdp.clamp(u128::from(self.mtu) * 4, u128::from(u32::MAX)) as u64
    }

    fn metrics(&self) -> ControllerMetrics {
        if self.rate() == 0 {
            return self.ordinary.metrics();
        }
        let mut metrics = ControllerMetrics::default();
        metrics.congestion_window = self.window();
        metrics
    }

    fn clone_box(&self) -> Box<dyn Controller> {
        Box::new(Self {
            rate: self.rate.clone(),
            ordinary: self.ordinary.clone_box(),
            rtt: self.rtt,
            mtu: self.mtu,
        })
    }

    fn initial_window(&self) -> u64 {
        self.window()
    }

    fn into_any(self: Box<Self>) -> Box<dyn Any> {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Congestion;

    #[test]
    fn selects_brutal_only_when_upload_is_configured_and_peer_allows_it() {
        for (upload, peer, expected) in [
            (None, None, 0),
            (None, Some(0), 0),
            (None, Some(500_000), 0),
            (Some(1_000_000), None, 0),
            (Some(1_000_000), Some(0), 1_000_000),
            (Some(1_000_000), Some(500_000), 500_000),
            (Some(1_000_000), Some(2_000_000), 1_000_000),
        ] {
            let rate = Rate::new(Congestion::Bbr.factory());
            rate.negotiate(upload, peer);
            assert_eq!(rate.bytes_per_second.load(Ordering::Relaxed), expected);
        }
    }

    #[test]
    fn upper_rate_is_negotiated_per_connection_and_loss_does_not_reduce_it() {
        let rate = Arc::new(Rate::new(Congestion::Bbr.factory()));
        let now = Instant::now();
        let mut controller = rate.clone().build(now, 1200);
        let ordinary_window = controller.window();
        rate.negotiate(Some(1_000_000), Some(500_000));
        assert_eq!(controller.window(), 166_500);
        controller.on_congestion_event(now, now, true, 40_000);
        assert_eq!(controller.window(), 166_500);
        rate.negotiate(Some(1_000_000), Some(0));
        assert_eq!(controller.window(), 333_000);
        rate.negotiate(Some(1_000), Some(0));
        assert_eq!(controller.window(), 4800);
        rate.negotiate(Some(1_000_000), None);
        assert_eq!(controller.window(), ordinary_window);
    }
    #[test]
    fn the_ordinary_controller_sets_the_pace_only_while_it_is_in_charge() {
        let rate = Arc::new(Rate::new(Congestion::Bbr.factory()));
        let controller = rate.clone().build(Instant::now(), 1200);
        assert!(controller.metrics().pacing_rate.is_some());
        rate.negotiate(Some(1_000_000), Some(0));
        assert_eq!(controller.metrics().pacing_rate, None);
        assert_eq!(controller.metrics().congestion_window, 333_000);
    }
}
