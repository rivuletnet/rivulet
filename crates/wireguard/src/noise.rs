//! The Noise handshakes Tailscale uses: IK for the control protocol, and
//! IKpsk2 for WireGuard or its hybrid post-quantum form IKhfs+psk2, all with
//! X25519, ChaCha20-Poly1305 and BLAKE2s.
//!
//! This is not a general Noise library. It runs the message patterns
//! (`-> e, es, s, ss` and `<- e, ee, se [, psk]`, with the KEM steps of the
//! hybrid form) and hands the transport keys to the caller, because the
//! protocols frame transport messages differently: WireGuard counts nonces
//! little-endian as Noise specifies, the control protocol big-endian.
//!
//! The hybrid form follows Tailscale's `wireguard-go`
//! (<https://github.com/tailscale/wireguard-go>, `device/noise-protocol.go`, Copyright (C) 2017-2023 WireGuard LLC, MIT):
//! the initiator sends a fresh ML-KEM-768 encapsulation key, sealed under the
//! `es` key before its static key; the responder seals a ciphertext to it
//! under the `ee` key and both mix the encapsulated secret into the chaining
//! key before `se`.
use crate::key::PrivateKey;
use rivulet_tls::crypto::{
    BLAKE2S_LEN, ChaCha20Poly1305, MLKEM768_CIPHERTEXT_LEN, MLKEM768_PUBLIC_LEN, MlKem768,
    POLY1305_TAG_LEN, blake2s256, hkdf_blake2s, mlkem768_encapsulate,
};

/// `Noise_IK_25519_ChaChaPoly_BLAKE2s`, the control protocol's handshake.
pub const IK: &str = "Noise_IK_25519_ChaChaPoly_BLAKE2s";
/// `Noise_IKpsk2_25519_ChaChaPoly_BLAKE2s`, WireGuard's handshake.
pub const IKPSK2: &str = "Noise_IKpsk2_25519_ChaChaPoly_BLAKE2s";
/// `Noise_IKhfs+psk2_25519+MLKEM768_ChaChaPoly_BLAKE2s`, the hybrid
/// post-quantum WireGuard handshake of Tailscale (capability version 152).
pub const IKHFS_PSK2: &str = "Noise_IKhfs+psk2_25519+MLKEM768_ChaChaPoly_BLAKE2s";
/// Length of the sealed KEM encapsulation key in a hybrid first message.
pub const SEALED_KEM_KEY_LEN: usize = MLKEM768_PUBLIC_LEN + POLY1305_TAG_LEN;
/// Length of the sealed KEM ciphertext in a hybrid second message.
pub const SEALED_KEM_CIPHERTEXT_LEN: usize = MLKEM768_CIPHERTEXT_LEN + POLY1305_TAG_LEN;

/// Length of an X25519 public key on the wire.
const KEY_LEN: usize = 32;
/// Length of the first message without its payload: `e`, the encrypted `s`
/// and the payload's tag.
pub const INITIATION_LEN: usize = KEY_LEN + KEY_LEN + 2 * POLY1305_TAG_LEN;
/// Length of the second message without its payload: `e` and the payload's tag.
pub const RESPONSE_LEN: usize = KEY_LEN + POLY1305_TAG_LEN;

/// A handshake message failed to authenticate or had the wrong shape.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum NoiseError {
    /// The message is shorter than its fixed fields.
    #[error("Noise message too short")]
    Truncated,
    /// A sealed field did not authenticate.
    #[error("Noise message failed to authenticate")]
    Authentication,
    /// A peer's key has small order.
    #[error("Noise peer key has small order")]
    WeakKey,
    /// The KEM key or ciphertext was unusable.
    #[error("Noise KEM step failed")]
    Kem,
}

/// The keys a completed handshake yields, from this side's point of view.
#[derive(Clone)]
pub struct TransportKeys {
    /// Key for messages this side sends.
    pub send: [u8; 32],
    /// Key for messages this side receives.
    pub recv: [u8; 32],
    /// The final handshake hash, which both sides share.
    pub hash: [u8; 32],
}

impl Drop for TransportKeys {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.send);
        zeroize::Zeroize::zeroize(&mut self.recv);
    }
}

impl std::fmt::Debug for TransportKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TransportKeys").finish_non_exhaustive()
    }
}

/// Noise's SymmetricState with the CipherState folded in: the current key is
/// used at most once per message here, but the nonce still advances as the
/// specification says.
#[derive(Clone)]
struct Symmetric {
    ck: [u8; BLAKE2S_LEN],
    h: [u8; BLAKE2S_LEN],
    k: Option<[u8; 32]>,
    n: u64,
}

impl Drop for Symmetric {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.ck);
        if let Some(k) = &mut self.k {
            zeroize::Zeroize::zeroize(k);
        }
    }
}

impl Symmetric {
    fn new(protocol: &str, prologue: &[u8]) -> Self {
        let name = protocol.as_bytes();
        let h = if name.len() <= BLAKE2S_LEN {
            let mut h = [0; BLAKE2S_LEN];
            h[..name.len()].copy_from_slice(name);
            h
        } else {
            blake2s256(&[name])
        };
        let mut state = Self {
            ck: h,
            h,
            k: None,
            n: 0,
        };
        state.mix_hash(prologue);
        state
    }

    fn mix_hash(&mut self, data: &[u8]) {
        self.h = blake2s256(&[&self.h, data]);
    }

    fn mix_key(&mut self, input: &[u8]) {
        let [ck, k] = hkdf_blake2s::<2>(&self.ck, input);
        self.ck = ck;
        self.k = Some(k);
        self.n = 0;
    }

    fn mix_dh(&mut self, private: &PrivateKey, public: &[u8; 32]) -> Result<(), NoiseError> {
        let shared = private.shared(public).map_err(|_| NoiseError::WeakKey)?;
        self.mix_key(&shared);
        Ok(())
    }

    fn mix_key_and_hash(&mut self, psk: &[u8; 32]) {
        let [ck, temp, k] = hkdf_blake2s::<3>(&self.ck, psk);
        self.ck = ck;
        self.mix_hash(&temp);
        self.k = Some(k);
        self.n = 0;
    }

    fn nonce(&mut self) -> [u8; 12] {
        let mut nonce = [0; 12];
        nonce[4..].copy_from_slice(&self.n.to_le_bytes());
        self.n += 1;
        nonce
    }

    /// EncryptAndHash: appends the sealed `plaintext` to `out`.
    fn encrypt_and_hash(&mut self, plaintext: &[u8], out: &mut Vec<u8>) {
        let start = out.len();
        out.extend_from_slice(plaintext);
        if let Some(k) = self.k {
            let nonce = self.nonce();
            let tag = ChaCha20Poly1305::new(&k).seal_in_place(&nonce, &mut out[start..], &self.h);
            out.extend_from_slice(&tag);
        }
        self.mix_hash(&out[start..]);
    }

    /// DecryptAndHash of `sealed`, which is exactly one field.
    fn decrypt_and_hash(&mut self, sealed: &[u8]) -> Result<Vec<u8>, NoiseError> {
        let Some(k) = self.k else {
            let plain = sealed.to_vec();
            self.mix_hash(sealed);
            return Ok(plain);
        };
        let (data, tag) = sealed
            .split_at_checked(
                sealed
                    .len()
                    .checked_sub(POLY1305_TAG_LEN)
                    .ok_or(NoiseError::Truncated)?,
            )
            .ok_or(NoiseError::Truncated)?;
        let mut plain = data.to_vec();
        let nonce = self.nonce();
        ChaCha20Poly1305::new(&k)
            .open_in_place(
                &nonce,
                &mut plain,
                tag.try_into().expect("tag length"),
                &self.h,
            )
            .map_err(|_| NoiseError::Authentication)?;
        self.mix_hash(sealed);
        Ok(plain)
    }

    fn split(&self, initiator: bool) -> TransportKeys {
        let [first, second] = hkdf_blake2s::<2>(&self.ck, &[]);
        let (send, recv) = if initiator {
            (first, second)
        } else {
            (second, first)
        };
        TransportKeys {
            send,
            recv,
            hash: self.h,
        }
    }
}

fn psk_mode(protocol: &str) -> bool {
    protocol == IKPSK2 || protocol == IKHFS_PSK2
}

fn hybrid(protocol: &str) -> bool {
    protocol == IKHFS_PSK2
}

fn key_at(message: &[u8], at: usize) -> Result<[u8; 32], NoiseError> {
    message
        .get(at..at + KEY_LEN)
        .ok_or(NoiseError::Truncated)
        .map(|key| key.try_into().expect("key length"))
}

/// The initiator's state between sending the first message and reading the
/// second.
#[derive(Clone)]
pub struct Initiator {
    protocol: &'static str,
    state: Symmetric,
    ephemeral: PrivateKey,
    local_static: PrivateKey,
    /// The decapsulation key of a hybrid handshake.
    kem: Option<MlKem768>,
}

impl std::fmt::Debug for Initiator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Initiator")
            .field("protocol", &self.protocol)
            .finish_non_exhaustive()
    }
}

impl Initiator {
    /// Writes the first message (`-> e, es, s, ss` and the payload) to
    /// `out` and returns the state that reads the response. `remote` is the
    /// responder's static public key, which IK requires in advance.
    pub fn start(
        protocol: &'static str,
        prologue: &[u8],
        local_static: &PrivateKey,
        remote: &[u8; 32],
        ephemeral: PrivateKey,
        payload: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<Self, NoiseError> {
        let kem = if hybrid(protocol) {
            Some(MlKem768::generate().map_err(|_| NoiseError::Kem)?)
        } else {
            None
        };
        let mut state = Symmetric::new(protocol, prologue);
        state.mix_hash(remote); // <- s
        let e = ephemeral.public();
        out.extend_from_slice(&e); // -> e
        state.mix_hash(&e);
        if psk_mode(protocol) {
            state.mix_key(&e);
        }
        state.mix_dh(&ephemeral, remote)?; // es
        if let Some(kem) = &kem {
            state.encrypt_and_hash(kem.public(), out); // e1 (the KEM key)
        }
        state.encrypt_and_hash(&local_static.public(), out); // s
        state.mix_dh(local_static, remote)?; // ss
        state.encrypt_and_hash(payload, out);
        Ok(Self {
            protocol,
            state,
            ephemeral,
            local_static: local_static.clone(),
            kem,
        })
    }

    /// Reads the second message (`<- e, ee, se`, then `psk` for IKpsk2) and
    /// returns the transport keys and the response payload. The state is not
    /// consumed, so a forged response does not end the handshake.
    pub fn finish(
        &self,
        message: &[u8],
        psk: Option<&[u8; 32]>,
    ) -> Result<(TransportKeys, Vec<u8>), NoiseError> {
        let mut state = self.state.clone();
        let e = key_at(message, 0)?;
        state.mix_hash(&e);
        if psk_mode(self.protocol) {
            state.mix_key(&e);
        }
        state.mix_dh(&self.ephemeral, &e)?; // ee
        let mut rest = &message[KEY_LEN..];
        if let Some(kem) = &self.kem {
            // ekem1: the ciphertext to this side's KEM key.
            let sealed = rest
                .get(..SEALED_KEM_CIPHERTEXT_LEN)
                .ok_or(NoiseError::Truncated)?;
            let ciphertext = state.decrypt_and_hash(sealed)?;
            let mut shared = kem.decapsulate(&ciphertext).map_err(|_| NoiseError::Kem)?;
            state.mix_key(&shared);
            zeroize::Zeroize::zeroize(&mut shared);
            rest = &rest[SEALED_KEM_CIPHERTEXT_LEN..];
        }
        state.mix_dh(&self.local_static, &e)?; // se
        if psk_mode(self.protocol) {
            state.mix_key_and_hash(psk.unwrap_or(&[0; 32]));
        }
        let payload = state.decrypt_and_hash(rest)?;
        Ok((state.split(true), payload))
    }
}

/// The responder's state after reading the first message.
#[derive(Clone)]
pub struct Responder {
    protocol: &'static str,
    state: Symmetric,
    remote_ephemeral: [u8; 32],
    /// The initiator's KEM encapsulation key, in a hybrid handshake.
    remote_kem: Option<Vec<u8>>,
    /// The initiator's static public key, now authenticated.
    pub remote_static: [u8; 32],
    /// The first message's payload.
    pub payload: Vec<u8>,
}

impl std::fmt::Debug for Responder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Responder")
            .field("protocol", &self.protocol)
            .finish_non_exhaustive()
    }
}

impl Responder {
    /// Reads the first message with this side's static key.
    pub fn read(
        protocol: &'static str,
        prologue: &[u8],
        local_static: &PrivateKey,
        message: &[u8],
    ) -> Result<Self, NoiseError> {
        let mut state = Symmetric::new(protocol, prologue);
        state.mix_hash(&local_static.public()); // <- s
        let e = key_at(message, 0)?;
        state.mix_hash(&e); // -> e
        if psk_mode(protocol) {
            state.mix_key(&e);
        }
        state.mix_dh(local_static, &e)?; // es
        let mut at = KEY_LEN;
        let remote_kem = if hybrid(protocol) {
            let sealed = message
                .get(at..at + SEALED_KEM_KEY_LEN)
                .ok_or(NoiseError::Truncated)?;
            at += SEALED_KEM_KEY_LEN;
            Some(state.decrypt_and_hash(sealed)?)
        } else {
            None
        };
        let sealed_static = message
            .get(at..at + KEY_LEN + POLY1305_TAG_LEN)
            .ok_or(NoiseError::Truncated)?;
        let remote_static: [u8; 32] = state
            .decrypt_and_hash(sealed_static)?
            .try_into()
            .expect("key length");
        state.mix_dh(local_static, &remote_static)?; // ss
        let payload = state.decrypt_and_hash(&message[at + KEY_LEN + POLY1305_TAG_LEN..])?;
        Ok(Self {
            protocol,
            state,
            remote_ephemeral: e,
            remote_kem,
            remote_static,
            payload,
        })
    }

    /// Writes the second message to `out` and returns the transport keys.
    pub fn reply(
        self,
        ephemeral: &PrivateKey,
        psk: Option<&[u8; 32]>,
        payload: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<TransportKeys, NoiseError> {
        let mut state = self.state;
        let e = ephemeral.public();
        out.extend_from_slice(&e);
        state.mix_hash(&e);
        if psk_mode(self.protocol) {
            state.mix_key(&e);
        }
        state.mix_dh(ephemeral, &self.remote_ephemeral)?; // ee
        if let Some(remote_kem) = &self.remote_kem {
            // ekem1: a secret encapsulated to the initiator's KEM key.
            let (ciphertext, mut shared) =
                mlkem768_encapsulate(remote_kem).map_err(|_| NoiseError::Kem)?;
            state.encrypt_and_hash(&ciphertext, out);
            state.mix_key(&shared);
            zeroize::Zeroize::zeroize(&mut shared);
        }
        state.mix_dh(ephemeral, &self.remote_static)?; // se
        if psk_mode(self.protocol) {
            state.mix_key_and_hash(psk.unwrap_or(&[0; 32]));
        }
        state.encrypt_and_hash(payload, out);
        Ok(state.split(false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }
    fn key(s: &str) -> PrivateKey {
        PrivateKey::from_bytes(unhex(s).try_into().unwrap())
    }

    // Transport messages as Noise specifies them: little-endian nonces.
    fn transport(key: &[u8; 32], n: u64, plaintext: &[u8]) -> Vec<u8> {
        let mut nonce = [0; 12];
        nonce[4..].copy_from_slice(&n.to_le_bytes());
        let mut data = plaintext.to_vec();
        let tag = ChaCha20Poly1305::new(key).seal_in_place(&nonce, &mut data, &[]);
        data.extend_from_slice(&tag);
        data
    }

    struct Vector {
        protocol: &'static str,
        psk: Option<&'static str>,
        hash: &'static str,
        messages: [(&'static str, &'static str); 6],
    }

    // From the cacophony test vectors (as shipped with the `snow` crate).
    const PROLOGUE: &str = "4a6f686e2047616c74";
    const INIT_STATIC: &str = "e61ef9919cde45dd5f82166404bd08e38bceb5dfdfded0a34c8df7ed542214d1";
    const INIT_EPHEMERAL: &str = "893e28b9dc6ca8d611ab664754b8ceb7bac5117349a4439a6b0569da977c464a";
    const RESP_STATIC: &str = "4a3acbfdb163dec651dfa3194dece676d437029c62a408b4c5ea9114246e4893";
    const RESP_EPHEMERAL: &str = "bbdb4cdbd309f1a1f2e1456967fe288cadd6f712d65dc7b7793d5e63da6b375b";
    const VECTORS: [Vector; 2] = [
        Vector {
            protocol: IK,
            psk: None,
            hash: "48f3cb8bc9319da4ba1e9933991b1c4ed4034f1f126a76d3a1fbcfd7f94248d4",
            messages: [
                (
                    "4c756477696720766f6e204d69736573",
                    "ca35def5ae56cec33dc2036731ab14896bc4c75dbb07a61f879f8e3afa4c79440b03ddc7aac5123d06a1b23b71670e32e76c28239a7ca4ac8f784de7e44c1adbfc6e83fef7352a58d9d56157400c0a737b1d171ce368229c7b752ac25b8faf4eca690f6d896f543be02c996ab2b86b76",
                ),
                (
                    "4d757272617920526f746862617264",
                    "95ebc60d2b1fa672c1f46a8aa265ef51bfe38e7ccb39ec5be34069f144808843d9b5a8927f0ac9655ef76833bc7e5561f42e691ac8404efd6fbd6308b6a27c",
                ),
                (
                    "462e20412e20486179656b",
                    "2c256ed08fcd08c2980f954ee4beaccb61c9581340f5dd2fd1cf3b",
                ),
                (
                    "4361726c204d656e676572",
                    "d6033f70eee20945c7c9dba304e397ee3b284ff5e00fd9efb095d3",
                ),
                (
                    "4a65616e2d426170746973746520536179",
                    "a9c068ca5d8babf72560652d8e851adbfac35c8a66e810d560863173e96adf4cfe",
                ),
                (
                    "457567656e2042f6686d20766f6e2042617765726b",
                    "2a09d8f459e5927e40fdd2eddc99bdafb04e13a26f145cb5cfe9e6ba34c94331ebc17d5156",
                ),
            ],
        },
        Vector {
            protocol: IKPSK2,
            psk: Some("54686973206973206d7920417573747269616e20706572737065637469766521"),
            hash: "f5191b875290abcd41347ac3622d9679688a7e980229cb937ef748336cfde0e5",
            messages: [
                (
                    "4c756477696720766f6e204d69736573",
                    "ca35def5ae56cec33dc2036731ab14896bc4c75dbb07a61f879f8e3afa4c7944001e21de9f98ddd8e2ad57527207feb56253c9c94a9e496782ecfcb2a75fbcaf1b52948cc48daefe660c62119ab5000980c84831215f2441eba616548e832985464cf17e51ee93109008399a21f7e13f",
                ),
                (
                    "4d757272617920526f746862617264",
                    "95ebc60d2b1fa672c1f46a8aa265ef51bfe38e7ccb39ec5be34069f144808843cb765f2caef0751b8f007572dab0322217755c0632f365717edbf34d33e87a",
                ),
                (
                    "462e20412e20486179656b",
                    "8153ca9833bc3c1b91a7e66e5f4d4f5b59bf9e64c2f20d15f0bba7",
                ),
                (
                    "4361726c204d656e676572",
                    "07af0c9c86e1b4e80f36b04ff7688d51141af3debd0332f0a705ef",
                ),
                (
                    "4a65616e2d426170746973746520536179",
                    "6ab1467c0448cc78394494abaaf23afce0e234315d6e2624dcbfa8a21c1c4d073d",
                ),
                (
                    "457567656e2042f6686d20766f6e2042617765726b",
                    "dfc346c0d2296ae6cf1acf6f12b8456a1dba228cf8d8b774aacf1c47fc53aa80ebc7a4c292",
                ),
            ],
        },
    ];

    #[test]
    fn cacophony_vectors() {
        for vector in VECTORS {
            let psk: Option<[u8; 32]> = vector.psk.map(|p| unhex(p).try_into().unwrap());
            let prologue = unhex(PROLOGUE);
            let resp_static = key(RESP_STATIC);
            let mut first = Vec::new();
            let initiator = Initiator::start(
                vector.protocol,
                &prologue,
                &key(INIT_STATIC),
                &resp_static.public(),
                key(INIT_EPHEMERAL),
                &unhex(vector.messages[0].0),
                &mut first,
            )
            .unwrap();
            assert_eq!(first, unhex(vector.messages[0].1), "{}", vector.protocol);

            let responder =
                Responder::read(vector.protocol, &prologue, &resp_static, &first).unwrap();
            assert_eq!(responder.payload, unhex(vector.messages[0].0));
            assert_eq!(responder.remote_static, key(INIT_STATIC).public());
            let mut second = Vec::new();
            let resp_keys = responder
                .reply(
                    &key(RESP_EPHEMERAL),
                    psk.as_ref(),
                    &unhex(vector.messages[1].0),
                    &mut second,
                )
                .unwrap();
            assert_eq!(second, unhex(vector.messages[1].1), "{}", vector.protocol);

            let (init_keys, payload) = initiator.finish(&second, psk.as_ref()).unwrap();
            assert_eq!(payload, unhex(vector.messages[1].0));
            assert_eq!(init_keys.hash.to_vec(), unhex(vector.hash));
            assert_eq!(resp_keys.hash, init_keys.hash);
            assert_eq!(init_keys.send, resp_keys.recv);
            assert_eq!(init_keys.recv, resp_keys.send);

            // Transport messages alternate, starting with the initiator.
            for (i, (payload, ciphertext)) in vector.messages[2..].iter().enumerate() {
                let n = (i / 2) as u64;
                let key = if i % 2 == 0 {
                    &init_keys.send
                } else {
                    &resp_keys.send
                };
                assert_eq!(transport(key, n, &unhex(payload)), unhex(ciphertext));
            }
        }
    }

    #[test]
    fn hybrid_round_trip_and_tampering() {
        let (initiator_static, responder_static) = (PrivateKey::generate(), PrivateKey::generate());
        let mut first = Vec::new();
        let initiator = Initiator::start(
            IKHFS_PSK2,
            b"prologue",
            &initiator_static,
            &responder_static.public(),
            PrivateKey::generate(),
            b"timestamp",
            &mut first,
        )
        .unwrap();
        assert_eq!(first.len(), INITIATION_LEN + SEALED_KEM_KEY_LEN + 9);
        // The classic pattern cannot read it, nor a changed KEM key.
        assert!(Responder::read(IKPSK2, b"prologue", &responder_static, &first).is_err());
        let mut bad = first.clone();
        bad[40] ^= 1;
        assert!(Responder::read(IKHFS_PSK2, b"prologue", &responder_static, &bad).is_err());
        let responder =
            Responder::read(IKHFS_PSK2, b"prologue", &responder_static, &first).unwrap();
        assert_eq!(responder.remote_static, initiator_static.public());
        assert_eq!(responder.payload, b"timestamp");
        let mut second = Vec::new();
        let responder_keys = responder
            .clone()
            .reply(&PrivateKey::generate(), None, b"", &mut second)
            .unwrap();
        assert_eq!(second.len(), RESPONSE_LEN + SEALED_KEM_CIPHERTEXT_LEN);
        let mut bad = second.clone();
        bad[100] ^= 1;
        assert!(initiator.finish(&bad, None).is_err(), "changed ciphertext");
        let (initiator_keys, _) = initiator.finish(&second, None).unwrap();
        assert_eq!(initiator_keys.send, responder_keys.recv);
        assert_eq!(initiator_keys.recv, responder_keys.send);
        // A fresh encapsulation gives different keys.
        let mut other = Vec::new();
        let other_keys = responder
            .reply(&PrivateKey::generate(), None, b"", &mut other)
            .unwrap();
        assert_ne!(other_keys.send, responder_keys.send);
    }

    #[test]
    fn rejects_tampering_and_wrong_keys() {
        let resp_static = PrivateKey::generate();
        let init_static = PrivateKey::generate();
        let mut first = Vec::new();
        let initiator = Initiator::start(
            IK,
            b"p",
            &init_static,
            &resp_static.public(),
            PrivateKey::generate(),
            &[],
            &mut first,
        )
        .unwrap();
        assert_eq!(first.len(), INITIATION_LEN);
        assert_eq!(
            Responder::read(IK, b"other", &resp_static, &first).unwrap_err(),
            NoiseError::Authentication
        );
        assert_eq!(
            Responder::read(IK, b"p", &PrivateKey::generate(), &first).unwrap_err(),
            NoiseError::Authentication
        );
        assert_eq!(
            Responder::read(IK, b"p", &resp_static, &first[..40]).unwrap_err(),
            NoiseError::Truncated
        );
        let responder = Responder::read(IK, b"p", &resp_static, &first).unwrap();
        let mut second = Vec::new();
        responder
            .reply(&PrivateKey::generate(), None, &[], &mut second)
            .unwrap();
        assert_eq!(second.len(), RESPONSE_LEN);
        let mut forged = second.clone();
        forged[40] ^= 1;
        assert_eq!(
            initiator.finish(&forged, None).unwrap_err(),
            NoiseError::Authentication
        );
        // A forged response leaves the initiator able to accept the real one.
        initiator.finish(&second, None).unwrap();
        assert_eq!(
            initiator.finish(&[0; 10], None).unwrap_err(),
            NoiseError::Truncated
        );
    }
}
