//! The v6 `default` mode traffic profile derived from the PSK, and the
//! functions computed from it: salt block layout, prefix and padding lengths,
//! record sizes, filler bytes and the padding/ciphertext interleaving
//! (`specs/snell.md`, "v6 档案派生" through "交错").
//!
//! All arithmetic is on `u64` modulo 2^64; 32-bit inputs are widened first.

const GAMMA: u64 = 0x9e37_79b9_7f4a_7c15;
const CA: u64 = 0xe703_7ed1_a0b4_28db;
const DA: u64 = 0x8f39_07f7_b2b8_0c35;
const CB: u64 = 0x5899_65cc_7537_4cc3;
const DB: u64 = 0x33a2_13ec_50ff_e2e9;
const CD: u64 = 0xd6e8_feb8_6659_fd93;
const DN: u64 = 0xa076_1d64_78bd_642f;
const XS: u64 = 0xdaa6_6d2c_7ddf_743f;
/// Upper bound of extra padding (`E`).
pub(crate) const EXTRA: usize = 0x2da;
/// Largest length any 16-bit length field can carry.
const MAX16: usize = 0xffff;
/// Sequence number used for the salt block's filler bytes.
pub(crate) const SALT_SEQ: u64 = 0xffff_ffff;

const SEED: [u8; 24] = [
    0x8d, 0x41, 0xa7, 0x13, 0x5c, 0xe2, 0x09, 0xbb, 0x70, 0x2f, 0xd6, 0x94, 0x33, 0x18, 0xc0, 0x6e,
    0x4a, 0x91, 0x25, 0xfd, 0xb8, 0x03, 0x77, 0xac,
];

/// Bytes with exactly `row` one bits, sixteen per row (row 0 unused).
const BIT_ROWS: [[u8; 16]; 8] = [
    [0; 16],
    [
        0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40,
        0x80,
    ],
    [
        0x03, 0x05, 0x09, 0x11, 0x21, 0x41, 0x81, 0x06, 0x0a, 0x12, 0x22, 0x42, 0x82, 0x0c, 0x18,
        0x24,
    ],
    [
        0x07, 0x0b, 0x13, 0x23, 0x43, 0x83, 0x0d, 0x19, 0x31, 0x61, 0xc1, 0x0e, 0x1c, 0x38, 0x70,
        0xe0,
    ],
    [
        0x0f, 0x17, 0x27, 0x47, 0x87, 0x1b, 0x33, 0x63, 0xc3, 0x1d, 0x39, 0x71, 0xe1, 0x3c, 0x78,
        0xf0,
    ],
    [
        0xf8, 0xf4, 0xec, 0xdc, 0xbc, 0x7c, 0xf2, 0xe6, 0xce, 0x9e, 0x3e, 0xf1, 0xe3, 0xc7, 0x8f,
        0x1f,
    ],
    [
        0xfc, 0xfa, 0xf6, 0xee, 0xde, 0xbe, 0x7e, 0xf9, 0xf5, 0xed, 0xdd, 0xbd, 0x7d, 0xf3, 0xe7,
        0xdb,
    ],
    [
        0xfe, 0xfd, 0xfb, 0xf7, 0xef, 0xdf, 0xbf, 0x7f, 0xfe, 0xfd, 0xfb, 0xf7, 0xef, 0xdf, 0xbf,
        0x7f,
    ],
];

/// The SplitMix64 finalizer.
pub(crate) fn mix(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 31;
    x
}

/// The 32-bit pseudo-random function `F(ns, label, a, b)`.
pub(crate) fn prf(ns: u64, label: u64, a: u64, b: u64) -> u32 {
    let y = mix(ns
        ^ b.wrapping_mul(CB).wrapping_add(DB)
        ^ label.wrapping_mul(GAMMA)
        ^ a.wrapping_mul(CA).wrapping_add(DA));
    (y ^ (y >> 32)) as u32
}

/// `lo + (r mod (hi − lo + 1))`.
fn pick(r: u32, lo: usize, hi: usize) -> usize {
    debug_assert!(lo <= hi);
    lo + (r as usize % (hi - lo + 1))
}

/// The seven namespaces derived from the profile key.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Namespaces {
    profile: u64,
    filler: u64,
    pattern: u64,
    salt: u64,
    mix: u64,
    chunk: u64,
    write: u64,
}

impl Namespaces {
    fn derive(psk: &[u8]) -> Self {
        let key = rivulet_tls::crypto::blake2b256(&[&SEED, psk]);
        let s: [u64; 4] =
            std::array::from_fn(|i| u64::from_le_bytes(key[i * 8..i * 8 + 8].try_into().unwrap()));
        let base = s[0] ^ s[1].wrapping_add(GAMMA) ^ s[2].rotate_left(17) ^ s[3].rotate_right(11);
        let ns = |label: u64, seed: u64| mix(label.wrapping_mul(CD) ^ seed.wrapping_add(DN) ^ base);
        Self {
            profile: ns(5, 0xb46c_2e7d_9a15_38f1),
            filler: ns(0, 0x5d92_17c0_83e6_4ab9),
            pattern: ns(2, 0xa71f_0c54_d839_6e2b),
            salt: ns(3, 0x3e8a_91b5_2740_f6cd),
            mix: ns(16, 0xc9f4_260b_7d1e_835a),
            chunk: ns(21, 0x62d0_b5e1_9c4a_783f),
            write: ns(28, 0x917b_3c48_e6a2_05d4),
        }
    }

    // Namespace of a label (the table under "档案密钥和命名空间").
    fn of(&self, label: u64) -> u64 {
        match label {
            0 | 1 | 14 | 15 | 33 | 34 => self.filler,
            2 => self.pattern,
            3 | 16..=20 => self.mix,
            21..=26 | 38 | 39 => self.chunk,
            28..=32 | 35..=37 => self.write,
            _ => self.profile,
        }
    }

    /// Static value `S(label, d)`.
    fn s(&self, label: u64, d: u64) -> u32 {
        prf(self.of(label), label, 0, d)
    }

    /// Per-record value `P(label, a, b)`.
    fn p(&self, label: u64, a: u64, b: u64) -> u32 {
        prf(self.of(label), label, a, b)
    }
}

/// Which mode the padding interleaving uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MixMode {
    /// Every `stride`-th position from a fixed offset.
    Stride,
    /// Alternating blocks.
    Blocks,
    /// Every `stride`-th position from a per-record pseudo-random offset.
    RandomStride,
}

/// The derived parameters of one PSK. Field names are this crate's own; the
/// specification's table gives the formula for each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    ns: Namespaces,
    /// Minimum base padding.
    pub pad_min: usize,
    /// Maximum base padding.
    pub pad_max: usize,
    /// Filler bytes before the salt in the salt block.
    pub salt_prefix: usize,
    /// Salt block length (16 + `salt_prefix`).
    pub salt_block: usize,
    /// Shuffle rounds of the salt block permutation.
    pub salt_rounds: usize,
    /// Stride of the salt mask.
    pub salt_stride: usize,
    /// Smallest record prefix.
    pub prefix_min: usize,
    /// Largest record prefix.
    pub prefix_max: usize,
    /// Initial record size limit.
    pub chunk_init: usize,
    /// Size limit of the first record.
    pub first_cap: usize,
    /// Largest record size limit.
    pub chunk_max: usize,
    /// Filler generator, 0–3.
    pub generator: u8,
    /// The first this many records are always padded.
    pub pad_count: u64,
    /// Every this many records are padded.
    pub pad_interval: u64,
    /// Payloads up to this length are padded.
    pub small_limit: usize,
    /// Generator 0: fewest one bits per byte, times ten.
    pub bit_min: usize,
    /// Generator 0: most one bits per byte, times ten.
    pub bit_max: usize,
    /// Interleaving mode.
    pub mix_mode: MixMode,
    /// Interleaving rounds.
    pub mix_rounds: u64,
    /// Interleaving stride.
    pub mix_stride: usize,
    /// Interleaving offset.
    pub mix_offset: usize,
    /// Interleaving block length.
    pub mix_block: usize,
    /// Record size policy, 0–2.
    pub chunk_policy: u8,
    /// Growth of the record size limit per record.
    pub chunk_step: usize,
    /// Jitter of record size policy 2.
    pub chunk_jitter: usize,
    /// Seconds of idleness after which the record size limit resets.
    pub idle_reset: u64,
    /// Write target policy, 0–2.
    pub write_policy: u8,
    /// The first this many records use `write_seq`.
    pub write_first: u64,
    /// Jitter of write policy 2.
    pub write_jitter: usize,
    /// Write target float, in percent of the frame.
    pub write_pct: usize,
    /// Generator parameters g1–g6.
    pub g: [usize; 6],
    /// Record size buckets of policy 1.
    pub chunk_bucket: [usize; 8],
    /// Write target buckets.
    pub write_bucket: [usize; 8],
    /// Write targets of the first records.
    pub write_seq: [usize; 8],
}

impl Profile {
    /// Derives the profile of `psk` (its raw bytes).
    pub fn derive(psk: &[u8]) -> Self {
        let ns = Namespaces::derive(psk);
        let st = |label, d| ns.s(label, d);
        let pad_min = pick(st(7, 0), 0x18, 0xa0);
        let pad_max = (pad_min + pick(st(8, 0), 0xa0, 0x3c0)).min(EXTRA);
        let h0 = pick(st(14, 0x7053), 0x10, 0x60);
        let h1 = (h0 + pick(st(15, 0x7053), 0x10, 0xa0)).min(0x80);
        let h0 = h0.min(h1);
        let salt_prefix = pick(st(33, 0x7053), h0, h1);
        let r0 = pick(st(14, 0), 0x08, 0x50);
        let r1 = (r0 + pick(st(15, 0), 0x10, 0xa0)).min(0x80);
        let r0 = r0.min(r1);
        let chunk_init = pick(st(22, 0), 0x200, 0x5b4).clamp(0x60, 0x5b4);
        let first_cap = pick(st(22, 0xf17c), 0x100, 0x300)
            .min(chunk_init.min(0x300))
            .max(0x100);
        let chunk_max = pick(st(23, 0), 0x2000, 0x3fff).max(chunk_init);
        Self {
            pad_min,
            pad_max,
            salt_prefix,
            salt_block: 16 + salt_prefix,
            salt_rounds: pick(st(17, 0x51a7), 1, 4),
            salt_stride: pick(st(18, 0x51a7), 0x11, 0xfb),
            prefix_min: r0,
            prefix_max: r1,
            chunk_init,
            first_cap,
            chunk_max,
            generator: (st(6, 0) & 3) as u8,
            pad_count: pick(st(9, 0), 2, 8) as u64,
            pad_interval: pick(st(10, 0), 2, 0x0b) as u64,
            small_limit: pick(st(11, 0), 0x60, 0x300),
            bit_min: pick(st(12, 0), 0x18, 0x29),
            bit_max: pick(st(13, 0), 0x3a, 0x4c),
            mix_mode: match st(16, 0) % 3 {
                0 => MixMode::Stride,
                1 => MixMode::Blocks,
                _ => MixMode::RandomStride,
            },
            mix_rounds: pick(st(17, 0), 1, 3) as u64,
            mix_stride: pick(st(18, 0), 2, 13),
            mix_offset: pick(st(19, 0), 0, 15),
            mix_block: pick(st(20, 0), 8, 0x40),
            chunk_policy: (st(21, 0) % 3) as u8,
            chunk_step: pick(st(24, 0), 0x400, 0x1000).min(0xb68),
            chunk_jitter: pick(st(25, 0), 0x10, 0xc0).min(0xb6),
            idle_reset: pick(st(27, 0), 0x0c, 0x5a) as u64,
            write_policy: (st(28, 0) % 3) as u8,
            write_first: pick(st(29, 0), 4, 8) as u64,
            write_jitter: pick(st(32, 0), 0x08, 0x60),
            write_pct: pick(st(28, 0x504c), 8, 0x30),
            g: [
                pick(st(6, 1), 0x18, 0x80),
                pick(st(6, 2), 0x10, 0x60),
                pick(st(6, 3), 0x10, 0x60),
                pick(st(6, 4), 0, 9),
                pick(st(6, 5), 1, 8),
                pick(st(6, 6), 7, 0x17),
            ],
            chunk_bucket: std::array::from_fn(|j| pick(st(26, j as u64), 0x1000, chunk_max)),
            write_bucket: std::array::from_fn(|j| pick(st(30, j as u64), 0x140, 0x5b4)),
            write_seq: std::array::from_fn(|j| pick(st(31, j as u64), 0x168, 0x5b4)),
            ns,
        }
    }

    fn p(&self, label: u64, a: u64, b: u64) -> u32 {
        self.ns.p(label, a, b)
    }

    /// The byte stream `Bytes(label, a, n)` written into `out` (n = its length).
    fn bytes(&self, label: u64, a: u64, out: &mut [u8]) {
        let n = out.len() as u64;
        let mut s = self.ns.of(label)
            ^ a.wrapping_mul(CD).wrapping_add(0xb57d_e1f3_f82c_b33f)
            ^ label.wrapping_mul(0xa24b_aed4_963e_e407)
            ^ n.wrapping_mul(0x1656_67b1_9e37_79f9)
                .wrapping_add(0x0d4c_d3e7_b14a_36d7);
        for chunk in out.chunks_mut(8) {
            s = s.wrapping_add(GAMMA);
            chunk.copy_from_slice(&mix(s).to_le_bytes()[..chunk.len()]);
        }
    }

    /// Length of record `k`'s prefix.
    pub fn prefix_len(&self, k: u64) -> usize {
        pick(self.p(33, k, 0), self.prefix_min, self.prefix_max)
    }

    /// Fills `out` with the generator's bytes for sequence `k`.
    pub fn filler(&self, k: u64, out: &mut [u8]) {
        self.bytes(0, k, out);
        let [g1, g2, g3, g4, g5, g6] = self.g;
        match self.generator {
            0 => {
                let b = pick(self.p(1, k, 0), self.bit_min, self.bit_max);
                let row = if 8 * b <= 0x31 {
                    1
                } else if 8 * b > 0x2ed {
                    7
                } else {
                    (8 * b + 50) / 100
                };
                for (i, x) in out.iter_mut().enumerate() {
                    let v = *x;
                    let t = v.wrapping_add(i as u8);
                    let e = BIT_ROWS[row][((t ^ v) & 0x0f) as usize];
                    *x = e.rotate_left(u32::from((t ^ (v >> 4)) & 7));
                }
            }
            1 => {
                for (i, x) in out.iter_mut().enumerate() {
                    let v = *x;
                    let z = usize::from(v) % (g1 + g2 + g3);
                    *x = if z < g1 {
                        0x20 + v.wrapping_add(i as u8) % 95
                    } else if z < g1 + g2 {
                        0x80 + (v ^ i as u8) % 64
                    } else {
                        0xc0 + v.wrapping_add((i as u8).wrapping_mul(7)) % 64
                    };
                }
            }
            2 => {
                for (i, x) in out.iter_mut().enumerate() {
                    let v = usize::from(*x);
                    let lo = ((v & 0x0f) + g4 + (i & 1)) % 10;
                    let hi = (v + ((i & 3) << 4) + 0x30) & 0xf0;
                    *x = (hi | lo) as u8;
                }
            }
            _ => {
                let mut pattern = [0; 32];
                self.bytes(2, k, &mut pattern);
                let period = 4 * g5;
                let block = g6.max(5);
                let (mut o, mut m) = (0, 0);
                for (i, x) in out.iter_mut().enumerate() {
                    let v = *x;
                    *x = if o < block - 3 {
                        ((g5 + 3).wrapping_mul(i) as u8) ^ pattern[m % 32]
                    } else if o < block - 1 {
                        0x30 | (v % 10)
                    } else {
                        v
                    };
                    o = (o + 1) % block;
                    m = (m + 1) % period;
                }
            }
        }
    }

    /// The salt block permutation: salt byte `i` sits at position `perm[i]`.
    pub fn salt_permutation(&self) -> Vec<usize> {
        let len = self.salt_block;
        let mut perm: Vec<usize> = (0..len).collect();
        for r in 0..self.salt_rounds as u64 {
            let d = 0x51a7 + r;
            for i in 0..len {
                let x = prf(self.ns.salt ^ XS, 0, d, i as u64) as usize;
                let j = i + x % (len - i);
                perm.swap(i, j);
            }
        }
        perm
    }

    /// The mask of salt byte `i`.
    pub fn salt_mask(&self) -> [u8; 16] {
        std::array::from_fn(|i| {
            ((i * self.salt_stride) % 256) as u8 ^ prf(self.ns.salt, 2, 0x51a7, i as u64) as u8
        })
    }

    /// Builds the salt block hiding `salt`.
    pub fn salt_block(&self, salt: &[u8; 16]) -> Vec<u8> {
        let mut block = vec![0; self.salt_block];
        self.filler(SALT_SEQ, &mut block);
        let mask = self.salt_mask();
        for (i, &pos) in self.salt_permutation()[..16].iter().enumerate() {
            block[pos] = salt[i] ^ mask[i];
        }
        block
    }

    /// Recovers the salt from a salt block.
    pub fn salt_from_block(&self, block: &[u8]) -> [u8; 16] {
        let mask = self.salt_mask();
        let perm = self.salt_permutation();
        std::array::from_fn(|i| block[perm[i]] ^ mask[i])
    }

    /// The write target `w` for record `k` of frame length `f`.
    fn write_target(&self, k: u64, f: usize) -> usize {
        if f > 0x5b3 {
            return f.min(MAX16);
        }
        let mut w = if k < self.write_first {
            self.write_seq[k as usize]
        } else {
            self.write_bucket[self.p(35, k, f as u64) as usize % 8]
        };
        if self.write_policy == 2 {
            let jitter = self.p(36, k, 0) as usize % (2 * self.write_jitter + 1);
            w = (w + jitter).saturating_sub(self.write_jitter).max(1);
        }
        let v = EXTRA.min(f * self.write_pct / 100);
        if self.p(35, k, v as u64).is_multiple_of(2) {
            w = (w + v).min(MAX16);
        } else if w > v / 2 {
            w -= v / 2;
        }
        while f > w {
            let mut m = self.write_bucket[self.p(37, k, w as u64) as usize % 8];
            if m <= w {
                m = w + self.pad_max;
                if m > MAX16 {
                    return MAX16;
                }
            }
            w = m;
        }
        w
    }

    /// Padding length of record `k` carrying `n` payload bytes after a prefix
    /// of `prefix` bytes. Record 0 also carries the salt block.
    pub fn padding_len(&self, k: u64, n: usize, prefix: usize) -> usize {
        let (t, sp) = if k == 0 {
            (self.salt_block, self.salt_prefix)
        } else {
            (0, 0)
        };
        let mut p = 0;
        if k < self.pad_count
            || (n > 0 && n <= self.small_limit)
            || k.is_multiple_of(self.pad_interval)
        {
            p = pick(self.p(34, k, n as u64), self.pad_min, self.pad_max);
        }
        let f = t + prefix + 23 + p + n + if n > 0 { 16 } else { 0 };
        let w = self.write_target(k, f);
        if w > f {
            p += (w - f).min(EXTRA);
        }
        if k == 0 {
            let q = if n > 0 { n + 0x37 } else { 0x27 };
            let h = (25 * q).div_ceil(75).max(0xc0);
            if sp + prefix + p < h {
                p = (h - sp - prefix).min(self.pad_max + EXTRA);
            }
        }
        p.min(MAX16)
    }

    /// Swaps bytes between `padding` and `ciphertext` (tag included) at the
    /// positions record `k`'s interleaving selects. Applying it twice
    /// restores both.
    pub fn interleave(&self, k: u64, padding: &mut [u8], ciphertext: &mut [u8]) {
        let n = padding.len().min(ciphertext.len());
        let mut swap = |i: usize| std::mem::swap(&mut padding[i], &mut ciphertext[i]);
        for r in 0..self.mix_rounds {
            match self.mix_mode {
                MixMode::Blocks => {
                    let b = self.mix_block;
                    let mut start = if r % 2 == 0 { 0 } else { b };
                    while start + b <= n {
                        (start..start + b).for_each(&mut swap);
                        start += 2 * b;
                    }
                }
                MixMode::Stride | MixMode::RandomStride => {
                    let s = (self.mix_stride + (r % 3) as usize).max(1);
                    if s == 1 {
                        (0..n).for_each(&mut swap);
                        continue;
                    }
                    let start = if self.mix_mode == MixMode::Stride {
                        self.mix_offset % s
                    } else {
                        (self.p(3, k, r) as usize + self.mix_offset) % s
                    };
                    (start..n).step_by(s).for_each(&mut swap);
                }
            }
        }
    }
}

/// The sender's record size state (`specs/snell.md`, "切分").
#[derive(Debug, Clone, Default)]
pub struct ChunkState {
    current: usize,
    last: Option<u64>,
}

impl ChunkState {
    /// Advances the state for record `k` at Unix second `now` and returns the
    /// largest payload the record may carry.
    pub fn next(&mut self, profile: &Profile, k: u64, now: u64) -> usize {
        if self
            .last
            .is_none_or(|t| now.saturating_sub(t) > profile.idle_reset)
            || self.current == 0
        {
            self.current = profile.chunk_init;
        }
        let c = self.current;
        let mut u = match profile.chunk_policy {
            0 => c,
            1 => profile.chunk_bucket[profile.p(38, k, c as u64) as usize % 8],
            _ => {
                let j = profile.chunk_jitter;
                (c + profile.p(39, k, c as u64) as usize % (2 * j + 1)).saturating_sub(j)
            }
        };
        u = u.clamp(0x40, profile.chunk_max);
        if k == 0 {
            u = u.min(profile.first_cap);
        }
        self.current = (c + profile.chunk_step).min(profile.chunk_max);
        self.last = Some(now);
        u.clamp(1, MAX16)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mix_is_the_splitmix64_finalizer() {
        // SplitMix64's first output from seed 0 is mix(0 + gamma).
        assert_eq!(mix(GAMMA), 0xe220_a839_7b1d_cdaf);
        assert_eq!(mix(0), 0);
    }

    #[test]
    fn parameters_stay_in_their_ranges() {
        let mut generators = [false; 4];
        let mut mixes = [false; 3];
        let mut chunks = [false; 3];
        let mut writes = [false; 3];
        for i in 0..400 {
            let p = Profile::derive(format!("placeholder-psk-{i}").as_bytes());
            assert!((0x18..=0xa0).contains(&p.pad_min));
            assert!(p.pad_max <= EXTRA && p.pad_max >= p.pad_min.min(EXTRA));
            assert!((0x10..=0x80).contains(&p.salt_prefix));
            assert_eq!(p.salt_block, p.salt_prefix + 16);
            assert!((1..=4).contains(&p.salt_rounds));
            assert!(p.prefix_min <= p.prefix_max && p.prefix_max <= 0x80);
            assert!(
                (0x100..=0x300).contains(&p.first_cap) && p.first_cap <= p.chunk_init.max(0x100)
            );
            assert!(p.chunk_max >= p.chunk_init && p.chunk_max <= 0x3fff);
            assert!((12..=90).contains(&p.idle_reset));
            assert!(p.write_bucket.iter().all(|w| (0x140..=0x5b4).contains(w)));
            assert!(
                p.chunk_bucket
                    .iter()
                    .all(|w| (0x1000..=p.chunk_max).contains(w))
            );
            generators[p.generator as usize] = true;
            mixes[p.mix_mode as usize] = true;
            chunks[p.chunk_policy as usize] = true;
            writes[p.write_policy as usize] = true;
            let perm = p.salt_permutation();
            let mut sorted = perm.clone();
            sorted.sort_unstable();
            assert_eq!(sorted, (0..p.salt_block).collect::<Vec<_>>());
        }
        assert_eq!(generators, [true; 4]);
        assert_eq!(mixes, [true; 3]);
        assert_eq!(chunks, [true; 3]);
        assert_eq!(writes, [true; 3]);
    }

    #[test]
    fn salt_block_round_trips() {
        let p = Profile::derive(b"placeholder-psk");
        let salt: [u8; 16] = std::array::from_fn(|i| i as u8 * 17);
        let block = p.salt_block(&salt);
        assert_eq!(block.len(), p.salt_block);
        assert_eq!(p.salt_from_block(&block), salt);
    }

    #[test]
    fn prefix_lengths_stay_in_range() {
        let p = Profile::derive(b"placeholder-psk");
        for k in 0..1000 {
            assert!((p.prefix_min..=p.prefix_max).contains(&p.prefix_len(k)));
        }
    }

    #[test]
    fn interleave_is_self_inverse() {
        for i in 0..60 {
            let p = Profile::derive(format!("placeholder-psk-{i}").as_bytes());
            for (pad, ct) in [(0, 40), (7, 300), (300, 17), (256, 256), (1000, 1500)] {
                let a: Vec<u8> = (0..pad).map(|x| x as u8).collect();
                let b: Vec<u8> = (0..ct).map(|x| !(x as u8)).collect();
                let (mut x, mut y) = (a.clone(), b.clone());
                p.interleave(5, &mut x, &mut y);
                if pad.min(ct) >= 64 {
                    assert!(x != a, "interleave changed nothing ({:?})", p.mix_mode);
                }
                p.interleave(5, &mut x, &mut y);
                assert_eq!((x, y), (a, b));
            }
        }
    }

    #[test]
    fn filler_generators_have_their_shapes() {
        for i in 0..200 {
            let p = Profile::derive(format!("placeholder-psk-{i}").as_bytes());
            let mut out = [0u8; 500];
            p.filler(3, &mut out);
            match p.generator {
                0 => {
                    let b = pick(p.p(1, 3, 0), p.bit_min, p.bit_max);
                    let row = ((8 * b + 50) / 100) as u32;
                    assert!(out.iter().all(|x| x.count_ones() == row));
                }
                1 => assert!(out.iter().all(|&x| (0x20..0x7f).contains(&x) || x >= 0x80)),
                2 => assert!(out.iter().all(|&x| (x & 0x0f) < 10)),
                _ => {}
            }
            let mut again = [0u8; 500];
            p.filler(3, &mut again);
            assert_eq!(out, again);
        }
    }

    #[test]
    fn first_record_padding_meets_the_threshold() {
        for i in 0..100 {
            let p = Profile::derive(format!("placeholder-psk-{i}").as_bytes());
            for n in [0, 1, 50, 1000] {
                let r = p.prefix_len(0);
                let pad = p.padding_len(0, n, r);
                let q = if n > 0 { n + 0x37 } else { 0x27 };
                let h = (25 * q).div_ceil(75).max(0xc0);
                assert!(p.salt_prefix + r + pad >= h || pad == p.pad_max + EXTRA);
            }
        }
    }

    #[test]
    fn chunk_state_grows_and_resets() {
        let p = Profile {
            chunk_policy: 0,
            ..Profile::derive(b"placeholder-psk")
        };
        let mut c = ChunkState::default();
        assert_eq!(c.next(&p, 0, 100), p.first_cap.min(p.chunk_init).max(0x40));
        let second = c.next(&p, 1, 100);
        assert_eq!(second, (p.chunk_init + p.chunk_step).min(p.chunk_max));
        // Exactly idle_reset seconds later is not idle; one more is.
        let third = c.next(&p, 2, 100 + p.idle_reset);
        assert!(third > second || third == p.chunk_max);
        assert_eq!(c.next(&p, 3, 101 + 2 * p.idle_reset), p.chunk_init);
    }
}
