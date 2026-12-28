//! Random choices on the wire, drawn from BoringSSL's CSPRNG like Chromium's
//! `base::RandUint64`.

/// A uniformly random 64-bit value.
pub(crate) fn u64() -> u64 {
    let mut bytes = [0; 8];
    boring::rand::rand_bytes(&mut bytes).expect("BoringSSL RNG never fails");
    u64::from_le_bytes(bytes)
}

/// A uniformly random integer in `lo..=hi`. The modulo bias over 64 random
/// bits is below 2^-40 for the small ranges used here.
pub(crate) fn range(lo: usize, hi: usize) -> usize {
    debug_assert!(lo <= hi);
    let span = (hi - lo) as u64 + 1;
    lo + (u64() % span) as usize
}

#[cfg(test)]
mod tests {
    #[test]
    fn range_hits_both_ends() {
        let mut seen = [false; 3];
        for _ in 0..1000 {
            let v = super::range(5, 7);
            assert!((5..=7).contains(&v));
            seen[v - 5] = true;
        }
        assert_eq!(seen, [true; 3]);
    }
}
