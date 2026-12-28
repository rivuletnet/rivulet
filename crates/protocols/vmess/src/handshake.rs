//! VMess AEAD authentication (V2Fly, VMess protocol, sections "Client
//! Request" and "Server Response"). No legacy authentication fallback.
use crate::{
    record,
    settings::{Options, Security},
};
use rivulet_core::{
    addr::{Target, wire},
    buf::{Buf, BufPool},
    stream::Duplex,
};
use rivulet_tls::crypto::{Aes128Gcm, AesBlock, hmac_sha256, md5, random, sha256};
use rivulet_transport::lazy::{self, Handshake, Response};
use std::{
    io,
    time::{SystemTime, UNIX_EPOCH},
};
use zeroize::Zeroizing;

const TAG: usize = 16;
const HEADER_FIXED: usize = 38;
const MAX_HEADER: usize = HEADER_FIXED + wire::MAX_LEN + 15 + 4;
type Secret = Zeroizing<[u8; 16]>;

pub(crate) enum Command<'a> {
    Tcp(&'a Target),
    Udp(&'a Target),
    Mux,
}

/// VMess nests HMAC *functions*, each using the previous HMAC as its
/// hash. Each label is at most a block and a path has at most 3 labels.
fn derive(secret: &[u8; 16], path: &[&[u8]]) -> Zeroizing<[u8; 32]> {
    fn nested(message: &[u8], path: &[&[u8]]) -> Zeroizing<[u8; 32]> {
        let Some((&label, rest)) = path.split_last() else {
            return Zeroizing::new(hmac_sha256(b"VMess AEAD KDF", message));
        };
        let mut block = Zeroizing::new([0x36; 3 * 64 + 32]);
        for (slot, key) in block[..64].iter_mut().zip(label) {
            *slot ^= key;
        }
        block[64..64 + message.len()].copy_from_slice(message);
        let inner = nested(&block[..64 + message.len()], rest);
        for b in &mut block[..64] {
            *b ^= 0x36 ^ 0x5c;
        }
        block[64..96].copy_from_slice(&inner[..]);
        nested(&block[..96], rest)
    }
    nested(secret, path)
}

#[derive(Clone)]
pub(crate) struct Key(Secret);

impl Key {
    pub fn new(uuid: &[u8; 16]) -> Self {
        Self(Zeroizing::new(md5(&[
            uuid,
            b"c48619fe-8f02-49e0-b9e9-edf763e17e21",
        ])))
    }

    fn auth_id(&self) -> [u8; 16] {
        let mut id = [0; 16];
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        id[..8].copy_from_slice(&now.to_be_bytes());
        random(&mut id[8..12]);
        let crc = crc32fast::hash(&id[..12]);
        id[12..].copy_from_slice(&crc.to_be_bytes());
        let key = derive(&self.0, &[b"AES Auth ID Encryption"]);
        AesBlock::new(&key[..16])
            .expect("AES-128 key")
            .encrypt_block(&mut id);
        id
    }

    fn seal(&self, header: &mut [u8]) -> Vec<u8> {
        let id = self.auth_id();
        let mut salt = [0; 8];
        random(&mut salt);
        let encrypt = |key_label: &[u8], nonce_label: &[u8], data: &mut [u8]| {
            let key = derive(&self.0, &[key_label, &id, &salt]);
            let nonce = derive(&self.0, &[nonce_label, &id, &salt]);
            let mut tag = [0; TAG];
            Aes128Gcm::new(&key[..16])
                .expect("AES-128 key")
                .seal_in_place(
                    nonce.first_chunk().expect("96-bit nonce"),
                    data,
                    &mut tag,
                    &id,
                )
                .expect("fixed AES-GCM parameters");
            tag
        };
        let mut len = (header.len() as u16).to_be_bytes();
        let len_tag = encrypt(
            b"VMess Header AEAD Key_Length",
            b"VMess Header AEAD Nonce_Length",
            &mut len,
        );
        let tag = encrypt(b"VMess Header AEAD Key", b"VMess Header AEAD Nonce", header);
        [&id[..], &len, &len_tag, &salt, header, &tag].concat()
    }
}

struct Request {
    header: Vec<u8>,
    pool: BufPool,
    headroom: usize,
    tailroom: usize,
}

impl Handshake for Request {
    fn headroom(&self) -> usize {
        self.header.len()
    }

    fn request(&mut self, early: Option<Buf>) -> io::Result<Vec<Buf>> {
        let header = std::mem::take(&mut self.header);
        if let Some(mut buf) = early {
            if buf.headroom() >= self.headroom + header.len() && buf.prepend(&header) {
                return Ok(vec![buf]);
            }
            let mut out = self.pool.allocate(
                self.headroom,
                header.len() + buf.as_slice().len(),
                self.tailroom,
            );
            out.append(&header);
            out.append(buf.as_slice());
            return Ok(vec![out]);
        }
        let mut out = self
            .pool
            .allocate(self.headroom, header.len(), self.tailroom);
        out.append(&header);
        Ok(vec![out])
    }
}

struct Reply {
    key: Secret,
    iv: Secret,
    marker: u8,
    length: Option<usize>,
}

impl Reply {
    fn decrypt(&self, key_label: &[u8], nonce_label: &[u8], input: &[u8]) -> io::Result<Vec<u8>> {
        let key = derive(&self.key, &[key_label]);
        let nonce = derive(&self.iv, &[nonce_label]);
        let mut data = input[..input.len() - TAG].to_vec();
        let tag = &input[data.len()..];
        Aes128Gcm::new(&key[..16])
            .expect("AES-128 key")
            .open_in_place(
                nonce.first_chunk().expect("96-bit nonce"),
                &mut data,
                tag,
                &[],
            )
            .map_err(|_| invalid("VMess response authentication failed"))?;
        Ok(data)
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

impl Response for Reply {
    fn parse(&mut self, data: &[u8]) -> io::Result<Option<usize>> {
        const PREFIX: usize = 2 + TAG;
        if data.len() < PREFIX {
            return Ok(None);
        }
        let length = match self.length {
            Some(n) => n,
            None => {
                let raw = self.decrypt(
                    b"AEAD Resp Header Len Key",
                    b"AEAD Resp Header Len IV",
                    &data[..PREFIX],
                )?;
                let n = u16::from_be_bytes([raw[0], raw[1]]) as usize;
                if !(4..=4 + 255).contains(&n) {
                    return Err(invalid("invalid VMess response length"));
                }
                self.length = Some(n);
                n
            }
        };
        let end = PREFIX + length + TAG;
        if data.len() < end {
            return Ok(None);
        }
        let response = self.decrypt(
            b"AEAD Resp Header Key",
            b"AEAD Resp Header IV",
            &data[PREFIX..end],
        )?;
        if response[0] != self.marker || usize::from(response[3]) + 4 != length {
            return Err(invalid("invalid VMess response header"));
        }
        Ok(Some(end))
    }

    fn limit(&self) -> usize {
        2 + TAG + 4 + 255 + TAG
    }
}

fn fnv1a(data: &[u8]) -> u32 {
    data.iter().fold(0x811c_9dc5, |h, &b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    })
}

fn reply_material(secret: &[u8; 16]) -> Secret {
    let digest = Zeroizing::new(sha256(&[secret]));
    Zeroizing::new(*digest.first_chunk().expect("SHA-256 output"))
}

pub(crate) fn connect(
    stream: Duplex,
    command_key: &Key,
    mut options: Options,
    command: Command<'_>,
    pool: BufPool,
) -> Duplex {
    // "zero" means unframed plaintext. Native datagrams still need
    // record boundaries, so use framed plaintext for command 2.
    if matches!(command, Command::Udp(_)) && options.security == Security::Raw {
        options.security = Security::Plain;
    }
    let mut header = Zeroizing::new([0; MAX_HEADER]);
    header[0] = 1;
    random(&mut header[1..=35]);
    let iv = Zeroizing::new(*header[1..17].first_chunk::<16>().unwrap());
    let key = Zeroizing::new(*header[17..33].first_chunk::<16>().unwrap());
    let response = Reply {
        key: reply_material(&key),
        iv: reply_material(&iv),
        marker: header[33],
        length: None,
    };
    let padding = usize::from(header[35] >> 4);
    let (flags, code) = match options.security {
        Security::Aes => (0x05, 3),
        Security::ChaCha => (0x05, 4),
        Security::Plain => (0x01, 5),
        Security::Raw => (0x00, 5),
    };
    header[34] = flags | if options.padding { 0x08 } else { 0 };
    header[35] = (header[35] & 0xf0) | code;
    let (cmd, target) = match command {
        Command::Tcp(target) => (1, Some(target)),
        Command::Udp(target) => (2, Some(target)),
        Command::Mux => (3, None),
    };
    header[37] = cmd;
    let mut end = HEADER_FIXED;
    if let Some(target) = target {
        end += wire::encode(wire::MUX_COOL, target, &mut header[end..]);
    }
    random(&mut header[end..end + padding]);
    end += padding;
    let checksum = fnv1a(&header[..end]);
    header[end..end + 4].copy_from_slice(&checksum.to_be_bytes());
    let request = Request {
        header: command_key.seal(&mut header[..end + 4]),
        pool: pool.clone(),
        headroom: stream.send.headroom(),
        tailroom: stream.send.tailroom(),
    };
    let tx = record::Codec::new(options, &key, &iv);
    let rx = record::Codec::new(options, &response.key, &response.iv);
    let lower = lazy::connect(stream, request, response, pool.clone());
    if options.security == Security::Raw {
        lower
    } else {
        record::wrap(lower, tx, rx, pool)
    }
}
