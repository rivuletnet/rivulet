//! STREAM tokens belong to a connection. Short aliases last one session (§5.11).
use super::{Streams, packet};
use crate::mtu::Sizes;

#[derive(Default)]
pub(crate) struct Envelope {
    sent: Option<[u8; 4]>,
    learned: bool,
}

impl Envelope {
    pub(crate) fn prepare<'a>(&mut self, frame: &'a mut [u8], mtu: &Sizes) -> &'a [u8] {
        if frame.len() < 7 || frame[0] & 0x3f != 15 {
            return frame;
        }
        let token = frame[3..7].try_into().unwrap();
        if self.sent != Some(token) {
            self.sent = Some(token);
            self.learned = false;
        }
        let size = usize::from(u16::from_be_bytes([frame[1], frame[2]]));
        let mut start = 0;
        if let Some(bytes) = frame.get_mut(7..7 + size)
            && let Some(skip) = packet::compact(bytes)
        {
            frame.copy_within(..7, skip);
            frame[skip + 1..skip + 3].copy_from_slice(&((size - skip) as u16).to_be_bytes());
            start = skip;
        }
        let frame = &mut frame[start..];
        if self.learned && !mtu.needs_padding(frame.len() - 5) {
            frame[5] = (frame[0] & 0xc0) | 0x13;
            return &frame[5..];
        }
        frame
    }

    pub(crate) fn input(&mut self, streams: &mut Streams, frame: &[u8], capabilities: u64) {
        let short = capabilities & crate::crypto::SHORT != 0;
        let data = match frame {
            [15, a, b, token @ ..] if token.get(..4) == Some(&streams.token) => {
                let Some(data) = token[4..].get(..usize::from(u16::from_be_bytes([*a, *b]))) else {
                    return;
                };
                data
            }
            [0x13, low, data @ ..]
                if short && *low == streams.token[3] && self.sent == Some(streams.token) =>
            {
                data
            }
            _ => return,
        };
        let priority = short || capabilities & (1 << 8) != 0;
        if let Some(packet) = packet::decode(data, short, priority) {
            self.learned = true;
            streams.receive(packet);
        }
    }
}
