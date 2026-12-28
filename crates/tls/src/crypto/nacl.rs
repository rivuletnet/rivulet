//! NaCl's `crypto_box`: X25519, HSalsa20 and XSalsa20-Poly1305.
//!
//! The key agreement is BoringSSL's X25519; HSalsa20 and XSalsa20-Poly1305,
//! which BoringSSL lacks, come from RustCrypto's `salsa20` and
//! `crypto_secretbox` crates.
use super::{CryptoError, x25519};
use crypto_secretbox::{
    XSalsa20Poly1305,
    aead::{AeadInPlace, KeyInit, generic_array::GenericArray},
};
use salsa20::cipher::consts::U10;
use std::fmt;

/// Length of a nacl box nonce.
pub const NACL_BOX_NONCE_LEN: usize = 24;
/// Bytes a sealed box adds to the plaintext: the Poly1305 tag, which comes
/// first.
pub const NACL_BOX_OVERHEAD: usize = 16;

/// A nacl box between one private and one public X25519 key, with the shared
/// key precomputed (`crypto_box_beforenm`). Both directions use the same key.
pub struct NaclBox(XSalsa20Poly1305);

impl fmt::Debug for NaclBox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NaclBox").finish_non_exhaustive()
    }
}

impl NaclBox {
    /// Precomputes the key shared by `private` and the peer's `public` key.
    /// Fails for a peer key of small order.
    pub fn new(private: &[u8; 32], public: &[u8; 32]) -> Result<Self, CryptoError> {
        let shared = x25519(private, public)?;
        let key =
            salsa20::hsalsa::<U10>(GenericArray::from_slice(&shared), &GenericArray::default());
        Ok(Self(XSalsa20Poly1305::new(&key)))
    }

    /// Seals `plaintext`: the 16-byte tag followed by the ciphertext.
    pub fn seal(&self, nonce: &[u8; NACL_BOX_NONCE_LEN], plaintext: &[u8]) -> Vec<u8> {
        let mut out = vec![0; NACL_BOX_OVERHEAD + plaintext.len()];
        out[NACL_BOX_OVERHEAD..].copy_from_slice(plaintext);
        let tag = self
            .0
            .encrypt_in_place_detached(
                GenericArray::from_slice(nonce),
                &[],
                &mut out[NACL_BOX_OVERHEAD..],
            )
            .expect("sealing does not fail for in-memory buffers");
        out[..NACL_BOX_OVERHEAD].copy_from_slice(&tag);
        out
    }

    /// Verifies and opens a box made by [`NaclBox::seal`].
    pub fn open(
        &self,
        nonce: &[u8; NACL_BOX_NONCE_LEN],
        sealed: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        let (tag, ciphertext) = sealed
            .split_at_checked(NACL_BOX_OVERHEAD)
            .ok_or(CryptoError::Authentication)?;
        let mut out = ciphertext.to_vec();
        self.0
            .decrypt_in_place_detached(
                GenericArray::from_slice(nonce),
                &[],
                &mut out,
                GenericArray::from_slice(tag),
            )
            .map_err(|_| CryptoError::Authentication)?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::x25519_public;

    fn unhex<const N: usize>(s: &str) -> [u8; N] {
        unhex_vec(s).try_into().unwrap()
    }
    fn unhex_vec(s: &str) -> Vec<u8> {
        let s: String = s.split_whitespace().collect();
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    // The `crypto_box` vector of PHP Sodium Compat (ISC,
    // https://github.com/paragonie/sodium_compat), as used by RustCrypto's
    // `crypto_box` tests.
    #[test]
    fn known_answer_and_both_directions() {
        let alice = unhex::<32>("68f208412d8dd5db9d0c6d18512e86f0ec75665ab841372d57b042b27ef89d4c");
        let bob = unhex::<32>("b581fb5ae182a16f603f39270d4e3b95bc008310b727a11dd4e784a0044d461b");
        let nonce = unhex::<24>("69696ee955b62b73cd62bda875fc73d68219e0036b7a0b37");
        let plaintext = unhex_vec(
            "be075fc53c81f2d5cf141316ebeb0c7b5228c52a4c62cbd44b66849b64244ffce5ecbaaf33bd751a1ac728d45e6c6129
             6cdc3c01233561f41db66cce314adb310e3be8250c46f06dceea3a7fa1348057e2f6556ad6b1318a024a838f21af1fde
             048977eb48f59ffd4924ca1c60902e52f0a089bc76897040e082f937763848645e0705",
        );
        let sealed = unhex_vec(
            "c03f27d188ef650cd12936913137bb17ed4c98c2648939e2e1d2e855470a7b8c632cabfd5ab3b3c2d313dc8c9ecf5da1
             73e1f9c318cdef1dced6d2519e695085e6b5c401a2bd5331442986c7076d412625497c4cb2fd94c6f103961033b2c930
             d7e82e0341f29d3879bd6ab9d881ea3a1f365d634e653c6e171aac7fc1e76934d23be6f04a54010808dbf0f9bd30f63b
             68d026",
        );
        let alice_box = NaclBox::new(&alice, &x25519_public(&bob)).unwrap();
        assert_eq!(alice_box.seal(&nonce, &plaintext), sealed);
        let bob_box = NaclBox::new(&bob, &x25519_public(&alice)).unwrap();
        assert_eq!(bob_box.open(&nonce, &sealed).unwrap(), plaintext);
        let mut tampered = sealed.clone();
        tampered[20] ^= 1;
        assert_eq!(
            bob_box.open(&nonce, &tampered),
            Err(CryptoError::Authentication)
        );
        assert_eq!(
            bob_box.open(&nonce, &sealed[..15]),
            Err(CryptoError::Authentication)
        );
        assert!(NaclBox::new(&alice, &[0; 32]).is_err());
    }
}
