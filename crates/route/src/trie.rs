//! Finding bits in the bitmaps of breadth-first tries, which are stored as
//! big-endian words with their first bit lowest.

/// How many wanted bits one step of the directory covers: few, since a
/// lookup finds one for every letter of a name.
const STEP: usize = 8;

/// Whether bit `i` is set.
pub(crate) fn bit(bitmap: &[u8], i: usize) -> bool {
    bitmap[byte(i)] & (1 << (i % 8)) != 0
}
/// The byte with bit `i`.
pub(crate) fn byte(i: usize) -> usize {
    i / 64 * 8 + 7 - i % 64 / 8
}
fn word(bitmap: &[u8], i: usize) -> u64 {
    let at = i * 8;
    u64::from_be_bytes(bitmap[at..at + 8].try_into().expect("8 bytes"))
}

/// The first set bit from bit `i` on.
pub(crate) fn next_one(bitmap: &[u8], i: usize) -> usize {
    let mut at = i / 64;
    let mut left = word(bitmap, at) & (u64::MAX << (i % 64));
    while left == 0 {
        at += 1;
        left = word(bitmap, at);
    }
    at * 64 + left.trailing_zeros() as usize
}

/// Where the ones (or zeros) of a bitmap are: one position for every
/// [`STEP`] of them, from which their neighbours are counted.
#[derive(Debug)]
pub(crate) struct Select<const ONES: bool>(Box<[u32]>);
pub(crate) type Ones = Select<true>;
pub(crate) type Zeros = Select<false>;
impl<const ONES: bool> Select<ONES> {
    fn wanted(bitmap: &[u8], i: usize) -> u64 {
        let word = word(bitmap, i);
        if ONES { word } else { !word }
    }
    pub fn new(bitmap: &[u8]) -> Self {
        let mut steps = Vec::new();
        let mut seen = 0;
        for i in 0..bitmap.len() / 8 {
            let word = Self::wanted(bitmap, i);
            let count = word.count_ones() as usize;
            while steps.len() * STEP < seen + count {
                let next = nth(word, steps.len() * STEP - seen);
                steps.push((i * 64 + next) as u32);
            }
            seen += count;
        }
        Self(steps.into_boxed_slice())
    }
    /// Where the wanted bit with `n` wanted ones before it is.
    pub fn position(&self, bitmap: &[u8], n: usize) -> usize {
        let start = self.0[n / STEP] as usize;
        let mut left = n % STEP;
        let mut i = start / 64;
        let mut word = Self::wanted(bitmap, i) & (u64::MAX << (start % 64));
        loop {
            let count = word.count_ones() as usize;
            if left < count {
                return i * 64 + nth(word, left);
            }
            left -= count;
            i += 1;
            word = Self::wanted(bitmap, i);
        }
    }
    pub fn bytes(&self) -> usize {
        size_of_val(&*self.0)
    }
}

/// The place of the set bit with `n` set ones below it.
fn nth(mut word: u64, n: usize) -> usize {
    for _ in 0..n {
        word &= word - 1;
    }
    word.trailing_zeros() as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_are_those_of_every_bit() {
        let mut state = 7u64;
        for density in [1, 8, 60, 63] {
            let bitmap: Vec<u8> = (0..300)
                .flat_map(|_| {
                    let mut word = 0u64;
                    for i in 0..64 {
                        state = state
                            .wrapping_mul(6364136223846793005)
                            .wrapping_add(1442695040888963407);
                        word |= u64::from((state >> 58) < density) << i;
                    }
                    word.to_be_bytes()
                })
                .collect();
            let (ones, zeros) = (Ones::new(&bitmap), Zeros::new(&bitmap));
            let (mut one, mut zero) = (0, 0);
            for i in 0..bitmap.len() * 8 {
                if bit(&bitmap, i) {
                    assert_eq!(ones.position(&bitmap, one), i);
                    one += 1;
                } else {
                    assert_eq!(zeros.position(&bitmap, zero), i);
                    zero += 1;
                }
            }
        }
    }
}
