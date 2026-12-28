//! Methods, keys and the AEAD ciphers they select: the password to key
//! derivations, per-session subkeys and the 2022 identity headers (EIH).
use rivulet_tls::crypto::{
    AES_BLOCK_LEN, AES_GCM_NONCE_LEN, Aes128Gcm, Aes256Gcm, AesBlock, CHACHA20_POLY1305_KEY_LEN,
    ChaCha20Poly1305, CryptoError, blake3_derive_key, blake3_hash, hkdf_sha1, md5,
};
use std::{fmt, str::FromStr, sync::Arc};

/// Length of every AEAD tag the methods use.
pub const TAG_LEN: usize = 16;
/// Length of a 2022 identity header.
pub const EIH_LEN: usize = AES_BLOCK_LEN;

/// BLAKE3 context of the 2022 session subkeys (SIP022).
pub(crate) const SESSION_SUBKEY: &str = "shadowsocks 2022 session subkey";
/// BLAKE3 context of the 2022 identity subkeys (the EIH extension).
pub(crate) const IDENTITY_SUBKEY: &str = "shadowsocks 2022 identity subkey";
/// HKDF info of the AEAD session subkeys (SIP004).
const LEGACY_SUBKEY: &[u8] = b"ss-subkey";

/// An encryption method.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Method {
    /// `aes-128-gcm` (SIP004).
    Aes128Gcm,
    /// `aes-256-gcm` (SIP004).
    Aes256Gcm,
    /// `chacha20-ietf-poly1305` (SIP004).
    ChaCha20Poly1305,
    /// `2022-blake3-aes-128-gcm` (SIP022).
    Blake3Aes128Gcm,
    /// `2022-blake3-aes-256-gcm` (SIP022).
    Blake3Aes256Gcm,
    /// `2022-blake3-chacha20-poly1305` (SIP022).
    Blake3ChaCha20Poly1305,
}

impl Method {
    /// Every method, in configuration order.
    pub const ALL: [Self; 6] = [
        Self::Blake3Aes128Gcm,
        Self::Blake3Aes256Gcm,
        Self::Blake3ChaCha20Poly1305,
        Self::Aes128Gcm,
        Self::Aes256Gcm,
        Self::ChaCha20Poly1305,
    ];

    /// The configuration name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Aes128Gcm => "aes-128-gcm",
            Self::Aes256Gcm => "aes-256-gcm",
            Self::ChaCha20Poly1305 => "chacha20-ietf-poly1305",
            Self::Blake3Aes128Gcm => "2022-blake3-aes-128-gcm",
            Self::Blake3Aes256Gcm => "2022-blake3-aes-256-gcm",
            Self::Blake3ChaCha20Poly1305 => "2022-blake3-chacha20-poly1305",
        }
    }

    /// Key length, which is also the salt length.
    pub fn key_len(self) -> usize {
        match self {
            Self::Aes128Gcm | Self::Blake3Aes128Gcm => 16,
            _ => 32,
        }
    }

    /// Whether this is a 2022 method.
    pub fn is_2022(self) -> bool {
        matches!(
            self,
            Self::Blake3Aes128Gcm | Self::Blake3Aes256Gcm | Self::Blake3ChaCha20Poly1305
        )
    }

    /// Whether the method has identity headers (the 2022 AES methods).
    pub fn has_identities(self) -> bool {
        matches!(self, Self::Blake3Aes128Gcm | Self::Blake3Aes256Gcm)
    }

    /// Largest payload of one TCP chunk.
    pub fn max_chunk(self) -> usize {
        if self.is_2022() { 0xffff } else { 0x3fff }
    }
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for Method {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, ()> {
        Self::ALL.into_iter().find(|m| m.name() == s).ok_or(())
    }
}

/// One AEAD key of a method, with explicit nonces.
pub(crate) enum Aead {
    Aes128(Aes128Gcm),
    Aes256(Aes256Gcm),
    ChaCha(ChaCha20Poly1305),
}

impl Aead {
    /// The method's AEAD with `key` (of the method's key length).
    pub(crate) fn new(method: Method, key: &[u8]) -> Self {
        match method {
            Method::Aes128Gcm | Method::Blake3Aes128Gcm => {
                Self::Aes128(Aes128Gcm::new(key).expect("16-byte key"))
            }
            Method::Aes256Gcm | Method::Blake3Aes256Gcm => {
                Self::Aes256(Aes256Gcm::new(key).expect("32-byte key"))
            }
            Method::ChaCha20Poly1305 | Method::Blake3ChaCha20Poly1305 => {
                let key: &[u8; CHACHA20_POLY1305_KEY_LEN] = key.try_into().expect("32-byte key");
                Self::ChaCha(ChaCha20Poly1305::new(key))
            }
        }
    }

    /// Encrypts `data` in place and writes the tag.
    pub(crate) fn seal(
        &mut self,
        nonce: &[u8; AES_GCM_NONCE_LEN],
        data: &mut [u8],
        tag: &mut [u8; TAG_LEN],
    ) {
        match self {
            Self::Aes128(k) => k.seal_in_place(nonce, data, tag, &[]),
            Self::Aes256(k) => k.seal_in_place(nonce, data, tag, &[]),
            Self::ChaCha(k) => {
                *tag = k.seal_in_place(nonce, data, &[]);
                Ok(())
            }
        }
        .expect("sealing with a valid key does not fail");
    }

    /// Verifies `tag` and decrypts `data` in place.
    pub(crate) fn open(
        &mut self,
        nonce: &[u8; AES_GCM_NONCE_LEN],
        data: &mut [u8],
        tag: &[u8; TAG_LEN],
    ) -> Result<(), CryptoError> {
        match self {
            Self::Aes128(k) => k.open_in_place(nonce, data, tag, &[]),
            Self::Aes256(k) => k.open_in_place(nonce, data, tag, &[]),
            Self::ChaCha(k) => k.open_in_place(nonce, data, tag, &[]),
        }
    }

    /// Seals `buf[..len - TAG_LEN]` and writes the tag into its last
    /// [`TAG_LEN`] bytes.
    pub(crate) fn seal_tagged(&mut self, nonce: &[u8; AES_GCM_NONCE_LEN], buf: &mut [u8]) {
        let (data, tag) = buf.split_at_mut(buf.len() - TAG_LEN);
        self.seal(nonce, data, tag.try_into().expect("tag length"));
    }

    /// Opens `buf`, whose last [`TAG_LEN`] bytes are the tag, decrypting
    /// the rest in place.
    pub(crate) fn open_tagged(
        &mut self,
        nonce: &[u8; AES_GCM_NONCE_LEN],
        buf: &mut [u8],
    ) -> Result<(), CryptoError> {
        if buf.len() < TAG_LEN {
            return Err(CryptoError::Authentication);
        }
        let (data, tag) = buf.split_at_mut(buf.len() - TAG_LEN);
        self.open(nonce, data, (&*tag).try_into().expect("tag length"))
    }
}

/// An AEAD key used with the stream's nonce sequence: a 12-byte
/// little-endian counter starting at zero, advanced after every operation.
pub(crate) struct Counter {
    aead: Aead,
    nonce: [u8; AES_GCM_NONCE_LEN],
}

impl Counter {
    pub(crate) fn new(aead: Aead) -> Self {
        Self {
            aead,
            nonce: [0; AES_GCM_NONCE_LEN],
        }
    }

    fn advance(&mut self) {
        for byte in &mut self.nonce {
            *byte = byte.wrapping_add(1);
            if *byte != 0 {
                break;
            }
        }
    }

    /// Seals `buf` in place: everything but the last [`TAG_LEN`] bytes is
    /// the plaintext, the tag goes there.
    pub(crate) fn seal(&mut self, buf: &mut [u8]) {
        self.aead.seal_tagged(&self.nonce, buf);
        self.advance();
    }

    /// Opens `buf` in place (ciphertext then tag).
    pub(crate) fn open(&mut self, buf: &mut [u8]) -> Result<(), CryptoError> {
        let result = self.aead.open_tagged(&self.nonce, buf);
        self.advance();
        result
    }
}

/// The per-session (per-salt) AEAD key.
pub(crate) fn session_aead(method: Method, key: &[u8], salt: &[u8]) -> Aead {
    let mut subkey = [0u8; 32];
    let subkey = &mut subkey[..method.key_len()];
    if method.is_2022() {
        blake3_derive_key(SESSION_SUBKEY, &[key, salt], subkey);
    } else {
        hkdf_sha1(salt, key, LEGACY_SUBKEY, subkey).expect("short output");
    }
    Aead::new(method, subkey)
}

/// OpenSSL's `EVP_BytesToKey` with MD5, no salt and one iteration, which
/// SIP004 uses to turn a password into a key.
pub fn bytes_to_key(password: &[u8], out: &mut [u8]) {
    let mut last: Option<[u8; 16]> = None;
    for chunk in out.chunks_mut(16) {
        let digest = match &last {
            Some(prev) => md5(&[prev, password]),
            None => md5(&[password]),
        };
        chunk.copy_from_slice(&digest[..chunk.len()]);
        last = Some(digest);
    }
}

/// One identity PSK of a 2022 multi-user chain (the EIH extension).
pub(crate) struct Identity {
    pub(crate) psk: Box<[u8]>,
    /// The first 16 bytes of BLAKE3 of the next key in the chain (the next
    /// identity PSK, or the user PSK after the last one).
    pub(crate) next_hash: [u8; EIH_LEN],
    /// The AES block cipher keyed with `psk`, for UDP identity headers.
    pub(crate) block: AesBlock,
}

/// Everything derived from the configured method and password.
pub struct Keys {
    pub(crate) method: Method,
    /// The user key: the decoded user PSK for 2022, `EVP_BytesToKey` of the
    /// password otherwise.
    pub(crate) key: Box<[u8]>,
    /// Identity PSKs in order, empty for a single-user server.
    pub(crate) identities: Vec<Identity>,
    /// 2022 AES: the block cipher of the first key of the chain, which
    /// encrypts the separate header of our UDP packets.
    pub(crate) udp_header: Option<AesBlock>,
    /// 2022 AES: the block cipher of the user key, which encrypts the
    /// separate header of the server's UDP packets.
    pub(crate) udp_reply_header: Option<AesBlock>,
}

impl fmt::Debug for Keys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Keys")
            .field("method", &self.method)
            .field("identities", &self.identities.len())
            .finish_non_exhaustive()
    }
}

/// Why a password does not fit its method.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyError(pub String);

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for KeyError {}

impl Keys {
    /// Derives the keys of `method` from the configured `password`.
    ///
    /// For 2022 methods the password is the base64 of the PSK, which must be
    /// exactly the method's key length; for a multi-user server it is the
    /// identity PSKs and the user PSK joined by `:` (AES methods only). For
    /// the other methods it is any nonempty text, turned into a key with
    /// [`bytes_to_key`].
    pub fn new(method: Method, password: &str) -> Result<Arc<Self>, KeyError> {
        if password.is_empty() {
            return Err(KeyError("must not be empty".into()));
        }
        if !method.is_2022() {
            let mut key = vec![0; method.key_len()];
            bytes_to_key(password.as_bytes(), &mut key);
            return Ok(Arc::new(Self {
                method,
                key: key.into(),
                identities: Vec::new(),
                udp_header: None,
                udp_reply_header: None,
            }));
        }
        let parts: Vec<&str> = password.split(':').collect();
        if parts.len() > 1 && !method.has_identities() {
            return Err(KeyError(format!(
                "{method} has no identity headers: one key only, without ':'"
            )));
        }
        let mut keys = Vec::with_capacity(parts.len());
        for (i, part) in parts.iter().enumerate() {
            keys.push(decode_psk(method, part).map_err(|e| {
                if parts.len() > 1 {
                    KeyError(format!("key {}: {}", i + 1, e.0))
                } else {
                    e
                }
            })?);
        }
        let key = keys.pop().expect("at least one part");
        let mut identities = Vec::with_capacity(keys.len());
        for (i, psk) in keys.iter().enumerate() {
            let next = keys.get(i + 1).unwrap_or(&key);
            let hash = blake3_hash(&[next]);
            identities.push(Identity {
                block: AesBlock::new(psk).expect("16- or 32-byte key"),
                psk: psk.clone(),
                next_hash: hash[..EIH_LEN].try_into().expect("16 bytes"),
            });
        }
        let (udp_header, udp_reply_header) = if method.has_identities() {
            let first = keys.first().unwrap_or(&key);
            (
                Some(AesBlock::new(first).expect("16- or 32-byte key")),
                Some(AesBlock::new(&key).expect("16- or 32-byte key")),
            )
        } else {
            (None, None)
        };
        Ok(Arc::new(Self {
            method,
            key,
            identities,
            udp_header,
            udp_reply_header,
        }))
    }

    /// The method.
    pub fn method(&self) -> Method {
        self.method
    }

    /// Number of identity headers each request carries.
    pub fn identity_count(&self) -> usize {
        self.identities.len()
    }

    /// Appends the TCP identity headers of a request with `salt`.
    pub(crate) fn tcp_identity_headers(&self, salt: &[u8], out: &mut Vec<u8>) {
        let len = self.method.key_len();
        for identity in &self.identities {
            let mut subkey = [0u8; 32];
            blake3_derive_key(IDENTITY_SUBKEY, &[&identity.psk, salt], &mut subkey[..len]);
            let mut block = identity.next_hash;
            AesBlock::new(&subkey[..len])
                .expect("16- or 32-byte key")
                .encrypt_block(&mut block);
            out.extend_from_slice(&block);
        }
    }
}

fn decode_psk(method: Method, text: &str) -> Result<Box<[u8]>, KeyError> {
    use base64ct::{Base64, Encoding};
    let mut buf = [0u8; 48];
    let bytes = Base64::decode(text, &mut buf).map_err(|_| {
        KeyError(format!(
            "{method} takes a base64 key of {} bytes (for example from `openssl rand -base64 {}`)",
            method.key_len(),
            method.key_len()
        ))
    })?;
    if bytes.len() != method.key_len() {
        return Err(KeyError(format!(
            "{method} takes a {}-byte key, this one has {} bytes",
            method.key_len(),
            bytes.len()
        )));
    }
    Ok(bytes.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn method_names_round_trip() {
        for method in Method::ALL {
            assert_eq!(method.name().parse::<Method>(), Ok(method));
            assert_eq!(method.key_len() == 16, method.name().contains("128"));
        }
        assert!("aes-192-gcm".parse::<Method>().is_err());
        assert!("2022-blake3-chacha8-poly1305".parse::<Method>().is_err());
    }

    #[test]
    fn bytes_to_key_matches_openssl() {
        // `openssl enc -aes-256-cbc -k foobar -nosalt -md md5 -P` prints this
        // key; the 16-byte form is its prefix.
        let mut key = [0; 32];
        bytes_to_key(b"foobar", &mut key);
        assert_eq!(
            hex(&key),
            "3858f62230ac3c915f300c664312c63f568378529614d22ddb49237d2f60bfdf"
        );
        let mut short = [0; 16];
        bytes_to_key(b"foobar", &mut short);
        assert_eq!(short, key[..16]);
    }

    #[test]
    fn counter_nonce_is_little_endian() {
        let mut c = Counter::new(Aead::new(Method::Aes128Gcm, &[0; 16]));
        c.nonce[0] = 0xff;
        c.advance();
        assert_eq!(c.nonce[..3], [0, 1, 0]);
        c.nonce = [0xff; 12];
        c.advance();
        assert_eq!(c.nonce, [0; 12]);
    }

    #[test]
    fn passwords_are_checked_against_the_method() {
        let k16 = "AAAAAAAAAAAAAAAAAAAAAA==";
        let k32 = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
        assert!(Keys::new(Method::Blake3Aes128Gcm, k16).is_ok());
        assert!(Keys::new(Method::Blake3Aes128Gcm, k32).is_err());
        assert!(Keys::new(Method::Blake3Aes256Gcm, k32).is_ok());
        assert!(Keys::new(Method::Blake3Aes256Gcm, "not base64!").is_err());
        assert!(Keys::new(Method::Aes128Gcm, "any text").is_ok());
        assert!(Keys::new(Method::Aes128Gcm, "").is_err());
        let multi = Keys::new(Method::Blake3Aes128Gcm, &format!("{k16}:{k16}:{k16}")).unwrap();
        assert_eq!(multi.identity_count(), 2);
        let e = Keys::new(Method::Blake3ChaCha20Poly1305, &format!("{k32}:{k32}")).unwrap_err();
        assert!(e.0.contains("identity"), "{e}");
        let e = Keys::new(Method::Blake3Aes128Gcm, &format!("{k16}:{k32}")).unwrap_err();
        assert!(e.0.starts_with("key 2"), "{e}");
    }
}
