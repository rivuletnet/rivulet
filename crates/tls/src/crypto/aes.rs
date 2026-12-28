//! AES-GCM (both key sizes) and the bare AES block cipher, from BoringSSL.
use super::CryptoError;
use boring::aead::{AeadCtx, Algorithm};
use foreign_types::ForeignTypeRef;
use std::fmt;

/// Length of an AES-128-GCM key.
pub const AES_128_GCM_KEY_LEN: usize = 16;
/// Length of an AES-256-GCM key.
pub const AES_256_GCM_KEY_LEN: usize = 32;
/// Length of an AES-GCM nonce.
pub const AES_GCM_NONCE_LEN: usize = 12;
/// Length of an AES-GCM authentication tag.
pub const AES_GCM_TAG_LEN: usize = 16;
/// Length of an AES block.
pub const AES_BLOCK_LEN: usize = 16;

macro_rules! aes_gcm {
    ($name:ident, $algorithm:ident, $key_len:ident, $label:literal, $bad_key:literal) => {
        #[doc = concat!("An ", $label, " key ready for sealing and opening (BoringSSL's `EVP_AEAD`).")]
        pub struct $name(AeadCtx);

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($name)).finish_non_exhaustive()
            }
        }

        impl $name {
            #[doc = concat!("Prepares a key of [`", stringify!($key_len), "`] bytes.")]
            pub fn new(key: &[u8]) -> Result<Self, CryptoError> {
                if key.len() != $key_len {
                    return Err(CryptoError::Parameters($bad_key));
                }
                AeadCtx::new_default_tag(&Algorithm::$algorithm(), key)
                    .map(Self)
                    .map_err(|_| CryptoError::Parameters("AES-GCM key setup failed"))
            }

            /// Encrypts `data` in place and writes the tag into `tag`, which
            /// must be [`AES_GCM_TAG_LEN`] bytes. `aad` is authenticated but
            /// not encrypted.
            pub fn seal_in_place(
                &mut self,
                nonce: &[u8; AES_GCM_NONCE_LEN],
                data: &mut [u8],
                tag: &mut [u8],
                aad: &[u8],
            ) -> Result<(), CryptoError> {
                if tag.len() != AES_GCM_TAG_LEN {
                    return Err(CryptoError::Parameters("AES-GCM tag must be 16 bytes"));
                }
                self.0
                    .seal_in_place_mut(nonce, data, tag, aad)
                    .map(|_| ())
                    .map_err(|_| CryptoError::Parameters("AES-GCM seal failed"))
            }

            /// Encrypts `plaintext` into `out`, which must be exactly
            /// [`AES_GCM_TAG_LEN`] bytes longer: the ciphertext followed by
            /// the tag. `plaintext` and `out` must not overlap.
            pub fn seal_to(
                &mut self,
                nonce: &[u8; AES_GCM_NONCE_LEN],
                plaintext: &[u8],
                aad: &[u8],
                out: &mut [u8],
            ) -> Result<(), CryptoError> {
                if out.len() != plaintext.len() + AES_GCM_TAG_LEN {
                    return Err(CryptoError::Parameters("AES-GCM output length mismatch"));
                }
                let mut written = 0;
                // SAFETY: every pointer is valid for the length passed with
                // it, `out` is exclusively borrowed and cannot overlap the
                // shared `plaintext`, and the context outlives the call.
                let ok = unsafe {
                    boring_sys::EVP_AEAD_CTX_seal(
                        self.0.as_ptr(),
                        out.as_mut_ptr(),
                        &mut written,
                        out.len(),
                        nonce.as_ptr(),
                        nonce.len(),
                        plaintext.as_ptr(),
                        plaintext.len(),
                        aad.as_ptr(),
                        aad.len(),
                    )
                };
                if ok != 1 || written != out.len() {
                    return Err(CryptoError::Parameters("AES-GCM seal failed"));
                }
                Ok(())
            }

            /// Verifies and decrypts `sealed` (ciphertext followed by the
            /// tag) into `out`, which must be exactly [`AES_GCM_TAG_LEN`]
            /// bytes shorter. On failure `out` is left unspecified and must
            /// not be used.
            pub fn open_to(
                &mut self,
                nonce: &[u8; AES_GCM_NONCE_LEN],
                sealed: &[u8],
                aad: &[u8],
                out: &mut [u8],
            ) -> Result<(), CryptoError> {
                if sealed.len() != out.len() + AES_GCM_TAG_LEN {
                    return Err(CryptoError::Authentication);
                }
                let mut written = 0;
                // SAFETY: as in `seal_to`; `out` cannot overlap the shared
                // `sealed`.
                let ok = unsafe {
                    boring_sys::EVP_AEAD_CTX_open(
                        self.0.as_ptr(),
                        out.as_mut_ptr(),
                        &mut written,
                        out.len(),
                        nonce.as_ptr(),
                        nonce.len(),
                        sealed.as_ptr(),
                        sealed.len(),
                        aad.as_ptr(),
                        aad.len(),
                    )
                };
                if ok != 1 || written != out.len() {
                    // Drop the queued BoringSSL errors so they do not leak
                    // into later calls.
                    drop(boring::error::ErrorStack::get());
                    return Err(CryptoError::Authentication);
                }
                Ok(())
            }

            /// Verifies `tag` over `data` and `aad`, then decrypts `data` in
            /// place. On failure `data` is left unspecified and must not be
            /// used.
            pub fn open_in_place(
                &mut self,
                nonce: &[u8; AES_GCM_NONCE_LEN],
                data: &mut [u8],
                tag: &[u8],
                aad: &[u8],
            ) -> Result<(), CryptoError> {
                if tag.len() != AES_GCM_TAG_LEN {
                    return Err(CryptoError::Authentication);
                }
                self.0
                    .open_in_place_mut(nonce, data, tag, aad)
                    .map_err(|_| CryptoError::Authentication)
            }
        }
    };
}

aes_gcm!(
    Aes128Gcm,
    aes_128_gcm,
    AES_128_GCM_KEY_LEN,
    "AES-128-GCM",
    "AES-128-GCM key must be 16 bytes"
);
aes_gcm!(
    Aes256Gcm,
    aes_256_gcm,
    AES_256_GCM_KEY_LEN,
    "AES-256-GCM",
    "AES-256-GCM key must be 32 bytes"
);

/// The AES block cipher with a 128- or 256-bit key, one block at a time
/// (ECB on a single block), for protocols that encrypt a fixed 16-byte
/// header with it.
pub struct AesBlock {
    encrypt: boring_sys::AES_KEY,
    decrypt: boring_sys::AES_KEY,
}

impl fmt::Debug for AesBlock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AesBlock").finish_non_exhaustive()
    }
}

impl AesBlock {
    /// Prepares a key of 16 or 32 bytes.
    pub fn new(key: &[u8]) -> Result<Self, CryptoError> {
        if key.len() != 16 && key.len() != 32 {
            return Err(CryptoError::Parameters("AES key must be 16 or 32 bytes"));
        }
        let bits = (key.len() * 8) as u32;
        // SAFETY: AES_KEY is a plain C struct for which all-zero is a valid
        // value; AES_set_*_key reads `bits / 8` bytes from `key`, which holds
        // exactly that many, and fully initializes the schedule.
        unsafe {
            let mut encrypt: boring_sys::AES_KEY = std::mem::zeroed();
            let mut decrypt: boring_sys::AES_KEY = std::mem::zeroed();
            if boring_sys::AES_set_encrypt_key(key.as_ptr(), bits, &mut encrypt) != 0
                || boring_sys::AES_set_decrypt_key(key.as_ptr(), bits, &mut decrypt) != 0
            {
                return Err(CryptoError::Parameters("AES key setup failed"));
            }
            Ok(Self { encrypt, decrypt })
        }
    }

    /// Encrypts one block in place.
    pub fn encrypt_block(&self, block: &mut [u8; AES_BLOCK_LEN]) {
        let ptr = block.as_mut_ptr();
        // SAFETY: `block` holds one AES block; BoringSSL allows the input and
        // output to be the same buffer, and the schedule was initialized.
        unsafe { boring_sys::AES_encrypt(ptr, ptr, &self.encrypt) }
    }

    /// Decrypts one block in place.
    pub fn decrypt_block(&self, block: &mut [u8; AES_BLOCK_LEN]) {
        let ptr = block.as_mut_ptr();
        // SAFETY: as in `encrypt_block`.
        unsafe { boring_sys::AES_decrypt(ptr, ptr, &self.decrypt) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn aes_128_gcm_round_trip_and_known_answer() {
        // NIST GCM test case 2 (zero key, zero nonce, one zero block).
        let mut key = Aes128Gcm::new(&[0; 16]).unwrap();
        let mut data = [0u8; 16];
        let mut tag = [0u8; 16];
        key.seal_in_place(&[0; 12], &mut data, &mut tag, &[])
            .unwrap();
        assert_eq!(hex(&data), "0388dace60b6a392f328c2b971b2fe78");
        assert_eq!(hex(&tag), "ab6e47d42cec13bdf53a67b21257bddf");
        key.open_in_place(&[0; 12], &mut data, &tag, &[]).unwrap();
        assert_eq!(data, [0; 16]);
        let mut sealed = *b"payload";
        let mut tag = [0u8; 16];
        key.seal_in_place(&[1; 12], &mut sealed, &mut tag, b"aad")
            .unwrap();
        let mut copy = sealed;
        assert_eq!(
            key.open_in_place(&[1; 12], &mut copy, &tag, b"other"),
            Err(CryptoError::Authentication)
        );
        key.open_in_place(&[1; 12], &mut sealed, &tag, b"aad")
            .unwrap();
        assert_eq!(&sealed, b"payload");
        assert!(Aes128Gcm::new(&[0; 15]).is_err());
        let mut out = [0u8; 23];
        key.seal_to(&[2; 12], b"seven!!", b"x", &mut out).unwrap();
        let mut back = [0u8; 7];
        key.open_to(&[2; 12], &out, b"x", &mut back).unwrap();
        assert_eq!(&back, b"seven!!");
        out[3] ^= 1;
        assert!(key.open_to(&[2; 12], &out, b"x", &mut back).is_err());
        let mut inplace = *b"seven!!";
        let mut tag = [0u8; 16];
        key.seal_in_place(&[2; 12], &mut inplace, &mut tag, b"x")
            .unwrap();
        out[3] ^= 1;
        assert_eq!((&out[..7], &out[7..]), (&inplace[..], &tag[..]));
    }

    #[test]
    fn aes_256_gcm_known_answer() {
        // NIST GCM test case 14 (zero 256-bit key, zero nonce, one zero block).
        let mut key = Aes256Gcm::new(&[0; 32]).unwrap();
        let mut data = [0u8; 16];
        let mut tag = [0u8; 16];
        key.seal_in_place(&[0; 12], &mut data, &mut tag, &[])
            .unwrap();
        assert_eq!(hex(&data), "cea7403d4d606b6e074ec5d3baf39d18");
        assert_eq!(hex(&tag), "d0d1c8a799996bf0265b98b5d48ab919");
        key.open_in_place(&[0; 12], &mut data, &tag, &[]).unwrap();
        assert_eq!(data, [0; 16]);
        assert!(Aes256Gcm::new(&[0; 16]).is_err());
        let mut out = [0u8; 19];
        key.seal_to(&[3; 12], b"abc", b"", &mut out).unwrap();
        let mut back = [0u8; 3];
        key.open_to(&[3; 12], &out, b"", &mut back).unwrap();
        assert_eq!(&back, b"abc");
    }

    #[test]
    fn aes_block_fips197_vectors() {
        // FIPS-197 appendix C.1 and C.3.
        let plain: [u8; 16] = unhex("00112233445566778899aabbccddeeff")
            .try_into()
            .unwrap();
        for (key, cipher) in [
            (
                "000102030405060708090a0b0c0d0e0f",
                "69c4e0d86a7b0430d8cdb78070b4c55a",
            ),
            (
                "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f",
                "8ea2b7ca516745bfeafc49904b496089",
            ),
        ] {
            let aes = AesBlock::new(&unhex(key)).unwrap();
            let mut block = plain;
            aes.encrypt_block(&mut block);
            assert_eq!(hex(&block), cipher);
            aes.decrypt_block(&mut block);
            assert_eq!(block, plain);
        }
        assert!(AesBlock::new(&[0; 24]).is_err());
    }
}
