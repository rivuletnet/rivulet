//! Which destination ranges go into the TUN interface, as the fewest CIDR
//! prefixes, and how two such sets differ.
use ipnet::{IpNet, Ipv4Net, Ipv6Net};
use std::{
    collections::BTreeSet,
    net::{Ipv4Addr, Ipv6Addr},
};

/// Address families routed into the TUN interface.
///
/// A family is normally enabled when the interface has an address of that
/// family: routing a family into an interface without an address of it only
/// makes the traffic fail.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct Families {
    /// Route IPv4 destinations.
    pub ipv4: bool,
    /// Route IPv6 destinations.
    pub ipv6: bool,
}

impl Families {
    /// Both families.
    pub const BOTH: Self = Self {
        ipv4: true,
        ipv6: true,
    };

    /// The families of the given interface addresses.
    pub fn of(addresses: &[IpNet]) -> Self {
        Self {
            ipv4: addresses.iter().any(|n| matches!(n, IpNet::V4(_))),
            ipv6: addresses.iter().any(|n| matches!(n, IpNet::V6(_))),
        }
    }

    fn contains(self, net: &IpNet) -> bool {
        match net {
            IpNet::V4(_) => self.ipv4,
            IpNet::V6(_) => self.ipv6,
        }
    }
}

/// A set of destination prefixes, kept as the fewest non-overlapping CIDR
/// prefixes that cover exactly the same addresses, in ascending order.
///
/// A whole family is never a single `/0` prefix: it is split into two `/1`
/// prefixes (`0.0.0.0/1` and `128.0.0.0/1`, `::/1` and `8000::/1`), which
/// are more specific than the default route and so win over it without
/// replacing it.
#[derive(Clone, Debug, Default, Eq, PartialEq, Hash)]
pub struct RouteSet {
    nets: Vec<IpNet>,
}

/// What to change to turn one [`RouteSet`] into another.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RouteDiff {
    /// Prefixes in the new set but not the old one.
    pub add: Vec<IpNet>,
    /// Prefixes in the old set but not the new one.
    pub remove: Vec<IpNet>,
}

impl RouteDiff {
    /// Whether nothing changes.
    pub fn is_empty(&self) -> bool {
        self.add.is_empty() && self.remove.is_empty()
    }
}

impl RouteSet {
    /// The empty set.
    pub fn empty() -> Self {
        Self::default()
    }

    /// The addresses in `include` but not in `exclude`, limited to
    /// `families`.
    ///
    /// An empty `include` means every address of each enabled family, which
    /// is the default `auto_route` behaviour. Prefixes of a disabled family
    /// are ignored in both lists. Host bits below a prefix length are ignored
    /// (`10.1.2.3/8` is `10.0.0.0/8`).
    pub fn compute(include: &[IpNet], exclude: &[IpNet], families: Families) -> Self {
        Self::build(include, exclude, families, include.is_empty())
    }

    /// Builds a set from prefixes, merging overlapping and adjacent ones.
    pub fn from_nets(nets: &[IpNet]) -> Self {
        Self::build(nets, &[], Families::BOTH, false)
    }

    /// This set without the addresses in `exclude`.
    pub fn without(&self, exclude: &[IpNet]) -> Self {
        Self::build(&self.nets, exclude, Families::BOTH, false)
    }

    fn build(include: &[IpNet], exclude: &[IpNet], families: Families, everything: bool) -> Self {
        let ranges = |nets: &[IpNet], v6: bool| {
            nets.iter()
                .filter(|n| families.contains(n) && n.addr().is_ipv6() == v6)
                .map(bounds)
                .collect::<Vec<_>>()
        };
        let whole = |enabled: bool, last: u128| (everything && enabled).then_some((0, last));
        let mut v4 = ranges(include, false);
        v4.extend(whole(families.ipv4, u32::MAX.into()));
        let mut v6 = ranges(include, true);
        v6.extend(whole(families.ipv6, u128::MAX));
        let v4 = subtract(merge(v4), &merge(ranges(exclude, false)));
        let v6 = subtract(merge(v6), &merge(ranges(exclude, true)));
        let mut nets = Vec::new();
        for &(start, end) in &v4 {
            for (addr, len) in split(start, end, 32) {
                let addr = Ipv4Addr::from(u32::try_from(addr).expect("IPv4 range"));
                nets.push(IpNet::V4(Ipv4Net::new(addr, len).expect("valid length")));
            }
        }
        for &(start, end) in &v6 {
            for (addr, len) in split(start, end, 128) {
                nets.push(IpNet::V6(
                    Ipv6Net::new(Ipv6Addr::from(addr), len).expect("valid length"),
                ));
            }
        }
        Self { nets }
    }

    /// The same addresses with each prefix as its two halves, so that routes
    /// to them win over routes to this set. One address stays as it is.
    pub fn halved(&self) -> Self {
        let halves = self.nets.iter().flat_map(|net| {
            net.subnets(net.prefix_len() + 1)
                .map_or_else(|_| vec![*net], Iterator::collect)
        });
        Self {
            nets: halves.collect(),
        }
    }

    /// Exactly these prefixes, however they could be merged: routes found
    /// in place.
    pub fn listed(mut nets: Vec<IpNet>) -> Self {
        nets.sort_unstable();
        Self { nets }
    }

    /// The prefixes, in ascending order (IPv4 first).
    pub fn nets(&self) -> &[IpNet] {
        &self.nets
    }

    /// Whether the set is empty.
    pub fn is_empty(&self) -> bool {
        self.nets.is_empty()
    }

    /// The changes that turn `self` into `new`.
    ///
    /// Prefixes present in both are left alone, so routes that stay the same
    /// are never removed and re-added.
    pub fn diff(&self, new: &RouteSet) -> RouteDiff {
        let old: BTreeSet<_> = self.nets.iter().collect();
        let next: BTreeSet<_> = new.nets.iter().collect();
        RouteDiff {
            add: next.difference(&old).map(|n| **n).collect(),
            remove: old.difference(&next).map(|n| **n).collect(),
        }
    }
}

/// First and last address of a prefix as integers.
fn bounds(net: &IpNet) -> (u128, u128) {
    match net {
        IpNet::V4(v4) => (
            u32::from(v4.network()).into(),
            u32::from(v4.broadcast()).into(),
        ),
        IpNet::V6(v6) => (v6.network().into(), v6.broadcast().into()),
    }
}

/// Inclusive ranges as sorted, disjoint and non-adjacent ones.
fn merge(mut ranges: Vec<(u128, u128)>) -> Vec<(u128, u128)> {
    ranges.sort_unstable();
    let mut merged: Vec<(u128, u128)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        match merged.last_mut() {
            Some(last) if start <= last.1.saturating_add(1) => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}

/// `ranges` without `holes`, both as [`merge`] returns them.
fn subtract(ranges: Vec<(u128, u128)>, holes: &[(u128, u128)]) -> Vec<(u128, u128)> {
    let mut left = Vec::with_capacity(ranges.len());
    let mut holes = holes.iter().peekable();
    for (mut start, end) in ranges {
        let mut rest = true;
        while let Some(&&(from, to)) = holes.peek() {
            if from > end {
                break;
            }
            if from > start {
                left.push((start, from - 1));
            }
            if to >= end {
                // It may reach into the next range too.
                rest = false;
                break;
            }
            start = start.max(to + 1);
            holes.next();
        }
        if rest {
            left.push((start, end));
        }
    }
    left
}

/// Splits an inclusive range of a `bits`-wide address space into the fewest
/// aligned prefixes, never producing a `/0`.
fn split(mut start: u128, end: u128, bits: u8) -> Vec<(u128, u8)> {
    let widest = u32::from(bits) - 1;
    let mut out = Vec::new();
    loop {
        // The largest block aligned at `start` that does not pass `end`.
        let mut size = if start == 0 {
            widest
        } else {
            start.trailing_zeros().min(widest)
        };
        while block_last(start, size) > end {
            size -= 1;
        }
        out.push((start, bits - u8::try_from(size).expect("small")));
        let last = block_last(start, size);
        if last >= end {
            break;
        }
        start = last + 1;
    }
    out
}

fn block_last(start: u128, size: u32) -> u128 {
    if size >= 128 {
        u128::MAX
    } else {
        start + ((1u128 << size) - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::IpAddr;

    fn nets(list: &[&str]) -> Vec<IpNet> {
        list.iter().map(|s| s.parse().unwrap()).collect()
    }

    fn strings(set: &RouteSet) -> Vec<String> {
        set.nets().iter().map(ToString::to_string).collect()
    }

    #[test]
    fn default_is_two_halves_per_family() {
        let set = RouteSet::compute(&[], &[], Families::BOTH);
        assert_eq!(
            strings(&set),
            ["0.0.0.0/1", "128.0.0.0/1", "::/1", "8000::/1"]
        );
        let v4 = RouteSet::compute(
            &[],
            &[],
            Families {
                ipv4: true,
                ipv6: false,
            },
        );
        assert_eq!(strings(&v4), ["0.0.0.0/1", "128.0.0.0/1"]);
        assert!(RouteSet::compute(&[], &[], Families::default()).is_empty());
    }

    #[test]
    fn explicit_zero_prefix_is_split() {
        let set = RouteSet::compute(&nets(&["0.0.0.0/0", "::/0"]), &[], Families::BOTH);
        assert_eq!(
            strings(&set),
            ["0.0.0.0/1", "128.0.0.0/1", "::/1", "8000::/1"]
        );
    }

    #[test]
    fn exclusion_carves_minimal_prefixes() {
        let set = RouteSet::compute(
            &[],
            &nets(&["192.168.0.0/16"]),
            Families {
                ipv4: true,
                ipv6: false,
            },
        );
        assert_eq!(
            strings(&set),
            [
                "0.0.0.0/1",
                "128.0.0.0/2",
                "192.0.0.0/9",
                "192.128.0.0/11",
                "192.160.0.0/13",
                "192.169.0.0/16",
                "192.170.0.0/15",
                "192.172.0.0/14",
                "192.176.0.0/12",
                "192.192.0.0/10",
                "193.0.0.0/8",
                "194.0.0.0/7",
                "196.0.0.0/6",
                "200.0.0.0/5",
                "208.0.0.0/4",
                "224.0.0.0/3",
            ]
        );
        // Every address outside the exclusion is covered exactly once.
        let total: u64 = set
            .nets()
            .iter()
            .map(|n| 1u64 << (32 - n.prefix_len()))
            .sum();
        assert_eq!(total, (1u64 << 32) - (1 << 16));
    }

    #[test]
    fn include_merges_adjacent_and_overlapping() {
        let set = RouteSet::from_nets(&nets(&[
            "10.0.0.0/9",
            "10.128.0.0/9",
            "10.1.0.0/16",
            "fd00::/9",
            "fd80::/9",
        ]));
        assert_eq!(strings(&set), ["10.0.0.0/8", "fd00::/8"]);
        assert!(RouteSet::from_nets(&[]).is_empty());
    }

    #[test]
    fn without_removes_only_the_excluded_addresses() {
        let set = RouteSet::from_nets(&nets(&["128.0.0.0/1", "fc00::/6"]));
        let left = set.without(&nets(&["224.0.0.0/3", "ff00::/8", "10.0.0.0/8"]));
        assert_eq!(
            strings(&left),
            ["128.0.0.0/2", "192.0.0.0/3", "fc00::/7", "fe00::/8"]
        );
        assert!(RouteSet::empty().without(&nets(&["10.0.0.0/8"])).is_empty());
    }

    #[test]
    fn host_bits_are_ignored() {
        let set = RouteSet::from_nets(&nets(&["10.1.2.3/8"]));
        assert_eq!(strings(&set), ["10.0.0.0/8"]);
    }

    #[test]
    fn disabled_family_is_ignored() {
        let set = RouteSet::compute(
            &nets(&["10.0.0.0/8", "fd00::/8"]),
            &nets(&["fd00::/16"]),
            Families {
                ipv4: false,
                ipv6: true,
            },
        );
        assert_eq!(
            strings(&set),
            [
                "fd01::/16",
                "fd02::/15",
                "fd04::/14",
                "fd08::/13",
                "fd10::/12",
                "fd20::/11",
                "fd40::/10",
                "fd80::/9",
            ]
        );
    }

    #[test]
    fn exclude_everything() {
        let set = RouteSet::compute(
            &nets(&["10.0.0.0/8"]),
            &nets(&["0.0.0.0/0"]),
            Families::BOTH,
        );
        assert!(set.is_empty());
    }

    #[test]
    fn single_addresses_and_odd_ranges() {
        let set = RouteSet::compute(
            &nets(&["10.0.0.0/30"]),
            &nets(&["10.0.0.1/32"]),
            Families::BOTH,
        );
        assert_eq!(strings(&set), ["10.0.0.0/32", "10.0.0.2/31"]);
        let set = RouteSet::compute(
            &[],
            &nets(&["::1/128"]),
            Families {
                ipv4: false,
                ipv6: true,
            },
        );
        assert_eq!(set.nets().len(), 128);
        assert_eq!(set.nets()[0].to_string(), "::/128");
        assert_eq!(set.nets()[127].to_string(), "8000::/1");
    }

    #[test]
    fn diff_keeps_common_prefixes() {
        let old = RouteSet::compute(&[], &[], Families::BOTH);
        let new = RouteSet::compute(&[], &nets(&["::/0"]), Families::BOTH);
        let diff = old.diff(&new);
        assert!(diff.add.is_empty());
        assert_eq!(diff.remove, nets(&["::/1", "8000::/1"]));
        assert!(old.diff(&old).is_empty());
        let narrowed = RouteSet::compute(
            &[],
            &nets(&["10.0.0.0/8"]),
            Families {
                ipv4: true,
                ipv6: false,
            },
        );
        let diff = old.diff(&narrowed);
        assert_eq!(diff.remove, nets(&["0.0.0.0/1", "::/1", "8000::/1"]));
        assert!(diff.add.contains(&"11.0.0.0/8".parse().unwrap()));
        assert!(!diff.add.contains(&"128.0.0.0/1".parse().unwrap()));
    }

    #[test]
    fn families_of_addresses() {
        assert_eq!(
            Families::of(&nets(&["172.19.0.1/30"])),
            Families {
                ipv4: true,
                ipv6: false
            }
        );
        assert_eq!(
            Families::of(&nets(&["172.19.0.1/30", "fdfe::1/126"])),
            Families::BOTH
        );
    }

    #[test]
    fn halves_win_over_the_set_they_are_from() {
        let nets = |set: &RouteSet| -> Vec<String> {
            set.nets().iter().map(ToString::to_string).collect()
        };
        let set = RouteSet::from_nets(
            &["10.0.0.0/8", "192.0.2.1/32", "::/0"].map(|net| net.parse().unwrap()),
        );
        let halved = set.halved();
        assert_eq!(
            nets(&halved),
            [
                "10.0.0.0/9",
                "10.128.0.0/9",
                "192.0.2.1/32",
                "::/2",
                "4000::/2",
                "8000::/2",
                "c000::/2"
            ]
        );
        assert_eq!(RouteSet::from_nets(halved.nets()), set);
        assert_eq!(RouteSet::listed(halved.nets().to_vec()), halved);
    }

    #[test]
    fn sets_hold_exactly_the_addresses_asked_for() {
        // Every address of 10.0.0.0/26, for many mixes of prefixes.
        let mut state = 1u32;
        let mut next = |below: u32| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (state >> 16) % below
        };
        let base = u32::from(Ipv4Addr::new(10, 0, 0, 0));
        for _ in 0..500 {
            let mut list = |most: u32| -> Vec<IpNet> {
                (0..next(most))
                    .map(|_| {
                        let len = 26 + next(7) as u8;
                        let address = Ipv4Addr::from(base + next(64));
                        IpNet::from(Ipv4Net::new(address, len).unwrap()).trunc()
                    })
                    .collect()
            };
            let (include, exclude) = (list(8), list(8));
            let set = RouteSet::from_nets(&include).without(&exclude);
            let inside = |nets: &[IpNet], a: IpAddr| nets.iter().filter(|n| n.contains(&a)).count();
            for address in base..base + 64 {
                let address = IpAddr::from(Ipv4Addr::from(address));
                let wanted = inside(&include, address) > 0 && inside(&exclude, address) == 0;
                assert_eq!(
                    inside(set.nets(), address),
                    usize::from(wanted),
                    "{address} of {include:?} without {exclude:?}: {set:?}"
                );
            }
            assert!(set.nets().is_sorted());
        }
    }
}
