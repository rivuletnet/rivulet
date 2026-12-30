//! Windows accepts the same prefix through several interfaces and can
//! split traffic between them. Check the whole batch before writing and
//! again afterwards, since other processes can change either table.
use crate::{Error, Families};
use ipnet::IpNet;
use std::{
    collections::{BTreeSet, HashSet},
    io,
};

pub(crate) trait Backend {
    /// Prefix, interface and whether the route is on-link.
    fn rows(&mut self, v6: bool) -> io::Result<impl Iterator<Item = (IpNet, u32, bool)>>;
    /// True only if this call created the row.
    fn create(&mut self, index: u32, net: IpNet) -> io::Result<bool>;
    fn remove(&mut self, index: u32, net: IpNet) -> io::Result<()>;
}

pub(crate) fn add(
    backend: &mut impl Backend,
    index: u32,
    nets: &[IpNet],
    installed: &mut BTreeSet<IpNet>,
) -> Result<(), Error> {
    let families = Families::of(nets);
    let wanted: HashSet<_> = nets.iter().map(IpNet::trunc).collect();
    let mut created = Vec::new();
    let result = (|| {
        check(backend, index, families, &wanted, false)?;
        for &net in nets {
            if backend
                .create(index, net)
                .map_err(Error::at("add a route"))?
            {
                created.push(net);
            }
        }
        check(backend, index, families, &wanted, true)
    })();
    if let Err(error) = result {
        for net in created.into_iter().rev() {
            if backend.remove(index, net).is_err() {
                // Leave failed cleanup visible to update and Drop.
                installed.insert(net);
            }
        }
        return Err(error);
    }
    installed.extend(nets);
    Ok(())
}

fn check(
    backend: &mut impl Backend,
    index: u32,
    families: Families,
    wanted: &HashSet<IpNet>,
    verify: bool,
) -> Result<(), Error> {
    let mut present = HashSet::new();
    for (v6, needed) in [(false, families.ipv4), (true, families.ipv6)] {
        if !needed {
            continue;
        }
        for (net, owner, on_link) in backend.rows(v6).map_err(Error::at("read the routes"))? {
            if !wanted.contains(&net) {
                continue;
            }
            if owner != index {
                return Err(Error::Conflict(format!(
                    "there is already a route to {net} through another interface"
                )));
            }
            if verify && on_link {
                present.insert(net);
            }
        }
    }
    if verify && let Some(net) = wanted.difference(&present).next() {
        return Err(Error::Conflict(format!(
            "the route to {net} disappeared while adding routes"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TUN: u32 = 4;
    const OTHER: u32 = 7;

    #[derive(Default)]
    struct Table {
        rows: HashSet<(IpNet, u32, bool)>,
        reads: [usize; 2],
        creates: usize,
        deletes: Vec<IpNet>,
        concurrent: Option<(IpNet, u32)>,
        disappear: Option<IpNet>,
        fail_read: Option<usize>,
        fail_create: Option<IpNet>,
        fail_delete: Option<IpNet>,
    }

    impl Backend for Table {
        fn rows(&mut self, v6: bool) -> io::Result<impl Iterator<Item = (IpNet, u32, bool)>> {
            self.reads[usize::from(v6)] += 1;
            if self.fail_read == Some(self.reads.iter().sum()) {
                return Err(io::Error::other("table unavailable"));
            }
            Ok(self
                .rows
                .iter()
                .copied()
                .filter(move |(net, _, _)| net.addr().is_ipv6() == v6))
        }

        fn create(&mut self, index: u32, net: IpNet) -> io::Result<bool> {
            assert_eq!(index, TUN);
            self.creates += 1;
            if self.fail_create == Some(net) {
                return Err(io::Error::other("create failed"));
            }
            if let Some((prefix, owner)) = self.concurrent.take() {
                self.rows.insert((prefix, owner, true));
            }
            let created = self.rows.insert((net, index, true));
            if self.disappear == Some(net) {
                self.rows.remove(&(net, index, true));
                self.rows.insert((net, index, false));
            }
            Ok(created)
        }

        fn remove(&mut self, index: u32, net: IpNet) -> io::Result<()> {
            assert_eq!(index, TUN);
            self.deletes.push(net);
            if self.fail_delete == Some(net) {
                return Err(io::Error::other("delete failed"));
            }
            self.rows.remove(&(net, index, true));
            Ok(())
        }
    }

    fn batch() -> [IpNet; 3] {
        ["192.0.2.0/24", "203.0.113.0/24", "2001:db8::/64"].map(|s| s.parse().unwrap())
    }

    #[test]
    fn reads_each_needed_family_twice_regardless_of_batch_size() {
        let mut table = Table::default();
        let mut installed = BTreeSet::new();
        let mut nets: Vec<_> = (0..=255)
            .map(|n| format!("10.{n}.1.0/24").parse().unwrap())
            .collect();
        table
            .rows
            .insert(("10.0.0.0/8".parse().unwrap(), OTHER, true));
        table.rows.insert((nets[0], TUN, true));
        add(&mut table, TUN, &[], &mut installed).unwrap();
        assert_eq!(table.reads, [0, 0]);
        add(&mut table, TUN, &nets, &mut installed).unwrap();
        assert_eq!(table.reads, [2, 0]);
        add(&mut table, TUN, &batch(), &mut installed).unwrap();
        assert_eq!(table.reads, [4, 2]);
        nets.extend(batch());
        assert_eq!(installed, nets.into_iter().collect());
    }

    #[test]
    fn checks_all_families_before_adding_and_again_after_writes() {
        let [a, b, v6] = batch();
        let mut installed = BTreeSet::from([a]);
        let mut table = Table::default();
        table.rows.insert((a, TUN, true));
        table.rows.insert((v6, TUN, true));
        table.rows.insert((v6, OTHER, false));
        assert!(matches!(
            add(&mut table, TUN, &[b, v6], &mut installed),
            Err(Error::Conflict(_))
        ));
        assert_eq!(table.creates, 0);
        table.rows.remove(&(v6, TUN, true));
        table.rows.remove(&(v6, OTHER, false));
        table.concurrent = Some((b, OTHER));
        assert!(matches!(
            add(&mut table, TUN, &[b, v6], &mut installed),
            Err(Error::Conflict(_))
        ));
        assert_eq!(table.deletes, [v6, b]);
        assert_eq!(
            table.rows,
            HashSet::from([(a, TUN, true), (b, OTHER, true)])
        );
        assert_eq!(installed, BTreeSet::from([a]));
    }

    #[test]
    fn failed_writes_and_reads_only_roll_back_new_rows() {
        let [a, b, v6] = batch();
        for fail_create in [Some(v6), None] {
            let mut table = Table {
                concurrent: Some((b, TUN)),
                fail_create,
                fail_read: Some(4),
                ..Table::default()
            };
            let mut installed = BTreeSet::new();
            assert!(matches!(
                add(&mut table, TUN, &batch(), &mut installed),
                Err(Error::Io { .. })
            ));
            assert_eq!(table.rows, HashSet::from([(b, TUN, true)]));
            assert!(installed.is_empty());
            assert!(!table.deletes.contains(&b));
            assert!(table.deletes.contains(&a));
        }
    }

    #[test]
    fn failed_reinstatement_can_retry_both_families() {
        let [a, b, v6] = batch();
        let mut table = Table {
            fail_create: Some(v6),
            ..Table::default()
        };
        table.rows.insert((a, TUN, true));
        let mut installed = BTreeSet::from(batch());
        assert!(add(&mut table, TUN, &[b, v6], &mut installed).is_err());
        assert_eq!(installed, BTreeSet::from(batch()));
        assert_eq!(table.rows, HashSet::from([(a, TUN, true)]));
        table.fail_create = None;
        add(&mut table, TUN, &[b, v6], &mut installed).unwrap();
        assert_eq!(table.rows.len(), 3);
    }

    #[test]
    fn lost_on_link_route_fails_and_cleanup_continues_after_delete_errors() {
        let [a, b, v6] = batch();
        let mut table = Table {
            disappear: Some(a),
            fail_delete: Some(b),
            ..Table::default()
        };
        let mut installed = BTreeSet::new();
        assert!(matches!(
            add(&mut table, TUN, &batch(), &mut installed),
            Err(Error::Conflict(_))
        ));
        assert_eq!(table.deletes, [v6, b, a]);
        assert_eq!(installed, BTreeSet::from([b]));
        assert_eq!(table.rows, HashSet::from([(a, TUN, false), (b, TUN, true)]));
    }
}
