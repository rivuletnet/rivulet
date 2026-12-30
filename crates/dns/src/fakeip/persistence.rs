//! The v1 JSON file always contains the durable reservation. For a large
//! table, it also names an immutable checkpoint and contains only mappings
//! added since then. Write the inactive checkpoint first and publish it by
//! replacing the JSON file. Neither crash point invalidates the old pair.
//! Explicit saves (including handover) produce a standalone v1 file.
#[cfg(test)]
use super::tests;
use super::{Allocation, FakeIpRanges, FakeIpStore, Inner, RESERVATION, SAVE_INTERVAL, address};
use rivulet_core::addr::DomainName;
use serde::{Deserialize, Serialize, Serializer};
use std::{
    fs, io,
    io::Write,
    path::{Path, PathBuf},
    time::Instant,
};

const CHECKPOINT_INTERVAL: u64 = 16 * RESERVATION;

#[derive(Default)]
pub(super) struct Writer {
    file: Option<PathBuf>,
    detached: Option<PathBuf>,
    reserved: u64,
    base: Option<Base>,
    dirty: bool,
    /// Only this process's writes count. Merely loading another owner's
    /// checkpoint must never trigger a final save on drop.
    saved_at: Option<Instant>,
    /// Checkpoint that must remain untouched until a standalone write
    /// succeeds (failed publication or a change of ranges).
    unpublished: Option<Base>,
    /// A failed takeover must not allow writes based on a stale counter.
    pending: Option<Reload>,
}

#[derive(Clone, Copy)]
enum Reload {
    Takeover,
    Resume,
}

#[derive(Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
struct Base {
    slot: bool,
    next: u64,
}

impl Base {
    fn path(self, file: &Path) -> PathBuf {
        file.with_added_extension(if self.slot {
            "checkpoint-a"
        } else {
            "checkpoint-b"
        })
    }
}

#[derive(Serialize, Deserialize)]
struct Persisted<E = Vec<(u64, String)>> {
    version: u32,
    inet4: Option<String>,
    inet6: Option<String>,
    reserved: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base: Option<Base>,
    entries: E,
}

// Clone only references under the map lock, serialize the strings later.
struct Entries(Vec<(u64, DomainName)>);

impl Serialize for Entries {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().map(|(i, n)| (*i, n.as_str())))
    }
}

impl Writer {
    pub(super) fn configure(
        &mut self,
        store: &FakeIpStore,
        ranges: FakeIpRanges,
        file: Option<PathBuf>,
    ) -> io::Result<()> {
        let inner = store.lock();
        if inner.retained.is_some() {
            return Err(io::Error::other(
                "the inferred pool cannot use explicit configuration",
            ));
        }
        let keep = inner.ranges == Some(ranges);
        drop(inner);
        if keep && self.file == file {
            // Retry a failed initial write, otherwise leave a live store alone.
            if self.saved_at.is_none() && self.dirty {
                self.save(store)?;
            }
            return Ok(());
        }
        self.save(store)?;
        let mut writer = Self {
            file,
            ..Self::default()
        };
        // Loading a matching file must not write it: the previous process
        // can still be serving queries until detach.
        if !writer.restore(store, ranges, keep)? {
            if !keep {
                store.replace(Inner {
                    ranges: Some(ranges),
                    ..Inner::default()
                });
            }
            writer.dirty = true;
        }
        *self = writer;
        self.save(store)
    }

    pub(super) fn reload(&mut self, store: &FakeIpStore) -> io::Result<()> {
        self.pending = Some(Reload::Takeover);
        self.finish_reload(store)
    }

    fn finish_reload(&mut self, store: &FakeIpStore) -> io::Result<()> {
        if self.pending.is_some()
            && let Some(ranges) = store.ranges()
        {
            self.restore(store, ranges, true)?;
            self.pending = None;
        }
        Ok(())
    }

    fn restore(
        &mut self,
        store: &FakeIpStore,
        ranges: FakeIpRanges,
        keep: bool,
    ) -> io::Result<bool> {
        let Some(path) = &self.file else {
            return Ok(false);
        };
        let Some(saved) = load(path)? else {
            // Initial setup can create a new file. During handover the other
            // process may have issued addresses since we last read it.
            if self.pending.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "missing FakeIP reservation during handover",
                ));
            }
            return Ok(false);
        };
        if !saved.matches(ranges) {
            if self.pending.is_none() {
                // Retire the old checkpoint only after publishing the new ranges.
                self.unpublished = saved.base;
            }
            return Ok(false);
        }
        // The successor may have started serving before the handover
        // rolled back. Never overwrite its reservation with our older one.
        if matches!(self.pending, Some(Reload::Resume)) && saved.reserved <= self.reserved {
            return Ok(false);
        }
        let next = if keep {
            store.lock().next.max(saved.reserved)
        } else {
            saved.reserved
        };
        let mut inner = Inner {
            ranges: Some(ranges),
            next,
            ..Inner::default()
        };
        if let Some(base) = saved.base {
            let checkpoint = load(&base.path(path))?
                .filter(|c| {
                    base.next <= saved.reserved
                        && c.matches(ranges)
                        && c.reserved == base.next
                        && c.base.is_none()
                })
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "invalid FakeIP checkpoint")
                })?;
            checkpoint.apply(&mut inner);
        }
        self.base = saved.base;
        self.reserved = saved.reserved;
        self.dirty = next > saved.reserved;
        self.saved_at = None;
        self.unpublished = None;
        saved.apply(&mut inner);
        inner.evict();
        store.replace(inner);
        Ok(true)
    }

    // The DNS worker can finish a query here only if no I/O is needed.
    pub(super) fn try_allocate(
        &mut self,
        store: &FakeIpStore,
        name: &DomainName,
    ) -> Option<Allocation> {
        if self.pending.is_some() {
            return None;
        }
        if self.file.is_some() {
            let inner = store.lock();
            if self.due() || inner.next >= self.reserved {
                if !self.dirty
                    && let Some(ranges) = inner.ranges
                    && let Some(index) = inner.recent(name, ranges.capacity())
                {
                    return Some(Ok(Some(address(&ranges, index))));
                }
                return None;
            }
        }
        Some(self.allocate_one(store, name))
    }

    pub(super) fn allocate(&mut self, store: &FakeIpStore, name: &DomainName) -> Allocation {
        self.finish_reload(store)?;
        let result = self.allocate_one(store, name)?;
        if self.dirty && self.due() {
            // Failing to save the mapping only loses names after a crash.
            let _ = self.persist(store, self.reserved, false);
        }
        Ok(result)
    }

    fn allocate_one(&mut self, store: &FakeIpStore, name: &DomainName) -> Allocation {
        let mut inner = store.lock();
        let Some(ranges) = inner.ranges else {
            return Ok(None);
        };
        let window = ranges.capacity();
        if window == 0 {
            return Ok(Some((None, None)));
        }
        let index = match inner.recent(name, window) {
            Some(index) => index,
            None => {
                let index = inner.next;
                if self.detached.is_some() && index >= self.reserved {
                    return Err(io::Error::other("FakeIP file has been handed over"));
                }
                if self.file.is_some() && index >= self.reserved {
                    // Do not skip an entire small address pool on restart.
                    let block = if window < 2 * RESERVATION {
                        (window - index % window).div_ceil(2)
                    } else {
                        RESERVATION
                    };
                    let end = index
                        .checked_add(block)
                        .ok_or_else(|| io::Error::other("FakeIP counter exhausted"))?;
                    drop(inner);
                    self.persist(store, end, false)?;
                    inner = store.lock();
                }
                inner.next += 1;
                inner.insert(index, name.clone());
                inner.evict();
                self.dirty = true;
                index
            }
        };
        Ok(Some(address(&ranges, index)))
    }

    fn due(&self) -> bool {
        self.file.is_some()
            && self
                .saved_at
                .is_some_and(|at| at.elapsed() >= SAVE_INTERVAL)
    }

    pub(super) fn save(&mut self, store: &FakeIpStore) -> io::Result<()> {
        self.finish_reload(store)?;
        if self.file.is_some() && (self.dirty || (self.base.is_some() && self.saved_at.is_some())) {
            let end = self.reserved.max(store.lock().next);
            self.persist(store, end, true)?;
        }
        Ok(())
    }

    pub(super) fn detach(&mut self, store: &FakeIpStore) -> io::Result<()> {
        self.dirty |= self.base.is_some();
        let saved = self.save(store);
        if let Some(file) = self.file.take() {
            self.detached = Some(file);
        }
        saved
    }

    pub(super) fn reattach(&mut self) {
        if let Some(path) = self.detached.take() {
            self.file = Some(path);
            self.pending = Some(Reload::Resume);
            self.dirty = true;
        }
    }

    fn persist(&mut self, store: &FakeIpStore, reserved: u64, standalone: bool) -> io::Result<()> {
        let path = self.file.as_ref().expect("configured file");
        let inner = store.lock();
        let ranges = inner.ranges.expect("configured ranges");
        let base = if standalone
            || self.unpublished.is_some()
            || inner.names.len() < CHECKPOINT_INTERVAL as usize
        {
            None
        } else if self
            .base
            .is_none_or(|b| inner.next - b.next >= CHECKPOINT_INTERVAL)
        {
            Some(Base {
                slot: self.base.is_none_or(|b| !b.slot),
                next: inner.next,
            })
        } else {
            self.base
        };
        let start = match base {
            Some(b) if self.base == base => b.next,
            _ => 0,
        };
        let entries = Entries(
            inner
                .names
                .range(start..)
                .map(|(i, n)| (*i, n.clone()))
                .collect(),
        );
        drop(inner);

        #[cfg(test)]
        {
            let mut work = WORK.get();
            work.full += usize::from(start == 0);
            work.entries += entries.0.len();
            WORK.set(work);
        }
        let mut saved = Persisted {
            version: 1,
            inet4: ranges.inet4.map(|n| n.to_string()),
            inet6: ranges.inet6.map(|n| n.to_string()),
            reserved,
            base,
            entries,
        };
        if let Some(b) = base
            && base != self.base
        {
            // After a failed directory sync either checkpoint may be live.
            // Retry with a standalone file before touching either slot.
            self.unpublished = Some(b);
            saved.base = None;
            saved.reserved = b.next;
            saved.write(&b.path(path))?;
            saved.entries.0.clear();
            saved.base = base;
            saved.reserved = reserved;
        }
        saved.write(path)?;
        // Only a successful replacement AND directory sync cover this block.
        for obsolete in [self.base, self.unpublished.take()].into_iter().flatten() {
            if base != Some(obsolete) {
                let _ = fs::remove_file(obsolete.path(path));
            }
        }
        self.reserved = reserved;
        self.base = base;
        self.dirty = false;
        self.saved_at = Some(Instant::now());
        Ok(())
    }
}

impl Persisted<Entries> {
    fn write(&self, path: &Path) -> io::Result<()> {
        let bytes = serde_json::to_vec(self).expect("serializable");
        write_atomic(path, &bytes)?;
        #[cfg(test)]
        {
            let mut work = WORK.get();
            work.writes += 1;
            work.bytes += bytes.len();
            WORK.set(work);
        }
        Ok(())
    }
}

impl Persisted {
    fn matches(&self, ranges: FakeIpRanges) -> bool {
        self.inet4 == ranges.inet4.map(|n| n.to_string())
            && self.inet6 == ranges.inet6.map(|n| n.to_string())
    }

    fn apply(self, inner: &mut Inner) {
        for (index, name) in self.entries {
            if index < self.reserved
                && let Ok(name) = DomainName::new(&name)
            {
                inner.insert(index, name);
            }
        }
    }
}

fn load(path: &Path) -> io::Result<Option<Persisted>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let saved: Persisted = serde_json::from_slice(&bytes)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if saved.version != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unknown FakeIP file version",
        ));
    }
    Ok(Some(saved))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_added_extension("tmp");
    let mut file = rivulet_core::fs::create_private(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    #[cfg(test)]
    tests::before(tests::WriteStep::Replace, path)?;
    fs::rename(&tmp, path)?;
    if let Some(dir) = path.parent() {
        #[cfg(test)]
        tests::before(tests::WriteStep::SyncDir, path)?;
        rivulet_core::fs::sync_dir(dir)?;
    }
    Ok(())
}

#[cfg(test)]
#[derive(Debug, Default, Clone, Copy)]
struct Work {
    full: usize,
    entries: usize,
    writes: usize,
    bytes: usize,
}

#[cfg(test)]
thread_local! {
    static WORK: std::cell::Cell<Work> = Default::default();
}

#[cfg(test)]
mod regression {
    use super::*;
    use crate::fakeip::{
        DEFAULT_INET4_RANGE, FAKEIP_FILE,
        tests::{FAIL, WriteStep, name, ranges},
    };
    use std::net::IpAddr;

    fn from_v1(file: &Path, count: u64) -> FakeIpStore {
        // Standalone file produced before checkpoints existed.
        let entries: Vec<_> = (0..count).map(|i| (i, format!("n{i}.test"))).collect();
        let v1 = serde_json::json!({
            "version": 1, "inet4": DEFAULT_INET4_RANGE, "inet6": null,
            "reserved": count, "entries": entries,
        });
        fs::write(file, v1.to_string()).unwrap();
        open(file)
    }

    fn open(file: &Path) -> FakeIpStore {
        let store = FakeIpStore::new();
        store
            .configure(ranges(DEFAULT_INET4_RANGE, None), Some(file.to_owned()))
            .unwrap();
        store
    }

    fn allocate(store: &FakeIpStore, i: u64) -> IpAddr {
        IpAddr::V4(
            store
                .allocate(&name(&format!("n{i}.test")))
                .unwrap()
                .unwrap()
                .0
                .unwrap(),
        )
    }

    #[test]
    fn reservations_copy_a_bounded_suffix_and_recover_both_parts() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FAKEIP_FILE);
        let start = 4 * CHECKPOINT_INTERVAL;
        let store = from_v1(&file, start);
        WORK.set(Work::default());
        let first = allocate(&store, 0);
        let mut last = first;
        for i in start..start + CHECKPOINT_INTERVAL {
            last = allocate(&store, i);
        }
        let work = WORK.get();
        let full_entries = (start..start + CHECKPOINT_INTERVAL)
            .step_by(RESERVATION as usize)
            .sum::<u64>();
        eprintln!("FakeIP reservations: {work:?}, previous full snapshots: {full_entries} entries");
        assert_eq!(work.full, 1, "{work:?}");
        assert_eq!(work.writes, 17, "{work:?}");
        assert_eq!(work.entries, 47_104);
        assert!(work.entries < full_entries as usize / 5, "{work:?}");
        // Fail the publication of the *next* checkpoint after syncing it.
        FAIL.set(Some(WriteStep::Replace));
        assert!(store.allocate(&name("fail.test")).is_err());
        let old = open(&file);
        assert_eq!(old.lookup(first), Some(name("n0.test")));
        assert_eq!(old.lookup(last), None);
        assert_eq!(old.lock().next, start + CHECKPOINT_INTERVAL);
        assert_eq!(
            old.lock().names.len() as u64,
            start + CHECKPOINT_INTERVAL - RESERVATION
        );
        drop(old);
        let issued = allocate(&store, start + CHECKPOINT_INTERVAL);
        // Inspect the on-disk state before the final save.
        let next = open(&file);
        assert_eq!(
            next.lookup(last),
            Some(name(&format!("n{}.test", start + CHECKPOINT_INTERVAL - 1)))
        );
        assert_ne!(allocate(&next, 100_000), issued);
        store.writer().file = None;
        drop(store);
        drop(next);
        let final_save = load(&file).unwrap().unwrap();
        assert!(final_save.base.is_none());
        assert!(final_save.entries.iter().any(|(_, n)| n == "n100000.test"));
    }

    #[test]
    fn takeover_waits_for_both_parts_of_the_latest_reservation() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FAKEIP_FILE);
        let old = from_v1(&file, CHECKPOINT_INTERVAL);
        let new = open(&file);
        let issued = allocate(&old, CHECKPOINT_INTERVAL);
        old.writer().file = None; // Crash before the final standalone save.
        drop(old);

        let base = load(&file).unwrap().unwrap().base.unwrap().path(&file);
        let hidden = dir.path().join("unavailable");
        for part in [&base, &file] {
            fs::rename(part, &hidden).unwrap();
            assert!(new.reload().is_err());
            assert!(new.allocate(&name("pending.test")).is_err());
            assert!(!part.exists());
            fs::rename(&hidden, part).unwrap();
        }
        assert_ne!(allocate(&new, CHECKPOINT_INTERVAL + 1), issued);
        assert_eq!(
            new.lookup("198.18.0.1".parse().unwrap()),
            Some(name("n0.test"))
        );
    }

    #[test]
    fn failed_takeover_read_and_aborted_handover_cannot_rewind_the_counter() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FAKEIP_FILE);
        let old = open(&file);
        let new = open(&file);
        let first = allocate(&old, 0);
        old.detach().unwrap();
        let committed = fs::read(&file).unwrap();
        fs::write(&file, b"{").unwrap();
        assert!(new.reload().is_err());
        assert!(new.allocate(&name("pending.test")).is_err());
        fs::write(&file, committed).unwrap();
        let next = allocate(&new, 1);
        assert_ne!(next, first);
        drop(new);
        old.reattach();
        let resumed = allocate(&old, 2);
        assert_ne!(next, resumed);
        drop(old);
        let restarted = open(&file);
        assert_eq!(restarted.lookup(next), Some(name("n1.test")));
        assert_eq!(restarted.lookup(resumed), Some(name("n2.test")));
    }

    #[test]
    fn a_reservation_cannot_wrap_the_whole_small_pool() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FAKEIP_FILE);
        let small = ranges("10.0.0.0/29", None);
        let old = FakeIpStore::new();
        old.configure(small, Some(file.clone())).unwrap();
        let issued = (0..5).map(|i| allocate(&old, i)).collect::<Vec<_>>();
        old.writer().file = None;
        drop(old);
        let new = FakeIpStore::new();
        new.configure(small, Some(file)).unwrap();
        assert!(!issued.contains(&allocate(&new, 5)));
    }

    #[test]
    fn periodic_save_preserves_renewals_and_handover_writes_standalone_v1() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FAKEIP_FILE);
        let store = from_v1(&file, 40_000);
        let old_ip = "198.18.0.1".parse().unwrap();
        let renewed = allocate(&store, 0);
        assert_ne!(old_ip, renewed);
        store.writer().saved_at = Some(Instant::now() - SAVE_INTERVAL);
        let recent = allocate(&store, 40_001);
        let saved = load(&file).unwrap().unwrap();
        assert!(saved.base.is_some());
        assert_eq!(saved.entries.len(), 2);
        let new = open(&file);
        assert_eq!(new.lookup(old_ip), None);
        assert_eq!(new.lookup(renewed), Some(name("n0.test")));
        assert_eq!(new.lookup(recent), Some(name("n40001.test")));
        let late = allocate(&store, 40_002);
        store.detach().unwrap();
        assert!(load(&file).unwrap().unwrap().base.is_none());
        new.reload().unwrap();
        assert_eq!(new.lookup(late), Some(name("n40002.test")));
        drop(new);
        store.reattach();
        let resumed = allocate(&store, 40_003);
        drop(store);
        let restarted = open(&file);
        assert_eq!(restarted.lookup(resumed), Some(name("n40003.test")));
        restarted
            .configure(ranges("10.0.0.0/16", None), Some(file.clone()))
            .unwrap();
        assert_eq!(restarted.lookup(renewed), None);
        assert_eq!(allocate(&restarted, 0).to_string(), "10.0.0.1");
    }
}
