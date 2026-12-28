//! X25519 key agreement (RFC 7748) from BoringSSL.
use super::CryptoError;

/// Length of an X25519 private key, public key and shared secret.
pub const X25519_LEN: usize = 32;

/// A new random X25519 key pair: the private key and its public key.
pub fn x25519_keypair() -> ([u8; X25519_LEN], [u8; X25519_LEN]) {
    let mut private = [0; X25519_LEN];
    let mut public = [0; X25519_LEN];
    // SAFETY: both buffers hold the 32 bytes X25519_keypair writes.
    unsafe { boring_sys::X25519_keypair(public.as_mut_ptr(), private.as_mut_ptr()) };
    (private, public)
}

/// The public key of an X25519 private key. Any 32 bytes are a valid
/// private key; X25519 clamps them.
pub fn x25519_public(private: &[u8; X25519_LEN]) -> [u8; X25519_LEN] {
    let mut public = [0; X25519_LEN];
    // SAFETY: `public` holds 32 writable bytes and `private` 32 readable ones.
    unsafe { boring_sys::X25519_public_from_private(public.as_mut_ptr(), private.as_ptr()) };
    public
}

/// The shared secret of `private` and the peer's `public` key.
///
/// Fails when the result is all zeros, which happens only for a peer key of
/// small order: such a key contributes nothing to the secret, so protocols
/// (Noise, WireGuard, nacl box) must reject it.
pub fn x25519(
    private: &[u8; X25519_LEN],
    public: &[u8; X25519_LEN],
) -> Result<[u8; X25519_LEN], CryptoError> {
    let mut shared = [0; X25519_LEN];
    // SAFETY: every buffer holds the 32 bytes X25519 reads or writes.
    let ok = unsafe { boring_sys::X25519(shared.as_mut_ptr(), private.as_ptr(), public.as_ptr()) };
    if ok != 1 {
        return Err(CryptoError::Parameters("X25519 peer key has small order"));
    }
    Ok(shared)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex<const N: usize>(s: &str) -> [u8; N] {
        let mut out = [0; N];
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap();
        }
        out
    }

    #[test]
    fn rfc7748_section_6_1() {
        let alice = unhex::<32>("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a");
        let alice_pub =
            unhex::<32>("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a");
        let bob = unhex::<32>("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb");
        let bob_pub =
            unhex::<32>("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f");
        let shared =
            unhex::<32>("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742");
        assert_eq!(x25519_public(&alice), alice_pub);
        assert_eq!(x25519_public(&bob), bob_pub);
        assert_eq!(x25519(&alice, &bob_pub).unwrap(), shared);
        assert_eq!(x25519(&bob, &alice_pub).unwrap(), shared);
        assert!(x25519(&alice, &[0; 32]).is_err());
        let (private, public) = x25519_keypair();
        assert_eq!(x25519_public(&private), public);
    }
}
