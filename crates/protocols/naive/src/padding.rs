//! Naive's padding: the request `padding` header, negotiation of the padding
//! type, and the variant-1 framing of the first eight writes in each direction
//! (net/tools/naive/naive_padding_socket.cc, naive_padding_framer.cc).
use crate::{h2::conn::Response, rand};
use rivulet_core::buf::{Buf, BufPool};
use std::collections::VecDeque;

/// Records per direction and stream that carry framing (`kFirstPaddings`).
pub(crate) const PADDED_RECORDS: usize = 8;
/// Bytes of a record header: payload length (big endian) and padding length.
pub(crate) const RECORD_HEADER: usize = 3;
/// Largest padding length (`max_padding_size`).
pub(crate) const MAX_PADDING: usize = 255;
/// Bytes one padded write may occupy (`kMaxBufferSize`).
const MAX_RECORD: usize = 64 * 1024;

/// Value of `padding-type-request`: variant 1 preferred, then none.
pub(crate) const TYPE_REQUEST: &str = "1, 0";

/// Negotiated padding of a tunnel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaddingType {
    /// Application bytes are sent unchanged.
    None,
    /// The first eight records of each direction carry length and padding.
    Variant1,
}

// The 16 printable symbols whose HPACK Huffman codes are at least 8 bits
// long, then `X` (`InitializeNonindexCodes`): the value never compresses.
const NONINDEX: &[u8; 17] = b"!\"#$&'()*+,;<>?@X";

/// The `padding` request header: 16 to 32 bytes, the first 16 chosen from 4
/// random bits each, the rest `X` (`FillNonindexHeaderValue`).
pub(crate) fn header_value() -> String {
    let len = rand::range(16, 32);
    let mut bits = rand::u64();
    (0..len)
        .map(|i| {
            if i < 16 {
                let c = NONINDEX[(bits & 0xf) as usize];
                bits >>= 4;
                c as char
            } else {
                'X'
            }
        })
        .collect()
}

/// Parses the server's choice (`ParsePaddingHeaders`). Multiple
/// `padding-type-reply` fields are joined with ", " like Chromium's
/// normalized header; only exactly `0` or `1` is accepted. Without that
/// header, a `padding` header means variant 1. `None` is an invalid reply.
pub(crate) fn negotiate(response: &Response) -> Option<PaddingType> {
    negotiate_fields(
        response.values("padding-type-reply"),
        response.values("padding").next().is_some(),
    )
}

pub(crate) fn negotiate_fields<'a>(
    mut replies: impl Iterator<Item = &'a str>,
    padding: bool,
) -> Option<PaddingType> {
    let first = replies.next().map(str::trim);
    if replies.next().is_some() {
        return None;
    }
    match first {
        Some("1") => Some(PaddingType::Variant1),
        Some("0") => Some(PaddingType::None),
        None if padding => Some(PaddingType::Variant1),
        None => Some(PaddingType::None),
        Some(_) => None,
    }
}

/// Chooses the padding of one record sent to the server: writes under 100
/// bytes are padded to at least 255 bytes in total.
pub(crate) fn send_padding(payload: usize) -> usize {
    if payload < 100 {
        rand::range(MAX_PADDING - payload, MAX_PADDING)
    } else {
        rand::range(0, MAX_PADDING)
    }
}

/// Encodes the first eight writes of one direction.
#[derive(Debug, Default)]
pub(crate) struct Encoder {
    written: usize,
}

/// One encoded write ready for HTTP/2.
#[derive(Debug)]
pub(crate) struct Record {
    /// The record (or raw bytes after the first eight).
    pub(crate) buf: Buf,
    /// The application payload length, which decides how it is split.
    pub(crate) payload: usize,
}

impl Encoder {
    /// True while writes still get framing.
    pub(crate) fn active(&self) -> bool {
        self.written < PADDED_RECORDS
    }

    /// Frames `buf` as one record, in place when it has room for the header
    /// and the padding. A payload longer than one record allows is returned
    /// separately to be written next, like a short write.
    pub(crate) fn encode(
        &mut self,
        pool: &BufPool,
        mut buf: Buf,
        headroom: usize,
    ) -> (Record, Option<Buf>) {
        let padding = send_padding(buf.as_slice().len());
        let max = MAX_RECORD - RECORD_HEADER - padding;
        let rest = (buf.as_slice().len() > max).then(|| {
            let head = buf.split_to(max);
            std::mem::replace(&mut buf, head)
        });
        let n = buf.as_slice().len();
        self.written += 1;
        let header = [(n >> 8) as u8, n as u8, padding as u8];
        if buf.tailroom() >= padding && buf.prepend(&header) {
            buf.append_zeroed(padding).expect("tailroom checked");
            return (Record { buf, payload: n }, rest);
        }
        let mut out = pool.allocate(headroom, RECORD_HEADER + n + padding, 0);
        out.append(&header);
        out.append(buf.as_slice());
        out.append_zeroed(padding).expect("allocated");
        (
            Record {
                buf: out,
                payload: n,
            },
            rest,
        )
    }
}

#[derive(Debug, Clone, Copy)]
enum ReadState {
    Header { bytes: [u8; 3], filled: usize },
    Payload { left: usize, padding: usize },
    Padding { left: usize },
}

/// Decodes the first eight records of one direction; later bytes pass through.
#[derive(Debug)]
pub(crate) struct Decoder {
    state: ReadState,
    records: usize,
}

impl Default for Decoder {
    fn default() -> Self {
        Self {
            state: ReadState::Header {
                bytes: [0; 3],
                filled: 0,
            },
            records: 0,
        }
    }
}

impl Decoder {
    pub(crate) fn at_boundary(&self) -> bool {
        matches!(self.state, ReadState::Header { filled: 0, .. })
    }

    /// Splits application bytes out of `buf` without copying them. Padding
    /// content is ignored, as in the official receiver.
    pub(crate) fn decode(&mut self, mut buf: Buf, out: &mut VecDeque<Buf>) {
        loop {
            if buf.as_slice().is_empty() {
                return;
            }
            if self.records >= PADDED_RECORDS {
                out.push_back(buf);
                return;
            }
            match &mut self.state {
                ReadState::Header { bytes, filled } => {
                    bytes[*filled] = buf.as_slice()[0];
                    buf.advance(1);
                    *filled += 1;
                    if *filled == 3 {
                        let left = usize::from(bytes[0]) << 8 | usize::from(bytes[1]);
                        let padding = usize::from(bytes[2]);
                        self.state = ReadState::Payload { left, padding };
                        self.settle();
                    }
                }
                ReadState::Payload { left, padding } => {
                    let n = (*left).min(buf.as_slice().len());
                    *left -= n;
                    let padding = *padding;
                    let done = *left == 0;
                    out.push_back(buf.split_to(n));
                    if done {
                        self.state = ReadState::Padding { left: padding };
                        self.settle();
                    }
                }
                ReadState::Padding { left } => {
                    let n = (*left).min(buf.as_slice().len());
                    *left -= n;
                    buf.advance(n);
                    self.settle();
                }
            }
        }
    }

    // Moves past empty payload or padding sections.
    fn settle(&mut self) {
        loop {
            match self.state {
                ReadState::Payload { left: 0, padding } => {
                    self.state = ReadState::Padding { left: padding }
                }
                ReadState::Padding { left: 0 } => {
                    self.records += 1;
                    self.state = ReadState::Header {
                        bytes: [0; 3],
                        filled: 0,
                    };
                    return;
                }
                _ => return,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(fields: &[(&str, &str)]) -> Response {
        Response {
            status: 200,
            fields: fields
                .iter()
                .map(|(n, v)| (n.to_string(), v.to_string()))
                .collect(),
        }
    }

    #[test]
    fn negotiation_matches_the_captured_replies() {
        type Case<'a> = (&'a [(&'a str, &'a str)], Option<PaddingType>);
        let cases: [Case; 7] = [
            (&[("padding-type-reply", "1")], Some(PaddingType::Variant1)),
            (&[("padding-type-reply", "0")], Some(PaddingType::None)),
            (&[("padding", "x")], Some(PaddingType::Variant1)),
            (&[], Some(PaddingType::None)),
            (
                &[("padding", "x"), ("padding-type-reply", "0")],
                Some(PaddingType::None),
            ),
            (&[("padding-type-reply", "2")], None),
            (
                &[("padding-type-reply", "1"), ("padding-type-reply", "1")],
                None,
            ),
        ];
        for (fields, expected) in cases {
            assert_eq!(negotiate(&response(fields)), expected, "{fields:?}");
        }
        assert_eq!(
            negotiate(&response(&[("padding-type-reply", " 1 ")])),
            Some(PaddingType::Variant1)
        );
    }

    #[test]
    fn header_value_uses_the_noncompressible_alphabet() {
        for _ in 0..200 {
            let v = header_value();
            assert!((16..=32).contains(&v.len()));
            assert!(v[..16].bytes().all(|b| NONINDEX[..16].contains(&b)));
            assert!(v[16..].bytes().all(|b| b == b'X'));
        }
    }

    #[test]
    fn padding_distribution_bounds() {
        for n in [0, 1, 32, 99, 100, 65536] {
            for _ in 0..200 {
                let p = send_padding(n);
                if n < 100 {
                    assert!(p >= 255 - n && p <= 255);
                } else {
                    assert!(p <= 255);
                }
            }
        }
    }

    #[test]
    fn records_round_trip_across_arbitrary_splits() {
        let pool = BufPool::new(1 << 22);
        let mut enc = Encoder::default();
        let mut wire = Vec::new();
        let mut app = Vec::new();
        for i in 0..12usize {
            let data: Vec<u8> = (0..(i * 37 + 1)).map(|j| (i + j) as u8).collect();
            app.extend_from_slice(&data);
            let mut buf = pool.allocate(12, data.len(), MAX_PADDING);
            buf.append(&data);
            if enc.active() {
                let (record, rest) = enc.encode(&pool, buf, 12);
                assert!(rest.is_none());
                assert_eq!(record.payload, data.len());
                let bytes = record.buf.as_slice();
                assert_eq!(
                    usize::from(bytes[0]) << 8 | usize::from(bytes[1]),
                    data.len()
                );
                assert!(bytes[3 + data.len()..].iter().all(|&b| b == 0));
                wire.extend_from_slice(bytes);
            } else {
                wire.extend_from_slice(buf.as_slice());
            }
        }
        for step in [1, 2, 3, 7, 100, wire.len()] {
            let mut dec = Decoder::default();
            let mut out = VecDeque::new();
            for chunk in wire.chunks(step) {
                let mut b = pool.allocate(0, chunk.len(), 0);
                b.append(chunk);
                dec.decode(b, &mut out);
            }
            let got: Vec<u8> = out.iter().flat_map(|b| b.as_slice().to_vec()).collect();
            assert_eq!(got, app, "step {step}");
        }
    }

    #[test]
    fn long_writes_are_cut_to_one_buffer() {
        let pool = BufPool::new(1 << 22);
        let mut enc = Encoder::default();
        let mut buf = pool.allocate(12, 70000, MAX_PADDING);
        buf.append(&vec![7; 70000]);
        let (record, rest) = enc.encode(&pool, buf, 12);
        let p = usize::from(record.buf.as_slice()[2]);
        assert_eq!(record.payload, 65536 - 3 - p);
        assert_eq!(record.buf.as_slice().len(), 65536);
        assert_eq!(rest.unwrap().as_slice().len(), 70000 - record.payload);
    }

    #[test]
    fn official_first_record() {
        // From naive-h2-single.bin: one byte, 255 bytes of padding.
        let pool = BufPool::new(1 << 16);
        let mut dec = Decoder::default();
        let mut wire = vec![0, 1, 255, 0x2a];
        wire.extend([0; 255]);
        let mut b = pool.allocate(0, wire.len(), 0);
        b.append(&wire);
        let mut out = VecDeque::new();
        dec.decode(b, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].as_slice(), [0x2a]);
        assert_eq!(dec.records, 1);
    }
}
