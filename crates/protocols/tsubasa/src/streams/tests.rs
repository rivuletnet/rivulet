use super::*;
use std::{future::poll_fn, io};

mod receive;
mod short;

fn pair() -> (Duplex, Streams) {
    let (_, mut s) = channel(BufPool::new(1 << 20));
    let (tx, mut rx) = oneshot::channel();
    let first = s.accept(Open("192.0.2.1:80".parse().unwrap(), tx)).unwrap();
    assert_eq!(&first[7..10], &[1, 0, 14]);
    assert!(first.ends_with(b"192.0.2.1:80\x0b\0\0"));
    (rx.try_recv().unwrap(), s)
}
#[test]
fn reports_cannot_skip_a_gap_or_ack_the_future() {
    let (_duplex, mut s) = pair();
    s.issue(vec![6]);
    s.issue(vec![6]);
    s.input(&s.frame(&[0, 5, 13, 4, 0, 0, 0]));
    assert_eq!(s.outgoing.len(), 3);
    // Received packets 1 and 3 with 2 still missing.
    s.input(&s.frame(&[0, 8, 13, 3, 0, 2, 2, 0, 2, 0]));
    assert_eq!(s.outgoing.keys().copied().collect::<Vec<_>>(), [2]);
    s.input(&s.frame(&[0, 5, 13, 3, 0, 0, 0]));
    assert!(s.outgoing.is_empty());
}
#[test]
fn ignore_bad_lengths_varints_stripes_and_unrelated_tokens() {
    for invalid in [
        &[0, 5, 13, 1, 0, 0][..],
        &[1, 1, 6],
        &[1, 0, 1, 0, 1, 0, 2, 65],
        &[1, 0, 11, 1, 0],
        &[0xff; 11],
        &[2, 1, 7, 1, 0, 0, 0, 0, 0, 0, 0],
    ] {
        assert!(packet::parse(invalid).is_none());
    }
    let (_duplex, mut s) = pair();
    let mut ack = s.frame(&[0, 5, 13, 1, 0, 0, 0]);
    ack[3] ^= 1;
    s.input(&ack);
    assert_eq!(s.outgoing.len(), 1);
    assert!(!s.report);
}
#[tokio::test]
async fn reordered_fin_waits_for_gaps_and_keeps_other_half_open() {
    let (mut duplex, mut s) = pair();
    let tail = s.frame(&[2, 1, 1, 1, 1, 3, 2, b'd', b'e', 11, 0, 0]);
    s.input(&tail);
    s.input(&tail);
    assert_eq!(s.used, 5);
    assert_eq!(s.received.next, 1);
    assert!(!s.flows[&1].pipe.lock().unwrap().eof);
    s.input(&s.frame(&[1, 0, 1, 0, 1, 0, 4, b'a', b'b', b'c', b'd', 11, 0, 0]));
    assert_eq!(s.received.next, 3);
    assert_eq!(s.used, 5);
    let chunk = poll_fn(|cx| duplex.recv.as_mut().poll_recv(cx))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(chunk.as_slice(), b"abcde");
    assert!(
        poll_fn(|cx| duplex.recv.as_mut().poll_recv(cx))
            .await
            .unwrap()
            .is_none()
    );
    poll_fn(|cx| duplex.send.as_mut().poll_ready(cx))
        .await
        .unwrap();
}
#[tokio::test]
async fn credit_is_absolute_and_reset_is_not_eof() {
    let (mut duplex, mut s) = pair();
    let mut data = s.pool.allocate(0, 5, 0);
    data.append(b"abcde");
    duplex.send.as_mut().start_send(data).unwrap();
    s.input(&s.frame(&[1, 0, 3, 1, 2, 11, 0, 0]));
    s.send_one().unwrap();
    assert_eq!(s.sent, 2);
    assert!(s.send_one().is_none());
    s.input(&s.frame(&[2, 1, 14, 100, 100, 3, 1, 1, 11, 0, 0]));
    assert!(s.send_one().is_none());
    s.input(&s.frame(&[3, 2, 3, 1, 5, 11, 0, 0]));
    s.send_one().unwrap();
    assert_eq!(s.sent, 5);
    s.input(&s.frame(&[4, 3, 4, 1, 1, 11, 0, 0]));
    let Err(e) = poll_fn(|cx| duplex.recv.as_mut().poll_recv(cx)).await else {
        panic!("expected reset")
    };
    assert_eq!(e.kind(), io::ErrorKind::ConnectionReset);
}
#[test]
fn connection_close_terminates_the_driver() {
    let (_duplex, mut s) = pair();
    s.input(&s.frame(&[0, 2, 15, 15]));
    assert!(s.ended);
}
#[test]
fn receive_limits_charge_gaps_once_and_bound_reassembly() {
    let (_duplex, mut s) = pair();
    let f = s.flows.get_mut(&1).unwrap();
    assert_eq!(f.receive(WINDOW, b"a", false, TOTAL), None);
    assert_eq!(f.receive(100, b"x", false, 100), None);
    assert_eq!(f.receive(100, b"x", false, 101), Some(101));
    assert_eq!(f.receive(99, b"xy", false, 0), Some(0));
    assert_eq!(f.receive(100, b"", true, TOTAL), None);
}

#[test]
fn two_independent_repairs_recover_a_split_member_exactly_once() {
    let (_duplex, mut s) = pair();
    // Encoded halves of a 13-byte section carrying "abc" at offset 0.
    let first = [
        2, 1, 7, 1, 0, 1, 0, 0, 0, 0, 9, 0, 254, 215, 50, 80, 108, 175, 0, 236,
    ];
    let second = [
        3, 2, 7, 1, 0, 1, 0, 0, 0, 1, 9, 0, 181, 213, 142, 31, 160, 244, 0, 1,
    ];
    s.input(&s.frame(&first));
    s.input(&s.frame(&first));
    assert_eq!(s.used, 0);
    assert_eq!(s.received.next, 1);
    s.input(&s.frame(&second));
    assert_eq!(s.received.next, 4);
    s.input(&s.frame(&[1, 0, 1, 0, 1, 0, 3, 97, 98, 99, 11, 0, 0]));
    assert_eq!(s.used, 3);
    assert_eq!(s.flows[&1].pipe.lock().unwrap().input, b"abc");
}

#[test]
fn truncated_report_does_not_trigger_retransmit_of_unlisted_tail() {
    let (_duplex, mut s) = pair();
    for _ in 0..6 {
        s.issue(vec![6]);
    }
    let original = s.outgoing[&3].due;
    s.input(&s.frame(&[0, 7, 13, 7, 0, 7, 3, 5, 0]));
    assert!(!s.outgoing.contains_key(&2));
    assert!(s.outgoing[&1].due < original);
    assert_eq!(s.outgoing[&3].due, original);
}

#[test]
fn burst_yields_to_receipts_retries_and_new_connections() {
    let (mut duplex, mut s) = pair();
    let mut buf = s.pool.allocate(0, 6, 0);
    buf.append(b"queued");
    duplex.send.as_mut().start_send(buf).unwrap();
    s.input(&s.frame(&[1, 0, 6]));
    assert!(s.try_data().is_none());
    assert!(s.take_report().is_some());

    // The three higher numbers expose a hole at the OPEN frame.
    for _ in 0..3 {
        s.issue(vec![6]);
    }
    s.input(&s.frame(&[0, 11, 13, 4, 0, 4, 6, 2, 0, 1, 0, 1, 0]));
    assert!(s.try_data().is_none());
    assert_eq!(s.retry(Instant::now()).unwrap()[7], 1);
    let (tx, mut rx) = oneshot::channel();
    let (handle, open) = mpsc::channel(1);
    s.open = open;
    handle
        .try_send(Open("192.0.2.2:80".parse().unwrap(), tx))
        .unwrap();
    assert!(s.try_data().is_none());
    let request = s.open.try_recv().unwrap();
    s.accept(request).unwrap();
    let _other = rx.try_recv().unwrap();
    assert_eq!(s.sent, 0);
    assert!(s.try_data().is_some());
    assert_eq!(s.sent, 6);
}

#[tokio::test]
async fn smaller_frames_preserve_numbered_retries_and_split_only_new_stream_bytes() {
    let (mut duplex, mut s) = pair();
    let mut data = s.pool.allocate(0, 2300, 0);
    data.append(&[42; 2300]);
    duplex.send.as_mut().start_send(data).unwrap();
    let before = s.send_one().unwrap();
    assert_eq!(s.sent, 1080);
    s.set_frame_limit(480);
    while s.sent < 2300 {
        let frame = s.send_one().unwrap();
        assert!(frame.len() <= 480);
    }
    assert_eq!(s.sent, 2300);
    let now = Instant::now() + Duration::from_secs(5);
    s.retry(now).unwrap(); // OPEN
    assert_eq!(s.retry(now).unwrap(), before);
}
