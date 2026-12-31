//! Section 5.5 generation coding is shared by application packets and
//! public KEM messages. No secret key material enters these tables.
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
