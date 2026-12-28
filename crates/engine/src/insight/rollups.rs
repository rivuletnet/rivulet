//! The origin and target rows of the hour and day layers.
//!
//! **Origins**: per network × origin (kind and key), flows, failures by
//! stage and bytes. The running hour holds [`ORIGIN_ROWS`] origins of
//! apps, the system and other devices across all networks, and apart from
//! them [`RIVULET_ROWS`] of the kernel's own, so that its requests never
//! push out the apps; further origins count in their network's other row
//! of their kind. Only platforms that tell who opened a flow keep them
//! (not iOS, where every flow is the device's own).
//!
//! **Targets**: per network × target × outbound, flows, failures by stage,
//! bytes and a histogram of the one stage that belongs to the target
//! (connecting to it directly, or the node reaching it), with the
//! failures in that stage. Quality is not cut by traffic: once the hour
//! holds its limit of targets, a new one takes the place of the row not
//! seen for longest among those without failures, which moves into its
//! network's other row; when every row has failures, the new flow counts
//! in the other row. Merging hours into a local day applies the same rule
//! with the day's limit, the hours in order after what the day had. Next
//! to that stage a row has two more histograms: until the first data from
//! the target, and the target working on its answer.
//!
//! **Visits**: per network × origin × site, flows and bytes, for which
//! sites an app went to. Bounded by [`VisitLimits`]; once full, the pair
//! with the fewest bytes gives way and is not counted anywhere else. The
//! kernel's own flows have none, nor do platforms without origins.
//!
//! **Routers**: per network, the round trips to its router
//! ([`crate::router`]).
use super::{
    Sample,
    codec::{self, Reader, Writer},
    hist::Hist,
    store::{Strings, Table as Names},
};
use rivulet_control::types::{FlowOriginKind, FlowTargetKind};
use std::{io, sync::Arc};

/// Origins of apps, the system and other devices the running hour holds
/// rows of, across all networks.
pub(crate) const ORIGIN_ROWS: usize = 96;
/// Origins of the kernel's own purposes the running hour holds rows of,
/// apart from [`ORIGIN_ROWS`].
pub(crate) const RIVULET_ROWS: usize = 32;

/// How many target rows an hour and a local day keep, across all
/// networks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TargetLimits {
    pub hour: usize,
    pub day: usize,
}

impl TargetLimits {
    /// A computer.
    pub const DESKTOP: TargetLimits = TargetLimits::of_hour(512);
    /// A phone (the iOS extension and Android).
    pub const PHONE: TargetLimits = TargetLimits::of_hour(128);
    /// `hour` rows an hour, twice as many a day.
    pub const fn of_hour(hour: usize) -> TargetLimits {
        TargetLimits {
            hour,
            day: hour.saturating_mul(2),
        }
    }
}

/// How many pairs of an origin and a site an hour and a local day keep,
/// across all networks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct VisitLimits {
    pub hour: usize,
    pub day: usize,
}

impl TargetLimits {
    /// The limits of the visits that go with these: half as many.
    pub const fn visits(self) -> VisitLimits {
        VisitLimits {
            hour: self.hour / 2,
            day: self.day / 2,
        }
    }
    /// How many problems not sealed yet go with these: 32 on the desktop,
    /// 8 on a phone.
    pub const fn problems(self) -> usize {
        self.hour / 16
    }
}

pub(crate) fn decode_count(r: &mut Reader<'_>) -> io::Result<u32> {
    u32::try_from(r.uint()?).map_err(|_| codec::corrupt("count"))
}

fn decode_counts<const N: usize>(r: &mut Reader<'_>) -> io::Result<[u32; N]> {
    let mut counts = [0; N];
    for c in &mut counts {
        *c = decode_count(r)?;
    }
    Ok(counts)
}

/// Grows `rows` for one more, by doubling up to `most`.
fn reserve<T>(rows: &mut Vec<T>, most: usize) {
    if rows.len() == rows.capacity() {
        let room = most.saturating_sub(rows.len()).max(1);
        rows.reserve_exact(rows.len().max(4).min(room));
    }
}

/// What an origin's flows did in an hour or a day: counts only.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CountRow {
    pub flows: u32,
    /// By [`super::FAILURE_STAGES`].
    pub failures: [u32; 5],
    pub up: u64,
    pub down: u64,
}

impl CountRow {
    pub fn add(&mut self, sample: &Sample) {
        self.flows = self.flows.saturating_add(1);
        self.up = self.up.saturating_add(sample.up);
        self.down = self.down.saturating_add(sample.down);
        if let Some(failed) = sample.failed {
            let f = &mut self.failures[usize::from(failed)];
            *f = f.saturating_add(1);
        }
    }
    pub fn merge(&mut self, other: &CountRow) {
        self.flows = self.flows.saturating_add(other.flows);
        for (a, b) in self.failures.iter_mut().zip(other.failures) {
            *a = a.saturating_add(b);
        }
        self.up = self.up.saturating_add(other.up);
        self.down = self.down.saturating_add(other.down);
    }
    pub fn failed(&self) -> u32 {
        self.failures.iter().fold(0, |a, b| a.saturating_add(*b))
    }
    fn encode(&self, w: &mut Writer) {
        w.uint(u64::from(self.flows));
        for f in self.failures {
            w.uint(u64::from(f));
        }
        w.uint(self.up);
        w.uint(self.down);
    }
    fn decode(r: &mut Reader<'_>) -> io::Result<CountRow> {
        Ok(CountRow {
            flows: decode_count(r)?,
            failures: decode_counts(r)?,
            up: r.uint()?,
            down: r.uint()?,
        })
    }
}

fn origin_code(kind: FlowOriginKind) -> u8 {
    match kind {
        FlowOriginKind::App => 0,
        FlowOriginKind::System => 1,
        FlowOriginKind::Rivulet => 2,
        FlowOriginKind::Device => 3,
        FlowOriginKind::Local => 4,
    }
}

fn origin_kind(code: u8) -> io::Result<FlowOriginKind> {
    Ok(match code {
        0 => FlowOriginKind::App,
        1 => FlowOriginKind::System,
        2 => FlowOriginKind::Rivulet,
        3 => FlowOriginKind::Device,
        4 => FlowOriginKind::Local,
        _ => return Err(codec::corrupt("origin kind")),
    })
}

fn target_code(kind: FlowTargetKind) -> u8 {
    match kind {
        FlowTargetKind::Domain => 1,
        FlowTargetKind::Peer => 2,
        FlowTargetKind::Lan => 3,
        FlowTargetKind::Address => 4,
    }
}

fn target_kind(code: u8) -> io::Result<FlowTargetKind> {
    Ok(match code {
        1 => FlowTargetKind::Domain,
        2 => FlowTargetKind::Peer,
        3 => FlowTargetKind::Lan,
        4 => FlowTargetKind::Address,
        _ => return Err(codec::corrupt("target kind")),
    })
}

/// A row's network (an index into the table's networks), its kind and
/// its key (none for the network's other row of the kind).
pub(crate) type OriginKey = (u16, FlowOriginKind, Option<Arc<str>>);

/// The origin rows, sorted by key.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Origins {
    rows: Vec<(OriginKey, CountRow)>,
    /// Rows of origins other than the kernel's, not others.
    named: usize,
    /// Rows of the kernel's own origins, not others.
    rivulet: usize,
}

impl Origins {
    fn find(&self, network: u16, kind: FlowOriginKind, key: Option<&str>) -> Result<usize, usize> {
        self.rows
            .binary_search_by(|((n, k, o), _)| (*n, *k, o.as_deref()).cmp(&(network, kind, key)))
    }
    fn insert(&mut self, at: usize, key: OriginKey, most: usize) -> &mut CountRow {
        reserve(&mut self.rows, most);
        match (&key.2, key.1) {
            (None, _) => {}
            (Some(_), FlowOriginKind::Rivulet) => self.rivulet += 1,
            (Some(_), _) => self.named += 1,
        }
        self.rows.insert(at, (key, CountRow::default()));
        &mut self.rows[at].1
    }
    /// Adds a flow of `origin` on `network`, to its own row while there is
    /// room for one, otherwise to the network's other row of its kind.
    pub fn add(&mut self, network: u16, origin: &super::Origin, sample: &Sample) {
        let (kind, key) = origin;
        let room = if *kind == FlowOriginKind::Rivulet {
            self.rivulet < RIVULET_ROWS
        } else {
            self.named < ORIGIN_ROWS
        };
        let most = ORIGIN_ROWS + RIVULET_ROWS + 5 * super::hours::NETWORKS;
        let at = match self.find(network, *kind, Some(key)) {
            Ok(i) => i,
            Err(i) if room => {
                self.insert(i, (network, *kind, Some(key.clone())), most);
                i
            }
            Err(_) => match self.find(network, *kind, None) {
                Ok(i) => i,
                Err(i) => {
                    self.insert(i, (network, *kind, None), most);
                    i
                }
            },
        };
        self.rows[at].1.add(sample);
    }
    /// Adds `row` to the row of its key, without a limit.
    pub fn merge(&mut self, key: OriginKey, row: &CountRow) {
        let at = match self.find(key.0, key.1, key.2.as_deref()) {
            Ok(i) => i,
            Err(i) => {
                self.insert(i, key, usize::MAX);
                i
            }
        };
        self.rows[at].1.merge(row);
    }
    pub fn iter(&self) -> impl Iterator<Item = &(OriginKey, CountRow)> {
        self.rows.iter()
    }
    pub fn len(&self) -> usize {
        self.rows.len()
    }
    pub fn shrink_to_fit(&mut self) {
        self.rows.shrink_to_fit();
    }
    pub fn strings<'a>(&'a self, strings: &mut Strings<'a>) {
        for ((_, _, key), _) in &self.rows {
            if let Some(key) = key {
                strings.add(key);
            }
        }
    }
    /// The number of rows, then each row's network, kind, key and numbers
    /// (a record).
    pub fn encode(&self, strings: &Strings<'_>, w: &mut Writer) {
        w.uint(self.rows.len() as u64);
        for ((network, kind, key), row) in &self.rows {
            w.uint(u64::from(*network));
            w.byte(origin_code(*kind));
            strings.encode_opt(w, key.as_deref());
            w.record(|w| row.encode(w));
        }
    }
    /// Merges the rows [`Origins::encode`] wrote, the networks mapped by
    /// `networks`.
    pub fn decode(
        &mut self,
        t: &mut Reader<'_>,
        names: &Names,
        networks: &[u16],
    ) -> io::Result<()> {
        for _ in 0..t.uint()? {
            let network = networks[t.index(networks.len())?];
            let kind = origin_kind(t.byte()?)?;
            let key = names.decode_opt(t)?;
            let row = CountRow::decode(&mut t.record()?)?;
            self.merge((network, kind, key), &row);
        }
        Ok(())
    }
}

/// What the flows to a target through an outbound did in an hour or a
/// day.
#[derive(Clone, Debug, Default)]
pub(crate) struct TargetRow {
    pub counts: CountRow,
    /// The stage that belongs to the target.
    pub stage: Hist,
    /// Flows that failed in it.
    pub stage_failed: u32,
    /// Until the first data from the target.
    pub response: Hist,
    /// The target working on its answer.
    pub processing: Hist,
    /// When the row last had a flow, by the table's count of additions;
    /// in memory only.
    seen: u32,
}

impl PartialEq for TargetRow {
    fn eq(&self, other: &Self) -> bool {
        (&self.counts, &self.stage, self.stage_failed)
            == (&other.counts, &other.stage, other.stage_failed)
            && (&self.response, &self.processing) == (&other.response, &other.processing)
    }
}

impl Eq for TargetRow {}

impl TargetRow {
    fn add(&mut self, sample: &Sample) {
        self.counts.add(sample);
        if let Some(ms) = sample.target_ms() {
            self.stage.add_ms(ms, 1);
        }
        if let Some(ms) = sample.response_ms() {
            self.response.add_ms(ms, 1);
        }
        if let Some(ms) = sample.processing_ms {
            self.processing.add_ms(ms, 1);
        }
        if sample.target_failed() {
            self.stage_failed = self.stage_failed.saturating_add(1);
        }
    }
    pub fn merge(&mut self, other: &TargetRow) {
        self.counts.merge(&other.counts);
        self.stage.merge(&other.stage, 1);
        self.stage_failed = self.stage_failed.saturating_add(other.stage_failed);
        self.response.merge(&other.response, 1);
        self.processing.merge(&other.processing, 1);
    }
    /// Counts, then the failures in the stage and its histogram, then the
    /// other two histograms.
    fn encode(&self, w: &mut Writer) {
        self.counts.encode(w);
        w.uint(u64::from(self.stage_failed));
        self.stage.encode(w);
        self.response.encode(w);
        self.processing.encode(w);
    }
    fn decode(r: &mut Reader<'_>) -> io::Result<TargetRow> {
        let mut row = TargetRow {
            counts: CountRow::decode(r)?,
            stage_failed: decode_count(r)?,
            stage: Hist::decode(r)?,
            ..TargetRow::default()
        };
        // Rows of earlier builds end here.
        if !r.is_empty() {
            row.response = Hist::decode(r)?;
            row.processing = Hist::decode(r)?;
        }
        Ok(row)
    }
}

/// A row's network (an index into the table's networks), its target
/// (none for the network's other row) and its outbound (none for the
/// other row, or flows whose node was replaced while they ran).
pub(crate) type TargetKey = (u16, Option<super::Target>, Option<Arc<str>>);

type KeyRef<'a> = (u16, Option<(FlowTargetKind, &'a str)>, Option<&'a str>);

fn key_ref(key: &TargetKey) -> KeyRef<'_> {
    (
        key.0,
        key.1.as_ref().map(|(k, t)| (*k, &**t)),
        key.2.as_deref(),
    )
}

/// The target rows, sorted by key.
#[derive(Debug, Default)]
pub(crate) struct Targets {
    rows: Vec<(TargetKey, TargetRow)>,
    /// Rows that are not others.
    named: usize,
    /// Additions so far, for [`TargetRow::seen`].
    clock: u32,
}

impl PartialEq for Targets {
    fn eq(&self, other: &Self) -> bool {
        self.rows == other.rows
    }
}

impl Eq for Targets {}

impl Targets {
    fn find(&self, key: KeyRef<'_>) -> Result<usize, usize> {
        self.rows.binary_search_by(|(k, _)| key_ref(k).cmp(&key))
    }
    fn insert(&mut self, at: usize, key: TargetKey, most: usize) {
        reserve(&mut self.rows, most);
        if key.1.is_some() {
            self.named += 1;
        }
        self.rows.insert(at, (key, TargetRow::default()));
    }
    /// The index of the network's other row, added if missing.
    fn other(&mut self, network: u16, most: usize) -> usize {
        match self.find((network, None, None)) {
            Ok(i) => i,
            Err(i) => {
                self.insert(i, (network, None, None), most);
                i
            }
        }
    }
    /// The row not seen for longest among those without failures.
    fn evictable(&self) -> Option<usize> {
        self.rows
            .iter()
            .enumerate()
            .filter(|(_, (k, r))| k.1.is_some() && r.counts.failed() == 0)
            .min_by_key(|(_, (_, r))| r.seen)
            .map(|(i, _)| i)
    }
    /// The row of `key`: its own while there is room for one or a row
    /// without failures to give up for it (merged into its network's
    /// other row), otherwise the network's other row.
    fn row(&mut self, key: KeyRef<'_>, limit: usize, owned: impl FnOnce() -> TargetKey) -> usize {
        let most = limit.saturating_add(super::hours::NETWORKS);
        let network = key.0;
        if key.1.is_none() {
            return self.other(network, most);
        }
        match self.find(key) {
            Ok(i) => return i,
            Err(i) if self.named < limit => {
                self.insert(i, owned(), most);
                return i;
            }
            Err(_) => {}
        }
        let Some(old) = self.evictable() else {
            return self.other(network, most);
        };
        let ((old_network, ..), row) = self.rows.remove(old);
        self.named -= 1;
        let other = self.other(old_network, most);
        self.rows[other].1.merge(&row);
        match self.find(key) {
            Ok(i) => i,
            Err(i) => {
                self.insert(i, owned(), most);
                i
            }
        }
    }
    /// Adds a flow to `target` through `outbound` on `network`, at most
    /// `limit` targets kept.
    pub fn add(
        &mut self,
        network: u16,
        target: Option<&super::Target>,
        outbound: Option<&Arc<str>>,
        sample: &Sample,
        limit: usize,
    ) {
        self.clock = self.clock.saturating_add(1);
        let key = (
            network,
            target.map(|(k, t)| (*k, &**t)),
            outbound.map(|o| &**o),
        );
        let i = self.row(key, limit, || (network, target.cloned(), outbound.cloned()));
        let row = &mut self.rows[i].1;
        row.add(sample);
        row.seen = self.clock;
    }
    /// Adds `row` to the row of `key`, at most `limit` targets kept, as
    /// seen at `stamp` (later hours of a day have larger ones).
    pub fn merge(&mut self, key: &TargetKey, row: &TargetRow, limit: usize, stamp: u32) {
        let i = self.row(key_ref(key), limit, || key.clone());
        let mine = &mut self.rows[i].1;
        mine.merge(row);
        mine.seen = mine.seen.max(stamp);
    }
    pub fn iter(&self) -> impl Iterator<Item = &(TargetKey, TargetRow)> {
        self.rows.iter()
    }
    pub fn len(&self) -> usize {
        self.rows.len()
    }
    pub fn shrink_to_fit(&mut self) {
        self.rows.shrink_to_fit();
    }
    pub fn strings<'a>(&'a self, strings: &mut Strings<'a>) {
        for ((_, target, outbound), _) in &self.rows {
            if let Some((_, key)) = target {
                strings.add(key);
            }
            if let Some(outbound) = outbound {
                strings.add(outbound);
            }
        }
    }
    /// The number of rows, then each row's network, target kind (0 for
    /// the other row) and key, outbound and numbers (a record).
    pub fn encode(&self, strings: &Strings<'_>, w: &mut Writer) {
        w.uint(self.rows.len() as u64);
        for ((network, target, outbound), row) in &self.rows {
            w.uint(u64::from(*network));
            match target {
                None => w.byte(0),
                Some((kind, key)) => {
                    w.byte(target_code(*kind));
                    strings.encode_str(w, key);
                }
            }
            strings.encode_opt(w, outbound.as_deref());
            w.record(|w| row.encode(w));
        }
    }
    /// Merges the rows [`Targets::encode`] wrote, the networks mapped by
    /// `networks`, at most `limit` targets kept, as seen at `stamp`.
    pub fn decode(
        &mut self,
        t: &mut Reader<'_>,
        names: &Names,
        networks: &[u16],
        limit: usize,
        stamp: u32,
    ) -> io::Result<()> {
        for _ in 0..t.uint()? {
            let network = networks[t.index(networks.len())?];
            let target = match t.byte()? {
                0 => None,
                code => Some((target_kind(code)?, names.decode_str(t)?)),
            };
            let outbound = names.decode_opt(t)?;
            let row = TargetRow::decode(&mut t.record()?)?;
            self.merge(&(network, target, outbound), &row, limit, stamp);
        }
        Ok(())
    }
}

/// What an origin's flows to a site did in an hour or a day.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct VisitRow {
    pub flows: u32,
    pub up: u64,
    pub down: u64,
}

impl VisitRow {
    pub fn merge(&mut self, other: &VisitRow) {
        self.flows = self.flows.saturating_add(other.flows);
        self.up = self.up.saturating_add(other.up);
        self.down = self.down.saturating_add(other.down);
    }
    pub fn bytes(&self) -> u64 {
        self.up.saturating_add(self.down)
    }
}

/// A row's network (an index into the table's networks), its origin and
/// the registrable domain.
pub(crate) type VisitKey = (u16, FlowOriginKind, Arc<str>, Arc<str>);

/// The visit rows, sorted by key.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Visits {
    rows: Vec<(VisitKey, VisitRow)>,
}

impl Visits {
    /// Adds `row` to the row of `key`, at most `limit` rows kept.
    pub fn merge(&mut self, key: &VisitKey, row: &VisitRow, limit: usize) {
        if let Ok(i) = self.rows.binary_search_by(|(k, _)| k.cmp(key)) {
            self.rows[i].1.merge(row);
            return;
        }
        if limit == 0 {
            return;
        }
        if self.rows.len() >= limit
            && let Some(least) = (0..self.rows.len()).min_by_key(|&i| self.rows[i].1.bytes())
        {
            self.rows.remove(least);
        }
        reserve(&mut self.rows, limit);
        let at = self.rows.partition_point(|(k, _)| k < key);
        self.rows.insert(at, (key.clone(), *row));
    }
    pub fn iter(&self) -> impl Iterator<Item = &(VisitKey, VisitRow)> {
        self.rows.iter()
    }
    pub fn len(&self) -> usize {
        self.rows.len()
    }
    pub fn shrink_to_fit(&mut self) {
        self.rows.shrink_to_fit();
    }
    pub fn strings<'a>(&'a self, strings: &mut Strings<'a>) {
        for ((_, _, origin, domain), _) in &self.rows {
            strings.add(origin);
            strings.add(domain);
        }
    }
    /// The number of rows, then each row's network, origin, domain and
    /// numbers (a record).
    pub fn encode(&self, strings: &Strings<'_>, w: &mut Writer) {
        w.uint(self.rows.len() as u64);
        for ((network, kind, origin, domain), row) in &self.rows {
            w.uint(u64::from(*network));
            w.byte(origin_code(*kind));
            strings.encode_str(w, origin);
            strings.encode_str(w, domain);
            w.record(|w| {
                w.uint(u64::from(row.flows));
                w.uint(row.up);
                w.uint(row.down);
            });
        }
    }
    /// Merges the rows [`Visits::encode`] wrote, the networks mapped by
    /// `networks`, at most `limit` kept.
    pub fn decode(
        &mut self,
        t: &mut Reader<'_>,
        names: &Names,
        networks: &[u16],
        limit: usize,
    ) -> io::Result<()> {
        for _ in 0..t.uint()? {
            let network = networks[t.index(networks.len())?];
            let kind = origin_kind(t.byte()?)?;
            let origin = names.decode_str(t)?;
            let domain = names.decode_str(t)?;
            let mut r = t.record()?;
            let row = VisitRow {
                flows: decode_count(&mut r)?,
                up: r.uint()?,
                down: r.uint()?,
            };
            self.merge(&(network, kind, origin, domain), &row, limit);
        }
        Ok(())
    }
}

/// The round trips to a network's router in an hour or a day.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RouterRow {
    pub answers: Hist,
    /// Requests it did not answer.
    pub unanswered: u32,
}

/// The router rows, by network (an index into the table's networks).
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Routers {
    rows: Vec<(u16, RouterRow)>,
}

impl Routers {
    pub fn row(&mut self, network: u16) -> &mut RouterRow {
        let i = match self.rows.binary_search_by_key(&network, |(n, _)| *n) {
            Ok(i) => i,
            Err(i) => {
                self.rows.insert(i, (network, RouterRow::default()));
                i
            }
        };
        &mut self.rows[i].1
    }
    pub fn iter(&self) -> impl Iterator<Item = &(u16, RouterRow)> {
        self.rows.iter()
    }
    pub fn len(&self) -> usize {
        self.rows.len()
    }
    pub fn encode(&self, w: &mut Writer) {
        w.uint(self.rows.len() as u64);
        for (network, row) in &self.rows {
            w.uint(u64::from(*network));
            w.record(|w| {
                row.answers.encode(w);
                w.uint(u64::from(row.unanswered));
            });
        }
    }
    pub fn decode(&mut self, t: &mut Reader<'_>, networks: &[u16]) -> io::Result<()> {
        for _ in 0..t.uint()? {
            let network = networks[t.index(networks.len())?];
            let mut r = t.record()?;
            let answers = Hist::decode(&mut r)?;
            let unanswered = decode_count(&mut r)?;
            let row = self.row(network);
            row.answers.merge(&answers, 1);
            row.unanswered = row.unanswered.saturating_add(unanswered);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
