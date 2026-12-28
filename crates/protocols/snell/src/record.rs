//! The record layer, without I/O: salts, keys, record headers, padding,
//! interleaving and record sizes for v4/v5 and the three v6 modes
//! (`specs/snell.md`, "密码原语" through "交错").
//!
//! An [`Encoder`] plans the records of one write, the caller provides an
//! output slice of the planned length, and the encoder fills it. A
//! [`Decoder`] says how many bytes it needs next ([`Decoder::need`]), takes
//! salts and headers as slices and decrypts each record body in place, so a
//! caller can decrypt where the bytes were received. [`Input`] and
//! [`Decoder::decode`] wrap that for callers that simply accumulate bytes.
use crate::profile::{ChunkState, Profile};
use rivulet_tls::crypto::{
    AES_GCM_NONCE_LEN, AES_GCM_TAG_LEN, Aes128Gcm, Argon2Params, argon2id, random, random_u64,
};
use std::{fmt, ops::Range, sync::Arc};

/// Record header version byte (v4, v5 and v6 alike).
const VERSION: u8 = 0x04;
/// Plaintext record header length.
const HEADER: usize = 7;
/// Sealed record header length.
const SEALED_HEADER: usize = HEADER + TAG;
const TAG: usize = AES_GCM_TAG_LEN;
const SALT: usize = 16;
/// Largest v4/v5 record payload a sender produces.
pub const LEGACY_MAX_PAYLOAD: usize = 0x3fff;
/// Largest v6 record payload.
pub const V6_MAX_PAYLOAD: usize = 0xffff;
/// v4/v5 dynamic record size constants.
const FRAME: usize = 1460;
const FIRST_OVERHEAD: usize = SALT + SEALED_HEADER + TAG;
const STEP: usize = FRAME - SEALED_HEADER - TAG;
/// v4/v5 seconds of idleness after which the record size resets.
const LEGACY_IDLE: u64 = 31;

const KDF: Argon2Params = Argon2Params {
    time: 3,
    memory_kib: 8,
    lanes: 1,
};

/// The record layer variant, fixed per server configuration.
#[derive(Clone)]
pub enum Wire {
    /// v4 and v5: AES-128-GCM, first-record padding, dynamic record sizes.
    Legacy,
    /// v6 `default`: shaped by the PSK's profile.
    Default(Arc<Profile>),
    /// v6 `unshaped`: AES-128-GCM without padding or shaping.
    Unshaped,
    /// v6 `unsafe-raw`: plaintext headers and payloads.
    UnsafeRaw,
}

impl fmt::Debug for Wire {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Legacy => "Legacy",
            Self::Default(_) => "Default",
            Self::Unshaped => "Unshaped",
            Self::UnsafeRaw => "UnsafeRaw",
        })
    }
}

impl Wire {
    /// Largest payload of one record, so the largest datagram (with its
    /// header) the wire carries.
    pub fn max_payload(&self) -> usize {
        match self {
            Self::Legacy => LEGACY_MAX_PAYLOAD,
            _ => V6_MAX_PAYLOAD,
        }
    }
}

/// The peer sent something the record layer rejects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordError {
    /// A header or payload failed authentication (wrong PSK or corruption).
    Authentication,
    /// A header field is invalid for the mode.
    Header(&'static str),
}

impl fmt::Display for RecordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Authentication => f.write_str("record authentication failed (wrong PSK?)"),
            Self::Header(what) => write!(f, "invalid record header: {what}"),
        }
    }
}

impl std::error::Error for RecordError {}

/// Derives a direction's AES-128 key from the PSK and that direction's salt:
/// the first 16 bytes of a 32-byte Argon2id output.
fn session_key(psk: &[u8], salt: &[u8; SALT]) -> Aes128Gcm {
    let mut out = [0; 32];
    argon2id(psk, salt, KDF, &mut out).expect("fixed Argon2 parameters are valid");
    Aes128Gcm::new(&out[..16]).expect("16-byte key")
}

/// A direction's nonce counter: little-endian in the first 8 bytes.
#[derive(Debug, Default)]
struct Nonce(u64);

impl Nonce {
    fn next(&mut self) -> [u8; AES_GCM_NONCE_LEN] {
        let mut nonce = [0; AES_GCM_NONCE_LEN];
        nonce[..8].copy_from_slice(&self.0.to_le_bytes());
        self.0 = self.0.wrapping_add(1);
        nonce
    }
}

fn header(padding: usize, payload: usize) -> [u8; HEADER] {
    let [p0, p1] = (padding as u16).to_be_bytes();
    let [n0, n1] = (payload as u16).to_be_bytes();
    [VERSION, 0, 0, p0, p1, n0, n1]
}

/// Swaps padding and ciphertext bytes at every even position below the
/// shorter length (v4/v5 first record). Self-inverse.
fn swap_even(padding: &mut [u8], ciphertext: &mut [u8]) {
    let n = padding.len().min(ciphertext.len());
    for i in (0..n).step_by(2) {
        std::mem::swap(&mut padding[i], &mut ciphertext[i]);
    }
}

/// Fills the v4/v5 first-record padding so the one/zero ratio of padding and
/// ciphertext together lands near 0.4 or 1.6 ("首条记录填充的位比例").
fn legacy_padding(padding: &mut [u8], ciphertext: &[u8]) {
    random(padding);
    let total = ciphertext.len();
    let counted = total / 4 * 4;
    let ones: u64 = ciphertext[..counted]
        .iter()
        .map(|b| u64::from(b.count_ones()))
        .sum();
    let zeros = 8 * total as i64 - ones as i64;
    if zeros <= 0 {
        return;
    }
    let ratio = ones as f64 / zeros as f64;
    if ratio <= 0.5 || ratio >= 1.6 {
        return;
    }
    let base = if zeros < ones as i64 { 0.4 } else { 1.6 };
    let target = base + (random_u64() & 0x7fff_ffff) as f64 / 2_147_483_647.0 / 10.0;
    let bits = (8 * (padding.len() + total)) as f64;
    let wanted = (bits * target / (target + 1.0) - ones as f64).trunc();
    if wanted < 0.0 || wanted > 8.0 * padding.len() as f64 {
        return;
    }
    let wanted = wanted as usize;
    let len = 8 * padding.len();
    let mut bits: Vec<bool> = (0..len).map(|k| k < wanted).collect();
    for i in 0..len.saturating_sub(1) {
        let j = i + (random_u64() % (len - i) as u64) as usize;
        bits.swap(i, j);
    }
    padding.fill(0);
    for (k, _) in bits.iter().enumerate().filter(|(_, b)| **b) {
        padding[k / 8] |= 1 << (k % 8);
    }
}

/// What one encoded unit carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    /// Stream data, cut into records by the size rules.
    Stream,
    /// One datagram in exactly one record.
    Datagram,
    /// A zero-length record ending this direction.
    End,
}

/// The layout of one planned record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordPlan {
    /// Record index in this direction (v6 `default`), or 0.
    pub index: u64,
    /// Bytes of salt or salt block before the record.
    pub salt: usize,
    /// Prefix length (v6 `default`).
    pub prefix: usize,
    /// Padding length written in the header.
    pub padding: usize,
    /// Payload length.
    pub payload: usize,
}

impl RecordPlan {
    fn sealed(&self) -> bool {
        self.payload > 0
    }
    fn wire_len(&self, raw: bool) -> usize {
        if raw {
            return HEADER + self.payload;
        }
        self.salt
            + self.prefix
            + SEALED_HEADER
            + self.padding
            + self.payload
            + if self.sealed() { TAG } else { 0 }
    }
}

/// A planned write: the records and their total wire length.
#[derive(Debug, Default)]
pub struct Plan {
    records: Vec<RecordPlan>,
    len: usize,
}

impl Plan {
    /// Total bytes the planned records take on the wire.
    pub fn wire_len(&self) -> usize {
        self.len
    }
    /// The planned records.
    pub fn records(&self) -> &[RecordPlan] {
        &self.records
    }
}

/// The sending direction of one TCP connection.
pub struct Encoder {
    wire: Wire,
    psk: Arc<[u8]>,
    salt: [u8; SALT],
    salt_sent: bool,
    cipher: Option<Aes128Gcm>,
    nonce: Nonce,
    index: u64,
    /// v4/v5: first-record padding length, chosen once per connection.
    first_padding: usize,
    /// v4/v5: record size limit and the second of the last write.
    limit: usize,
    last: Option<u64>,
    chunk: ChunkState,
}

impl fmt::Debug for Encoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Encoder")
            .field("wire", &self.wire)
            .field("index", &self.index)
            .finish_non_exhaustive()
    }
}

impl Encoder {
    /// Starts a direction with a fresh random salt.
    pub fn new(wire: Wire, psk: Arc<[u8]>) -> Self {
        let mut salt = [0; SALT];
        random(&mut salt);
        Self::with_salt(wire, psk, salt)
    }

    /// Starts a direction with the given salt (tests and tools).
    pub fn with_salt(wire: Wire, psk: Arc<[u8]>, salt: [u8; SALT]) -> Self {
        let cipher = match wire {
            Wire::UnsafeRaw => None,
            _ => Some(session_key(&psk, &salt)),
        };
        Self {
            first_padding: 256 + (random_u64() % 256) as usize,
            wire,
            psk,
            salt,
            salt_sent: false,
            cipher,
            nonce: Nonce::default(),
            index: 0,
            limit: 0,
            last: None,
            chunk: ChunkState::default(),
        }
    }

    /// The PSK this encoder was created with.
    pub fn psk(&self) -> &Arc<[u8]> {
        &self.psk
    }

    /// The record layer variant.
    pub fn wire(&self) -> &Wire {
        &self.wire
    }

    /// Plans the records carrying `len` bytes of `unit` at Unix second
    /// `now`, advancing the size state. Follow with [`Encoder::fill`].
    pub fn plan(&mut self, len: usize, unit: Unit, now: u64) -> Plan {
        assert!(
            unit != Unit::Stream || len > 0,
            "empty stream writes would end the direction"
        );
        let mut plan = Plan::default();
        let raw = matches!(self.wire, Wire::UnsafeRaw);
        let push = |plan: &mut Plan, record: RecordPlan| {
            plan.len += record.wire_len(raw);
            plan.records.push(record);
        };
        match self.wire.clone() {
            Wire::UnsafeRaw | Wire::Unshaped => {
                let salt = if raw || self.salt_sent { 0 } else { SALT };
                self.salt_sent = true;
                for (i, n) in split(len, unit, V6_MAX_PAYLOAD).enumerate() {
                    let record = RecordPlan {
                        index: 0,
                        salt: if i == 0 { salt } else { 0 },
                        prefix: 0,
                        padding: 0,
                        payload: n,
                    };
                    push(&mut plan, record);
                }
            }
            Wire::Legacy => {
                let first = !self.salt_sent;
                let cap = if unit == Unit::Datagram {
                    LEGACY_MAX_PAYLOAD
                } else {
                    let cap = if first {
                        FRAME - FIRST_OVERHEAD - self.first_padding
                    } else if self
                        .last
                        .is_some_and(|t| now.saturating_sub(t) < LEGACY_IDLE)
                    {
                        if self.limit == 0 { STEP } else { self.limit }
                    } else {
                        STEP
                    };
                    self.last = Some(now);
                    self.limit = (cap + STEP).min(LEGACY_MAX_PAYLOAD);
                    cap
                };
                self.salt_sent = true;
                for (i, n) in split(len, unit, cap).enumerate() {
                    let lead = first && i == 0;
                    let record = RecordPlan {
                        index: 0,
                        salt: if lead { SALT } else { 0 },
                        prefix: 0,
                        padding: if lead && n > 0 { self.first_padding } else { 0 },
                        payload: n,
                    };
                    push(&mut plan, record);
                }
            }
            Wire::Default(profile) => {
                let mut left = len;
                loop {
                    let k = self.index;
                    let cap = self.chunk.next(&profile, k, now);
                    let n = match unit {
                        Unit::End => 0,
                        Unit::Datagram => len,
                        Unit::Stream => left.min(cap),
                    };
                    let prefix = profile.prefix_len(k);
                    let record = RecordPlan {
                        index: k,
                        salt: if k == 0 { profile.salt_block } else { 0 },
                        prefix,
                        padding: profile.padding_len(k, n, prefix),
                        payload: n,
                    };
                    self.index += 1;
                    push(&mut plan, record);
                    left -= n;
                    if left == 0 || unit != Unit::Stream {
                        break;
                    }
                }
                // Like the official server: a write cut into two or more
                // records advances the size state once more.
                if plan.records.len() > 1 {
                    self.chunk.next(&profile, self.index, now);
                }
                self.salt_sent = true;
            }
        }
        plan
    }

    /// Writes the planned records carrying `payload` into `out`, which must
    /// be exactly [`Plan::wire_len`] bytes.
    pub fn fill(&mut self, plan: &Plan, payload: &[u8], out: &mut [u8]) {
        assert_eq!(out.len(), plan.len, "output must match the plan");
        let mut out = out;
        let mut payload = payload;
        for record in &plan.records {
            let (data, rest) = payload.split_at(record.payload);
            payload = rest;
            let (dst, rest) = std::mem::take(&mut out)
                .split_at_mut(record.wire_len(matches!(self.wire, Wire::UnsafeRaw)));
            out = rest;
            self.fill_record(record, data, dst);
        }
    }

    fn fill_record(&mut self, record: &RecordPlan, data: &[u8], out: &mut [u8]) {
        let head = header(record.padding, record.payload);
        let Some(cipher) = self.cipher.as_mut() else {
            out[..HEADER].copy_from_slice(&head);
            out[HEADER..].copy_from_slice(data);
            return;
        };
        let (salt, out) = out.split_at_mut(record.salt);
        let (prefix, out) = out.split_at_mut(record.prefix);
        let (sealed_header, out) = out.split_at_mut(SEALED_HEADER);
        let (padding, ciphertext) = out.split_at_mut(record.padding);
        match &self.wire {
            Wire::Default(profile) => {
                if record.salt > 0 {
                    salt.copy_from_slice(&profile.salt_block(&self.salt));
                }
                profile.filler(record.index, prefix);
                cipher
                    .seal_to(&self.nonce.next(), &head, prefix, sealed_header)
                    .expect("sized");
                profile.filler(record.index, padding);
                if record.sealed() {
                    cipher
                        .seal_to(&self.nonce.next(), data, padding, ciphertext)
                        .expect("sized");
                    profile.interleave(record.index, padding, ciphertext);
                }
            }
            _ => {
                salt.copy_from_slice(&self.salt[..record.salt]);
                cipher
                    .seal_to(&self.nonce.next(), &head, &[], sealed_header)
                    .expect("sized");
                if record.sealed() {
                    cipher
                        .seal_to(&self.nonce.next(), data, &[], ciphertext)
                        .expect("sized");
                }
                if record.padding > 0 {
                    legacy_padding(padding, ciphertext);
                    swap_even(padding, ciphertext);
                }
            }
        }
    }

    /// Plans and fills in one step, returning the wire bytes.
    pub fn encode(&mut self, payload: &[u8], unit: Unit, now: u64) -> Vec<u8> {
        let plan = self.plan(payload.len(), unit, now);
        let mut out = vec![0; plan.wire_len()];
        self.fill(&plan, payload, &mut out);
        out
    }
}

// Record payload lengths of one write: `cap`-sized pieces of stream data,
// one datagram, or one empty record.
fn split(len: usize, unit: Unit, cap: usize) -> impl Iterator<Item = usize> {
    let (count, last) = match unit {
        Unit::End => (1, 0),
        Unit::Datagram => (1, len),
        Unit::Stream => (
            len.div_ceil(cap).max(1),
            len - (len.saturating_sub(1) / cap) * cap,
        ),
    };
    (0..count).map(move |i| if i + 1 == count { last } else { cap })
}

/// Received bytes not yet consumed by a [`Decoder`].
#[derive(Debug, Default)]
pub struct Input {
    buf: Vec<u8>,
    start: usize,
}

impl Input {
    /// Appends received bytes.
    pub fn push(&mut self, bytes: &[u8]) {
        if self.start > 0 && self.start >= self.buf.len() / 2 {
            self.buf.drain(..self.start);
            self.start = 0;
        }
        self.buf.extend_from_slice(bytes);
    }
    /// Bytes available.
    pub fn len(&self) -> usize {
        self.buf.len() - self.start
    }
    /// Whether no bytes are buffered.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    fn bytes(&mut self) -> &mut [u8] {
        &mut self.buf[self.start..]
    }
    fn consume(&mut self, n: usize) {
        self.start += n;
        if self.start == self.buf.len() {
            self.buf.clear();
            self.start = 0;
        }
    }
}

/// One received record's layout, for checks against the profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordInfo {
    /// Record index in this direction.
    pub index: u64,
    /// Prefix length (v6 `default`).
    pub prefix: usize,
    /// Padding length from the header.
    pub padding: usize,
    /// Payload length from the header.
    pub payload: usize,
}

#[derive(Debug, Clone, Copy)]
enum State {
    Salt,
    Header,
    Body(RecordInfo),
}

/// The receiving direction of one TCP connection.
pub struct Decoder {
    wire: Wire,
    psk: Arc<[u8]>,
    cipher: Option<Aes128Gcm>,
    nonce: Nonce,
    index: u64,
    state: State,
}

impl fmt::Debug for Decoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Decoder")
            .field("wire", &self.wire)
            .field("index", &self.index)
            .finish_non_exhaustive()
    }
}

/// What a [`Decoder`] needs next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    /// Exactly this many bytes for [`Decoder::head`]: the salt (or v6 salt
    /// block), or a record's prefix and header.
    Head(usize),
    /// Exactly this many bytes for [`Decoder::open_in_place`]: the body
    /// (padding, ciphertext and tag) of the record described.
    Body(RecordInfo, usize),
}

impl Decoder {
    /// Starts a direction that has not received its salt yet.
    pub fn new(wire: Wire, psk: Arc<[u8]>) -> Self {
        let state = match wire {
            Wire::UnsafeRaw => State::Header,
            _ => State::Salt,
        };
        Self {
            wire,
            psk,
            cipher: None,
            nonce: Nonce::default(),
            index: 0,
            state,
        }
    }

    /// The next step's input.
    pub fn need(&self) -> Need {
        match self.state {
            State::Salt => Need::Head(match &self.wire {
                Wire::Default(profile) => profile.salt_block,
                _ => SALT,
            }),
            State::Header => Need::Head(match (&self.wire, &self.cipher) {
                (Wire::Default(profile), Some(_)) => profile.prefix_len(self.index) + SEALED_HEADER,
                (_, Some(_)) => SEALED_HEADER,
                (_, None) => HEADER,
            }),
            State::Body(info) => {
                let tag = if info.payload > 0 && self.cipher.is_some() {
                    TAG
                } else {
                    0
                };
                Need::Body(info, info.padding + info.payload + tag)
            }
        }
    }

    /// Consumes the salt, or a record's prefix and header, which must be
    /// exactly the length [`Decoder::need`] asked for. Returns the record's
    /// layout once its header is parsed.
    pub fn head(&mut self, bytes: &[u8]) -> Result<Option<RecordInfo>, RecordError> {
        assert_eq!(
            Need::Head(bytes.len()),
            self.need(),
            "head takes what need asks for"
        );
        if let State::Salt = self.state {
            let salt = match &self.wire {
                Wire::Default(profile) => profile.salt_from_block(bytes),
                _ => bytes.try_into().expect("16 bytes"),
            };
            self.cipher = Some(session_key(&self.psk, &salt));
            self.state = State::Header;
            return Ok(None);
        }
        let k = self.index;
        let (prefix, head) = match self.cipher.as_mut() {
            None => (0, bytes.try_into().expect("7 bytes")),
            Some(cipher) => {
                let prefix = bytes.len() - SEALED_HEADER;
                let (aad, sealed) = bytes.split_at(prefix);
                let mut head = [0; HEADER];
                cipher
                    .open_to(&self.nonce.next(), sealed, aad, &mut head)
                    .map_err(|_| RecordError::Authentication)?;
                (prefix, head)
            }
        };
        let head: [u8; HEADER] = head;
        if head[0] != VERSION {
            return Err(RecordError::Header("unknown version"));
        }
        let padding = usize::from(u16::from_be_bytes([head[3], head[4]]));
        let payload = usize::from(u16::from_be_bytes([head[5], head[6]]));
        let strict = matches!(self.wire, Wire::Unshaped | Wire::UnsafeRaw);
        if strict && (head[1] != 0 || head[2] != 0) {
            return Err(RecordError::Header("nonzero reserved bytes"));
        }
        if strict && padding != 0 {
            return Err(RecordError::Header("padding in an unpadded mode"));
        }
        let info = RecordInfo {
            index: k,
            prefix,
            padding,
            payload,
        };
        self.state = State::Body(info);
        Ok(Some(info))
    }

    /// Decrypts the body [`Decoder::need`] asked for in place and returns the
    /// payload's range within it. An empty payload ends this direction. On
    /// error the body is left unspecified.
    pub fn open_in_place(&mut self, body: &mut [u8]) -> Result<Range<usize>, RecordError> {
        let Need::Body(info, len) = self.need() else {
            panic!("open without a parsed header");
        };
        assert_eq!(body.len(), len, "open takes what need asks for");
        let payload = info.padding..info.padding + info.payload;
        if let Some(cipher) = self.cipher.as_mut()
            && info.payload > 0
        {
            let (padding, sealed) = body.split_at_mut(info.padding);
            let aad: &[u8] = match &self.wire {
                Wire::Default(profile) => {
                    profile.interleave(info.index, padding, sealed);
                    padding
                }
                _ => {
                    swap_even(padding, sealed);
                    &[]
                }
            };
            let (ciphertext, tag) = sealed.split_at_mut(info.payload);
            cipher
                .open_in_place(&self.nonce.next(), ciphertext, tag, aad)
                .map_err(|_| RecordError::Authentication)?;
        }
        self.index += 1;
        self.state = State::Header;
        Ok(payload)
    }

    /// Parses up to the next complete record in `input` and returns its
    /// layout, or `None` if more input is needed. Call [`Decoder::open`] next,
    /// with an output of [`RecordInfo::payload`] bytes.
    pub fn next_record(&mut self, input: &mut Input) -> Result<Option<RecordInfo>, RecordError> {
        loop {
            match self.need() {
                Need::Head(n) => {
                    if input.len() < n {
                        return Ok(None);
                    }
                    let parsed = self.head(&input.bytes()[..n]);
                    input.consume(n);
                    parsed?;
                }
                Need::Body(info, len) => return Ok((input.len() >= len).then_some(info)),
            }
        }
    }

    /// Consumes the record [`Decoder::next_record`] returned, copying its
    /// decrypted payload into `out` (exactly [`RecordInfo::payload`] bytes).
    /// A record with an empty payload ends this direction.
    pub fn open(&mut self, input: &mut Input, out: &mut [u8]) -> Result<(), RecordError> {
        let Need::Body(_, len) = self.need() else {
            panic!("open without a complete record");
        };
        let body = &mut input.bytes()[..len];
        let payload = self.open_in_place(body)?;
        out.copy_from_slice(&body[payload]);
        input.consume(len);
        Ok(())
    }

    /// Decodes the next record into a vector, or `None` if more input is
    /// needed. An empty vector is a zero-length record.
    pub fn decode(
        &mut self,
        input: &mut Input,
    ) -> Result<Option<(RecordInfo, Vec<u8>)>, RecordError> {
        let Some(info) = self.next_record(input)? else {
            return Ok(None);
        };
        let mut out = vec![0; info.payload];
        self.open(input, &mut out)?;
        Ok(Some((info, out)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn psk() -> Arc<[u8]> {
        Arc::from(&b"placeholder-psk"[..])
    }

    fn wires() -> Vec<Wire> {
        let mut wires = vec![Wire::Legacy, Wire::Unshaped, Wire::UnsafeRaw];
        for i in 0..12 {
            let p = Profile::derive(format!("placeholder-psk-{i}").as_bytes());
            wires.push(Wire::Default(Arc::new(p)));
        }
        wires
    }

    fn feed(decoder: &mut Decoder, wire: &[u8], step: usize) -> Vec<(RecordInfo, Vec<u8>)> {
        let mut input = Input::default();
        let mut out = vec![];
        for chunk in wire.chunks(step) {
            input.push(chunk);
            while let Some(record) = decoder.decode(&mut input).unwrap() {
                out.push(record);
            }
        }
        assert!(input.is_empty());
        out
    }

    #[test]
    fn nonce_is_a_little_endian_counter() {
        let mut n = Nonce(0x0102);
        assert_eq!(n.next(), [2, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(n.next()[0], 3);
    }

    #[test]
    fn header_layout() {
        assert_eq!(header(0x1234, 0xabcd), [4, 0, 0, 0x12, 0x34, 0xab, 0xcd]);
    }

    #[test]
    fn round_trips_every_wire() {
        for wire in wires() {
            for psk_bytes in [psk(), Arc::from(&b"another-psk-value"[..])] {
                let mut enc = Encoder::new(wire.clone(), psk_bytes.clone());
                let mut dec = Decoder::new(wire.clone(), psk_bytes.clone());
                let mut wire_bytes = vec![];
                let mut sent = vec![];
                for (i, len) in [1usize, 3000, 70000, 0, 5].into_iter().enumerate() {
                    let data: Vec<u8> = (0..len).map(|x| (x * 7 + i) as u8).collect();
                    let unit = if len == 0 { Unit::End } else { Unit::Stream };
                    wire_bytes.extend(enc.encode(&data, unit, 1000 + i as u64));
                    sent.extend(data);
                }
                for step in [1, 13, 4096, usize::MAX] {
                    let mut dec2 = Decoder::new(wire.clone(), psk_bytes.clone());
                    let records = feed(&mut dec2, &wire_bytes, step.min(wire_bytes.len()));
                    let got: Vec<u8> = records.iter().flat_map(|(_, d)| d.clone()).collect();
                    assert_eq!(got, sent, "{wire:?}");
                    assert!(records.iter().any(|(_, d)| d.is_empty()));
                }
                let _ = feed(&mut dec, &wire_bytes, 997);
            }
        }
    }

    #[test]
    fn wrong_psk_fails_authentication() {
        for wire in [Wire::Legacy, Wire::Unshaped] {
            let mut enc = Encoder::new(wire.clone(), psk());
            let bytes = enc.encode(b"hello", Unit::Stream, 0);
            let mut dec = Decoder::new(wire, Arc::from(&b"wrong"[..]));
            let mut input = Input::default();
            input.push(&bytes);
            assert_eq!(dec.decode(&mut input), Err(RecordError::Authentication));
        }
    }

    #[test]
    fn raw_wire_is_plaintext() {
        let mut enc = Encoder::new(Wire::UnsafeRaw, psk());
        assert_eq!(
            enc.encode(b"ab", Unit::Stream, 0),
            [4, 0, 0, 0, 0, 0, 2, b'a', b'b']
        );
        assert_eq!(enc.encode(&[], Unit::End, 0), [4, 0, 0, 0, 0, 0, 0]);
        let big = vec![0; 0x10000];
        let plan = enc.plan(big.len(), Unit::Stream, 0);
        let sizes: Vec<_> = plan.records().iter().map(|r| r.payload).collect();
        assert_eq!(sizes, [0xffff, 1]);
        let mut dec = Decoder::new(Wire::UnsafeRaw, psk());
        let mut input = Input::default();
        input.push(&[4, 0, 0, 0, 1, 0, 0]);
        assert!(dec.decode(&mut input).is_err());
    }

    #[test]
    fn unshaped_layout() {
        let salt = [9; 16];
        let mut enc = Encoder::with_salt(Wire::Unshaped, psk(), salt);
        let bytes = enc.encode(b"abc", Unit::Stream, 0);
        assert_eq!(bytes.len(), 16 + 23 + 3 + 16);
        assert_eq!(&bytes[..16], &salt);
        // Later writes carry no salt.
        assert_eq!(enc.encode(b"abc", Unit::Stream, 0).len(), 23 + 3 + 16);
        assert_eq!(enc.encode(&[], Unit::End, 0).len(), 23);
        // The header is sealed with nonce 0 and no AAD, the payload with nonce 1.
        let mut key = session_key(&psk(), &salt);
        let mut head = [0; 7];
        key.open_to(&Nonce(0).next(), &bytes[16..39], &[], &mut head)
            .unwrap();
        assert_eq!(head, [4, 0, 0, 0, 0, 0, 3]);
        let mut body = [0; 3];
        key.open_to(&Nonce(1).next(), &bytes[39..], &[], &mut body)
            .unwrap();
        assert_eq!(&body, b"abc");
    }

    #[test]
    fn legacy_first_record_padding_and_sizes() {
        let mut enc = Encoder::new(Wire::Legacy, psk());
        let pad = enc.first_padding;
        assert!((256..512).contains(&pad));
        let data = vec![1u8; 5000];
        let plan = enc.plan(data.len(), Unit::Stream, 100);
        let first_cap = FRAME - FIRST_OVERHEAD - pad;
        let records = plan.records();
        assert_eq!(records[0].payload, first_cap);
        assert_eq!(records[0].padding, pad);
        assert_eq!(records[0].salt, 16);
        assert!(records[1..].iter().all(|r| r.padding == 0 && r.salt == 0));
        // The first record fills one 1460-byte frame exactly.
        assert_eq!(records[0].wire_len(false), FRAME);
        // The second write grows by one step, the third by another; after 31
        // idle seconds the limit resets.
        let second = enc.plan(100_000, Unit::Stream, 110);
        assert_eq!(second.records()[0].payload, first_cap + STEP);
        let third = enc.plan(100_000, Unit::Stream, 140);
        assert_eq!(third.records()[0].payload, first_cap + 2 * STEP);
        let reset = enc.plan(100_000, Unit::Stream, 171);
        assert_eq!(reset.records()[0].payload, STEP);
        assert_eq!(reset.records()[0].wire_len(false), FRAME);
        let mut big = enc.plan(1 << 20, Unit::Stream, 172);
        for _ in 0..20 {
            big = enc.plan(1 << 20, Unit::Stream, 172);
        }
        assert!(
            big.records()
                .iter()
                .all(|r| r.payload <= LEGACY_MAX_PAYLOAD)
        );
        assert_eq!(big.records()[0].payload, LEGACY_MAX_PAYLOAD);
        // Datagrams are never cut.
        let dgram = enc.plan(9000, Unit::Datagram, 172);
        assert_eq!(dgram.records().len(), 1);
    }

    #[test]
    fn legacy_padding_pushes_the_bit_ratio() {
        let mut ct = vec![0u8; 60];
        random(&mut ct);
        let mut pad = vec![0u8; 300];
        legacy_padding(&mut pad, &ct);
        let ones: u32 = ct.iter().chain(&pad).map(|b| b.count_ones()).sum();
        let total = 8 * (ct.len() + pad.len()) as u32;
        let ratio = f64::from(ones) / f64::from(total - ones);
        assert!(
            (0.39..0.51).contains(&ratio) || (1.59..1.71).contains(&ratio),
            "{ratio}"
        );
    }

    #[test]
    fn swap_even_is_self_inverse() {
        let mut a = *b"abcdef";
        let mut b = *b"XYZ";
        swap_even(&mut a, &mut b);
        assert_eq!((&a, &b), (b"XbZdef", b"aYc"));
        swap_even(&mut a, &mut b);
        assert_eq!((&a, &b), (b"abcdef", b"XYZ"));
    }

    #[test]
    fn default_layout_follows_the_profile() {
        let profile = Arc::new(Profile::derive(b"placeholder-psk"));
        let mut enc = Encoder::new(Wire::Default(profile.clone()), psk());
        let plan = enc.plan(10_000, Unit::Stream, 50);
        let mut chunk = ChunkState::default();
        for (k, r) in plan.records().iter().enumerate() {
            let k = k as u64;
            assert_eq!(r.index, k);
            assert_eq!(r.prefix, profile.prefix_len(k));
            assert_eq!(r.padding, profile.padding_len(k, r.payload, r.prefix));
            let cap = chunk.next(&profile, k, 50);
            assert!(r.payload <= cap);
        }
        // The next write starts one size step later than its record index
        // alone would give (the extra step after a multi-record write).
        let mut expected = chunk.clone();
        expected.next(&profile, plan.records().len() as u64, 50);
        let k = plan.records().len() as u64;
        let next = enc.plan(100_000, Unit::Stream, 50);
        assert_eq!(next.records()[0].payload, expected.next(&profile, k, 50));
        assert_eq!(plan.records()[0].salt, profile.salt_block);
        let end = enc.plan(0, Unit::End, 50);
        assert_eq!(
            end.records()[0].index,
            (plan.records().len() + next.records().len()) as u64
        );
        assert_eq!(end.records()[0].payload, 0);
    }

    /// Our upstream against the rules observed on the official server's
    /// downstream (the same check `rivulet-conformance snell layouts` makes):
    /// prefix and padding follow the profile, every record but the last of
    /// a write is at the size limit, and a multi-record write advances the
    /// size state once more.
    #[test]
    fn upstream_layouts_follow_the_server_model() {
        let writes = [
            1usize,
            20,
            90,
            200,
            700,
            1300,
            1600,
            3000,
            9000,
            30_000,
            60_000,
            65_535,
            65_536,
            120_000,
            1 << 20,
        ];
        let mut branches = std::collections::BTreeSet::new();
        for i in [0, 1, 2, 3, 5, 6, 7, 11, 14, 21] {
            let psk: Arc<[u8]> = Arc::from(format!("placeholder-psk-{i:04}").as_bytes());
            let profile = Arc::new(Profile::derive(&psk));
            branches.insert(("gen", profile.generator));
            branches.insert(("mix", profile.mix_mode as u8));
            branches.insert(("chunk", profile.chunk_policy));
            branches.insert(("write", profile.write_policy));
            for order in [false, true] {
                let mut enc = Encoder::new(Wire::Default(profile.clone()), psk.clone());
                let mut dec = Decoder::new(Wire::Default(profile.clone()), psk.clone());
                let mut input = Input::default();
                let mut chunk = ChunkState::default();
                let mut list = writes.to_vec();
                if order {
                    list.reverse();
                }
                let mut sizes = vec![];
                for len in list {
                    input.push(&enc.encode(&vec![7; len], Unit::Stream, 1_000));
                    let mut left = len;
                    let mut in_write = 0;
                    while let Some((info, data)) = dec.decode(&mut input).unwrap() {
                        let k = info.index;
                        assert_eq!(info.prefix, profile.prefix_len(k));
                        assert_eq!(
                            info.padding,
                            profile.padding_len(k, data.len(), info.prefix)
                        );
                        let cap = chunk.next(&profile, k, 1_000);
                        assert_eq!(data.len(), left.min(cap), "record {k}");
                        left -= data.len();
                        in_write += 1;
                        sizes.push(data.len());
                    }
                    assert_eq!(left, 0);
                    if in_write > 1 {
                        chunk.next(&profile, enc.index, 1_000);
                    }
                }
                assert!(sizes.len() > 100);
            }
        }
        // The PSKs cover every generator, interleaving mode and policy.
        assert_eq!(branches.len(), 4 + 3 + 3 + 3);
    }

    #[test]
    fn split_sizes() {
        assert_eq!(split(10, Unit::Stream, 4).collect::<Vec<_>>(), [4, 4, 2]);
        assert_eq!(split(8, Unit::Stream, 4).collect::<Vec<_>>(), [4, 4]);
        assert_eq!(split(0, Unit::End, 4).collect::<Vec<_>>(), [0]);
        assert_eq!(split(9, Unit::Datagram, 4).collect::<Vec<_>>(), [9]);
    }
}
