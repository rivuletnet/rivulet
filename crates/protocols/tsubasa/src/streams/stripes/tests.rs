use super::*;
use crate::coding;

fn original(first: u64, i: u64) -> Vec<u8> {
    let mut out = Vec::new();
    for n in [first + i, first + i - 1] {
        put(&mut out, n);
    }
    // Mix even and odd lengths, including implicit padding in the equations.
    out.extend(std::iter::repeat_n(6, i as usize % 5));
    for n in [11, i, i] {
        put(&mut out, n);
    }
    out
}

fn repair(first: u64, k: u64, seed: u32, bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let n = first + k + u64::from(seed);
    for field in [n, n - 1, 7, first, k - 1, k] {
        put(&mut out, field);
    }
    out.extend(seed.to_be_bytes());
    put(&mut out, bytes.len() as u64);
    out.extend(bytes);
    out
}

fn encode(originals: &[Vec<u8>], seed: u32) -> Vec<u8> {
    let mut bytes = [0; 16];
    let mut factors = coefficients(seed, 2 * originals.len()).into_iter();
    for packet in originals {
        let (a, b) = packet.split_at(packet.len().div_ceil(2));
        for part in [a, b] {
            let factor = factors.next().unwrap();
            coding::add(&mut bytes, &(part.len() as u16).to_be_bytes(), factor);
            coding::add(&mut bytes[2..], part, factor);
        }
    }
    let first = packet::parse(&originals[0]).unwrap().number;
    repair(first, originals.len() as u64, seed, &bytes)
}

fn receive(rx: &mut Stripes, bytes: &[u8]) -> Vec<Vec<u8>> {
    rx.accept(&packet::parse(bytes).unwrap(), 1)
}

#[test]
fn large_gap_eliminates_in_stages_and_accepts_a_late_original() {
    let originals: Vec<_> = (0..32).map(|i| original(1, i)).collect();
    for late in [false, true] {
        let mut rx = Stripes::default();
        for p in &originals[16..] {
            assert!(receive(&mut rx, p).is_empty());
        }
        for seed in 0..31 {
            assert!(receive(&mut rx, &encode(&originals, seed)).is_empty());
            if seed == 15 {
                let stripe = &rx.groups[&1];
                assert!(stripe.batch.matrix.is_some());
                assert!(stripe.batch.originals.is_empty() && stripe.batch.waiting.is_empty());
            }
        }
        // The odd repair must not trigger recovery between the two halves
        // of an original. A duplicate seed must not supply another row.
        assert!(receive(&mut rx, &encode(&originals, 30)).is_empty());
        if late {
            assert_eq!(receive(&mut rx, &originals[0]), originals[1..16]);
        } else {
            assert_eq!(receive(&mut rx, &encode(&originals, 31)), originals[..16]);
        }
        assert_eq!(rx.slots, 0);
        assert!(rx.groups[&1].done);
        assert!(rx.groups[&1].repairs.is_empty());
        assert!(rx.groups[&1].batch.matrix.is_none());
    }
}

#[test]
fn completed_stripe_returns_its_budget_but_still_reports_completion() {
    let mut rx = Stripes::default();
    for first in (1..=2048).step_by(256) {
        receive(&mut rx, &original(first, 255));
    }
    assert_eq!(rx.slots, MAX_ROWS);
    receive(&mut rx, &original(2049, 255));
    assert!(!rx.groups.contains_key(&2049));
    let repair = repair(1, 256, 0, &[0; 16]);
    receive(&mut rx, &repair);
    for i in 0..255 {
        receive(&mut rx, &original(1, i));
    }
    assert_eq!(rx.slots, MAX_ROWS - 512);
    assert_eq!(rx.groups[&1].batch.originals.capacity(), 0);
    assert_eq!(rx.groups[&1].batch.waiting.capacity(), 0);
    receive(&mut rx, &repair);
    receive(&mut rx, &original(1, 255));
    assert_eq!(rx.slots, MAX_ROWS - 512);
    let mut report = Vec::new();
    rx.report(1, 256, &mut report);
    assert_eq!(report, [2, 255, 1, 0]);
    receive(&mut rx, &original(2049, 255));
    assert_eq!(rx.groups[&2049].known, 1);
    assert_eq!(rx.slots, MAX_ROWS);
    rx.accept(&packet::parse(&[3, 1, 6]).unwrap(), 2);
    assert_eq!(rx.slots, MAX_ROWS);
    assert!(!rx.groups.contains_key(&1));
}

#[tokio::test]
async fn a_batch_of_late_originals_can_cross_full_rank() {
    let originals: Vec<_> = (0..32).map(|i| original(1, i)).collect();
    let mut rx = Stripes::default();
    for seed in 0..32 {
        assert!(receive(&mut rx, &encode(&originals, seed)).is_empty());
    }
    assert!(rx.busy());
    // The first batch has 32 equations. The next 36 rows close the gap
    // before the last two originals have been installed.
    for p in &originals[..18] {
        assert!(receive(&mut rx, p).is_empty());
    }
    assert!(rx.finish().await.unwrap().is_empty());
    assert_eq!(rx.finish().await.unwrap(), originals[18..]);
    assert!(!rx.busy());
    assert_eq!(rx.slots, 0);
}

#[tokio::test]
async fn duplicate_floor_advance_retires_work_and_resumes_the_next_group() {
    let (_handle, mut streams) = crate::streams::channel(rivulet_core::buf::BufPool::new(1 << 20));
    let first: Vec<_> = (0..32).map(|i| original(1, i)).collect();
    let second: Vec<_> = (0..32).map(|i| original(200, i)).collect();
    for seed in 0..32 {
        streams.input(&streams.frame(&encode(&first, seed)));
    }
    let job = streams.stripes.job.as_ref().unwrap().id();
    for seed in 0..64 {
        streams.input(&streams.frame(&encode(&second, seed)));
    }
    assert_eq!(streams.stripes.job.as_ref().unwrap().id(), job);
    assert_eq!(streams.stripes.slots, 128);
    // Packet 33 is already present, but now advances the floor to 2.
    streams.input(&streams.frame(&[33, 31, 6]));
    let rx = &mut streams.stripes;
    assert_eq!(rx.slots, 64);
    assert!(!rx.groups.contains_key(&1));
    assert!(rx.finish().await.unwrap().is_empty());
    assert_eq!(rx.finish().await.unwrap(), second);
    assert!(!rx.busy());
    assert_eq!(rx.slots, 0);
}

#[tokio::test]
async fn late_original_is_delivered_while_busy_and_recovery_wakes_an_idle_driver() {
    use crate::streams::{Open, channel};
    use tokio::sync::oneshot;

    let (_handle, mut streams) = channel(rivulet_core::buf::BufPool::new(1 << 20));
    let (reply, mut opened) = oneshot::channel();
    streams
        .accept(Open("192.0.2.1:80".parse().unwrap(), reply))
        .unwrap();
    let _duplex = opened.try_recv().unwrap();
    streams.input(&streams.frame(&[0, 5, 13, 1, 0, 0, 0]));
    let originals: Vec<_> = (0..32u8)
        .map(|i| vec![i + 1, i, 1, u8::from(i == 31), 1, i, 1, i, 11, i, i])
        .collect();
    for seed in 0..64 {
        streams.input(&streams.frame(&encode(&originals, seed)));
    }
    assert!(streams.stripes.finish().await.unwrap().is_empty());
    assert!(streams.stripes.busy());
    for i in [31, 0, 0] {
        streams.input(&streams.frame(&originals[i]));
    }
    assert_eq!(streams.received.next, 2);
    assert_eq!(streams.flows[&1].pipe.lock().unwrap().input, [0]);
    assert!(streams.take_report().is_some());

    let ack = tokio::time::timeout(std::time::Duration::from_secs(2), streams.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ack, streams.frame(&[0, 5, 13, 96, 0, 0, 0]));
    assert_eq!(streams.received.next, 97);
    assert_eq!(streams.used, 32);
    assert_eq!(streams.stripes.slots, 0);
    let p = streams.flows[&1].pipe.lock().unwrap();
    assert!(p.eof);
    assert!(p.input.iter().copied().eq(0..32));
}

#[test]
fn cancelling_a_wait_keeps_the_job_but_dropping_the_session_retires_it() {
    // Keep the only worker occupied so the wait deterministically loses
    // a select, just as it can when the tunnel switches networks.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(async {
        let (started, ready) = tokio::sync::oneshot::channel();
        let (release, blocked) = std::sync::mpsc::channel();
        let blocker = tokio::task::spawn_blocking(move || {
            started.send(()).unwrap();
            let _ = blocked.recv();
        });
        ready.await.unwrap();

        let mut rx = Stripes::default();
        let originals: Vec<_> = (0..32).map(|i| original(1, i)).collect();
        for seed in 0..32 {
            receive(&mut rx, &encode(&originals, seed));
        }
        tokio::select! {
            biased;
            _ = rx.finish() => panic!("worker is blocked"),
            _ = std::future::ready(()) => {}
        }
        let token = Arc::downgrade(rx.groups[&1].background.as_ref().unwrap());
        assert!(rx.busy());
        drop(rx);
        assert!(token.upgrade().is_none());
        release.send(()).unwrap();
        blocker.await.unwrap();
    });
}

#[test]
fn switching_to_split_repairs_reuses_originals_but_discards_whole_equations() {
    let originals: Vec<_> = (0..3).map(|i| original(1, i)).collect();
    let mut rx = Stripes::default();
    receive(&mut rx, &originals[0]);
    for seed in [10, 11] {
        // Both rows describe invalid all-zero symbols. Processing the
        // whole-packet batch must not consume the retained original.
        let mut whole = repair(1, 3, seed, &[0; 16]);
        whole[2] = 0x14;
        assert!(receive(&mut rx, &whole).is_empty());
    }
    assert!(rx.groups[&1].whole);
    assert!(rx.groups[&1].batch.matrix.is_some());
    for seed in 0..3 {
        assert!(receive(&mut rx, &encode(&originals, seed)).is_empty());
    }
    assert_eq!(receive(&mut rx, &encode(&originals, 3)), originals[1..]);
    assert_eq!(rx.slots, 0);
}
