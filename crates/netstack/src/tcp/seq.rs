//! Sequence numbers.
//!
//! On the wire they are 32 bits and wrap. Inside a connection they are kept
//! as 64-bit counters that never wrap, so ordinary comparisons and
//! subtraction work everywhere; only the conversions here deal with the
//! 32-bit form. The initial sequence number of each direction is placed at
//! `2^32 + isn`, so a value extended from a wire number at most 2^31 before
//! a reference never goes below zero.

/// The 64-bit counter of an initial sequence number.
pub(crate) fn initial(isn: u32) -> u64 {
    (1 << 32) | u64::from(isn)
}

/// The 64-bit counter closest to `reference` whose low 32 bits are `wire`:
/// within 2^31 before or after it.
pub(crate) fn extend(wire: u32, reference: u64) -> u64 {
    let delta = i64::from(wire.wrapping_sub(reference as u32) as i32);
    reference.wrapping_add_signed(delta)
}

/// The wire form of a counter.
pub(crate) fn wire(seq: u64) -> u32 {
    seq as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_follows_wraparound() {
        let base = initial(u32::MAX - 10);
        assert_eq!(wire(base), u32::MAX - 10);
        // Forward across the wrap.
        assert_eq!(extend(5, base), base + 16);
        // Backward across the wrap.
        let after = base + 20;
        assert_eq!(extend(u32::MAX - 15, after), base - 5);
        // The largest distances either way.
        assert_eq!(
            extend(wire(base + (1 << 31) - 1), base),
            base + (1 << 31) - 1
        );
        assert_eq!(extend(wire(base - (1 << 31)), base), base - (1 << 31));
        // Near the start of the counter space nothing goes negative.
        let low = initial(0);
        assert_eq!(extend(u32::MAX, low), low - 1);
    }
}
