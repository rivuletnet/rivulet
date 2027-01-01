use super::*;

#[test]
fn tcp_packets_fit_one_source_frame_with_or_without_repair() {
    for fec in [false, true] {
        let mut tx = Frames::new(fec);
        let mut rx = Frames::new(fec);
        let packet = vec![0x45; TCP_MTU];
        let frames = tx.send(&packet);
        assert_eq!(frames.len(), 1);
        assert_eq!(rx.receive(&frames[0]), [packet]);
        assert!(
            frames
                .iter()
                .chain(tx.flush().iter())
                .all(|f| f.len() <= MAX_FRAME)
        );
    }
}

#[test]
fn plain_frames_reassemble_out_of_order_and_ignore_padding() {
    let mut tx = Frames::new(false);
    tx.set_loss(Some(1000));
    assert!(tx.send(&[]).is_empty());
    assert!(tx.send(&[0; MTU + 1]).is_empty());
    assert_eq!(tx.send(&[0x45]), [[1, 0, 1, 0, 0, 0, 0, 0x45]]);
    let packet: Vec<_> = (0..MTU).map(|n| n as u8).collect();
    let mut parts = tx.send(&packet);
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0].len(), MAX_FRAME);
    assert_eq!(
        &parts[1][..13],
        &[2, 0, 1, 0, 0, 0, 1, 4, 163, 5, 100, 0, 193]
    );
    assert!(!tx.pending());
    assert!(tx.flush().is_empty());

    let mut rx = Frames::new(true);
    parts[1].resize(1500, 0);
    assert!(rx.receive(&parts[1]).is_empty());
    assert!(rx.receive(&parts[1]).is_empty());
    assert_eq!(rx.receive(&parts[0]), [packet]);
    assert!(rx.receive(&parts[0]).is_empty());
    assert!(rx.receive(&parts[1]).is_empty());
    assert_eq!(rx.receive(&[1, 0, 1, 0, 0, 0, 0, 0x45, 0, 0]), [[0x45]]);
}

#[test]
fn repair_rate_has_hysteresis_and_resets_without_feedback() {
    let mut tx = Frames::new(true);
    let mut group = |loss| {
        tx.set_loss(loss);
        for k in 1..=8 {
            let frames = tx.send(&[0x45]);
            if !tx.pending() {
                return (k, frames.len() - 1);
            }
        }
        panic!("generation exceeded eight sources");
    };
    assert_eq!(group(Some(10)), (8, 2));
    assert_eq!(group(Some(5)), (8, 1));
    assert_eq!(group(Some(14)), (8, 1));
    assert_eq!(group(Some(15)), (8, 2));
    assert_eq!(group(Some(79)), (8, 2));
    assert_eq!(group(Some(80)), (6, 2));
    assert_eq!(group(Some(51)), (6, 2));
    assert_eq!(group(Some(50)), (8, 2));
    assert_eq!(group(Some(1000)), (6, 2));
    assert_eq!(group(None), (8, 2));
    assert_eq!(group(Some(0)), (8, 1));
    assert_eq!(group(None), (8, 2));
}

#[test]
fn feedback_applies_between_fragments_but_never_mid_generation() {
    let mut tx = Frames::new(true);
    let mut rx = Frames::new(true);
    tx.set_loss(Some(100));
    for i in 0..4 {
        assert_eq!(rx.receive(&tx.send(&[i])[0]), [[i]]);
    }
    tx.send(&[4]); // Lost along with both fragments of the next packet.
    tx.set_loss(Some(0));
    let packet = vec![0xab; MTU];
    let frames = tx.send(&packet);
    assert_eq!(
        frames.iter().map(|f| f[0]).collect::<Vec<_>>(),
        [7, 8, 8, 7]
    );
    assert!(rx.receive(&frames[1]).is_empty());
    assert_eq!(rx.receive(&frames[2]), [[4]]);

    // The second fragment started a light generation. Expiring the
    // feedback cannot change its repair count, even on an idle flush.
    tx.set_loss(None);
    for i in 5..9 {
        assert_eq!(rx.receive(&tx.send(&[i])[0]), [[i]]);
    }
    let repairs = tx.flush();
    assert_eq!(repairs.len(), 1);
    assert_eq!(rx.receive(&repairs[0]), [packet]);
    for i in 9..14 {
        tx.send(&[i]);
    }
    assert_eq!(tx.flush().len(), 2);
}

#[test]
fn overlap_does_not_count_twice_or_overwrite_existing_data() {
    let mut rx = Frames::new(false);
    let part = |id, offset, total, x, y| [2, 0, id, 0, 0, 0, 7, 0, offset, 0, total, 0, 2, x, y];
    assert!(rx.receive(&part(9, 1, 4, 2, 3)).is_empty());
    assert!(rx.receive(&part(8, 0, 4, 1, 2)).is_empty());
    assert!(rx.receive(&part(9, 0, 3, 1, 2)).is_empty());
    assert!(rx.receive(&part(9, 0, 4, 7, 8)).is_empty());
    assert!(rx.receive(&part(9, 2, 4, 3, 4)).is_empty());
    assert_eq!(rx.receive(&part(9, 0, 4, 1, 2)), [[1, 2, 3, 4]]);
}

#[test]
fn sequence_window_accepts_wrap_and_reordering_but_rejects_old_packets() {
    let mut tx = Frames::new(false);
    let mut rx = Frames::new(false);
    tx.sequence = u32::MAX - 1;
    let a = tx.send(&[1]);
    let b = tx.send(&[2]);
    let c = tx.send(&[3]);
    assert_eq!(rx.receive(&a[0]), [[1]]);
    assert_eq!(rx.receive(&c[0]), [[3]]);
    assert_eq!(rx.receive(&b[0]), [[2]]);
    assert!(rx.receive(&a[0]).is_empty());
    tx.sequence = 9000;
    assert_eq!(rx.receive(&tx.send(&[4])[0]), [[4]]);
    assert!(rx.receive(&b[0]).is_empty());
}

#[test]
fn repair_wire_vector_and_idle_flush() {
    let mut tx = Frames::new(true);
    assert!(!tx.pending());
    assert!(tx.flush().is_empty());
    let mut a = tx.send(&[0x45]).remove(0);
    assert_eq!(a, [7, 0, 0, 0, 0, 0, 0, 1, 0, 1, 0, 0, 0, 0, 0x45]);
    assert!(tx.pending());
    let b = tx.send(&[0x60, 0xee]);
    let mut repair = tx.flush().remove(0);
    // Independent §5.5 vector: seed 0 gives 0x41, 0x41. The first
    // symbol is one byte shorter, so its last term is implicitly zero.
    assert_eq!(
        repair,
        [
            8, 0, 0, 0, 0, 0, 2, 0, 11, 0, 0, 0, 0, 0, 0x41, 0, 0, 0xc3, 0, 0, 0, 0x41, 0x90, 0xeb
        ]
    );
    assert!(!tx.pending());
    assert!(tx.flush().is_empty());
    let mut rx = Frames::new(true);
    a.resize(1300, 0);
    repair.resize(1300, 0);
    assert_eq!(rx.receive(&a), [[0x45]]);
    assert_eq!(rx.receive(&repair), [[0x60, 0xee]]);
    assert!(rx.receive(&b[0]).is_empty());

    let mut plain = Frames::new(false);
    assert!(plain.receive(&repair).is_empty());
    assert_eq!(plain.receive(&a), [[0x45]]);
    assert_eq!(plain.receive(&b[0]), [[0x60, 0xee]]);
    assert_eq!(&tx.send(&[1])[0][..7], &[7, 0, 0, 0, 1, 0, 0]);
    assert_eq!(rx.receive(&tx.flush()[0]), [[1]]);
}

#[test]
fn any_two_losses_including_repairs_in_both_orders() {
    let mut tx = Frames::new(true);
    let packets: Vec<_> = (1..=8).map(|i| vec![i; i as usize * 147]).collect();
    let frames: Vec<_> = packets.iter().flat_map(|p| tx.send(p)).collect();
    assert_eq!(frames.len(), 10);
    assert!(!tx.pending());
    for first in 0..10 {
        for second in first + 1..10 {
            for reverse in [false, true] {
                let mut rx = Frames::new(true);
                let mut got = Vec::new();
                for i in 0..10 {
                    let i = if reverse { 9 - i } else { i };
                    if i != first && i != second {
                        got.extend(rx.receive(&frames[i]));
                        assert!(rx.receive(&frames[i]).is_empty());
                    }
                }
                got.sort();
                assert_eq!(got, packets, "losses {first}, {second}, reverse {reverse}");
                assert!(rx.receive(&frames[first]).is_empty());
                assert!(rx.receive(&frames[second]).is_empty());
            }
        }
    }
}

#[test]
fn both_fragments_recovered_across_generations() {
    let mut tx = Frames::new(true);
    let mut rx = Frames::new(true);
    for i in 0..7 {
        assert_eq!(rx.receive(&tx.send(&[i])[0]), [[i]]);
    }
    let packet = vec![0xab; MTU];
    let frames = tx.send(&packet);
    assert_eq!(
        frames.iter().map(|f| f[0]).collect::<Vec<_>>(),
        [7, 8, 8, 7]
    );
    assert_eq!(frames[1].len(), MAX_FRAME);
    assert!(frames.iter().all(|f| f.len() <= MAX_FRAME));
    assert!(tx.pending());
    assert!(rx.receive(&tx.flush()[0]).is_empty());
    assert_eq!(rx.receive(&frames[2]), [packet]);
    for f in frames {
        assert!(rx.receive(&f).is_empty());
    }
}

#[test]
fn large_peer_generation_and_high_seed() {
    // 128 DATA frames of one byte (seq + 1), missing the last.
    let repair = [
        8, 0, 0, 0, 4, 0, 128, 0, 10, 255, 255, 255, 255, 0, 0x8e, 0xd8, 0, 0xd8, 0, 0, 0, 0xc3,
        0xd2,
    ];
    let mut rx = Frames::new(true);
    assert!(rx.receive(&repair).is_empty());
    for i in 0..127 {
        let frame = [7, 0, 0, 0, 4, 0, i, 1, 0, 1, 0, 0, 0, i, i + 1];
        let got = rx.receive(&frame);
        if i == 126 {
            assert_eq!(got, [[127], [128]]);
        } else {
            assert_eq!(got, [[i + 1]]);
        }
    }
}

#[test]
fn malformed_headers_and_repairs_do_not_complete_packets() {
    let mut tx = Frames::new(true);
    let frames = tx.send(&[0x60; MTU]);
    let repair = tx.flush().remove(0);
    let mut rx = Frames::new(true);
    for frame in [&frames[0], &frames[1], &repair] {
        for len in 0..frame.len() {
            assert!(rx.receive(&frame[..len]).is_empty());
        }
    }
    for (at, value) in [(5, 0u16), (5, 129), (7, 0), (7, 65535)] {
        let mut bad = repair.clone();
        bad[at..at + 2].copy_from_slice(&value.to_be_bytes());
        assert!(rx.receive(&bad).is_empty());
    }
    for (at, value) in [
        (7, 65535u16),
        (9, 0),
        (9, MTU as u16 + 1),
        (11, 0),
        (11, 65535),
    ] {
        let mut bad = frames[0].clone();
        bad[7 + at..9 + at].copy_from_slice(&value.to_be_bytes());
        assert!(rx.receive(&bad).is_empty());
    }
    assert!(rx.receive(&[7; 200]).is_empty());
    assert!(rx.receive(&[1, 0, 0, 0, 0, 0, 0]).is_empty());
    assert!(rx.receive(&repair).is_empty());
    assert_eq!(rx.receive(&frames[1]), [vec![0x60; MTU]]);
}

#[test]
fn dependent_repairs_wait_for_an_independent_row() {
    let mut tx = Frames::new(true);
    tx.send(&[0x45]);
    tx.send(&[0x60, 0xee]);
    let mut repair = tx.flush().remove(0);
    let mut rx = Frames::new(true);
    assert!(rx.receive(&repair).is_empty());
    // The high bit of the seed has no effect on the first two coefficients.
    repair[9] = 0x80;
    assert!(rx.receive(&repair).is_empty());
    let independent = [
        8, 0, 0, 0, 0, 0, 2, 0, 11, 255, 255, 255, 255, 0, 0x1a, 0x3f, 0, 0x23, 0, 0, 0, 0xff,
        0x0a, 0x56,
    ];
    assert_eq!(rx.receive(&independent), [vec![0x45], vec![0x60, 0xee]]);
}

#[test]
fn evicted_groups_do_not_mix_with_recent_packets() {
    let mut tx = Frames::new(true);
    let mut rx = Frames::new(true);
    let mut repairs = Vec::new();
    for i in 0..65 {
        assert_eq!(rx.receive(&tx.send(&[i])[0]), [[i]]);
        tx.send(&[i, i]);
        repairs.push(tx.flush().remove(0));
    }
    assert!(rx.receive(&repairs[0]).is_empty());
    assert_eq!(rx.receive(&repairs[64]), [[64, 64]]);
}

#[test]
fn stale_fragment_does_not_survive_a_full_sequence_cycle() {
    let mut tx = Frames::new(false);
    let mut rx = Frames::new(false);
    let old = tx.send(&[1; MTU]);
    assert!(rx.receive(&old[0]).is_empty());
    for seq in [1 << 30, 2 << 30, 3 << 30] {
        tx.sequence = seq;
        assert_eq!(rx.receive(&tx.send(&[4])[0]), [[4]]);
    }
    tx.sequence = 0;
    let new = tx.send(&[2; MTU]);
    assert!(rx.receive(&new[1]).is_empty());
    assert_eq!(rx.receive(&new[0]), [vec![2; MTU]]);
}

#[test]
fn short_sources_and_repairs_share_the_long_sequence_space() {
    let mut rx = Frames::new(true);
    let source = [0x15, 0, 1, 0, 0x14, 0, 0, 1, 0xab];
    assert!(rx.receive(&source).is_empty());
    rx.compact = true;
    assert_eq!(rx.receive(&[0x15, 0, 0, 0, 0x14, 0, 0, 0, 0xaa]), [[0xaa]]);
    // Generation 1, ordinal 1. The repair covers the short inner encoding.
    assert_eq!(
        rx.receive(&[0x16, 0, 1, 0, 1, 0, 42, 168, 0, 0, 91, 38]),
        [[0xab]]
    );
    assert!(rx.receive(&source).is_empty());
    assert!(rx.receive(&[1, 0, 1, 0, 0, 0, 1, 0xab]).is_empty());
    assert_eq!(rx.receive(&[1, 0, 1, 0, 255, 255, 255, 0xbb]), [[0xbb]]);
    assert_eq!(rx.receive(&[0x14, 0, 0, 0, 0xcc]), [[0xcc]]);
    assert_eq!(rx.received, 0x100_0000);
    assert_eq!(rx.receive(&[0x14, 255, 255, 254, 0xdd]), [[0xdd]]);
    assert_eq!(rx.received, 0x100_0000);
    assert_eq!(extend(0xffff, 1, 16), 0x1_0001);
    assert_eq!(extend(0xffff_ffff, 0, 24), 0);
}
