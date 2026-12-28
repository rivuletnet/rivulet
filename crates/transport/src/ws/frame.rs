//! WebSocket frames (RFC 6455 section 5): headers, masking and a decoder
//! that cuts frames out of received chunks without copying their payloads.
use rivulet_core::buf::Buf;
use std::io;

pub(crate) const CONTINUATION: u8 = 0x0;
pub(crate) const TEXT: u8 = 0x1;
pub(crate) const BINARY: u8 = 0x2;
pub(crate) const CLOSE: u8 = 0x8;
pub(crate) const PING: u8 = 0x9;
pub(crate) const PONG: u8 = 0xa;

/// The longest frame header: 2 bytes, a 64-bit length and the mask.
pub(crate) const MAX_HEADER: usize = 2 + 8 + 4;
/// The longest control frame payload.
const MAX_CONTROL: usize = 125;
/// Close status "normal closure".
pub(crate) const NORMAL_CLOSURE: u16 = 1000;

/// A frame header with FIN set, for a payload of `len` bytes, masked
/// with `mask` when given. Returns the bytes and their length.
pub(crate) fn header(opcode: u8, len: usize, mask: Option<[u8; 4]>) -> ([u8; MAX_HEADER], usize) {
    let mut h = [0; MAX_HEADER];
    h[0] = 0x80 | opcode;
    let masked = if mask.is_some() { 0x80 } else { 0 };
    let mut n = if len < 126 {
        h[1] = masked | len as u8;
        2
    } else if len <= 0xffff {
        h[1] = masked | 126;
        h[2..4].copy_from_slice(&(len as u16).to_be_bytes());
        4
    } else {
        h[1] = masked | 127;
        h[2..10].copy_from_slice(&(len as u64).to_be_bytes());
        10
    };
    if let Some(mask) = mask {
        h[n..n + 4].copy_from_slice(&mask);
        n += 4;
    }
    (h, n)
}

/// XORs `data` with `mask`, as if `data` started `offset` bytes into the
/// payload. Works a word at a time.
pub(crate) fn apply_mask(data: &mut [u8], mask: [u8; 4], offset: usize) {
    let mut key = mask;
    key.rotate_left(offset % 4);
    let word = u64::from_ne_bytes([
        key[0], key[1], key[2], key[3], key[0], key[1], key[2], key[3],
    ]);
    let (words, rest) = data.as_chunks_mut::<8>();
    for chunk in words {
        *chunk = (u64::from_ne_bytes(*chunk) ^ word).to_ne_bytes();
    }
    for (i, b) in rest.iter_mut().enumerate() {
        *b ^= key[i % 4];
    }
}

/// What a decoded frame asks for.
#[derive(Debug)]
pub(crate) enum Event {
    /// Payload of a data frame (text, binary or continuation): the stream.
    Data(Buf),
    /// A ping with its payload, to answer with a pong.
    Ping(Vec<u8>),
    /// A pong: nothing to do.
    Pong,
    /// The peer's close, with its status code when it sent one.
    Close(Option<u16>),
}

struct Frame {
    opcode: u8,
    remaining: u64,
    mask: Option<[u8; 4]>,
    /// Payload bytes already seen (for the mask's position).
    offset: usize,
}

/// Cuts frames out of the received byte stream.
pub(crate) struct Decoder {
    /// Frames from the peer must be masked (the server's view).
    masked: bool,
    header: [u8; MAX_HEADER],
    have: usize,
    frame: Option<Frame>,
    /// A control frame's payload so far.
    control: Vec<u8>,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("WebSocket: {message}"))
}

impl Decoder {
    pub(crate) fn new(masked: bool) -> Self {
        Self {
            masked,
            header: [0; MAX_HEADER],
            have: 0,
            frame: None,
            control: Vec::new(),
        }
    }

    /// Whether the stream may end here: not inside a frame.
    pub(crate) fn between_frames(&self) -> bool {
        self.frame.is_none() && self.have == 0
    }

    /// The header length the bytes so far call for.
    fn header_len(&self) -> usize {
        if self.have < 2 {
            return 2;
        }
        let ext = match self.header[1] & 0x7f {
            126 => 2,
            127 => 8,
            _ => 0,
        };
        let mask = if self.header[1] & 0x80 != 0 { 4 } else { 0 };
        2 + ext + mask
    }

    fn start_frame(&mut self) -> io::Result<()> {
        let h = self.header;
        if h[0] & 0x70 != 0 {
            // permessage-deflate sets RSV1; it is never negotiated.
            return Err(invalid(
                "frame with reserved bits set (compression is not supported)",
            ));
        }
        let opcode = h[0] & 0x0f;
        let fin = h[0] & 0x80 != 0;
        let masked = h[1] & 0x80 != 0;
        if masked != self.masked {
            return Err(invalid(if self.masked {
                "unmasked frame from the client"
            } else {
                "masked frame from the server"
            }));
        }
        let (len, at) = match h[1] & 0x7f {
            126 => (u64::from(u16::from_be_bytes([h[2], h[3]])), 4),
            127 => {
                let len = u64::from_be_bytes(h[2..10].try_into().expect("8 bytes"));
                if len >> 63 != 0 {
                    return Err(invalid("frame length out of range"));
                }
                (len, 10)
            }
            n => (u64::from(n), 2),
        };
        let mask = masked.then(|| h[at..at + 4].try_into().expect("4 bytes"));
        match opcode {
            CONTINUATION | TEXT | BINARY => {}
            CLOSE | PING | PONG => {
                if !fin || len > MAX_CONTROL as u64 {
                    return Err(invalid("fragmented or oversized control frame"));
                }
                self.control.clear();
            }
            _ => return Err(invalid("unknown opcode")),
        }
        self.frame = Some(Frame {
            opcode,
            remaining: len,
            mask,
            offset: 0,
        });
        Ok(())
    }

    /// The event of a finished control frame.
    fn control_event(&mut self, opcode: u8) -> io::Result<Event> {
        Ok(match opcode {
            PING => Event::Ping(std::mem::take(&mut self.control)),
            PONG => Event::Pong,
            _ => match self.control.as_slice() {
                [] => Event::Close(None),
                [_] => return Err(invalid("one-byte close payload")),
                [hi, lo, ..] => Event::Close(Some(u16::from_be_bytes([*hi, *lo]))),
            },
        })
    }

    /// Takes the next event out of `chunk`, consuming what it used;
    /// `None` when `chunk` ran out first.
    pub(crate) fn next(&mut self, chunk: &mut Option<Buf>) -> io::Result<Option<Event>> {
        loop {
            let Some(buf) = chunk.as_mut() else {
                // A frame with an empty payload completes without bytes.
                return self.finish_empty();
            };
            let len = buf.as_slice().len();
            if len == 0 {
                *chunk = None;
                continue;
            }
            let Some(frame) = &mut self.frame else {
                let need = self.header_len();
                let n = (need - self.have).min(len);
                self.header[self.have..self.have + n].copy_from_slice(&buf.as_slice()[..n]);
                self.have += n;
                buf.advance(n);
                if self.have == self.header_len() {
                    self.have = 0;
                    self.start_frame()?;
                    if let Some(event) = self.finish_empty()? {
                        return Ok(Some(event));
                    }
                }
                continue;
            };
            let take = usize::try_from(frame.remaining)
                .unwrap_or(usize::MAX)
                .min(len);
            let mut piece = if take == len {
                chunk.take().expect("present")
            } else {
                buf.split_to(take)
            };
            if let Some(mask) = frame.mask {
                apply_mask(piece.as_mut_slice(), mask, frame.offset);
            }
            frame.offset += take;
            frame.remaining -= take as u64;
            let (opcode, done) = (frame.opcode, frame.remaining == 0);
            if done {
                self.frame = None;
            }
            match opcode {
                CONTINUATION | TEXT | BINARY => return Ok(Some(Event::Data(piece))),
                _ => {
                    self.control.extend_from_slice(piece.as_slice());
                    if done {
                        return self.control_event(opcode).map(Some);
                    }
                }
            }
        }
    }

    /// A frame whose payload is complete (an empty one) yields its event.
    fn finish_empty(&mut self) -> io::Result<Option<Event>> {
        match &self.frame {
            Some(frame) if frame.remaining == 0 => {
                let opcode = frame.opcode;
                self.frame = None;
                match opcode {
                    CONTINUATION | TEXT | BINARY => Ok(None),
                    _ => self.control_event(opcode).map(Some),
                }
            }
            _ => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_core::buf::BufPool;

    fn buf(bytes: &[u8]) -> Buf {
        let mut b = BufPool::new(1 << 20).allocate(0, bytes.len(), 0);
        b.append(bytes);
        b
    }

    /// Feeds `wire` cut into `step`-byte chunks and collects the events.
    fn decode(masked: bool, wire: &[u8], step: usize) -> io::Result<(Vec<u8>, Vec<String>)> {
        let mut decoder = Decoder::new(masked);
        let (mut data, mut events) = (Vec::new(), Vec::new());
        for piece in wire.chunks(step) {
            let mut chunk = Some(buf(piece));
            while let Some(event) = decoder.next(&mut chunk)? {
                match event {
                    Event::Data(b) => data.extend_from_slice(b.as_slice()),
                    other => events.push(format!("{other:?}")),
                }
            }
        }
        assert!(decoder.between_frames());
        Ok((data, events))
    }

    fn frame(opcode: u8, payload: &[u8], mask: Option<[u8; 4]>) -> Vec<u8> {
        let (h, n) = header(opcode, payload.len(), mask);
        let mut out = h[..n].to_vec();
        let mut body = payload.to_vec();
        if let Some(mask) = mask {
            apply_mask(&mut body, mask, 0);
        }
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn headers_follow_rfc_6455() {
        // RFC 6455 section 5.7: a single-frame masked text message "Hello".
        let mut hello = b"Hello".to_vec();
        apply_mask(&mut hello, [0x37, 0xfa, 0x21, 0x3d], 0);
        assert_eq!(hello, [0x7f, 0x9f, 0x4d, 0x51, 0x58]);
        let (h, n) = header(TEXT, 5, Some([0x37, 0xfa, 0x21, 0x3d]));
        assert_eq!(h[..n], [0x81, 0x85, 0x37, 0xfa, 0x21, 0x3d]);
        // 256 bytes and 64 KiB unmasked binary messages.
        assert_eq!(header(BINARY, 256, None).0[..4], [0x82, 0x7e, 0x01, 0x00]);
        assert_eq!(
            header(BINARY, 65536, None).0[..10],
            [0x82, 0x7f, 0, 0, 0, 0, 0, 1, 0, 0]
        );
    }

    #[test]
    fn masks_at_any_offset() {
        let mask = [1, 2, 3, 4];
        let data: Vec<u8> = (0..100).collect();
        let mut whole = data.clone();
        apply_mask(&mut whole, mask, 0);
        let mut parts = data.clone();
        let (a, b) = parts.split_at_mut(13);
        apply_mask(a, mask, 0);
        apply_mask(b, mask, 13);
        assert_eq!(whole, parts);
    }

    #[test]
    fn decodes_across_every_cut() {
        let mask = Some([9, 8, 7, 6]);
        for masked in [false, true] {
            let m = if masked { mask } else { None };
            let big: Vec<u8> = (0..70_000u32).map(|i| i as u8).collect();
            let mut wire = frame(BINARY, b"abc", m);
            wire.extend(frame(PING, b"p1", m));
            wire.extend(frame(TEXT, &big, m));
            wire.extend(frame(BINARY, b"", m));
            wire.extend(frame(PONG, b"", m));
            wire.extend(frame(CONTINUATION, b"z", m));
            wire.extend(frame(CLOSE, &1000u16.to_be_bytes(), m));
            for step in [1, 3, 7, 100, 70_100, wire.len()] {
                let (data, events) = decode(masked, &wire, step).unwrap();
                let mut want = b"abc".to_vec();
                want.extend_from_slice(&big);
                want.push(b'z');
                assert_eq!(data, want, "step {step}");
                assert_eq!(
                    events,
                    ["Ping([112, 49])", "Pong", "Close(Some(1000))"],
                    "step {step}"
                );
            }
        }
    }

    #[test]
    fn refuses_bad_frames() {
        let bad = [
            // Compressed (RSV1).
            vec![0xc2, 0x00],
            // Masked from the server.
            frame(BINARY, b"x", Some([1, 1, 1, 1])),
            // Unknown opcode.
            vec![0x83, 0x00],
            // Fragmented ping.
            vec![0x09, 0x00],
            // Oversized close.
            frame(CLOSE, &[0; 126], None),
        ];
        for wire in bad {
            assert!(decode(false, &wire, 1).is_err(), "{wire:?}");
        }
        assert!(decode(true, &frame(BINARY, b"x", None), 1).is_err());
    }
}
