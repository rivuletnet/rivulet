//! BLAKE2s (RFC 7693) and the HMAC and HKDF built on it, as Noise and
//! WireGuard use them. BoringSSL has only BLAKE2b, so these wrap RustCrypto's
//! `blake2`, `hmac` and `hkdf` crates.
use super::CryptoError;
use blake2::{
    Blake2s256, Blake2sMac,
    digest::{Digest, FixedOutput, Mac, Update, consts::U16},
};
use hkdf::SimpleHkdf;
use hmac::{KeyInit, SimpleHmac};

/// Length of a BLAKE2s-256 digest, an HMAC-BLAKE2s tag and each HKDF output.
pub const BLAKE2S_LEN: usize = 32;
/// Length of a [`blake2s_mac128`] tag.
pub const BLAKE2S_MAC128_LEN: usize = 16;

/// The unkeyed BLAKE2s-256 digest of the concatenation of `parts`.
pub fn blake2s256(parts: &[&[u8]]) -> [u8; BLAKE2S_LEN] {
    let mut hash = Blake2s256::new();
    for part in parts {
        Digest::update(&mut hash, part);
    }
    hash.finalize().into()
}

/// Keyed BLAKE2s with a 16-byte output (BLAKE2s's own keyed mode, not HMAC)
/// over the concatenation of `parts`, as WireGuard's `mac1` and `mac2` use.
/// The key holds 1–32 bytes.
pub fn blake2s_mac128(key: &[u8], parts: &[&[u8]]) -> Result<[u8; 16], CryptoError> {
    const INVALID: CryptoError = CryptoError::Parameters("BLAKE2s key must hold 1–32 bytes");
    // The crate asserts the upper bound instead of returning an error.
    if key.is_empty() || key.len() > 32 {
        return Err(INVALID);
    }
    let mut mac =
        Blake2sMac::<U16>::new_with_salt_and_personal(Some(key), &[], &[]).map_err(|_| INVALID)?;
    for part in parts {
        Update::update(&mut mac, part);
    }
    Ok(mac.finalize_fixed().into())
}

/// HMAC-BLAKE2s (RFC 2104) of the concatenation of `parts`.
pub fn hmac_blake2s(key: &[u8], parts: &[&[u8]]) -> [u8; BLAKE2S_LEN] {
    let mut mac = <SimpleHmac<Blake2s256> as KeyInit>::new_from_slice(key)
        .expect("HMAC accepts keys of any length");
    for part in parts {
        Mac::update(&mut mac, part);
    }
    mac.finalize().into_bytes().into()
}

/// The HKDF of the Noise framework over HMAC-BLAKE2s: `N` outputs (1 to 3)
/// derived from `chaining_key` and `input`. This is RFC 5869 HKDF with the
/// chaining key as salt and empty info.
pub fn hkdf_blake2s<const N: usize>(
    chaining_key: &[u8; BLAKE2S_LEN],
    input: &[u8],
) -> [[u8; BLAKE2S_LEN]; N] {
    const { assert!(N >= 1 && N <= 3, "Noise's HKDF yields 1 to 3 outputs") };
    let mut out = [[0; BLAKE2S_LEN]; N];
    SimpleHkdf::<Blake2s256>::new(Some(chaining_key), input)
        .expand(&[], out.as_flattened_mut())
        .expect("at most 3 outputs fit HKDF's limit");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    // Expected values come from RFC 7693 appendix B and from Python's
    // `hashlib` (the BLAKE2 reference implementation) with `hmac`.
    #[test]
    fn blake2s_known_answers() {
        assert_eq!(
            hex(&blake2s256(&[])),
            "69217a3079908094e11121d042354a7c1f55b6482ca1a51e1b250dfd1ed0eef9"
        );
        assert_eq!(
            hex(&blake2s256(&[b"a", b"bc"])),
            "508c5e8c327c14e2e1a72ba34eeb452f37458b209ed63a294d999b4c86675982"
        );
        let key: Vec<u8> = (0..32).collect();
        assert_eq!(
            hex(&blake2s_mac128(&key, &[b"The quick ", b"brown fox"]).unwrap()),
            "620aec2189126dfadcb054f2c489ea77"
        );
        assert_eq!(
            hex(&blake2s_mac128(&key[..16], &[b"cookie data"]).unwrap()),
            "92dc654ae65b20e7052f7570398b328f"
        );
        assert!(blake2s_mac128(&[], &[]).is_err());
        assert!(blake2s_mac128(&[0; 33], &[]).is_err());
    }

    #[test]
    fn hmac_and_hkdf_known_answers() {
        assert_eq!(
            hex(&hmac_blake2s(
                b"key",
                &[b"The quick brown fox ", b"jumps over the lazy dog"]
            )),
            "f93215bb90d4af4c3061cd932fb169fb8bb8a91d0b4022baea1271e1323cd9a0"
        );
        let ck: [u8; 32] = core::array::from_fn(|i| i as u8);
        let [a, b, c] = hkdf_blake2s::<3>(&ck, b"input key material");
        assert_eq!(
            hex(&a),
            "93e2a65883e34ac95485f5d0aa4b09163a4e944dab8cf9406d3a138e362851c6"
        );
        assert_eq!(
            hex(&b),
            "dd6fae42afdb2a41170f44dc5b885ec4cfd17c8dd324d38b390c548630dd0a83"
        );
        assert_eq!(
            hex(&c),
            "4125e0adfa9b7e736615e99dde6f3f0b64b949d8b480e82cab2e685dc286e45d"
        );
        assert_eq!(hkdf_blake2s::<1>(&ck, b"input key material"), [a]);
    }
}
