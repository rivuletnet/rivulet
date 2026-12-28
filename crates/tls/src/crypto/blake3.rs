//! BLAKE3 hashing and key derivation. BoringSSL has no BLAKE3, so these wrap
//! the official `blake3` crate.

/// Length of a BLAKE3 digest and of a [`blake3_derive_key`] output that
/// does not ask for another length.
pub const BLAKE3_LEN: usize = 32;

/// The BLAKE3 digest of the concatenation of `parts`.
pub fn blake3_hash(parts: &[&[u8]]) -> [u8; BLAKE3_LEN] {
    let mut hasher = blake3::Hasher::new();
    for part in parts {
        hasher.update(part);
    }
    *hasher.finalize().as_bytes()
}

/// BLAKE3 in key derivation mode: derives `out.len()` bytes (any length,
/// through the extendable output) from the concatenation of `material`
/// under the hard-coded, application-specific `context` string.
pub fn blake3_derive_key(context: &str, material: &[&[u8]], out: &mut [u8]) {
    let mut hasher = blake3::Hasher::new_derive_key(context);
    for part in material {
        hasher.update(part);
    }
    hasher.finalize_xof().fill(out);
}

// The reference implementation provides the DERIVE_KEY_CONTEXT operation
// over bytes. Keep the keyed part in the same optimized library as above.
#[allow(
    dead_code,
    clippy::chunks_exact_to_as_chunks,
    clippy::explicit_counter_loop
)]
#[path = "../../../../third_party/blake3-reference/reference_impl.rs"]
mod reference;

/// Derives a key for a protocol that mandates a non-UTF-8 BLAKE3 context.
/// Use [`blake3_derive_key`] for protocols with a fixed string instead.
pub fn blake3_derive_binary(context: &[u8], material: &[u8]) -> [u8; BLAKE3_LEN] {
    use blake3::hazmat::HasherExt;
    let key = reference::hash_derive_key_context(context);
    *blake3::Hasher::new_from_context_key(&key)
        .update(material)
        .finalize()
        .as_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    // The official test vectors (`test_vectors.json` in the BLAKE3
    // repository): the input of length n is the bytes 0, 1, ..., 250, 0, ...
    // repeated, and derive_key uses the context string below.
    const CONTEXT: &str = "BLAKE3 2019-12-27 16:29:52 test vectors context";

    fn input(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    #[test]
    fn binary_context_matches_the_library_across_chunk_boundaries() {
        for len in [16, 32, 64, 1024, 1120, 1216, 2049] {
            let context = "a".repeat(len);
            assert_eq!(
                blake3_derive_binary(context.as_bytes(), b"material"),
                blake3::derive_key(&context, b"material")
            );
        }
    }

    #[test]
    fn official_vectors() {
        assert_eq!(
            hex(&blake3_hash(&[])),
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
        );
        let one = input(1);
        assert_eq!(
            hex(&blake3_hash(&[&one])),
            "2d3adedff11b61f14c886e35afa036736dcd87a74d27b5c1510225d0f592e213"
        );
        let mut out = [0; 32];
        blake3_derive_key(CONTEXT, &[], &mut out);
        assert_eq!(
            hex(&out),
            "2cc39783c223154fea8dfb7c1b1660f2ac2dcbd1c1de8277b0b0dd39b7e50d7d"
        );
        let long = input(1024);
        let (a, b) = long.split_at(300);
        blake3_derive_key(CONTEXT, &[a, b], &mut out);
        assert_eq!(
            hex(&out),
            "7356cd7720d5b66b6d0697eb3177d9f8d73a4a5c5e968896eb6a689684302706"
        );
        // Shorter outputs are prefixes of the extendable output.
        let mut short = [0; 16];
        blake3_derive_key(CONTEXT, &[&long], &mut short);
        assert_eq!(short, out[..16]);
        assert_eq!(blake3_hash(&[a, b]), blake3_hash(&[&long]));
    }
}
