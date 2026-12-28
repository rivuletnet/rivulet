//! What is usual, per aggregate ([`Tally`]), in `reference.bin`.
//!
//! Each local hour is merged into it once it is over. The first one of a
//! later day than the aggregate last had samples on finds its counts
//! decayed by 0.8, so that what is usual follows within days and one odd
//! evening changes little. The hour of the day makes no difference: hours
//! kept apart need weeks until each has enough samples, and an evening that
//! is slow every day is a trouble every day.
//!
//! The file holds its strings, then one record per aggregate: the key, when
//! it last had samples, the local hour last merged into it and its tally.
//! Counts are sixteenths of a sample. An older version is dropped, an
//! unknown one must survive a downgrade.
use super::{
    Hour, Key, REFERENCE_KEYS, SCALE, Tally,
    codec::{self, Reader, Writer},
    store::{Strings, Table, unzigzag, zigzag},
};
use std::{collections::BTreeMap, io, path::Path};

pub(crate) const FILE: &str = "reference.bin";
const MAGIC: &[u8; 4] = b"RVIR";
/// 4 has no cells for the hours of the day, and keeps answers and losses.
const VERSION: u8 = 4;

#[derive(Debug, Default)]
pub(crate) struct Record {
    pub last_ms: u64,
    pub last_hour: i64,
    pub tally: Tally,
}

pub(crate) type Reference = BTreeMap<Key, Record>;

fn bytes(dir: &Path) -> io::Result<Vec<u8>> {
    match std::fs::read(dir.join(FILE)) {
        Ok(bytes) if bytes.starts_with(MAGIC) && bytes.get(4).is_some_and(|v| *v < VERSION) => {
            Ok(Vec::new())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        read => read,
    }
}

fn parse(bytes: &[u8]) -> io::Result<Reference> {
    let mut out = Reference::new();
    if bytes.is_empty() {
        return Ok(out);
    }
    let mut r = Reader::new(codec::header(bytes, MAGIC, VERSION)?);
    let table = Table::decode(&mut r)?;
    for _ in 0..r.uint()? {
        let mut r = r.record()?;
        out.insert(
            table.decode_key(&mut r)?,
            Record {
                last_ms: r.uint()?,
                last_hour: unzigzag(r.uint()?),
                tally: Tally::decode(&mut r)?,
            },
        );
    }
    if !r.is_empty() {
        return Err(codec::corrupt("reference"));
    }
    Ok(out)
}

/// Reads `reference.bin`; empty when it does not exist.
pub(crate) fn read(dir: &Path) -> io::Result<Reference> {
    parse(&bytes(dir)?)
}

/// Merges `hour` into it, and evicts the aggregates without samples for
/// longest beyond [`REFERENCE_KEYS`]. A broken one starts over.
pub(crate) fn merge(dir: &Path, hour: &Hour) -> io::Result<()> {
    let bytes = bytes(dir)?;
    if bytes.starts_with(MAGIC) && bytes.get(4).is_some_and(|v| *v > VERSION) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("{FILE}: unsupported format version {}", bytes[4]),
        ));
    }
    let mut reference = parse(&bytes).unwrap_or_default();
    add(&mut reference, hour);
    crate::state::write_atomic(&dir.join(FILE), &encode(&reference))
}

fn add(reference: &mut Reference, hour: &Hour) {
    for (key, added) in &hour.entries {
        let record = reference.entry(key.clone()).or_default();
        if hour.local_hour.div_euclid(24) > record.last_hour.div_euclid(24) {
            record.tally.decay();
        }
        record.tally.merge(added, SCALE);
        record.last_ms = record.last_ms.max(hour.last_ms);
        record.last_hour = record.last_hour.max(hour.local_hour);
    }
    if reference.len() > REFERENCE_KEYS {
        let mut last: Vec<(u64, Key)> = reference
            .iter()
            .map(|(key, r)| (r.last_ms, key.clone()))
            .collect();
        last.sort();
        for (_, key) in &last[..last.len() - REFERENCE_KEYS] {
            reference.remove(key);
        }
    }
}

fn encode(reference: &Reference) -> Vec<u8> {
    let mut w = Writer::default();
    codec::write_header(&mut w, MAGIC, VERSION);
    let mut strings = Strings::default();
    for key in reference.keys() {
        strings.add_key(key);
    }
    strings.encode(&mut w);
    w.uint(reference.len() as u64);
    for (key, record) in reference {
        w.record(|w| {
            strings.encode_key(w, key);
            w.uint(record.last_ms);
            w.uint(zigzag(record.last_hour));
            record.tally.encode(w);
        });
    }
    w.into_bytes()
}
