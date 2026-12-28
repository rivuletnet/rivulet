//! The Internet checksum (RFC 1071): full computation over byte ranges that
//! may span several buffers, incremental updates (RFC 1624) and the
//! transport pseudo-headers.
//!
//! Words are summed in native byte order and converted to network order once
//! at the end, which RFC 1071 section 2(B) shows is equivalent. The bulk of
//! the work runs in an architecture-specific SIMD kernel (NEON on aarch64,
//! AVX2 on x86_64 when the CPU has it) with a portable fallback; see
//! [`Kernel`].
use std::net::IpAddr;

/// A running one's-complement sum over a byte sequence fed in pieces.
///
/// Pieces may have any length, including odd ones: the next piece's first
/// byte pairs with the previous piece's last byte, exactly as if the pieces
/// were one contiguous range.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Checksum {
    /// Sum of 16-bit native-order words, each piece folded before adding.
    sum: u64,
    /// Whether an odd number of bytes has been added so far.
    odd: bool,
}

impl Checksum {
    /// An empty sum.
    pub const fn new() -> Self {
        Self { sum: 0, odd: false }
    }
    /// Adds the next bytes of the sequence.
    pub fn add(&mut self, data: &[u8]) {
        self.add_native(fold(Kernel::best().sum(data)), data.len());
    }
    /// Adds a 16-bit value as two bytes in network order.
    pub fn add_u16(&mut self, value: u16) {
        self.add_native(u16::from_ne_bytes(value.to_be_bytes()), 2);
    }
    /// Adds a 32-bit value as four bytes in network order.
    pub fn add_u32(&mut self, value: u32) {
        self.add_u16((value >> 16) as u16);
        self.add_u16(value as u16);
    }
    /// Adds an address's bytes in network order (4 or 16 bytes).
    pub fn add_ip(&mut self, addr: IpAddr) {
        match addr {
            IpAddr::V4(a) => self.add(&a.octets()),
            IpAddr::V6(a) => self.add(&a.octets()),
        }
    }
    /// Adds another sum as if its bytes followed the ones already added.
    pub fn combine(&mut self, other: Checksum) {
        let mut sum = fold(other.sum);
        if self.odd {
            sum = sum.swap_bytes();
        }
        self.sum += u64::from(sum);
        self.odd ^= other.odd;
    }
    /// Adds a piece whose folded native-order sum is `sum`.
    fn add_native(&mut self, mut sum: u16, len: usize) {
        // A piece starting at an odd offset has its bytes in swapped word
        // positions, and the one's-complement sum is byte-order symmetric.
        if self.odd {
            sum = sum.swap_bytes();
        }
        self.sum += u64::from(sum);
        self.odd ^= len & 1 == 1;
    }
    /// The folded one's-complement sum in network order, not complemented.
    /// This is what a partial checksum left for a device holds.
    pub fn fold(&self) -> u16 {
        u16::from_be_bytes(fold(self.sum).to_ne_bytes())
    }
    /// The checksum to store in a header: the complement of [`Checksum::fold`].
    pub fn finish(&self) -> u16 {
        !self.fold()
    }
}

/// Computes the checksum of one contiguous range.
pub fn checksum(data: &[u8]) -> u16 {
    let mut sum = Checksum::new();
    sum.add(data);
    sum.finish()
}

/// Whether a range that includes its stored checksum field verifies.
pub fn verify(data: &[u8]) -> bool {
    let mut sum = Checksum::new();
    sum.add(data);
    sum.fold() == 0xffff
}

/// The TCP/UDP/ICMPv6 pseudo-header sum for a transport segment of `len`
/// bytes. Both addresses must be of the same family.
pub fn pseudo_header(src: IpAddr, dst: IpAddr, protocol: u8, len: u32) -> Checksum {
    let mut sum = Checksum::new();
    sum.add_ip(src);
    sum.add_ip(dst);
    match src {
        // IPv4 (RFC 793): zero, protocol, 16-bit length.
        IpAddr::V4(_) => {
            sum.add_u16(u16::from(protocol));
            sum.add_u16(len as u16);
        }
        // IPv6 (RFC 8200 section 8.1): 32-bit length, three zero bytes, next header.
        IpAddr::V6(_) => {
            sum.add_u32(len);
            sum.add_u16(u16::from(protocol));
        }
    }
    sum
}

/// Updates a stored checksum after a 16-bit field changed from `old` to
/// `new` (RFC 1624, equation 3).
pub fn update_u16(checksum: u16, old: u16, new: u16) -> u16 {
    let sum = u32::from(!checksum) + u32::from(!old) + u32::from(new);
    !fold(u64::from(sum))
}

/// Updates a stored checksum after the bytes `old` at an even offset were
/// replaced by `new`, for example an address rewritten by NAT.
///
/// Panics unless both slices have the same even length.
pub fn update(checksum: u16, old: &[u8], new: &[u8]) -> u16 {
    assert!(
        old.len() == new.len() && old.len().is_multiple_of(2),
        "update needs equal even-length fields"
    );
    let mut sum = u64::from(!checksum);
    for (o, n) in old.as_chunks::<2>().0.iter().zip(new.as_chunks::<2>().0) {
        sum += u64::from(!u16::from_be_bytes(*o));
        sum += u64::from(u16::from_be_bytes(*n));
    }
    // `fold` works on host values here, since every word was read big-endian.
    !fold(sum)
}

/// Folds a 64-bit sum of 16-bit words with end-around carries.
fn fold(mut sum: u64) -> u16 {
    sum = (sum & 0xffff_ffff) + (sum >> 32);
    sum = (sum & 0xffff_ffff) + (sum >> 32);
    sum = (sum & 0xffff) + (sum >> 16);
    sum = (sum & 0xffff) + (sum >> 16);
    sum as u16
}

/// One of the summing kernels. All return the same result; the choice only
/// affects speed. Exposed so tests and benchmarks can compare them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Kernel {
    /// The textbook loop: one 16-bit word at a time.
    Naive,
    /// Portable code over 32-bit words, which compilers auto-vectorize on
    /// most targets.
    Portable,
    /// NEON, 128 bytes per iteration.
    #[cfg(target_arch = "aarch64")]
    Neon,
    /// AVX2, 128 bytes per iteration.
    #[cfg(target_arch = "x86_64")]
    Avx2,
}

/// Inputs shorter than this skip the SIMD kernels (headers, tiny payloads).
const SIMD_MIN: usize = 64;

impl Kernel {
    /// The fastest kernel this CPU supports.
    pub fn best() -> Self {
        #[cfg(target_arch = "aarch64")]
        {
            Self::Neon
        }
        #[cfg(target_arch = "x86_64")]
        {
            if std::arch::is_x86_feature_detected!("avx2") {
                Self::Avx2
            } else {
                Self::Portable
            }
        }
        #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
        {
            Self::Portable
        }
    }
    /// Every kernel this CPU can run.
    pub fn available() -> Vec<Self> {
        let mut kernels = vec![Self::Naive, Self::Portable];
        #[cfg(target_arch = "aarch64")]
        kernels.push(Self::Neon);
        #[cfg(target_arch = "x86_64")]
        if std::arch::is_x86_feature_detected!("avx2") {
            kernels.push(Self::Avx2);
        }
        kernels
    }
    /// The unfolded sum of `data` as native-order 16-bit words, an odd final
    /// byte padded with zero.
    pub fn sum(self, data: &[u8]) -> u64 {
        match self {
            Self::Naive => naive(data),
            Self::Portable => portable(data),
            #[cfg(target_arch = "aarch64")]
            Self::Neon if data.len() >= SIMD_MIN => simd::neon(data),
            #[cfg(target_arch = "x86_64")]
            Self::Avx2 if data.len() >= SIMD_MIN => {
                // SAFETY: `Avx2` is only constructed after
                // `is_x86_feature_detected!("avx2")` returned true (see `best`
                // and `available`), so the CPU supports the instructions the
                // function was compiled with.
                unsafe { simd::avx2(data) }
            }
            #[allow(unreachable_patterns)]
            _ => portable(data),
        }
    }
    /// The checksum of `data` computed with this kernel.
    pub fn checksum(self, data: &[u8]) -> u16 {
        !u16::from_be_bytes(fold(self.sum(data)).to_ne_bytes())
    }
}

fn naive(data: &[u8]) -> u64 {
    let mut sum = 0u64;
    let (words, rest) = data.as_chunks::<2>();
    for w in words {
        sum += u64::from(u16::from_ne_bytes(*w));
    }
    if let [last] = rest {
        sum += u64::from(u16::from_ne_bytes([*last, 0]));
    }
    sum
}

/// Sums 32-bit words into one 64-bit accumulator: a one's-complement sum of
/// 32-bit words folds to the same 16-bit result as one of 16-bit words, and
/// compilers vectorize this reduction well (better than an explicit set of
/// accumulators, measured on Apple M5).
fn portable(data: &[u8]) -> u64 {
    tail(data)
}

/// Sums 32-bit words, then the remaining bytes; also the tail of the SIMD
/// kernels.
fn tail(data: &[u8]) -> u64 {
    let mut sum = 0u64;
    let (words, rest) = data.as_chunks::<4>();
    for w in words {
        sum += u64::from(u32::from_ne_bytes(*w));
    }
    sum + naive(rest)
}

mod simd {
    //! Architecture-specific kernels. Every lane accumulates 32-bit words
    //! into 64 bits, which cannot overflow for any slice that fits in memory.
    #[allow(unused_imports)]
    use super::tail;

    /// NEON is part of the aarch64 baseline, so no runtime detection is needed.
    #[cfg(target_arch = "aarch64")]
    pub(super) fn neon(data: &[u8]) -> u64 {
        // SAFETY: every aarch64 target Rust supports enables NEON (it is part
        // of the Armv8-A baseline), so the CPU can run `neon_impl`.
        unsafe { neon_impl(data) }
    }

    #[cfg(target_arch = "aarch64")]
    #[target_feature(enable = "neon")]
    fn neon_impl(data: &[u8]) -> u64 {
        use std::arch::aarch64::*;
        let mut acc = [vdupq_n_u64(0); 8];
        let (blocks, rest) = data.as_chunks::<128>();
        for block in blocks {
            let p = block.as_ptr();
            // SAFETY: `block` is exactly 128 bytes, so both 64-byte loads at
            // offsets 0 and 64 stay inside it; `vld1q_u8_x4` has no alignment
            // requirement.
            let (x, y) = unsafe { (vld1q_u8_x4(p), vld1q_u8_x4(p.add(64))) };
            acc[0] = vpadalq_u32(acc[0], vreinterpretq_u32_u8(x.0));
            acc[1] = vpadalq_u32(acc[1], vreinterpretq_u32_u8(x.1));
            acc[2] = vpadalq_u32(acc[2], vreinterpretq_u32_u8(x.2));
            acc[3] = vpadalq_u32(acc[3], vreinterpretq_u32_u8(x.3));
            acc[4] = vpadalq_u32(acc[4], vreinterpretq_u32_u8(y.0));
            acc[5] = vpadalq_u32(acc[5], vreinterpretq_u32_u8(y.1));
            acc[6] = vpadalq_u32(acc[6], vreinterpretq_u32_u8(y.2));
            acc[7] = vpadalq_u32(acc[7], vreinterpretq_u32_u8(y.3));
        }
        let (chunks, rest) = rest.as_chunks::<16>();
        for (i, chunk) in chunks.iter().enumerate() {
            // SAFETY: `chunk` is exactly 16 bytes; the load is unaligned.
            let v = unsafe { vld1q_u8(chunk.as_ptr()) };
            acc[i] = vpadalq_u32(acc[i], vreinterpretq_u32_u8(v));
        }
        let mut sum = 0u64;
        for v in acc {
            sum += vaddvq_u64(v);
        }
        sum + tail(rest)
    }

    /// Callers must have checked that the CPU supports AVX2.
    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "avx2")]
    pub(super) fn avx2(data: &[u8]) -> u64 {
        use std::arch::x86_64::*;
        let mask = _mm256_set1_epi64x(0xffff_ffff);
        let mut lo = [_mm256_setzero_si256(); 4];
        let mut hi = [_mm256_setzero_si256(); 4];
        let (blocks, rest) = data.as_chunks::<128>();
        for block in blocks {
            for i in 0..4 {
                // SAFETY: `block` is exactly 128 bytes, so the 32 bytes at
                // `i * 32` for `i < 4` are inside it; `loadu` is unaligned.
                let v = unsafe { _mm256_loadu_si256(block.as_ptr().add(i * 32).cast()) };
                lo[i] = _mm256_add_epi64(lo[i], _mm256_and_si256(v, mask));
                hi[i] = _mm256_add_epi64(hi[i], _mm256_srli_epi64::<32>(v));
            }
        }
        let (chunks, rest) = rest.as_chunks::<32>();
        for (i, chunk) in chunks.iter().enumerate() {
            // SAFETY: `chunk` is exactly 32 bytes; the load is unaligned.
            let v = unsafe { _mm256_loadu_si256(chunk.as_ptr().cast()) };
            lo[i] = _mm256_add_epi64(lo[i], _mm256_and_si256(v, mask));
            hi[i] = _mm256_add_epi64(hi[i], _mm256_srli_epi64::<32>(v));
        }
        let mut sum = 0u64;
        for v in lo.into_iter().chain(hi) {
            sum += _mm256_extract_epi64::<0>(v) as u64
                + _mm256_extract_epi64::<1>(v) as u64
                + _mm256_extract_epi64::<2>(v) as u64
                + _mm256_extract_epi64::<3>(v) as u64;
        }
        sum + tail(rest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc1071_example() {
        // RFC 1071 section 3: the sum of these words is ddf2.
        let data = [0x00, 0x01, 0xf2, 0x03, 0xf4, 0xf5, 0xf6, 0xf7];
        let mut sum = Checksum::new();
        sum.add(&data);
        assert_eq!(sum.fold(), 0xddf2);
        assert_eq!(checksum(&data), !0xddf2);
    }

    #[test]
    fn ipv4_header_verifies() {
        // A real IPv4 header with a correct checksum.
        let header = [
            0x45, 0x00, 0x00, 0x73, 0x00, 0x00, 0x40, 0x00, 0x40, 0x11, 0xb8, 0x61, 0xc0, 0xa8,
            0x00, 0x01, 0xc0, 0xa8, 0x00, 0xc7,
        ];
        assert!(verify(&header));
        let mut zeroed = header;
        zeroed[10..12].fill(0);
        assert_eq!(checksum(&zeroed), 0xb861);
    }

    #[test]
    fn incremental_matches_recompute() {
        let mut header = [
            0x45, 0x00, 0x00, 0x73, 0x00, 0x00, 0x40, 0x00, 0x40, 0x11, 0x00, 0x00, 0xc0, 0xa8,
            0x00, 0x01, 0xc0, 0xa8, 0x00, 0xc7,
        ];
        let c = checksum(&header);
        let new_dst = [10, 1, 2, 3];
        let updated = update(c, &header[16..20], &new_dst);
        header[16..20].copy_from_slice(&new_dst);
        assert_eq!(updated, checksum(&header));
        let ttl_proto = u16::from_be_bytes([header[8], header[9]]);
        let updated = update_u16(updated, ttl_proto, ttl_proto - 0x100);
        header[8] -= 1;
        assert_eq!(updated, checksum(&header));
    }
}
