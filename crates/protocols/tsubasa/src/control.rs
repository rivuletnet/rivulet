//! v2 declarations and feedback (sections 5.2, 5.3 and 5.10).
use std::{net::Ipv4Addr, time::Duration};
use tokio::time::Instant;

const FIELDS: u8 = 0x80;
const REPORT: u8 = 0x40;
const KEEPALIVE: u8 = 3;
const ADDRESS: u8 = 0x14;
const REPAIRS: u8 = 0x10;
const SIZES: u8 = 0x11;
const WANTED: u8 = 0x17;
const CARRY: u8 = 0x12;
const SEEN: u8 = 2;

pub(super) struct Control {
    local: Ipv4Addr,
    address: bool,
    repairs: bool,
    sizes: bool,
    request_reports: bool,
    pub(super) reports: Vec<Report>,
    carry: Option<u8>,
    retry: Duration,
    pub(super) next: Option<Instant>,
    interval: Option<Duration>,
    wanted_version: Option<u16>,
}

impl Control {
    pub(super) fn new(local: Ipv4Addr, fec: bool) -> Self {
        Self {
            local,
            address: true,
            repairs: fec,
            sizes: true,
            request_reports: false,
            reports: Vec::new(),
            carry: None,
            retry: Duration::from_millis(250),
            next: None,
            interval: None,
            wanted_version: None,
        }
    }

    pub(super) fn measure(&mut self) {
        self.request_reports = true;
    }

    pub(super) fn multiple_addresses(&mut self, count: u8) {
        self.carry = Some(0x40 | count); // §5.9, even on a single-port server.
    }

    pub(super) fn omit_address(&mut self) {
        self.address = false;
    }

    pub(super) fn announce(&mut self, now: Instant) -> Vec<u8> {
        let mut fields = Vec::with_capacity(27);
        if self.address {
            fields.extend([ADDRESS, 7, 0, 1]);
            fields.extend(self.local.octets());
            fields.push(32);
        }
        if self.repairs {
            fields.extend([REPAIRS, 7, 0, 1, 0, 2, 0, 0, 0]);
        }
        if self.sizes {
            fields.extend([SIZES, 8, 0, 1, 0, 0, 0, 0]);
            fields.extend(1280u16.to_be_bytes());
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
        if ty & 0x3f == 15 && self.wanted_version.is_none() {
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
        let mut rest = &fields[..];
        while !rest.is_empty() {
            let (&[tag, len], tail) = rest.split_first_chunk::<2>()?;
            let (value, tail) = tail.split_at_checked(len as usize)?;
            rest = tail;
            if tag == 1 {
                if self.reports.len() < 16
                    && let Some(report) = Report::parse(value)
                {
                    self.reports.push(report);
                }
            } else if tag == SEEN {
                for ack in value.as_chunks::<3>().0 {
                    match ack {
                        [ADDRESS, 0, 1] => self.address = false,
                        [REPAIRS, 0, 1] => self.repairs = false,
                        [SIZES, 0, 1] => self.sizes = false,
                        [WANTED, 0, 1] => self.request_reports = false,
                        [CARRY, 0, 1] => self.carry = None,
                        _ => {}
                    }
                }
                if !self.address
                    && !self.repairs
                    && !self.sizes
                    && !self.request_reports
                    && self.carry.is_none()
                {
                    self.next = None;
                }
            } else if tag >= 0x10 && value.len() >= 2 && seen.len() < 255 {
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
        let mut reply = Vec::new();
        if !seen.is_empty() {
            reply.extend([SEEN, seen.len() as u8]);
            reply.extend(seen);
        }
        stats.record(&packet);
        // Ordinary STREAM receipts are cumulative within one read burst.
        // Explicit probes and control fields still get an immediate response.
        stats.stream |= body[0] == 15;
        if ty & REPORT != 0
            || (body[0] == 15 && !reply.is_empty())
            || (body[0] != 0 && self.interval.is_some_and(|i| stats.due(i, packet.now)))
        {
            stats.report(&mut reply, packet.now);
        }
        Some((body, (!reply.is_empty()).then(|| wrap(0, reply))))
    }
}

fn wrap(ty: u8, fields: Vec<u8>) -> Vec<u8> {
    let mut out = Vec::with_capacity(fields.len() + 3);
    out.push(ty | FIELDS);
    out.extend_from_slice(&fields);
    out.extend((fields.len() as u16).to_be_bytes());
    out
}

// Full reports (§5.3). The optional trailing receipt bitmap does not
// change the cumulative counters. Short reports require capability 25.
#[derive(Clone, Copy)]
pub(super) struct Report {
    pub(super) path: usize,
    pub(super) counter: u64,
    pub(super) packets: u64,
    pub(super) held: Duration,
}

impl Report {
    fn parse(value: &[u8]) -> Option<Self> {
        if !matches!(value.len(), 37 | 53) || value[0] != value[1] & 0x7f {
            return None;
        }
        Some(Self {
            path: usize::from(value[0]),
            counter: u64::from_be_bytes(value[1..9].try_into().ok()?),
            packets: u64::from_be_bytes(value[9..17].try_into().ok()?),
            held: Duration::from_micros(u32::from_be_bytes(value[33..37].try_into().ok()?).into()),
        })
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

    pub(super) fn stream_receipt(&mut self, ack: Option<Vec<u8>>) -> Option<Vec<u8>> {
        if !self.stream {
            return ack;
        }
        let mut out = ack.unwrap_or_else(|| Vec::with_capacity(42));
        if out.is_empty() {
            out.push(0);
        }
        out[0] |= FIELDS;
        let start = out.len();
        self.report(&mut out, Instant::now());
        out.extend(((out.len() - start) as u16).to_be_bytes());
        Some(out)
    }

    fn report(&mut self, out: &mut Vec<u8>, now: Instant) {
        self.stream = false;
        out.extend([1, 37, ((self.counter >> 56) as u8) & 0x7f]);
        for n in [
            self.counter,
            self.packets,
            self.bytes,
            self.latest.duration_since(self.start).as_micros() as u64,
        ] {
            out.extend(n.to_be_bytes());
        }
        let held = now
            .duration_since(self.latest)
            .as_micros()
            .min(u32::MAX as u128) as u32;
        out.extend(held.to_be_bytes());
        self.last_report = now;
        self.reported = self.bytes;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declarations_are_retried_only_until_acknowledged() {
        let now = Instant::now();
        let mut stats = Stats::new(now);
        let mut c = Control::new(Ipv4Addr::new(10, 9, 0, 2), true);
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
    fn measurement_request_is_acknowledged_separately() {
        let now = Instant::now();
        let mut c = Control::new(Ipv4Addr::LOCALHOST, false);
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
        let mut c = Control::new(Ipv4Addr::LOCALHOST, false);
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
        let receipt = stats.stream_receipt(Some(vec![15, 1, 2])).unwrap();
        assert_eq!(&receipt[..6], &[FIELDS | 15, 1, 2, 1, 37, 0]);
        assert_eq!(&receipt[6..14], &3u64.to_be_bytes());
        assert_eq!(&receipt[14..22], &3u64.to_be_bytes());
        assert_eq!(&receipt[22..30], &3600u64.to_be_bytes());
        assert_eq!(&receipt[42..], &[0, 39]);
        assert!(stats.stream_receipt(None).is_none());
        c.accept(&mut [15], &mut stats, pkt(4)).unwrap();
        assert_eq!(stats.stream_receipt(None).unwrap()[0], FIELDS);
        assert!(
            c.accept(&mut [REPORT | 15], &mut stats, pkt(5))
                .unwrap()
                .1
                .is_some()
        );
        assert!(stats.stream_receipt(None).is_none());
        assert_eq!(stats.stream_receipt(Some(vec![15])), Some(vec![15]));
    }

    #[test]
    fn reports_track_the_highest_number_and_do_not_echo() {
        let now = Instant::now();
        let mut stats = Stats::new(now);
        let mut c = Control::new(Ipv4Addr::LOCALHOST, false);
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
