//! Stable slots for destination-inferred FakeIP answers. Expire only under
//! pressure, counting both DNS queries and connections as use.
use crate::fakeip::FakeIpRanges;
use rivulet_core::addr::DomainName;
use std::{
    collections::{BTreeSet, HashMap},
    io,
    time::{Duration, Instant},
};

const MIN_IDLE: Duration = Duration::from_secs(300);

#[derive(Default)]
pub(super) struct Retained {
    /// Per-prefix slots actually allocated there. A switch does not implicitly issue
    /// all old names in the new prefix; surviving slots keep their old reservations.
    issued: HashMap<ipnet::IpNet, Vec<bool>>,
    indexes: HashMap<DomainName, u64>,
    slots: Vec<(DomainName, Instant)>,
    oldest: BTreeSet<(Instant, u64)>,
}

impl Retained {
    pub(super) fn estimated_bytes(&self) -> usize {
        self.issued.values().map(Vec::capacity).sum::<usize>()
            + self.indexes.capacity() * 8 / 7 * (size_of::<(DomainName, u64)>() + 1)
            + self.slots.capacity() * size_of::<(DomainName, Instant)>()
            + self.oldest.len() * size_of::<(Instant, u64)>() * 3 / 2
            + self
                .indexes
                .keys()
                .map(|n| n.as_str().len() + 2 * size_of::<usize>())
                .sum::<usize>()
    }

    pub(super) fn issued(&self, net: ipnet::IpNet, slot: u64) -> bool {
        self.issued
            .get(&net)
            .and_then(|v| v.get(usize::try_from(slot).ok()?))
            .copied()
            .unwrap_or(false)
    }

    fn publish(&mut self, ranges: FakeIpRanges, slot: u64) {
        for net in ranges.prefixes() {
            let bits = self.issued.entry(net).or_default();
            if bits.len() <= slot as usize {
                bits.resize(slot as usize + 1, false);
            }
            bits[slot as usize] = true;
        }
    }

    pub(super) fn has_name(&self, name: &DomainName, ranges: FakeIpRanges) -> bool {
        self.indexes
            .get(name)
            .is_some_and(|&slot| ranges.prefixes().any(|net| self.issued(net, slot)))
    }

    pub(super) fn names(&self) -> impl Iterator<Item = (u64, &DomainName)> {
        self.indexes.iter().map(|(name, slot)| (*slot, name))
    }

    pub(super) fn allocate(
        &mut self,
        name: &DomainName,
        ranges: FakeIpRanges,
        now: Instant,
    ) -> io::Result<u64> {
        if let Some(&slot) = self.indexes.get(name) {
            self.publish(ranges, slot);
            self.touch(slot, now);
            return Ok(slot);
        }
        let slot = if (self.slots.len() as u64) < ranges.capacity() {
            let slot = self.slots.len() as u64;
            self.slots.push((name.clone(), now));
            slot
        } else {
            let Some(&(last, slot)) = self.oldest.first() else {
                return Err(io::Error::other("empty FakeIP pool"));
            };
            if now.duration_since(last) < MIN_IDLE {
                return Err(io::Error::other("all FakeIP addresses are still in use"));
            }
            self.oldest.remove(&(last, slot));
            let previous = std::mem::replace(&mut self.slots[slot as usize], (name.clone(), now));
            self.indexes.remove(&previous.0);
            for bits in self.issued.values_mut() {
                if let Some(issued) = bits.get_mut(slot as usize) {
                    *issued = false
                }
            }
            slot
        };
        self.publish(ranges, slot);
        self.indexes.insert(name.clone(), slot);
        self.oldest.insert((now, slot));
        Ok(slot)
    }

    fn touch(&mut self, slot: u64, now: Instant) {
        let (_, used) = &mut self.slots[slot as usize];
        self.oldest.remove(&(*used, slot));
        *used = now;
        self.oldest.insert((now, slot));
    }

    pub(super) fn peek(&self, slot: u64) -> Option<DomainName> {
        self.slots
            .get(usize::try_from(slot).ok()?)
            .map(|(name, _)| name.clone())
    }

    pub(super) fn lookup(&mut self, slot: u64, now: Instant) -> Option<DomainName> {
        let name = self.peek(slot)?;
        self.touch(slot, now);
        Some(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn queries_and_connections_protect_recently_used_slots() {
        let ranges = FakeIpRanges {
            inet4: Some("198.18.0.0/30".parse().unwrap()),
            inet6: None,
        };
        let names = ["a.test", "b.test", "c.test"].map(|s| DomainName::new(s).unwrap());
        let mut pool = Retained::default();
        let start = Instant::now();
        assert_eq!(pool.allocate(&names[0], ranges, start).unwrap(), 0);
        assert_eq!(pool.allocate(&names[1], ranges, start).unwrap(), 1);
        let later = start + MIN_IDLE - Duration::from_secs(1);
        assert_eq!(pool.allocate(&names[1], ranges, later).unwrap(), 1);
        let accessed = later + Duration::from_secs(1);
        assert_eq!(pool.lookup(0, accessed), Some(names[0].clone()));
        assert!(pool.allocate(&names[2], ranges, accessed).is_err());
        assert_eq!(
            pool.allocate(&names[2], ranges, later + MIN_IDLE).unwrap(),
            1
        );
        assert_eq!(pool.lookup(0, later + MIN_IDLE), Some(names[0].clone()));
    }
}
