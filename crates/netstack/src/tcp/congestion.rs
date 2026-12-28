//! Congestion control behind a replaceable interface.
//!
//! The connection owns loss detection and recovery (which segments are lost,
//! when recovery starts and ends, how many bytes are in flight); the
//! algorithm only decides the congestion window in reaction to those events.
//! During recovery the connection sends while the bytes in flight are below
//! the window (RFC 6675's "pipe"), so algorithms need no window inflation.
//!
//! The first algorithm is NewReno (RFC 5681, RFC 6582). Over a TUN device
//! the link between the stack and the application is local, so congestion
//! control mostly guards against overrunning the device and congestion on
//! the real network is the outbound's business. A stack that is itself an
//! end of the real path (the Tailscale endpoint's) meets real loss.
use std::{fmt, sync::Arc};

/// Reacts to acknowledgments and losses by setting the congestion window.
pub trait CongestionControl: Send + fmt::Debug + 'static {
    /// The congestion window in bytes.
    fn window(&self) -> usize;
    /// New data was acknowledged outside loss recovery. `acked` is the number
    /// of newly acknowledged bytes and `in_flight` the bytes outstanding
    /// before this acknowledgment.
    fn on_ack(&mut self, acked: usize, in_flight: usize);
    /// A loss was detected (duplicate acknowledgments, SACK, or a packet the
    /// device refused) and loss recovery starts. Called once per recovery
    /// episode; `in_flight` is the bytes outstanding at that moment.
    fn on_congestion(&mut self, in_flight: usize);
    /// Loss recovery ended: everything outstanding when it began is
    /// acknowledged.
    fn on_recovery_end(&mut self);
    /// The retransmission timer expired with `in_flight` bytes outstanding.
    fn on_timeout(&mut self, in_flight: usize);
}

/// Creates the congestion control of each new connection from its maximum
/// segment size (the payload bytes per segment it sends).
#[derive(Clone)]
pub struct CongestionFactory(Arc<dyn Fn(usize) -> Box<dyn CongestionControl> + Send + Sync>);

impl CongestionFactory {
    /// Wraps a constructor.
    pub fn new(make: impl Fn(usize) -> Box<dyn CongestionControl> + Send + Sync + 'static) -> Self {
        Self(Arc::new(make))
    }
    /// NewReno, the default.
    pub fn new_reno() -> Self {
        Self::new(|mss| Box::new(NewReno::new(mss)))
    }
    pub(crate) fn make(&self, mss: usize) -> Box<dyn CongestionControl> {
        (self.0)(mss)
    }
}
impl Default for CongestionFactory {
    fn default() -> Self {
        Self::new_reno()
    }
}
impl fmt::Debug for CongestionFactory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CongestionFactory")
    }
}

/// Largest congestion window, to keep the arithmetic far from overflow.
const MAX_WINDOW: usize = 1 << 30;

/// NewReno: slow start, congestion avoidance and fast recovery.
///
/// - Initial window: RFC 6928, `min(10 * mss, max(2 * mss, 14600))`.
/// - Slow start grows the window by every acknowledged byte, without the
///   RFC 3465 per-acknowledgment limit: acknowledgments for a batch of
///   segments arrive coalesced, and limiting them would slow the start down
///   for no benefit on a local link.
/// - Congestion avoidance grows it by one segment per window of acknowledged
///   bytes.
/// - A loss halves the bytes in flight or the window, whichever is smaller
///   (at least two segments); a timeout also restarts from one segment.
#[derive(Clone, Debug)]
pub struct NewReno {
    mss: usize,
    cwnd: usize,
    ssthresh: usize,
    /// Bytes acknowledged since the window last grew in congestion avoidance.
    acked: usize,
}

impl NewReno {
    /// A new instance for segments of `mss` payload bytes.
    pub fn new(mss: usize) -> Self {
        let mss = mss.max(1);
        Self {
            mss,
            cwnd: (10 * mss).min((2 * mss).max(14600)),
            ssthresh: usize::MAX,
            acked: 0,
        }
    }
    /// The slow start threshold.
    pub fn ssthresh(&self) -> usize {
        self.ssthresh
    }
    fn halve(&mut self, in_flight: usize) {
        // Bytes in flight can far exceed the window when much of it was
        // lost (sent during recovery, or by a timeout in recovery): halving
        // them would raise the threshold and slow start straight back into
        // the loss. Linux halves the window.
        self.ssthresh = (in_flight.min(self.cwnd) / 2).max(2 * self.mss);
        self.acked = 0;
    }
}

impl CongestionControl for NewReno {
    fn window(&self) -> usize {
        self.cwnd
    }
    fn on_ack(&mut self, mut acked: usize, _in_flight: usize) {
        if self.cwnd < self.ssthresh {
            // Slow start up to the threshold; the rest counts towards
            // congestion avoidance.
            let room = self.ssthresh - self.cwnd;
            if acked < room {
                self.cwnd = (self.cwnd + acked).min(MAX_WINDOW);
                return;
            }
            self.cwnd = self.ssthresh.min(MAX_WINDOW);
            acked -= room;
        }
        self.acked += acked;
        while self.acked >= self.cwnd {
            self.acked -= self.cwnd;
            self.cwnd += self.mss;
        }
        self.cwnd = self.cwnd.min(MAX_WINDOW);
    }
    fn on_congestion(&mut self, in_flight: usize) {
        self.halve(in_flight);
        self.cwnd = self.ssthresh;
    }
    fn on_recovery_end(&mut self) {
        self.cwnd = self.ssthresh;
    }
    fn on_timeout(&mut self, in_flight: usize) {
        self.halve(in_flight);
        self.cwnd = self.mss;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_reno_follows_rfc_5681() {
        let mss = 1000;
        let mut cc = NewReno::new(mss);
        assert_eq!(cc.window(), 10 * mss);
        // Slow start: every acknowledged byte.
        cc.on_ack(10_000, 10_000);
        assert_eq!(cc.window(), 20_000);
        // A loss halves what was in flight.
        cc.on_congestion(20_000);
        assert_eq!((cc.window(), cc.ssthresh()), (10_000, 10_000));
        cc.on_recovery_end();
        assert_eq!(cc.window(), 10_000);
        // Congestion avoidance: one segment per window.
        cc.on_ack(9_999, 10_000);
        assert_eq!(cc.window(), 10_000);
        cc.on_ack(1, 10_000);
        assert_eq!(cc.window(), 11_000);
        // A timeout restarts from one segment, slow start up to ssthresh.
        cc.on_timeout(3_000);
        assert_eq!((cc.window(), cc.ssthresh()), (1_000, 2_000));
        // 1000 bytes reach the threshold; the other 4000 grow the window by
        // one segment in congestion avoidance.
        cc.on_ack(5_000, 1_000);
        assert_eq!(cc.window(), 3_000);
        // Small windows still allow two segments.
        cc.on_congestion(100);
        assert_eq!(cc.window(), 2 * mss);
    }

    #[test]
    fn more_in_flight_than_the_window_halves_the_window() {
        let mss = 1000;
        let mut cc = NewReno::new(mss);
        cc.on_ack(10_000, 10_000);
        assert_eq!(cc.window(), 20_000);
        // A timeout during recovery, with much more outstanding.
        cc.on_timeout(80_000);
        assert_eq!((cc.window(), cc.ssthresh()), (1_000, 10_000));
    }

    #[test]
    fn initial_window_follows_rfc_6928() {
        assert_eq!(NewReno::new(1460).window(), 14600);
        assert_eq!(NewReno::new(8960).window(), 2 * 8960);
        assert_eq!(NewReno::new(536).window(), 5360);
    }
}
