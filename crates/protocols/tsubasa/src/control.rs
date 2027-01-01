//! v2 declarations and feedback (sections 5.2, 5.3 and 5.10).
use crate::{mtu, settings::Addresses};
use std::{
    net::{Ipv4Addr, Ipv6Addr},
    time::Duration,
};
use tokio::time::Instant;

pub(crate) mod knock;
pub(super) const SHORT_REPORTS: u64 = 1 << 25;
const FULL: u8 = 1;
const SHORT: u8 = 5;
const MASK: u64 = (1 << 24) - 1;

const FIELDS: u8 = 0x80;
const REPORT: u8 = 0x40;
const KEEPALIVE: u8 = 3;
const ADDRESS: u8 = 0x14;
const ADDRESS6: u8 = 0x15;
const REPAIRS: u8 = 0x10;
const SIZES: u8 = 0x11;
const WANTED: u8 = 0x17;
const CARRY: u8 = 0x12;
const SEEN: u8 = 2;

pub(super) struct Control {
    pub(super) knock: Option<Box<knock::Request>>,
    address: Option<Ipv4Addr>,
    address6: Option<Ipv6Addr>,
    repairs: bool,
    sizes: bool,
    size_version: u16,
    request_reports: bool,
    report_tag: u8,
    pub(super) reports: Vec<Report>,
    carry: Option<u8>,
    pub(super) mtu: mtu::Sizes,
    retry: Duration,
    pub(super) next: Option<Instant>,
    interval: Option<Duration>,
    wanted_version: Option<u16>,
}

impl Control {
    pub(super) fn new(local: Addresses, fec: bool, capabilities: u64) -> Self {
        Self {
            knock: None,
            address: Some(local.v4),
            address6: local.v6,
            repairs: fec,
            sizes: true,
            size_version: 1,
            request_reports: false,
            report_tag: if capabilities & SHORT_REPORTS != 0 {
                SHORT
            } else {
                FULL
            },
            reports: Vec::new(),
            carry: None,
            mtu: mtu::Sizes::new(mtu::DEFAULT, 0),
            retry: Duration::from_millis(250),
            next: None,
            interval: None,
            wanted_version: None,
        }
    }

    // §5.2: keep the peer's exclusions and version the new local ceiling.
    pub(super) fn rebound(&mut self, payload: u16) -> bool {
        if payload < self.mtu.local {
            if !self.mtu.shrink(payload) {
                return false;
            }
            self.size_version = self.size_version.wrapping_add(1);
            self.sizes = true;
        }
        true
    }

    pub(super) fn measure(&mut self) {
        self.request_reports = true;
    }

    pub(super) fn multiple_addresses(&mut self, count: u8) {
        self.carry = Some(0x40 | count); // §5.9, even on a single-port server.
    }

    pub(super) fn omit_address(&mut self) {
        self.address = None;
        self.address6 = None;
    }

    pub(super) fn announce(&mut self, now: Instant) -> Vec<u8> {
        let mut fields = Vec::with_capacity(27);
        if let Some(knock) = &self.knock {
            knock.declare(&mut fields);
        }
        if let Some(ip) = self.address {
            fields.extend([ADDRESS, 7, 0, 1]);
            fields.extend(ip.octets());
            fields.push(32);
        }
        if let Some(ip) = self.address6 {
            fields.extend([ADDRESS6, 19, 0, 1]);
            fields.extend(ip.octets());
            fields.push(128);
        }
        if self.repairs {
            fields.extend([REPAIRS, 7, 0, 1, 0, 2, 0, 0, 0]);
        }
        if self.sizes {
            fields.extend([SIZES, 8]);
            fields.extend(self.size_version.to_be_bytes());
            fields.extend([0; 4]);
            fields.extend(self.mtu.local.to_be_bytes());
        }
        if self.request_reports {
            fields.extend([WANTED, 6, 0, 1]);
            fields.extend(100_000u32.to_be_bytes());
        }
        if let Some(paths) = self.carry {
            fields.extend([CARRY, 3, 0, 1, paths]);
        }
        self.next = Some(now + self.retry);
        self.retry = (self.retry * 2).min(Duration::from_secs(15));
        wrap(KEEPALIVE | REPORT, fields)
    }

    // Split first, then hand only the application frame to FEC. A malformed
    // length must never allow the fields to be interpreted as packet data.
    pub(super) fn accept<'a>(
        &mut self,
        buf: &'a mut [u8],
        stats: &mut Stats,
        packet: Packet,
    ) -> Option<(&'a [u8], Option<Vec<u8>>)> {
        self.reports.clear();
        let ty = *buf.first()?;
        let stream = matches!(ty & 0x3f, 15 | 0x13);
        if stream && self.wanted_version.is_none() {
            self.interval = Some(Duration::from_millis(250));
        }
        let (body, fields) = if ty & FIELDS != 0 {
            let (all, len) = buf.split_last_chunk_mut::<2>()?;
            let start = all.len().checked_sub(u16::from_be_bytes(*len) as usize)?;
            if start == 0 {
                return None;
            }
            all.split_at_mut(start)
        } else {
            (buf, &mut [][..])
        };
        body[0] &= 0x3f;
        let mut seen = Vec::new();
        let mut mtu = self.mtu;
        let mut rest = &fields[..];
        let mut knocked = None;
        while !rest.is_empty() {
            let (&[tag, len], tail) = rest.split_first_chunk::<2>()?;
            let (value, tail) = tail.split_at_checked(len as usize)?;
            rest = tail;
            if tag == self.report_tag {
                if self.reports.len() < 16
                    && let Some(report) = Report::parse(tag, value)
                {
                    self.reports.push(report);
                }
            } else if tag == SEEN {
                for ack in value.as_chunks::<3>().0 {
                    match ack {
                        [ADDRESS, 0, 1] => self.address = None,
                        [ADDRESS6, 0, 1] => self.address6 = None,
                        [REPAIRS, 0, 1] => self.repairs = false,
                        [SIZES, a, b] if u16::from_be_bytes([*a, *b]) == self.size_version => {
                            self.sizes = false
                        }
                        [WANTED, 0, 1] => self.request_reports = false,
                        [CARRY, 0, 1] => self.carry = None,
                        [0x1c, 0, 1] => {
                            if let Some(knock) = &mut self.knock {
                                knock.seen = true;
                            }
                        }
                        _ => {}
                    }
                }
                if self.address.is_none()
                    && self.address6.is_none()
                    && !self.repairs
                    && !self.sizes
                    && !self.request_reports
                    && self.carry.is_none()
                    && self.knock.as_ref().is_none_or(|k| k.seen)
                {
                    self.next = None;
                }
            } else if tag >= 0x10 && value.len() >= 2 && seen.len() < 255 {
                if tag == SIZES && !mtu.accept(value) {
                    continue;
                }
                if tag == 0x1d
                    && let Some(knock) = &self.knock
                {
                    knocked = knock.reply(value).or(knocked);
                }
                seen.extend([tag, value[0], value[1]]);
                if tag == WANTED
                    && let Ok(bytes) = <[u8; 4]>::try_from(&value[2..])
                {
                    let version = u16::from_be_bytes([value[0], value[1]]);
                    if self
                        .wanted_version
                        .is_none_or(|v| (version.wrapping_sub(v) as i16) > 0)
                    {
                        let micros = u32::from_be_bytes(bytes);
                        self.interval = (micros != 0)
                            .then(|| Duration::from_micros(u64::from(micros.max(1000))));
                        self.wanted_version = Some(version);
                    }
                }
            }
        }
        if let Some(accepted) = knocked
            && let Some(knock) = self.knock.take()
        {
            knock.finish(accepted);
        }
        self.mtu = mtu;
        stats.record(&packet);
        // Ordinary STREAM receipts are cumulative within one read burst.
        // Explicit probes and control fields still get an immediate response.
        stats.stream |= stream;
        let report = ty & REPORT != 0
            || (stream && !seen.is_empty())
            || (body[0] != 0 && self.interval.is_some_and(|i| stats.due(i, packet.now)));
        if !report && seen.is_empty() {
            return Some((body, None));
        }
        let seen_len = if seen.is_empty() { 0 } else { seen.len() + 2 };
        let fields = seen_len + if report { self.report_len() } else { 0 };
        let mut reply = Vec::with_capacity(fields + 3);
        reply.push(FIELDS);
        if !seen.is_empty() {
            reply.extend([SEEN, seen.len() as u8]);
            reply.extend(seen);
        }
        if report {
            stats.report(&mut reply, packet.now, self.report_tag);
        }
        reply.extend((fields as u16).to_be_bytes());
        Some((body, Some(reply)))
    }

    fn report_len(&self) -> usize {
        if self.report_tag == SHORT { 19 } else { 39 }
    }

    pub(super) fn stream_receipt(
        &self,
        stats: &mut Stats,
        ack: Option<Vec<u8>>,
    ) -> Option<Vec<u8>> {
        if !stats.stream {
            return ack;
        }
        let mut out = ack.unwrap_or_else(|| Vec::with_capacity(self.report_len() + 3));
        if out.is_empty() {
            out.push(0);
        }
        out[0] |= FIELDS;
        stats.report(&mut out, Instant::now(), self.report_tag);
        out.extend((self.report_len() as u16).to_be_bytes());
        Some(out)
    }
}

fn wrap(ty: u8, fields: Vec<u8>) -> Vec<u8> {
    let mut out = Vec::with_capacity(fields.len() + 3);
    out.push(ty | FIELDS);
    out.extend_from_slice(&fields);
    out.extend((fields.len() as u16).to_be_bytes());
    out
}

// Only the cumulative counters and held time feed the estimator (§5.3).
// Neither format needs a copy of the optional 128-bit receipt bitmap.
#[derive(Clone, Copy)]
pub(super) struct Report {
    pub(super) path: usize,
    pub(super) short: bool,
    pub(super) counter: u64,
    pub(super) packets: u64,
    pub(super) bytes: u32,
    pub(super) held: Duration,
}

impl Report {
    fn parse(tag: u8, value: &[u8]) -> Option<Self> {
        if tag == SHORT {
            if !matches!(value.len(), 17 | 33) || value[0] >= 16 {
                return None;
            }
            let read =
                |i: usize| u32::from_be_bytes([0, value[i], value[i + 1], value[i + 2]]) as u64;
            let held = read(14);
            return (held != MASK).then(|| Self {
                path: usize::from(value[0]),
                short: true,
                counter: read(1),
                packets: read(4),
                bytes: u32::from_be_bytes(value[7..11].try_into().unwrap()),
                held: Duration::from_micros(held),
            });
        }
        if !matches!(value.len(), 37 | 53) || value[0] != value[1] & 0x7f {
            return None;
        }
        Some(Self {
            path: usize::from(value[0]),
            short: false,
            counter: u64::from_be_bytes(value[1..9].try_into().ok()?),
            packets: u64::from_be_bytes(value[9..17].try_into().ok()?),
            bytes: u32::from_be_bytes(value[21..25].try_into().ok()?),
            held: Duration::from_micros(u32::from_be_bytes(value[33..37].try_into().ok()?).into()),
        })
    }

    pub(super) fn counts(&self, sent: u64, previous: Option<(u64, u64)>) -> Option<(u64, u64)> {
        if !self.short {
            return Some((self.counter & ((1 << 56) - 1), self.packets));
        }
        // The latest sent number with this suffix, even across a wrap.
        let last = sent.checked_sub(1)?;
        let number = last.checked_sub(last.wrapping_sub(self.counter) & MASK)?;
        // Predict the count assuming no new loss, then take the closest
        // count with the reported suffix. Use the reported path's history.
        let (n, count) = previous.unwrap_or_default();
        let expected = number.checked_sub(n)? + count;
        let delta = self.packets.wrapping_sub(expected) & MASK;
        let packets = if delta >= 1 << 23 {
            expected.checked_sub((MASK + 1) - delta)?
        } else {
            expected + delta
        };
        Some((number, packets))
    }
}

pub(super) struct Packet {
    pub(super) counter: u64,
    pub(super) bytes: usize,
    pub(super) now: Instant,
}

pub(super) struct Stats {
    start: Instant,
    latest: Instant,
    last_report: Instant,
    counter: u64,
    packets: u64,
    bytes: u64,
    reported: u64,
    stream: bool,
}

impl Stats {
    pub(super) fn new(start: Instant) -> Self {
        Self {
            start,
            latest: start,
            last_report: start,
            counter: 0,
            packets: 0,
            bytes: 0,
            reported: 0,
            stream: false,
        }
    }

    fn record(&mut self, packet: &Packet) {
        if self.packets == 0 || packet.counter > self.counter {
            self.latest = packet.now;
            self.counter = packet.counter;
        }
        self.packets += 1;
        self.bytes += packet.bytes as u64;
    }

    fn due(&self, interval: Duration, now: Instant) -> bool {
        let elapsed = now.duration_since(self.last_report);
        elapsed >= interval
            && (self.bytes - self.reported >= 3200 || elapsed >= Duration::from_millis(250))
    }

    fn report(&mut self, out: &mut Vec<u8>, now: Instant, tag: u8) {
        self.stream = false;
        let path = ((self.counter >> 56) as u8) & 0x7f;
        let received = self.latest.duration_since(self.start).as_micros() as u64;
        let held = now.duration_since(self.latest).as_micros();
        if tag == SHORT {
            out.extend([SHORT, 17, path]);
            out.extend_from_slice(&self.counter.to_be_bytes()[5..]);
            out.extend_from_slice(&self.packets.to_be_bytes()[5..]);
            out.extend((self.bytes as u32).to_be_bytes());
            out.extend_from_slice(&received.to_be_bytes()[5..]);
            out.extend_from_slice(&(held.min(MASK as u128) as u32).to_be_bytes()[1..]);
        } else {
            out.extend([FULL, 37, path]);
            for n in [self.counter, self.packets, self.bytes, received] {
                out.extend(n.to_be_bytes());
            }
            out.extend((held.min(u32::MAX as u128) as u32).to_be_bytes());
        }
        self.last_report = now;
        self.reported = self.bytes;
    }
}

#[cfg(test)]
mod short_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declarations_are_retried_only_until_acknowledged() {
        let now = Instant::now();
        let mut stats = Stats::new(now);
        let mut c = Control::new(Addresses::parse("10.9.0.2/24").unwrap(), true, 0);
        let pkt = || Packet {
            counter: 0,
            bytes: 64,
            now,
        };
        let first = c.announce(now);
        assert_eq!(&first[1..10], &[ADDRESS, 7, 0, 1, 10, 9, 0, 2, 32]);
        let mut ack = wrap(0, vec![SEEN, 6, ADDRESS, 0, 1, REPAIRS, 0, 1]);
        assert!(c.accept(&mut ack, &mut stats, pkt()).unwrap().1.is_none());
        assert_eq!(c.announce(now)[1], SIZES);
        c.accept(&mut wrap(0, vec![SEEN, 3, SIZES, 0, 1]), &mut stats, pkt())
            .unwrap();
        assert!(c.next.is_none());
    }

    #[test]
    fn ipv6_has_its_own_declaration_and_acknowledgement_and_stays_off_the_relay() {
        let local = Addresses::parse("10.9.0.2/24,fd09::2/64").unwrap();
        let now = Instant::now();
        let mut c = Control::new(local, false, 0);
        let mut stats = Stats::new(now);
        let first = c.announce(now);
        assert_eq!(&first[10..14], &[ADDRESS6, 19, 0, 1]);
        assert_eq!(first[14..30], local.v6.unwrap().octets());
        assert_eq!(first[30], 128);
        let pkt = || Packet {
            counter: 0,
            bytes: 64,
            now,
        };
        let mut partial = wrap(0, vec![SEEN, 9, ADDRESS, 0, 1, SIZES, 0, 1, ADDRESS6, 0, 0]);
        c.accept(&mut partial, &mut stats, pkt()).unwrap();
        assert!(c.next.is_some());
        assert_eq!(&c.announce(now)[1..22], &first[10..31]);
        let mut ack = wrap(0, vec![SEEN, 3, ADDRESS6, 0, 1]);
        c.accept(&mut ack, &mut stats, pkt()).unwrap();
        assert!(c.next.is_none());

        let mut relay = Control::new(local, false, 0);
        relay.omit_address();
        assert_eq!(relay.announce(now)[1], SIZES);
    }

    #[test]
    fn sizes_are_advertised_per_session_and_only_applied_after_a_complete_declaration() {
        let mut c = Control::new(Addresses::parse("10.9.0.2/24").unwrap(), false, 0);
        c.mtu = mtu::Sizes::new(1232, 0);
        let now = Instant::now();
        let mut stats = Stats::new(now);
        let pkt = || Packet {
            counter: 0,
            bytes: 64,
            now,
        };
        assert!(c.announce(now).ends_with(&[4, 208, 0, 19]));
        let mut bad = wrap(0, vec![SIZES, 8, 0, 1, 0, 0, 0, 0, 4, 0, SEEN, 3]);
        assert!(c.accept(&mut bad, &mut stats, pkt()).is_none());
        assert_eq!(c.mtu.frame_limit(), 1232 - 28);
        let mut good = wrap(0, vec![SIZES, 8, 0, 1, 0, 0, 0, 0, 4, 0]);
        let (_, reply) = c.accept(&mut good, &mut stats, pkt()).unwrap();
        assert_eq!(reply, Some(wrap(0, vec![SEEN, 3, SIZES, 0, 1])));
        assert_eq!(c.mtu.frame_limit(), 1024 - 28);
        assert!(c.rebound(980));
        c.accept(
            &mut wrap(0, vec![SEEN, 6, ADDRESS, 0, 1, SIZES, 0, 1]),
            &mut stats,
            pkt(),
        )
        .unwrap();
        assert_eq!(&c.announce(now)[1..5], &[SIZES, 8, 0, 2]);
        assert_eq!(c.mtu.frame_limit(), 980 - 28);
        c.accept(&mut wrap(0, vec![SEEN, 3, SIZES, 0, 2]), &mut stats, pkt())
            .unwrap();
        assert!(c.next.is_none());
    }

    #[test]
    fn measurement_request_is_acknowledged_separately() {
        let now = Instant::now();
        let mut c = Control::new(Addresses::parse("10.9.0.2/24").unwrap(), false, 0);
        c.measure();
        let mut stats = Stats::new(now);
        let pkt = || Packet {
            counter: 0,
            bytes: 64,
            now,
        };
        c.accept(
            &mut wrap(0, vec![SEEN, 6, ADDRESS, 0, 1, SIZES, 0, 1]),
            &mut stats,
            pkt(),
        )
        .unwrap();
        assert_eq!(
            c.announce(now),
            wrap(KEEPALIVE | REPORT, vec![WANTED, 6, 0, 1, 0, 1, 134, 160])
        );
        c.accept(&mut wrap(0, vec![SEEN, 3, WANTED, 0, 1]), &mut stats, pkt())
            .unwrap();
        assert!(c.next.is_none());
    }

    #[test]
    fn burst_receipt_keeps_the_latest_counter_and_flushes_even_without_inner_data() {
        let mut c = Control::new(Addresses::parse("10.9.0.2/24").unwrap(), false, 0);
        let now = Instant::now();
        let mut stats = Stats::new(now);
        let pkt = |counter| Packet {
            counter,
            bytes: 1200,
            now,
        };
        for n in [1, 3, 2] {
            assert!(c.accept(&mut [15], &mut stats, pkt(n)).unwrap().1.is_none());
        }
        let receipt = c.stream_receipt(&mut stats, Some(vec![15, 1, 2])).unwrap();
        assert_eq!(&receipt[..6], &[FIELDS | 15, 1, 2, 1, 37, 0]);
        assert_eq!(&receipt[6..14], &3u64.to_be_bytes());
        assert_eq!(&receipt[14..22], &3u64.to_be_bytes());
        assert_eq!(&receipt[22..30], &3600u64.to_be_bytes());
        assert_eq!(&receipt[42..], &[0, 39]);
        assert!(c.stream_receipt(&mut stats, None).is_none());
        c.accept(&mut [15], &mut stats, pkt(4)).unwrap();
        assert_eq!(c.stream_receipt(&mut stats, None).unwrap()[0], FIELDS);
        assert!(
            c.accept(&mut [REPORT | 15], &mut stats, pkt(5))
                .unwrap()
                .1
                .is_some()
        );
        assert!(c.stream_receipt(&mut stats, None).is_none());
        assert_eq!(c.stream_receipt(&mut stats, Some(vec![15])), Some(vec![15]));
    }

    #[test]
    fn reports_track_the_highest_number_and_do_not_echo() {
        let now = Instant::now();
        let mut stats = Stats::new(now);
        let mut c = Control::new(Addresses::parse("10.9.0.2/24").unwrap(), false, 0);
        let pkt = |n: u64| Packet {
            counter: (1 << 63) | (2 << 56) | n,
            bytes: 100,
            now,
        };
        c.accept(&mut [3], &mut stats, pkt(7)).unwrap();
        let mut request = wrap(REPORT | 3, vec![0x13, 4, 0, 1, 1, 2]);
        let (frame, reply) = c.accept(&mut request, &mut stats, pkt(5)).unwrap();
        assert_eq!(frame, [3]);
        let mut reply = reply.unwrap();
        assert_eq!(&reply[..9], &[FIELDS, SEEN, 3, 0x13, 0, 1, 1, 37, 2]);
        assert_eq!(&reply[9..17], &pkt(7).counter.to_be_bytes());
        assert!(
            c.accept(&mut reply, &mut stats, pkt(8))
                .unwrap()
                .1
                .is_none()
        );
        assert_eq!(c.reports.len(), 1);
        assert_eq!(c.reports[0].path, 2);
        assert_eq!(c.reports[0].counter, pkt(7).counter);
        assert_eq!(c.reports[0].packets, 2);
        for bad in [&[][..], &[FIELDS, 0, 1], &[FIELDS, 1, 3, 0, 2]] {
            assert!(c.accept(&mut bad.to_vec(), &mut stats, pkt(9)).is_none());
        }
    }
}
