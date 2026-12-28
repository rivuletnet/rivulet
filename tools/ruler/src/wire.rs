//! The ruler's own request header between the load driver and the target.
//!
//! Every connection through the client under test starts with a fixed header
//! that tells the target what to do; the target answers with one ready byte once
//! the whole path is established.

use std::io;

/// Header length in bytes.
pub const HEADER_LEN: usize = 24;
/// Request and response size of the small-message workloads.
pub const SMALL: usize = 64;
/// Sent by the target as soon as it has read a valid header.
pub const READY: u8 = 0xa5;
/// Releases a burst download after the load driver has opened every connection.
pub const START: u8 = 0x5a;
/// Upload result: every byte matched.
pub const STATUS_OK: u8 = 0;
/// Upload result: a byte did not match the pattern.
pub const STATUS_MISMATCH: u8 = 1;
/// Length of the target's reply after an upload: status plus received count.
pub const UPLOAD_REPLY_LEN: usize = 9;

const MAGIC: [u8; 4] = *b"RLR1";

/// What the target does on a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    /// Echo everything until end of stream.
    Echo,
    /// Read and verify `length` bytes, then report.
    Upload,
    /// Send `length` pattern bytes, then end the stream.
    Download,
    /// Echo one small message, then close the sending direction.
    EchoOnce,
    /// Send pattern bytes after receiving a start byte.
    BurstDownload,
}

/// A connection's request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// The operation.
    pub op: Op,
    /// Pattern seed for uploaded or downloaded bytes.
    pub seed: u64,
    /// Payload length for uploads and downloads.
    pub length: u64,
}

impl Header {
    /// Serializes the header.
    pub fn encode(&self) -> [u8; HEADER_LEN] {
        let mut out = [0; HEADER_LEN];
        out[..4].copy_from_slice(&MAGIC);
        out[4] = match self.op {
            Op::Echo => 1,
            Op::Upload => 2,
            Op::Download => 3,
            Op::EchoOnce => 4,
            Op::BurstDownload => 5,
        };
        out[8..16].copy_from_slice(&self.seed.to_le_bytes());
        out[16..].copy_from_slice(&self.length.to_le_bytes());
        out
    }

    /// Parses a header, rejecting anything that is not exactly what [`Header::encode`] writes.
    pub fn decode(bytes: &[u8; HEADER_LEN]) -> io::Result<Self> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid ruler header");
        if bytes[..4] != MAGIC || bytes[5..8] != [0; 3] {
            return Err(invalid());
        }
        let op = match bytes[4] {
            1 => Op::Echo,
            2 => Op::Upload,
            3 => Op::Download,
            4 => Op::EchoOnce,
            5 => Op::BurstDownload,
            _ => return Err(invalid()),
        };
        let word = |range: std::ops::Range<usize>| {
            u64::from_le_bytes(bytes[range].try_into().expect("eight bytes"))
        };
        Ok(Self {
            op,
            seed: word(8..16),
            length: word(16..24),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_rejects_corruption() {
        let header = Header {
            op: Op::Upload,
            seed: 42,
            length: 1 << 33,
        };
        let mut bytes = header.encode();
        assert_eq!(Header::decode(&bytes).unwrap(), header);
        bytes[1] ^= 1;
        assert!(Header::decode(&bytes).is_err());
    }
}
