//! Rows stay in their slots. The key index and the eviction tree store
//! only slot numbers. A query or encoding sorts references, so even a
//! reverse-ordered input never shifts previously collected rows.
use hashbrown::HashTable;
use std::{
    hash::{BuildHasher, Hash, RandomState},
    sync::OnceLock,
};

pub(super) trait Ranked: Sized {
    type Key: Ord + Hash;

    /// Lowest first, then key order. None protects the row.
    fn priority(&self, key: &Self::Key) -> Option<u64>;
}

#[derive(Debug)]
pub(super) struct Rows<R: Ranked> {
    rows: Vec<(R::Key, R)>,
    /// Encoded tables normally arrive sorted and need no scratch space.
    sorted: bool,
    /// Reuse key order across reads and the two passes of encoding.
    order: OnceLock<Box<[u32]>>,
    hash: RandomState,
    index: HashTable<u32>,
    /// Built only on the first eviction. Leaves n..2n are implicit row
    /// numbers; each internal node stores the winner of its two children.
    winners: Vec<u32>,
    #[cfg(test)]
    pub(super) comparisons: usize,
}

impl<R: Ranked> Default for Rows<R> {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            sorted: true,
            order: OnceLock::new(),
            hash: RandomState::new(),
            index: HashTable::new(),
            winners: Vec::new(),
            #[cfg(test)]
            comparisons: 0,
        }
    }
}

impl<R: Ranked> Rows<R> {
    pub(super) fn len(&self) -> usize {
        self.rows.len()
    }

    pub(super) fn estimated_bytes(&self) -> usize {
        self.rows.capacity() * size_of::<(R::Key, R)>()
            + self.index.allocation_size()
            + self.order.get().map_or(0, |order| size_of_val(&**order))
            + self.winners.capacity() * size_of::<u32>()
    }

    pub(super) fn shrink_to_fit(&mut self) {
        self.rows.shrink_to_fit();
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &(R::Key, R)> {
        let order = (!self.sorted).then(|| {
            self.order.get_or_init(|| {
                let mut order: Vec<_> = (0..self.len() as u32).collect();
                order.sort_unstable_by(|&a, &b| {
                    self.rows[a as usize].0.cmp(&self.rows[b as usize].0)
                });
                order.into_boxed_slice()
            })
        });
        (0..self.len()).map(move |i| {
            let slot = order.map_or(i, |order| order[i] as usize);
            &self.rows[slot]
        })
    }

    pub(super) fn find(&self, key: &R::Key) -> Option<usize> {
        self.find_by(key, |k| k == key)
    }

    pub(super) fn find_by(
        &self,
        key: impl Hash,
        matches: impl Fn(&R::Key) -> bool,
    ) -> Option<usize> {
        self.index
            .find(self.hash.hash_one(key), |&i| {
                matches(&self.rows[i as usize].0)
            })
            .map(|&i| i as usize)
    }

    fn index(&mut self, i: usize) {
        let slot = u32::try_from(i).expect("a row per flow at most");
        self.index
            .insert_unique(self.hash.hash_one(&self.rows[i].0), slot, |&i| {
                self.hash.hash_one(&self.rows[i as usize].0)
            });
    }

    pub(super) fn push(&mut self, key: R::Key, row: R, most: usize) -> usize {
        let i = self.rows.len();
        super::reserve(&mut self.rows, most);
        self.order.take();
        self.sorted &= self.rows.last().is_none_or(|(last, _)| *last < key);
        self.rows.push((key, row));
        self.index(i);
        // Even at the limit, the first eviction on a network may add its
        // catch-all row. Rebuild with the new leaf count when needed.
        self.winners.clear();
        i
    }

    pub(super) fn replace(&mut self, i: usize, key: R::Key, row: R) -> (R::Key, R) {
        let hash = self.hash.hash_one(&self.rows[i].0);
        self.index
            .find_entry(hash, |&slot| slot as usize == i)
            .expect("indexed row")
            .remove();
        self.order.take();
        self.sorted = false;
        let old = std::mem::replace(&mut self.rows[i], (key, row));
        self.index(i);
        self.changed(i);
        old
    }

    pub(super) fn update(&mut self, i: usize, add: impl FnOnce(&mut R)) {
        let (key, row) = &mut self.rows[i];
        if self.winners.is_empty() {
            return add(row);
        }
        let before = row.priority(key);
        add(row);
        if row.priority(key) != before {
            self.changed(i);
        }
    }

    fn changed(&mut self, i: usize) {
        if !self.winners.is_empty() {
            let mut node = (self.len() + i) / 2;
            while node > 0 {
                let before = self.winners[node];
                self.compare(node);
                if self.winners[node] == before && before as usize != i {
                    break;
                }
                node /= 2;
            }
        }
    }

    fn candidate(&self, node: usize) -> u32 {
        if node < self.len() {
            self.winners[node]
        } else {
            (node - self.len()) as u32
        }
    }

    fn compare(&mut self, node: usize) {
        #[cfg(test)]
        {
            self.comparisons += 1;
        }
        let rank = |i: u32| {
            let (key, row) = &self.rows[i as usize];
            let priority = row.priority(key);
            (priority.is_none(), priority, key)
        };
        let a = self.candidate(node * 2);
        let b = self.candidate(node * 2 + 1);
        self.winners[node] = if rank(a) <= rank(b) { a } else { b };
    }

    pub(super) fn victim(&mut self) -> Option<usize> {
        if self.rows.is_empty() {
            return None;
        }
        if self.winners.is_empty() {
            self.winners.reserve_exact(self.len());
            self.winners.resize(self.len(), 0);
            for node in (1..self.len()).rev() {
                self.compare(node);
            }
        }
        let i = self.candidate(1) as usize;
        let (key, row) = &self.rows[i];
        row.priority(key).map(|_| i)
    }
}
