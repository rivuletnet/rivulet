//! Shapes measured with netem, replayed chunk by chunk
//! through [`Moves`] and sampled once a second through [`Tracker`].
use super::*;

/// A chunk: when (ms on the activity clock), which way, how many bytes.
type Chunk = (u32, Dir, u64);

struct Replay {
    moves: Moves,
    tracker: Tracker,
    rtt: Option<Duration>,
}

impl Replay {
    fn new(rtt_ms: Option<u64>) -> Self {
        Replay {
            moves: Moves::default(),
            tracker: Tracker::default(),
            rtt: rtt_ms.map(Duration::from_millis),
        }
    }
    /// Moves `chunks` (in time order), sampling at every whole second up
    /// to `end`, then ends the flow there.
    fn run(mut self, chunks: &[Chunk], end: u32, remote_failed: bool) -> Tracker {
        let mut bytes = [0u64; 2];
        let mut next_tick = 1000;
        let rtt = self.rtt;
        let mut chunks = chunks.iter().peekable();
        loop {
            while let Some(&&(at, dir, n)) = chunks.peek()
                && at < next_tick.min(end)
            {
                self.moves.moved(dir, at);
                bytes[dir as usize] += n;
                chunks.next();
            }
            if next_tick >= end {
                break;
            }
            self.tracker.tick(
                &self.moves,
                Tick {
                    bytes: std::mem::take(&mut bytes),
                    elapsed_ms: Some(1000),
                    at: next_tick,
                },
                || rtt,
            );
            next_tick += 1000;
        }
        self.tracker
            .finish(&self.moves, bytes, end, remote_failed, || rtt);
        self.tracker
    }
}

/// Downstream chunks of `size` every `every` ms in `[from, to)`.
fn stream(dir: Dir, from: u32, to: u32, every: u32, size: u64) -> Vec<Chunk> {
    (from..to)
        .step_by(every as usize)
        .map(|at| (at, dir, size))
        .collect()
}

/// About 48 Mbit/s: 60 KiB every 10 ms.
fn bulk(from: u32, to: u32) -> Vec<Chunk> {
    stream(Dir::Down, from, to, 10, 60 << 10)
}

fn sorted(mut chunks: Vec<Chunk>) -> Vec<Chunk> {
    chunks.sort_by_key(|c| c.0);
    chunks
}

#[test]
fn an_outage_mid_transfer_is_one_stall() {
    // A 3 s outage: silent from 2.04 s for 4.42 s.
    let chunks = sorted([bulk(0, 2040), bulk(6460, 12_000)].concat());
    let down = Replay::new(Some(40))
        .run(&chunks, 12_000, false)
        .totals(Dir::Down);
    assert_eq!((down.stalls, down.unrecovered), (1, 0));
    assert!((4410..=4430).contains(&down.stall_ms), "{down:?}");
}

#[test]
fn window_updates_after_the_resumption_do_not_hide_a_stall() {
    // HTTP/2 sends WINDOW_UPDATE after data arrives: small upstream chunks
    // right after each downstream one, silent during the outage.
    let data = [bulk(0, 2040), bulk(6460, 12_000)].concat();
    let updates: Vec<Chunk> = data.iter().map(|c| (c.0 + 1, Dir::Up, 13)).collect();
    let tracker = Replay::new(Some(40)).run(&sorted([data, updates].concat()), 12_000, false);
    assert_eq!(tracker.totals(Dir::Down).stalls, 1);
    assert_eq!(tracker.totals(Dir::Up).stalls, 0, "upstream was never bulk");
}

#[test]
fn a_new_request_after_idle_is_no_stall() {
    // Request, 2 MiB answer, 2 s idle, five times over.
    let mut chunks = Vec::new();
    let mut at = 0;
    for _ in 0..5 {
        chunks.push((at, Dir::Up, 200));
        chunks.extend(bulk(at + 40, at + 40 + 350));
        at += 40 + 350 + 2000;
    }
    let down = Replay::new(Some(40))
        .run(&chunks, at, false)
        .totals(Dir::Down);
    assert_eq!(down.stalls, 0);
}

#[test]
fn loss_without_outage_is_no_stall() {
    // 1–3 % loss: slower, with gaps of at most about 160 ms.
    let chunks = stream(Dir::Down, 0, 30_000, 160, 64 << 10);
    let down = Replay::new(Some(40))
        .run(&chunks, 30_000, false)
        .totals(Dir::Down);
    assert_eq!(down.stalls, 0);
    assert!(down.rate_bps().is_some());
}

#[test]
fn push_channels_and_small_answers_are_no_stalls() {
    // A push message every 30 s.
    let push = stream(Dir::Down, 0, 120_000, 30_000, 200);
    let down = Replay::new(None)
        .run(&push, 120_000, false)
        .totals(Dir::Down);
    assert_eq!(down, Totals::default());
    // Bulk, then a long-poll answer of 2 KB without a new request.
    let chunks = sorted([bulk(0, 2000), vec![(7000, Dir::Down, 2000)]].concat());
    let down = Replay::new(None)
        .run(&chunks, 9000, false)
        .totals(Dir::Down);
    assert_eq!(down.stalls, 0);
}

#[test]
fn a_gap_over_a_minute_is_no_stall() {
    let chunks = sorted([bulk(0, 2000), bulk(64_000, 68_000)].concat());
    let down = Replay::new(None)
        .run(&chunks, 68_000, false)
        .totals(Dir::Down);
    assert_eq!(down.stalls, 0);
}

#[test]
fn a_flow_that_fails_in_a_gap_ended_in_an_unrecovered_stall() {
    let chunks = bulk(0, 2000);
    let down = Replay::new(Some(40))
        .run(&chunks, 5000, true)
        .totals(Dir::Down);
    assert_eq!((down.stalls, down.unrecovered), (1, 1));
    assert!((3000..=3010).contains(&down.stall_ms), "{down:?}");
    // The app closing it is no stall: idle connections end that way.
    let down = Replay::new(Some(40))
        .run(&chunks, 5000, false)
        .totals(Dir::Down);
    assert_eq!(down.stalls, 0);
}

#[test]
fn long_round_trips_raise_the_threshold() {
    let gap = |len: u32| sorted([bulk(0, 2000), bulk(2000 + len, 6000)].concat());
    let stalls = |len: u32| {
        Replay::new(Some(300))
            .run(&gap(len), 6000, false)
            .totals(Dir::Down)
            .stalls
    };
    assert_eq!(stalls(1100), 0, "four round trips are 1.2 s");
    assert_eq!(stalls(1300), 1);
    assert_eq!(stall_threshold(None), 1000);
    assert_eq!(prompt_window(Some(Duration::from_millis(20))), 500);
}

#[test]
fn quic_probes_long_before_the_resumption_do_not_hide_a_stall() {
    // Probe timeouts send a datagram upward during the outage; the last
    // one 2.2 s before the path came back.
    let probes = [2190, 2490, 3090, 4290].map(|at| (at, Dir::Up, 40));
    let chunks = sorted([bulk(0, 2040), probes.to_vec(), bulk(6460, 12_000)].concat());
    let down = Replay::new(Some(40))
        .run(&chunks, 12_000, false)
        .totals(Dir::Down);
    assert_eq!(down.stalls, 1);
}

#[test]
fn a_slow_start_after_the_resumption_is_judged_on_the_next_interval() {
    // The resumption's own interval moves little; the next one is bulk.
    let chunks = sorted(
        [
            bulk(0, 2040),
            vec![(6460, Dir::Down, 4000), (6900, Dir::Down, 4000)],
            bulk(7000, 10_000),
        ]
        .concat(),
    );
    let down = Replay::new(Some(40))
        .run(&chunks, 10_000, false)
        .totals(Dir::Down);
    assert_eq!(down.stalls, 1);
}

#[test]
fn an_isolated_message_cannot_borrow_the_next_responses_bulk() {
    // A stray message after a large response, then a distinct request.
    // The new response is not evidence that the first transfer stalled.
    for message_at in [3400, 3900] {
        let flow = [
            bulk(0, 2000),
            vec![(message_at, Dir::Down, 20), (4100, Dir::Up, 200)],
            bulk(4140, 8000),
        ]
        .concat();
        let down = Replay::new(Some(40))
            .run(&flow, 8500, false)
            .totals(Dir::Down);
        assert_eq!(down.stalls, 0, "message at {message_at}");
    }
}

#[test]
fn bulk_runs_leave_out_their_partial_ends() {
    // 0.5 s into the first interval to 5.5 s: interior intervals are the
    // four whole seconds, about 6 MiB each.
    let chunks = bulk(500, 5500);
    let down = Replay::new(None)
        .run(&chunks, 6500, false)
        .totals(Dir::Down);
    assert_eq!(down.interior_ms, 4000);
    assert_eq!(down.bulk_ms, 6000, "every interval of the run");
    let rate = down.rate_bps().unwrap();
    assert_eq!(rate, 60 * 1024 * 8 * 100, "60 KiB per 10 ms");
    assert_eq!(down.peak_bps, rate);
}

#[test]
fn a_sustained_rate_drop_is_independent_of_a_stall_and_remote_failure() {
    // A stable 49 Mbit/s download drops to 6.6 Mbit/s in the middle of
    // a sample. It then stops, resumes, and stalls again before failing.
    let flow = [
        bulk(0, 4500),
        stream(Dir::Down, 4500, 9000, 10, 8 << 10),
        bulk(11_000, 14_000),
    ]
    .concat();
    let tracker = Replay::new(Some(40)).run(&flow, 17_000, true);
    let transfer = tracker.to_wire(None).unwrap();
    let down = transfer.down.unwrap();
    assert_eq!((down.stalls, down.unrecovered), (2, 1));
    let drop = down.slowdown.expect("slower before the interruption");
    assert_eq!(drop.before_bps, 60 * 1024 * 8 * 100);
    assert_eq!(drop.after_bps, 8 * 1024 * 8 * 100);
    assert_eq!(drop.duration_ms, 4000);
    assert!(transfer.up.is_none() && transfer.path.is_none());
}

#[test]
fn rate_drops_need_comparable_continuous_transfer() {
    let low = |a, b| stream(Dir::Down, a, b, 10, 8 << 10);
    for (name, chunks) in [
        (
            "single peak",
            [low(0, 2000), bulk(2000, 3000), low(3000, 10_000)].concat(),
        ),
        (
            "short dip",
            [bulk(0, 5000), low(5000, 7000), bulk(7000, 10_000)].concat(),
        ),
        (
            "new request after idle",
            [bulk(0, 4000), vec![(5800, Dir::Up, 200)], low(6000, 10_000)].concat(),
        ),
        (
            "separate bursts",
            [bulk(0, 4050), low(4700, 10_000)].concat(),
        ),
        ("idle", bulk(0, 5000)),
        ("single slow rate", low(0, 10_000)),
    ] {
        let tracker = Replay::new(Some(40)).run(&chunks, 11_000, false);
        let down = tracker.to_wire(None).unwrap().down.unwrap();
        assert!(down.slowdown.is_none(), "{name}: {down:?}");
        assert_eq!(down.stalls, 0, "{name}");
    }
}

#[test]
fn an_active_upload_exposes_its_rate_before_it_ends_without_counting_twice() {
    let moves = Moves::default();
    let mut tracker = Tracker::default();
    for second in 0..8 {
        for part in 0..10 {
            moves.moved(Dir::Up, second * 1000 + part * 100);
        }
        let tick = Tick {
            bytes: [if second < 4 { 1 << 20 } else { 128 << 10 }, 0],
            elapsed_ms: Some(1000),
            at: (second + 1) * 1000,
        };
        tracker.tick(&moves, tick, || None);
    }
    let live = tracker.to_wire(None).expect("ongoing bulk upload");
    assert_eq!(live.up.as_ref().unwrap().bulk_ms, 8000);
    assert!(live.up.as_ref().unwrap().slowdown.is_some());
    assert!(live.down.is_none());
    assert_eq!(tracker.to_wire(None).unwrap(), live);
    tracker.finish(&moves, [0; 2], 8100, false, || None);
    assert_eq!(tracker.to_wire(None).unwrap(), live);
}

#[test]
fn a_delayed_tick_breaks_the_comparison_and_short_ticks_need_enough_time() {
    let moves = Moves::default();
    let mut tracker = Tracker::default();
    let mut at = 0;
    let mut sample = |ms: u32, kb| {
        at += ms;
        tracker.tick(
            &moves,
            Tick {
                bytes: [0, kb * 1024u64],
                elapsed_ms: Some(ms.into()),
                at,
            },
            || None,
        );
        tracker.to_wire(None).and_then(|t| t.down)?.slowdown
    };
    for _ in 0..4 {
        assert_eq!(sample(1000, 1024), None);
    }
    assert_eq!(sample(5000, 512), None);
    for _ in 0..4 {
        assert_eq!(sample(1000, 128), None);
    }
    for _ in 0..3 {
        assert_eq!(sample(1000, 1024), None);
    }
    for _ in 0..3 {
        assert_eq!(sample(750, 128), None);
    }
    let first = sample(1250, 128).unwrap();
    assert_eq!(first.duration_ms, 3500);
    assert_eq!(first.after_bps, (512 << 10) * 8000 / 3500);
    for _ in 0..3 {
        assert_eq!(sample(1000, 512).as_ref(), Some(&first));
    }
    for _ in 0..2 {
        assert_eq!(sample(1000, 64).as_ref(), Some(&first));
    }
    let second = sample(1000, 64).unwrap();
    assert_eq!(second.duration_ms, 3000);
    assert_eq!(second.before_bps, 512 * 1024 * 8);
    assert_eq!(second.after_bps, 64 * 1024 * 8);
}

#[test]
fn short_or_small_runs_are_not_bulk_transfer() {
    // Two seconds only.
    let down = Replay::new(None)
        .run(&bulk(0, 1500), 3000, false)
        .totals(Dir::Down);
    assert_eq!(down, Totals::default());
    // Three seconds under 1 MiB: 80 KiB a second.
    let slow = stream(Dir::Down, 0, 3000, 100, 8 << 10);
    let down = Replay::new(None).run(&slow, 4000, false).totals(Dir::Down);
    assert_eq!(down.bulk_ms, 0);
}

#[test]
fn a_flow_ending_mid_run_keeps_the_run() {
    let down = Replay::new(None)
        .run(&bulk(0, 4500), 4500, false)
        .totals(Dir::Down);
    assert_eq!(
        down.interior_ms, 3000,
        "seconds 2 to 4; the first is partial"
    );
    assert!(down.bulk_ms > 0);
}

#[test]
fn gaps_pack_into_one_word() {
    let gap = Gap {
        end: 4_000_000_000,
        len: 70_000,
        since_other: 1234,
    };
    let unpacked = Gap::unpack(gap.pack()).unwrap();
    assert_eq!(unpacked.end, gap.end);
    assert_eq!(unpacked.len, u32::from(u16::MAX), "saturates");
    assert_eq!(unpacked.since_other, 1234);
    assert_eq!(Gap::unpack(0), None);
}

#[test]
fn the_clock_may_wrap_and_the_other_direction_may_be_ahead() {
    let moves = Moves::default();
    moves.moved(Dir::Down, u32::MAX - 100);
    // The upload task stamped a moment later than the download's resume.
    moves.moved(Dir::Up, 1000);
    moves.moved(Dir::Down, 900);
    let gap = Gap::unpack(moves.gap(Dir::Down)).unwrap();
    assert_eq!(gap.len, 1001);
    assert_eq!(gap.since_other, 0, "moved just now");
}

#[test]
fn a_request_waits_for_an_answer_of_about_a_packet() {
    let turns = Turns::default();
    turns.moved(Dir::Up, 100, 500);
    // An acknowledgement is no answer yet, though the other end is there.
    turns.moved(Dir::Down, 130, 40);
    assert_eq!((turns.take(), turns.waiting(5_000)), (None, None));
    turns.moved(Dir::Down, 180, 1_400);
    assert_eq!(turns.take(), Some(80));
    // What follows is the rest of it.
    turns.moved(Dir::Down, 900, 60_000);
    assert_eq!(turns.take(), None);
    // The longest of several counts once; the last part of a request that
    // goes up in parts starts its wait.
    turns.moved(Dir::Up, 1_000, 500);
    turns.moved(Dir::Down, 1_050, 1_400);
    turns.moved(Dir::Up, 2_000, 500);
    turns.moved(Dir::Up, 2_100, 500);
    turns.moved(Dir::Down, 2_250, 1_400);
    assert_eq!((turns.take(), turns.take()), (Some(150), None));
}

#[test]
fn what_nothing_answers_asks_for_nothing() {
    let turns = Turns::default();
    turns.moved(Dir::Up, 100, 48);
    assert_eq!(turns.waiting(5_000), None);
    turns.moved(Dir::Down, 5_000, 1_400);
    assert_eq!(turns.take(), None);
}

#[test]
fn an_unanswered_request_is_told_of_once_and_timed_when_a_word_comes() {
    let turns = Turns::default();
    turns.moved(Dir::Up, 100, 500);
    assert_eq!(turns.unanswered(3_100), Some(3_000));
    turns.tell();
    assert_eq!(turns.unanswered(4_100), None);
    assert_eq!(turns.waiting(4_100), Some(4_000));
    turns.moved(Dir::Down, 9_000, 40);
    assert_eq!((turns.take(), turns.waiting(9_000)), (Some(8_900), None));
    // The next one is another.
    turns.moved(Dir::Up, 10_000, 500);
    assert_eq!(turns.unanswered(13_000), Some(3_000));
}
