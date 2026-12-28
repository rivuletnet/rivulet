//! IP fragments: reassembling what the device delivers, and fragmenting
//! what the stack sends when it does not fit the MTU.
//!
//! Reassembly keys fragments by source, destination, protocol and
//! identification (RFC 791, RFC 8200 section 4.5). It is bounded three ways
//! so that fragments cannot exhaust memory: datagrams being reassembled at
//! once, bytes held across all of them, and time (a datagram not complete
//! within the timeout is dropped). A datagram longer than 65,535 bytes, or
//! whose fragments overlap, is dropped whole (RFC 5722 for IPv6; for IPv4
//! the same rule refuses the tiny- and overlapping-fragment attacks).
//!
//! Fragmenting: IPv4 packets are cut at multiples of eight payload bytes
//! with the header copied into each (options are not copied, as the stack
//! sends none); IPv6 packets the stack originates get a fragment header
//! (RFC 8200 section 4.5), which a source may do.
use crate::checksum;
use rivulet_core::buf::{Buf, BufPool};
use std::{
    collections::{BTreeSet, HashMap},
    net::IpAddr,
    time::{Duration, Instant},
};

/// Limits of reassembly.
#[derive(Clone, Copy, Debug)]
pub struct FragmentConfig {
    /// Datagrams being reassembled at once; the oldest is dropped beyond.
    pub max_datagrams: usize,
    /// Bytes held across all of them; the oldest is dropped beyond.
    pub max_bytes: usize,
    /// A datagram not complete this long after its first fragment is dropped.
    pub timeout: Duration,
}

impl Default for FragmentConfig {
    fn default() -> Self {
        Self {
            max_datagrams: 256,
            max_bytes: 4 << 20,
            timeout: Duration::from_secs(30),
        }
    }
}

/// Largest IP datagram.
const MAX_DATAGRAM: usize = 65_535;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct Key {
    src: IpAddr,
    dst: IpAddr,
    /// IPv4: the protocol; IPv6: 0 (the next header is in every fragment).
    protocol: u8,
    ident: u32,
}

#[derive(Debug)]
struct Partial {
    /// The header of the reassembled packet: the IPv4 header, or the IPv6
    /// header with the extension headers before the fragment header.
    header: Option<Vec<u8>>,
    /// IPv6: where in `header` the next-header byte pointing at the fragment
    /// header is, and the protocol after the fragment header.
    v6_next: Option<(usize, u8)>,
    /// Payload bytes, by offset; what is still missing takes room, too.
    data: Vec<u8>,
    /// Received ranges of `data`, as (start, end).
    ranges: BTreeSet<(usize, usize)>,
    /// Length of the payload, once the last fragment arrived.
    total: Option<usize>,
    started: Instant,
}

/// What [`Reassembler::push`] did with a fragment.
#[derive(Debug)]
pub(crate) enum Pushed {
    /// Kept; the datagram is not complete yet.
    Kept,
    /// The datagram is complete: the whole packet.
    Complete(Buf),
    /// Malformed, overlapping or over a limit: dropped.
    Dropped,
}

/// Fragments being reassembled.
#[derive(Debug)]
pub(crate) struct Reassembler {
    config: FragmentConfig,
    partial: HashMap<Key, Partial>,
    held: usize,
}

/// The fields of one fragment.
struct Fragment<'a> {
    key: Key,
    /// Offset of its payload in the datagram.
    offset: usize,
    more: bool,
    payload: &'a [u8],
    header: &'a [u8],
    v6_next: Option<(usize, u8)>,
}

impl Reassembler {
    pub(crate) fn new(config: FragmentConfig) -> Self {
        Self {
            config,
            partial: HashMap::new(),
            held: 0,
        }
    }

    /// Datagrams being reassembled.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.partial.len()
    }

    /// When the oldest datagram times out.
    pub(crate) fn next_expiry(&self) -> Option<Instant> {
        self.partial
            .values()
            .map(|p| p.started + self.config.timeout)
            .min()
    }

    /// Drops the datagrams that timed out; returns how many.
    pub(crate) fn expire(&mut self, now: Instant) -> usize {
        let timeout = self.config.timeout;
        let before = self.partial.len();
        let mut freed = 0;
        self.partial.retain(|_, p| {
            let keep = now.saturating_duration_since(p.started) < timeout;
            if !keep {
                freed += p.data.len();
            }
            keep
        });
        self.held -= freed;
        before - self.partial.len()
    }

    /// Adds a fragment (a whole IP packet with its fragment fields). The
    /// complete packet is allocated from `pool` with `headroom`.
    pub(crate) fn push(
        &mut self,
        packet: &[u8],
        now: Instant,
        pool: &BufPool,
        headroom: usize,
    ) -> Pushed {
        let Some(fragment) = parse(packet) else {
            return Pushed::Dropped;
        };
        let end = fragment.offset + fragment.payload.len();
        if end > MAX_DATAGRAM || (fragment.more && fragment.payload.len() % 8 != 0) {
            self.forget(&fragment.key);
            return Pushed::Dropped;
        }
        let have = self.partial.get(&fragment.key).map(|p| p.data.len());
        let grows = end.saturating_sub(have.unwrap_or(0));
        if have.is_none() {
            while self.partial.len() >= self.config.max_datagrams
                || self.held + grows > self.config.max_bytes
            {
                if !self.drop_oldest() {
                    return Pushed::Dropped;
                }
            }
            self.partial.insert(
                fragment.key,
                Partial {
                    header: None,
                    v6_next: None,
                    data: Vec::new(),
                    ranges: BTreeSet::new(),
                    total: None,
                    started: now,
                },
            );
        } else {
            while self.held + grows > self.config.max_bytes {
                if !self.drop_oldest_except(&fragment.key) {
                    self.forget(&fragment.key);
                    return Pushed::Dropped;
                }
            }
        }
        let partial = self.partial.get_mut(&fragment.key).expect("just ensured");
        // Overlap with anything already received drops the datagram.
        let overlaps = partial
            .ranges
            .iter()
            .any(|&(s, e)| fragment.offset < e && s < end);
        let beyond = partial.total.is_some_and(|t| end > t);
        let conflicting_end = !fragment.more && partial.total.is_some_and(|t| t != end)
            || !fragment.more && partial.ranges.iter().any(|&(_, e)| e > end);
        if overlaps || beyond || conflicting_end {
            self.forget(&fragment.key);
            return Pushed::Dropped;
        }
        if grows > 0 {
            partial.data.reserve_exact(grows);
            partial.data.resize(end, 0);
            self.held += grows;
        }
        partial.data[fragment.offset..end].copy_from_slice(fragment.payload);
        partial.ranges.insert((fragment.offset, end));
        if fragment.offset == 0 {
            partial.header = Some(fragment.header.to_vec());
            partial.v6_next = fragment.v6_next;
        }
        if !fragment.more {
            partial.total = Some(end);
        }
        let Some(total) = partial.total else {
            return Pushed::Kept;
        };
        if partial.header.is_none() || !contiguous(&partial.ranges, total) {
            return Pushed::Kept;
        }
        let partial = self.partial.remove(&fragment.key).expect("present");
        self.held -= partial.data.len();
        let header = partial.header.expect("checked");
        if header.len() + total > MAX_DATAGRAM + if is_v6(&header) { 40 } else { 0 } {
            return Pushed::Dropped;
        }
        let mut buf = pool.allocate(headroom, header.len() + total, 0);
        buf.append(&header);
        buf.append(&partial.data[..total]);
        finish_header(buf.as_mut_slice(), header.len(), total, partial.v6_next);
        Pushed::Complete(buf)
    }

    fn forget(&mut self, key: &Key) {
        if let Some(p) = self.partial.remove(key) {
            self.held -= p.data.len();
        }
    }

    fn drop_oldest(&mut self) -> bool {
        let Some(key) = self
            .partial
            .iter()
            .min_by_key(|(_, p)| p.started)
            .map(|(k, _)| *k)
        else {
            return false;
        };
        self.forget(&key);
        true
    }

    fn drop_oldest_except(&mut self, keep: &Key) -> bool {
        let Some(key) = self
            .partial
            .iter()
            .filter(|(k, _)| *k != keep)
            .min_by_key(|(_, p)| p.started)
            .map(|(k, _)| *k)
        else {
            return false;
        };
        self.forget(&key);
        true
    }
}

fn is_v6(header: &[u8]) -> bool {
    header.first().is_some_and(|b| b >> 4 == 6)
}

fn contiguous(ranges: &BTreeSet<(usize, usize)>, total: usize) -> bool {
    let mut at = 0;
    for &(s, e) in ranges {
        if s != at {
            return false;
        }
        at = e;
    }
    at == total
}

/// Fixes the lengths (and the IPv4 checksum) of a reassembled packet whose
/// header is `header_len` bytes and payload `payload_len`.
fn finish_header(
    packet: &mut [u8],
    header_len: usize,
    payload_len: usize,
    v6_next: Option<(usize, u8)>,
) {
    match v6_next {
        None => {
            let total = (header_len + payload_len) as u16;
            packet[2..4].copy_from_slice(&total.to_be_bytes());
            // No more fragments, offset 0; DF as it was.
            packet[6] &= 0x40;
            packet[7] = 0;
            packet[10..12].fill(0);
            let sum = checksum::checksum(&packet[..header_len]);
            packet[10..12].copy_from_slice(&sum.to_be_bytes());
        }
        Some((at, next)) => {
            let payload = (header_len - 40 + payload_len) as u16;
            packet[4..6].copy_from_slice(&payload.to_be_bytes());
            packet[at] = next;
        }
    }
}

/// The fragment fields of `packet`, or `None` if it is not a well-formed
/// fragment.
fn parse(packet: &[u8]) -> Option<Fragment<'_>> {
    match packet.first()? >> 4 {
        4 => {
            let ihl = usize::from(packet.first()? & 0x0f) * 4;
            let total = usize::from(u16::from_be_bytes([*packet.get(2)?, *packet.get(3)?]));
            if ihl < 20 || total < ihl || packet.len() < total {
                return None;
            }
            let packet = &packet[..total];
            if !checksum::verify(&packet[..ihl]) {
                return None;
            }
            let flags = u16::from_be_bytes([packet[6], packet[7]]);
            let src: [u8; 4] = packet[12..16].try_into().ok()?;
            let dst: [u8; 4] = packet[16..20].try_into().ok()?;
            Some(Fragment {
                key: Key {
                    src: IpAddr::from(src),
                    dst: IpAddr::from(dst),
                    protocol: packet[9],
                    ident: u32::from(u16::from_be_bytes([packet[4], packet[5]])),
                },
                offset: usize::from(flags & 0x1fff) * 8,
                more: flags & 0x2000 != 0,
                payload: &packet[ihl..],
                header: &packet[..ihl],
                v6_next: None,
            })
        }
        6 => {
            if packet.len() < 40 {
                return None;
            }
            let total = 40 + usize::from(u16::from_be_bytes([packet[4], packet[5]]));
            if packet.len() < total {
                return None;
            }
            let packet = &packet[..total];
            // Walk to the fragment header, remembering the byte that names it.
            let mut next = packet[6];
            let mut next_at = 6;
            let mut at = 40;
            for _ in 0..8 {
                match next {
                    44 => {
                        let frag = packet.get(at..at + 8)?;
                        let field = u16::from_be_bytes([frag[2], frag[3]]);
                        let src: [u8; 16] = packet[8..24].try_into().ok()?;
                        let dst: [u8; 16] = packet[24..40].try_into().ok()?;
                        return Some(Fragment {
                            key: Key {
                                src: IpAddr::from(src),
                                dst: IpAddr::from(dst),
                                protocol: 0,
                                ident: u32::from_be_bytes(frag[4..8].try_into().ok()?),
                            },
                            offset: usize::from(field >> 3) * 8,
                            more: field & 1 != 0,
                            payload: &packet[at + 8..],
                            header: &packet[..at],
                            v6_next: Some((next_at, frag[0])),
                        });
                    }
                    0 | 43 | 60 => {
                        let ext = packet.get(at..at + 2)?;
                        next = ext[0];
                        next_at = at;
                        at += (usize::from(ext[1]) + 1) * 8;
                    }
                    _ => return None,
                }
            }
            None
        }
        _ => None,
    }
}

/// Cuts `packet` (a whole IP packet with complete checksums) into packets
/// of at most `mtu` bytes, each allocated from `pool` with `headroom`.
/// `ident` identifies an IPv6 datagram (IPv4 uses its header's). Returns
/// `None` when the MTU leaves no room for fragments.
pub(crate) fn fragment(
    packet: &[u8],
    mtu: usize,
    ident: u32,
    pool: &BufPool,
    headroom: usize,
) -> Option<Vec<Buf>> {
    match packet.first()? >> 4 {
        4 => {
            let ihl = usize::from(packet[0] & 0x0f) * 4;
            let room = mtu.checked_sub(ihl)? / 8 * 8;
            if room == 0 || packet.len() <= ihl {
                return None;
            }
            let payload = &packet[ihl..];
            let mut out = Vec::new();
            let mut at = 0;
            while at < payload.len() {
                let end = (at + room).min(payload.len());
                let more = end < payload.len();
                let mut buf = pool.allocate(headroom, ihl + end - at, 0);
                buf.append(&packet[..ihl]);
                buf.append(&payload[at..end]);
                let bytes = buf.as_mut_slice();
                let total = (ihl + end - at) as u16;
                bytes[2..4].copy_from_slice(&total.to_be_bytes());
                let flags = ((at / 8) as u16) | if more { 0x2000 } else { 0 };
                bytes[6..8].copy_from_slice(&flags.to_be_bytes());
                bytes[10..12].fill(0);
                let sum = checksum::checksum(&bytes[..ihl]);
                bytes[10..12].copy_from_slice(&sum.to_be_bytes());
                out.push(buf);
                at = end;
            }
            Some(out)
        }
        6 => {
            // Only packets without extension headers: what the stack sends.
            if packet.len() <= 40 {
                return None;
            }
            let next = packet[6];
            let room = mtu.checked_sub(48)? / 8 * 8;
            if room == 0 {
                return None;
            }
            let payload = &packet[40..];
            let mut out = Vec::new();
            let mut at = 0;
            while at < payload.len() {
                let end = (at + room).min(payload.len());
                let more = end < payload.len();
                let mut buf = pool.allocate(headroom, 48 + end - at, 0);
                buf.append(&packet[..40]);
                let field = ((at / 8) as u16) << 3 | u16::from(more);
                let mut frag = [44u8, 0, 0, 0, 0, 0, 0, 0];
                frag[0] = next;
                frag[2..4].copy_from_slice(&field.to_be_bytes());
                frag[4..8].copy_from_slice(&ident.to_be_bytes());
                buf.append(&frag);
                buf.append(&payload[at..end]);
                let bytes = buf.as_mut_slice();
                bytes[4..6].copy_from_slice(&((8 + end - at) as u16).to_be_bytes());
                bytes[6] = 44;
                out.push(buf);
                at = end;
            }
            Some(out)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pool() -> BufPool {
        BufPool::new(16 << 20)
    }

    /// An unfragmented IPv4 UDP-like packet with `len` payload bytes.
    fn v4(len: usize) -> Vec<u8> {
        let mut p = vec![0u8; 20 + len];
        p[0] = 0x45;
        p[2..4].copy_from_slice(&((20 + len) as u16).to_be_bytes());
        p[4..6].copy_from_slice(&0x1234u16.to_be_bytes());
        p[8] = 64;
        p[9] = 17;
        p[12..16].copy_from_slice(&[10, 0, 0, 1]);
        p[16..20].copy_from_slice(&[10, 0, 0, 2]);
        for (i, b) in p[20..].iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }
        let sum = checksum::checksum(&p[..20]);
        p[10..12].copy_from_slice(&sum.to_be_bytes());
        p
    }

    fn v6(len: usize) -> Vec<u8> {
        let mut p = vec![0u8; 40 + len];
        p[0] = 0x60;
        p[4..6].copy_from_slice(&(len as u16).to_be_bytes());
        p[6] = 17;
        p[7] = 64;
        p[23] = 1;
        p[39] = 2;
        for (i, b) in p[40..].iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }
        p
    }

    fn reassemble(parts: &[Buf], order: &[usize]) -> Option<Vec<u8>> {
        let mut r = Reassembler::new(FragmentConfig::default());
        let now = Instant::now();
        let mut done = None;
        for &i in order {
            match r.push(parts[i].as_slice(), now, &pool(), 0) {
                Pushed::Complete(buf) => done = Some(buf.as_slice().to_vec()),
                Pushed::Kept => {}
                Pushed::Dropped => return None,
            }
        }
        assert_eq!(r.len(), 0, "nothing left over");
        assert_eq!(r.held, 0);
        done
    }

    #[test]
    fn ipv4_round_trip_in_any_order() {
        let packet = v4(4000);
        let parts = fragment(&packet, 1500, 0, &pool(), 0).unwrap();
        assert_eq!(parts.len(), 3);
        assert!(parts.iter().all(|p| p.as_slice().len() <= 1500));
        assert!(parts.iter().all(|p| checksum::verify(&p.as_slice()[..20])));
        assert_eq!(reassemble(&parts, &[0, 1, 2]).unwrap(), packet);
        assert_eq!(reassemble(&parts, &[2, 0, 1]).unwrap(), packet);
    }

    #[test]
    fn ipv6_round_trip_in_any_order() {
        let packet = v6(5000);
        let parts = fragment(&packet, 1280, 7, &pool(), 0).unwrap();
        assert!(parts.len() >= 4);
        assert!(parts.iter().all(|p| p.as_slice().len() <= 1280));
        assert!(parts.iter().all(|p| p.as_slice()[6] == 44));
        let mut order: Vec<usize> = (0..parts.len()).rev().collect();
        assert_eq!(reassemble(&parts, &order).unwrap(), packet);
        order.sort();
        assert_eq!(reassemble(&parts, &order).unwrap(), packet);
    }

    #[test]
    fn overlaps_and_oversize_drop_the_datagram() {
        let packet = v4(3000);
        let parts = fragment(&packet, 1500, 0, &pool(), 0).unwrap();
        let mut r = Reassembler::new(FragmentConfig::default());
        let now = Instant::now();
        assert!(matches!(
            r.push(parts[0].as_slice(), now, &pool(), 0),
            Pushed::Kept
        ));
        // The same fragment again overlaps.
        assert!(matches!(
            r.push(parts[0].as_slice(), now, &pool(), 0),
            Pushed::Dropped
        ));
        assert_eq!(r.len(), 0);
        // Past 65,535 bytes.
        let mut far = parts[1].as_slice().to_vec();
        far[6..8].copy_from_slice(&(0x2000u16 | 8190).to_be_bytes());
        far[10..12].fill(0);
        let sum = checksum::checksum(&far[..20]);
        far[10..12].copy_from_slice(&sum.to_be_bytes());
        assert!(matches!(r.push(&far, now, &pool(), 0), Pushed::Dropped));
    }

    #[test]
    fn limits_and_timeouts_bound_the_memory() {
        let config = FragmentConfig {
            max_datagrams: 2,
            max_bytes: 4000,
            timeout: Duration::from_secs(1),
        };
        let mut r = Reassembler::new(config);
        let now = Instant::now();
        for ident in 0..5u16 {
            let mut packet = v4(3000);
            packet[4..6].copy_from_slice(&ident.to_be_bytes());
            packet[10..12].fill(0);
            let sum = checksum::checksum(&packet[..20]);
            packet[10..12].copy_from_slice(&sum.to_be_bytes());
            let parts = fragment(&packet, 1500, 0, &pool(), 0).unwrap();
            r.push(parts[0].as_slice(), now, &pool(), 0);
        }
        assert!(r.len() <= 2);
        assert!(r.held <= 4000);
        assert_eq!(r.next_expiry(), Some(now + Duration::from_secs(1)));
        assert_eq!(r.expire(now), 0);
        let n = r.len();
        assert_eq!(r.expire(now + Duration::from_secs(2)), n);
        assert_eq!(r.len(), 0);
        assert_eq!(r.held, 0);
    }

    /// Eight bytes at the far end of a datagram take the room of all of it.
    #[test]
    fn far_fragments_count_what_they_take() {
        let config = FragmentConfig::default();
        let mut r = Reassembler::new(config);
        let now = Instant::now();
        for ident in 0..config.max_datagrams as u16 {
            let mut packet = v4(8);
            packet[4..6].copy_from_slice(&ident.to_be_bytes());
            packet[6..8].copy_from_slice(&(0x2000u16 | 8000).to_be_bytes());
            packet[10..12].fill(0);
            let sum = checksum::checksum(&packet[..20]);
            packet[10..12].copy_from_slice(&sum.to_be_bytes());
            assert!(matches!(r.push(&packet, now, &pool(), 0), Pushed::Kept));
        }
        let taken: usize = r.partial.values().map(|p| p.data.capacity()).sum();
        assert_eq!(taken, r.held);
        assert!(taken <= config.max_bytes);
    }

    #[test]
    fn a_missing_fragment_never_completes() {
        let packet = v4(4000);
        let parts = fragment(&packet, 1500, 0, &pool(), 0).unwrap();
        let mut r = Reassembler::new(FragmentConfig::default());
        let now = Instant::now();
        for i in [0, 2] {
            assert!(matches!(
                r.push(parts[i].as_slice(), now, &pool(), 0),
                Pushed::Kept
            ));
        }
        assert_eq!(r.len(), 1);
        r.expire(now + Duration::from_secs(31));
        assert_eq!(r.len(), 0);
    }
}
