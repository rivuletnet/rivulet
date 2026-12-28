//! Reverse mapping: addresses seen in hijacked answers, back to the names queried.
use rivulet_core::addr::DomainName;
use rivulet_route::{Candidate, DomainFact, UnknownReason};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::time::Instant;

/// Reverse mapping limits.
#[derive(Clone, Copy, Debug)]
pub struct ReverseOptions {
    /// Candidates kept per address; more names than this make the address
    /// unknown (CDN addresses shared by many sites).
    pub max_candidates: usize,
    /// How long a name stays after its TTL, marked unreliable, because
    /// applications keep using addresses past the TTL.
    pub grace: Duration,
    /// Addresses tracked; the one that would expire first is evicted beyond this.
    pub capacity: usize,
}
impl Default for ReverseOptions {
    fn default() -> Self {
        Self {
            max_candidates: 8,
            grace: Duration::from_secs(600),
            capacity: 65536,
        }
    }
}

/// Counters for judging whether the mapping works in daily use.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
pub struct ReverseStats {
    /// Lookups answered with candidates.
    pub candidates: u64,
    /// Lookups that found more names than the candidate limit.
    pub too_many: u64,
    /// Lookups that found nothing.
    pub no_mapping: u64,
}

// An absent name marks overflow. Store the end of its grace period
// just like a regular name, so the common one-name address needs no
// separate overflow or eviction timestamp.
struct Slot {
    name: Option<DomainName>,
    until: Instant,
}
type Address = Vec<Slot>;

fn drop_at(slots: &[Slot]) -> Instant {
    slots
        .iter()
        .map(|s| s.until)
        .max()
        .expect("indexed address")
}

// DomainName clones already share their strings within a single answer.
// Intern across separate replies and handovers too. Counts are map-local:
// a flow retaining a name must not keep it in this index after eviction.
#[derive(Default)]
struct Names(HashMap<DomainName, usize>);
impl Names {
    fn acquire(&mut self, name: &DomainName) -> DomainName {
        let entry = self.0.entry(name.clone());
        let shared = entry.key().clone();
        *entry.or_default() += 1;
        shared
    }
    fn release(&mut self, slot: &Slot) {
        if let Some(name) = &slot.name {
            let count = self.0.get_mut(name).expect("interned name");
            *count -= 1;
            if *count == 0 {
                self.0.remove(name);
            }
        }
    }
}

// Keep four-byte IPv4 keys in the eviction index. Compare the two
// heads as (time, IpAddr) to preserve the original tie-break.
#[derive(Default)]
struct Order {
    v4: BTreeSet<(Instant, Ipv4Addr)>,
    v6: BTreeSet<(Instant, Ipv6Addr)>,
}
impl Order {
    fn insert(&mut self, at: Instant, ip: IpAddr) {
        match ip {
            IpAddr::V4(a) => self.v4.insert((at, a)),
            IpAddr::V6(a) => self.v6.insert((at, a)),
        };
    }
    fn remove(&mut self, at: Instant, ip: IpAddr) {
        match ip {
            IpAddr::V4(a) => self.v4.remove(&(at, a)),
            IpAddr::V6(a) => self.v6.remove(&(at, a)),
        };
    }
    fn first(&self) -> Option<(Instant, IpAddr)> {
        self.v4
            .first()
            .map(|&(at, a)| (at, IpAddr::V4(a)))
            .into_iter()
            .chain(self.v6.first().map(|&(at, a)| (at, IpAddr::V6(a))))
            .min()
    }
}

#[derive(Default)]
struct State {
    addresses: HashMap<IpAddr, Address>,
    order: Order,
    names: Names,
}
impl State {
    fn evict(&mut self, at: Instant, ip: IpAddr) {
        self.order.remove(at, ip);
        if let Some(slots) = self.addresses.remove(&ip) {
            for slot in slots {
                self.names.release(&slot);
            }
        }
    }
    fn add(
        &mut self,
        ip: IpAddr,
        name: Option<&DomainName>,
        until: Instant,
        limit: usize,
        recorded: Option<Instant>,
    ) {
        let slots = self
            .addresses
            .entry(ip)
            .or_insert_with(|| Vec::with_capacity(1));
        if !slots.is_empty() {
            self.order.remove(drop_at(slots), ip);
        }
        if let Some(now) = recorded {
            slots.retain(|s| {
                if s.until > now {
                    return true;
                }
                self.names.release(s);
                false
            });
        }
        if let Some(slot) = slots.iter_mut().find(|s| s.name.as_ref() == name) {
            if recorded.is_some() || name.is_none() {
                slot.until = slot.until.max(until);
            }
        } else if let Some(name) = name
            && slots.iter().filter(|s| s.name.is_some()).count() < limit
        {
            slots.push(Slot {
                name: Some(self.names.acquire(name)),
                until,
            });
        } else if name.is_none() || recorded.is_some() {
            if let Some(mark) = slots.iter_mut().find(|s| s.name.is_none()) {
                mark.until = mark.until.max(until);
            } else {
                slots.push(Slot { name: None, until });
            }
        }
        if slots.is_empty() {
            self.addresses.remove(&ip);
        } else {
            self.order.insert(drop_at(slots), ip);
        }
    }
}

/// One name of an address, in a form another process can load
/// ([`ReverseMap::export`]), for an upgrade that keeps the mapping.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExportedName {
    /// The address.
    pub ip: IpAddr,
    /// The name, or `None` for the mark that more names than the limit
    /// were seen.
    pub name: Option<String>,
    /// Milliseconds until the name's TTL (or the mark) ends; negative
    /// when it already has.
    pub expires_in_ms: i64,
}

fn signed_ms(at: Instant, now: Instant) -> i64 {
    if at >= now {
        i64::try_from(at.duration_since(now).as_millis()).unwrap_or(i64::MAX)
    } else {
        -i64::try_from(now.duration_since(at).as_millis()).unwrap_or(i64::MAX)
    }
}

fn from_signed_ms(ms: i64, now: Instant) -> Instant {
    let delta = Duration::from_millis(ms.unsigned_abs());
    if ms >= 0 {
        now + delta
    } else {
        now.checked_sub(delta).unwrap_or(now)
    }
}

/// IP → candidate names, recorded from hijacked and fixed answers. Thread-safe.
pub struct ReverseMap {
    options: ReverseOptions,
    state: Mutex<State>,
    candidates: AtomicU64,
    too_many: AtomicU64,
    no_mapping: AtomicU64,
}
impl std::fmt::Debug for ReverseMap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReverseMap")
            .field("options", &self.options)
            .field("stats", &self.stats())
            .finish_non_exhaustive()
    }
}
impl ReverseMap {
    /// Estimate the map, candidate storage, both eviction trees and
    /// shared strings. Count each name exactly once across addresses.
    pub fn estimated_bytes(&self) -> usize {
        let state = self.state.lock().unwrap();
        let names = &state.names.0;
        state.addresses.capacity() * 8 / 7 * (size_of::<(IpAddr, Address)>() + 1)
            + state
                .addresses
                .values()
                .map(|v| v.capacity())
                .sum::<usize>()
                * size_of::<Slot>()
            + (state.order.v4.len() * size_of::<(Instant, Ipv4Addr)>()
                + state.order.v6.len() * size_of::<(Instant, Ipv6Addr)>())
                * 3
                / 2
            + names.capacity() * 8 / 7 * (size_of::<(DomainName, usize)>() + 1)
            + names
                .keys()
                .map(|n| n.as_str().len() + 2 * size_of::<usize>())
                .sum::<usize>()
    }

    /// Creates an empty map.
    pub fn new(options: ReverseOptions) -> Self {
        Self {
            options,
            state: Mutex::default(),
            candidates: AtomicU64::new(0),
            too_many: AtomicU64::new(0),
            no_mapping: AtomicU64::new(0),
        }
    }
    /// Records the addresses of an answer to a query for `name`, with their TTLs in seconds.
    pub fn record(&self, name: &DomainName, addresses: &[(IpAddr, u32)]) {
        if addresses.is_empty() {
            return;
        }
        let now = Instant::now();
        let grace = self.options.grace;
        let mut state = self.state.lock().unwrap();
        while let Some((at, ip)) = state.order.first() {
            if at > now {
                break;
            }
            state.evict(at, ip);
        }
        for &(ip, ttl) in addresses {
            if state.addresses.len() >= self.options.capacity
                && !state.addresses.contains_key(&ip)
                && let Some((at, victim)) = state.order.first()
            {
                state.evict(at, victim);
            }
            state.add(
                ip,
                Some(name),
                now + Duration::from_secs(ttl.into()) + grace,
                self.options.max_candidates,
                Some(now),
            );
        }
    }
    /// Domain knowledge for a destination address, ready for `rivulet-route` facts.
    pub fn lookup(&self, ip: IpAddr) -> DomainFact {
        let fact = self.peek(ip);
        let counter = match &fact {
            DomainFact::Candidates(_) => &self.candidates,
            DomainFact::Unknown(UnknownReason::TooManyCandidates) => &self.too_many,
            _ => &self.no_mapping,
        };
        counter.fetch_add(1, Ordering::Relaxed);
        fact
    }
    /// Like [`ReverseMap::lookup`], without counting the lookup in
    /// [`ReverseMap::stats`]: for showing a name rather than routing.
    pub fn peek(&self, ip: IpAddr) -> DomainFact {
        let now = Instant::now();
        let grace = self.options.grace;
        let state = self.state.lock().unwrap();
        match state.addresses.get(&ip) {
            Some(entry) if entry.iter().any(|s| s.name.is_none() && s.until > now) => {
                DomainFact::Unknown(UnknownReason::TooManyCandidates)
            }
            Some(entry) => {
                let list: Vec<_> = entry
                    .iter()
                    .filter(|s| s.until > now)
                    .filter_map(|s| {
                        Some(Candidate {
                            name: s.name.clone()?,
                            reliable: s.until > now + grace,
                        })
                    })
                    .collect();
                if list.is_empty() {
                    DomainFact::Unknown(UnknownReason::NoMapping)
                } else {
                    DomainFact::Candidates(list)
                }
            }
            None => DomainFact::Unknown(UnknownReason::NoMapping),
        }
    }
    /// Lookup counters since creation.
    pub fn stats(&self) -> ReverseStats {
        ReverseStats {
            candidates: self.candidates.load(Ordering::Relaxed),
            too_many: self.too_many.load(Ordering::Relaxed),
            no_mapping: self.no_mapping.load(Ordering::Relaxed),
        }
    }
    /// Every name of every address, for [`ReverseMap::import`] in another
    /// process.
    pub fn export(&self) -> Vec<ExportedName> {
        let now = Instant::now();
        let state = self.state.lock().unwrap();
        let mut out = Vec::new();
        for (ip, entry) in &state.addresses {
            for slot in entry {
                let at = if slot.name.is_some() {
                    slot.until - self.options.grace
                } else {
                    slot.until
                };
                out.push(ExportedName {
                    ip: *ip,
                    name: slot.name.as_ref().map(|n| n.as_str().to_owned()),
                    expires_in_ms: signed_ms(at, now),
                });
            }
        }
        out
    }
    /// Adds names another process exported, keeping their expiry. Returns
    /// how many were added.
    pub fn import(&self, names: Vec<ExportedName>) -> usize {
        let now = Instant::now();
        let grace = self.options.grace;
        let mut state = self.state.lock().unwrap();
        let mut added = 0;
        for exported in names {
            let at = from_signed_ms(exported.expires_in_ms, now);
            let name = match exported.name.as_deref().map(DomainName::new) {
                Some(Ok(name)) => Some(name),
                Some(Err(_)) => continue,
                None => None,
            };
            if name.is_some() && at + grace <= now {
                continue;
            }
            if state.addresses.len() >= self.options.capacity
                && !state.addresses.contains_key(&exported.ip)
            {
                continue;
            }
            let until = if name.is_some() { at + grace } else { at };
            state.add(
                exported.ip,
                name.as_ref(),
                until,
                self.options.max_candidates,
                None,
            );
            added += 1;
        }
        added
    }
    /// Forgets everything, for example after a network change.
    pub fn clear(&self) {
        *self.state.lock().unwrap() = State::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn mixed_family_eviction_releases_shared_names_and_overflow_marks() {
        let opts = ReverseOptions {
            capacity: 2,
            max_candidates: 1,
            ..Default::default()
        };
        let map = ReverseMap::new(opts);
        let a = "192.0.2.1".parse().unwrap();
        let b = "2001:db8::1".parse().unwrap();
        let c = "192.0.2.2".parse().unwrap();
        let name = DomainName::new("shared.test").unwrap();
        let other = DomainName::new("other.test").unwrap();
        map.record(&name, &[(b, 60), (a, 60)]);
        map.record(&other, &[(c, 120)]);
        assert_eq!(map.peek(a), DomainFact::Unknown(UnknownReason::NoMapping));
        assert!(matches!(map.peek(b), DomainFact::Candidates(_)));
        map.record(&other, &[(b, 90)]);
        let restored = ReverseMap::new(opts);
        assert_eq!(restored.import(map.export()), 3);
        assert_eq!(
            restored.peek(b),
            DomainFact::Unknown(UnknownReason::TooManyCandidates)
        );
        tokio::time::advance(Duration::from_secs(691)).await;
        restored.record(&other, &[(a, 60)]);
        assert_eq!(
            restored.peek(b),
            DomainFact::Unknown(UnknownReason::NoMapping)
        );
        let state = restored.state.lock().unwrap();
        assert_eq!(state.names.0.len(), 1);
        assert_eq!(state.names.0[&other], 2);
    }

    #[tokio::test(start_paused = true)]
    async fn exported_names_load_into_another_map() {
        let map = ReverseMap::new(ReverseOptions::default());
        let ip: IpAddr = "93.184.216.34".parse().unwrap();
        map.record(&DomainName::new("example.com").unwrap(), &[(ip, 60)]);
        tokio::time::advance(Duration::from_secs(70)).await;
        let exported = map.export();
        assert_eq!(exported.len(), 1);
        assert_eq!(exported[0].expires_in_ms, -10_000);
        let other = ReverseMap::new(ReverseOptions::default());
        assert_eq!(other.import(exported), 1);
        // Past its TTL, within the grace period: unreliable, as before.
        assert_eq!(other.peek(ip), map.peek(ip));
        assert!(matches!(other.peek(ip), DomainFact::Candidates(c) if !c[0].reliable));
    }
}
