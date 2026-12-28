//! ML-KEM-768 (FIPS 203) from BoringSSL, for Tailscale's hybrid
//! post-quantum WireGuard handshake.
use super::CryptoError;
use boring::mlkem::{Algorithm, MlKemPrivateKey, MlKemPublicKey};

/// Length of an encapsulation (public) key.
pub const MLKEM768_PUBLIC_LEN: usize = 1184;
/// Length of a ciphertext.
pub const MLKEM768_CIPHERTEXT_LEN: usize = 1088;
/// Length of the shared secret.
pub const MLKEM768_SHARED_LEN: usize = 32;

/// A decapsulation key, generated for one handshake.
#[derive(Clone)]
pub struct MlKem768 {
    private: MlKemPrivateKey,
    public: Vec<u8>,
}

impl std::fmt::Debug for MlKem768 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MlKem768").finish_non_exhaustive()
    }
}

impl MlKem768 {
    /// A fresh key pair.
    pub fn generate() -> Result<Self, CryptoError> {
        let (public, private) = MlKemPrivateKey::generate(Algorithm::MlKem768)
            .map_err(|_| CryptoError::Parameters("ML-KEM key generation failed"))?;
        Ok(Self {
            private,
            public: public.as_bytes().to_vec(),
        })
    }

    /// The encapsulation key to send, [`MLKEM768_PUBLIC_LEN`] bytes.
    pub fn public(&self) -> &[u8] {
        &self.public
    }

    /// The shared secret in `ciphertext`.
    pub fn decapsulate(&self, ciphertext: &[u8]) -> Result<[u8; MLKEM768_SHARED_LEN], CryptoError> {
        if ciphertext.len() != MLKEM768_CIPHERTEXT_LEN {
            return Err(CryptoError::Parameters("ML-KEM ciphertext length"));
        }
        self.private
            .decapsulate(ciphertext)
            .map_err(|_| CryptoError::Parameters("ML-KEM decapsulation failed"))
    }
}

/// Encapsulates a fresh shared secret to the encapsulation key `public`
/// (which is checked): answers the ciphertext and the secret.
pub fn mlkem768_encapsulate(
    public: &[u8],
) -> Result<(Vec<u8>, [u8; MLKEM768_SHARED_LEN]), CryptoError> {
    if public.len() != MLKEM768_PUBLIC_LEN {
        return Err(CryptoError::Parameters("ML-KEM public key length"));
    }
    let key = MlKemPublicKey::from_slice(Algorithm::MlKem768, public)
        .map_err(|_| CryptoError::Parameters("invalid ML-KEM public key"))?;
    key.encapsulate()
        .map_err(|_| CryptoError::Parameters("ML-KEM encapsulation failed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_rejections() {
        let key = MlKem768::generate().unwrap();
        assert_eq!(key.public().len(), MLKEM768_PUBLIC_LEN);
        let (ct, ss) = mlkem768_encapsulate(key.public()).unwrap();
        assert_eq!(ct.len(), MLKEM768_CIPHERTEXT_LEN);
        assert_eq!(key.decapsulate(&ct).unwrap(), ss);
        // Implicit rejection: a changed ciphertext gives another secret.
        let mut bad = ct.clone();
        bad[0] ^= 1;
        assert_ne!(key.decapsulate(&bad).unwrap(), ss);
        assert!(key.decapsulate(&ct[1..]).is_err());
        assert!(mlkem768_encapsulate(&key.public()[1..]).is_err());
        // A key whose coefficients are out of range is refused (FIPS 203's
        // modulus check).
        assert!(mlkem768_encapsulate(&[0xff; MLKEM768_PUBLIC_LEN]).is_err());
    }
}
