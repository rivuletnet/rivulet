use super::*;

#[test]
fn floor_can_retire_a_gap_even_on_a_duplicate() {
    let mut received = Received::default();
    for n in [2, 4, 5, 7] {
        assert!(received.mark(n, 1));
    }
    assert!(!received.mark(5, 4));
    assert_eq!(received.next, 6);
    assert!(received.mark(6, 1));
    assert_eq!(received.next, 8);
    assert!(!received.mark(2, 1));
    assert!(!received.mark(8 + 65537, 1));
}

#[test]
fn reports_encode_short_and_truncated_long_sections() {
    let (_duplex, mut s) = pair();
    s.input(&s.frame(&[1, 0, 11, 0, 0]));
    let small = s.take_report().unwrap();
    assert_eq!(small, s.frame(&[0, 8, 13, 1, 0, 0, 2, 0, 2, 0]));
    for i in 1..=32 {
        let mut body = Vec::new();
        put(&mut body, 1 + i * 128);
        put(&mut body, i * 128);
        body.extend([11, 0, 0]);
        s.input(&s.frame(&body));
    }
    let frame = s.take_report().unwrap();
    assert_eq!(
        u16::from_be_bytes([frame[1], frame[2]]) as usize,
        frame.len() - 7
    );
    // Two-byte length, then 32 stripes with the low truncation bit set.
    assert_eq!(&frame[7..17], &[0, 135, 1, 13, 129, 32, 0, 128, 32, 65]);
    assert_eq!(&frame[17..21], &[128, 32, 2, 0]);
    assert_eq!(&frame[21..], [128, 1, 2, 0].repeat(31));
    assert!(small.capacity() < frame.capacity());
    for ack in [small, frame] {
        assert!(ack.capacity() - ack.len() >= 41);
    }
}

#[test]
fn reordered_ranges_only_wake_the_reader_once_contiguous() {
    let (mut duplex, mut s) = pair();
    let f = s.flows.get_mut(&1).unwrap();
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(duplex.recv.as_mut().poll_recv(&mut cx).is_pending());
    assert_eq!(f.receive(4, b"ef", false, TOTAL), Some(6));
    assert_eq!(f.receive(9, b"jk", false, TOTAL), Some(5));
    assert_eq!(f.receive(5, b"_ghi__l", true, TOTAL), Some(1));
    assert!(f.pipe.lock().unwrap().reader.is_some());
    assert_eq!(f.receive(0, b"abcd", false, 0), Some(0));
    let p = f.pipe.lock().unwrap();
    assert!(p.reader.is_none());
    assert!(p.eof);
    assert_eq!(p.input, b"abcdefghijkl");
}

#[test]
fn repairs_before_and_after_an_original_recover_the_missing_member() {
    // Two equations over the halves of "abc" and "def" packets.
    let a = [
        3, 2, 7, 1, 1, 2, 0, 0, 0, 0, 9, 0, 170, 108, 213, 58, 3, 201, 92, 203,
    ];
    let b = [
        4, 3, 7, 1, 1, 2, 0, 0, 0, 1, 9, 0, 92, 178, 158, 241, 134, 236, 119, 215,
    ];
    let tail = [2, 1, 1, 1, 1, 3, 3, b'd', b'e', b'f', 11, 1, 1];
    for order in [
        [&a[..], &b, &tail],
        [&tail[..], &a, &b],
        [&a[..], &tail, &b],
    ] {
        let (_duplex, mut s) = pair();
        for packet in order {
            s.input(&s.frame(packet));
        }
        assert_eq!(s.received.next, 5);
        let p = s.flows[&1].pipe.lock().unwrap();
        assert_eq!(p.input, b"abcdef");
        assert!(p.eof);
    }
}

#[test]
fn a_full_reassembly_queue_accepts_duplicates_and_drains_at_the_gap() {
    let (_duplex, mut s) = pair();
    let f = s.flows.get_mut(&1).unwrap();
    // Leave actual holes. Adjacent packets need not occupy separate ranges.
    for offset in (1..2048).step_by(2) {
        assert_eq!(f.receive(offset, b"x", false, TOTAL), Some(2));
    }
    assert_eq!(f.receive(2049, b"z", false, TOTAL), None);
    assert_eq!(f.receive(513, b"x", false, 0), Some(0));
    assert_eq!(f.receive(0, &[42; 2048], false, 0), Some(0));
    assert_eq!(f.receive(2048, b"z", true, 1), Some(1));
    let p = f.pipe.lock().unwrap();
    assert_eq!(p.input.len(), 2049);
    assert_eq!(p.input[2048], b'z');
    assert!(p.eof);
}

#[test]
fn a_full_stripe_completes_on_originals_with_early_or_late_repair() {
    for early in [false, true] {
        let (_duplex, mut s) = pair();
        // Leave number 1 missing so the completed stripe stays in the report.
        let repair = s.frame(&[
            130, 2, 129, 2, 7, 2, 255, 1, 128, 2, 0, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0,
        ]);
        if early {
            s.input(&repair);
        }
        for i in 0..256 {
            let mut body = Vec::new();
            for field in [i + 2, i + 1, 11, i, i] {
                put(&mut body, field);
            }
            s.input(&s.frame(&body));
        }
        if !early {
            s.input(&repair);
        }
        let mut report = Vec::new();
        s.stripes
            .report(s.received.next, s.received.last, &mut report);
        assert_eq!(report, [2, 128, 2, 0]);
    }
}

#[test]
fn idle_trim_never_drops_unread_bytes_or_reallocates_between_bursts() {
    let (mut duplex, mut s) = pair();
    let pipe = s.flows[&1].pipe.clone();
    let capacity = || pipe.lock().unwrap().input.capacity();
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    let mut read = || {
        let std::task::Poll::Ready(Ok(Some(buf))) = duplex.recv.as_mut().poll_recv(&mut cx) else {
            panic!("expected buffered data")
        };
        buf
    };
    let data = vec![42; 64 * 1024];
    s.flows
        .get_mut(&1)
        .unwrap()
        .receive(0, &data, false, TOTAL)
        .unwrap();
    let peak = capacity();
    s.trim_idle_inputs();
    s.trim_idle_inputs();
    for part in data.chunks(16384) {
        assert_eq!(read().as_slice(), part);
    }
    s.trim_idle_inputs();
    assert_eq!(capacity(), peak);
    s.flows
        .get_mut(&1)
        .unwrap()
        .receive(data.len() as u64, b"ok", false, TOTAL)
        .unwrap();
    assert_eq!(read().as_slice(), b"ok");
    s.trim_idle_inputs();
    assert_eq!(capacity(), peak);
    s.trim_idle_inputs();
    assert_eq!(capacity(), 0);
    assert_eq!(pipe.lock().unwrap().consumed, data.len() as u64 + 2);
    s.flows
        .get_mut(&1)
        .unwrap()
        .receive(data.len() as u64 + 2, b"fin", true, TOTAL)
        .unwrap();
    assert_eq!(read().as_slice(), b"fin");
    assert_eq!(capacity(), 0);
}

fn read_chunk(peer: &mut Duplex) -> usize {
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    let std::task::Poll::Ready(Ok(Some(buf))) = peer.recv.as_mut().poll_recv(&mut cx) else {
        panic!("expected buffered data")
    };
    buf.as_slice().len()
}

#[test]
fn sustained_reads_grow_credit_but_one_gap_cannot_exhaust_the_range_table() {
    let (mut peer, mut s) = pair();
    let block = [42; 16384];
    let mut grants = Vec::new();
    for i in 0..384 {
        let f = s.flows.get_mut(&1).unwrap();
        s.used += f
            .receive(i * 16384, &block, false, s.offered - s.used)
            .unwrap();
        assert!(s.send_one().is_none(), "unread bytes earned credit");
        assert_eq!(read_chunk(&mut peer), 16384);
        while let Some(frame) = s.send_one() {
            for event in packet::parse(&frame[7..]).unwrap().events() {
                if let Event::Credit(1, n) = event {
                    assert!(n <= s.consumed + (1 << 20));
                    grants.push((s.consumed, n));
                }
            }
        }
        assert!(s.offered <= s.consumed + (4 << 20));
    }
    assert_eq!(grants[0], (WINDOW / 8, WINDOW + WINDOW / 8));
    let &(read, limit) = grants.last().unwrap();
    assert_eq!(limit - read, 1 << 20);
    assert!(s.offered > s.consumed + 3 * (1 << 20));
    let f = s.flows.get_mut(&1).unwrap();
    let start = f.read;
    for i in 1..=1500 {
        assert!(
            f.receive(start + i * 512, &[1; 512], false, TOTAL)
                .is_some()
        );
    }
    assert_eq!(f.read, start);
    assert_eq!(f.receive(start, &[0; 512], false, 0), Some(0));
    assert_eq!(f.read, start + 1501 * 512);
}

fn full_window(readers: usize) -> (Handle, Vec<Duplex>, Streams) {
    let (handle, mut s) = channel(BufPool::new(1 << 20));
    let mut peers = Vec::new();
    let data = vec![42; WINDOW as usize];
    for i in 0..TOTAL / WINDOW {
        let (tx, mut rx) = oneshot::channel();
        s.accept(Open("192.0.2.1:80".parse().unwrap(), tx)).unwrap();
        peers.push(rx.try_recv().unwrap());
        let flow = s.flows.get_mut(&(2 * i + 1)).unwrap();
        s.used += flow.receive(0, &data, false, TOTAL - s.used).unwrap();
    }
    assert_eq!(s.used, TOTAL);
    for peer in &mut peers[..readers] {
        let mut remaining = WINDOW as usize;
        while remaining > 0 {
            remaining -= read_chunk(peer);
        }
    }
    (handle, peers, s)
}

#[test]
fn connection_credit_reopens_for_three_readers_with_five_stalled() {
    let (_handle, _peers, mut s) = full_window(3);
    let mut credit = BTreeMap::new();
    for _ in 0..8 {
        let Some(frame) = s.send_one() else { break };
        for event in packet::parse(&frame[7..]).unwrap().events() {
            if let Event::Credit(id, value) = event {
                assert_eq!(credit.insert(id, value), None);
            }
        }
    }
    assert_eq!(s.consumed, 3 * WINDOW);
    for id in [1, 3, 5] {
        assert_eq!(credit.get(&id), Some(&(2 * WINDOW)));
    }
    assert_eq!(credit.get(&0), Some(&(TOTAL + 3 * WINDOW)));
    assert!(s.send_one().is_none());
}

#[test]
fn connection_credit_and_continuous_upload_both_progress() {
    let (_handle, mut peers, mut s) = full_window(4);
    let mut buf = s.pool.allocate(0, 16384, 0);
    buf.append(&[42; 16384]);
    peers[7].send.as_mut().start_send(buf).unwrap();
    let mut credit = None;
    for _ in 0..12 {
        let frame = s.send_one().unwrap();
        for event in packet::parse(&frame[7..]).unwrap().events() {
            if let Event::Credit(0, value) = event {
                assert_eq!(credit.replace(value), None);
            }
        }
    }
    assert!(s.sent > 0 && s.sent < 16384);
    assert_eq!(s.consumed, TOTAL / 2);
    assert_eq!(credit, Some(TOTAL + TOTAL / 2));
}

#[tokio::test]
async fn connection_credit_batches_small_reads_and_wakes_an_idle_sender() {
    let (_handle, mut peers, mut s) = full_window(0);
    // Retire the OPENs so no retransmission timer can wake the sender.
    s.input(&s.frame(&[0, 5, 13, 8, 0, 0, 0]));
    assert!(s.outgoing.is_empty());
    assert!(s.send_one().is_none());
    let read = read_chunk(&mut peers[0]) + read_chunk(&mut peers[1]);
    assert!(s.send_one().is_none());
    let frame = tokio::time::timeout(Duration::from_secs(2), s.next())
        .await
        .unwrap()
        .unwrap();
    let packet = packet::parse(&frame[7..]).unwrap();
    assert!(s.outgoing.contains_key(&packet.number));
    assert!(
        matches!(packet.events().next(), Some(Event::Credit(0, n)) if n == TOTAL + read as u64)
    );
    assert!(s.send_one().is_none());
}

#[test]
fn connection_credit_waits_for_space_in_the_reliable_window() {
    let (_handle, _peers, mut s) = full_window(1);
    // The per-flow grant makes the connection grant eligible.
    s.send_one().unwrap();
    while s.can_send() {
        s.issue(vec![6]);
    }
    assert!(s.try_data().is_none());
    assert_eq!(s.offered, TOTAL);
    let mut ack = vec![13];
    put(&mut ack, s.number);
    ack.extend([0, 0, 0]);
    let mut report = vec![0, ack.len() as u8];
    report.extend(ack);
    s.input(&s.frame(&report));
    let frame = s.try_data().unwrap();
    let packet = packet::parse(&frame[7..]).unwrap();
    assert!(matches!(packet.events().next(), Some(Event::Credit(0, n)) if n == TOTAL + WINDOW));
}
