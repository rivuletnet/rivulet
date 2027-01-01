use super::*;

#[test]
fn short_reports_truncate_counters_but_saturate_held_time() {
    let start = Instant::now();
    let mut stats = Stats::new(start);
    stats.counter = 0x8f00_0000_01ab_cdef;
    stats.packets = 0x0133_4567;
    stats.bytes = 0x0001_89ab_cdef;
    stats.latest = start + Duration::from_micros(0x0112_3456);
    let mut out = Vec::new();
    stats.report(
        &mut out,
        stats.latest + Duration::from_micros(MASK - 1),
        SHORT,
    );
    assert_eq!(
        out,
        [
            5, 17, 15, 0xab, 0xcd, 0xef, 0x33, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x12, 0x34,
            0x56, 0xff, 0xff, 0xfe,
        ]
    );
    let parsed = Report::parse(SHORT, &out[2..]).unwrap();
    assert_eq!(parsed.path, 15);
    assert_eq!(parsed.held, Duration::from_micros(MASK - 1));
    assert_eq!(
        parsed.counts(0x01ab_cdf0, None),
        Some((0x01ab_cdef, 0x0133_4567))
    );
    out.clear();
    stats.report(
        &mut out,
        stats.latest + Duration::from_micros(MASK + 1),
        SHORT,
    );
    assert_eq!(out[16..], [255; 3]);
    assert!(Report::parse(SHORT, &out[2..]).is_none());
}

#[test]
fn short_reports_require_negotiation_and_exact_field_lengths() {
    let now = Instant::now();
    let mut stats = Stats::new(now);
    let packet = || Packet {
        counter: 0,
        bytes: 64,
        now,
    };
    let local = Addresses::parse("10.9.0.2/24").unwrap();
    for caps in [0, SHORT_REPORTS] {
        let mut c = Control::new(local, false, caps);
        let (_, reply) = c.accept(&mut [REPORT | 15], &mut stats, packet()).unwrap();
        let reply = reply.unwrap();
        assert_eq!(reply.len(), if caps == 0 { 42 } else { 22 });
        assert_eq!(reply.len(), reply.capacity());
        assert!(c.stream_receipt(&mut stats, None).is_none());

        let mut fields = vec![FULL, 37];
        fields.extend([0; 37]);
        for len in [0, 16, 17, 18, 32, 33, 34] {
            fields.extend([SHORT, len]);
            fields.extend(vec![0; usize::from(len)]);
        }
        fields.extend([SHORT, 17, 16]);
        fields.extend([0; 16]);
        let mut frame = wrap(0, fields);
        assert!(
            c.accept(&mut frame, &mut stats, packet())
                .unwrap()
                .1
                .is_none()
        );
        assert_eq!(c.reports.len(), if caps == 0 { 1 } else { 2 });
        assert!(c.reports.iter().all(|r| r.short == (caps != 0)));
    }
}

#[test]
fn short_reports_resolve_against_sent_and_preceding_counts() {
    let wrap = 1 << 24;
    let mut report = Report::parse(SHORT, &[0; 17]).unwrap();
    report.counter = MASK;
    assert_eq!(report.counts(0, None), None);
    assert_eq!(report.counts(MASK, None), None);
    // An in-flight packet has crossed the boundary. Every packet up to
    // and including the one immediately before it was received.
    assert_eq!(report.counts(wrap + 1, None), Some((MASK, wrap)));
    report.counter = 4;
    report.packets = 2;
    assert_eq!(
        report.counts(wrap + 5, Some((MASK, wrap))),
        Some((wrap + 4, wrap + 2))
    );
    // Historical loss exceeds half a cycle. Matching the packet count
    // directly to the packet number would choose the wrong epoch.
    let previous = (2 * wrap, wrap - 1);
    assert_eq!(
        report.counts(2 * wrap + 5, Some(previous)),
        Some((2 * wrap + 4, wrap + 2))
    );
    assert_eq!(report.counts(2 * wrap + 4, Some(previous)), None);
}
