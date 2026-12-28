use super::*;

fn bulk(bps: &[u64]) -> DirectionDelta {
    let mut interior = [None; 2];
    for (slot, v) in interior.iter_mut().zip(bps) {
        *slot = Some(*v);
    }
    DirectionDelta {
        interior_bps: interior,
        bulk_ms: 1000,
        ..DirectionDelta::default()
    }
}

fn path(n: u64) -> PathCounts {
    PathCounts {
        in_segments: 100 * n,
        in_out_of_order: 3 * n,
        out_segments: 10 * n,
        out_retransmitted: n,
    }
}

fn full_transfer() -> Transfer {
    let mut t = Transfer::default();
    t.add(&Delta {
        down: DirectionDelta {
            stalls: 1,
            stall_ms: 4420,
            unrecovered: 1,
            ..bulk(&[48_000_000, 47_000_000])
        },
        up: bulk(&[1_000_000]),
        path: path(1),
        queue_ms: Some(30.0),
    });
    t
}

fn full_outbound() -> OutboundTransfer {
    let mut o = OutboundTransfer::default();
    o.add_second(Direction::Down, 12 << 20, 1000, 3);
    o.add_second(Direction::Up, 1 << 20, 1000, 1);
    o.add_flow(&Delta {
        down: DirectionDelta {
            stalls: 2,
            stall_ms: 3000,
            ..bulk(&[])
        },
        path: path(2),
        queue_ms: Some(12.0),
        ..Delta::default()
    });
    o
}

fn encoded<T>(value: Option<&T>, encode: fn(Option<&T>, &mut Writer)) -> Vec<u8> {
    let mut w = Writer::default();
    encode(value, &mut w);
    w.into_bytes()
}

#[test]
fn speeds_count_seconds_in_units_of_100_kbit() {
    let t = full_transfer();
    assert_eq!(t.down.rate.total(), 2);
    let median = t.down.rate.quantile(0.5).unwrap();
    assert!((370.0..=600.0).contains(&median), "{median}");
    assert_eq!(t.up.rate.total(), 1);
    assert_eq!(
        t.down.stalls,
        Stalls {
            bulk_ms: 1000,
            stalls: 1,
            stall_ms: 4420,
            unrecovered: 1
        }
    );
    assert_eq!(t.path, path(1));
}

#[test]
fn nothing_is_a_single_zero_byte() {
    assert_eq!(encoded(None, Transfer::encode), [0]);
    assert_eq!(encoded(Some(&Transfer::default()), Transfer::encode), [0]);
    assert_eq!(encoded(None, OutboundTransfer::encode), [0]);
    assert_eq!(Transfer::decode(&mut Reader::new(&[0])).unwrap(), None);
    assert_eq!(
        OutboundTransfer::decode(&mut Reader::new(&[0])).unwrap(),
        None
    );
}

#[test]
fn both_round_trip() {
    let t = full_transfer();
    let bytes = encoded(Some(&t), Transfer::encode);
    let mut r = Reader::new(&bytes);
    assert_eq!(Transfer::decode(&mut r).unwrap().as_deref(), Some(&t));
    assert!(r.is_empty());

    // Only the parts there are.
    let only_path = Transfer {
        path: path(1),
        ..Transfer::default()
    };
    let bytes = encoded(Some(&only_path), Transfer::encode);
    assert_eq!(bytes[0], PATH);
    assert_eq!(
        Transfer::decode(&mut Reader::new(&bytes))
            .unwrap()
            .as_deref(),
        Some(&only_path)
    );

    let o = full_outbound();
    let bytes = encoded(Some(&o), OutboundTransfer::encode);
    assert_eq!(bytes[0], UP | DOWN | PATH | QUEUE);
    let mut r = Reader::new(&bytes);
    assert_eq!(
        OutboundTransfer::decode(&mut r).unwrap().as_deref(),
        Some(&o)
    );
    assert!(r.is_empty());
}

#[test]
fn unknown_flags_and_truncation_are_corrupt() {
    assert!(Transfer::decode(&mut Reader::new(&[QUEUE])).is_err());
    assert!(OutboundTransfer::decode(&mut Reader::new(&[1 << 4])).is_err());
    let bytes = encoded(Some(&full_transfer()), Transfer::encode);
    assert!(Transfer::decode(&mut Reader::new(&bytes[..bytes.len() - 1])).is_err());
    let bytes = encoded(Some(&full_outbound()), OutboundTransfer::encode);
    assert!(OutboundTransfer::decode(&mut Reader::new(&bytes[..bytes.len() - 1])).is_err());
}

#[test]
fn what_is_usual_scales_and_decays() {
    let one = full_transfer();
    let mut cell = Transfer::default();
    cell.merge(&one, 16);
    assert_eq!(cell.down.stalls.stall_ms, 4420 * 16);
    assert_eq!(cell.down.rate.total(), 32);
    assert_eq!(cell.path.out_retransmitted, 16);
    // Every count, rounded down, ends at zero.
    let decays = (0..100).take_while(|_| {
        cell.decay();
        !cell.is_empty()
    });
    assert!(decays.count() < 99, "{cell:?}");
}

#[test]
fn an_outbound_counts_busy_seconds_and_its_fastest() {
    let mut o = OutboundTransfer::default();
    // 32 KiB in a second is not busy; 64 KiB in half a second is.
    o.add_second(Direction::Down, 32 << 10, 1000, 0);
    assert!(o.is_empty());
    o.add_second(Direction::Down, 64 << 10, 500, 1);
    assert_eq!(o.down.rate.total(), 1);
    assert_eq!(o.down.peak_bps, (64 << 10) * 8 * 2);
    o.add_second(Direction::Down, 6 << 20, 1000, 4);
    o.add_second(Direction::Down, 3 << 20, 1000, 2);
    assert_eq!(o.down.rate.total(), 3);
    assert_eq!((o.down.peak_bps, o.down.peak_flows), ((6 << 20) * 8, 4));
    assert!(o.up.is_empty());

    // Flows add their stalls, path counts and queueing, not their speeds.
    o.add_flow(&Delta {
        up: DirectionDelta {
            stalls: 1,
            stall_ms: 1500,
            ..bulk(&[9_000_000])
        },
        path: path(1),
        queue_ms: Some(40.0),
        ..Delta::default()
    });
    assert!(o.up.rate.is_empty());
    assert_eq!(o.up.stalls.stalls, 1);
    assert_eq!(o.queue.total(), 1);
}

#[test]
fn outbounds_merge_with_the_faster_peak_and_the_earlier_on_a_tie() {
    let mut a = OutboundTransfer::default();
    a.add_second(Direction::Down, 4 << 20, 1000, 2);
    let mut b = OutboundTransfer::default();
    b.add_second(Direction::Down, 4 << 20, 1000, 5);
    b.add_flow(&Delta {
        path: path(1),
        ..Delta::default()
    });
    let mut merged = a.clone();
    merged.merge(&b);
    assert_eq!(merged.down.peak_flows, 2);
    assert_eq!(merged.down.rate.total(), 2);
    assert_eq!(merged.path, path(1));
    let mut c = OutboundTransfer::default();
    c.add_second(Direction::Down, 8 << 20, 1000, 7);
    merged.merge(&c);
    assert_eq!(
        (merged.down.peak_bps, merged.down.peak_flows),
        ((8 << 20) * 8, 7)
    );
}
