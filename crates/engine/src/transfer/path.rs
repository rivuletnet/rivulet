//! The path a flow's connection runs over ([`rivulet_core::path`]): its
//! source is handed over when the connection is made, and read when the
//! relay has moved [`READ_EVERY`] in a direction (in the middle of bulk
//! transfer, where the round trip shows the queue) and when the flow ends.
//! Never on a timer.
use super::Dir;
use rivulet_control::types::{FlowPathSource, FlowTransferPath};
use rivulet_core::path::{PathKind, PathReading, PathSource, Segments};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

/// The relay reads a flow's path each time a direction has moved this
/// much: at 1 Gbit/s about eight times a second, a few microseconds.
pub(crate) const READ_EVERY: u64 = 16 << 20;

/// Segments counted in each direction; `None` where the source does not
/// count that direction.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Counts {
    /// Incoming data segments, and those out of order.
    pub inbound: Option<Segments>,
    /// Outgoing data segments, and those retransmitted.
    pub outbound: Option<Segments>,
}

/// A flow's path: its source and what was read from it, kept small (iOS
/// holds 512 flows).
#[derive(Debug, Default)]
pub(crate) struct PathSlot(Mutex<Slot>);

#[derive(Debug, Default)]
struct Slot {
    source: Option<Arc<dyn PathSource>>,
    /// The source is a session's, shared with other flows.
    shared: bool,
    /// Where the readings came from, once there is one.
    origin: Option<FlowPathSource>,
    /// Which of `counts` a source counted: [`INBOUND`], [`OUTBOUND`].
    counted: u8,
    /// Incoming segments and those out of order, outgoing segments and
    /// those retransmitted; saturating.
    counts: [u32; 4],
    /// The round trip known when the source was handed over (connecting
    /// took it, or the session measured it): the base where the source
    /// keeps no smallest round trip (Apple).
    floor: Micros,
    rtt: Micros,
    base: Micros,
    queue: Micros,
}

const INBOUND: u8 = 1;
const OUTBOUND: u8 = 2;

/// A duration in microseconds, saturating; `u32::MAX` for none.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Micros(u32);

impl Default for Micros {
    fn default() -> Self {
        Micros(u32::MAX)
    }
}

impl Micros {
    fn new(d: Option<Duration>) -> Self {
        d.map_or_else(Micros::default, |d| {
            Micros(
                u32::try_from(d.as_micros())
                    .unwrap_or(u32::MAX - 1)
                    .min(u32::MAX - 1),
            )
        })
    }
    fn get(self) -> Option<Duration> {
        (self.0 != u32::MAX).then(|| Duration::from_micros(u64::from(self.0)))
    }
}

impl PathSlot {
    /// The flow runs over `source` (replacing an earlier one); `floor` is
    /// the round trip known now.
    pub fn set(&self, source: Arc<dyn PathSource>, shared: bool, floor: Option<Duration>) {
        let mut slot = self.0.lock().unwrap();
        slot.source = Some(source);
        slot.shared = shared;
        slot.floor = Micros::new(floor);
    }
    /// Reads the source in the middle of bulk transfer in `dir`.
    #[cold]
    pub fn read(&self, dir: Dir) {
        self.read_with(Some(dir), false);
    }
    /// Reads the source a last time as the flow ends, and lets it go.
    pub fn finish(&self) {
        self.read_with(None, true);
    }
    fn read_with(&self, bulk: Option<Dir>, last: bool) {
        let mut slot = self.0.lock().unwrap();
        let source = if last {
            slot.source.take()
        } else {
            slot.source.clone()
        };
        if let Some(reading) = source.and_then(|source| source.read()) {
            slot.take_in(&reading, bulk);
        }
    }
    /// The latest smoothed round trip, if the path was read.
    pub fn rtt(&self) -> Option<Duration> {
        self.0.lock().unwrap().rtt.get()
    }
    /// The segments counted so far.
    pub fn counts(&self) -> Counts {
        self.0.lock().unwrap().counts()
    }
    /// What was read, for the flow's wire records.
    pub fn to_wire(&self) -> Option<FlowTransferPath> {
        let slot = self.0.lock().unwrap();
        let ms = |d: Micros| d.get().map(|d| d.as_micros() as f64 / 1000.0);
        let counts = slot.counts();
        Some(FlowTransferPath {
            source: slot.origin?,
            rtt_ms: ms(slot.rtt),
            base_rtt_ms: ms(slot.base),
            queue_ms: ms(slot.queue),
            in_segments: counts.inbound.map(|s| s.segments),
            in_out_of_order: counts.inbound.map(|s| s.marked),
            out_segments: counts.outbound.map(|s| s.segments),
            out_retransmitted: counts.outbound.map(|s| s.marked),
        })
    }
}

impl Slot {
    fn counts(&self) -> Counts {
        let side = |bit: u8, at: usize| {
            (self.counted & bit != 0).then(|| Segments {
                segments: u64::from(self.counts[at]),
                marked: u64::from(self.counts[at + 1]),
            })
        };
        Counts {
            inbound: side(INBOUND, 0),
            outbound: side(OUTBOUND, 2),
        }
    }
    fn take_in(&mut self, reading: &PathReading, bulk: Option<Dir>) {
        self.origin = Some(match (self.shared, reading.kind) {
            (true, _) => FlowPathSource::Session,
            (false, PathKind::Tcp) => FlowPathSource::Tcp,
            (false, PathKind::Quic) => FlowPathSource::Quic,
        });
        for (bit, at, more) in [
            (INBOUND, 0, reading.inbound),
            (OUTBOUND, 2, reading.outbound),
        ] {
            if let Some(more) = more {
                self.counted |= bit;
                let add = |n: &mut u32, more: u64| {
                    *n = u32::try_from(u64::from(*n).saturating_add(more)).unwrap_or(u32::MAX);
                };
                add(&mut self.counts[at], more.segments);
                add(&mut self.counts[at + 1], more.marked);
            }
        }
        if reading.rtt.is_some() {
            self.rtt = Micros::new(reading.rtt);
        }
        let base = reading
            .min_rtt
            .or_else(|| match (reading.rtt, self.floor.get()) {
                (Some(rtt), Some(floor)) => Some(rtt.min(floor)),
                (rtt, floor) => rtt.or(floor),
            });
        self.base = Micros::new(match (self.base.get(), base) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        });
        // The receiver's estimate (Linux) follows the queue in front of a
        // download; ours only moves as what we send is acknowledged.
        let now = match bulk {
            Some(Dir::Down) => reading.recv_rtt.or(reading.rtt),
            Some(Dir::Up) => reading.rtt,
            None => None,
        };
        if let (Some(now), Some(base)) = (now, self.base.get()) {
            self.queue = Micros::new(Some(now.saturating_sub(base)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Hands out its readings in turn, then nothing.
    #[derive(Debug)]
    struct Script(Vec<PathReading>, AtomicUsize);

    impl PathSource for Script {
        fn read(&self) -> Option<PathReading> {
            self.0.get(self.1.fetch_add(1, Ordering::Relaxed)).copied()
        }
    }

    fn reading(kind: PathKind) -> PathReading {
        PathReading {
            kind,
            rtt: None,
            min_rtt: None,
            recv_rtt: None,
            inbound: None,
            outbound: None,
        }
    }

    fn ms(n: u64) -> Option<Duration> {
        Some(Duration::from_millis(n))
    }

    fn segments(segments: u64, marked: u64) -> Option<Segments> {
        Some(Segments { segments, marked })
    }

    #[test]
    fn readings_add_up_and_the_last_lets_go() {
        let slot = PathSlot::default();
        assert!(slot.to_wire().is_none(), "nothing read, nothing shown");
        let source = Arc::new(Script(
            vec![
                PathReading {
                    rtt: ms(50),
                    min_rtt: ms(40),
                    recv_rtt: ms(70),
                    inbound: segments(1000, 10),
                    outbound: segments(20, 0),
                    ..reading(PathKind::Tcp)
                },
                PathReading {
                    rtt: ms(45),
                    min_rtt: ms(40),
                    inbound: segments(500, 0),
                    outbound: segments(5, 1),
                    ..reading(PathKind::Tcp)
                },
            ],
            AtomicUsize::new(0),
        ));
        slot.set(source.clone(), false, ms(42));
        slot.read(Dir::Down);
        slot.finish();
        slot.finish();
        assert_eq!(Arc::strong_count(&source), 1, "the flow let the source go");
        assert_eq!(
            slot.to_wire().unwrap(),
            FlowTransferPath {
                source: FlowPathSource::Tcp,
                rtt_ms: Some(45.0),
                base_rtt_ms: Some(40.0),
                // From the download's reading, by the receiver's estimate;
                // the last reading was not in bulk transfer.
                queue_ms: Some(30.0),
                in_segments: Some(1500),
                in_out_of_order: Some(10),
                out_segments: Some(25),
                out_retransmitted: Some(1),
            }
        );
        assert_eq!(slot.rtt(), ms(45));
    }

    #[test]
    fn apple_takes_the_base_from_connecting_and_quic_counts_one_way() {
        // No smallest round trip: the handshake's is the base.
        let slot = PathSlot::default();
        let readings = vec![PathReading {
            rtt: ms(80),
            inbound: segments(100, 3),
            outbound: segments(10, 0),
            ..reading(PathKind::Tcp)
        }];
        slot.set(
            Arc::new(Script(readings, AtomicUsize::new(0))),
            false,
            ms(30),
        );
        slot.read(Dir::Up);
        let wire = slot.to_wire().unwrap();
        assert_eq!(wire.base_rtt_ms, Some(30.0));
        assert_eq!(wire.queue_ms, Some(50.0));

        // A session's QUIC connection: only the outgoing side is counted.
        let slot = PathSlot::default();
        let readings = vec![PathReading {
            rtt: ms(60),
            min_rtt: ms(55),
            outbound: segments(900, 9),
            ..reading(PathKind::Quic)
        }];
        slot.set(Arc::new(Script(readings, AtomicUsize::new(0))), true, None);
        slot.finish();
        let wire = slot.to_wire().unwrap();
        assert_eq!(wire.source, FlowPathSource::Session);
        assert_eq!((wire.in_segments, wire.in_out_of_order), (None, None));
        assert_eq!(
            (wire.out_segments, wire.out_retransmitted),
            (Some(900), Some(9))
        );
        assert_eq!(wire.queue_ms, None, "not read in bulk transfer");
        assert_eq!(
            slot.counts(),
            Counts {
                inbound: None,
                outbound: segments(900, 9)
            }
        );
    }
}
