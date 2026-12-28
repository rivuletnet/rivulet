//! RFC 9001 packet protection using the existing BoringSSL backend.
use crate::crypto::{Aes128Gcm, AesBlock, CryptoError, constant_time_eq};
use boring::aead::{AeadCtx, Algorithm};
use boring_sys as ffi;
use foreign_types::ForeignTypeRef;
use std::fmt;
use zeroize::Zeroizing;

/// Length of a QUIC v1 AEAD tag.
pub const TAG_LEN: usize = 16;
/// Sample size of either supported header protection algorithm.
pub const SAMPLE_LEN: usize = 16;

const INITIAL_SALT: [u8; 20] = [
    0x38, 0x76, 0x2c, 0xf7, 0xf5, 0x59, 0x34, 0xb3, 0x4d, 0x17, 0x9a, 0xe6, 0xa4, 0xc8, 0x0c, 0xad,
    0xcc, 0xbb, 0x7f, 0x0a,
];

#[derive(Clone, Copy)]
enum Suite {
    Aes128,
    Aes256,
    Chacha,
}

impl Suite {
    fn new(id: u16) -> Option<Self> {
        match id {
            0x1301 => Some(Self::Aes128),
            0x1302 => Some(Self::Aes256),
            0x1303 => Some(Self::Chacha),
            _ => None,
        }
    }

    fn digest(self) -> *const ffi::EVP_MD {
        // SAFETY: these functions return immutable, static descriptors.
        unsafe {
            match self {
                Self::Aes256 => ffi::EVP_sha384(),
                Self::Aes128 | Self::Chacha => ffi::EVP_sha256(),
            }
        }
    }

    fn key_len(self) -> usize {
        match self {
            Self::Aes128 => 16,
            Self::Aes256 | Self::Chacha => 32,
        }
    }

    fn hash_len(self) -> usize {
        match self {
            Self::Aes256 => 48,
            Self::Aes128 | Self::Chacha => 32,
        }
    }

    fn algorithm(self) -> Algorithm {
        match self {
            Self::Aes128 => Algorithm::aes_128_gcm(),
            Self::Aes256 => Algorithm::aes_256_gcm(),
            Self::Chacha => Algorithm::chacha20_poly1305(),
        }
    }

    fn expand(self, secret: &[u8], label: &[u8], len: usize) -> Zeroizing<Vec<u8>> {
        let mut info = Vec::with_capacity(10 + label.len());
        info.extend_from_slice(&(len as u16).to_be_bytes());
        info.push((6 + label.len()) as u8);
        info.extend_from_slice(b"tls13 ");
        info.extend_from_slice(label);
        info.push(0); // Empty HKDF-Expand-Label context.
        let mut out = Zeroizing::new(vec![0; len]);
        // SAFETY: all slices are valid for the supplied lengths, the digest
        // is static, and the output does not alias either input.
        let ok = unsafe {
            ffi::HKDF_expand(
                out.as_mut_ptr(),
                out.len(),
                self.digest(),
                secret.as_ptr(),
                secret.len(),
                info.as_ptr(),
                info.len(),
            )
        };
        assert_eq!(ok, 1, "constant-length QUIC key derivation");
        out
    }
}

/// A QUIC traffic secret from which packet and header protection are derived.
pub struct TrafficSecret {
    suite: Suite,
    secret: Zeroizing<Vec<u8>>,
}

impl fmt::Debug for TrafficSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuicTrafficSecret").finish_non_exhaustive()
    }
}

impl TrafficSecret {
    pub(super) fn new(cipher: u16, secret: &[u8]) -> Option<Self> {
        let suite = Suite::new(cipher)?;
        (secret.len() == suite.hash_len()).then(|| Self {
            suite,
            secret: Zeroizing::new(secret.to_vec()),
        })
    }

    /// Derives the packet encryption and header protection keys for this secret.
    pub fn keys(&self) -> (PacketKey, HeaderKey) {
        let key = self
            .suite
            .expand(&self.secret, b"quic hp", self.suite.key_len());
        let header = match self.suite {
            Suite::Chacha => HeaderKey(HeaderAlgorithm::Chacha(Zeroizing::new(
                key.as_slice().try_into().expect("ChaCha20 key size"),
            ))),
            _ => HeaderKey(HeaderAlgorithm::Aes(Box::new(
                AesBlock::new(&key).expect("AES key size"),
            ))),
        };
        (self.packet_key(), header)
    }

    /// Advances the traffic secret and returns only the new packet key.
    /// Header protection stays the same over QUIC key phases.
    pub fn update(&mut self) -> PacketKey {
        self.secret = self
            .suite
            .expand(&self.secret, b"quic ku", self.suite.hash_len());
        self.packet_key()
    }

    fn packet_key(&self) -> PacketKey {
        let key = self
            .suite
            .expand(&self.secret, b"quic key", self.suite.key_len());
        let iv = self.suite.expand(&self.secret, b"quic iv", 12);
        PacketKey {
            ctx: AeadCtx::new_default_tag(&self.suite.algorithm(), &key)
                .expect("QUIC AEAD key size"),
            iv: iv.as_slice().try_into().expect("QUIC nonce size"),
            suite: self.suite,
        }
    }
}

/// Derives both QUIC v1 Initial secrets, ordered client then server.
pub fn initial_secrets(dcid: &[u8]) -> (TrafficSecret, TrafficSecret) {
    let suite = Suite::Aes128;
    let mut secret = Zeroizing::new([0; 32]);
    let mut len = 0;
    // SAFETY: each buffer is valid for its stated length. HKDF-Extract with
    // SHA-256 writes exactly 32 bytes to the output.
    let ok = unsafe {
        ffi::HKDF_extract(
            secret.as_mut_ptr(),
            &mut len,
            suite.digest(),
            dcid.as_ptr(),
            dcid.len(),
            INITIAL_SALT.as_ptr(),
            INITIAL_SALT.len(),
        )
    };
    assert_eq!((ok, len), (1, secret.len()));
    let expand = |label: &[u8]| TrafficSecret {
        suite,
        secret: suite.expand(secret.as_slice(), label, 32),
    };
    (expand(b"client in"), expand(b"server in"))
}

/// BoringSSL QUIC packet protection for one traffic direction and key phase.
pub struct PacketKey {
    ctx: AeadCtx,
    iv: [u8; 12],
    suite: Suite,
}

impl fmt::Debug for PacketKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuicPacketKey").finish_non_exhaustive()
    }
}

impl PacketKey {
    fn nonce(&self, packet_number: u64) -> [u8; 12] {
        let mut nonce = self.iv;
        for (byte, number) in nonce[4..].iter_mut().zip(packet_number.to_be_bytes()) {
            *byte ^= number;
        }
        nonce
    }

    /// Seals the payload in place, overwriting the last 16 bytes with the tag.
    pub fn seal(&self, packet_number: u64, header: &[u8], payload_and_tag: &mut [u8]) {
        let split = payload_and_tag.len() - TAG_LEN;
        let (payload, tag) = payload_and_tag.split_at_mut(split);
        let nonce = self.nonce(packet_number);
        let mut written = 0;
        // SAFETY: BoringSSL accepts exactly in-place input/output and the
        // shared context is immutable within seal/open (see EVP_AEAD_CTX).
        let ok = unsafe {
            ffi::EVP_AEAD_CTX_seal_scatter(
                self.ctx.as_ptr(),
                payload.as_mut_ptr(),
                tag.as_mut_ptr(),
                &mut written,
                tag.len(),
                nonce.as_ptr(),
                nonce.len(),
                payload.as_ptr(),
                payload.len(),
                std::ptr::null(),
                0,
                header.as_ptr(),
                header.len(),
            )
        };
        assert_eq!((ok, written), (1, TAG_LEN), "QUIC packet encryption");
    }

    /// Authenticates and opens the payload in place, returning its untagged length.
    pub fn open(
        &self,
        packet_number: u64,
        header: &[u8],
        payload_and_tag: &mut [u8],
    ) -> Result<usize, CryptoError> {
        let split = payload_and_tag
            .len()
            .checked_sub(TAG_LEN)
            .ok_or(CryptoError::Authentication)?;
        let (payload, tag) = payload_and_tag.split_at_mut(split);
        let nonce = self.nonce(packet_number);
        // SAFETY: the shared context is immutable, and the input and output
        // are exactly in-place as required by BoringSSL.
        let ok = unsafe {
            ffi::EVP_AEAD_CTX_open_gather(
                self.ctx.as_ptr(),
                payload.as_mut_ptr(),
                nonce.as_ptr(),
                nonce.len(),
                payload.as_ptr(),
                payload.len(),
                tag.as_ptr(),
                tag.len(),
                header.as_ptr(),
                header.len(),
            )
        };
        if ok != 1 {
            drop(boring::error::ErrorStack::get());
            return Err(CryptoError::Authentication);
        }
        Ok(split)
    }

    /// Maximum number of encrypted packets per key under RFC 9001.
    pub fn confidentiality_limit(&self) -> u64 {
        match self.suite {
            Suite::Chacha => u64::MAX,
            _ => 1 << 23,
        }
    }

    /// Failed authentication limit per key under RFC 9001.
    pub fn integrity_limit(&self) -> u64 {
        match self.suite {
            Suite::Chacha => 1 << 36,
            _ => 1 << 52,
        }
    }
}

enum HeaderAlgorithm {
    Aes(Box<AesBlock>),
    Chacha(Zeroizing<[u8; 32]>),
}

/// Independent header protection key for one direction.
pub struct HeaderKey(HeaderAlgorithm);

impl fmt::Debug for HeaderKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QuicHeaderKey").finish_non_exhaustive()
    }
}

impl HeaderKey {
    /// Produces the five mask bytes from one QUIC ciphertext sample.
    pub fn mask(&self, sample: &[u8; SAMPLE_LEN]) -> [u8; 5] {
        match &self.0 {
            HeaderAlgorithm::Aes(key) => {
                let mut block = *sample;
                key.encrypt_block(&mut block);
                *block.first_chunk().expect("five header mask bytes")
            }
            HeaderAlgorithm::Chacha(key) => {
                let mut mask = [0; 5];
                let counter = u32::from_le_bytes(*sample.first_chunk().expect("counter"));
                // SAFETY: the key is 32 bytes, the nonce is sample[4..16],
                // and both input and output have five bytes.
                unsafe {
                    ffi::CRYPTO_chacha_20(
                        mask.as_mut_ptr(),
                        [0; 5].as_ptr(),
                        5,
                        key.as_ptr(),
                        sample[4..].as_ptr(),
                        counter,
                    );
                }
                mask
            }
        }
    }
}

fn retry_tag(dcid: &[u8], header: &[u8], token: &[u8]) -> [u8; TAG_LEN] {
    const KEY: [u8; 16] = [
        0xbe, 0x0c, 0x69, 0x0b, 0x9f, 0x66, 0x57, 0x5a, 0x1d, 0x76, 0x6b, 0x54, 0xe3, 0x68, 0xc8,
        0x4e,
    ];
    const NONCE: [u8; 12] = [
        0x46, 0x15, 0x99, 0xd3, 0x5d, 0x63, 0x2b, 0xf2, 0x23, 0x98, 0x25, 0xbb,
    ];
    let mut pseudo = Vec::with_capacity(1 + dcid.len() + header.len() + token.len());
    pseudo.push(dcid.len() as u8);
    pseudo.extend_from_slice(dcid);
    pseudo.extend_from_slice(header);
    pseudo.extend_from_slice(token);
    let mut tag = [0; TAG_LEN];
    Aes128Gcm::new(&KEY)
        .expect("QUIC Retry key")
        .seal_to(&NONCE, &[], &pseudo, &mut tag)
        .expect("QUIC Retry pseudo-packet");
    tag
}

/// Verifies the QUIC v1 Retry integrity tag using the original destination CID.
pub fn valid_retry(dcid: &[u8], header: &[u8], token_and_tag: &[u8]) -> bool {
    let Some((token, tag)) = token_and_tag.split_last_chunk::<TAG_LEN>() else {
        return false;
    };
    constant_time_eq(&retry_tag(dcid, header, token), tag)
}

#[cfg(test)]
#[path = "vectors.rs"]
mod vectors;

#[cfg(test)]
mod tests {
    use super::*;
    use vectors::*;

    fn bytes(input: &str) -> Vec<u8> {
        hex::decode(input).unwrap()
    }

    fn verify_packet(
        secret: &TrafficSecret,
        pn: u64,
        header: &str,
        mut clear: Vec<u8>,
        protected: &str,
        mask: &str,
    ) {
        let header = bytes(header);
        let expected = bytes(protected);
        let (packet, hp) = secret.keys();
        clear.resize(clear.len() + TAG_LEN, 0);
        let plaintext = clear.clone();
        packet.seal(pn, &header, &mut clear);
        assert_eq!(&clear, &expected[header.len()..]);
        let pn_size = usize::from(header[0] & 3) + 1;
        let pn_offset = header.len() - pn_size;
        assert_eq!(
            hp.mask(expected[pn_offset + 4..].first_chunk().unwrap())
                .as_slice(),
            bytes(mask),
        );
        let len = packet.open(pn, &header, &mut clear).unwrap();
        assert_eq!(&clear[..len], &plaintext[..len]);
        clear.copy_from_slice(&expected[header.len()..]);
        assert!(packet.open(pn + 1, &header, &mut clear).is_err());
    }

    #[test]
    fn initial_keys_and_packets_match_rfc9001() {
        let (client, server) = initial_secrets(&bytes("8394c8f03e515708"));
        assert_eq!(
            client.secret.as_slice(),
            bytes("c00cf151ca5be075ed0ebfb5c80323c42d6b7db67881289af4008f1f6c357aea"),
        );
        assert_eq!(
            server.secret.as_slice(),
            bytes("3c199828fd139efd216c155ad844cc81fb82fa8d7446fa7d78be803acdda951b"),
        );
        let mut client_clear = bytes(CLIENT_CLEAR);
        client_clear.resize(1162, 0);
        verify_packet(
            &client,
            2,
            "c300000001088394c8f03e5157080000449e00000002",
            client_clear,
            CLIENT_PROTECTED,
            "437b9aec36",
        );
        verify_packet(
            &server,
            1,
            "c1000000010008f067a5502a4262b50040750001",
            bytes(SERVER_CLEAR),
            SERVER_PROTECTED,
            "2ec0d8356a",
        );
    }

    #[test]
    fn retry_and_chacha20_match_rfc9001() {
        let dcid = bytes("8394c8f03e515708");
        let retry =
            bytes("ff000000010008f067a5502a4262b5746f6b656e04a265ba2eff4d829058fb3f0f2496ba");
        let (header, payload) = retry.split_at(15);
        assert!(valid_retry(&dcid, header, payload));
        assert!(!valid_retry(&[0; 8], header, payload));
        assert!(!valid_retry(&dcid, header, &[0; 15]));

        let mut secret = TrafficSecret::new(
            0x1303,
            &bytes("9ac312a7f877468ebe69422748ad00a15443f18203a07d6060f688f30f21632b"),
        )
        .unwrap();
        verify_packet(
            &secret,
            654360564,
            "4200bff4",
            vec![1],
            "4cfe4189655e5cd55c41f69080575d7999c25a5bfb",
            "aefefe7d03",
        );
        secret.update();
        assert_eq!(
            secret.secret.as_slice(),
            bytes("1223504755036d556342ee9361d253421a826c9ecdf3c7148684b36b714881f9"),
        );
    }
}
