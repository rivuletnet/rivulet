//! Traffic keys and header masking. The handshake shares one cipher across
//! the client flight and server reply, then the two directions are independent.
use rivulet_tls::crypto::{self, Aes256Gcm, AesBlock, CryptoError};
use std::io;
use zeroize::Zeroizing;

pub(super) const TAG: usize = crypto::AES_GCM_TAG_LEN;
pub(super) const SERVER_HELLO: [u8; 12] = [0xff; 12];

pub(super) fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

pub(super) fn failure(error: CryptoError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

pub(super) struct Cipher {
    key: Aes256Gcm,
    counter: u64,
}

impl Cipher {
    pub(super) fn new(context: &[u8], secret: &[u8]) -> io::Result<Self> {
        let key = Zeroizing::new(crypto::blake3_derive_binary(context, secret));
        Ok(Self {
            key: Aes256Gcm::new(&key[..]).map_err(failure)?,
            counter: 0,
        })
    }

    fn nonce(&mut self) -> io::Result<[u8; 12]> {
        // The wire counter is 96 bits. Fail closed before reusing a nonce.
        self.counter = self
            .counter
            .checked_add(1)
            .ok_or_else(|| invalid("record limit reached"))?;
        let mut nonce = [0; 12];
        nonce[4..].copy_from_slice(&self.counter.to_be_bytes());
        Ok(nonce)
    }

    pub(super) fn append(&mut self, out: &mut Vec<u8>, bytes: &[u8]) -> io::Result<()> {
        let nonce = self.nonce()?;
        let start = out.len();
        out.resize(start + bytes.len() + TAG, 0);
        self.key
            .seal_to(&nonce, bytes, &[], &mut out[start..])
            .map_err(failure)
    }

    pub(super) fn seal(&mut self, bytes: &mut [u8], aad: &[u8]) -> io::Result<[u8; TAG]> {
        let nonce = self.nonce()?;
        let mut tag = [0; TAG];
        self.key
            .seal_in_place(&nonce, bytes, &mut tag, aad)
            .map_err(failure)?;
        Ok(tag)
    }

    pub(super) fn decrypt(&mut self, bytes: &mut [u8], aad: &[u8]) -> io::Result<()> {
        let at = bytes
            .len()
            .checked_sub(TAG)
            .ok_or_else(|| invalid("truncated AEAD record"))?;
        let (payload, tag) = bytes.split_at_mut(at);
        let nonce = self.nonce()?;
        self.key
            .open_in_place(&nonce, payload, tag, aad)
            .map_err(failure)
    }

    pub(super) fn open<const N: usize>(
        &mut self,
        bytes: &[u8],
        peer_hello: bool,
    ) -> io::Result<[u8; N]> {
        let nonce = if peer_hello {
            SERVER_HELLO
        } else {
            self.nonce()?
        };
        let mut out = [0; N];
        self.key
            .open_to(&nonce, bytes, &[], &mut out)
            .map_err(failure)?;
        Ok(out)
    }
}

/// AES-256-CTR on the selected header bytes only. A caller can fetch a
/// header mask once and keep it while a fragmented record is being read.
pub(super) struct Mask {
    key: AesBlock,
    counter: u128,
    stream: [u8; 16],
    index: usize,
}

impl Mask {
    pub(super) fn new(secret: &[u8], iv: &[u8; 16]) -> io::Result<Box<Self>> {
        let mut key = Zeroizing::new([0; 32]);
        crypto::blake3_derive_key("VLESS", &[secret], &mut key[..]);
        Ok(Box::new(Self {
            key: AesBlock::new(&key[..]).map_err(failure)?,
            counter: u128::from_be_bytes(*iv),
            stream: [0; 16],
            index: 16,
        }))
    }

    pub(super) fn apply(&mut self, bytes: &mut [u8]) {
        for byte in bytes {
            if self.index == 16 {
                self.stream = self.counter.to_be_bytes();
                self.key.encrypt_block(&mut self.stream);
                self.counter = self.counter.wrapping_add(1);
                self.index = 0;
            }
            *byte ^= self.stream[self.index];
            self.index += 1;
        }
    }
}
