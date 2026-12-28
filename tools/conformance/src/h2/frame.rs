use crate::Result;
use httlib_hpack::Decoder;
use serde_json::{Value, json};

pub const DATA: u8 = 0;
pub const HEADERS: u8 = 1;
pub const PRIORITY: u8 = 2;
pub const RST: u8 = 3;
pub const SETTINGS: u8 = 4;
pub const PING: u8 = 6;
pub const GOAWAY: u8 = 7;
pub const WINDOW: u8 = 8;
pub const CONTINUATION: u8 = 9;
pub const MAX_FRAME: usize = 16384;

#[derive(Debug, PartialEq)]
pub struct Frame {
    pub kind: u8,
    pub flags: u8,
    pub id: u32,
    pub payload: Vec<u8>,
}

pub fn word(bytes: &[u8]) -> u32 {
    u32::from_be_bytes(bytes[..4].try_into().expect("validated four-byte field"))
}

impl Frame {
    pub fn new(kind: u8, flags: u8, id: u32, payload: impl Into<Vec<u8>>) -> Self {
        Self {
            kind,
            flags,
            id,
            payload: payload.into(),
        }
    }

    pub fn size(header: &[u8]) -> Result<usize> {
        let [a, b, c, ..] = *header else {
            return Err("truncated length".into());
        };
        let n = u32::from_be_bytes([0, a, b, c]) as usize;
        if n > MAX_FRAME {
            return Err("frame exceeds advertised maximum".into());
        }
        Ok(n + 9)
    }

    pub fn parse(wire: &[u8]) -> Result<Self> {
        if wire.len() < 9 || wire.len() != Self::size(wire)? {
            return Err("frame length mismatch".into());
        }
        let frame = Self::new(wire[3], wire[4], word(&wire[5..]), &wire[9..]);
        frame.validate()?;
        Ok(frame)
    }

    pub fn stream(&self) -> u32 {
        self.id & 0x7fff_ffff
    }

    pub fn wire(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let mut wire = (self.payload.len() as u32).to_be_bytes()[1..].to_vec();
        wire.extend([self.kind, self.flags]);
        wire.extend(self.id.to_be_bytes());
        wire.extend_from_slice(&self.payload);
        Ok(wire)
    }

    fn validate(&self) -> Result<()> {
        let n = self.payload.len();
        let connected = self.stream() != 0;
        let valid = match self.kind {
            DATA | HEADERS | CONTINUATION => connected,
            PRIORITY => connected && n == 5,
            RST => connected && n == 4,
            SETTINGS => !connected && n.is_multiple_of(6) && (self.flags & 1 == 0 || n == 0),
            PING => !connected && n == 8,
            GOAWAY => !connected && n >= 8,
            WINDOW => n == 4 && word(&self.payload) & 0x7fff_ffff != 0,
            _ => true,
        };
        if !valid || n > MAX_FRAME {
            return Err("invalid HTTP/2 frame".into());
        }
        if matches!(self.kind, DATA | HEADERS) {
            self.parts()?;
        }
        Ok(())
    }

    // Strip HTTP/2 padding and the optional five-byte HEADERS priority field.
    pub fn parts(&self) -> Result<(&[u8], &[u8], usize)> {
        let mut body = self.payload.as_slice();
        let mut pad = 0;
        if self.flags & 8 != 0 {
            let (&n, tail) = body.split_first().ok_or("missing Pad Length")?;
            pad = n as usize;
            let end = tail.len().checked_sub(pad).ok_or("invalid padding")?;
            body = &tail[..end];
        }
        let n = if self.kind == HEADERS && self.flags & 32 != 0 {
            5
        } else {
            0
        };
        let (priority, data) = body.split_at_checked(n).ok_or("truncated priority")?;
        Ok((data, priority, pad))
    }
}

#[derive(Default)]
pub struct HeaderBlocks {
    decoder: Decoder<'static>,
    pending: Option<(u32, Vec<u8>)>,
}

impl HeaderBlocks {
    pub fn inspect(&mut self, frame: &Frame) -> Result<Value> {
        let p = &frame.payload;
        let mut detail = json!({});
        if let Some((id, _)) = &self.pending
            && (frame.kind != CONTINUATION || frame.stream() != *id)
        {
            return Err("interrupted header block".into());
        }
        match frame.kind {
            HEADERS | CONTINUATION => {
                if frame.kind == HEADERS {
                    let (block, priority, pad) = frame.parts()?;
                    detail["h2_padding"] = json!(pad);
                    if !priority.is_empty() {
                        detail["priority_hex"] = json!(hex::encode(priority));
                    }
                    self.pending = Some((frame.stream(), block.to_vec()));
                } else {
                    self.pending
                        .as_mut()
                        .ok_or("unexpected CONTINUATION")?
                        .1
                        .extend(p);
                }
                if frame.flags & 4 != 0 {
                    let (_, mut block) = self.pending.take().unwrap();
                    let mut fields = vec![];
                    self.decoder.decode(&mut block, &mut fields)?;
                    let headers: Vec<_> = fields
                        .into_iter()
                        .map(|(name, value, _)| {
                            Ok([String::from_utf8(name)?, String::from_utf8(value)?])
                        })
                        .collect::<Result<_>>()?;
                    detail["headers"] = json!(headers);
                }
            }
            DATA => {
                let (data, _, pad) = frame.parts()?;
                detail = json!({"data_length":data.len(),"h2_padding":pad});
            }
            SETTINGS => {
                detail["settings"] = json!(
                    p.as_chunks::<6>()
                        .0
                        .iter()
                        .map(|v| (u16::from_be_bytes([v[0], v[1]]), word(&v[2..])))
                        .collect::<Vec<_>>()
                )
            }
            WINDOW => detail["increment"] = json!(word(p) & 0x7fff_ffff),
            RST => detail["error"] = json!(word(p)),
            GOAWAY => detail = json!({"last_stream":word(p)&0x7fff_ffff,"error":word(&p[4..])}),
            _ => {}
        }
        Ok(detail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_frames_round_trip_including_reserved_bit() {
        let wire = [0, 0, 2, 251, 222, 128, 0, 0, 1, 23, 42];
        let frame = Frame::parse(&wire).unwrap();
        assert_eq!(frame.stream(), 1);
        assert_eq!(frame.wire().unwrap(), wire);
        for n in 0..wire.len() {
            assert!(Frame::parse(&wire[..n]).is_err());
        }
    }

    #[test]
    fn replay_official_single_connect() -> Result<()> {
        let capture = include_bytes!("../../tests/fixtures/naive-h2-single.bin");
        let mut wire = capture
            .strip_prefix(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n")
            .unwrap();
        let mut blocks = HeaderBlocks::default();
        let mut frames = vec![];
        while !wire.is_empty() {
            let (raw, rest) = wire.split_at(Frame::size(wire)?);
            let frame = Frame::parse(raw)?;
            assert_eq!(frame.wire()?, raw);
            let detail = blocks.inspect(&frame)?;
            frames.push((frame, detail));
            wire = rest;
        }
        assert_eq!(frames.len(), 19);
        assert_eq!(
            frames[0].1["settings"],
            json!([[1, 65536], [2, 0], [4, 67108864], [6, 262144]])
        );
        assert_eq!(frames[1].1["increment"], 134152193);
        assert_eq!(frames[2].1["headers"][0], json!([":method", "GET"]));
        assert_eq!(frames[4].0.payload, b"rivulet!");
        assert_eq!(
            frames[5].1["headers"],
            json!([
                [":method", "CONNECT"],
                [":authority", "127.0.0.1:34129"],
                ["padding", "\"<!<##+(!<\"?&>!(XXXXX"],
                ["padding-type-request", "1, 0"],
                ["proxy-authorization", "Basic dXNlcjp0ZXN0"]
            ])
        );
        assert_eq!(frames[5].1["priority_hex"], "8000000092");
        assert_eq!(frames[6].0.payload[..4], [0, 1, 255, 42]);
        assert_eq!(frames[14].0.payload, [8; 32]);
        assert_eq!(frames[17].0.flags, 9);
        assert_eq!(frames[17].1["h2_padding"], 37);
        assert_eq!(frames[18].1["error"], 8);
        Ok(())
    }

    #[test]
    fn malformed_lengths_and_padding() {
        for frame in [
            Frame::new(PING, 0, 0, [0; 7]),
            Frame::new(DATA, 8, 1, [3, 0]),
            Frame::new(HEADERS, 32, 1, [0; 4]),
            Frame::new(SETTINGS, 1, 0, [0; 6]),
            Frame::new(DATA, 0, 1, vec![0; MAX_FRAME + 1]),
        ] {
            assert!(frame.wire().is_err());
        }
    }
}
