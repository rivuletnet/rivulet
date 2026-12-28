//! Session-layer frames: a command byte, a big-endian stream ID, a
//! big-endian data length and the data (`docs/protocol.md`, "会话").

/// Bytes before a frame's data.
pub(crate) const HEADER_LEN: usize = 7;
/// Largest data length one frame carries.
pub(crate) const MAX_DATA: usize = u16::MAX as usize;

/// Session-layer commands. 0–6 are version 1, 7–10 version 2.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Cmd {
    /// Padding: the data is read and discarded.
    Waste = 0,
    /// Opens a stream.
    Syn = 1,
    /// Stream data.
    Psh = 2,
    /// Closes a stream.
    Fin = 3,
    /// Client settings, first frame of every session.
    Settings = 4,
    /// A warning from the server; the session ends after it.
    Alert = 5,
    /// The server's padding scheme, for later sessions.
    UpdatePaddingScheme = 6,
    /// The server opened (no data) or failed to open (data: the error) a stream.
    SynAck = 7,
    /// Asks the peer for a heartbeat response.
    HeartRequest = 8,
    /// Answers a heartbeat request.
    HeartResponse = 9,
    /// Server settings, the answer to client settings in version 2.
    ServerSettings = 10,
}

impl Cmd {
    pub(crate) fn from_u8(byte: u8) -> Option<Self> {
        Some(match byte {
            0 => Self::Waste,
            1 => Self::Syn,
            2 => Self::Psh,
            3 => Self::Fin,
            4 => Self::Settings,
            5 => Self::Alert,
            6 => Self::UpdatePaddingScheme,
            7 => Self::SynAck,
            8 => Self::HeartRequest,
            9 => Self::HeartResponse,
            10 => Self::ServerSettings,
            _ => return None,
        })
    }
}

/// Encodes a frame header.
pub(crate) fn header(cmd: Cmd, sid: u32, len: usize) -> [u8; HEADER_LEN] {
    debug_assert!(len <= MAX_DATA);
    let mut out = [0; HEADER_LEN];
    out[0] = cmd as u8;
    out[1..5].copy_from_slice(&sid.to_be_bytes());
    out[5..7].copy_from_slice(&(len as u16).to_be_bytes());
    out
}

/// Appends a whole frame to `out`.
pub(crate) fn push(out: &mut Vec<u8>, cmd: Cmd, sid: u32, data: &[u8]) {
    out.extend_from_slice(&header(cmd, sid, data.len()));
    out.extend_from_slice(data);
}

/// A decoded frame header; the command byte is kept raw so unknown
/// commands can be skipped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Head {
    pub(crate) cmd: u8,
    pub(crate) sid: u32,
    pub(crate) len: usize,
}

pub(crate) fn decode(bytes: &[u8; HEADER_LEN]) -> Head {
    Head {
        cmd: bytes[0],
        sid: u32::from_be_bytes(bytes[1..5].try_into().expect("four bytes")),
        len: usize::from(u16::from_be_bytes([bytes[5], bytes[6]])),
    }
}

/// `key=value` lines (settings, server settings): the value of `key`.
pub(crate) fn setting<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().find_map(|line| {
        let (k, v) = line.split_once('=')?;
        (k.trim() == key).then(|| v.trim())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_round_trip() {
        let h = header(Cmd::Psh, 0x0102_0304, 0xabcd);
        assert_eq!(h, [2, 1, 2, 3, 4, 0xab, 0xcd]);
        assert_eq!(
            decode(&h),
            Head {
                cmd: 2,
                sid: 0x0102_0304,
                len: 0xabcd
            }
        );
        for byte in 0..=10 {
            assert_eq!(Cmd::from_u8(byte).map(|c| c as u8), Some(byte));
        }
        assert_eq!(Cmd::from_u8(11), None);
    }

    #[test]
    fn settings_lines() {
        let text = "v=2\nclient=rivulet/1\npadding-md5=abc";
        assert_eq!(setting(text, "v"), Some("2"));
        assert_eq!(setting(text, "padding-md5"), Some("abc"));
        assert_eq!(setting(text, "missing"), None);
    }
}
