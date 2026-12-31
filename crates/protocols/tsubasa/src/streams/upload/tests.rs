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
    for _ in 0..4 {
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

#[test]
fn expired_flight_probes_gradually_but_a_newly_visible_gap_preempts_the_wait() {
    let mut s = sender();
    let originals = (0..16).map(|_| s.issue(vec![6])).collect::<Vec<_>>();
    let now = s.outgoing[&16].sent;
    let truncated = packet::parse(&report(16, 1, &[2], true))
        .unwrap()
        .ack
        .unwrap();
    s.acknowledge(&truncated, now + Duration::from_millis(48));
    let expired = now + Duration::from_millis(400);
    assert_eq!(s.retry(expired).unwrap(), originals[0]);
    assert_eq!(s.retry(expired).unwrap(), originals[2]);
    let next_probe = s.upload.deadline().unwrap();
    assert!(next_probe > expired);
    s.acknowledge(&truncated, expired);
    assert_eq!(s.upload.deadline(), Some(next_probe));

    // A fuller report at the same high water mark locates a second
    // hole while the timer for every packet in the tail is overdue.
    let received = (2..=16).filter(|&n| n != 9).collect::<Vec<_>>();
    let full = packet::parse(&report(16, 1, &received, false))
        .unwrap()
        .ack
        .unwrap();
    s.acknowledge(&full, expired);
    assert_eq!(s.upload.deadline(), Some(expired));
    assert_eq!(s.retry(expired).unwrap(), originals[8]);
    s.acknowledge(&full, expired);
    assert!(s.upload.deadline().unwrap() > next_probe);
    assert_eq!(s.outgoing.len(), 2);
    assert_eq!(s.upload.deadlines.len(), 2);
    s.input(&s.frame(&report(16, 17, &[], false)));
    assert_eq!(s.upload.deadline(), None);
}

#[test]
fn a_partial_head_stripe_repairs_only_the_located_hole() {
    let mut s = sender();
    s.upload.grouped_from = 1;
    let originals = (0..16).map(|_| s.issue(vec![6])).collect::<Vec<_>>();
    let now = s.outgoing[&16].sent + Duration::from_millis(50);
    let mut ack = Ack {
        last: 16,
        next: 3,
        settled: 17,
        truncated: false,
        stripes: vec![(1, 7), (9, 9)],
    };
    s.acknowledge(&ack, now);
    assert_eq!(s.retry(now).unwrap(), originals[2]);
    assert!(s.upload.deadline().unwrap() > now);
    // The count alone did not identify the other missing member.
    assert_eq!(s.outgoing.len(), 6);
    ack.next = 6;
    ack.stripes[0].1 = 8;
    s.acknowledge(&ack, now);
    assert_eq!(s.retry(now).unwrap(), originals[5]);
    assert!(s.upload.deadline().unwrap() > now);
}

#[test]
fn recovery_shares_burst_credit_between_repairs_and_new_data_then_returns_to_full_speed() {
    let mut s = sender();
    for _ in 0..16 {
        s.issue(vec![6]);
    }
    let now = s.outgoing[&16].sent + Duration::from_millis(60);
    let gap = packet::parse(&report(16, 1, &[16], false))
        .unwrap()
        .ack
        .unwrap();
    s.acknowledge(&gap, now);
    for _ in 0..4 {
        assert!(s.upload.resume_at(now).is_none());
        s.retry(now).unwrap();
    }
    for _ in 0..4 {
        assert!(s.upload.resume_at(now).is_none());
        s.issue(vec![6]);
    }
    let resume = s.upload.resume_at(now).unwrap();
    assert!(resume > now);
    assert!(s.upload.resume_at(resume).is_none());
    let clean = packet::parse(&report(19, 20, &[], false))
        .unwrap()
        .ack
        .unwrap();
    s.acknowledge(&clean, resume);
    assert_eq!(s.outgoing.len(), 1);
    while s.can_send() {
        s.issue(vec![6]);
        assert_eq!(s.upload.resume_at(resume), None);
    }
}

#[tokio::test]
async fn pacing_blocks_both_data_paths_but_never_delays_receipts() {
    use crate::streams::Open;
    use std::task::{Context, Waker};
    use tokio::sync::oneshot;

    let (_handle, mut s) = channel(BufPool::new(1 << 20));
    let (tx, mut rx) = oneshot::channel();
    s.accept(Open("192.0.2.1:80".parse().unwrap(), tx)).unwrap();
    let mut duplex = rx.try_recv().unwrap();
    let mut buf = s.pool.allocate(0, 5, 0);
    buf.append(b"hello");
    duplex.send.as_mut().start_send(buf).unwrap();
    s.upload.smoothed = Some(Duration::from_millis(50));
    s.upload.paced = Some(Instant::now() + Duration::from_secs(1));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(s.try_data().is_none());
    assert!(std::pin::pin!(s.next()).as_mut().poll(&mut cx).is_pending());
    s.input(&s.frame(&[1, 0, 6]));
    let receipt = s.next().await.unwrap();
    assert!(packet::parse(&receipt[7..]).unwrap().ack.is_some());
    assert_eq!(s.sent, 0);

    s.upload.paced = Some(Instant::now());
    assert!(s.try_data().is_some());
    assert_eq!(s.sent, 5);
}

#[test]
fn later_partial_stripes_do_not_get_a_second_speculative_pass() {
    let mut s = sender();
    s.upload.grouped_from = 1;
    let originals = (0..24).map(|_| s.issue(vec![6])).collect::<Vec<_>>();
    let now = s.outgoing[&24].sent + Duration::from_millis(50);
    let mut ack = Ack {
        last: 24,
        next: 1,
        settled: 25,
        truncated: false,
        stripes: vec![(1, 8), (9, 8), (17, 9)],
    };
    s.acknowledge(&ack, now);
    for i in [0, 8, 9, 10, 11, 12, 13, 14, 15] {
        let at = s.upload.resume_at(now).unwrap_or(now);
        assert_eq!(s.retry(at).unwrap(), originals[i]);
    }
    for _ in 0..8 {
        s.issue(vec![6]);
    }
    ack.last = 32;
    ack.settled = 33;
    ack.stripes.push((25, 9));
    let later = now + Duration::from_millis(50);
    s.acknowledge(&ack, later);
    assert_eq!(s.retry(later).unwrap(), originals[0]);
    assert!(s.upload.deadline().unwrap() > later);
    // Once the cumulative ACK locates the next hole it can be repaired.
    ack.next = 12;
    s.acknowledge(&ack, later);
    assert_eq!(s.retry(later).unwrap(), originals[11]);
    assert!(s.upload.deadline().unwrap() > later);
}
