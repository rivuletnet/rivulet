//! Section 5.5 generation coding is shared by application packets and
//! public KEM messages. No secret key material enters these tables.
// §5.11. Stream repairs use generation zero and a 16-bit ordinal.
pub(super) fn repair_seed(generation: u32, ordinal: u16) -> u32 {
    let mut z = (u64::from(generation) << 32) | u64::from(ordinal);
    z = (z ^ (z >> 33)).wrapping_mul(0xff51_afd7_ed55_8ccd);
    z = (z ^ (z >> 33)).wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    (z ^ (z >> 33)) as u32
}

pub(super) fn coefficients(seed: u32) -> impl Iterator<Item = u8> {
    let mut state = (u64::from(seed) << 1) | 1;
    std::iter::repeat_with(move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state as u8).max(1)
    })
}

pub(super) fn multiply(a: u8, b: u8) -> u8 {
    PRODUCT[a as usize][b as usize]
}

pub(super) fn normalize<'a>(pivot: u8, row: impl Iterator<Item = &'a mut u8>) {
    let inverse = PRODUCT[pivot as usize]
        .iter()
        .position(|&v| v == 1)
        .expect("nonzero pivot");
    for byte in row {
        *byte = PRODUCT[inverse][*byte as usize];
    }
}

// Zero padding of shorter symbols is implicit in the zip.
pub(super) fn add(dest: &mut [u8], src: &[u8], factor: u8) {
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

impl Generation {
    pub(crate) fn source(&mut self, index: usize, frame: &[u8]) -> Vec<(usize, Vec<u8>)> {
        self.sources([(index, frame)])
    }

    // A batch of late originals can reach full rank partway through a
    // packet. Install both halves of every original before recovering.
    pub(super) fn sources<'a>(
        &mut self,
        frames: impl IntoIterator<Item = (usize, &'a [u8])>,
    ) -> Vec<(usize, Vec<u8>)> {
        for (index, frame) in frames {
            self.insert_source(index, frame);
        }
        self.recover()
    }

    fn insert_source(&mut self, index: usize, frame: &[u8]) {
        if self.width == 0 && index >= self.rows.len() {
            self.rows.resize_with(index + 1, || None);
        }
        let Some(slot) = self.rows.get_mut(index) else {
            return;
        };
        if (self.width != 0 && frame.len() + 2 > self.width)
            || slot.as_ref().is_some_and(Row::original)
        {
            return;
        }
        // Prefer an original over a repair with the same pivot. The displaced
        // row can still supply an independent equation for a later column.
        let original = Row {
            coefficients: Vec::new(),
            bytes: symbol(frame),
        };
        if let Some(displaced) = slot.replace(original) {
            self.insert(displaced);
        } else {
            self.rank += 1;
        }
    }

    pub(crate) fn repair(&mut self, coefficients: Vec<u8>, bytes: &[u8]) -> Vec<(usize, Vec<u8>)> {
        let k = coefficients.len();
        let width = bytes.len();
        if width < 2 || k == 0 {
            return Vec::new();
        }
        if self.width == 0 {
            if self.rows.len() > k
                || self
                    .rows
                    .iter()
                    .flatten()
                    .any(|row| row.bytes.len() > width)
            {
                return Vec::new();
            }
            self.width = width;
            self.rows.resize_with(k, || None);
        } else if self.width != width || self.rows.len() != k {
            return Vec::new();
        }
        if self.rank < k {
            self.insert(Row {
                coefficients,
                bytes: bytes.to_vec(),
            });
        }
        self.recover()
    }
}

fn symbol(frame: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(2 + frame.len());
    bytes.extend((frame.len() as u16).to_be_bytes());
    bytes.extend_from_slice(frame);
    bytes
}

#[derive(Default)]
pub(crate) struct Generation {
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
                    // Earlier columns are already zero. A normalized pivot
                    // cancels column i without a table lookup.
                    row.coefficients[i] = 0;
                    add(
                        &mut row.coefficients[i + 1..],
                        &pivot.coefficients[i + 1..],
                        c,
                    );
                }
            } else {
                normalize(c, row.coefficients[i..].iter_mut().chain(&mut row.bytes));
                *slot = Some(row);
                self.rank += 1;
                return;
            }
        }
    }

    fn recover(&mut self) -> Vec<(usize, Vec<u8>)> {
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
        for (i, row) in rows
            .into_iter()
            .flatten()
            .enumerate()
            .filter(|(_, row)| !row.original())
        {
            let len = u16::from_be_bytes([row.bytes[0], row.bytes[1]]) as usize;
            if let Some((frame, padding)) = row.bytes[2..].split_at_checked(len)
                && padding.iter().all(|&byte| byte == 0)
            {
                recovered.push((i, frame.to_vec()));
            }
        }
        recovered
    }
}
