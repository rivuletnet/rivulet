//! The files of the five-minute intervals and of what is still running.
//!
//! `5m-<hour>.bin` holds the saved intervals of one UTC hour (`<hour>` is
//! hours since 1970), each a self-contained record appended as it ends:
//! its start, its strings and its aggregates. `current.bin` holds the
//! running interval and local hour, rewritten whenever intervals change
//! and at exit.
use super::{
    Carried, Family, HOUR_MS, Hour, KEEP_MS, Key, Route, SLOT_ROUTES, SLOT_TOP, Slot, Stats,
    Subject, Tally, Transport,
    codec::{self, Reader, Writer},
    hours,
    lookups::Lookups,
};
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

pub(crate) const CURRENT_FILE: &str = "current.bin";
const SLOTS_MAGIC: &[u8; 4] = b"RVI5";
const CURRENT_MAGIC: &[u8; 4] = b"RVIC";
/// Format of the interval files. 1 had more after the counts of an
/// aggregate, which its record lets a reader skip.
const VERSION: u8 = 2;
/// Format of `current.bin`. 3 to 5 had another tally in the hour and the
/// judgements of then after it; the running interval and the outbound hour
/// table are read from those too, so that an upgrade keeps them.
const CURRENT_VERSION: u8 = 6;

/// Strings of a record, each written once.
#[derive(Default)]
pub(crate) struct Strings<'a> {
    index: HashMap<&'a str, u64>,
    list: Vec<&'a str>,
}

impl<'a> Strings<'a> {
    pub fn add(&mut self, s: &'a str) {
        if !self.index.contains_key(s) {
            self.index.insert(s, self.list.len() as u64);
            self.list.push(s);
        }
    }
    pub fn add_key(&mut self, key: &'a Key) {
        self.add(&key.network);
        if let Some(name) = key.subject.name() {
            self.add(name);
        }
        if let Some(outbound) = &key.outbound {
            self.add(outbound);
        }
    }
    pub fn encode(&self, w: &mut Writer) {
        w.uint(self.list.len() as u64);
        for s in &self.list {
            w.str(s);
        }
    }
    /// A string, added before.
    pub fn encode_str(&self, w: &mut Writer, s: &str) {
        w.uint(self.index[s]);
    }
    /// An optional string, added before.
    pub fn encode_opt(&self, w: &mut Writer, s: Option<&str>) {
        w.uint(s.map_or(0, |s| self.index[s] + 1));
    }
    pub fn encode_key(&self, w: &mut Writer, key: &Key) {
        w.uint(self.index[&*key.network]);
        w.byte(key.subject.tag());
        if let Some(name) = key.subject.name() {
            w.uint(self.index[&**name]);
        }
        w.uint(key.outbound.as_ref().map_or(0, |o| self.index[&**o] + 1));
        w.byte(key.family as u8);
        w.byte(key.transport as u8);
    }
}

/// Strings read back.
pub(crate) struct Table(Vec<Arc<str>>);

impl Table {
    pub fn decode(r: &mut Reader<'_>) -> io::Result<Self> {
        let n = r.uint()?;
        let mut list = Vec::new();
        for _ in 0..n {
            list.push(Arc::from(r.str()?));
        }
        Ok(Table(list))
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn get(&self, i: usize) -> &str {
        &self.0[i]
    }
    /// A string written by [`Strings::encode_str`].
    pub fn decode_str(&self, r: &mut Reader<'_>) -> io::Result<Arc<str>> {
        Ok(self.0[r.index(self.0.len())?].clone())
    }
    /// An optional string written by [`Strings::encode_opt`].
    pub fn decode_opt(&self, r: &mut Reader<'_>) -> io::Result<Option<Arc<str>>> {
        Ok(match r.index(self.0.len() + 1)? {
            0 => None,
            i => Some(self.0[i - 1].clone()),
        })
    }
    pub fn decode_key(&self, r: &mut Reader<'_>) -> io::Result<Key> {
        let string = |r: &mut Reader<'_>| -> io::Result<Arc<str>> {
            Ok(self.0[r.index(self.0.len())?].clone())
        };
        let network = string(r)?;
        let subject = match r.byte()? {
            0 => Subject::Service(string(r)?),
            1 => Subject::Domain(string(r)?),
            2 => Subject::NoDomain,
            3 => Subject::Other,
            4 => Subject::Server(string(r)?),
            _ => return Err(codec::corrupt("subject")),
        };
        let outbound = match r.index(self.0.len() + 1)? {
            0 => None,
            i => Some(self.0[i - 1].clone()),
        };
        Ok(Key {
            network,
            subject,
            outbound,
            family: Family::from_u8(r.byte()?)?,
            transport: Transport::from_u8(r.byte()?)?,
        })
    }
}

/// Writes an interval: its start, strings and aggregates, each aggregate's
/// counts as a record so a reader can skip them.
fn encode_slot<'a>(w: &mut Writer, slot: &Slot, entries: &[(&'a Key, &'a Stats)]) {
    w.record(|w| {
        w.uint(slot.start_ms);
        let mut strings = Strings::default();
        for (key, _) in entries {
            strings.add_key(key);
        }
        for route in slot.routes.keys() {
            strings.add(&route.network);
            strings.add(&route.outbound);
            if let Some(group) = &route.group {
                strings.add(group);
            }
        }
        slot.lookups.add_strings(&mut strings);
        strings.encode(w);
        w.uint(entries.len() as u64);
        for (key, stats) in entries {
            strings.encode_key(w, key);
            w.record(|w| stats.encode(w));
        }
        // The record is length-prefixed. Older readers stop after the
        // aggregates, and older records have no route section.
        if !slot.routes.is_empty() || !slot.lookups.is_empty() {
            w.uint(slot.routes.len() as u64);
            let mut failures = Writer::default();
            for (route, carried) in &slot.routes {
                strings.encode_str(w, &route.network);
                strings.encode_opt(w, route.group.as_deref());
                strings.encode_str(w, &route.outbound);
                w.byte(route.transport as u8);
                w.uint(carried.flows);
                w.uint(carried.up);
                w.uint(carried.down);
                failures.uint(carried.failed);
            }
            // One counter per route in wire order. Older readers skip
            // the rest of the slot after reading the original routes.
            w.raw(&failures.into_bytes());
            if !slot.lookups.is_empty() {
                slot.lookups.encode(w, &strings);
            }
        }
    });
}

/// Calls `visit` with the start of each interval in `r` and each of its
/// aggregates; `visit` reads the counts from the reader it gets if it
/// wants them.
pub(crate) fn visit_slots(
    mut r: Reader<'_>,
    visit: &mut dyn FnMut(u64, Key, Reader<'_>) -> io::Result<()>,
) -> io::Result<()> {
    while !r.is_empty() {
        visit_slot(r.record()?, None, visit)?;
    }
    Ok(())
}

/// [`visit_slots`] for one interval's record, with what follows its
/// aggregates; returns its start.
pub(crate) fn visit_slot(
    mut slot: Reader<'_>,
    rest: Option<(&mut HashMap<Route, Carried>, &mut Lookups)>,
    visit: &mut dyn FnMut(u64, Key, Reader<'_>) -> io::Result<()>,
) -> io::Result<u64> {
    let start = slot.uint()?;
    let table = Table::decode(&mut slot)?;
    for _ in 0..slot.uint()? {
        let key = table.decode_key(&mut slot)?;
        let stats = slot.record()?;
        visit(start, key, stats)?;
    }
    if let Some((routes, lookups)) = rest
        && !slot.is_empty()
    {
        let count = slot.index(SLOT_ROUTES + 1)?;
        let mut decoded = Vec::with_capacity(count);
        for _ in 0..count {
            let route = Route {
                network: table.decode_str(&mut slot)?,
                group: table.decode_opt(&mut slot)?,
                outbound: table.decode_str(&mut slot)?,
                transport: Transport::from_u8(slot.byte()?)?,
            };
            let carried = Carried {
                flows: slot.uint()?,
                failed: 0,
                up: slot.uint()?,
                down: slot.uint()?,
            };
            decoded.push((route, carried));
        }
        if !slot.is_empty() {
            for (_, carried) in &mut decoded {
                carried.failed = slot.uint()?;
                if carried.failed > carried.flows {
                    return Err(codec::corrupt("route failure count"));
                }
            }
        }
        routes.extend(decoded);
        if !slot.is_empty() {
            *lookups = Lookups::decode(&mut slot, &table)?;
        }
    }
    Ok(start)
}

pub(crate) fn decode_stats(mut r: Reader<'_>) -> io::Result<Stats> {
    Stats::decode(&mut r)
}

/// The aggregates of an interval as saved: per network the [`SLOT_TOP`]
/// with the most flows, the rest merged into the network's `Other`.
pub(crate) fn kept(slot: &Slot) -> Vec<(Key, Stats)> {
    let mut by_network: HashMap<&Arc<str>, Vec<(&Key, &Stats)>> = HashMap::new();
    for (key, stats) in &slot.entries {
        by_network
            .entry(&key.network)
            .or_default()
            .push((key, stats));
    }
    let mut out = Vec::new();
    for (network, mut entries) in by_network {
        let other_key = Key::other(network);
        let mut other = slot.entries.get(&other_key).cloned();
        entries.retain(|(key, _)| key.subject != Subject::Other);
        entries.sort_by(|a, b| b.1.flows.cmp(&a.1.flows).then_with(|| a.0.cmp(b.0)));
        for (i, (key, stats)) in entries.into_iter().enumerate() {
            if i < SLOT_TOP {
                out.push((key.clone(), stats.clone()));
            } else {
                other.get_or_insert_with(Stats::default).merge(stats);
            }
        }
        if let Some(other) = other {
            out.push((other_key, other));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn slots_file(dir: &Path, hour: u64) -> PathBuf {
    dir.join(format!("5m-{hour}.bin"))
}

/// Valid length prefixes let us salvage records on both sides of a
/// damaged one. A torn prefix or body leaves no reliable next boundary.
fn salvage(bytes: &[u8], mut accept: impl FnMut(Reader<'_>) -> io::Result<()>) -> io::Result<()> {
    let mut r = Reader::new(bytes);
    let mut result = Ok(());
    while !r.is_empty() {
        result = result.and(accept(r.record()?));
    }
    result
}

/// Saves a finished interval, keeping every complete, valid record. An
/// unreadable file or an unknown version must not be overwritten. Damage
/// inside the known format is reported only after a successful repair.
pub(crate) fn append_slot(dir: &Path, slot: &Slot) -> io::Result<Option<io::Error>> {
    let hour = slot.start_ms / HOUR_MS;
    let path = slots_file(dir, hour);
    let bytes = read_slots(dir, hour)?;
    let mut w = Writer::default();
    codec::write_header(&mut w, SLOTS_MAGIC, VERSION);
    let problem = salvage(&bytes, |record| {
        let rest = (&mut HashMap::new(), &mut Lookups::default());
        visit_slot(record, Some(rest), &mut |_, _, stats| {
            decode_stats(stats).map(drop)
        })?;
        w.uint(record.rest().len() as u64);
        w.raw(record.rest());
        Ok(())
    })
    .err();
    let entries = kept(slot);
    let refs: Vec<_> = entries.iter().map(|(k, s)| (k, s)).collect();
    encode_slot(&mut w, slot, &refs);
    crate::state::write_atomic(&path, &w.into_bytes())?;
    Ok(problem.map(|e| io::Error::new(e.kind(), format!("5m-{hour}.bin: {e}"))))
}

/// The hours with a file of intervals, oldest first.
pub(crate) fn slot_hours(dir: &Path) -> io::Result<Vec<u64>> {
    let files = match std::fs::read_dir(dir) {
        Ok(files) => files,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut hours = Vec::new();
    for file in files {
        if let Some(name) = file?.file_name().to_str()
            && let Some(hour) = name
                .strip_prefix("5m-")
                .and_then(|s| s.strip_suffix(".bin"))
            && let Ok(hour) = hour.parse::<u64>()
            && hour <= u64::MAX / HOUR_MS
        {
            hours.push(hour);
        }
    }
    hours.sort_unstable();
    Ok(hours)
}

/// The saved intervals of `hour`, read whole; nothing for a missing file,
/// an error for an unreadable one.
pub(crate) fn read_slots(dir: &Path, hour: u64) -> io::Result<Vec<u8>> {
    match std::fs::read(slots_file(dir, hour)) {
        Ok(bytes) => {
            let rest = codec::header(&bytes, SLOTS_MAGIC, VERSION)
                .or_else(|e| codec::header(&bytes, SLOTS_MAGIC, 1).map_err(|_| e))?;
            Ok(rest.to_vec())
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// The saved intervals that started in `since_ms..until_ms`, oldest
/// first. Restore complete records and report any gap to the caller.
pub(crate) fn read_range(
    dir: &Path,
    since_ms: u64,
    until_ms: u64,
) -> (Vec<Slot>, Option<io::Error>) {
    let mut slots: Vec<Slot> = Vec::new();
    let mut problem = None;
    if since_ms >= until_ms {
        return (slots, problem);
    }
    for hour in since_ms / HOUR_MS..=(until_ms - 1) / HOUR_MS {
        let restore = |record: Reader<'_>| {
            let mut slot = Slot::new(0);
            let rest = (&mut slot.routes, &mut slot.lookups);
            let start = visit_slot(record, Some(rest), &mut |start, key, stats| {
                if (since_ms..until_ms).contains(&start) {
                    slot.entries.insert(key, decode_stats(stats)?);
                }
                Ok(())
            })?;
            if (since_ms..until_ms).contains(&start) {
                slot.start_ms = start;
                slots.retain(|s| s.start_ms != start);
                slots.push(slot);
            }
            Ok(())
        };
        if let Err(e) = read_slots(dir, hour).and_then(|bytes| salvage(&bytes, restore)) {
            problem = Some(io::Error::new(e.kind(), format!("5m-{hour}.bin: {e}")));
        }
    }
    slots.sort_by_key(|s| s.start_ms);
    (slots, problem)
}

/// Removes the files of hours older than 48 hours before `now_ms`, and
/// those more than an hour ahead of it (from a clock that went back).
pub(crate) fn prune(dir: &Path, now_ms: u64) -> io::Result<()> {
    let oldest = now_ms.saturating_sub(KEEP_MS) / HOUR_MS;
    let newest = now_ms / HOUR_MS + 1;
    for hour in slot_hours(dir)? {
        if hour < oldest || hour > newest {
            let _ = std::fs::remove_file(slots_file(dir, hour));
        }
    }
    Ok(())
}

/// What `current.bin` holds.
#[derive(Debug)]
pub(crate) struct Current {
    pub slot: Slot,
    pub hour: Hour,
    pub offset_s: i32,
    pub outbounds: hours::Table,
}

pub(crate) fn zigzag(v: i64) -> u64 {
    ((v << 1) ^ (v >> 63)) as u64
}

pub(crate) fn unzigzag(v: u64) -> i64 {
    ((v >> 1) as i64) ^ -((v & 1) as i64)
}

/// `current.bin`.
pub(crate) fn encode_current(
    slot: &Slot,
    hour: &Hour,
    offset_s: i32,
    outbounds: &hours::Table,
) -> Vec<u8> {
    let mut w = Writer::default();
    codec::write_header(&mut w, CURRENT_MAGIC, CURRENT_VERSION);
    w.uint(zigzag(i64::from(offset_s)));
    let entries: Vec<_> = slot.entries.iter().collect();
    encode_slot(&mut w, slot, &entries);
    w.record(|w| {
        w.uint(zigzag(hour.local_hour));
        w.uint(hour.last_ms);
        let mut strings = Strings::default();
        for key in hour.entries.keys() {
            strings.add_key(key);
        }
        strings.encode(w);
        w.uint(hour.entries.len() as u64);
        for (key, tally) in &hour.entries {
            strings.encode_key(w, key);
            tally.encode(w);
        }
    });
    outbounds.encode(&mut w);
    w.into_bytes()
}

/// Reads `current.bin`; none when it does not exist.
pub(crate) fn read_current(dir: &Path) -> io::Result<Option<Current>> {
    let bytes = match std::fs::read(dir.join(CURRENT_FILE)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let rest = (3..=CURRENT_VERSION)
        .rev()
        .find_map(|v| codec::header(&bytes, CURRENT_MAGIC, v).ok())
        .map_or_else(|| codec::header(&bytes, CURRENT_MAGIC, CURRENT_VERSION), Ok)?;
    let version = bytes[4];
    let mut r = Reader::new(rest);
    let offset_s = i32::try_from(unzigzag(r.uint()?)).map_err(|_| codec::corrupt("offset"))?;
    let mut slot = Slot::new(0);
    let rest = (&mut slot.routes, &mut slot.lookups);
    slot.start_ms = visit_slot(r.record()?, Some(rest), &mut |_, key, stats| {
        slot.entries.insert(key, decode_stats(stats)?);
        Ok(())
    })?;
    let mut h = r.record()?;
    let mut hour = Hour::new(unzigzag(h.uint()?));
    hour.last_ms = h.uint()?;
    if version == CURRENT_VERSION {
        let table = Table::decode(&mut h)?;
        for _ in 0..h.uint()? {
            let key = table.decode_key(&mut h)?;
            hour.entries.insert(key, Tally::decode(&mut h)?);
        }
    } else {
        r.record()?;
    }
    let outbounds = if version >= 4 {
        hours::Table::decode(&mut r, true)?
    } else {
        hours::Table::new(hour.local_hour, offset_s)
    };
    if version == 5 {
        // Discard the length-delimited group choices without allocating them.
        r.record()?;
    }
    Ok(Some(Current {
        slot,
        hour,
        offset_s,
        outbounds,
    }))
}
