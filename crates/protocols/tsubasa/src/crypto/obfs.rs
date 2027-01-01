//! Section 7 wraps the entire datagram, including the handshake and AEAD tag.
use super::invalid;
use rivulet_tls::crypto::{AesBlock, random, sha256};
use std::borrow::Cow;
use std::io;
use std::sync::Arc;
use zeroize::Zeroizing;

const PREFIX: usize = 5;
const WRAPPER: usize = PREFIX + 12;

#[derive(Clone)]
pub(super) struct Obfs(Option<Arc<AesBlock>>);

impl Obfs {
    pub(super) fn new(psk: &[u8; 32], enabled: bool) -> io::Result<Self> {
        if !enabled {
            return Ok(Self(None));
        }
        let key = Zeroizing::new(sha256(&[b"tsubasa-obfs-v1\0", psk]));
        let cipher = AesBlock::new(&key[..]).map_err(io::Error::other)?;
        Ok(Self(Some(Arc::new(cipher))))
    }

    // §7.1 uses the first sealed bytes instead of an explicit nonce.
    pub(super) fn mask(&self, packet: &mut [u8]) {
        if let Some(key) = &self.0 {
            let mut sample = [0; 16];
            sample[..12].copy_from_slice(&packet[8..20]);
            key.encrypt_block(&mut sample);
            for (byte, mask) in packet[..8].iter_mut().zip(sample) {
                *byte ^= mask;
            }
        }
    }

    pub(super) fn unmask<'a>(&self, mut packet: &'a [u8]) -> io::Result<Cow<'a, [u8]>> {
        if self.0.is_none() {
            return Ok(Cow::Borrowed(packet));
        }
        if let [23, 3, 3, a, b, body @ ..] = packet
            && usize::from(u16::from_be_bytes([*a, *b])) == body.len()
        {
            packet = body;
        }
        if packet.len() < 25 {
            return Err(invalid("short Tsubasa obfs packet"));
        }
        let mut packet = packet.to_vec();
        self.mask(&mut packet);
        Ok(Cow::Owned(packet))
    }

    pub(super) fn encode(
        &self,
        len: usize,
        write: impl FnOnce(&mut [u8]) -> io::Result<()>,
    ) -> io::Result<Vec<u8>> {
        let Some(key) = &self.0 else {
            let mut packet = vec![0; len];
            write(&mut packet)?;
            return Ok(packet);
        };
        let mut packet = vec![0; WRAPPER + len];
        let (wrapper, body) = packet.split_at_mut(WRAPPER);
        random(wrapper);
        write(body)?;
        apply_ctr(key, &wrapper[PREFIX..], body);
        Ok(packet)
    }

    pub(super) fn decode<'a>(&self, packet: &'a [u8]) -> io::Result<Cow<'a, [u8]>> {
        let Some(key) = &self.0 else {
            return Ok(Cow::Borrowed(packet));
        };
        let (wrapper, body) = packet
            .split_at_checked(WRAPPER)
            .ok_or_else(|| invalid("short Tsubasa obfs wrapper"))?;
        let mut body = body.to_vec();
        apply_ctr(key, &wrapper[PREFIX..], &mut body);
        Ok(Cow::Owned(body))
    }
}

// A UDP datagram uses far fewer than 2^32 AES blocks.
fn apply_ctr(key: &AesBlock, nonce: &[u8], body: &mut [u8]) {
    for (i, chunk) in body.chunks_mut(16).enumerate() {
        let mut block = [0; 16];
        block[..12].copy_from_slice(nonce);
        block[12..].copy_from_slice(&(i as u32).to_be_bytes());
        key.encrypt_block(&mut block);
        for (byte, mask) in chunk.iter_mut().zip(block) {
            *byte ^= mask;
        }
    }
}
