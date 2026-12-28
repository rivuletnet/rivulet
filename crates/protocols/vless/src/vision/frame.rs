use crate::wire;
use rivulet_tls::crypto::random_u64;
use std::io;
use tokio::io::ReadBuf;

pub(super) const MAX_CONTENT: usize = 8171;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Command {
    Continue = 0,
    End = 1,
    Direct = 2,
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

pub(super) fn append(
    frame: &mut Vec<u8>,
    marker: Option<&[u8; 16]>,
    command: Command,
    data: &[u8],
    long: bool,
) {
    let padding = padding(data.len(), long);
    if let Some(marker) = marker {
        frame.extend_from_slice(marker);
    }
    frame.push(command as u8);
    frame.extend_from_slice(&(data.len() as u16).to_be_bytes());
    frame.extend_from_slice(&(padding as u16).to_be_bytes());
    frame.extend_from_slice(data);
    frame.resize(frame.len() + padding, 0);
}

fn padding(len: usize, long: bool) -> usize {
    let (start, count) = if long && len < 900 {
        (900 - len, 500)
    } else {
        (0, 256)
    };
    // Rejection sampling avoids bias when the interval does not divide 2^64.
    let limit = u64::MAX - u64::MAX % count;
    let draw = loop {
        let value = random_u64();
        if value < limit {
            break value % count;
        }
    };
    (start + draw as usize).min(MAX_CONTENT - len)
}

#[derive(Debug, Clone, Copy)]
enum State {
    Reply,
    Marker,
    Header,
    Body {
        command: Command,
        content: usize,
        padding: usize,
    },
    BodyStream,
}

pub(super) struct Decoder {
    state: State,
    marker: [u8; 16],
    header: [u8; 257],
    filled: usize,
    allow_direct: bool,
    direct: bool,
}

impl Decoder {
    pub(super) fn new(marker: [u8; 16], allow_direct: bool) -> Self {
        Self {
            state: State::Reply,
            marker,
            header: [0; 257],
            filled: 0,
            allow_direct,
            direct: false,
        }
    }

    pub(super) fn direct(&self) -> bool {
        self.direct
    }

    pub(super) fn unframed(&self) -> bool {
        matches!(self.state, State::BodyStream)
    }

    pub(super) fn eof(&self) -> io::Result<()> {
        match self.state {
            State::Marker | State::Header if self.filled == 0 => Ok(()),
            State::BodyStream => Ok(()),
            _ => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "truncated VLESS Vision response or frame",
            )),
        }
    }

    fn read_header(&mut self, data: &mut &[u8], len: usize) -> bool {
        let n = (len - self.filled).min(data.len());
        self.header[self.filled..self.filled + n].copy_from_slice(&data[..n]);
        self.filled += n;
        *data = &data[n..];
        self.filled == len
    }

    pub(super) fn consume(&mut self, data: &mut &[u8], out: &mut ReadBuf<'_>) -> io::Result<()> {
        while !data.is_empty() && out.remaining() > 0 {
            match self.state {
                State::Reply => {
                    if self.filled < 2 && !self.read_header(data, 2) {
                        break;
                    }
                    let len = 2 + usize::from(self.header[1]);
                    if !self.read_header(data, len) {
                        break;
                    }
                    wire::response_len(&self.header[..len])?;
                    self.state = State::Marker;
                    self.filled = 0;
                }
                State::Marker => {
                    if !self.read_header(data, self.marker.len()) {
                        break;
                    }
                    if self.header[..16] != self.marker {
                        return Err(invalid("invalid VLESS Vision response marker"));
                    }
                    self.state = State::Header;
                    self.filled = 0;
                }
                State::Header => {
                    if !self.read_header(data, 5) {
                        break;
                    }
                    let command = match self.header[0] {
                        0 => Command::Continue,
                        1 => Command::End,
                        2 if self.allow_direct => Command::Direct,
                        2 => return Err(invalid("VLESS Vision UDP cannot switch to direct copy")),
                        _ => return Err(invalid("unknown VLESS Vision response command")),
                    };
                    self.filled = 0;
                    self.advance(
                        command,
                        usize::from(u16::from_be_bytes([self.header[1], self.header[2]])),
                        usize::from(u16::from_be_bytes([self.header[3], self.header[4]])),
                    );
                }
                State::Body {
                    command,
                    content,
                    padding,
                } => {
                    let n = content.min(data.len()).min(out.remaining());
                    out.put_slice(&data[..n]);
                    *data = &data[n..];
                    let content = content - n;
                    let skip = if content == 0 {
                        padding.min(data.len())
                    } else {
                        0
                    };
                    *data = &data[skip..];
                    self.advance(command, content, padding - skip);
                }
                State::BodyStream => {
                    let n = data.len().min(out.remaining());
                    out.put_slice(&data[..n]);
                    *data = &data[n..];
                }
            }
        }
        Ok(())
    }

    fn advance(&mut self, command: Command, content: usize, padding: usize) {
        self.state = if content != 0 || padding != 0 {
            State::Body {
                command,
                content,
                padding,
            }
        } else if command == Command::Continue {
            State::Header
        } else {
            self.direct = command == Command::Direct;
            State::BodyStream
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reassembles_headers_content_and_padding_before_switching() {
        let uuid = [0x85; 16];
        let mut wire = b"\0\x03abc".to_vec();
        append(&mut wire, Some(&uuid), Command::Continue, b"first", false);
        let last_start = wire.len();
        append(&mut wire, None, Command::Direct, b"second", true);
        let end = wire.len();
        wire.extend_from_slice(b"tail");
        let mut decoder = Decoder::new(uuid, true);
        let mut buffer = [0; 32];
        let mut out = ReadBuf::new(&mut buffer);
        for (i, byte) in wire.iter().enumerate() {
            let mut one = std::slice::from_ref(byte);
            decoder.consume(&mut one, &mut out).unwrap();
            assert!(one.is_empty());
            assert_eq!(decoder.direct(), i + 1 >= end);
            if i == last_start + 8 {
                assert!(decoder.eof().is_err());
            }
        }
        assert_eq!(out.filled(), b"firstsecondtail");
        assert!(decoder.eof().is_ok());
    }

    #[test]
    fn first_and_subsequent_frames_use_the_expected_padding_ranges() {
        let uuid = [0x85; 16];
        for (len, long, low, high) in [
            (0, true, 900, 1399),
            (840, true, 60, 559),
            (900, true, 0, 255),
            (100, false, 0, 255),
            (MAX_CONTENT - 1, false, 0, 1),
            (MAX_CONTENT, true, 0, 0),
        ] {
            let data = vec![55; len];
            for marker in [Some(&uuid), None] {
                let mut frame = Vec::new();
                append(&mut frame, marker, Command::End, &data, long);
                let offset = if marker.is_some() { 16 } else { 0 };
                if marker.is_some() {
                    assert_eq!(&frame[..offset], &uuid);
                }
                assert_eq!(frame[offset], 1);
                let length = |i| usize::from(u16::from_be_bytes([frame[i], frame[i + 1]]));
                assert_eq!(length(offset + 1), len);
                let pad = length(offset + 3);
                assert!((low..=high).contains(&pad));
                assert_eq!(frame.len(), offset + 5 + len + pad);
                assert_eq!(&frame[offset + 5..offset + 5 + len], &data);
                assert!(frame[offset + 5 + len..].iter().all(|&byte| byte == 0));
            }
        }
    }

    #[test]
    fn keeps_encryption_after_end_and_rejects_bad_commands_or_udp_handoff() {
        let uuid = [0x29; 16];
        for command in [1, 2, 3] {
            let mut wire = b"\0\0".to_vec();
            wire.extend_from_slice(&uuid);
            wire.extend_from_slice(&[command, 0, 0, 0, 0, b'x']);
            let mut decoder = Decoder::new(uuid, false);
            let mut scratch = [0; 1];
            let mut out = ReadBuf::new(&mut scratch);
            let result = decoder.consume(&mut wire.as_slice(), &mut out);
            assert_eq!(result.is_ok(), command == 1);
            assert!(!decoder.direct());
            if command == 1 {
                assert_eq!(out.filled(), b"x");
            }
        }
    }
}
