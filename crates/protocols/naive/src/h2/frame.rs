//! HTTP/2 frame layout (RFC 9113 Section 4 and 6).

/// Bytes in every frame header.
pub(crate) const HEADER_LEN: usize = 9;
/// Largest payload either side may send before SETTINGS_MAX_FRAME_SIZE changes it.
pub(crate) const MAX_FRAME: usize = 16384;
/// Chromium's DATA chunk: a full frame including its header fills one 16 KiB
/// TLS record (`kMaxSpdyFrameChunkSize`, net/spdy/spdy_session.h).
pub(crate) const MAX_DATA_CHUNK: usize = MAX_FRAME - HEADER_LEN;

pub(crate) const DATA: u8 = 0;
pub(crate) const HEADERS: u8 = 1;
pub(crate) const RST_STREAM: u8 = 3;
pub(crate) const SETTINGS: u8 = 4;
pub(crate) const PUSH_PROMISE: u8 = 5;
pub(crate) const PING: u8 = 6;
pub(crate) const GOAWAY: u8 = 7;
pub(crate) const WINDOW_UPDATE: u8 = 8;
pub(crate) const CONTINUATION: u8 = 9;

pub(crate) const FLAG_END_STREAM: u8 = 0x1;
pub(crate) const FLAG_ACK: u8 = 0x1;
pub(crate) const FLAG_END_HEADERS: u8 = 0x4;
pub(crate) const FLAG_PADDED: u8 = 0x8;
pub(crate) const FLAG_PRIORITY: u8 = 0x20;

pub(crate) const SETTINGS_HEADER_TABLE_SIZE: u16 = 1;
pub(crate) const SETTINGS_ENABLE_PUSH: u16 = 2;
pub(crate) const SETTINGS_MAX_CONCURRENT_STREAMS: u16 = 3;
pub(crate) const SETTINGS_INITIAL_WINDOW_SIZE: u16 = 4;
pub(crate) const SETTINGS_MAX_HEADER_LIST_SIZE: u16 = 6;

/// Error codes (RFC 9113 Section 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub(crate) enum ErrorCode {
    Protocol = 1,
    FlowControl = 3,
    FrameSize = 6,
    Cancel = 8,
    Compression = 9,
}

/// The 24-byte client connection preface.
pub(crate) const PREFACE: &[u8; 24] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";

/// A decoded frame header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Head {
    pub(crate) len: usize,
    pub(crate) kind: u8,
    pub(crate) flags: u8,
    pub(crate) stream: u32,
}

impl Head {
    /// Parses the first nine bytes; the reserved bit of the stream ID is ignored.
    pub(crate) fn parse(b: &[u8; HEADER_LEN]) -> Self {
        Self {
            len: usize::from(b[0]) << 16 | usize::from(b[1]) << 8 | usize::from(b[2]),
            kind: b[3],
            flags: b[4],
            stream: u32::from_be_bytes([b[5], b[6], b[7], b[8]]) & 0x7fff_ffff,
        }
    }

    /// Serializes the header.
    pub(crate) fn encode(&self) -> [u8; HEADER_LEN] {
        debug_assert!(self.len < 1 << 24);
        let l = (self.len as u32).to_be_bytes();
        let s = self.stream.to_be_bytes();
        [
            l[1], l[2], l[3], self.kind, self.flags, s[0], s[1], s[2], s[3],
        ]
    }
}

/// Appends a complete frame to `out`.
pub(crate) fn push(out: &mut Vec<u8>, kind: u8, flags: u8, stream: u32, payload: &[u8]) {
    out.extend_from_slice(
        &Head {
            len: payload.len(),
            kind,
            flags,
            stream,
        }
        .encode(),
    );
    out.extend_from_slice(payload);
}

/// Reads a 31-bit value from four bytes, ignoring the reserved bit.
pub(crate) fn u31(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]]) & 0x7fff_ffff
}

/// Reads a 32-bit big-endian value.
pub(crate) fn u32_at(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

/// Strips HTTP/2 padding from a DATA or HEADERS payload: returns the offset
/// and length of the content.
pub(crate) fn unpad(flags: u8, payload: &[u8]) -> Option<(usize, usize)> {
    if flags & FLAG_PADDED == 0 {
        return Some((0, payload.len()));
    }
    let (&pad, rest) = payload.split_first()?;
    let len = rest.len().checked_sub(usize::from(pad))?;
    Some((1, len))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_round_trip_ignores_reserved_bit() {
        let wire = [0, 0x40, 0x01, DATA, 9, 0x80, 0, 0, 3];
        let head = Head::parse(&wire);
        assert_eq!(
            head,
            Head {
                len: 0x4001,
                kind: DATA,
                flags: 9,
                stream: 3
            }
        );
        assert_eq!(head.encode(), [0, 0x40, 0x01, DATA, 9, 0, 0, 0, 3]);
    }

    #[test]
    fn padding_bounds() {
        assert_eq!(unpad(FLAG_PADDED, &[2, 7, 0, 0]), Some((1, 1)));
        assert_eq!(unpad(FLAG_PADDED, &[3, 7, 0]), None);
        assert_eq!(unpad(FLAG_PADDED, &[]), None);
        assert_eq!(unpad(0, &[1, 2]), Some((0, 2)));
    }
}
