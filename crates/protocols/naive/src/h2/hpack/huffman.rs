//! The HPACK static Huffman code (RFC 7541 Section 5.2 and Appendix B).
use super::huffman_table::CODES;
use std::sync::OnceLock;

/// Returns the encoded length in bytes, including the final partial byte.
pub(super) fn encoded_len(input: &[u8]) -> usize {
    let bits: usize = input
        .iter()
        .map(|&b| usize::from(CODES[b as usize].1))
        .sum();
    bits.div_ceil(8)
}

/// Appends the Huffman encoding of `input`, padded with the EOS prefix.
pub(super) fn encode(input: &[u8], out: &mut Vec<u8>) {
    let mut acc: u64 = 0;
    let mut bits: u32 = 0;
    for &b in input {
        let (code, len) = CODES[b as usize];
        acc = (acc << len) | u64::from(code);
        bits += u32::from(len);
        while bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
        acc &= (1 << bits) - 1;
    }
    if bits > 0 {
        out.push(((acc << (8 - bits)) | (0xff >> bits)) as u8);
    }
}

// Canonical decoding tables: the code is canonical (codes of one length are
// consecutive and ordered by symbol), which the unit tests verify.
struct Decoder {
    // Per bit length: first code value, index of its first symbol, count.
    first: [u32; 31],
    offset: [usize; 31],
    count: [u32; 31],
    symbols: Vec<u16>,
}

fn decoder() -> &'static Decoder {
    static DECODER: OnceLock<Decoder> = OnceLock::new();
    DECODER.get_or_init(|| {
        let mut symbols: Vec<u16> = (0..=256).collect();
        symbols.sort_by_key(|&s| (CODES[s as usize].1, CODES[s as usize].0));
        let mut d = Decoder {
            first: [0; 31],
            offset: [0; 31],
            count: [0; 31],
            symbols,
        };
        for (i, &s) in d.symbols.iter().enumerate() {
            let (code, len) = CODES[s as usize];
            let len = len as usize;
            if d.count[len] == 0 {
                d.first[len] = code;
                d.offset[len] = i;
            }
            d.count[len] += 1;
        }
        d
    })
}

/// Decodes a Huffman string; rejects EOS, overlong padding and non-EOS padding.
pub(super) fn decode(input: &[u8], out: &mut Vec<u8>) -> Result<(), &'static str> {
    let d = decoder();
    let mut code: u32 = 0;
    let mut len = 0usize;
    for &byte in input {
        for shift in (0..8).rev() {
            code = (code << 1) | u32::from((byte >> shift) & 1);
            len += 1;
            if len > 30 {
                return Err("invalid Huffman code");
            }
            let count = d.count[len];
            if count != 0 && code >= d.first[len] && code - d.first[len] < count {
                let symbol = d.symbols[d.offset[len] + (code - d.first[len]) as usize];
                if symbol == 256 {
                    return Err("EOS in Huffman string");
                }
                out.push(symbol as u8);
                code = 0;
                len = 0;
            }
        }
    }
    // Padding: at most seven bits, all ones (the most significant bits of EOS).
    if len > 7 || code != (1 << len) - 1 {
        return Err("invalid Huffman padding");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_is_canonical() {
        let d = decoder();
        for pair in d.symbols.windows(2) {
            let (a, la) = CODES[pair[0] as usize];
            let (b, lb) = CODES[pair[1] as usize];
            if la == lb {
                assert_eq!(a + 1, b);
            } else {
                assert!(lb > la);
                assert_eq!((a + 1) << (lb - la), b);
            }
        }
    }

    #[test]
    fn round_trips_every_byte() {
        let input: Vec<u8> = (0..=255)
            .chain(b"www.example.com".iter().copied())
            .collect();
        let mut encoded = vec![];
        encode(&input, &mut encoded);
        assert_eq!(encoded.len(), encoded_len(&input));
        let mut decoded = vec![];
        decode(&encoded, &mut decoded).unwrap();
        assert_eq!(decoded, input);
    }

    #[test]
    fn rfc7541_c4_example() {
        let mut out = vec![];
        encode(b"www.example.com", &mut out);
        assert_eq!(
            out,
            [
                0xf1, 0xe3, 0xc2, 0xe5, 0xf2, 0x3a, 0x6b, 0xa0, 0xab, 0x90, 0xf4, 0xff
            ]
        );
    }

    #[test]
    fn rejects_bad_padding() {
        let mut out = vec![];
        // 'a' is 00011 (5 bits); pad with zeros instead of ones.
        assert!(decode(&[0b0001_1000], &mut out).is_err());
        out.clear();
        assert!(decode(&[0b0001_1111], &mut out).is_ok());
        out.clear();
        // A whole byte of padding is too long.
        assert!(decode(&[0b0001_1111, 0xff], &mut out).is_err());
    }
}
