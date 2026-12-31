//! A single fixed-size generation per direction. All source symbols,
//! including the last, have the same 89-byte payload after padding.
use super::invalid;
use rivulet_tls::crypto::{MLKEM768_CIPHERTEXT_LEN, MLKEM768_PUBLIC_LEN};
use std::io;

pub(super) const PIECE: usize = 89;
pub(super) const KEY_PIECES: usize = MLKEM768_PUBLIC_LEN.div_ceil(PIECE);
const N: usize = MLKEM768_CIPHERTEXT_LEN.div_ceil(PIECE);
const SYMBOL: usize = PIECE + 2;

fn coefficients(seed: u32) -> impl Iterator<Item = u8> {
    let mut state = (u64::from(seed) << 1) | 1;
    std::iter::repeat_with(move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state as u8).max(1)
    })
}

// GF(256) with polynomial 0x11d (§5.5). Only public key and ciphertext
// pieces go through this code, never the ML-KEM shared secret.
fn multiply(mut a: u8, mut b: u8) -> u8 {
    let mut result = 0;
    while b != 0 {
        if b & 1 != 0 {
            result ^= a;
        }
        a = (a << 1) ^ if a & 0x80 == 0 { 0 } else { 0x1d };
        b >>= 1;
    }
    result
}

fn add(dst: &mut [u8], src: &[u8], factor: u8) {
    for (d, &s) in dst.iter_mut().zip(src) {
        *d ^= multiply(s, factor);
    }
}

pub(super) fn repair(pieces: &[[u8; PIECE]], seed: u32) -> [u8; SYMBOL] {
    let mut coded = [0; SYMBOL];
    for (piece, c) in pieces.iter().zip(coefficients(seed)) {
        coded[1] ^= multiply(PIECE as u8, c);
        add(&mut coded[2..], piece, c);
    }
    coded
}

type Row = [u8; N + SYMBOL];
type Ciphertext = [u8; MLKEM768_CIPHERTEXT_LEN];

#[derive(Default)]
pub(super) struct Decoder {
    rows: [Option<Row>; N],
    rank: u8,
}

impl Decoder {
    pub(super) fn rank(&self) -> u8 {
        self.rank
    }

    pub(super) fn receive(&mut self, frame: &[u8]) -> io::Result<Option<Ciphertext>> {
        let bad = || invalid("invalid Tsubasa ML-KEM symbol");
        if frame.len() < 9 || frame[2] as usize != N {
            return Err(bad());
        }
        let mut body = &frame[9..];
        if frame[0] & 0x80 != 0 {
            let (rest, length) = body.split_last_chunk::<2>().ok_or_else(bad)?;
            let end = rest
                .len()
                .checked_sub(u16::from_be_bytes(*length) as usize)
                .ok_or_else(bad)?;
            body = &rest[..end];
        }
        let (data, padding) = body.split_at_checked(frame[8] as usize).ok_or_else(bad)?;
        if padding.iter().any(|&b| b != 0) {
            return Err(bad());
        }
        let mut row = [0; N + SYMBOL];
        let index = frame[3] as usize;
        match frame[1] {
            3 if index < N && data.len() == PIECE => {
                if index == N - 1
                    && data[MLKEM768_CIPHERTEXT_LEN % PIECE..]
                        .iter()
                        .any(|&b| b != 0)
                {
                    return Err(bad());
                }
                row[index] = 1;
                row[N + 1] = PIECE as u8;
                row[N + 2..].copy_from_slice(data);
            }
            4 if data.len() == SYMBOL => {
                let seed = u32::from_be_bytes(frame[4..8].try_into().unwrap());
                for (byte, c) in row[..N].iter_mut().zip(coefficients(seed)) {
                    *byte = c;
                }
                let sum = row[..N].iter().fold(0, |sum, &c| sum ^ c);
                if data[..2] != [0, multiply(PIECE as u8, sum)] {
                    return Err(bad());
                }
                row[N..].copy_from_slice(data);
            }
            _ => return Err(bad()),
        }
        self.insert(row)
    }

    // Maintain reduced row echelon form. Duplicates do not increase the
    // rank reported in a retry, nor can they grow the decoder's storage.
    fn insert(&mut self, mut row: Row) -> io::Result<Option<Ciphertext>> {
        for (i, slot) in self.rows.iter().enumerate() {
            if let Some(pivot) = slot {
                let c = row[i];
                if c != 0 {
                    add(&mut row, pivot, c);
                }
            }
        }
        let Some(col) = row[..N].iter().position(|&x| x != 0) else {
            return Ok(None);
        };
        let inverse = (1..=255).find(|&x| multiply(x, row[col]) == 1).unwrap();
        for byte in &mut row {
            *byte = multiply(*byte, inverse);
        }
        for pivot in self.rows.iter_mut().flatten() {
            let c = pivot[col];
            if c != 0 {
                add(pivot, &row, c);
            }
        }
        self.rows[col] = Some(row);
        self.rank += 1;
        if self.rank as usize != N {
            return Ok(None);
        }
        let mut ct = [0; MLKEM768_CIPHERTEXT_LEN];
        for (piece, slot) in ct.chunks_mut(PIECE).zip(&self.rows) {
            let symbol = &slot.as_ref().unwrap()[N..];
            if symbol[..2] != [0, PIECE as u8] || symbol[2 + piece.len()..].iter().any(|&b| b != 0)
            {
                // Discard an inconsistent generation so a retry can make progress.
                *self = Self::default();
                return Err(invalid("invalid recovered Tsubasa ML-KEM piece"));
            }
            piece.copy_from_slice(&symbol[2..2 + piece.len()]);
        }
        Ok(Some(ct))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::kem::frame;

    #[test]
    fn known_repair_and_recovery_without_sources() {
        let pieces: [_; KEY_PIECES] = std::array::from_fn(|i| [i as u8; PIECE]);
        let coded = repair(&pieces, 0x12345678);
        assert_eq!(coded[..2], [0, 27]);
        assert_eq!(coded[2..], [161; PIECE]);

        let mut encoded = [[0; PIECE]; N];
        let ct: Ciphertext = std::array::from_fn(|i| i as u8);
        for (chunk, piece) in ct.chunks(PIECE).zip(&mut encoded) {
            piece[..chunk.len()].copy_from_slice(chunk);
        }
        let mut decoder = Decoder::default();
        for i in 0..N as u32 + 4 {
            let seed = i.wrapping_mul(0x9e37_79b9);
            let packet = frame(4, N as u8, 0, seed, &repair(&encoded, seed));
            if let Some(result) = decoder.receive(&packet).unwrap() {
                assert_eq!(result, ct);
                return;
            }
            assert!(decoder.receive(&packet).unwrap().is_none());
        }
        panic!("insufficient independent repairs");
    }
}
