//! The TCP wire format without I/O: the request and response headers and
//! the length-prefixed AEAD chunks of SIP004 and SIP022.
//!
//! ```text
//! AEAD request:   salt | chunk(address + data) | chunk(data) ...
//! 2022 request:   salt | identity headers | seal(type 0, timestamp, n)
//!                 | seal(address, padding length, padding, data; n bytes) | chunk(data) ...
//! 2022 response:  salt | seal(type 1, timestamp, request salt, n) | seal(data; n bytes) | chunk(data) ...
//! chunk(d):       seal(len(d) as u16) | seal(d)
//! ```
//!
//! Each direction has its own session key, derived from the key and that
//! direction's salt, and a nonce counter starting at zero that every seal
//! or open advances.
use crate::key::{Counter, Keys, Method, TAG_LEN, session_aead};
use rivulet_core::{
    addr::{Target, wire},
    buf::Buf,
};
use rivulet_tls::crypto::random;
use std::{fmt, sync::Arc};

/// Largest padding of a 2022 request without data.
pub const MAX_PADDING: usize = 900;
/// Largest difference between a 2022 header's timestamp and our clock, in
/// seconds.
pub const TIMESTAMP_TOLERANCE: u64 = 30;
/// A sealed chunk length: two bytes and a tag.
pub const LENGTH_BLOCK: usize = 2 + TAG_LEN;

const CLIENT_STREAM: u8 = 0;
const SERVER_STREAM: u8 = 1;
/// Type, timestamp and length of a 2022 request header.
const REQUEST_FIXED: usize = 1 + 8 + 2;

/// The current Unix time in seconds.
pub(crate) fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// A received stream the client must not accept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TcpError {
    /// A header or chunk failed authentication: another key, or tampering.
    Authentication,
    /// A 2022 response header of another stream type.
    StreamType(u8),
    /// A 2022 response header too far from our clock.
    Timestamp {
        /// The header's time.
        sent: u64,
        /// Ours.
        now: u64,
    },
    /// A 2022 response to another request (a replayed response).
    RequestSalt,
    /// An AEAD chunk length above the method's limit.
    ChunkTooLong(usize),
}

impl fmt::Display for TcpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Authentication => {
                f.write_str("authentication failed (wrong password or method?)")
            }
            Self::StreamType(t) => write!(f, "response header of stream type {t}"),
            Self::Timestamp { sent, now } => write!(
                f,
                "response timestamp {sent} is {} s from our clock",
                sent.abs_diff(*now)
            ),
            Self::RequestSalt => f.write_str("response to another request (replayed?)"),
            Self::ChunkTooLong(n) => write!(f, "chunk of {n} bytes exceeds the limit"),
        }
    }
}

impl std::error::Error for TcpError {}

/// `target` in the SOCKS layout, which requests and datagrams carry.
pub(crate) fn wire_vec(target: &Target) -> Vec<u8> {
    let mut out = Vec::with_capacity(wire::encoded_len(target));
    wire::encode_to_vec(wire::SOCKS, target, &mut out);
    out
}

/// Random padding length for a 2022 request without data.
pub(crate) fn random_padding() -> usize {
    let mut b = [0u8; 2];
    random(&mut b);
    1 + usize::from(u16::from_le_bytes(b)) % MAX_PADDING
}

/// The upstream direction: the request, then data chunks.
pub struct Encoder {
    keys: Arc<Keys>,
    salt: Box<[u8]>,
    sealer: Counter,
    /// The encoded target, until the request goes out.
    request: Option<Vec<u8>>,
}

impl fmt::Debug for Encoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Encoder")
            .field("method", &self.keys.method)
            .field("request_pending", &self.request.is_some())
            .finish_non_exhaustive()
    }
}

impl Encoder {
    /// A stream to `target` with a random salt.
    pub fn new(keys: Arc<Keys>, target: &Target) -> Self {
        let mut salt = vec![0; keys.method.key_len()];
        random(&mut salt);
        Self::with_salt(keys, target, &salt)
    }

    /// A stream to `target` with the given salt (of the key length).
    pub fn with_salt(keys: Arc<Keys>, target: &Target, salt: &[u8]) -> Self {
        assert_eq!(salt.len(), keys.method.key_len());
        Self {
            sealer: Counter::new(session_aead(keys.method, &keys.key, salt)),
            salt: salt.into(),
            request: Some(wire_vec(target)),
            keys,
        }
    }

    /// The salt, which a 2022 response must echo.
    pub fn salt(&self) -> &[u8] {
        &self.salt
    }

    /// Whether the request is still to be sent.
    pub fn request_pending(&self) -> bool {
        self.request.is_some()
    }

    fn method(&self) -> Method {
        self.keys.method
    }

    /// Bytes of payload the request itself carries with the address (and
    /// padding), out of `len`.
    fn first_part(&self, len: usize, padding: usize) -> usize {
        let Some(address) = &self.request else {
            return 0;
        };
        let room = if self.method().is_2022() {
            self.method().max_chunk() - address.len() - 2 - padding
        } else {
            self.method().max_chunk() - address.len()
        };
        len.min(room)
    }

    fn chunks_len(&self, len: usize) -> usize {
        let max = self.method().max_chunk();
        len.div_ceil(max) * LENGTH_BLOCK + len + len.div_ceil(max) * TAG_LEN
    }

    /// Bytes [`Encoder::encode_into`] writes for `len` bytes of payload.
    /// `padding` counts only while the request is pending on a 2022 method
    /// (it must be at most [`MAX_PADDING`]).
    pub fn encoded_len(&self, len: usize, padding: usize) -> usize {
        let Some(address) = &self.request else {
            return self.chunks_len(len);
        };
        let method = self.method();
        let first = self.first_part(len, padding);
        let head = if method.is_2022() {
            self.salt.len()
                + self.keys.identity_count() * crate::key::EIH_LEN
                + REQUEST_FIXED
                + TAG_LEN
                + address.len()
                + 2
                + padding
                + first
                + TAG_LEN
        } else {
            self.salt.len() + LENGTH_BLOCK + address.len() + first + TAG_LEN
        };
        head + self.chunks_len(len - first)
    }

    /// Encodes `payload`, preceded by the request while it is pending,
    /// into `out` of exactly [`Encoder::encoded_len`] bytes. `now` is the
    /// Unix time a 2022 request header carries.
    pub fn encode_into(&mut self, payload: &[u8], padding: usize, now: u64, out: &mut [u8]) {
        assert_eq!(out.len(), self.encoded_len(payload.len(), padding));
        let mut at = 0;
        let mut rest = payload;
        let first = self.first_part(payload.len(), padding);
        if let Some(address) = self.request.take() {
            let method = self.method();
            out[..self.salt.len()].copy_from_slice(&self.salt);
            at += self.salt.len();
            if method.is_2022() {
                let mut eih = Vec::with_capacity(self.keys.identity_count() * 16);
                self.keys.tcp_identity_headers(&self.salt, &mut eih);
                out[at..at + eih.len()].copy_from_slice(&eih);
                at += eih.len();
                let var_len = address.len() + 2 + padding + first;
                let fixed = &mut out[at..at + REQUEST_FIXED + TAG_LEN];
                fixed[0] = CLIENT_STREAM;
                fixed[1..9].copy_from_slice(&now.to_be_bytes());
                fixed[9..11].copy_from_slice(&(var_len as u16).to_be_bytes());
                self.sealer.seal(fixed);
                at += REQUEST_FIXED + TAG_LEN;
                let var = &mut out[at..at + var_len + TAG_LEN];
                var[..address.len()].copy_from_slice(&address);
                let mut v = address.len();
                var[v..v + 2].copy_from_slice(&(padding as u16).to_be_bytes());
                v += 2;
                var[v..v + padding].fill(0);
                v += padding;
                var[v..v + first].copy_from_slice(&payload[..first]);
                self.sealer.seal(var);
                at += var_len + TAG_LEN;
            } else {
                let len = address.len() + first;
                let block = &mut out[at..at + LENGTH_BLOCK];
                block[..2].copy_from_slice(&(len as u16).to_be_bytes());
                self.sealer.seal(block);
                at += LENGTH_BLOCK;
                let chunk = &mut out[at..at + len + TAG_LEN];
                chunk[..address.len()].copy_from_slice(&address);
                chunk[address.len()..len].copy_from_slice(&payload[..first]);
                self.sealer.seal(chunk);
                at += len + TAG_LEN;
            }
            rest = &payload[first..];
        }
        for piece in rest.chunks(self.method().max_chunk()) {
            let block = &mut out[at..at + LENGTH_BLOCK];
            block[..2].copy_from_slice(&(piece.len() as u16).to_be_bytes());
            self.sealer.seal(block);
            at += LENGTH_BLOCK;
            let chunk = &mut out[at..at + piece.len() + TAG_LEN];
            chunk[..piece.len()].copy_from_slice(piece);
            self.sealer.seal(chunk);
            at += piece.len() + TAG_LEN;
        }
        debug_assert_eq!(at, out.len());
    }

    /// Encodes `payload` (with the request while it is pending; a 2022
    /// request without data gets random padding) into a new vector.
    pub fn encode(&mut self, payload: &[u8]) -> Vec<u8> {
        let padding = self.padding_for(payload.len());
        let mut out = vec![0; self.encoded_len(payload.len(), padding)];
        self.encode_into(payload, padding, unix_now(), &mut out);
        out
    }

    /// The padding a write of `len` bytes gets: random for a 2022 request
    /// without data, else none.
    pub fn padding_for(&self, len: usize) -> usize {
        if self.request.is_some() && self.method().is_2022() && len == 0 {
            random_padding()
        } else {
            0
        }
    }

    /// Seals `buf`'s payload as one chunk where it lies: the sealed length
    /// goes into the headroom and the tag into the tailroom. Returns false,
    /// leaving `buf` unchanged, when that is not possible: the request is
    /// pending, the payload is empty or above one chunk, or the room is
    /// missing.
    pub fn seal_in_place(&mut self, buf: &mut Buf) -> bool {
        let len = buf.as_slice().len();
        if self.request.is_some()
            || len == 0
            || len > self.method().max_chunk()
            || buf.headroom() < LENGTH_BLOCK
            || buf.tailroom() < TAG_LEN
        {
            return false;
        }
        let mut block = [0u8; LENGTH_BLOCK];
        block[..2].copy_from_slice(&(len as u16).to_be_bytes());
        self.sealer.seal(&mut block);
        buf.append_zeroed(TAG_LEN).expect("tailroom checked");
        self.sealer.seal(buf.as_mut_slice());
        assert!(buf.prepend(&block), "headroom checked");
        true
    }
}

/// What the decoder needs next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    /// A header of this many bytes, for [`Decoder::head`].
    Head(usize),
    /// A sealed body of this many bytes (payload and tag), for
    /// [`Decoder::open_body`].
    Body(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// The salt (AEAD) or the whole 2022 response header.
    Start,
    Length,
    Body(usize),
}

/// The downstream direction.
pub struct Decoder {
    keys: Arc<Keys>,
    /// 2022: the salt of our request, which the response must echo.
    request_salt: Box<[u8]>,
    opener: Option<Counter>,
    state: State,
    /// Something from the server authenticated.
    authenticated: bool,
}

impl fmt::Debug for Decoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Decoder")
            .field("method", &self.keys.method)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

impl Decoder {
    /// Decodes the response to the request sent with `request_salt`.
    pub fn new(keys: Arc<Keys>, request_salt: &[u8]) -> Self {
        Self {
            keys,
            request_salt: request_salt.into(),
            opener: None,
            state: State::Start,
            authenticated: false,
        }
    }

    /// Whether anything from the server has authenticated yet. A failure
    /// before that means the server uses another key (or method); after,
    /// tampering.
    pub fn authenticated(&self) -> bool {
        self.authenticated
    }

    /// What to feed next.
    pub fn need(&self) -> Need {
        let method = self.keys.method;
        match self.state {
            State::Start if method.is_2022() => {
                Need::Head(method.key_len() + 1 + 8 + method.key_len() + 2 + TAG_LEN)
            }
            State::Start => Need::Head(method.key_len()),
            State::Length => Need::Head(LENGTH_BLOCK),
            State::Body(n) => Need::Body(n + TAG_LEN),
        }
    }

    /// Whether the stream may end here: nothing received yet, or between
    /// chunks.
    pub fn at_boundary(&self) -> bool {
        matches!(self.state, State::Start | State::Length)
    }

    /// Takes the header [`Decoder::need`] asked for (exactly that many
    /// bytes), checking a 2022 response's timestamp against `now`.
    pub fn head(&mut self, bytes: &[u8], now: u64) -> Result<(), TcpError> {
        self.head_with_clock(bytes, || now)
    }

    /// Reads the clock only when the header has a timestamp to check.
    pub(crate) fn head_with_clock(
        &mut self,
        bytes: &[u8],
        now: impl FnOnce() -> u64,
    ) -> Result<(), TcpError> {
        let Need::Head(n) = self.need() else {
            panic!("a body is needed");
        };
        assert_eq!(bytes.len(), n);
        let method = self.keys.method;
        match self.state {
            State::Start => {
                let salt_len = method.key_len();
                let mut opener =
                    Counter::new(session_aead(method, &self.keys.key, &bytes[..salt_len]));
                if !method.is_2022() {
                    self.opener = Some(opener);
                    self.state = State::Length;
                    return Ok(());
                }
                let mut header = bytes[salt_len..].to_vec();
                opener
                    .open(&mut header)
                    .map_err(|_| TcpError::Authentication)?;
                self.authenticated = true;
                if header[0] != SERVER_STREAM {
                    return Err(TcpError::StreamType(header[0]));
                }
                let sent = u64::from_be_bytes(header[1..9].try_into().expect("8 bytes"));
                let now = now();
                if sent.abs_diff(now) > TIMESTAMP_TOLERANCE {
                    return Err(TcpError::Timestamp { sent, now });
                }
                if header[9..9 + salt_len] != *self.request_salt {
                    return Err(TcpError::RequestSalt);
                }
                let at = 9 + salt_len;
                let len = u16::from_be_bytes([header[at], header[at + 1]]);
                self.opener = Some(opener);
                self.state = State::Body(usize::from(len));
            }
            State::Length => {
                let mut block = [0u8; LENGTH_BLOCK];
                block.copy_from_slice(bytes);
                self.opener
                    .as_mut()
                    .expect("keyed after the start")
                    .open(&mut block)
                    .map_err(|_| TcpError::Authentication)?;
                self.authenticated = true;
                let len = usize::from(u16::from_be_bytes([block[0], block[1]]));
                if len > method.max_chunk() {
                    return Err(TcpError::ChunkTooLong(len));
                }
                self.state = State::Body(len);
            }
            State::Body(_) => unreachable!(),
        }
        Ok(())
    }

    /// Opens the body [`Decoder::need`] asked for in place and returns the
    /// payload length: the payload is `body[..n]`. It may be zero.
    pub fn open_body(&mut self, body: &mut [u8]) -> Result<usize, TcpError> {
        let State::Body(n) = self.state else {
            panic!("a header is needed");
        };
        assert_eq!(body.len(), n + TAG_LEN);
        self.opener
            .as_mut()
            .expect("keyed after the start")
            .open(body)
            .map_err(|_| TcpError::Authentication)?;
        self.state = State::Length;
        Ok(n)
    }

    /// Feeds `input` in one piece and returns the payloads, for tests and
    /// tools; `input` must end at a chunk boundary.
    pub fn decode_all(&mut self, mut input: &[u8], now: u64) -> Result<Vec<Vec<u8>>, TcpError> {
        let mut out = Vec::new();
        while !input.is_empty() {
            match self.need() {
                Need::Head(n) => {
                    self.head(&input[..n], now)?;
                    input = &input[n..];
                }
                Need::Body(n) => {
                    let mut body = input[..n].to_vec();
                    let len = self.open_body(&mut body)?;
                    out.push(body[..len].to_vec());
                    input = &input[n..];
                }
            }
        }
        Ok(out)
    }
}

/// Server side of the format, for tests and tools that play the server:
/// decodes a request and encodes a response.
pub mod server {
    use super::*;
    use crate::key::{EIH_LEN, IDENTITY_SUBKEY};
    use rivulet_tls::crypto::{AesBlock, blake3_derive_key, blake3_hash};

    /// A decoded request header.
    #[derive(Debug, PartialEq, Eq)]
    pub struct Request {
        /// The client's salt.
        pub salt: Vec<u8>,
        /// The identity headers, decrypted: for each, the first 16 bytes of
        /// the BLAKE3 hash of the next key in the chain.
        pub identities: Vec<[u8; EIH_LEN]>,
        /// The 2022 header timestamp (0 for AEAD).
        pub timestamp: u64,
        /// The target.
        pub target: Target,
        /// The 2022 padding length.
        pub padding: usize,
        /// Payload after the header, in chunks.
        pub payload: Vec<u8>,
    }

    /// Decodes a whole request stream (ending at a chunk boundary) sent
    /// with `keys`; `identity_psks` are the keys of the chain in order, so
    /// the identity headers can be decrypted.
    pub fn decode_request(
        keys: &Keys,
        identity_psks: &[&[u8]],
        input: &[u8],
    ) -> Result<Request, TcpError> {
        let method = keys.method;
        let salt_len = method.key_len();
        let salt = input[..salt_len].to_vec();
        let mut at = salt_len;
        let mut opener = Counter::new(session_aead(method, &keys.key, &salt));
        let mut identities = Vec::new();
        let mut timestamp = 0;
        let mut padding = 0;
        let mut body;
        if method.is_2022() {
            for psk in identity_psks {
                let mut subkey = [0u8; 32];
                blake3_derive_key(IDENTITY_SUBKEY, &[psk, &salt], &mut subkey[..salt_len]);
                let mut block: [u8; 16] = input[at..at + 16].try_into().expect("16 bytes");
                AesBlock::new(&subkey[..salt_len])
                    .expect("key")
                    .decrypt_block(&mut block);
                identities.push(block);
                at += EIH_LEN;
            }
            let mut fixed = input[at..at + REQUEST_FIXED + TAG_LEN].to_vec();
            opener
                .open(&mut fixed)
                .map_err(|_| TcpError::Authentication)?;
            if fixed[0] != CLIENT_STREAM {
                return Err(TcpError::StreamType(fixed[0]));
            }
            timestamp = u64::from_be_bytes(fixed[1..9].try_into().expect("8 bytes"));
            let len = usize::from(u16::from_be_bytes([fixed[9], fixed[10]]));
            at += REQUEST_FIXED + TAG_LEN;
            let mut var = input[at..at + len + TAG_LEN].to_vec();
            opener
                .open(&mut var)
                .map_err(|_| TcpError::Authentication)?;
            at += len + TAG_LEN;
            var.truncate(len);
            body = var;
        } else {
            let mut block = input[at..at + LENGTH_BLOCK].to_vec();
            opener
                .open(&mut block)
                .map_err(|_| TcpError::Authentication)?;
            let len = usize::from(u16::from_be_bytes([block[0], block[1]]));
            at += LENGTH_BLOCK;
            let mut chunk = input[at..at + len + TAG_LEN].to_vec();
            opener
                .open(&mut chunk)
                .map_err(|_| TcpError::Authentication)?;
            at += len + TAG_LEN;
            chunk.truncate(len);
            body = chunk;
        }
        let (target, n) = wire::decode(wire::SOCKS, &body).map_err(|_| TcpError::Authentication)?;
        body.drain(..n);
        if method.is_2022() {
            padding = usize::from(u16::from_be_bytes([body[0], body[1]]));
            body.drain(..2 + padding);
        }
        while at < input.len() {
            let mut block = input[at..at + LENGTH_BLOCK].to_vec();
            opener
                .open(&mut block)
                .map_err(|_| TcpError::Authentication)?;
            let len = usize::from(u16::from_be_bytes([block[0], block[1]]));
            at += LENGTH_BLOCK;
            let mut chunk = input[at..at + len + TAG_LEN].to_vec();
            opener
                .open(&mut chunk)
                .map_err(|_| TcpError::Authentication)?;
            at += len + TAG_LEN;
            body.extend_from_slice(&chunk[..len]);
        }
        Ok(Request {
            salt,
            identities,
            timestamp,
            target,
            padding,
            payload: body,
        })
    }

    /// The first 16 bytes of BLAKE3 of `key`, which an identity header
    /// carries for the key after it.
    pub fn identity_hash(key: &[u8]) -> [u8; EIH_LEN] {
        blake3_hash(&[key])[..EIH_LEN].try_into().expect("16 bytes")
    }

    /// Encodes a response with `salt` to the request with `request_salt`:
    /// `first` goes in the 2022 header's chunk, `rest` in further chunks.
    pub fn encode_response(
        keys: &Keys,
        salt: &[u8],
        request_salt: &[u8],
        timestamp: u64,
        first: &[u8],
        rest: &[&[u8]],
    ) -> Vec<u8> {
        let method = keys.method;
        let mut sealer = Counter::new(session_aead(method, &keys.key, salt));
        let mut out = salt.to_vec();
        let chunk = |out: &mut Vec<u8>, sealer: &mut Counter, data: &[u8]| {
            let mut block = (data.len() as u16).to_be_bytes().to_vec();
            block.resize(LENGTH_BLOCK, 0);
            sealer.seal(&mut block);
            out.extend(block);
            let mut body = data.to_vec();
            body.resize(data.len() + TAG_LEN, 0);
            sealer.seal(&mut body);
            out.extend(body);
        };
        if method.is_2022() {
            let mut header = vec![SERVER_STREAM];
            header.extend(timestamp.to_be_bytes());
            header.extend(request_salt);
            header.extend((first.len() as u16).to_be_bytes());
            header.resize(header.len() + TAG_LEN, 0);
            sealer.seal(&mut header);
            out.extend(header);
            let mut body = first.to_vec();
            body.resize(first.len() + TAG_LEN, 0);
            sealer.seal(&mut body);
            out.extend(body);
        } else {
            chunk(&mut out, &mut sealer, first);
        }
        for data in rest {
            chunk(&mut out, &mut sealer, data);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::{server::*, *};
    use rivulet_core::{addr::DomainName, buf::BufPool};

    const K16: &str = "AAECAwQFBgcICQoLDA0ODw==";
    const K32: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";

    fn keys(method: Method) -> Arc<Keys> {
        let password = if !method.is_2022() {
            "placeholder-password"
        } else if method.key_len() == 16 {
            K16
        } else {
            K32
        };
        Keys::new(method, password).unwrap()
    }

    fn target() -> Target {
        Target::Domain(DomainName::new("example.com").unwrap(), 443)
    }

    #[test]
    fn requests_round_trip_for_every_method() {
        for method in Method::ALL {
            let keys = keys(method);
            for len in [0usize, 1, 1000, 0x3fff, 0x4000, 0xffff, 200_000] {
                let payload: Vec<u8> = (0..len).map(|i| i as u8).collect();
                let mut enc = Encoder::new(keys.clone(), &target());
                let padding = enc.padding_for(len);
                let mut wire = vec![0; enc.encoded_len(len, padding)];
                enc.encode_into(&payload, padding, 1_700_000_000, &mut wire);
                assert!(!enc.request_pending());
                // Later writes are plain chunks.
                wire.extend(enc.encode(b"tail"));
                let request = decode_request(&keys, &[], &wire).unwrap();
                assert_eq!(request.target, target());
                assert_eq!(request.salt, enc.salt());
                let mut want = payload.clone();
                want.extend(b"tail");
                assert_eq!(request.payload, want, "{method} {len}");
                if method.is_2022() {
                    assert_eq!(request.timestamp, 1_700_000_000);
                    assert_eq!(request.padding > 0, len == 0, "{method} {len}");
                    assert!(request.padding <= MAX_PADDING);
                }
            }
        }
    }

    #[test]
    fn responses_decode_and_are_bound_to_the_request() {
        let now = 1_700_000_000;
        for method in Method::ALL {
            let keys = keys(method);
            let enc = Encoder::new(keys.clone(), &target());
            let salt = vec![7; method.key_len()];
            let wire = encode_response(&keys, &salt, enc.salt(), now, b"hello", &[b"", b"world"]);
            let mut dec = Decoder::new(keys.clone(), enc.salt());
            assert_eq!(
                dec.decode_all(&wire, now + 30).unwrap(),
                [b"hello".to_vec(), vec![], b"world".to_vec()]
            );
            assert!(dec.at_boundary());
            if !method.is_2022() {
                continue;
            }
            let mut dec = Decoder::new(keys.clone(), enc.salt());
            assert_eq!(
                dec.decode_all(&wire, now + 31),
                Err(TcpError::Timestamp {
                    sent: now,
                    now: now + 31
                })
            );
            let other = vec![9; method.key_len()];
            let replayed = encode_response(&keys, &salt, &other, now, b"x", &[]);
            let mut dec = Decoder::new(keys.clone(), enc.salt());
            assert_eq!(dec.decode_all(&replayed, now), Err(TcpError::RequestSalt));
        }
    }

    #[test]
    fn only_the_2022_response_header_reads_the_clock() {
        let now = 1_700_000_000;
        for method in Method::ALL {
            let keys = keys(method);
            let enc = Encoder::new(keys.clone(), &target());
            let salt = vec![7; method.key_len()];
            let mut wire = encode_response(
                &keys,
                &salt,
                enc.salt(),
                now,
                b"first",
                &[b"second", b"third"],
            );
            let mut decoder = Decoder::new(keys, enc.salt());
            let mut offset = 0;
            let mut clock_reads = 0;
            while offset < wire.len() {
                match decoder.need() {
                    Need::Head(n) => {
                        decoder
                            .head_with_clock(&wire[offset..offset + n], || {
                                clock_reads += 1;
                                now
                            })
                            .unwrap();
                        offset += n;
                    }
                    Need::Body(n) => {
                        decoder.open_body(&mut wire[offset..offset + n]).unwrap();
                        offset += n;
                    }
                }
            }
            assert_eq!(clock_reads, usize::from(method.is_2022()), "{method}");
        }
    }

    #[test]
    fn tampering_and_wrong_keys_fail() {
        for method in Method::ALL {
            let keys = keys(method);
            let enc = Encoder::new(keys.clone(), &target());
            let salt = vec![3; method.key_len()];
            let mut wire =
                encode_response(&keys, &salt, enc.salt(), unix_now(), b"data", &[b"more"]);
            let last = wire.len() - 1;
            wire[last] ^= 1;
            let mut dec = Decoder::new(keys.clone(), enc.salt());
            assert_eq!(
                dec.decode_all(&wire, unix_now()),
                Err(TcpError::Authentication)
            );
            let other = if method.is_2022() {
                Keys::new(
                    method,
                    if method.key_len() == 16 {
                        "AQECAwQFBgcICQoLDA0ODw=="
                    } else {
                        "AQECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8="
                    },
                )
                .unwrap()
            } else {
                Keys::new(method, "other").unwrap()
            };
            wire[last] ^= 1;
            let mut dec = Decoder::new(other, enc.salt());
            assert_eq!(
                dec.decode_all(&wire, unix_now()),
                Err(TcpError::Authentication)
            );
        }
    }

    #[test]
    fn identity_headers_chain_to_the_user_key() {
        for method in [Method::Blake3Aes128Gcm, Method::Blake3Aes256Gcm] {
            let k = if method.key_len() == 16 { K16 } else { K32 };
            let other = if method.key_len() == 16 {
                "EBESExQVFhcYGRobHB0eHw=="
            } else {
                "EBESExQVFhcYGRobHB0eHyAhIiMkJSYnKCkqKywtLi8="
            };
            let user = if method.key_len() == 16 {
                "ICEiIyQlJicoKSorLC0uLw=="
            } else {
                "ICEiIyQlJicoKSorLC0uLzAxMjM0NTY3ODk6Ozw9Pj8="
            };
            let keys = Keys::new(method, &format!("{k}:{other}:{user}")).unwrap();
            let decode = |s: &str| {
                use base64ct::{Base64, Encoding};
                Base64::decode_vec(s).unwrap()
            };
            let (i1, i2, u) = (decode(k), decode(other), decode(user));
            let mut enc = Encoder::new(keys.clone(), &target());
            let wire = enc.encode(b"x");
            let user_keys = Keys::new(method, user).unwrap();
            let request = decode_request(&user_keys, &[&i1, &i2], &wire).unwrap();
            assert_eq!(request.identities, [identity_hash(&i2), identity_hash(&u)]);
            assert_eq!(request.payload, b"x");
        }
    }

    #[test]
    fn in_place_sealing_matches_copying() {
        let pool = BufPool::new(1 << 22);
        for method in Method::ALL {
            let keys = keys(method);
            let salt = vec![1; method.key_len()];
            let mut a = Encoder::with_salt(keys.clone(), &target(), &salt);
            let mut b = Encoder::with_salt(keys.clone(), &target(), &salt);
            let mut first = vec![0; a.encoded_len(3, 0)];
            a.encode_into(b"abc", 0, 5, &mut first);
            let mut first_b = vec![0; b.encoded_len(3, 0)];
            b.encode_into(b"abc", 0, 5, &mut first_b);
            assert_eq!(first, first_b);
            let data: Vec<u8> = (0..method.max_chunk()).map(|i| i as u8).collect();
            let mut buf = pool.allocate(LENGTH_BLOCK, data.len(), TAG_LEN);
            buf.append(&data);
            assert!(a.seal_in_place(&mut buf));
            assert_eq!(buf.as_slice(), b.encode(&data));
            let mut tight = pool.allocate(LENGTH_BLOCK - 1, 4, TAG_LEN);
            tight.append(b"data");
            assert!(!a.seal_in_place(&mut tight));
            assert_eq!(tight.as_slice(), b"data");
        }
    }
}
