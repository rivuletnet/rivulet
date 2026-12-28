//! ChaCha20-Poly1305 (RFC 8439) and XChaCha20-Poly1305 from BoringSSL.
use super::CryptoError;
use boring::aead::{AeadCtx, Algorithm};
use std::fmt;

/// Length of a ChaCha20-Poly1305 or XChaCha20-Poly1305 key.
pub const CHACHA20_POLY1305_KEY_LEN: usize = 32;
/// Length of a ChaCha20-Poly1305 nonce.
pub const CHACHA20_POLY1305_NONCE_LEN: usize = 12;
/// Length of an XChaCha20-Poly1305 nonce.
pub const XCHACHA20_POLY1305_NONCE_LEN: usize = 24;
/// Length of a Poly1305 authentication tag.
pub const POLY1305_TAG_LEN: usize = 16;

macro_rules! chacha_aead {
    ($name:ident, $algorithm:ident, $nonce:ident, $label:literal) => {
        #[doc = concat!("A ", $label, " key ready for sealing and opening (BoringSSL's `EVP_AEAD`).")]
        pub struct $name(AeadCtx);

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($name)).finish_non_exhaustive()
            }
        }

        impl $name {
            /// Prepares a key of [`CHACHA20_POLY1305_KEY_LEN`] bytes.
            pub fn new(key: &[u8; CHACHA20_POLY1305_KEY_LEN]) -> Self {
                Self(
                    AeadCtx::new_default_tag(&Algorithm::$algorithm(), key)
                        .expect("a 32-byte key is valid"),
                )
            }

            /// Encrypts `data` in place and returns the tag. `aad` is
            /// authenticated but not encrypted.
            pub fn seal_in_place(
                &mut self,
                nonce: &[u8; $nonce],
                data: &mut [u8],
                aad: &[u8],
            ) -> [u8; POLY1305_TAG_LEN] {
                let mut tag = [0; POLY1305_TAG_LEN];
                self.0
                    .seal_in_place_mut(nonce, data, &mut tag, aad)
                    .expect("sealing with a valid key and nonce does not fail");
                tag
            }

            /// Verifies `tag` over `data` and `aad`, then decrypts `data` in
            /// place. On failure `data` is left unspecified and must not be used.
            pub fn open_in_place(
                &mut self,
                nonce: &[u8; $nonce],
                data: &mut [u8],
                tag: &[u8; POLY1305_TAG_LEN],
                aad: &[u8],
            ) -> Result<(), CryptoError> {
                self.0
                    .open_in_place_mut(nonce, data, tag, aad)
                    .map_err(|_| CryptoError::Authentication)
            }
        }
    };
}

chacha_aead!(
    ChaCha20Poly1305,
    chacha20_poly1305,
    CHACHA20_POLY1305_NONCE_LEN,
    "ChaCha20-Poly1305"
);
chacha_aead!(
    XChaCha20Poly1305,
    xchacha20_poly1305,
    XCHACHA20_POLY1305_NONCE_LEN,
    "XChaCha20-Poly1305"
);

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(s: &str) -> Vec<u8> {
        let s: String = s.split_whitespace().collect();
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    const PLAINTEXT: &[u8] = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";

    #[test]
    fn rfc8439_section_2_8_2() {
        let key: [u8; 32] =
            unhex("808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f")
                .try_into()
                .unwrap();
        let nonce: [u8; 12] = unhex("070000004041424344454647").try_into().unwrap();
        let aad = unhex("50515253c0c1c2c3c4c5c6c7");
        let mut aead = ChaCha20Poly1305::new(&key);
        let mut data = PLAINTEXT.to_vec();
        let tag = aead.seal_in_place(&nonce, &mut data, &aad);
        assert_eq!(
            data,
            unhex(
                "d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d6
                 3dbea45e8ca9671282fafb69da92728b1a71de0a9e060b2905d6a5b67ecd3b36
                 92ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc
                 3ff4def08e4b7a9de576d26586cec64b6116"
            )
        );
        assert_eq!(tag.to_vec(), unhex("1ae10b594f09e26a7e902ecbd0600691"));
        let mut copy = data.clone();
        assert_eq!(
            aead.open_in_place(&nonce, &mut copy, &tag, b"other"),
            Err(CryptoError::Authentication)
        );
        aead.open_in_place(&nonce, &mut data, &tag, &aad).unwrap();
        assert_eq!(data, PLAINTEXT);
    }

    #[test]
    fn xchacha_draft_irtf_cfrg_xchacha_a_3_1() {
        let key: [u8; 32] =
            unhex("808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f")
                .try_into()
                .unwrap();
        let nonce: [u8; 24] = unhex("404142434445464748494a4b4c4d4e4f5051525354555657")
            .try_into()
            .unwrap();
        let aad = unhex("50515253c0c1c2c3c4c5c6c7");
        let mut aead = XChaCha20Poly1305::new(&key);
        let mut data = PLAINTEXT.to_vec();
        let tag = aead.seal_in_place(&nonce, &mut data, &aad);
        assert_eq!(
            data,
            unhex(
                "bd6d179d3e83d43b9576579493c0e939572a1700252bfaccbed2902c21396cbb
                 731c7f1b0b4aa6440bf3a82f4eda7e39ae64c6708c54c216cb96b72e1213b452
                 2f8c9ba40db5d945b11b69b982c1bb9e3f3fac2bc369488f76b2383565d3fff9
                 21f9664c97637da9768812f615c68b13b52e"
            )
        );
        assert_eq!(tag.to_vec(), unhex("c0875924c1c7987947deafd8780acf49"));
        aead.open_in_place(&nonce, &mut data, &tag, &aad).unwrap();
        assert_eq!(data, PLAINTEXT);
    }
}
