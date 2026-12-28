//! Damaged copies of good input, the same ones in every run. Test files of
//! any crate include this one by its path.
#![allow(dead_code)]

/// Makes them. What it makes depends on the seed alone.
pub struct Damage(u64);

impl Damage {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn number(&mut self) -> u64 {
        // SplitMix64.
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Less than `n`, or 0.
    pub fn below(&mut self, n: usize) -> usize {
        (self.number() % n.max(1) as u64) as usize
    }

    /// Bytes without any sense, at most `most`.
    pub fn noise(&mut self, most: usize) -> Vec<u8> {
        (0..self.below(most + 1))
            .map(|_| self.number() as u8)
            .collect()
    }

    /// `good` with up to four places changed: bytes, lengths, parts that are
    /// missing, there twice or cut off.
    pub fn of(&mut self, good: &[u8]) -> Vec<u8> {
        let mut out = good.to_vec();
        for _ in 0..=self.below(4) {
            let at = self.below(out.len());
            let some = (at + 1 + self.below(16)).min(out.len());
            match self.below(8) {
                _ if out.is_empty() => out = self.noise(64),
                0 | 1 => out[at] = self.number() as u8,
                2 => out[at] ^= 1 << self.below(8),
                // What a length must not be believed.
                3 => out[at] = [0, 1, 0x7f, 0x80, 0xfe, 0xff][self.below(6)],
                4 => {
                    let extreme = [0, 0x7f, 0x80, 0xff][self.below(4)];
                    let end = (at + (2 << self.below(3))).min(out.len());
                    out[at..end].fill(extreme);
                }
                5 => drop(out.drain(at..some)),
                6 => {
                    let again = out[at..some].to_vec();
                    out.splice(at..at, again);
                }
                _ => out.truncate(at),
            }
        }
        out
    }
}
