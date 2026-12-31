use std::collections::VecDeque;

use super::{
    DATA_HEADER, FECDATA, FECREPAIR, FRAG_HEADER, MTU, REPAIR_HEADER, SOURCE_HEADER, short, word,
};

const GROUP: usize = 8;
const MAX_SOURCES: usize = 128;
const GENERATIONS: usize = 64;
const MAX_SYMBOL: usize = 2 + FRAG_HEADER + MTU;

#[derive(Default)]
pub(super) struct Fec {
    generation: u32,
    sources: Vec<Vec<u8>>,
    incoming: VecDeque<(u32, Generation)>,
}

impl Fec {
    pub(super) fn send(&mut self, source: Vec<u8>, out: &mut Vec<Vec<u8>>) {
        let mut wrapped = Vec::with_capacity(SOURCE_HEADER + source.len());
        wrapped.push(FECDATA);
        wrapped.extend(self.generation.to_be_bytes());
        wrapped.extend((self.sources.len() as u16).to_be_bytes());
        wrapped.extend_from_slice(&source);
        out.push(wrapped);
        self.sources.push(source);
        if self.sources.len() == GROUP {
            self.flush(out);
        }
    }

    pub(super) fn pending(&self) -> bool {
        !self.sources.is_empty()
    }

    pub(super) fn flush(&mut self, out: &mut Vec<Vec<u8>>) {
        let Some(longest) = self.sources.iter().map(Vec::len).max() else {
            return;
        };
        let width = longest + 2;
        let k = self.sources.len();
        // For k <= 8 the two rows for seeds 0 and 1 are independent
        // on every pair of missing columns. Seeds are local to a generation.
        for seed in 0..k.div_ceil(4) as u32 {
            let mut repair = Vec::with_capacity(REPAIR_HEADER + width);
            repair.push(FECREPAIR);
            repair.extend(self.generation.to_be_bytes());
            repair.extend((k as u16).to_be_bytes());
            repair.extend((width as u16).to_be_bytes());
            repair.extend(seed.to_be_bytes());
            repair.resize(REPAIR_HEADER + width, 0);
            let (length, bytes) = repair[REPAIR_HEADER..].split_at_mut(2);
            for (source, c) in self.sources.iter().zip(coefficients(seed, k)) {
                add(length, &(source.len() as u16).to_be_bytes(), c);
                add(bytes, source, c);
            }
            out.push(repair);
        }
        self.generation = self.generation.wrapping_add(1);
        self.sources.clear();
    }

    fn incoming(&mut self, id: u32) -> &mut Generation {
        if let Some(i) = self.incoming.iter().rposition(|(n, _)| *n == id) {
            return &mut self.incoming[i].1;
        }
        if self.incoming.len() == GENERATIONS {
            self.incoming.pop_front();
        }
        self.incoming.push_back((id, Generation::default()));
        &mut self.incoming.back_mut().unwrap().1
    }

    pub(super) fn source(&mut self, id: u32, index: usize, frame: &[u8]) -> Vec<Vec<u8>> {
        if index >= MAX_SOURCES {
            return Vec::new();
        }
        let group = self.incoming(id);
        if group.width == 0 && index >= group.rows.len() {
            group.rows.resize_with(index + 1, || None);
        }
        let Some(slot) = group.rows.get_mut(index) else {
            return Vec::new();
        };
        if (group.width != 0 && frame.len() + 2 > group.width)
            || slot.as_ref().is_some_and(Row::original)
        {
            return Vec::new();
        }
        // Prefer an original over a repair with the same pivot. The displaced
        // row can still supply an independent equation for a later column.
        let original = Row {
            coefficients: Vec::new(),
            bytes: symbol(frame),
        };
        if let Some(displaced) = slot.replace(original) {
            group.insert(displaced);
        } else {
            group.rank += 1;
        }
        group.recover()
    }

    pub(super) fn repair(&mut self, frame: &[u8]) -> Vec<Vec<u8>> {
        let k = short(frame, 5);
        let width = short(frame, 7);
        if !(1..=MAX_SOURCES).contains(&k)
            || !(DATA_HEADER + 3..=MAX_SYMBOL).contains(&width)
            || frame.len() < REPAIR_HEADER + width
        {
            return Vec::new();
        }
        let group = self.incoming(word(frame, 1));
        if group.width == 0 {
            if group.rows.len() > k
                || group
                    .rows
                    .iter()
                    .flatten()
                    .any(|row| row.bytes.len() > width)
            {
                return Vec::new();
            }
            group.width = width;
            group.rows.resize_with(k, || None);
        } else if group.width != width || group.rows.len() != k {
            return Vec::new();
        }
        if group.rank < k {
            group.insert(Row {
                coefficients: coefficients(word(frame, 9), k).collect(),
                bytes: frame[REPAIR_HEADER..REPAIR_HEADER + width].to_vec(),
            });
        }
        group.recover()
    }
}

fn symbol(frame: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(2 + frame.len());
    bytes.extend((frame.len() as u16).to_be_bytes());
    bytes.extend_from_slice(frame);
    bytes
}

fn coefficients(seed: u32, k: usize) -> impl Iterator<Item = u8> {
    let mut s = (u64::from(seed) << 1) | 1;
    (0..k).map(move |_| {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        (s as u8).max(1)
    })
}

#[derive(Default)]
struct Generation {
    // The first repair fixes k (rows.len()) and the symbol width. Until
    // then we only have originals and do not know how many more to expect.
    width: usize,
    rank: usize,
    rows: Vec<Option<Row>>,
}

struct Row {
    // An empty vector denotes the unit vector for the slot itself.
    coefficients: Vec<u8>,
    bytes: Vec<u8>,
}

impl Row {
    fn original(&self) -> bool {
        self.coefficients.is_empty()
    }
}

impl Generation {
    // Incremental elimination keeps at most one normalized row per pivot.
    // Dependent repairs, including repeats, never increase rank or storage.
    fn insert(&mut self, mut row: Row) {
        for (i, slot) in self.rows.iter_mut().enumerate() {
            let c = row.coefficients[i];
            if c == 0 {
                continue;
            }
            if let Some(pivot) = slot {
                add(&mut row.bytes, &pivot.bytes, c);
                if pivot.original() {
                    row.coefficients[i] = 0;
                } else {
                    add(&mut row.coefficients, &pivot.coefficients, c);
                }
            } else {
                let inv = PRODUCT[c as usize].iter().position(|&v| v == 1).unwrap();
                for byte in row.coefficients.iter_mut().chain(&mut row.bytes) {
                    *byte = PRODUCT[inv][*byte as usize];
                }
                *slot = Some(row);
                self.rank += 1;
                return;
            }
        }
    }

    fn recover(&mut self) -> Vec<Vec<u8>> {
        if self.width == 0 || self.rank != self.rows.len() {
            return Vec::new();
        }
        // Full rank: every column has a pivot. Back-substitute once, then
        // leave an empty completed generation to ignore late repairs.
        let mut rows = std::mem::take(&mut self.rows);
        for i in (0..rows.len()).rev() {
            let (prefix, rest) = rows.split_at_mut(i + 1);
            let row = prefix[i].as_mut().unwrap();
            if row.original() {
                continue;
            }
            for (&c, next) in row.coefficients[i + 1..].iter().zip(rest) {
                if c != 0 {
                    add(&mut row.bytes, &next.as_ref().unwrap().bytes, c);
                }
            }
        }
        let mut recovered = Vec::new();
        for row in rows.into_iter().flatten().filter(|row| !row.original()) {
            let len = short(&row.bytes, 0);
            if let Some((frame, padding)) = row.bytes[2..].split_at_checked(len)
                && padding.iter().all(|&byte| byte == 0)
            {
                recovered.push(frame.to_vec());
            }
        }
        recovered
    }
}

// Zero padding of shorter symbols is implicit in the zip.
fn add(dest: &mut [u8], src: &[u8], factor: u8) {
    let products = &PRODUCT[factor as usize];
    for (d, &s) in dest.iter_mut().zip(src) {
        *d ^= products[s as usize];
    }
}

// Multiplication in GF(256) modulo x^8 + x^4 + x^3 + x^2 + 1.
static PRODUCT: [[u8; 256]; 256] = {
    let mut table = [[0; 256]; 256];
    let mut n = 0;
    while n < 256 {
        let mut x = n as u8;
        let mut bit = 1;
        while bit < 256 {
            let mut i = 0;
            while i < bit {
                table[n][bit + i] = table[n][i] ^ x;
                i += 1;
            }
            x = (x << 1) ^ if x & 128 == 0 { 0 } else { 0x1d };
            bit *= 2;
        }
        n += 1;
    }
    table
};
