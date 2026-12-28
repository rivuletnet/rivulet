//! Incremental SHAKE128 output for protocols with a running mask.
use shake::{ExtendableOutput, Update, XofReader};
use std::fmt;

/// The output stream of SHAKE128 (FIPS 202).
pub struct Shake128(<shake::Shake128 as ExtendableOutput>::Reader);

impl Shake128 {
    /// Absorbs `input` once and starts the output stream.
    pub fn new(input: &[u8]) -> Self {
        let mut hash = shake::Shake128::default();
        hash.update(input);
        Self(hash.finalize_xof())
    }

    /// Fills `out` with the next bytes.
    pub fn read(&mut self, out: &mut [u8]) {
        self.0.read(out);
    }
}

impl fmt::Debug for Shake128 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Shake128").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_input_in_two_reads() {
        let mut output = [0; 32];
        let mut shake = Shake128::new(b"");
        shake.read(&mut output[..5]);
        shake.read(&mut output[5..]);
        assert_eq!(
            hex::encode(output),
            "7f9c2ba4e88f827d616045507605853ed73b8093f6efbc88eb1a6eacfa66ef26"
        );
    }
}
