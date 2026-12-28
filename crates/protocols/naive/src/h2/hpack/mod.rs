//! HPACK (RFC 7541). The encoder reproduces the representation choices of
//! Chromium's encoder (quiche `HpackEncoder` with its default indexing policy),
//! so header blocks match the official client byte for byte.
mod huffman;
mod huffman_table;

use super::conn::MAX_HEADER_LIST;
use std::collections::VecDeque;

/// The static table (RFC 7541 Appendix A), index 1 first.
const STATIC: [(&str, &str); 61] = [
    (":authority", ""),
    (":method", "GET"),
    (":method", "POST"),
    (":path", "/"),
    (":path", "/index.html"),
    (":scheme", "http"),
    (":scheme", "https"),
    (":status", "200"),
    (":status", "204"),
    (":status", "206"),
    (":status", "304"),
    (":status", "400"),
    (":status", "404"),
    (":status", "500"),
    ("accept-charset", ""),
    ("accept-encoding", "gzip, deflate"),
    ("accept-language", ""),
    ("accept-ranges", ""),
    ("accept", ""),
    ("access-control-allow-origin", ""),
    ("age", ""),
    ("allow", ""),
    ("authorization", ""),
    ("cache-control", ""),
    ("content-disposition", ""),
    ("content-encoding", ""),
    ("content-language", ""),
    ("content-length", ""),
    ("content-location", ""),
    ("content-range", ""),
    ("content-type", ""),
    ("cookie", ""),
    ("date", ""),
    ("etag", ""),
    ("expect", ""),
    ("expires", ""),
    ("from", ""),
    ("host", ""),
    ("if-match", ""),
    ("if-modified-since", ""),
    ("if-none-match", ""),
    ("if-range", ""),
    ("if-unmodified-since", ""),
    ("last-modified", ""),
    ("link", ""),
    ("location", ""),
    ("max-forwards", ""),
    ("proxy-authenticate", ""),
    ("proxy-authorization", ""),
    ("range", ""),
    ("referer", ""),
    ("refresh", ""),
    ("retry-after", ""),
    ("server", ""),
    ("set-cookie", ""),
    ("strict-transport-security", ""),
    ("transfer-encoding", ""),
    ("user-agent", ""),
    ("vary", ""),
    ("via", ""),
    ("www-authenticate", ""),
];

/// Table size both sides assume before any SETTINGS_HEADER_TABLE_SIZE.
pub(crate) const DEFAULT_TABLE_SIZE: usize = 4096;

fn entry_size(name: &[u8], value: &[u8]) -> usize {
    name.len() + value.len() + 32
}

/// A dynamic table: newest entry at the front.
#[derive(Debug, Default)]
struct Dynamic {
    entries: VecDeque<(Vec<u8>, Vec<u8>)>,
    size: usize,
    max: usize,
}

impl Dynamic {
    fn with_max(max: usize) -> Self {
        Self {
            max,
            ..Self::default()
        }
    }
    fn evict_to(&mut self, limit: usize) {
        while self.size > limit {
            let (name, value) = self.entries.pop_back().expect("size tracks entries");
            self.size -= entry_size(&name, &value);
        }
    }
    fn set_max(&mut self, max: usize) {
        self.max = max;
        self.evict_to(max);
    }
    fn insert(&mut self, name: &[u8], value: &[u8]) {
        let size = entry_size(name, value);
        if size > self.max {
            self.entries.clear();
            self.size = 0;
            return;
        }
        self.evict_to(self.max - size);
        self.entries.push_front((name.to_vec(), value.to_vec()));
        self.size += size;
    }
    // Index of the newest entry matching the predicate, in HPACK numbering.
    fn find(&self, matches: impl Fn(&[u8], &[u8]) -> bool) -> Option<usize> {
        self.entries
            .iter()
            .position(|(n, v)| matches(n, v))
            .map(|i| i + STATIC.len() + 1)
    }
}

fn encode_int(out: &mut Vec<u8>, prefix: u8, bits: u8, mut value: usize) {
    let max = (1usize << bits) - 1;
    if value < max {
        out.push(prefix | value as u8);
        return;
    }
    out.push(prefix | max as u8);
    value -= max;
    while value >= 128 {
        out.push((value % 128) as u8 | 0x80);
        value /= 128;
    }
    out.push(value as u8);
}

fn encode_string(out: &mut Vec<u8>, s: &[u8]) {
    // Huffman only when strictly shorter, like quiche.
    let huffman = huffman::encoded_len(s);
    if huffman < s.len() {
        encode_int(out, 0x80, 7, huffman);
        huffman::encode(s, out);
    } else {
        encode_int(out, 0, 7, s.len());
        out.extend_from_slice(s);
    }
}

/// Header block encoder with Chromium's representation policy: exact matches
/// are indexed; `:authority` and regular headers are literals with incremental
/// indexing; other pseudo-headers are literals without indexing. Static
/// entries take precedence over dynamic ones, and the lowest static index of a
/// name is used.
#[derive(Debug)]
pub(crate) struct Encoder {
    table: Dynamic,
    settings_bound: usize,
    min_setting: Option<usize>,
    pending_update: bool,
}

impl Default for Encoder {
    fn default() -> Self {
        Self {
            table: Dynamic::with_max(DEFAULT_TABLE_SIZE),
            settings_bound: DEFAULT_TABLE_SIZE,
            min_setting: None,
            pending_update: false,
        }
    }
}

impl Encoder {
    /// Applies the peer's SETTINGS_HEADER_TABLE_SIZE. The size update is
    /// emitted at the start of the next block, preceded by the smallest value
    /// received in between when that was lower.
    pub(crate) fn set_table_size(&mut self, size: usize) {
        if size == self.settings_bound {
            return;
        }
        if size < self.settings_bound {
            self.min_setting = Some(self.min_setting.map_or(size, |m| m.min(size)));
        }
        self.settings_bound = size;
        self.table.set_max(size);
        self.pending_update = true;
    }

    /// Encodes one header block. Pseudo-headers keep their order and precede
    /// regular headers, which keep theirs.
    pub(crate) fn encode<'a>(
        &mut self,
        headers: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        if self.pending_update {
            let target = self.settings_bound;
            if let Some(min) = self.min_setting.take()
                && min < target
            {
                encode_int(&mut out, 0x20, 5, min);
            }
            encode_int(&mut out, 0x20, 5, target);
            self.pending_update = false;
        }
        let (pseudo, regular): (Vec<_>, Vec<_>) = headers
            .into_iter()
            .partition(|(name, _)| name.starts_with(':'));
        for (name, value) in pseudo.into_iter().chain(regular) {
            self.encode_field(&mut out, name.as_bytes(), value.as_bytes());
        }
        out
    }

    fn name_index(&self, name: &[u8]) -> Option<usize> {
        STATIC
            .iter()
            .position(|(n, _)| n.as_bytes() == name)
            .map(|i| i + 1)
            .or_else(|| self.table.find(|n, _| n == name))
    }

    fn encode_field(&mut self, out: &mut Vec<u8>, name: &[u8], value: &[u8]) {
        let exact = STATIC
            .iter()
            .position(|(n, v)| n.as_bytes() == name && v.as_bytes() == value)
            .map(|i| i + 1)
            .or_else(|| self.table.find(|n, v| n == name && v == value));
        if let Some(index) = exact {
            encode_int(out, 0x80, 7, index);
            return;
        }
        let index_it = !name.is_empty() && (name[0] != b':' || name == b":authority");
        let (prefix, bits) = if index_it { (0x40, 6) } else { (0x00, 4) };
        match self.name_index(name) {
            Some(index) => encode_int(out, prefix, bits, index),
            None => {
                encode_int(out, prefix, bits, 0);
                encode_string(out, name);
            }
        }
        encode_string(out, value);
        if index_it {
            self.table.insert(name, value);
        }
    }
}

/// Decoded header fields, name and value, in order.
pub(crate) type Fields = Vec<(Vec<u8>, Vec<u8>)>;

/// Why a header block could not be decoded. Any error is a connection error
/// (COMPRESSION_ERROR), since the decoder state is lost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DecodeError(pub(crate) &'static str);

/// Header block decoder with a dynamic table bounded by our advertised
/// SETTINGS_HEADER_TABLE_SIZE.
#[derive(Debug)]
pub(crate) struct Decoder {
    table: Dynamic,
    limit: usize,
}

impl Decoder {
    /// Accepts table size updates up to `limit`.
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            table: Dynamic::with_max(limit),
            limit,
        }
    }

    fn int(input: &mut &[u8], bits: u8) -> Result<usize, DecodeError> {
        let err = DecodeError("truncated integer");
        let (&first, rest) = input.split_first().ok_or(err)?;
        *input = rest;
        let max = (1usize << bits) - 1;
        let mut value = usize::from(first) & max;
        if value < max {
            return Ok(value);
        }
        let mut shift = 0u32;
        loop {
            let (&b, rest) = input.split_first().ok_or(err)?;
            *input = rest;
            if shift > 28 {
                return Err(DecodeError("integer overflow"));
            }
            value += usize::from(b & 0x7f) << shift;
            shift += 7;
            if b & 0x80 == 0 {
                return Ok(value);
            }
        }
    }

    fn string(input: &mut &[u8]) -> Result<Vec<u8>, DecodeError> {
        let huffman = input.first().is_some_and(|b| b & 0x80 != 0);
        let len = Self::int(input, 7)?;
        if input.len() < len {
            return Err(DecodeError("truncated string"));
        }
        let (raw, rest) = input.split_at(len);
        *input = rest;
        if huffman {
            let mut out = Vec::with_capacity(len * 8 / 5);
            huffman::decode(raw, &mut out).map_err(DecodeError)?;
            Ok(out)
        } else {
            Ok(raw.to_vec())
        }
    }

    fn lookup(&self, index: usize) -> Result<(Vec<u8>, Vec<u8>), DecodeError> {
        if index == 0 {
            return Err(DecodeError("index zero"));
        }
        if let Some((n, v)) = STATIC.get(index - 1) {
            return Ok((n.as_bytes().to_vec(), v.as_bytes().to_vec()));
        }
        self.table
            .entries
            .get(index - STATIC.len() - 1)
            .cloned()
            .ok_or(DecodeError("index out of range"))
    }

    /// Decodes a complete block into fields in order.
    pub(crate) fn decode(&mut self, mut input: &[u8]) -> Result<Fields, DecodeError> {
        let mut fields = Vec::new();
        let mut updates_allowed = true;
        let mut size = 0;
        while let Some(&first) = input.first() {
            if first & 0x80 != 0 {
                let index = Self::int(&mut input, 7)?;
                fields.push(self.lookup(index)?);
            } else if first & 0xe0 == 0x20 {
                if !updates_allowed {
                    return Err(DecodeError("table size update after a field"));
                }
                let size = Self::int(&mut input, 5)?;
                if size > self.limit {
                    return Err(DecodeError("table size update above the limit"));
                }
                self.table.set_max(size);
                continue;
            } else {
                let incremental = first & 0xc0 == 0x40;
                let index = Self::int(&mut input, if incremental { 6 } else { 4 })?;
                let name = if index == 0 {
                    Self::string(&mut input)?
                } else {
                    self.lookup(index)?.0
                };
                let value = Self::string(&mut input)?;
                if incremental {
                    self.table.insert(&name, &value);
                }
                fields.push((name, value));
            }
            // One byte can stand for a whole table entry.
            size += fields.last().map_or(0, |(n, v)| entry_size(n, v));
            if size > MAX_HEADER_LIST as usize {
                return Err(DecodeError("header list too large"));
            }
            updates_allowed = false;
        }
        Ok(fields)
    }
}

#[cfg(test)]
#[path = "../../../../../core/tests/support/damage.rs"]
mod damage;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn damaged_blocks_are_refused_or_read() {
        let long = "~".repeat(90);
        let good = Encoder::default().encode([
            (":status", "200"),
            ("server", "example"),
            ("padding", &long),
            ("x-other", "\u{1}\u{2}"),
        ]);
        assert!(Decoder::new(4096).decode(&good).is_ok());
        let mut damage = damage::Damage::new(4);
        let mut decoder = Decoder::new(4096);
        for _ in 0..30_000 {
            let _ = decoder.decode(&damage.of(&good));
            let _ = decoder.decode(&damage.noise(40));
        }
    }

    #[test]
    fn integers_rfc7541_c1() {
        let mut out = vec![];
        encode_int(&mut out, 0, 5, 10);
        encode_int(&mut out, 0, 5, 1337);
        encode_int(&mut out, 0, 8, 42);
        assert_eq!(out, [10, 31, 154, 10, 42]);
        let mut input = &out[..];
        assert_eq!(Decoder::int(&mut input, 5), Ok(10));
        assert_eq!(Decoder::int(&mut input, 5), Ok(1337));
        assert_eq!(Decoder::int(&mut input, 8), Ok(42));
    }

    #[test]
    fn decodes_rfc7541_c4_requests() {
        let mut d = Decoder::new(4096);
        let blocks = [
            "828684418cf1e3c2e5f23a6ba0ab90f4ff",
            "828684be5886a8eb10649cbf",
            "828785bf408825a849e95ba97d7f8925a849e95bb8e8b4bf",
        ];
        let mut last = vec![];
        for block in blocks {
            let bytes: Vec<u8> = (0..block.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&block[i..i + 2], 16).unwrap())
                .collect();
            last = d.decode(&bytes).unwrap();
        }
        assert_eq!(last[4], (b"custom-key".to_vec(), b"custom-value".to_vec()));
        assert_eq!(d.table.size, 164);
    }

    #[test]
    fn encoder_round_trips_through_decoder() {
        let mut e = Encoder::default();
        let mut d = Decoder::new(65536);
        for _ in 0..3 {
            let headers = [
                (":method", "CONNECT"),
                (":authority", "example.com:443"),
                ("padding", "!!!!!!!!!!!!!!!!XXX"),
                ("x-long", "a value that is long enough to be compressed"),
            ];
            let block = e.encode(headers);
            let fields = d.decode(&block).unwrap();
            let fields: Vec<_> = fields
                .iter()
                .map(|(n, v)| {
                    (
                        std::str::from_utf8(n).unwrap(),
                        std::str::from_utf8(v).unwrap(),
                    )
                })
                .collect();
            assert_eq!(fields, headers);
        }
    }

    #[test]
    fn a_short_block_cannot_stand_for_a_huge_list() {
        let mut d = Decoder::new(65536);
        let mut block = vec![0x40, 1, b'a'];
        encode_int(&mut block, 0, 7, 60000);
        block.resize(block.len() + 60000, b'b');
        assert_eq!(d.decode(&block).unwrap().len(), 1);
        assert_eq!(d.decode(&[0xbe; 4]).unwrap().len(), 4);
        assert_eq!(
            d.decode(&[0xbe; 10_000]),
            Err(DecodeError("header list too large"))
        );
    }

    #[test]
    fn table_size_updates_precede_the_next_block() {
        let mut e = Encoder::default();
        e.set_table_size(100);
        e.set_table_size(65536);
        let block = e.encode([(":method", "GET")]);
        // 100 then 65536, each as a 5-bit-prefix integer, then index 2.
        assert_eq!(block, [0x3f, 0x45, 0x3f, 0xe1, 0xff, 0x03, 0x82]);
        let mut d = Decoder::new(65536);
        assert_eq!(d.decode(&block).unwrap().len(), 1);
    }
}

#[cfg(test)]
mod fixture {
    use super::*;

    // The client's HEADERS blocks in the committed capture of the official
    // client: the preamble GET and the first CONNECT.
    fn blocks() -> Vec<Vec<u8>> {
        let capture = include_bytes!(
            "../../../../../../tools/conformance/tests/fixtures/naive-h2-single.bin"
        );
        let mut wire = &capture[24..];
        let mut out = vec![];
        while wire.len() >= 9 {
            let len = usize::from(wire[0]) << 16 | usize::from(wire[1]) << 8 | usize::from(wire[2]);
            let (kind, flags) = (wire[3], wire[4]);
            let payload = &wire[9..9 + len];
            if kind == 1 {
                assert_eq!(flags & 0x28, 0x20, "priority, no padding");
                out.push(payload[5..].to_vec());
            }
            wire = &wire[9 + len..];
        }
        out
    }

    #[test]
    fn encoder_reproduces_the_official_header_blocks() {
        let blocks = blocks();
        assert_eq!(blocks.len(), 2);
        let mut decoder = Decoder::new(65536);
        let mut encoder = Encoder::default();
        for block in blocks {
            let fields = decoder.decode(&block).unwrap();
            let fields: Vec<(String, String)> = fields
                .into_iter()
                .map(|(n, v)| (String::from_utf8(n).unwrap(), String::from_utf8(v).unwrap()))
                .collect();
            let ours = encoder.encode(fields.iter().map(|(n, v)| (n.as_str(), v.as_str())));
            assert_eq!(ours, block, "{fields:?}");
        }
    }
}
