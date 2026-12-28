//! Deterministic per-connection payloads, so every transferred byte can be verified.

use crate::rng::SplitMix64;

/// Pattern period in bytes. A prime keeps it out of step with any buffer size a
/// relay might use, so dropped, duplicated or reordered chunks change the bytes.
pub const PERIOD: usize = 65_521;

/// The infinite byte stream of one connection, stored as two periods so that
/// any window of up to one period is a contiguous slice.
#[derive(Debug)]
pub struct Pattern {
    bytes: Vec<u8>,
}

impl Pattern {
    /// The stream for `seed`; different seeds give unrelated streams.
    pub fn new(seed: u64) -> Self {
        let mut rng = SplitMix64::new(seed ^ 0x5275_6c65_7250_6174);
        let mut bytes = Vec::with_capacity(2 * PERIOD);
        while bytes.len() < PERIOD {
            let word = rng.next_u64().to_le_bytes();
            let take = word.len().min(PERIOD - bytes.len());
            bytes.extend_from_slice(&word[..take]);
        }
        bytes.extend_from_within(..PERIOD);
        Self { bytes }
    }

    /// The stream starting at `offset`, at most `max` bytes and at most one period.
    pub fn chunk(&self, offset: u64, max: usize) -> &[u8] {
        let start = (offset % PERIOD as u64) as usize;
        &self.bytes[start..start + max.min(PERIOD)]
    }

    /// Whether `data` equals the stream at `offset`.
    pub fn matches(&self, offset: u64, data: &[u8]) -> bool {
        let mut offset = offset;
        let mut rest = data;
        while !rest.is_empty() {
            let count = rest.len().min(PERIOD);
            if rest[..count] != *self.chunk(offset, count) {
                return false;
            }
            rest = &rest[count..];
            offset += count as u64;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_wrap_and_corruption_is_detected() {
        let pattern = Pattern::new(7);
        let mut stream = Vec::new();
        let mut offset = 0u64;
        while stream.len() < 3 * PERIOD {
            let chunk = pattern.chunk(offset, 40_000);
            stream.extend_from_slice(chunk);
            offset += chunk.len() as u64;
        }
        assert!(pattern.matches(0, &stream));
        assert!(pattern.matches(12_345, &stream[12_345..]));
        let mut corrupt = stream.clone();
        corrupt[PERIOD + 3] ^= 1;
        assert!(!pattern.matches(0, &corrupt));
        // A dropped chunk shifts everything after it.
        let mut dropped = stream[..1000].to_vec();
        dropped.extend_from_slice(&stream[1500..]);
        assert!(!pattern.matches(0, &dropped));
        assert!(!Pattern::new(8).matches(0, &stream[..64]));
    }
}
