//! Read-only indexes of the names, address ranges and patterns that
//! predicates test. The lists of a rule set are kept once, however many
//! tables use it, and packed: a phone gives its network extension 50 MB for
//! everything, and a common blocking list has 200,000 names.
use super::{Error, Result};
use std::{
    hash::{BuildHasher, RandomState},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    sync::LazyLock,
};

/// How much more memory what is being read may take.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Room {
    left: usize,
    all: usize,
}
impl Room {
    pub fn new(bytes: usize) -> Self {
        Self {
            left: bytes,
            all: bytes,
        }
    }
    pub fn take(&mut self, bytes: usize) -> Result<()> {
        self.left = self.left.checked_sub(bytes).ok_or_else(|| {
            Error::too_large(format!(
                "takes more than the {:.1} MiB of memory left for rule sets on this device",
                self.all as f64 / f64::from(1 << 20)
            ))
        })?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum HostKind {
    Exact,
    /// The name and every name below it.
    Suffix,
    /// Only the names below it.
    Subdomain,
}

/// Longest name a validated DNS target can match.
const LONGEST: usize = 253;
/// Text is kept in pieces, so a growing list is never copied.
const PIECE: usize = 1 << 16;
/// Set in the second byte of a record that says its field: the number and
/// the position of another record of the same name follow.
const NUMBERED: u8 = 4;
const NUMBERS: usize = 8;
/// What the index of a record takes: a tag and a position, a quarter spare.
const INDEXED: usize = 7;
/// What it takes in the filters of the traffic and the DNS table.
const FILTERED: usize = 2;

static HASH: LazyLock<RandomState> = LazyLock::new(RandomState::new);

/// Names, each belonging to a numbered field (one list of a rule).
#[derive(Debug, Default)]
pub(crate) struct Names {
    /// One record after the other: the length of the name, its kind, the
    /// numbers unless the field is 0, and the name.
    pieces: Vec<Vec<u8>>,
    /// Open addressing. A tag is 0 where the slot is free and a part of the
    /// hash otherwise, so names that are not listed rarely touch a record.
    tags: Box<[u8]>,
    /// Positions of the first record of a name and kind in field 0, and of
    /// the last one in other fields, which leads to the ones before it.
    slots: Box<[u32]>,
    fields: u32,
    records: usize,
    /// Exact names and suffixes, including those no name can match.
    counts: [u64; 2],
}

/// One listed name.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Name<'a> {
    pub kind: HostKind,
    pub field: u32,
    text: &'a [u8],
    /// One more than the position of another record of the same name, or 0.
    next: u32,
}
impl<'a> Name<'a> {
    pub fn text(self) -> &'a str {
        std::str::from_utf8(self.text).expect("inserted as text")
    }
}
impl Name<'_> {
    /// Whether it holds for a lowercase name, ignoring its own case.
    pub fn covers(self, name: &str) -> bool {
        let name = name.as_bytes();
        let Some(rest) = name.len().checked_sub(self.text.len()) else {
            return false;
        };
        let whole = rest == 0;
        self.kind.holds(whole)
            && (whole || name[rest - 1] == b'.')
            && name[rest..].eq_ignore_ascii_case(self.text)
    }
}
impl HostKind {
    /// Whether a listed name holds for a target when it is the `whole`
    /// target or a name the target is below.
    fn holds(self, whole: bool) -> bool {
        self == Self::Suffix || whole == (self == Self::Exact)
    }
}

impl Names {
    /// A number for the next list.
    pub fn field(&mut self) -> u32 {
        self.fields += 1;
        self.fields - 1
    }
    pub fn fields(&self) -> usize {
        self.fields as usize
    }
    pub fn is_empty(&self) -> bool {
        self.records == 0
    }
    pub fn counts(&self) -> [u64; 2] {
        self.counts
    }
    pub fn bytes(&self) -> usize {
        let text: usize = self.pieces.iter().map(Vec::capacity).sum();
        text + self.tags.len() + size_of_val(&*self.slots) + self.records * FILTERED
    }
    pub fn insert(
        &mut self,
        name: &str,
        kind: HostKind,
        field: u32,
        room: &mut Room,
    ) -> Result<()> {
        self.counts[usize::from(kind != HostKind::Exact)] += 1;
        if name.len() > LONGEST {
            return Ok(());
        }
        let size = 2 + name.len() + if field == 0 { 0 } else { NUMBERS };
        room.take(size + INDEXED + FILTERED)?;
        if self.pieces.last().is_none_or(|p| p.len() + size > PIECE) {
            if self.pieces.len() == PIECE - 1 {
                return Err(Error::new("domain index too large"));
            }
            // The first one grows with the list, which is mostly short.
            let whole = if self.pieces.is_empty() { 0 } else { PIECE };
            self.pieces.push(Vec::with_capacity(whole));
        }
        let piece = self.pieces.last_mut().expect("just added");
        piece.push(name.len() as u8);
        if field == 0 {
            piece.push(kind as u8);
        } else {
            piece.push(kind as u8 | NUMBERED);
            piece.extend_from_slice(&field.to_le_bytes());
            piece.extend_from_slice(&0u32.to_le_bytes());
        }
        piece.extend_from_slice(name.as_bytes());
        self.records += 1;
        Ok(())
    }
    fn record(&self, position: u32) -> (Name<'_>, usize) {
        let at = &self.pieces[position as usize / PIECE][position as usize % PIECE..];
        let (len, flags) = (usize::from(at[0]), at[1]);
        let kind = match flags & 3 {
            0 => HostKind::Exact,
            1 => HostKind::Suffix,
            _ => HostKind::Subdomain,
        };
        let number = |i: usize| u32::from_le_bytes(at[i..i + 4].try_into().expect("4 bytes"));
        let (start, field, next) = if flags & NUMBERED == 0 {
            (2, 0, 0)
        } else {
            (2 + NUMBERS, number(2), number(6))
        };
        let text = &at[start..start + len];
        let name = Name {
            kind,
            field,
            text,
            next,
        };
        (name, start + len)
    }
    fn positions(&self) -> impl Iterator<Item = u32> {
        self.pieces.iter().enumerate().flat_map(move |(i, piece)| {
            let mut offset = 0;
            std::iter::from_fn(move || {
                let position = (offset < piece.len()).then_some((i * PIECE + offset) as u32)?;
                offset += self.record(position).1;
                Some(position)
            })
        })
    }
    /// Every listed name, in the order they were inserted.
    pub fn iter(&self) -> impl Iterator<Item = Name<'_>> {
        self.positions().map(|p| self.record(p).0)
    }
    pub fn finish(&mut self) {
        if let Some(last) = self.pieces.last_mut() {
            last.shrink_to_fit();
        }
        self.pieces.shrink_to_fit();
        if self.records == 0 {
            return;
        }
        let slots = self.records + self.records / 3 + 1;
        let mut tags = vec![0; slots].into_boxed_slice();
        let mut firsts = vec![0; slots].into_boxed_slice();
        let mut chained = Vec::new();
        for position in self.positions() {
            let (name, _) = self.record(position);
            let (mut slot, tag) = place(hash(name.text()), slots);
            loop {
                if tags[slot] == 0 {
                    tags[slot] = tag;
                    firsts[slot] = position;
                    break;
                }
                if tags[slot] == tag {
                    let (known, _) = self.record(firsts[slot]);
                    if (known.field == 0) == (name.field == 0) && known.text == name.text {
                        if name.field != 0 {
                            chained.push((position, firsts[slot]));
                            firsts[slot] = position;
                            break;
                        } else if known.kind == name.kind {
                            break;
                        }
                    }
                }
                slot = (slot + 1) % slots;
            }
        }
        // Until here the chains led nowhere, and only their ends were read.
        for (position, next) in chained {
            let at = position as usize % PIECE + 6;
            self.pieces[position as usize / PIECE][at..at + 4]
                .copy_from_slice(&(next + 1).to_le_bytes());
        }
        (self.tags, self.slots) = (tags, firsts);
    }
    /// The records of exactly `name`, by position, except repetitions in
    /// field 0. `hash` is what [`levels`] gives for it.
    fn at(&self, hash: u64, name: &str, mut found: impl FnMut(u32, Name<'_>)) {
        if self.tags.is_empty() {
            return;
        }
        let (mut slot, tag) = place(hash, self.tags.len());
        while self.tags[slot] != 0 {
            if self.tags[slot] == tag {
                let mut position = self.slots[slot];
                loop {
                    let (known, _) = self.record(position);
                    if known.text != name.as_bytes() {
                        break;
                    }
                    found(position, known);
                    let Some(next) = known.next.checked_sub(1) else {
                        break;
                    };
                    position = next;
                }
            }
            slot += 1;
            if slot == self.tags.len() {
                slot = 0;
            }
        }
    }
    /// The fields and kinds listing exactly `name`.
    pub fn listing(&self, hash: u64, name: &str, mut found: impl FnMut(u32, HostKind)) {
        self.at(hash, name, |_, known| found(known.field, known.kind));
    }
    /// The fields with a name that holds for a target, at one of its
    /// [`levels`].
    pub fn find(&self, (hash, name, whole): Level<'_>, mut found: impl FnMut(u32)) {
        self.at(hash, name, |_, known| {
            if known.kind.holds(whole) {
                found(known.field);
            }
        });
    }
    /// Which name of field 0, counted among its names, is the first that
    /// holds for each of `targets`.
    pub fn first(&self, targets: &[&str]) -> Option<usize> {
        let mut found = Vec::new();
        for (i, target) in targets.iter().enumerate() {
            for (hash, name, whole) in levels(target) {
                self.at(hash, name, |position, known| {
                    if known.field == 0 && known.kind.holds(whole) {
                        found.push((position, i));
                    }
                });
            }
        }
        found.sort_unstable();
        found.dedup();
        let first = found
            .chunk_by(|a, b| a.0 == b.0)
            .find(|group| group.len() == targets.len())?[0]
            .0;
        let before = self.positions().take_while(|&p| p != first);
        Some(before.filter(|&p| self.record(p).0.field == 0).count())
    }
}
/// Which names may be in any of several lists, asked once instead of each of
/// them: a Bloom filter with a byte for every name, which lets about one in
/// twenty others pass. Empty, it lets everything pass.
#[derive(Debug, Default)]
pub(crate) struct Filter(Box<[u64]>);
impl Filter {
    pub fn new<'a>(lists: impl Iterator<Item = &'a Names> + Clone) -> Self {
        let names: usize = lists.clone().map(|names| names.records).sum();
        let mut words = vec![0; names.div_ceil(8)].into_boxed_slice();
        for name in lists.flat_map(Names::iter) {
            let (word, bits) = Self::place(hash(name.text()), words.len());
            words[word] |= bits;
        }
        Self(words)
    }
    fn place(hash: u64, words: usize) -> (usize, u64) {
        let bits = 1 << (hash >> 32 & 63) | 1 << (hash >> 38 & 63);
        (place(hash, words).0, bits)
    }
    pub fn passes(&self, (hash, ..): Level<'_>) -> bool {
        if self.0.is_empty() {
            return true;
        }
        let (word, bits) = Self::place(hash, self.0.len());
        self.0[word] & bits == bits
    }
}
fn hash(name: &str) -> u64 {
    HASH.hash_one(name)
}
fn place(hash: u64, slots: usize) -> (usize, u8) {
    let slot = ((hash & 0xffff_ffff) * slots as u64) >> 32;
    (slot as usize, (hash >> 56) as u8 | 1)
}
/// A name's hash, the name, and whether it is the target or a name it is
/// below.
pub(crate) type Level<'a> = (u64, &'a str, bool);
/// `name` and the names it is below.
pub(crate) fn levels(name: &str) -> impl Iterator<Item = Level<'_>> {
    std::iter::successors(Some(name), |n| Some(n.split_once('.')?.1))
        .enumerate()
        .map(|(i, n)| (hash(n), n, i == 0))
}

/// Address ranges, each belonging to a numbered field.
#[derive(Debug, Default)]
pub(crate) struct Ranges {
    v4: Vec<Range<u32>>,
    v6: Vec<Range<u128>>,
    /// The first range of each run of ranges in one field, and the field.
    runs: Vec<(u32, u32)>,
    fields: u32,
}
/// Sorted by the first address. The middle of a slice is the root of a tree
/// of its two halves.
#[derive(Clone, Copy, Debug)]
struct Range<A> {
    lo: A,
    hi: A,
    /// The last address in the tree below.
    reach: A,
    /// Which range it is in the order they were inserted.
    number: u32,
}
impl Range<u32> {
    fn addresses(&self) -> (IpAddr, IpAddr) {
        let ip = |bits| IpAddr::from(Ipv4Addr::from_bits(bits));
        (ip(self.lo), ip(self.hi))
    }
}
impl Range<u128> {
    fn addresses(&self) -> (IpAddr, IpAddr) {
        let ip = |bits| IpAddr::from(Ipv6Addr::from_bits(bits));
        (ip(self.lo), ip(self.hi))
    }
}
impl Ranges {
    /// A number for the next list.
    pub fn field(&mut self) -> u32 {
        self.fields += 1;
        self.fields - 1
    }
    pub fn fields(&self) -> usize {
        self.fields as usize
    }
    pub fn len(&self) -> usize {
        self.v4.len() + self.v6.len()
    }
    pub fn bytes(&self) -> usize {
        self.v4.capacity() * size_of::<Range<u32>>()
            + self.v6.capacity() * size_of::<Range<u128>>()
            + self.runs.capacity() * size_of::<(u32, u32)>()
    }
    pub fn insert(&mut self, lo: IpAddr, hi: IpAddr, field: u32, room: &mut Room) -> Result<()> {
        fn add<A: Copy>(list: &mut Vec<Range<A>>, lo: A, hi: A, number: u32) {
            // A quarter at a time: the copy and the spare stay small.
            if list.len() == list.capacity() {
                list.reserve_exact(list.len() / 4 + 4);
            }
            list.push(Range {
                lo,
                hi,
                reach: hi,
                number,
            });
        }
        let number = u32::try_from(self.len()).map_err(|_| Error::new("too many ranges"))?;
        if self.runs.last().is_none_or(|run| run.1 != field) {
            room.take(2 * size_of::<(u32, u32)>())?;
            self.runs.push((number, field));
        }
        // Growing keeps the old list until it is copied.
        match (lo, hi) {
            (IpAddr::V4(lo), IpAddr::V4(hi)) => {
                room.take(2 * size_of::<Range<u32>>())?;
                add(&mut self.v4, lo.to_bits(), hi.to_bits(), number);
            }
            (IpAddr::V6(lo), IpAddr::V6(hi)) => {
                room.take(2 * size_of::<Range<u128>>())?;
                add(&mut self.v6, lo.to_bits(), hi.to_bits(), number);
            }
            _ => return Err(Error::new("address range of two families")),
        }
        Ok(())
    }
    pub fn finish(&mut self) {
        fn build<A: Copy + Ord>(ranges: &mut [Range<A>]) -> Option<A> {
            let (left, rest) = ranges.split_at_mut(ranges.len() / 2);
            let (mid, right) = rest.split_first_mut()?;
            mid.reach = mid.hi.max(build(left).unwrap_or(mid.hi));
            mid.reach = mid.reach.max(build(right).unwrap_or(mid.hi));
            Some(mid.reach)
        }
        self.v4.sort_unstable_by_key(|r| r.lo);
        self.v6.sort_unstable_by_key(|r| r.lo);
        build(&mut self.v4);
        build(&mut self.v6);
        self.v4.shrink_to_fit();
        self.v6.shrink_to_fit();
        self.runs.shrink_to_fit();
    }
    fn field_of(&self, number: u32) -> u32 {
        let run = self.runs.partition_point(|run| run.0 <= number);
        self.runs[run - 1].1
    }
    /// The number and field of every range with `ip`.
    fn visit(&self, ip: IpAddr, mut found: impl FnMut(u32, u32)) {
        fn visit<A: Copy + Ord>(ranges: &[Range<A>], ip: A, found: &mut impl FnMut(u32)) {
            let (left, rest) = ranges.split_at(ranges.len() / 2);
            let Some((mid, right)) = rest.split_first() else {
                return;
            };
            if ip > mid.reach || ip < ranges[0].lo {
                return;
            }
            visit(left, ip, found);
            if ip >= mid.lo {
                if ip <= mid.hi {
                    found(mid.number);
                }
                visit(right, ip, found);
            }
        }
        let mut found = |number| found(number, self.field_of(number));
        match ip {
            IpAddr::V4(ip) => visit(&self.v4, ip.to_bits(), &mut found),
            IpAddr::V6(ip) => visit(&self.v6, ip.to_bits(), &mut found),
        }
    }
    /// The fields with a range that has `ip`.
    pub fn find(&self, ip: IpAddr, mut found: impl FnMut(u32)) {
        self.visit(ip, |_, field| found(field));
    }
    /// How many ranges of field 0 were inserted before a range.
    fn before(&self, number: u32) -> usize {
        let others: u32 = self
            .runs
            .iter()
            .enumerate()
            .take_while(|(_, run)| run.0 < number)
            .filter(|(_, run)| run.1 != 0)
            .map(|(i, run)| self.runs.get(i + 1).map_or(number, |r| r.0.min(number)) - run.0)
            .sum();
        (number - others) as usize
    }
    /// Which range of field 0, counted among its ranges, is the first with
    /// one of `ips`.
    pub fn first(&self, ips: &[IpAddr]) -> Option<usize> {
        let mut first: Option<u32> = None;
        for &ip in ips {
            self.visit(ip, |number, field| {
                if field == 0 {
                    first = Some(first.map_or(number, |n| n.min(number)));
                }
            });
        }
        first.map(|number| self.before(number))
    }
    /// The ranges with `ip` in the order they were inserted: the field, how
    /// many ranges of field 0 are before it, and the range.
    pub fn all(&self, ip: IpAddr) -> Vec<(u32, usize, IpAddr, IpAddr)> {
        let mut found = Vec::new();
        self.visit(ip, |number, field| found.push((number, field)));
        found.sort_unstable();
        let range = |number| {
            let v4 = self.v4.iter().find(|r| r.number == number);
            let v6 = || self.v6.iter().find(|r| r.number == number);
            v4.map(Range::<u32>::addresses)
                .or_else(|| v6().map(Range::<u128>::addresses))
                .expect("a range just found")
        };
        found
            .into_iter()
            .map(|(number, field)| {
                let (lo, hi) = range(number);
                (field, self.before(number), lo, hi)
            })
            .collect()
    }
    /// Every range with its field, by first address.
    pub fn iter(&self) -> impl Iterator<Item = (u32, IpAddr, IpAddr)> {
        let v4 = self.v4.iter().map(|r| (r.number, r.addresses()));
        let v6 = self.v6.iter().map(|r| (r.number, r.addresses()));
        v4.chain(v6)
            .map(|(number, (lo, hi))| (self.field_of(number), lo, hi))
    }
}

/// Builders retain source strings only until all domain predicates have been registered.
#[derive(Default, Debug)]
pub(super) struct Patterns {
    regex_sources: Vec<String>,
    regex_ids: Vec<usize>,
    regex: Option<regex::bytes::RegexSet>,
    keywords: Vec<String>,
    keyword_ids: Vec<usize>,
    search: Option<aho_corasick::AhoCorasick>,
}
impl Patterns {
    pub fn regex(&mut self, source: String, id: usize) {
        self.regex_sources.push(source);
        self.regex_ids.push(id);
    }
    pub fn keyword(&mut self, source: String, id: usize) {
        self.keywords.push(source);
        self.keyword_ids.push(id);
    }
    pub fn finish(&mut self) -> Result<()> {
        if !self.regex_sources.is_empty() {
            self.regex = Some(
                regex::bytes::RegexSetBuilder::new(std::mem::take(&mut self.regex_sources))
                    .unicode(false)
                    .build()
                    .map_err(|e| Error::new(format!("domain pattern index: {e}")))?,
            );
        }
        if !self.keywords.is_empty() {
            self.search = Some(
                aho_corasick::AhoCorasick::new(std::mem::take(&mut self.keywords))
                    .map_err(|e| Error::new(format!("domain keyword index: {e}")))?,
            );
        }
        Ok(())
    }
    pub fn lookup(&self, name: &str, hits: &mut Vec<usize>) {
        if let Some(set) = &self.regex {
            hits.extend(
                set.matches(name.as_bytes())
                    .into_iter()
                    .map(|i| self.regex_ids[i]),
            );
        }
        if let Some(search) = &self.search {
            hits.extend(
                search
                    .find_overlapping_iter(name)
                    .map(|m| self.keyword_ids[m.pattern().as_usize()]),
            );
        }
    }
}
