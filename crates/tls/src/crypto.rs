//! Cryptographic primitives for protocols that are not TLS: AEAD sealing,
//! block ciphers, hashing, key agreement, key derivation and randomness.
//!
//! Everything goes through BoringSSL except what BoringSSL does not provide:
//! Argon2id wraps RustCrypto's `argon2` crate, BLAKE2s (with its HMAC and
//! HKDF) and the HSalsa20 and XSalsa20-Poly1305 halves of nacl box wrap
//! RustCrypto's `blake2`, `hmac`, `hkdf`, `salsa20` and `crypto_secretbox`
//! crates, BLAKE3 wraps the official `blake3` crate, and SHAKE128 uses
//! RustCrypto's `shake` crate. Protocol crates use only this module for
//! cryptography.
mod aes;
mod blake2s;
mod blake3;
mod chacha;
mod mlkem;
mod nacl;
mod shake;
mod x25519;

pub use aes::{
    AES_128_GCM_KEY_LEN, AES_256_GCM_KEY_LEN, AES_BLOCK_LEN, AES_GCM_NONCE_LEN, AES_GCM_TAG_LEN,
    Aes128Gcm, Aes256Gcm, AesBlock,
};
pub use blake2s::{
    BLAKE2S_LEN, BLAKE2S_MAC128_LEN, blake2s_mac128, blake2s256, hkdf_blake2s, hmac_blake2s,
};
pub use blake3::{BLAKE3_LEN, blake3_derive_binary, blake3_derive_key, blake3_hash};
pub use chacha::{
    CHACHA20_POLY1305_KEY_LEN, CHACHA20_POLY1305_NONCE_LEN, ChaCha20Poly1305, POLY1305_TAG_LEN,
    XCHACHA20_POLY1305_NONCE_LEN, XChaCha20Poly1305,
};
pub use mlkem::{
    MLKEM768_CIPHERTEXT_LEN, MLKEM768_PUBLIC_LEN, MLKEM768_SHARED_LEN, MlKem768,
    mlkem768_encapsulate,
};
pub use nacl::{NACL_BOX_NONCE_LEN, NACL_BOX_OVERHEAD, NaclBox};
pub use shake::Shake128;
pub use x25519::{X25519_LEN, x25519, x25519_keypair, x25519_public};

/// A primitive was used with invalid parameters or failed internally.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CryptoError {
    /// A key, nonce or output length does not match the algorithm, or a
    /// parameter is out of range.
    #[error("invalid cryptographic parameters: {0}")]
    Parameters(&'static str),
    /// Authentication failed while opening a sealed message.
    #[error("message authentication failed")]
    Authentication,
}

/// Fills `buf` from BoringSSL's CSPRNG.
pub fn random(buf: &mut [u8]) {
    boring::rand::rand_bytes(buf).expect("BoringSSL's RNG does not fail");
}

/// A uniformly random 64-bit value from [`random`].
pub fn random_u64() -> u64 {
    let mut bytes = [0; 8];
    random(&mut bytes);
    u64::from_le_bytes(bytes)
}

/// Verifies the exact message bytes against a raw Ed25519 public key.
pub fn ed25519_verify(key: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool {
    // SAFETY: the slices cover the message length and the two fixed sizes
    // required by ED25519_verify. BoringSSL keeps no pointers.
    unsafe {
        boring_sys::ED25519_verify(
            message.as_ptr(),
            message.len(),
            signature.as_ptr(),
            key.as_ptr(),
        ) == 1
    }
}

/// Length of an HMAC-SHA256 tag.
pub const HMAC_SHA256_LEN: usize = 32;

/// HMAC-SHA256 (RFC 2104) of `data` under `key`.
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; HMAC_SHA256_LEN] {
    boring::hash::hmac_sha256(key, data).expect("HMAC in memory does not fail")
}

/// Length of a BLAKE2b-256 digest.
pub const BLAKE2B256_LEN: usize = 32;

/// The unkeyed BLAKE2b-256 digest of the concatenation of `parts`.
pub fn blake2b256(parts: &[&[u8]]) -> [u8; BLAKE2B256_LEN] {
    let mut out = [0; BLAKE2B256_LEN];
    // SAFETY: an all-zero BLAKE2B_CTX is a valid value of a plain C struct;
    // BLAKE2B256_Init initializes it before use. Each data pointer is valid for
    // its length, and `out` holds BLAKE2B256_DIGEST_LENGTH bytes.
    unsafe {
        let mut ctx: boring_sys::BLAKE2B_CTX = std::mem::zeroed();
        boring_sys::BLAKE2B256_Init(&mut ctx);
        for part in parts {
            boring_sys::BLAKE2B256_Update(&mut ctx, part.as_ptr().cast(), part.len());
        }
        boring_sys::BLAKE2B256_Final(out.as_mut_ptr(), &mut ctx);
    }
    out
}

/// The BLAKE2b-256 digest for Hysteria2 Salamander, using RustCrypto.
pub fn salamander_hash(key: &[u8], salt: &[u8; 8]) -> [u8; BLAKE2B256_LEN] {
    use blake2::{
        Blake2b,
        digest::{Digest, consts::U32},
    };
    let mut hash = Blake2b::<U32>::new();
    hash.update(key);
    hash.update(salt);
    hash.finalize().into()
}

/// SHA-224 of a single input, used for Trojan credential derivation.
pub fn sha224(input: &[u8]) -> [u8; 28] {
    boring::sha::sha224(input)
}

/// Length of a SHA-256 digest.
pub const SHA256_LEN: usize = 32;

/// SHA-256 of data that comes in pieces.
pub use boring::sha::Sha256;

/// The SHA-256 digest of the concatenation of `parts`.
pub fn sha256(parts: &[&[u8]]) -> [u8; SHA256_LEN] {
    let mut hasher = boring::sha::Sha256::new();
    for part in parts {
        hasher.update(part);
    }
    hasher.finish()
}

/// Length of an MD5 digest.
pub const MD5_LEN: usize = 16;

/// The MD5 digest of the concatenation of `parts`. MD5 is broken as a hash;
/// this exists only for legacy key derivations that are specified with it,
/// such as OpenSSL's `EVP_BytesToKey`.
pub fn md5(parts: &[&[u8]]) -> [u8; MD5_LEN] {
    let mut hasher =
        boring::hash::Hasher::new(boring::hash::MessageDigest::md5()).expect("BoringSSL has MD5");
    for part in parts {
        hasher
            .update(part)
            .expect("hashing in memory does not fail");
    }
    let digest = hasher.finish().expect("hashing in memory does not fail");
    digest[..].try_into().expect("an MD5 digest is 16 bytes")
}

/// Length of a SHA-1 digest.
pub const SHA1_LEN: usize = 20;

/// The SHA-1 digest of the concatenation of `parts`, for protocols that
/// specify it outside security (WebSocket's `Sec-WebSocket-Accept`).
pub fn sha1(parts: &[&[u8]]) -> [u8; SHA1_LEN] {
    let mut hasher = boring::hash::Hasher::new(boring::hash::MessageDigest::sha1())
        .expect("BoringSSL has SHA-1");
    for part in parts {
        hasher
            .update(part)
            .expect("hashing in memory does not fail");
    }
    let digest = hasher.finish().expect("hashing in memory does not fail");
    digest[..].try_into().expect("a SHA-1 digest is 20 bytes")
}

/// HKDF (RFC 5869) with SHA-1, extract and expand, filling `out` (at most
/// 255 × 20 bytes). For legacy protocols that specify it.
pub fn hkdf_sha1(
    salt: &[u8],
    secret: &[u8],
    info: &[u8],
    out: &mut [u8],
) -> Result<(), CryptoError> {
    // SAFETY: every pointer is valid for the length passed with it, `out` is
    // exclusively borrowed, and EVP_sha1 returns a static digest.
    let ok = unsafe {
        boring_sys::HKDF(
            out.as_mut_ptr(),
            out.len(),
            boring_sys::EVP_sha1(),
            secret.as_ptr(),
            secret.len(),
            salt.as_ptr(),
            salt.len(),
            info.as_ptr(),
            info.len(),
        )
    };
    if ok != 1 {
        drop(boring::error::ErrorStack::get());
        return Err(CryptoError::Parameters("HKDF output too long"));
    }
    Ok(())
}

/// Argon2id cost parameters (RFC 9106).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Argon2Params {
    /// Number of passes (t).
    pub time: u32,
    /// Memory in KiB (m); at least 8 per lane.
    pub memory_kib: u32,
    /// Degree of parallelism (p).
    pub lanes: u32,
}

/// Largest memory cost [`argon2id`] accepts, in KiB. [`argon2id_heap`]
/// takes larger costs from the heap.
pub const ARGON2_MAX_STACK_KIB: u32 = 64;

/// Argon2id, version 0x13, of `password` with `salt`, filling `out`.
///
/// Memory is taken from the stack, so `params.memory_kib` may not exceed
/// [`ARGON2_MAX_STACK_KIB`]; the lightweight parameters protocols use for
/// per-connection keys fit easily.
pub fn argon2id(
    password: &[u8],
    salt: &[u8],
    params: Argon2Params,
    out: &mut [u8],
) -> Result<(), CryptoError> {
    if params.memory_kib > ARGON2_MAX_STACK_KIB {
        return Err(CryptoError::Parameters("Argon2 memory cost too large"));
    }
    let mut memory = [argon2::Block::new(); ARGON2_MAX_STACK_KIB as usize];
    argon2id_keyed(password, salt, &[], &[], params, out, &mut memory)
}

/// [`argon2id`] with memory allocated on the heap for the call, so any cost
/// RFC 9106 allows can be used: password hashing takes tens of MiB.
/// Callers bound `params` themselves.
pub fn argon2id_heap(
    password: &[u8],
    salt: &[u8],
    params: Argon2Params,
    out: &mut [u8],
) -> Result<(), CryptoError> {
    let blocks = usize::try_from(params.memory_kib)
        .map_err(|_| CryptoError::Parameters("Argon2 memory cost too large"))?;
    let mut memory = vec![argon2::Block::new(); blocks];
    argon2id_keyed(password, salt, &[], &[], params, out, &mut memory)
}

/// Whether `a` and `b` are equal, taking the same time for every input of
/// the same length (BoringSSL's `CRYPTO_memcmp`). Different lengths are
/// unequal.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && boring::memcmp::eq(a, b)
}

// Argon2id with the optional secret and associated data of RFC 9106, so the
// RFC's test vector can check the whole path.
fn argon2id_keyed(
    password: &[u8],
    salt: &[u8],
    secret: &[u8],
    data: &[u8],
    params: Argon2Params,
    out: &mut [u8],
    memory: &mut [argon2::Block],
) -> Result<(), CryptoError> {
    use argon2::{Algorithm, Argon2, AssociatedData, ParamsBuilder, Version};
    let p = ParamsBuilder::new()
        .m_cost(params.memory_kib)
        .t_cost(params.time)
        .p_cost(params.lanes)
        .output_len(out.len())
        .data(
            AssociatedData::new(data)
                .map_err(|_| CryptoError::Parameters("Argon2 data too long"))?,
        )
        .build()
        .map_err(|_| CryptoError::Parameters("Argon2 parameters out of range"))?;
    let blocks = p.block_count();
    let memory = memory
        .get_mut(..blocks)
        .ok_or(CryptoError::Parameters("Argon2 memory cost too large"))?;
    let context = if secret.is_empty() {
        Argon2::new(Algorithm::Argon2id, Version::V0x13, p)
    } else {
        Argon2::new_with_secret(secret, Algorithm::Argon2id, Version::V0x13, p)
            .map_err(|_| CryptoError::Parameters("Argon2 secret too long"))?
    };
    context
        .hash_password_into_with_memory(password, salt, out, memory)
        .map_err(|_| CryptoError::Parameters("Argon2 input out of range"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn blake2b256_known_answers() {
        // RFC 7693 appendix A uses BLAKE2b-512; these are the published
        // BLAKE2b-256 digests of the empty string and "abc".
        assert_eq!(
            hex(&blake2b256(&[])),
            "0e5751c026e543b2e8ab2eb06099daa1d1e5df47778f7787faab45cdf12fe3a8"
        );
        assert_eq!(
            hex(&blake2b256(&[b"a", b"bc"])),
            "bddd813c634239723171ef3fee98579b94964e3bb1cb3e427262c8c068d52319"
        );
    }

    #[test]
    fn hmac_sha256_rfc4231() {
        // RFC 4231 test case 2.
        assert_eq!(
            hex(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn md5_sha1_and_hkdf_sha1_known_answers() {
        // FIPS 180-2 appendix B.1.
        assert_eq!(
            hex(&sha256(&[b"a", b"bc"])),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // RFC 1321 appendix A.5.
        assert_eq!(hex(&md5(&[])), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(
            hex(&md5(&[b"a", b"bc"])),
            "900150983cd24fb0d6963f7d28e17f72"
        );
        // FIPS 180-2 appendix A.1.
        assert_eq!(
            hex(&sha1(&[b"a", b"bc"])),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        // RFC 5869 appendix A.4 (test case 4: SHA-1).
        let ikm = [0x0b; 11];
        let salt: Vec<u8> = (0..=0x0c).collect();
        let info: Vec<u8> = (0xf0..=0xf9).collect();
        let mut okm = [0; 42];
        hkdf_sha1(&salt, &ikm, &info, &mut okm).unwrap();
        assert_eq!(
            hex(&okm),
            "085a01ea1b10f36933068b56efa5ad81a4f14b822f5b091568a9cdd4f155fda2c22e422478d305f3f896"
        );
        assert!(hkdf_sha1(&salt, &ikm, &info, &mut vec![0; 255 * 20 + 1]).is_err());
    }

    #[test]
    fn argon2id_rfc9106_vector() {
        // RFC 9106 section 5.3.
        let mut out = [0; 32];
        let params = Argon2Params {
            time: 3,
            memory_kib: 32,
            lanes: 4,
        };
        let mut memory = [argon2::Block::new(); 32];
        argon2id_keyed(
            &[1; 32],
            &[2; 16],
            &[3; 8],
            &[4; 12],
            params,
            &mut out,
            &mut memory,
        )
        .unwrap();
        assert_eq!(
            hex(&out),
            "0d640df58d78766c08c037a34a8b53c9d01ef0452d75b65eb52520e96b01e659"
        );
        let too_big = Argon2Params {
            memory_kib: ARGON2_MAX_STACK_KIB + 1,
            ..params
        };
        assert!(argon2id(b"p", &[0; 16], too_big, &mut out).is_err());
        assert!(argon2id(b"p", &[0; 4], params, &mut out).is_err());
    }

    #[test]
    fn argon2id_heap_reference_vector() {
        // The Argon2 reference implementation's test suite (argon2id, v=19,
        // m=256 KiB, t=2, p=1); the same result as the stack variant.
        let params = Argon2Params {
            time: 2,
            memory_kib: 256,
            lanes: 1,
        };
        let mut out = [0; 32];
        argon2id_heap(b"password", b"somesalt", params, &mut out).unwrap();
        assert_eq!(
            hex(&out),
            "9dfeb910e80bad0311fee20f9c0e2b12c17987b4cac90c2ef54d5b3021c68bfe"
        );
        let small = Argon2Params {
            memory_kib: 64,
            ..params
        };
        let mut stack = [0; 32];
        argon2id(b"password", b"somesalt", small, &mut stack).unwrap();
        argon2id_heap(b"password", b"somesalt", small, &mut out).unwrap();
        assert_eq!(stack, out);
        let invalid = Argon2Params { lanes: 0, ..params };
        assert!(argon2id_heap(b"p", &[0; 16], invalid, &mut out).is_err());
    }

    #[test]
    fn constant_time_comparison() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn random_fills() {
        let mut a = [0u8; 32];
        random(&mut a);
        assert_ne!(a, [0; 32]);
        assert_ne!(random_u64(), random_u64());
    }
}
