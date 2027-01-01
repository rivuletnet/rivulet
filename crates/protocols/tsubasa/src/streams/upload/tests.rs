use super::*;
use crate::streams::{channel, packet};
use rivulet_core::buf::BufPool;

fn sender() -> Streams {
    channel(BufPool::new(1 << 20)).1
}

fn report(last: u64, next: u64, complete: &[u64], truncated: bool) -> Vec<u8> {
    report_until(last, next, complete, truncated, last + 1)
}

fn report_until(last: u64, next: u64, complete: &[u64], truncated: bool, settled: u64) -> Vec<u8> {
    let mut fields = vec![13];
    put(&mut fields, last);
    put(&mut fields, last + 1 - settled);
    put(&mut fields, last + 1 - next);
    put(
        &mut fields,
        complete.len() as u64 * 2 + u64::from(truncated),
    );
    let mut previous = None;
    for &n in complete {
        put(&mut fields, previous.map_or(last - n, |p| n - p));
        fields.extend([2, 0]);
        previous = Some(n);
    }
    let mut bytes = vec![0];
    put(&mut bytes, fields.len() as u64);
    bytes.extend(fields);
    bytes
}

#[test]
fn long_reports_have_a_bounded_entry_count_and_validate_the_whole_list() {
    let stripes = (1..=1025).collect::<Vec<_>>();
    let valid = report(1024, 1, &stripes[..1024], false);
    let ack = packet::parse(&valid).unwrap().ack.unwrap();
    assert_eq!(
        ack.stripes,
        stripes[..1024].iter().map(|&n| (n, 2)).collect::<Vec<_>>()
    );
    assert!(packet::parse(&report(1025, 1, &stripes, false)).is_none());
    let mut duplicate = stripes[..40].to_vec();
    duplicate[39] = 39;
    assert!(packet::parse(&report(40, 1, &duplicate, false)).is_none());
}

#[test]
fn truncated_then_full_reports_recover_multiple_gaps_without_replaying_the_tail() {
    let mut s = sender();
    let originals = (0..64).map(|_| s.issue(vec![6])).collect::<Vec<_>>();
    let received = (2..=64).filter(|&n| n != 42).collect::<Vec<_>>();
    let tail_due = s.outgoing[&42].due;
    s.input(&s.frame(&report(64, 1, &received[..32], true)));
    assert_eq!(s.outgoing[&42].due, tail_due);
    assert_eq!(s.retry(Instant::now()).unwrap(), originals[0]);
    let next_retry = s.outgoing[&1].due;
    let full = s.frame(&report(64, 1, &received, false));
    s.input(&full);
    s.input(&full);
    assert_eq!(s.outgoing[&1].due, next_retry);
    assert_eq!(s.retry(Instant::now()).unwrap(), originals[41]);
    assert_eq!(s.outgoing.len(), 2);
    assert_eq!(s.upload.deadlines.len(), 2);
    s.input(&s.frame(&report(64, 65, &[], false)));
    assert!(s.outgoing.is_empty());
    assert_eq!(s.upload.deadline(), None);
}

#[test]
fn limited_flight_grows_on_delivery_but_a_persistent_gap_stops_it() {
    let mut s = sender();
    for _ in 0..(MAX_PENDING / INITIAL).next_power_of_two().ilog2() {
        while s.can_send() {
            s.issue(vec![6]);
        }
        let last = s.number;
        assert_eq!(s.outgoing.len(), s.upload.window);
        let ack = Ack {
            last,
            next: last + 1,
            truncated: false,
            settled: last + 1,
            stripes: vec![],
        };
        s.acknowledge(&ack, s.outgoing[&last].sent + Duration::from_millis(50));
    }
    assert_eq!(s.upload.window, MAX_PENDING);
    assert_eq!(s.upload.timeout(), Duration::from_millis(100));
    let gap = s.number + 1;
    s.issue(vec![6]);
    while s.can_send() {
        s.issue(vec![6]);
        let last = s.number;
        let ack = Ack {
            last,
            next: gap,
            truncated: false,
            settled: last + 1,
            stripes: vec![(last, 2)],
        };
        s.acknowledge(&ack, s.outgoing[&last].sent + Duration::from_millis(50));
        assert!(last - gap < MAX_SPAN);
    }
    assert_eq!(s.outgoing.len(), 1);
    assert_eq!(s.upload.deadlines.len(), 1);
    s.input(&s.frame(&report(s.number, s.number + 1, &[], false)));
    assert!(s.can_send());
}

#[test]
fn a_timeout_retries_identical_bytes_with_bounded_backoff() {
    let mut s = sender();
    let original = s.issue(vec![6]);
    let mut wait = Duration::ZERO;
    for _ in 0..8 {
        let due = s.upload.deadline().unwrap();
        assert_eq!(s.retry(due).unwrap(), original);
        let next_wait = s.upload.deadline().unwrap() - due;
        assert!((wait..=MAX_TIMEOUT).contains(&next_wait));
        wait = next_wait;
    }
    assert_eq!(s.retry(s.upload.deadline().unwrap()), None);
}

#[tokio::test(start_paused = true)]
async fn a_probe_cannot_keep_an_unacknowledged_gap_alive_forever() {
    let mut s = sender();
    let packet = s.issue(vec![6; 600]);
    assert!(!s.resume(packet.len() - 1));
    for pass in 0..2 {
        let heard = Instant::now();
        for _ in 0..RETRIES {
            tokio::time::sleep_until(s.upload.deadline().unwrap()).await;
            assert_eq!(s.retry(Instant::now()).unwrap(), packet);
        }
        tokio::time::sleep_until(s.upload.deadline().unwrap()).await;
        assert!(s.retry(Instant::now()).is_none());
        assert!(!s.stalled(Instant::now()));
        assert_eq!(s.stalled(heard), pass == 0);
        if pass == 0 {
            assert!(s.resume(packet.len()));
        }
    }
}

#[test]
fn a_second_loss_needs_new_evidence_and_further_retries_back_off() {
    let mut s = sender();
    let first = s.issue(vec![6]);
    for round in 1..=3 {
        for _ in 0..3 {
            s.issue(vec![6]);
        }
        let ack = s.frame(&report(
            s.number,
            1,
            &(2..=s.number).collect::<Vec<_>>(),
            false,
        ));
        let due = s.outgoing[&1].due;
        s.input(&ack);
        if round <= 2 {
            assert!(s.outgoing[&1].due < due);
            assert_eq!(s.retry(Instant::now()).unwrap(), first);
        } else {
            assert_eq!(s.outgoing[&1].due, due);
        }
        let next = s.outgoing[&1].due;
        s.input(&ack);
        assert_eq!(s.outgoing[&1].due, next);
    }
}

#[test]
fn queue_delay_reduces_the_window_once_per_flight_and_the_baseline_expires() {
    let mut s = sender();
    for _ in 0..INITIAL {
        s.issue(vec![6]);
    }
    for n in 1..=16 {
        let ack = Ack {
            last: n,
            next: n + 1,
            truncated: false,
            settled: n + 1,
            stripes: vec![],
        };
        let delay = if n == 1 { 10 } else { 100 };
        s.acknowledge(&ack, s.outgoing[&n].sent + Duration::from_millis(delay));
    }
    assert!((INITIAL / 2..INITIAL).contains(&s.upload.window));
    let ack = Ack {
        last: 64,
        next: 65,
        truncated: false,
        settled: 65,
        stripes: vec![],
    };
    s.upload.minimum_at -= Duration::from_secs(11);
    s.acknowledge(&ack, s.outgoing[&64].sent + Duration::from_millis(100));
    assert_eq!(s.upload.minimum, Duration::from_millis(100));
}

#[tokio::test]
async fn a_full_window_holds_the_write_until_an_ack_frees_space() {
    use crate::streams::Open;
    use std::task::{Context, Poll, Waker};
    use tokio::sync::oneshot;

    let (_handle, mut s) = channel(BufPool::new(1 << 20));
    let (tx, mut rx) = oneshot::channel();
    s.accept(Open("192.0.2.1:80".parse().unwrap(), tx)).unwrap();
    let mut duplex = rx.try_recv().unwrap();
    while s.can_send() {
        s.issue(vec![6]);
    }
    let mut data = s.pool.allocate(0, 5, 0);
    data.append(b"hello");
    duplex.send.as_mut().start_send(data).unwrap();
    let mut cx = Context::from_waker(Waker::noop());
    assert!(std::pin::pin!(s.next()).as_mut().poll(&mut cx).is_pending());
    assert_eq!(s.sent, 0);
    assert!(duplex.send.as_mut().poll_ready(&mut cx).is_pending());
    s.input(&s.frame(&report(1, 2, &[], false)));
    assert!(matches!(
        std::pin::pin!(s.next()).as_mut().poll(&mut cx),
        Poll::Ready(Some(_))
    ));
    assert_eq!(s.sent, 5);
    assert!(matches!(
        duplex.send.as_mut().poll_ready(&mut cx),
        Poll::Ready(Ok(()))
    ));
}

#[test]
fn cumulative_gap_survives_a_truncated_list_of_old_stripes() {
    let mut s = sender();
    let packets = (0..64).map(|_| s.issue(vec![6])).collect::<Vec<_>>();
    // A previous flight pinned the receiver's stripe list at 1. Its
    // cumulative ACK has since moved past all 32 entries, up to gap 42.
    let prefix: Vec<_> = (1..=32).collect();
    let ack = report(64, 42, &prefix, true);
    let now = s.outgoing[&64].sent + Duration::from_millis(50);
    let original = s.outgoing[&42].due;
    let tail = s.outgoing[&43].due;

    // The peer may still be waiting for reordering at the gap.
    let unsettled = report_until(64, 42, &prefix, true, 42);
    s.acknowledge(&packet::parse(&unsettled).unwrap().ack.unwrap(), now);
    assert_eq!(s.outgoing[&42].due, original);

    let ack = packet::parse(&ack).unwrap().ack.unwrap();
    s.acknowledge(&ack, now);
    assert_eq!(s.upload.deadline(), Some(now));
    assert_eq!(s.retry(now).unwrap(), packets[41]);
    let retry_due = s.outgoing[&42].due;
    s.acknowledge(&ack, now);
    assert_eq!(s.outgoing[&42].due, retry_due);
    assert_eq!(s.outgoing[&43].due, tail);
    assert_eq!(s.outgoing.len(), 23);
    assert_eq!(s.upload.deadlines.len(), 23);
}

#[test]
fn partial_stripe_counts_are_not_per_packet_receipts() {
    let mut s = sender();
    for _ in 0..40 {
        s.issue(vec![6]);
    }
    s.input(&s.frame(&report(40, 3, &[1, 2], true)));
    s.input(&s.frame(&report(40, 41, &[], false)));
    for i in 0..16 {
        let frame = s.issue(vec![6]);
        let p = packet::parse(&frame[7..]).unwrap();
        assert_eq!(p.member, Some((41 + (i / 8) * 8, (i % 8) as usize)));
        assert_eq!(p.floor, 41);
    }
    let mut ack = Ack {
        last: 56,
        next: 44,
        settled: 57,
        truncated: false,
        stripes: vec![(41, 8), (49, 9)],
    };
    s.acknowledge(&ack, Instant::now());
    assert_eq!(
        s.outgoing.keys().copied().collect::<Vec<_>>(),
        [44, 45, 46, 47, 48]
    );
    let next = s.issue(vec![6]);
    assert_eq!(packet::parse(&next[7..]).unwrap().floor, 41);
    ack.stripes = vec![(41, 9)];
    s.acknowledge(&ack, Instant::now());
    assert_eq!(s.outgoing.len(), 1);
    let next = s.issue(vec![6]);
    let p = packet::parse(&next[7..]).unwrap();
    assert_eq!(p.floor, 57);
    assert_eq!(p.member, Some((57, 1)));
    // An older report cannot release the new member.
    ack.last = 57;
    ack.next = 58;
    ack.stripes = vec![(57, 2)];
    s.acknowledge(&ack, Instant::now());
    assert_eq!(s.outgoing.keys().copied().collect::<Vec<_>>(), [58]);
    assert_eq!(s.upload.deadlines.len(), 1);
}

#[test]
fn reordered_reports_retire_receipts_without_reviving_old_holes() {
    let mut s = sender();
    for _ in 0..12 {
        s.issue(vec![6]);
    }
    let now = s.outgoing[&12].sent + Duration::from_millis(50);
    let recent = report_until(12, 3, &[12], false, 3);
    s.acknowledge(&packet::parse(&recent).unwrap().ack.unwrap(), now);
    let delayed = now + Duration::from_millis(200);
    for older in [report(10, 3, &[4, 10], false), report(12, 1, &[6], true)] {
        s.acknowledge(&packet::parse(&older).unwrap().ack.unwrap(), delayed);
    }
    assert!(!s.outgoing.contains_key(&4) && !s.outgoing.contains_key(&6));
    assert_eq!(s.upload.deadlines.len(), s.outgoing.len());
    assert!(s.upload.deadline().unwrap() > delayed);
    assert_eq!(s.upload.smoothed, Some(Duration::from_millis(50)));
    assert_eq!(s.upload.stripe(14), 14);
}
