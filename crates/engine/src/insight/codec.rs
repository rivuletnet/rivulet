//! The compact binary form of the insight files: unsigned LEB128 integers,
//! length-prefixed strings and length-prefixed records, behind a magic
//! number and a format version.
use std::io;

pub(crate) fn corrupt(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("corrupt {what}"))
}

/// Appends values to a buffer.
#[derive(Debug, Default)]
pub(crate) struct Writer(Vec<u8>);

impl Writer {
    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }
    pub fn uint(&mut self, mut v: u64) {
        while v >= 0x80 {
            self.0.push(v as u8 | 0x80);
            v >>= 7;
        }
        self.0.push(v as u8);
    }
    pub fn byte(&mut self, v: u8) {
        self.0.push(v);
    }
    pub fn raw(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }
    pub fn str(&mut self, s: &str) {
        self.uint(s.len() as u64);
        self.raw(s.as_bytes());
    }
    /// Writes what `body` writes, preceded by its length, so a reader can
    /// skip it.
    pub fn record(&mut self, body: impl FnOnce(&mut Writer)) {
        let mut inner = Writer::default();
        body(&mut inner);
        self.uint(inner.0.len() as u64);
        self.raw(&inner.0);
    }
}

/// Reads values from a buffer; every read fails on truncated input.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes }
    }
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
    /// What is left to read.
    pub fn rest(&self) -> &'a [u8] {
        self.bytes
    }
    pub fn uint(&mut self) -> io::Result<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let (&b, rest) = self.bytes.split_first().ok_or_else(|| corrupt("integer"))?;
            self.bytes = rest;
            v |= u64::from(b & 0x7f)
                .checked_shl(shift)
                .filter(|_| shift < 63 || b <= 1)
                .ok_or_else(|| corrupt("integer"))?;
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err(corrupt("integer"))
    }
    /// An integer that must be below `bound`.
    pub fn index(&mut self, bound: usize) -> io::Result<usize> {
        usize::try_from(self.uint()?)
            .ok()
            .filter(|&i| i < bound)
            .ok_or_else(|| corrupt("index"))
    }
    pub fn byte(&mut self) -> io::Result<u8> {
        let (&b, rest) = self.bytes.split_first().ok_or_else(|| corrupt("byte"))?;
        self.bytes = rest;
        Ok(b)
    }
    pub fn raw(&mut self, n: usize) -> io::Result<&'a [u8]> {
        if n > self.bytes.len() {
            return Err(corrupt("length"));
        }
        let (head, rest) = self.bytes.split_at(n);
        self.bytes = rest;
        Ok(head)
    }
    pub fn str(&mut self) -> io::Result<&'a str> {
        let n = usize::try_from(self.uint()?).map_err(|_| corrupt("length"))?;
        std::str::from_utf8(self.raw(n)?).map_err(|_| corrupt("string"))
    }
    /// The body of a record written by [`Writer::record`].
    pub fn record(&mut self) -> io::Result<Reader<'a>> {
        let n = usize::try_from(self.uint()?).map_err(|_| corrupt("length"))?;
        Ok(Reader::new(self.raw(n)?))
    }
}

/// Checks a file's magic number and version, returning the rest.
pub(crate) fn header<'a>(bytes: &'a [u8], magic: &[u8; 4], version: u8) -> io::Result<&'a [u8]> {
    match bytes {
        [m0, m1, m2, m3, v, rest @ ..] if [*m0, *m1, *m2, *m3] == *magic => {
            if *v == version {
                Ok(rest)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unknown format version {v}"),
                ))
            }
        }
        _ => Err(corrupt("header")),
    }
}

pub(crate) fn write_header(w: &mut Writer, magic: &[u8; 4], version: u8) {
    w.raw(magic);
    w.byte(version);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_round_trip() {
        let mut w = Writer::default();
        for v in [0, 1, 127, 128, 300, u64::from(u32::MAX), u64::MAX] {
            w.uint(v);
        }
        w.str("youtube");
        w.record(|w| w.uint(5));
        let bytes = w.into_bytes();
        let mut r = Reader::new(&bytes);
        for v in [0, 1, 127, 128, 300, u64::from(u32::MAX), u64::MAX] {
            assert_eq!(r.uint().unwrap(), v);
        }
        assert_eq!(r.str().unwrap(), "youtube");
        assert_eq!(r.record().unwrap().uint().unwrap(), 5);
        assert!(r.is_empty());
        assert!(r.uint().is_err());
    }

    #[test]
    fn truncated_and_overlong_input_fails() {
        assert!(Reader::new(&[0x80]).uint().is_err());
        assert!(Reader::new(&[0xff; 11]).uint().is_err());
        assert!(Reader::new(&[5, b'a']).str().is_err());
        assert!(Reader::new(&[2, 0xff, 0xfe]).str().is_err());
        assert!(Reader::new(&[3]).index(3).is_err());
        assert!(header(b"RVIX\x01", b"RVI5", 1).is_err());
        assert!(header(b"RVI5\x02", b"RVI5", 1).is_err());
        assert_eq!(header(b"RVI5\x01x", b"RVI5", 1).unwrap(), b"x");
    }
}
