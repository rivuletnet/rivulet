//! Every checksum kernel and the piecewise accumulator against the textbook
//! definition, plus incremental updates against recomputation.
use proptest::prelude::*;
use rivulet_netstack::checksum::{self, Checksum, Kernel};

/// RFC 1071 straight from the definition, in network byte order.
fn reference(data: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    for pair in data.chunks(2) {
        let word = u16::from_be_bytes([pair[0], *pair.get(1).unwrap_or(&0)]);
        sum += u32::from(word);
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]
    #[test]
    fn kernels_match_reference(data in prop::collection::vec(any::<u8>(), 0..3000), offset in 0usize..16) {
        let data = &data[offset.min(data.len())..];
        let want = reference(data);
        for kernel in Kernel::available() {
            prop_assert_eq!(kernel.checksum(data), want, "{:?} len {}", kernel, data.len());
        }
        prop_assert_eq!(checksum::checksum(data), want);
    }

    #[test]
    fn pieces_match_contiguous(data in prop::collection::vec(any::<u8>(), 0..2000), cuts in prop::collection::vec(any::<usize>(), 0..6)) {
        let mut cuts: Vec<usize> = cuts.into_iter().map(|c| c % (data.len() + 1)).collect();
        cuts.sort_unstable();
        let mut sum = Checksum::new();
        let mut halves = (Checksum::new(), Checksum::new());
        let mut at = 0;
        for (i, &cut) in cuts.iter().chain(std::iter::once(&data.len())).enumerate() {
            sum.add(&data[at..cut]);
            if i < cuts.len() / 2 { halves.0.add(&data[at..cut]) } else { halves.1.add(&data[at..cut]) }
            at = cut;
        }
        prop_assert_eq!(sum.finish(), reference(&data));
        halves.0.combine(halves.1);
        prop_assert_eq!(halves.0.finish(), reference(&data));
    }

    #[test]
    fn incremental_update_matches_recompute(
        mut data in prop::collection::vec(any::<u8>(), 2..200),
        field in any::<usize>(),
        new in prop::collection::vec(any::<u8>(), 16),
        width in prop::sample::select(vec![2usize, 4, 16]),
    ) {
        let width = width.min(data.len() & !1);
        let at = (field % (data.len() / 2 - width / 2 + 1)) * 2;
        let before = reference(&data);
        let old = data[at..at + width].to_vec();
        data[at..at + width].copy_from_slice(&new[..width]);
        let after = reference(&data);
        let updated = checksum::update(before, &old, &new[..width]);
        // One's complement has two zeros; both encode the same sum.
        prop_assert!(updated == after || (updated ^ after == 0xffff && (updated == 0 || after == 0)),
            "updated {updated:04x} recomputed {after:04x}");
        if width == 2 {
            let o = u16::from_be_bytes([old[0], old[1]]);
            let n = u16::from_be_bytes([new[0], new[1]]);
            let u16_updated = checksum::update_u16(before, o, n);
            prop_assert!(u16_updated == after || (u16_updated ^ after == 0xffff && (u16_updated == 0 || after == 0)));
        }
    }
}

#[test]
fn long_and_aligned_inputs() {
    eprintln!("checksum kernels on this CPU: {:?}", Kernel::available());
    // Sizes around every kernel's block and tail boundaries, including the
    // largest IP packet.
    let data: Vec<u8> = (0..70_000u32)
        .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
        .collect();
    for len in (0..300).chain([1499, 1500, 1501, 4064, 9000, 65_535, 70_000]) {
        for offset in [0, 1, 3] {
            let slice = &data[offset.min(data.len() - len.min(data.len()))..]
                [..len.min(data.len() - offset)];
            let want = reference(slice);
            for kernel in Kernel::available() {
                assert_eq!(
                    kernel.checksum(slice),
                    want,
                    "{kernel:?} len {len} offset {offset}"
                );
            }
        }
    }
    // All-ones input maximizes carries.
    let ones = vec![0xff; 65_535];
    for kernel in Kernel::available() {
        assert_eq!(kernel.checksum(&ones), reference(&ones));
    }
}
