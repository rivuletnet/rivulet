//! WireGuard's X25519 keys, in the base64 form `wg` and sing-box write.
use base64ct::{Base64, Encoding};
use rivulet_tls::crypto::{X25519_LEN, x25519, x25519_keypair, x25519_public};
use std::{fmt, hash::Hash, str::FromStr};

/// Why a key's text was rejected.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("not a base64 X25519 key (32 bytes)")]
pub struct KeyParseError;

fn from_base64(text: &str) -> Result<[u8; X25519_LEN], KeyParseError> {
    let mut out = [0; X25519_LEN];
    match Base64::decode(text.trim(), &mut out) {
        Ok(bytes) if bytes.len() == X25519_LEN => Ok(out),
        _ => Err(KeyParseError),
    }
}

/// An X25519 private key, erased when dropped. Its `Debug` form never shows
/// the key.
#[derive(Clone, PartialEq, Eq)]
pub struct PrivateKey([u8; X25519_LEN]);

impl Drop for PrivateKey {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.0);
    }
}

impl fmt::Debug for PrivateKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PrivateKey(..)")
    }
}

impl PrivateKey {
    /// A new random key.
    pub fn generate() -> Self {
        Self(x25519_keypair().0)
    }
    /// Uses `bytes` as the key.
    pub fn from_bytes(bytes: [u8; X25519_LEN]) -> Self {
        Self(bytes)
    }
    /// Parses the base64 form.
    pub fn from_base64(text: &str) -> Result<Self, KeyParseError> {
        from_base64(text).map(Self)
    }
    /// The raw key.
    pub fn as_bytes(&self) -> &[u8; X25519_LEN] {
        &self.0
    }
    /// The matching public key.
    pub fn public(&self) -> [u8; X25519_LEN] {
        x25519_public(&self.0)
    }
    /// The X25519 shared secret with `public`; fails for keys of small order.
    pub fn shared(
        &self,
        public: &[u8; X25519_LEN],
    ) -> Result<[u8; X25519_LEN], rivulet_tls::crypto::CryptoError> {
        x25519(&self.0, public)
    }
}

/// How the device names a peer: any key type made of the peer's 32-byte
/// public key (Tailscale's node keys, or [`PublicKey`]).
pub trait PeerKey: Copy + Eq + Hash + fmt::Debug + Send + Sync + 'static {
    /// The key with these bytes.
    fn from_bytes(bytes: [u8; X25519_LEN]) -> Self;
    /// The key's bytes.
    fn as_bytes(&self) -> &[u8; X25519_LEN];
    /// A few characters of it, for logs.
    fn short(&self) -> String;
}

/// A WireGuard public key.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PublicKey(pub [u8; X25519_LEN]);

impl PublicKey {
    /// The public key of `private`.
    pub fn of(private: &PrivateKey) -> Self {
        Self(private.public())
    }
}

impl PeerKey for PublicKey {
    fn from_bytes(bytes: [u8; X25519_LEN]) -> Self {
        Self(bytes)
    }
    fn as_bytes(&self) -> &[u8; X25519_LEN] {
        &self.0
    }
    fn short(&self) -> String {
        self.to_string()[..8].to_owned()
    }
}

impl fmt::Display for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&Base64::encode_string(&self.0))
    }
}

impl fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PublicKey({})", self.short())
    }
}

impl FromStr for PublicKey {
    type Err = KeyParseError;
    fn from_str(text: &str) -> Result<Self, KeyParseError> {
        from_base64(text).map(Self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_read_and_write_the_wg_form() {
        // From `wg genkey | tee priv | wg pubkey`.
        let private =
            PrivateKey::from_base64("yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=").unwrap();
        let public = PublicKey::of(&private);
        assert_eq!(
            public.to_string(),
            "HIgo9xNzJMWLKASShiTqIybxZ0U3wGLiUeJ1PKf8ykw="
        );
        assert_eq!(public.to_string().parse::<PublicKey>(), Ok(public));
        assert!(PrivateKey::from_base64("c2hvcnQ=").is_err());
        assert!("not base64!".parse::<PublicKey>().is_err());
    }
}
