//! Size-specific loss feedback (§5.4). Only negotiated short sessions keep
//! a bounded history. Reports count sealed packet bytes without the carrier.
use crate::{control::Report, mtu::Sizes};

const HISTORY: usize = 512;

pub(super) struct Probe {
    first: u64,
    sizes: [u16; HISTORY],
    last: Option<(u64, u64, u32)>,
    suspect: Option<(u16, u8)>,
}

impl Probe {
    pub(super) fn new() -> Self {
        Self {
            first: 0,
            sizes: [0; HISTORY],
            last: None,
            suspect: None,
        }
    }

    pub(super) fn replaced(&mut self, first: u64) {
        // Older packets can still be reported, but their sizes belong to the old route.
        self.first = first;
        self.last = None;
        self.suspect = None;
    }

    pub(super) fn sent(&mut self, number: u64, length: usize) {
        self.sizes[number as usize % HISTORY] = length as u16;
    }

    pub(super) fn observe(&mut self, report: Report, sent: u64) -> Option<u16> {
        let (number, count) = report.counts(sent, self.last.map(|(n, c, _)| (n, c)))?;
        if number < self.first
            || number >= sent
            || count == 0
            || count > number + 1
            || self.last.is_some_and(|(n, c, _)| number <= n || count <= c)
        {
            return None;
        }
        let (n, c, bytes) = self.last.replace((number, count, report.bytes))?;
        if sent - n > HISTORY as u64 + 1 {
            self.suspect = None;
            return None;
        }
        let lost = (number - n).saturating_sub(count - c);
        if lost == 0 {
            self.suspect = None;
            return None;
        }
        let mut total = 0;
        let mut low = u16::MAX;
        let mut high = 0;
        let lengths = (n + 1..=number).map(|i| self.sizes[i as usize % HISTORY]);
        for size in lengths.clone() {
            low = low.min(size);
            high = high.max(size);
            total += u32::from(size);
        }
        let previous = self.suspect.take();
        let missing = total.checked_sub(report.bytes.wrapping_sub(bytes))?;
        // Attribution is unambiguous only at the two extremes: the mean
        // missing length equals that extreme and none of that size arrived.
        let size = [low, high].into_iter().find(|&size| {
            missing == u32::from(size) * lost as u32
                && lengths.clone().filter(|&s| s == size).count() == lost as usize
        })?;
        let repeats = previous
            .filter(|&(s, _)| s == size)
            .map_or(1, |(_, r)| r + 1);
        if repeats < 3 {
            self.suspect = Some((size, repeats));
            return None;
        }
        Some(size)
    }
}

pub(super) fn signal(size: u16) -> [u8; 7] {
    let [a, b] = size.to_be_bytes();
    [5, 0, 0, 0, 0, a, b]
}

// A request is authenticated but never let a single input occupy the
// entire send loop. The last two bytes of each probe name its wire size.
pub(super) fn answer(body: &[u8], mtu: &Sizes) -> Vec<Vec<u8>> {
    let [4, a, b, c, d, count, rest @ ..] = body else {
        return Vec::new();
    };
    let round = [*a, *b, *c, *d];
    if round == [0; 4] || rest.len() < usize::from(*count) * 3 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for &[hi, lo, times] in rest.as_chunks::<3>().0.iter().take(usize::from(*count)) {
        let size = usize::from(u16::from_be_bytes([hi, lo]));
        let Some(len) = size.checked_sub(mtu.overhead()) else {
            continue;
        };
        if len < 7 || len > mtu.frame_limit() || mtu.needs_padding(len) {
            continue;
        }
        for _ in 0..times {
            let mut frame = vec![5, *a, *b, *c, *d, hi, lo];
            frame.resize(len, 0);
            out.push(frame);
            if out.len() == 16 {
                return out;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_new_route_needs_its_own_loss_samples() {
        let mut probe = Probe::new();
        let report = |i: u64| Report {
            path: 0,
            short: true,
            counter: i * 2,
            packets: i + 1,
            bytes: (i as u32 + 1) * 64,
            held: Default::default(),
        };
        for i in 0..=6 {
            if i == 3 {
                probe.replaced(i * 2);
                // A delayed old receipt must not seed the new baseline.
                assert_eq!(probe.observe(report(2), 7), None);
            }
            probe.sent(i * 2, 64);
            probe.sent(i * 2 + 1, 1100);
            assert_eq!(
                probe.observe(report(i), i * 2 + 1),
                (i == 6).then_some(1100)
            );
        }
    }

    #[test]
    fn repeated_size_specific_loss_and_bounded_requests() {
        let mut probe = Probe::new();
        let mut bytes = u32::MAX - 128;
        for i in 0..=3 {
            probe.sent(i * 3, 64);
            probe.sent(i * 3 + 1, 1100);
            probe.sent(i * 3 + 2, 1100);
            bytes = bytes.wrapping_add(64);
            let report = Report {
                path: 0,
                short: true,
                counter: i * 3,
                packets: i + 1,
                bytes,
                held: Default::default(),
            };
            assert_eq!(probe.observe(report, i * 3 + 1), (i == 3).then_some(1100));
        }
        assert_eq!(signal(1100), [5, 0, 0, 0, 0, 4, 76]);
        let mut mtu = Sizes::new(1232, 9);
        mtu.short();
        let frames = answer(&[4, 0, 0, 0, 1, 2, 6, 0, 1, 4, 76, 255], &mtu);
        assert_eq!(frames.len(), 16);
        assert_eq!(&frames[0][..7], &[5, 0, 0, 0, 1, 4, 76]);
        assert_eq!(frames[0].len(), 1100 - 24 - 9);
        assert!(answer(&[4, 0, 0, 0, 1, 2, 4, 76, 3], &mtu).is_empty());
    }
}
