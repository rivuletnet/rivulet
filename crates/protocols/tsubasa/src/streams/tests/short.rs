use super::*;
use crate::{crypto::SHORT, mtu::Sizes};

#[test]
fn terminal_stream_data_reports_and_invalid_boundaries() {
    let bytes = [0xac, 2, 0xab, 2, 0x1b, 0x81, 1, 0x82, 1, 0, 0xfe, 7, 1, 2];
    assert!(packet::decode(&bytes, false, true).is_none());
    let p = packet::parse(&bytes).unwrap();
    assert!(p.priority);
    assert_eq!(p.member, Some((42, 7)));
    assert!(matches!(
        p.events().next(),
        Some(Event::Data(129, 130, [0, 0xfe], true))
    ));
    let empty = packet::parse(&[1, 0, 0x19, 1, 0, 0, 0, 0]).unwrap();
    assert!(matches!(
        empty.events().next(),
        Some(Event::Data(1, 0, [], true))
    ));
    let bytes = [
        0, 18, 13, 40, 6, 9, 5, 8, 3, 1, 4, 0, 0x12, 125, 0x13, 2, 1, 2, 3, 0,
    ];
    let ack = packet::parse(&bytes).unwrap().ack.unwrap();
    assert_eq!((ack.last, ack.settled, ack.next), (40, 35, 32));
    assert_eq!(ack.stripes, [(32, 3), (36, 0)]);
    let mut header = vec![];
    put(&mut header, 70000);
    put(&mut header, 69999);
    header.extend([0x1c, 1, 2, 3, 1, 0x23, 255, 0x12, 0x34]);
    assert!(packet::parse(&header).is_none());
    header.extend([1, 2, 3]);
    let r = packet::parse(&header).unwrap().repair.unwrap();
    assert_eq!(
        (r.first, r.span, r.count, r.seed),
        (3949, 291, 256, 3194742382)
    );
    for bad in [
        &[1, 0, 0x18, 1, 0, 0, 0][..],
        &[0, 1, 6],
        &[1, 0, 0x15],
        &[0, 5, 13, 1, 3, 0, 0],
        &[0, 2, 0x13, 0],
        &[1, 0, 0x18, 1, 0, 0, 0, 1],
        &[2, 1, 0x1d, 0, 0, 2, 0, 0, 0, 0, 0, 1],
        &[2, 1, 0x1c, 0, 0, 1, 0, 0, 1, 0, 0, 1],
    ] {
        assert!(packet::parse(bad).is_none(), "{bad:?}");
    }
}

#[test]
fn whole_split_and_priority_repairs_recover_exactly_once() {
    for (priority, term, factor, second) in [(false, 0x1c, 0x33, 246), (true, 0x1e, 0x70, 108)] {
        for mode in 0..4 {
            let (_duplex, mut s) = pair();
            let mut wire = Envelope::default();
            let mut feed = |s: &mut Streams, bytes: &[u8]| {
                let frame = s.frame(bytes);
                wire.input(s, &frame, CAP | SHORT);
            };
            let mut whole = match mode {
                0 => vec![2, 1, term + 1, 0, 0, 1, 0, 0, 0, 0, 0],
                1 if priority => vec![2, 1, 0x11, 1, 0, 3, 0, 0, 0, 0, 11],
                1 => vec![2, 1, 0x14, 1, 0, 1, 0, 0, 0, 0, 11],
                _ => vec![],
            };
            if mode < 2 {
                whole.extend([0, 0xbe, 0xaf, 0, factor, 0xaf, 0, 0x43, 0, 0, 0]);
                feed(&mut s, &whole);
            } else {
                let mut half = if mode == 2 || !priority {
                    vec![2, 1, term, 0, 0, 1, 0, 0, 0, 0, 0]
                } else {
                    vec![2, 1, 0x11, 1, 0, 2, 0, 0, 0, 0, 7]
                };
                half.extend([0, 0x3a, 0x28, 0, factor, 0xaf, 0]);
                feed(&mut s, &half);
                assert_eq!(s.used, 0);
                feed(
                    &mut s,
                    &[
                        3, 2, term, 0, 0, 2, 0, 0, 0, 0, 1, 0, 130, 62, 0, second, 77, 0,
                    ],
                );
            }
            assert_eq!(s.used, 1);
            let source = [0, 2, 0x15, 0x15, 1, 0, term - 4, 1, 0, 2, 0, 0, 0];
            assert_eq!(packet::parse(&source).unwrap().numbered, &source[4..]);
            feed(&mut s, &source);
            assert_eq!(s.flows[&1].pipe.lock().unwrap().input, [2]);
        }
    }
}

#[test]
fn short_token_is_scoped_to_a_single_session_and_data_compacts_in_place() {
    let (_peer, mut s) = pair();
    let mut wire = Envelope::default();
    let mut mtu = Sizes::new(1280, 0);
    mtu.short();
    let data = [1, 0, 1, 0, 1, 0, 1, 2, 11, 0, 0];
    let mut frame = s.frame(&data);
    let short = [0x13, s.token[3], 1, 0, 0x18, 1, 0, 2, 0, 0, 0];
    wire.input(&mut s, &short, CAP | SHORT);
    assert_eq!(s.used, 0);
    let first = wire.prepare(&mut frame, &mtu);
    assert_eq!(first[0], 15);
    assert_eq!(&first[7..], &short[2..]);
    let mut bad = short;
    bad[1] ^= 1;
    wire.input(&mut s, &bad, CAP | SHORT);
    wire.input(&mut s, &short, CAP);
    assert_eq!(s.used, 0);
    wire.input(&mut s, &short, CAP | SHORT);
    assert_eq!(s.used, 1);
    let mut frame = s.frame(&data);
    let addr = frame[14..].as_ptr();
    let encoded = wire.prepare(&mut frame, &mtu);
    assert_eq!(encoded, short);
    assert_eq!(addr, encoded[7..].as_ptr());
    let mut second = Envelope::default();
    second.input(&mut s, &[0x13, short[1], 2, 1, 6], CAP | SHORT);
    assert_eq!(s.received.last, 1);
    assert!(mtu.accept(&[0, 1, 0, 35, 0, 38, 5, 0]));
    assert_eq!(wire.prepare(&mut s.frame(&data), &mtu)[0], 15);
}

#[test]
fn retry_can_alternate_between_short_and_long_sessions_without_reencoding_payload() {
    let (mut peer, mut s) = pair();
    s.input(&s.frame(&[0, 5, 13, 1, 0, 0, 0]));
    let mut wire = Envelope::default();
    let mut mtu = Sizes::new(1280, 0);
    mtu.short();
    let _ = wire.prepare(&mut s.frame(&[1, 0, 6]), &mtu);
    let incoming = s.frame(&[1, 0, 6]);
    wire.input(&mut s, &incoming, CAP | SHORT);
    s.flows.get_mut(&1).unwrap().sent = 1 << 24;
    s.flows.get_mut(&1).unwrap().limit = 1 << 26;
    let mut data = s.pool.allocate(0, 1080, 0);
    data.append(&[71; 1080]);
    peer.send.as_mut().start_send(data).unwrap();
    let mut frame = s.send_one().unwrap();
    let long = frame.clone();
    let short = wire.prepare(&mut frame, &mtu);
    assert_eq!(short.len() + 8, long.len());
    let packet = packet::parse(&short[2..]).unwrap();
    assert_eq!(packet.member, Some((2, 0)));
    assert!(matches!(packet.events().next(),Some(Event::Data(1,16777216,b,false)) if b==[71;1080]));
    let mut retry = s.retry(Instant::now() + Duration::from_secs(3)).unwrap();
    assert_eq!(retry, long);
    assert_eq!(wire.prepare(&mut retry, &mtu), short);
}

#[test]
fn parallel_stripes_and_repeated_copy_reports_keep_one_number_space() {
    let (_duplex, mut s) = pair();
    let mut wire = Envelope::default();
    let priority = s.frame(&[2, 1, 1, 0, 1, 1, 1, b'b', 0x10, 0, 0]);
    wire.input(&mut s, &priority, CAP);
    assert_eq!(s.received.last, 0);
    wire.input(&mut s, &priority, CAP | (1 << 7) | (1 << 8));
    assert_eq!((s.received.next, s.received.last), (1, 2));
    let copy = s.frame(&[0, 2, 0x15, 0x15, 1, 0, 0x18, 1, 0, b'a', 0, 0, 0]);
    wire.input(&mut s, &copy, CAP | SHORT);
    wire.input(&mut s, &copy, CAP | SHORT);
    let fin = s.frame(&[3, 2, 0x19, 1, 2, 1, 0, 2]);
    wire.input(&mut s, &fin, CAP | SHORT);
    assert_eq!(s.received.next, 4);
    let p = s.flows[&1].pipe.lock().unwrap();
    assert_eq!(p.input, b"ab");
    assert!(p.eof);
    drop(p);
    let close = s.frame(&[0, 5, 0x12, 0xe8, 7, 15, 15]);
    wire.input(&mut s, &close, CAP | SHORT);
    assert!(s.ended);
}
