//! Padding schemes (`docs/protocol.md`, "paddingScheme 具体含义与实现").
//!
//! A scheme says, for each of the first `stop` writes to TLS of a session,
//! how to cut that write into TLS records of chosen sizes and pad the last
//! one with a `cmdWaste` frame. Write 0 is the authentication, whose
//! padding length is the scheme's first range for packet 0; write 1 holds
//! the settings and the first stream's open request; write 2 is the first
//! data the proxied program sends.
use crate::frame::{self, Cmd, HEADER_LEN};
use rivulet_core::buf::{Buf, BufPool};
use rivulet_tls::crypto;
use std::{collections::BTreeMap, fmt, sync::Arc};

/// The scheme every client starts with, byte for byte as the protocol
/// document and sing-box's inbound print it (lines joined with `\n`).
pub const DEFAULT_SCHEME: &str = "stop=8\n0=30-30\n1=100-400\n2=400-500,c,500-1000,c,500-1000,c,500-1000,c,500-1000\n3=9-9,500-1000\n4=500-1000\n5=500-1000\n6=500-1000\n7=500-1000";

/// What a scheme may make of one write: the server sends schemes, and one of
/// 64 KiB could turn every early write into hundreds of megabytes.
const MAX_ITEMS: usize = 256;
const MAX_WRITE: usize = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Item {
    /// A record of a size drawn from the range: `lo` when both ends are
    /// equal, otherwise uniformly from `lo..hi` (the upper end excluded,
    /// as the official client draws).
    Size(u16, u16),
    /// Stop here if the data is used up (`c`).
    Check,
}

/// A parsed padding scheme and the MD5 of its text.
#[derive(Clone, PartialEq, Eq)]
pub struct Scheme {
    text: Arc<str>,
    md5: String,
    stop: u32,
    packets: BTreeMap<u32, Vec<Item>>,
}

impl fmt::Debug for Scheme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Scheme")
            .field("md5", &self.md5)
            .field("stop", &self.stop)
            .finish_non_exhaustive()
    }
}

fn draw(lo: u16, hi: u16) -> usize {
    if lo == hi {
        return usize::from(lo);
    }
    let span = u64::from(hi - lo);
    usize::from(lo) + (crypto::random_u64() % span) as usize
}

impl Scheme {
    /// The default scheme.
    pub fn default_scheme() -> Self {
        Self::parse(DEFAULT_SCHEME).expect("the default scheme is valid")
    }

    /// Parses `stop=N` and `<packet>=<item>,<item>,…` lines, where an item
    /// is `min-max` (record sizes in bytes of TLS plaintext) or `c`. As the
    /// official client does: `stop` is required; lines without `=`, unknown
    /// keys and items that are not a range of positive sizes are skipped,
    /// and reversed ranges are swapped. Sizes above what a frame can pad to
    /// are skipped too. A packet that asks for more than [`MAX_ITEMS`] or
    /// [`MAX_WRITE`] makes the scheme invalid.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut stop = None;
        let mut packets = BTreeMap::new();
        for line in text.split('\n') {
            let Some((key, value)) = line.trim_end_matches('\r').split_once('=') else {
                continue;
            };
            let key = key.trim();
            if key == "stop" {
                let n: u32 = value
                    .trim()
                    .parse()
                    .map_err(|_| format!("invalid stop: {value:?}"))?;
                stop = Some(n);
                continue;
            }
            let Ok(packet) = key.parse::<u32>() else {
                continue;
            };
            let mut items = Vec::new();
            for item in value.split(',') {
                let item = item.trim();
                if item == "c" {
                    items.push(Item::Check);
                    continue;
                }
                let Some((lo, hi)) = item.split_once('-') else {
                    continue;
                };
                let (Ok(lo), Ok(hi)) = (lo.trim().parse::<i64>(), hi.trim().parse::<i64>()) else {
                    continue;
                };
                let (lo, hi) = (lo.min(hi), lo.max(hi));
                let limit = (u16::MAX as usize - HEADER_LEN) as i64;
                if lo <= 0 || hi > limit {
                    continue;
                }
                items.push(Item::Size(lo as u16, hi as u16));
            }
            let sizes = items.iter().map(|item| match *item {
                Item::Size(_, hi) => usize::from(hi),
                Item::Check => 0,
            });
            if items.len() > MAX_ITEMS || sizes.sum::<usize>() > MAX_WRITE {
                return Err(format!("packet {packet} asks for too much"));
            }
            packets.insert(packet, items);
        }
        Ok(Self {
            md5: crypto::md5(&[text.as_bytes()])
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
            text: text.into(),
            stop: stop.ok_or("missing stop")?,
            packets,
        })
    }

    /// Lowercase hex MD5 of the scheme's text, as `padding-md5` reports it.
    pub fn md5(&self) -> &str {
        &self.md5
    }

    /// The scheme's text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Writes from this one on are sent as they are.
    pub(crate) fn stop(&self) -> u32 {
        self.stop
    }

    /// Padding length of the authentication (packet 0): its first range.
    pub(crate) fn padding0(&self) -> usize {
        self.packets
            .get(&0)
            .and_then(|items| {
                items.iter().find_map(|item| match *item {
                    Item::Size(lo, hi) => Some(draw(lo, hi)),
                    Item::Check => None,
                })
            })
            .unwrap_or(0)
    }

    /// Cuts write number `packet` (1 or later) holding `data` into the TLS
    /// writes the scheme asks for. Writes without a rule go out whole.
    pub(crate) fn split(&self, packet: u32, data: &[u8], pool: &BufPool) -> Vec<Buf> {
        let whole = |data: &[u8]| {
            let mut buf = pool.allocate(0, data.len(), 0);
            buf.append(data);
            buf
        };
        let Some(items) = self.packets.get(&packet).filter(|_| packet < self.stop) else {
            return vec![whole(data)];
        };
        let mut out = Vec::new();
        let mut rest = data;
        for item in items {
            let size = match *item {
                Item::Check if rest.is_empty() => return out,
                Item::Check => continue,
                Item::Size(lo, hi) => draw(lo, hi),
            };
            if rest.is_empty() {
                // A record of padding alone: a waste frame of that size.
                let mut buf = pool.allocate(0, HEADER_LEN + size, 0);
                buf.append(&frame::header(Cmd::Waste, 0, size));
                buf.append_zeroed(size);
                out.push(buf);
            } else if rest.len() > size {
                out.push(whole(&rest[..size]));
                rest = &rest[size..];
            } else {
                // The data ends in this record; pad it to the size with a
                // waste frame when that leaves some padding.
                let pad = size.saturating_sub(rest.len() + HEADER_LEN);
                let room = if pad > 0 { HEADER_LEN + pad } else { 0 };
                let mut buf = pool.allocate(0, rest.len() + room, 0);
                buf.append(rest);
                if room > 0 {
                    buf.append(&frame::header(Cmd::Waste, 0, pad));
                    buf.append_zeroed(pad);
                }
                if !buf.as_slice().is_empty() {
                    out.push(buf);
                }
                rest = &[];
            }
        }
        if !rest.is_empty() {
            out.push(whole(rest));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lens(bufs: &[Buf]) -> Vec<usize> {
        bufs.iter().map(|b| b.as_slice().len()).collect()
    }

    #[test]
    fn default_scheme_parses() {
        let s = Scheme::default_scheme();
        assert_eq!(s.stop(), 8);
        assert_eq!(s.padding0(), 30);
        assert_eq!(s.md5().len(), 32);
        assert_eq!(s.text(), DEFAULT_SCHEME);
        assert_eq!(
            s.packets.get(&2).map(Vec::as_slice),
            Some(
                &[
                    Item::Size(400, 500),
                    Item::Check,
                    Item::Size(500, 1000),
                    Item::Check,
                    Item::Size(500, 1000),
                    Item::Check,
                    Item::Size(500, 1000),
                    Item::Check,
                    Item::Size(500, 1000),
                ][..]
            )
        );
    }

    #[test]
    fn skips_bad_items_like_the_official_client() {
        assert!(Scheme::parse("0=1-2").is_err());
        assert!(Scheme::parse("stop=x").is_err());
        let s =
            Scheme::parse("stop=2\r\n\nfoo=bar\nnoequals\n1=10-10,5-1,a-b,7,0-3,c\n9=1-1").unwrap();
        assert_eq!(s.stop(), 2);
        // Reversed ranges are swapped; unparsable, non-positive and
        // malformed items are skipped; packets past `stop` are kept but
        // never used.
        assert_eq!(
            s.packets.get(&1),
            Some(&vec![Item::Size(10, 10), Item::Size(1, 5), Item::Check])
        );
        assert_eq!(s.padding0(), 0);
        let pool = BufPool::new(1 << 20);
        assert_eq!(lens(&s.split(9, &[1; 3], &pool)), [3]);
        // The upper end of a range is excluded.
        let s = Scheme::parse("stop=2\n1=100-102").unwrap();
        for _ in 0..200 {
            let n = s.split(1, &[], &pool)[0].as_slice().len() - HEADER_LEN;
            assert!((100..102).contains(&n), "{n}");
        }
    }

    #[test]
    fn a_scheme_cannot_ask_for_any_amount() {
        let of = |item: &str, times| format!("stop=9\n1={}", vec![item; times].join(","));
        assert!(Scheme::parse(&of("65528-65528", 16)).is_ok());
        assert!(Scheme::parse(&of("65528-65528", 17)).is_err());
        assert!(Scheme::parse(&of("1-1", 256)).is_ok());
        assert!(Scheme::parse(&of("1-1", 257)).is_err());
    }

    #[test]
    fn pads_short_data_with_waste() {
        let pool = BufPool::new(1 << 20);
        let s = Scheme::parse("stop=3\n1=100-100\n2=50-50,c,60-60").unwrap();
        let out = s.split(1, &[7; 20], &pool);
        assert_eq!(lens(&out), [100]);
        let b = out[0].as_slice();
        assert_eq!(&b[..20], &[7; 20]);
        assert_eq!(frame::decode(b[20..27].try_into().unwrap()).len, 100 - 27);
        assert_eq!(b[20], Cmd::Waste as u8);
        assert!(b[27..].iter().all(|&x| x == 0));
        // The check stops after the data is used up.
        assert_eq!(lens(&s.split(2, &[1; 10], &pool)), [50]);
        // Data longer than the rule is cut, the rest goes out whole.
        assert_eq!(lens(&s.split(2, &[1; 200], &pool)), [50, 60, 90]);
        // Without a check, records keep coming as pure padding: a waste
        // frame whose length is the drawn size.
        let s = Scheme::parse("stop=3\n1=10-10,20-20").unwrap();
        let out = s.split(1, &[1; 5], &pool);
        assert_eq!(lens(&out), [5, 27]);
        assert_eq!(out[1].as_slice()[0], Cmd::Waste as u8);
        // Past the rules, data is untouched.
        assert_eq!(lens(&s.split(2, &[1; 5000], &pool)), [5000]);
        assert_eq!(lens(&s.split(9, &[1; 5], &pool)), [5]);
    }

    #[test]
    fn sizes_too_small_for_a_waste_frame() {
        let pool = BufPool::new(1 << 20);
        // "3=9-9,500-1000": a 9-byte record, then the rest padded.
        let s = Scheme::default_scheme();
        let out = s.split(3, &[1; 5], &pool);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].as_slice().len(), 5);
        let len = out[1].as_slice().len() - HEADER_LEN;
        assert!((500..1000).contains(&len), "{len}");
        // Exactly filling a record, or leaving room for no more than a
        // frame header, adds nothing.
        let s = Scheme::parse("stop=2\n1=10-10").unwrap();
        assert_eq!(lens(&s.split(1, &[1; 10], &pool)), [10]);
        assert_eq!(lens(&s.split(1, &[1; 4], &pool)), [4]);
        assert_eq!(lens(&s.split(1, &[1; 3], &pool)), [3]);
        assert_eq!(lens(&s.split(1, &[1; 2], &pool)), [10]);
    }
}
