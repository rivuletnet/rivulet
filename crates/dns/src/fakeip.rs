//! FakeIP: the `fakeip` server answers A and AAAA queries with addresses from
//! reserved ranges, one per name, and [`FakeIpStore`] maps them back to the
//! name when a connection to one of them arrives.
//!
//! **Allocation.** Every name gets an index from a counter that only grows.
//! Its IPv4 address is the range's base plus the index modulo the range size,
//! and likewise for IPv6, so one index serves both families. Only the newest
//! `capacity` indexes are live (`capacity` is at most the size of the smaller
//! configured range), which makes the mapping from an address back to its
//! index unique: an older name whose address is reused falls out of the
//! window. A name asked for again keeps its index while that index is in the
//! newer half of the window, and gets a new one otherwise, so names in use
//! never reach the end of the window.
//!
//! **Persistence.** With a file, the counter is reserved ahead in blocks and
//! the end of the reservation is written durably *before* an index from the
//! block is handed out; the mapping itself is written every few seconds and
//! when the store is dropped. After a crash the counter restarts after the
//! reservation, so an address the previous run handed out is never given to
//! another name, even if the newest mappings were lost. A different range
//! configuration starts over.
use crate::{
    message::{self, Question},
    settings::FakeIpSettings,
    upstream::{Exchange, ServerInfo, Upstream},
};
use hickory_proto::rr::{
    RData, Record, RecordType,
    rdata::{A, AAAA},
};
use ipnet::{IpNet, Ipv4Net, Ipv6Net};
use rivulet_core::{addr::DomainName, component::BoxFuture};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    fmt, fs, io,
    io::Write,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

/// Configuration `type` of the FakeIP server.
pub const FAKEIP_TYPE: &str = "fakeip";
/// Default IPv4 range: the benchmarking block of RFC 2544.
pub const DEFAULT_INET4_RANGE: &str = "198.18.0.0/15";
/// Default IPv6 range: the benchmarking block of RFC 5180.
pub const DEFAULT_INET6_RANGE: &str = "2001:2::/48";
/// Default answer TTL in seconds.
pub const DEFAULT_TTL: u32 = 30;
/// Most live names, whatever the ranges.
const MAX_LIVE: u64 = 65_536;
/// Indexes reserved at once when persisting.
const RESERVATION: u64 = 256;
/// Most time a new mapping stays only in memory.
const SAVE_INTERVAL: Duration = Duration::from_secs(5);
/// File name in the cache directory.
pub const FAKEIP_FILE: &str = "fakeip.json";

/// The address ranges a store allocates from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FakeIpRanges {
    /// IPv4 range; `None` answers A queries with no records.
    pub inet4: Option<Ipv4Net>,
    /// IPv6 range; `None` answers AAAA queries with no records.
    pub inet6: Option<Ipv6Net>,
}

impl FakeIpRanges {
    /// Active prefixes, in address-family order.
    pub fn prefixes(self) -> impl Iterator<Item = IpNet> {
        self.inet4
            .map(IpNet::V4)
            .into_iter()
            .chain(self.inet6.map(IpNet::V6))
    }
    fn prefix_for(self, ip: IpAddr) -> Option<IpNet> {
        if ip.is_ipv4() {
            self.inet4.map(IpNet::V4)
        } else {
            self.inet6.map(IpNet::V6)
        }
    }

    /// Usable addresses: the range minus its first address (the network
    /// address) and, for IPv4, its last (the broadcast address).
    fn sizes(&self) -> (Option<u64>, Option<u64>) {
        let v4 = self
            .inet4
            .map(|n| (1u64 << (32 - n.prefix_len())).saturating_sub(2));
        let v6 = self.inet6.map(|n| {
            let bits = 128 - u32::from(n.prefix_len());
            if bits >= 63 {
                u64::MAX / 2
            } else {
                (1u64 << bits).saturating_sub(1)
            }
        });
        (v4, v6)
    }

    /// How many names can be live at once.
    pub(super) fn capacity(&self) -> u64 {
        let (v4, v6) = self.sizes();
        [v4, v6, Some(MAX_LIVE)]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(0)
    }
}

/// Names by FakeIP address and addresses by name, shared by the `fakeip`
/// server (which allocates) and the engine (which looks up the destination
/// of a connection).
pub struct FakeIpStore {
    inferred_ranges: Option<arc_swap::ArcSwap<FakeIpRanges>>,
    inner: Mutex<Inner>,
    /// When the latest addresses handed out were asked for.
    asked: Mutex<Asked>,
}

/// When each of the latest [`Asked::CAPACITY`] addresses handed out was
/// asked for (Unix milliseconds), so a connection to one can show the
/// application's query.
#[derive(Default)]
struct Asked {
    at: HashMap<IpAddr, u64>,
    order: std::collections::VecDeque<(IpAddr, u64)>,
}

impl Asked {
    const CAPACITY: usize = 1024;

    fn record(&mut self, ip: IpAddr, ms: u64) {
        self.at.insert(ip, ms);
        self.order.push_back((ip, ms));
        if self.order.len() > Self::CAPACITY
            && let Some((old, at)) = self.order.pop_front()
            && self.at.get(&old) == Some(&at)
        {
            self.at.remove(&old);
        }
    }
}

struct Inner {
    retained: Option<crate::retention::Retained>,
    ranges: Option<FakeIpRanges>,
    file: Option<PathBuf>,
    /// The file while [`FakeIpStore::detach`]ed.
    detached: Option<PathBuf>,
    /// Name of every live index.
    names: BTreeMap<u64, DomainName>,
    /// Latest index of every live name.
    indexes: HashMap<DomainName, u64>,
    next: u64,
    /// Indexes below this are reserved in the file.
    reserved: u64,
    dirty: bool,
    saved_at: Instant,
}

#[derive(Serialize, Deserialize)]
struct Persisted {
    version: u32,
    inet4: Option<String>,
    inet6: Option<String>,
    reserved: u64,
    entries: Vec<(u64, String)>,
}

impl fmt::Debug for FakeIpStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let inner = self.lock();
        f.debug_struct("FakeIpStore")
            .field("ranges", &inner.ranges)
            .field("live", &inner.names.len())
            .finish()
    }
}

impl Default for FakeIpStore {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeIpStore {
    /// Approximate storage of the live mappings and recent query times.
    pub fn estimated_bytes(&self) -> usize {
        let inner = self.inner.lock().unwrap();
        let mappings = if let Some(retained) = &inner.retained {
            retained.estimated_bytes()
        } else {
            inner.indexes.capacity() * 8 / 7 * (size_of::<(DomainName, u64)>() + 1)
                + inner.names.len() * size_of::<(u64, DomainName)>() * 3 / 2
                + inner
                    .names
                    .values()
                    .map(|n| n.as_str().len() + 2 * size_of::<usize>())
                    .sum::<usize>()
        };
        drop(inner);
        let asked = self.asked.lock().unwrap();
        mappings
            + (asked.at.capacity() * 8 / 7 + asked.order.capacity()) * size_of::<(IpAddr, u64)>()
    }

    /// An unconfigured store: every lookup misses until
    /// [`FakeIpStore::configure`] is called.
    pub fn new() -> Self {
        Self {
            inferred_ranges: None,
            inner: Mutex::new(Inner {
                retained: None,
                ranges: None,
                file: None,
                detached: None,
                names: BTreeMap::new(),
                indexes: HashMap::new(),
                next: 0,
                reserved: 0,
                dirty: false,
                saved_at: Instant::now(),
            }),
            asked: Mutex::default(),
        }
    }

    /// In-memory default pool with stable slots protected by an idle period.
    pub fn destination_pool() -> Self {
        let mut store = Self::new();
        let ranges = FakeIpRanges {
            inet4: Some(DEFAULT_INET4_RANGE.parse().unwrap()),
            inet6: Some(DEFAULT_INET6_RANGE.parse().unwrap()),
        };
        store.inferred_ranges = Some(arc_swap::ArcSwap::from_pointee(ranges));
        {
            let mut inner = store.lock();
            inner.ranges = Some(ranges);
            inner.retained = Some(Default::default());
        }
        store
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sets the ranges and the file the mapping persists in. Loads the file
    /// when the store is new or the file changed; keeps the mapping when only
    /// a reload repeats the same configuration; starts over (and rewrites the
    /// file) when the ranges differ from what was saved or configured.
    pub fn configure(&self, ranges: FakeIpRanges, file: Option<PathBuf>) -> io::Result<()> {
        if self.inferred_ranges.is_some() {
            return Err(io::Error::other(
                "the inferred pool cannot use explicit configuration",
            ));
        }
        let mut inner = self.lock();
        if inner.ranges == Some(ranges) && inner.file == file {
            return Ok(());
        }
        if inner.ranges.is_some() {
            inner.save()?;
        }
        let keep = inner.ranges == Some(ranges);
        inner.ranges = Some(ranges);
        inner.file = file;
        if !keep {
            inner.names.clear();
            inner.indexes.clear();
            inner.next = 0;
            inner.reserved = 0;
        }
        if let Some(path) = inner.file.clone() {
            match load(&path) {
                Ok(Some(saved)) if saved.matches(&ranges) => {
                    inner.names.clear();
                    inner.indexes.clear();
                    for (index, name) in saved.entries {
                        if let Ok(name) = DomainName::new(&name) {
                            inner.indexes.insert(name.clone(), index);
                            inner.names.insert(index, name);
                        }
                    }
                    // Continue after anything the previous run may have used.
                    inner.next = saved.reserved.max(inner.next);
                    inner.reserved = inner.next;
                    inner.evict();
                }
                // A missing file, another configuration or unreadable
                // content: start over.
                Ok(_) | Err(_) => {}
            }
            inner.dirty = true;
            inner.save()?;
        }
        Ok(())
    }

    /// The active prefixes. Ordinary traffic can check an inferred range without a lock.
    pub fn ranges(&self) -> Option<FakeIpRanges> {
        self.inferred_ranges
            .as_ref()
            .map(|r| **r.load())
            .or_else(|| self.lock().ranges)
    }

    /// Publishes the selected prefixes while preserving stable domain slots and their
    /// retention timestamps. All candidates can hold the entire inferred slot window.
    pub fn select_ranges(&self, ranges: FakeIpRanges) -> bool {
        let Some(active) = &self.inferred_ranges else {
            return false;
        };
        let mut inner = self.lock();
        if inner.ranges == Some(ranges) {
            return false;
        }
        inner.ranges = Some(ranges);
        active.store(Arc::new(ranges));
        true
    }

    /// Freeze issued addresses for the desktop exit window. Subsequent DNS queries
    /// cannot introduce new mappings into redemption.
    pub fn issued_addresses(&self) -> Option<(FakeIpRanges, HashMap<IpAddr, DomainName>)> {
        let inner = self.lock();
        let ranges = inner.ranges?;
        let mut issued = HashMap::new();
        let pool = inner.retained.as_ref()?;
        for (slot, name) in pool.names() {
            let (v4, v6) = address(&ranges, slot);
            issued.extend(
                v4.map(IpAddr::V4)
                    .into_iter()
                    .chain(v6.map(IpAddr::V6))
                    .filter(|ip| {
                        ranges
                            .prefix_for(*ip)
                            .is_some_and(|net| pool.issued(net, slot))
                    })
                    .map(|ip| (ip, name.clone())),
            );
        }
        (!issued.is_empty()).then_some((ranges, issued))
    }

    /// Whether `ip` is inside a configured range.
    pub fn contains(&self, ip: IpAddr) -> bool {
        let Some(ranges) = self.ranges() else {
            return false;
        };
        match ip {
            IpAddr::V4(v4) => ranges.inet4.is_some_and(|n| n.contains(&v4)),
            IpAddr::V6(v6) => ranges.inet6.is_some_and(|n| n.contains(&v6)),
        }
    }

    /// When an application last asked for the name `ip` was handed out
    /// for (Unix milliseconds), among the latest answers.
    pub fn asked(&self, ip: IpAddr) -> Option<u64> {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .at
            .get(&ip)
            .copied()
    }

    fn record_asked(&self, ip: IpAddr) {
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .record(ip, ms);
    }

    /// The name an address was allocated for, if it is still live.
    pub fn lookup(&self, ip: IpAddr) -> Option<DomainName> {
        self.mapped_name(ip, true)
    }

    pub(crate) fn has_inferred_name(&self, name: &DomainName) -> bool {
        let inner = self.lock();
        inner
            .ranges
            .zip(inner.retained.as_ref())
            .is_some_and(|(ranges, pool)| pool.has_name(name, ranges))
    }

    /// Inspects a mapping for diagnostics without extending its lifetime.
    pub fn peek(&self, ip: IpAddr) -> Option<DomainName> {
        self.mapped_name(ip, false)
    }

    fn mapped_name(&self, ip: IpAddr, refresh: bool) -> Option<DomainName> {
        let mut inner = self.lock();
        let ranges = inner.ranges?;
        let (size4, size6) = ranges.sizes();
        let (offset, size) = match ip {
            IpAddr::V4(v4) => {
                let net = ranges.inet4?;
                let offset =
                    u64::from(u32::from(v4)).checked_sub(u64::from(u32::from(net.network())))?;
                (offset, size4?)
            }
            IpAddr::V6(v6) => {
                let net = ranges.inet6?;
                let offset = u128::from(v6).checked_sub(u128::from(net.network()))?;
                (u64::try_from(offset).ok()?, size6?)
            }
        };
        // Offset 0 is the network address, never handed out.
        let slot = offset.checked_sub(1)?;
        if slot >= size {
            return None;
        }
        if let Some(pool) = &mut inner.retained {
            if !pool.issued(ranges.prefix_for(ip)?, slot) {
                return None;
            }
            return if refresh {
                pool.lookup(slot, Instant::now())
            } else {
                pool.peek(slot)
            };
        }
        // The only live index with this slot is the newest one at or below
        // `next - 1` congruent to it.
        let newest = inner.next.checked_sub(1)?;
        let index = newest.checked_sub((newest % size + size - slot) % size)?;
        let window = ranges.capacity();
        if inner.next - index > window {
            return None;
        }
        inner.names.get(&index).cloned()
    }

    /// The addresses of `name`, allocating them if needed. `None` without a
    /// configuration.
    pub fn allocate(
        &self,
        name: &DomainName,
    ) -> io::Result<Option<(Option<Ipv4Addr>, Option<Ipv6Addr>)>> {
        let mut inner = self.lock();
        let Some(ranges) = inner.ranges else {
            return Ok(None);
        };
        let window = ranges.capacity();
        if window == 0 {
            return Ok(Some((None, None)));
        }
        if let Some(pool) = &mut inner.retained {
            return Ok(Some(address(
                &ranges,
                pool.allocate(name, ranges, Instant::now())?,
            )));
        }
        let index = match inner.indexes.get(name) {
            // Still in the newer half of the window: keep it.
            Some(&index) if inner.next - index <= window / 2 => index,
            _ => {
                if inner.file.is_some() && inner.next >= inner.reserved {
                    // Durably reserve before handing anything out.
                    let end = inner
                        .next
                        .checked_add(RESERVATION)
                        .ok_or_else(|| io::Error::other("FakeIP counter exhausted"))?;
                    inner.persist(end)?;
                }
                let index = inner.next;
                inner.next += 1;
                if let Some(old) = inner.indexes.insert(name.clone(), index) {
                    inner.names.remove(&old);
                }
                inner.names.insert(index, name.clone());
                inner.evict();
                inner.dirty = true;
                index
            }
        };
        if inner.dirty && inner.saved_at.elapsed() >= SAVE_INTERVAL {
            // Failing to save the mapping only loses names after a crash.
            let _ = inner.save();
        }
        Ok(Some(address(&ranges, index)))
    }

    /// Writes the mapping to the file now, if anything changed.
    pub fn save(&self) -> io::Result<()> {
        self.lock().save()
    }

    /// Saves the mapping and stops writing the file, for a process that
    /// hands its work to another one: from now on that process owns the
    /// file ([`FakeIpStore::reload`]). Lookups go on.
    pub fn detach(&self) -> io::Result<()> {
        let mut inner = self.lock();
        let saved = inner.save();
        if let Some(file) = inner.file.take() {
            inner.detached = Some(file);
        }
        saved
    }

    /// Writes the file again after [`FakeIpStore::detach`], for a handover
    /// that did not happen.
    pub fn reattach(&self) {
        let mut inner = self.lock();
        if let Some(file) = inner.detached.take() {
            inner.file = Some(file);
            inner.dirty = true;
        }
    }

    /// Reads the mapping from the file again, replacing what is in memory,
    /// for a process taking over from one that [`FakeIpStore::detach`]ed
    /// after this one loaded the file. Does nothing when unconfigured or
    /// when the file is for other ranges.
    pub fn reload(&self) -> io::Result<()> {
        let mut inner = self.lock();
        let (Some(path), Some(ranges)) = (inner.file.clone(), inner.ranges) else {
            return Ok(());
        };
        let Some(saved) = load(&path)? else {
            return Ok(());
        };
        if !saved.matches(&ranges) {
            return Ok(());
        }
        inner.names.clear();
        inner.indexes.clear();
        for (index, name) in saved.entries {
            if let Ok(name) = DomainName::new(&name) {
                inner.indexes.insert(name.clone(), index);
                inner.names.insert(index, name);
            }
        }
        inner.next = saved.reserved.max(inner.next);
        inner.reserved = inner.next;
        inner.evict();
        Ok(())
    }
}

impl Drop for FakeIpStore {
    fn drop(&mut self) {
        let _ = self.lock().save();
    }
}

impl Inner {
    /// Forgets indexes that left the window.
    fn evict(&mut self) {
        let Some(ranges) = self.ranges else {
            return;
        };
        let floor = self.next.saturating_sub(ranges.capacity());
        while let Some((&index, _)) = self.names.first_key_value() {
            if index >= floor {
                break;
            }
            let name = self.names.remove(&index).expect("present");
            if self.indexes.get(&name) == Some(&index) {
                self.indexes.remove(&name);
            }
        }
    }

    fn save(&mut self) -> io::Result<()> {
        if !self.dirty {
            return Ok(());
        }
        self.persist(self.reserved.max(self.next))
    }

    fn persist(&mut self, reserved: u64) -> io::Result<()> {
        let (Some(path), Some(ranges)) = (&self.file, self.ranges) else {
            return Ok(());
        };
        let persisted = Persisted {
            version: 1,
            inet4: ranges.inet4.map(|n| n.to_string()),
            inet6: ranges.inet6.map(|n| n.to_string()),
            reserved,
            entries: self
                .names
                .iter()
                .map(|(i, n)| (*i, n.as_str().to_owned()))
                .collect(),
        };
        write_atomic(path, &serde_json::to_vec(&persisted).expect("serializable"))?;
        // Only a successful replacement AND directory sync cover this block.
        self.reserved = reserved;
        self.dirty = false;
        self.saved_at = Instant::now();
        Ok(())
    }
}

impl Persisted {
    fn matches(&self, ranges: &FakeIpRanges) -> bool {
        self.inet4 == ranges.inet4.map(|n| n.to_string())
            && self.inet6 == ranges.inet6.map(|n| n.to_string())
    }
}

fn address(ranges: &FakeIpRanges, index: u64) -> (Option<Ipv4Addr>, Option<Ipv6Addr>) {
    let (size4, size6) = ranges.sizes();
    let v4 = ranges
        .inet4
        .zip(size4)
        .map(|(net, size)| Ipv4Addr::from(u32::from(net.network()) + 1 + (index % size) as u32));
    let v6 = ranges.inet6.zip(size6).map(|(net, size)| {
        Ipv6Addr::from(u128::from(net.network()) + 1 + u128::from(index % size))
    });
    (v4, v6)
}

fn load(path: &Path) -> io::Result<Option<Persisted>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let saved: Persisted = serde_json::from_slice(&bytes)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok((saved.version == 1).then_some(saved))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    let mut file = rivulet_core::fs::create_private(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    #[cfg(test)]
    tests::before(tests::WriteStep::Replace)?;
    fs::rename(&tmp, path)?;
    if let Some(dir) = path.parent() {
        #[cfg(test)]
        tests::before(tests::WriteStep::SyncDir)?;
        rivulet_core::fs::sync_dir(dir)?;
    }
    Ok(())
}

/// The `fakeip` server.
pub(crate) struct FakeIpUpstream {
    info: ServerInfo,
    store: Arc<FakeIpStore>,
    ttl: u32,
}

impl FakeIpUpstream {
    /// Configures the shared store (persisting in `cache_dir`, if given)
    /// with the server's ranges.
    pub(crate) fn build(
        info: ServerInfo,
        fake: &FakeIpSettings,
        store: Option<Arc<FakeIpStore>>,
        cache_dir: Option<&Path>,
    ) -> Result<Self, rivulet_core::component::BuildError> {
        let store = store.ok_or("FakeIP needs the engine's address store")?;
        store
            .configure(fake.ranges, cache_dir.map(|d| d.join(FAKEIP_FILE)))
            .map_err(|e| format!("FakeIP mapping file: {e}"))?;
        Ok(Self {
            info,
            store,
            ttl: fake.ttl,
        })
    }
}

impl Upstream for FakeIpUpstream {
    fn info(&self) -> &ServerInfo {
        &self.info
    }

    fn exchange<'a>(&'a self, question: &'a Question) -> BoxFuture<'a, Exchange> {
        Box::pin(async move { Exchange::single(answer(question, &self.store, self.ttl)) })
    }
}

pub(super) fn answer(
    question: &Question,
    store: &FakeIpStore,
    ttl: u32,
) -> Result<hickory_proto::op::Message, rivulet_core::error::FlowError> {
    let mut answer = message::empty_answer(question);
    let wanted = question.query_type();
    if matches!(wanted, RecordType::A | RecordType::AAAA)
        && let Some(name) = question.domain()
    {
        match store.allocate(&name) {
            Ok(Some((v4, v6))) => {
                let rdata = match wanted {
                    RecordType::A => v4.map(|a| RData::A(A(a))),
                    _ => v6.map(|a| RData::AAAA(AAAA(a))),
                };
                let handed = match wanted {
                    RecordType::A => v4.map(IpAddr::V4),
                    _ => v6.map(IpAddr::V6),
                };
                if let Some(ip) = handed {
                    store.record_asked(ip);
                }
                if let Some(rdata) = rdata {
                    answer.add_answer(Record::from_rdata(question.name().clone(), ttl, rdata));
                }
            }
            Ok(None) => {}
            Err(e) => {
                return Err(rivulet_core::error::FlowError::new(
                    rivulet_core::error::FlowErrorKind::Io,
                    format!("FakeIP reservation failed: {e}"),
                ));
            }
        }
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy, PartialEq)]
    pub(super) enum WriteStep {
        Replace,
        SyncDir,
    }

    thread_local! {
        static FAIL: std::cell::Cell<Option<WriteStep>> = const { std::cell::Cell::new(None) };
    }

    pub(super) fn before(step: WriteStep) -> io::Result<()> {
        if FAIL.get() == Some(step) {
            FAIL.set(None);
            return Err(io::Error::other("injected failure"));
        }
        Ok(())
    }

    fn ranges(v4: &str, v6: Option<&str>) -> FakeIpRanges {
        FakeIpRanges {
            inet4: Some(v4.parse().unwrap()),
            inet6: v6.map(|s| s.parse().unwrap()),
        }
    }

    fn name(s: &str) -> DomainName {
        DomainName::new(s).unwrap()
    }

    fn crash_after_failed_reservation(step: WriteStep) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FAKEIP_FILE);
        let r = ranges(DEFAULT_INET4_RANGE, None);
        let store = FakeIpStore::new();
        store.configure(r, Some(file.clone())).unwrap();
        let durable = fs::read(&file).unwrap();
        FAIL.set(Some(step));
        assert!(store.allocate(&name("failed.test")).is_err());
        // A rename without a directory sync may be lost on power failure.
        if step == WriteStep::SyncDir {
            assert_ne!(fs::read(&file).unwrap(), durable);
            fs::write(&file, &durable).unwrap();
        }
        let issued = store.allocate(&name("issued.test")).unwrap().unwrap();
        std::mem::forget(store);
        let restarted = FakeIpStore::new();
        restarted.configure(r, Some(file)).unwrap();
        let fresh = restarted.allocate(&name("fresh.test")).unwrap().unwrap();
        assert_ne!(issued, fresh);
    }

    #[test]
    fn retries_reservation_after_replace_failure() {
        crash_after_failed_reservation(WriteStep::Replace);
    }

    #[test]
    fn retries_reservation_after_directory_sync_failure() {
        crash_after_failed_reservation(WriteStep::SyncDir);
    }

    #[test]
    fn rotating_one_prefix_preserves_slots_without_issuing_new_addresses() {
        let pool = FakeIpStore::destination_pool();
        let first = pool.ranges().unwrap();
        let name = name("active.test");
        let (v4, v6) = pool.allocate(&name).unwrap().unwrap();
        let old = IpAddr::V4(v4.unwrap());
        let v6 = IpAddr::V6(v6.unwrap());
        let next = FakeIpRanges {
            inet4: Some("10.252.0.0/15".parse().unwrap()),
            ..first
        };
        let new = "10.252.0.1".parse().unwrap();
        pool.select_ranges(next);
        assert!(!pool.contains(old));
        assert_eq!(pool.peek(new), None);
        assert_eq!(pool.peek(v6), Some(name.clone()));
        let frozen = pool.issued_addresses().unwrap().1;
        assert!(!frozen.contains_key(&new));
        assert!(frozen.contains_key(&v6));
        pool.allocate(&name).unwrap();
        assert_eq!(pool.lookup(new), Some(name.clone()));
        pool.select_ranges(first);
        assert_eq!(pool.lookup(old), Some(name));
    }

    #[test]
    fn allocates_and_looks_up_both_families() {
        let store = FakeIpStore::new();
        store
            .configure(ranges("198.18.0.0/15", Some("2001:2::/48")), None)
            .unwrap();
        let (a4, a6) = store.allocate(&name("example.com")).unwrap().unwrap();
        let (a4, a6) = (a4.unwrap(), a6.unwrap());
        assert_eq!(a4, Ipv4Addr::new(198, 18, 0, 1));
        assert_eq!(a6, "2001:2::1".parse::<Ipv6Addr>().unwrap());
        let (b4, _) = store.allocate(&name("b.example")).unwrap().unwrap();
        assert_eq!(b4.unwrap(), Ipv4Addr::new(198, 18, 0, 2));
        // The same name keeps its addresses.
        assert_eq!(
            store.allocate(&name("example.com")).unwrap().unwrap().0,
            Some(a4)
        );
        assert_eq!(store.lookup(a4.into()), Some(name("example.com")));
        assert_eq!(store.lookup(a6.into()), Some(name("example.com")));
        assert_eq!(store.lookup(b4.unwrap().into()), Some(name("b.example")));
        assert_eq!(store.lookup(Ipv4Addr::new(198, 18, 0, 3).into()), None);
        assert_eq!(store.lookup(Ipv4Addr::new(198, 18, 0, 0).into()), None);
        assert_eq!(store.lookup(Ipv4Addr::new(10, 0, 0, 1).into()), None);
        assert!(store.contains(Ipv4Addr::new(198, 19, 255, 255).into()));
        assert!(!store.contains(Ipv4Addr::new(198, 20, 0, 0).into()));
    }

    #[test]
    fn small_range_wraps_and_evicts_the_oldest() {
        let store = FakeIpStore::new();
        // 6 usable addresses: .1 to .6.
        store.configure(ranges("10.0.0.0/29", None), None).unwrap();
        let names: Vec<DomainName> = (0..8).map(|i| name(&format!("n{i}.test"))).collect();
        let mut addrs = Vec::new();
        for n in &names {
            addrs.push(store.allocate(n).unwrap().unwrap().0.unwrap());
        }
        assert_eq!(addrs[0], Ipv4Addr::new(10, 0, 0, 1));
        assert_eq!(addrs[5], Ipv4Addr::new(10, 0, 0, 6));
        // The 7th wrapped onto the first address.
        assert_eq!(addrs[6], Ipv4Addr::new(10, 0, 0, 1));
        assert_eq!(store.lookup(addrs[6].into()), Some(names[6].clone()));
        assert_eq!(store.lookup(addrs[7].into()), Some(names[7].clone()));
        assert_eq!(
            store.lookup(Ipv4Addr::new(10, 0, 0, 3).into()),
            Some(names[2].clone())
        );
        // No AAAA range: no IPv6 address.
        assert_eq!(store.allocate(&names[7]).unwrap().unwrap().1, None);
        // A name in the older half of the window gets a fresh index, here
        // the next one with the same slot.
        let again = store.allocate(&names[2]).unwrap().unwrap().0.unwrap();
        assert_eq!(store.lookup(again.into()), Some(names[2].clone()));
        assert_eq!(
            store.lookup(Ipv4Addr::new(10, 0, 0, 3).into()),
            Some(names[2].clone())
        );
    }

    #[test]
    fn a_detached_store_hands_the_file_to_a_reloading_one() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FAKEIP_FILE);
        let r = ranges("198.18.0.0/15", None);
        let old = FakeIpStore::new();
        old.configure(r, Some(file.clone())).unwrap();
        let a = old.allocate(&name("a.test")).unwrap().unwrap().0.unwrap();
        let new = FakeIpStore::new();
        new.configure(r, Some(file.clone())).unwrap();
        // Allocated by the old process after the new one loaded the file.
        let b = old.allocate(&name("b.test")).unwrap().unwrap().0.unwrap();
        old.detach().unwrap();
        new.reload().unwrap();
        assert_eq!(new.lookup(a.into()), Some(name("a.test")));
        assert_eq!(new.lookup(b.into()), Some(name("b.test")));
        let c = new.allocate(&name("c.test")).unwrap().unwrap().0.unwrap();
        assert!(c != a && c != b);
        // The old store no longer writes the file, not even when dropped.
        old.allocate(&name("d.test")).unwrap();
        drop(old);
        new.save().unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("c.test") && !text.contains("d.test"),
            "{text}"
        );
    }

    #[test]
    fn persists_and_never_reuses_after_a_crash() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FAKEIP_FILE);
        let r = ranges("198.18.0.0/15", None);
        let first = {
            let store = FakeIpStore::new();
            store.configure(r, Some(file.clone())).unwrap();
            let a = store
                .allocate(&name("kept.test"))
                .unwrap()
                .unwrap()
                .0
                .unwrap();
            store.save().unwrap();
            // Allocated after the last save: lost in a crash.
            store.allocate(&name("lost.test")).unwrap();
            std::mem::forget(store);
            a
        };
        let store = FakeIpStore::new();
        store.configure(r, Some(file.clone())).unwrap();
        assert_eq!(store.lookup(first.into()), Some(name("kept.test")));
        let fresh = store
            .allocate(&name("new.test"))
            .unwrap()
            .unwrap()
            .0
            .unwrap();
        // Past the whole reservation of the previous run.
        assert!(
            u32::from(fresh) > u32::from(first) + RESERVATION as u32 - 1,
            "{fresh}"
        );
        assert_eq!(
            store.allocate(&name("kept.test")).unwrap().unwrap().0,
            Some(first)
        );
        drop(store);

        // Different ranges start over.
        let store = FakeIpStore::new();
        store
            .configure(ranges("198.18.0.0/16", None), Some(file.clone()))
            .unwrap();
        assert_eq!(store.lookup(first.into()), None);
        assert_eq!(
            store.allocate(&name("x.test")).unwrap().unwrap().0,
            Some(Ipv4Addr::new(198, 18, 0, 1))
        );
    }

    #[test]
    fn only_the_latest_answers_are_remembered() {
        let mut asked = Asked::default();
        let ip = |n: u32| IpAddr::from(Ipv4Addr::from(n));
        for n in 0..(Asked::CAPACITY as u32 + 10) {
            asked.record(ip(n), u64::from(n));
        }
        assert_eq!(asked.at.len(), Asked::CAPACITY);
        assert!(!asked.at.contains_key(&ip(9)));
        // Asked again: the newer time counts, and the older entry leaving
        // the window does not take it away.
        asked.record(ip(20), 5_000);
        for n in 0..(Asked::CAPACITY as u32) {
            asked.record(ip(100_000 + n), 0);
            if n == 0 {
                assert_eq!(asked.at.get(&ip(20)), Some(&5_000));
            }
        }
        assert_eq!(asked.at.len(), Asked::CAPACITY);
    }

    #[test]
    fn answers_questions() {
        let store = Arc::new(FakeIpStore::new());
        store
            .configure(ranges("198.18.0.0/15", None), None)
            .unwrap();
        let upstream = FakeIpUpstream {
            info: ServerInfo {
                tag: rivulet_core::tag::Tag::new("fake").unwrap(),
                kind: crate::upstream::ServerKind::FakeIp,
                address: None,
                detour: None,
                cache: crate::settings::CachePolicy::default(),
                client_subnet: None,
            },
            store: store.clone(),
            ttl: 30,
        };
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let handed = IpAddr::from(Ipv4Addr::new(198, 18, 0, 1));
        assert_eq!(store.asked(handed), None);
        let q = Question::for_domain(&name("example.com"), RecordType::A);
        let reply = rt.block_on(upstream.exchange(&q)).result.unwrap();
        assert_eq!(message::addresses(&reply), [handed]);
        // The query is remembered for the connection to the address.
        assert!(store.asked(handed).is_some_and(|ms| ms > 0));
        assert_eq!(reply.answers[0].ttl, 30);
        let q = Question::for_domain(&name("example.com"), RecordType::AAAA);
        let reply = rt.block_on(upstream.exchange(&q)).result.unwrap();
        assert!(reply.answers.is_empty());
        let q = Question::for_domain(&name("example.com"), RecordType::MX);
        assert!(
            rt.block_on(upstream.exchange(&q))
                .result
                .unwrap()
                .answers
                .is_empty()
        );
    }
}
