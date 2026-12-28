//! The outbound hour table and the hour and day files.
//!
//! Each local hour collects, per network × outbound × transport, what the
//! real flows through the outbound did ([`FlowRow`]) and what its speed
//! tests found ([`TestRow`]), each row with the outbound's
//! [`OutboundTransfer`]. The rows are by leaf outbound, whichever group
//! chose it, and are not cut to the aggregates a five-minute interval
//! keeps, so they add up to everything an outbound carried. The running
//! hour holds at most [`FLOW_ROWS`] and [`TEST_ROWS`] rows of outbounds
//! across all networks; further outbounds count in their network's other
//! row. Adding a flow or a test finds its row by binary search in a short
//! sorted vector: constant time, memory only. The same record holds the
//! hour's origin and target rows ([`super::rollups`]).
//!
//! The running hour is saved in `current.bin`. Once the next local hour
//! starts, the writer appends it to `hours-<UTC date>.bin` of the UTC day
//! it started in, with the offset it was collected at. Hour files older
//! than [`HOUR_DAYS`] are read one at a time, merged by local day into
//! `day-<local date>.bin` and removed; day files older than [`DAY_DAYS`]
//! are removed. `renames.bin` keeps the renames of subscription nodes for
//! as long, so that the queries can follow a node to its current name.
//! Their records are compressed (DEFLATE), each on its own, which keeps
//! five weeks within 2 MB. An unreadable file is removed and reported.
use super::{
    HOUR_MS, Sample, Transport,
    codec::{self, Reader, Writer},
    hist::Hist,
    rollups::{Origins, Routers, TargetLimits, Targets, VisitRow, Visits},
    store::{Strings, Table as Names, unzigzag, zigzag},
    transfer::OutboundTransfer,
};
use rivulet_control::types::{FlowTargetKind, LatencyErrorKind, LatencyResult};
use std::{
    fs::{File, OpenOptions},
    io::{self, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

/// Rows of outbounds' real flows the running hour holds.
pub(crate) const FLOW_ROWS: usize = 96;
/// Rows of outbounds' speed tests the running hour holds.
pub(crate) const TEST_ROWS: usize = 128;
/// Networks the running hour has rows of; flows and tests on further ones
/// in the same hour are not counted in it, only in [`Table::dropped`].
pub(crate) const NETWORKS: usize = 8;
/// Days of hour files kept besides today's (UTC days).
pub(crate) const HOUR_DAYS: i64 = 8;
/// Days of day files kept besides today's (local days).
pub(crate) const DAY_DAYS: i64 = 35;
/// Renames `renames.bin` keeps at most, the latest.
pub(super) const RENAMES: usize = 4096;
const DAY_MS: u64 = 24 * HOUR_MS;
/// A record longer than this, compressed or not, is taken for a corrupt
/// one.
const MAX_RECORD: usize = 16 << 20;
/// The compression level of the records: the fastest, which on these
/// records saves about as much as the default.
const LEVEL: u8 = 1;

const HOURS_MAGIC: &[u8; 4] = b"RVIH";
const DAYS_MAGIC: &[u8; 4] = b"RVID";
const RENAMES_MAGIC: &[u8; 4] = b"RVIR";
const VERSION: u8 = 1;

/// The stages of a flow row's histograms, as indices of the sample's
/// values: connect, TLS, round trip to the node and node to site.
const FLOW_STAGES: [usize; 4] = [1, 2, 3, 4];

/// The stages a speed test fails at: resolving the node's name,
/// connecting, TLS with the test address, and the request.
pub(crate) const TEST_FAILURE_STAGES: usize = 4;

/// What the real flows through an outbound did in an hour or a day.
/// Counts are 32 bits (saturating) to keep the running hour small.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct FlowRow {
    pub flows: u32,
    /// By [`super::FAILURE_STAGES`].
    pub failures: [u32; 5],
    pub up: u64,
    pub down: u64,
    /// Connect, TLS, round trip to the node and node to site.
    pub stages: [Hist; 4],
    pub transfer: Option<Box<OutboundTransfer>>,
}

/// What the speed tests of an outbound found in an hour or a day.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TestRow {
    pub tests: u32,
    /// Resolve, connect, TLS and request ([`TEST_FAILURE_STAGES`]).
    pub failures: [u32; TEST_FAILURE_STAGES],
    /// The unified latency of the tests that had one.
    pub latency: Hist,
    pub transfer: Option<Box<OutboundTransfer>>,
}

/// A row of any kind.
pub(crate) trait Row: Default {
    fn merge(&mut self, other: &Self);
    fn encode(&self, w: &mut Writer);
    fn decode(r: &mut Reader<'_>) -> io::Result<Self>;
}

fn merge_transfer(mine: &mut Option<Box<OutboundTransfer>>, other: Option<&OutboundTransfer>) {
    if let Some(other) = other {
        mine.get_or_insert_default().merge(other);
    }
}

fn decode_count(r: &mut Reader<'_>) -> io::Result<u32> {
    u32::try_from(r.uint()?).map_err(|_| codec::corrupt("count"))
}

fn decode_counts<const N: usize>(r: &mut Reader<'_>) -> io::Result<[u32; N]> {
    let mut counts = [0; N];
    for c in &mut counts {
        *c = decode_count(r)?;
    }
    Ok(counts)
}

impl FlowRow {
    fn add(&mut self, sample: &Sample) {
        self.flows = self.flows.saturating_add(1);
        self.up = self.up.saturating_add(sample.up);
        self.down = self.down.saturating_add(sample.down);
        if let Some(failed) = sample.failed {
            let f = &mut self.failures[usize::from(failed)];
            *f = f.saturating_add(1);
        }
        for (hist, stage) in self.stages.iter_mut().zip(FLOW_STAGES) {
            if let Some(ms) = sample.values[stage] {
                hist.add_ms(ms, 1);
            }
        }
    }
}

impl Row for FlowRow {
    fn merge(&mut self, other: &FlowRow) {
        self.flows = self.flows.saturating_add(other.flows);
        for (a, b) in self.failures.iter_mut().zip(other.failures) {
            *a = a.saturating_add(b);
        }
        self.up = self.up.saturating_add(other.up);
        self.down = self.down.saturating_add(other.down);
        for (mine, hist) in self.stages.iter_mut().zip(&other.stages) {
            mine.merge(hist, 1);
        }
        merge_transfer(&mut self.transfer, other.transfer.as_deref());
    }
    /// Counts, a byte with a bit per stage with samples and their
    /// histograms, then the transfer.
    fn encode(&self, w: &mut Writer) {
        w.uint(u64::from(self.flows));
        for f in self.failures {
            w.uint(u64::from(f));
        }
        w.uint(self.up);
        w.uint(self.down);
        let present = self
            .stages
            .iter()
            .enumerate()
            .filter(|(_, h)| !h.is_empty())
            .fold(0u8, |bits, (i, _)| bits | 1 << i);
        w.byte(present);
        for hist in self.stages.iter().filter(|h| !h.is_empty()) {
            hist.encode(w);
        }
        OutboundTransfer::encode(self.transfer.as_deref(), w);
    }
    fn decode(r: &mut Reader<'_>) -> io::Result<FlowRow> {
        let flows = decode_count(r)?;
        let failures = decode_counts(r)?;
        let up = r.uint()?;
        let down = r.uint()?;
        let present = r.byte()?;
        if present >> FLOW_STAGES.len() != 0 {
            return Err(codec::corrupt("row stages"));
        }
        let mut stages: [Hist; 4] = Default::default();
        for (i, hist) in stages.iter_mut().enumerate() {
            if present & (1 << i) != 0 {
                *hist = Hist::decode(r)?;
            }
        }
        Ok(FlowRow {
            flows,
            failures,
            up,
            down,
            stages,
            transfer: OutboundTransfer::decode(r)?,
        })
    }
}

/// What a speed test adds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Test {
    /// Index into the [`TEST_FAILURE_STAGES`].
    pub failed: Option<u8>,
    pub latency_ms: Option<f64>,
}

impl Test {
    /// What `result` adds; nothing for a test the engine cut short by
    /// stopping.
    pub fn of(result: &LatencyResult) -> Option<Test> {
        let failed = match &result.error {
            None => None,
            Some(error)
                if error
                    .details
                    .as_ref()
                    .is_some_and(|d| d.code == rivulet_core::reason::ReasonCode::FlowShutdown) =>
            {
                return None;
            }
            Some(error) => {
                // The first stage without a time: those that completed
                // have one.
                let reached = result.segments.as_ref().map_or(0, |s| {
                    [s.resolve_us, s.connect_us, s.handshake_us, s.request_us]
                        .iter()
                        .position(Option::is_none)
                        .unwrap_or(TEST_FAILURE_STAGES)
                }) as u8;
                Some(match error.kind {
                    LatencyErrorKind::Connect => reached.min(1),
                    LatencyErrorKind::Tls => 2,
                    LatencyErrorKind::Timeout => reached.min(3),
                    _ => 3,
                })
            }
        };
        Some(Test {
            failed,
            latency_ms: result
                .unified_us
                .map(|us| us as f64 / 1000.0)
                .or(result.unified_ms.map(|ms| ms as f64)),
        })
    }
}

impl TestRow {
    fn add(&mut self, test: &Test) {
        self.tests = self.tests.saturating_add(1);
        if let Some(failed) = test.failed {
            let f = &mut self.failures[usize::from(failed)];
            *f = f.saturating_add(1);
        }
        if let Some(ms) = test.latency_ms {
            self.latency.add_ms(ms, 1);
        }
    }
}

impl Row for TestRow {
    fn merge(&mut self, other: &TestRow) {
        self.tests = self.tests.saturating_add(other.tests);
        for (a, b) in self.failures.iter_mut().zip(other.failures) {
            *a = a.saturating_add(b);
        }
        self.latency.merge(&other.latency, 1);
        merge_transfer(&mut self.transfer, other.transfer.as_deref());
    }
    fn encode(&self, w: &mut Writer) {
        w.uint(u64::from(self.tests));
        for f in self.failures {
            w.uint(u64::from(f));
        }
        self.latency.encode(w);
        OutboundTransfer::encode(self.transfer.as_deref(), w);
    }
    fn decode(r: &mut Reader<'_>) -> io::Result<TestRow> {
        Ok(TestRow {
            tests: decode_count(r)?,
            failures: decode_counts(r)?,
            latency: Hist::decode(r)?,
            transfer: OutboundTransfer::decode(r)?,
        })
    }
}

/// A row's network (an index into [`Table::networks`]), its outbound
/// (none for the network's other row) and its transport (`Any` for the
/// other row).
pub(crate) type RowKey = (u16, Option<Arc<str>>, Transport);

/// The rows of one kind, sorted by key.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Rows<R> {
    rows: Vec<(RowKey, R)>,
    /// Rows that are not others.
    outbounds: usize,
}

impl<R: Row> Rows<R> {
    fn find(
        &self,
        network: u16,
        outbound: Option<&str>,
        transport: Transport,
    ) -> Result<usize, usize> {
        self.rows.binary_search_by(|((n, o, t), _)| {
            (*n, o.as_deref(), *t).cmp(&(network, outbound, transport))
        })
    }
    /// The row at `at`, a new one inserted there, growing the vector no
    /// further than `most` rows.
    fn insert(&mut self, at: usize, key: RowKey, most: usize) -> &mut R {
        if self.rows.len() == self.rows.capacity() {
            let room = most.saturating_sub(self.rows.len()).max(1);
            self.rows.reserve_exact(self.rows.len().max(4).min(room));
        }
        if key.1.is_some() {
            self.outbounds += 1;
        }
        self.rows.insert(at, (key, R::default()));
        &mut self.rows[at].1
    }
    /// The row of an outbound, or of the network's other once `limit`
    /// outbounds have rows. A new row's name comes from `name`.
    fn get(
        &mut self,
        network: u16,
        outbound: &str,
        transport: Transport,
        limit: usize,
        name: impl FnOnce() -> Arc<str>,
    ) -> &mut R {
        let at = match self.find(network, Some(outbound), transport) {
            Ok(i) => i,
            Err(i) if self.outbounds < limit => {
                self.insert(i, (network, Some(name()), transport), limit);
                i
            }
            Err(_) => match self.find(network, None, Transport::Any) {
                Ok(i) => i,
                Err(i) => {
                    self.insert(i, (network, None, Transport::Any), limit + NETWORKS);
                    i
                }
            },
        };
        &mut self.rows[at].1
    }
    /// Adds `row` to the row of its key, without a limit.
    fn merge(&mut self, network: u16, outbound: Option<Arc<str>>, transport: Transport, row: &R) {
        let at = match self.find(network, outbound.as_deref(), transport) {
            Ok(i) => i,
            Err(i) => {
                self.insert(i, (network, outbound, transport), usize::MAX);
                i
            }
        };
        self.rows[at].1.merge(row);
    }
    /// The name of `outbound`'s row on `network` over `transport`, to
    /// share with a row of the other kind.
    fn name(&self, network: u16, outbound: &str, transport: Transport) -> Option<Arc<str>> {
        let i = self.find(network, Some(outbound), transport).ok()?;
        self.rows[i].0.1.clone()
    }
    pub fn iter(&self) -> impl Iterator<Item = &(RowKey, R)> {
        self.rows.iter()
    }
    pub fn len(&self) -> usize {
        self.rows.len()
    }
    fn encode(&self, strings: &Strings<'_>, w: &mut Writer) {
        w.uint(self.rows.len() as u64);
        for ((network, outbound, transport), row) in &self.rows {
            w.uint(u64::from(*network));
            strings.encode_opt(w, outbound.as_deref());
            w.byte(*transport as u8);
            w.record(|w| row.encode(w));
        }
    }
}

/// The outbound rows of a local hour, or of a local day.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Table {
    /// Hours since 1970-01-01 00:00 local time, or for a day, days.
    pub local: i64,
    /// The UTC offset in effect when the hour started; 0 for a day.
    pub offset_s: i32,
    pub networks: Vec<Arc<str>>,
    pub flows: Rows<FlowRow>,
    pub tests: Rows<TestRow>,
    /// The flows of each origin, on platforms that tell who opened them.
    pub origins: Origins,
    /// The flows to each target through each outbound.
    pub targets: Targets,
    /// Which sites each origin went to.
    pub visits: Visits,
    /// The round trips to each network's router.
    pub routers: Routers,
    /// Flows and tests not counted, on networks beyond the hour's limit:
    /// the hour (or day) is incomplete when there are any.
    pub dropped: u64,
    /// The running hour's limits apply.
    bounded: bool,
}

impl Table {
    pub(super) fn estimated_bytes(&self) -> usize {
        use super::rollups::*;
        self.flows.rows.capacity() * size_of::<(RowKey, FlowRow)>()
            + self.tests.rows.capacity() * size_of::<(RowKey, TestRow)>()
            + self.origins.len() * size_of::<(OriginKey, CountRow)>()
            + self.targets.len() * size_of::<(TargetKey, TargetRow)>()
            + self.visits.len() * size_of::<(VisitKey, VisitRow)>()
            + self.routers.len() * size_of::<(u16, RouterRow)>()
    }

    /// The running hour `local_hour`, collected at `offset_s`.
    pub fn new(local_hour: i64, offset_s: i32) -> Self {
        Table {
            local: local_hour,
            offset_s,
            networks: Vec::new(),
            flows: Rows::default(),
            tests: Rows::default(),
            origins: Origins::default(),
            targets: Targets::default(),
            visits: Visits::default(),
            routers: Routers::default(),
            dropped: 0,
            bounded: true,
        }
    }
    /// A table read back or merged, without limits.
    fn unbounded(local: i64, offset_s: i32) -> Self {
        Table {
            bounded: false,
            ..Table::new(local, offset_s)
        }
    }
    pub fn is_empty(&self) -> bool {
        self.flows.len() == 0
            && self.tests.len() == 0
            && self.origins.len() == 0
            && self.targets.len() == 0
            && self.visits.len() == 0
            && self.routers.len() == 0
            && self.dropped == 0
    }
    /// The index of `network`, added if there is room.
    fn network(&mut self, network: &str) -> Option<u16> {
        if let Some(i) = self.networks.iter().position(|n| **n == *network) {
            return Some(i as u16);
        }
        let most = if self.bounded {
            NETWORKS
        } else {
            usize::from(u16::MAX)
        };
        if self.networks.len() >= most {
            return None;
        }
        self.networks.push(Arc::from(network));
        Some((self.networks.len() - 1) as u16)
    }
    /// Adds a finished flow.
    pub fn add_flow(&mut self, sample: &Sample) {
        let Some(outbound) = &sample.key.outbound else {
            return;
        };
        let Some(network) = self.network(&sample.key.network) else {
            self.dropped += 1;
            return;
        };
        let tests = &self.tests;
        let name = || {
            tests
                .name(network, outbound, Transport::Tcp)
                .unwrap_or_else(|| outbound.clone())
        };
        self.flows
            .get(network, outbound, sample.key.transport, FLOW_ROWS, name)
            .add(sample);
    }
    /// Adds a finished flow to its origin's row; for platforms that tell
    /// who opened flows. A flow on a network beyond the hour's limit
    /// counts in [`Table::add_flow`] only.
    pub fn add_origin(&mut self, sample: &Sample) {
        let Some(origin) = &sample.origin else {
            return;
        };
        if let Some(network) = self.network(&sample.key.network) {
            self.origins.add(network, origin, sample);
        }
    }
    /// Adds a finished flow to the row of its target and outbound, at most
    /// `limit` targets kept. A flow on a network beyond the hour's limit
    /// counts in [`Table::add_flow`] only.
    pub fn add_target(&mut self, sample: &Sample, limit: usize) {
        let Some(network) = self.network(&sample.key.network) else {
            return;
        };
        // The name the outbound's flow row holds, to share it.
        let outbound = sample.key.outbound.as_ref().map(|o| {
            self.flows
                .name(network, o, sample.key.transport)
                .unwrap_or_else(|| o.clone())
        });
        self.targets.add(
            network,
            sample.target.as_ref(),
            outbound.as_ref(),
            sample,
            limit,
        );
    }
    /// Adds a finished flow of an origin to a site, at most `limit` pairs
    /// kept.
    pub fn add_visit(&mut self, sample: &Sample, limit: usize) {
        let (Some((kind, origin)), Some((FlowTargetKind::Domain, domain))) =
            (&sample.origin, &sample.target)
        else {
            return;
        };
        if let Some(network) = self.network(&sample.key.network) {
            let row = VisitRow {
                flows: 1,
                up: sample.up,
                down: sample.down,
            };
            let key = (network, *kind, origin.clone(), domain.clone());
            self.visits.merge(&key, &row, limit);
        }
    }
    /// Adds what a burst of pings to the router of `network` got back.
    pub fn add_router(&mut self, network: &str, answers: &[f64], unanswered: u32) {
        if let Some(network) = self.network(network) {
            let row = self.routers.row(network);
            for ms in answers {
                row.answers.add_ms(*ms, 1);
            }
            row.unanswered = row.unanswered.saturating_add(unanswered);
        }
    }
    /// Adds a speed test of `outbound` on `network`.
    pub fn add_test(&mut self, network: &str, outbound: &str, test: &Test) {
        let Some(network) = self.network(network) else {
            self.dropped += 1;
            return;
        };
        let flows = &self.flows;
        let name = || {
            [Transport::Tcp, Transport::Udp]
                .into_iter()
                .find_map(|t| flows.name(network, outbound, t))
                .unwrap_or_else(|| Arc::from(outbound))
        };
        self.tests
            .get(network, outbound, Transport::Tcp, TEST_ROWS, name)
            .add(test);
    }
    /// [`Table::encode_body`] alone.
    fn body(&self) -> Vec<u8> {
        let mut w = Writer::default();
        self.encode_body(&mut w);
        w.into_bytes()
    }
    /// A record of [`Table::encode_body`], for `current.bin`.
    pub fn encode(&self, w: &mut Writer) {
        w.record(|w| self.encode_body(w));
    }
    /// The hour or day, the offset, the flows and tests dropped, the
    /// strings (the networks first) and the number of networks, then the
    /// rows of each kind, each row's numbers a record of their own.
    fn encode_body(&self, w: &mut Writer) {
        w.uint(zigzag(self.local));
        w.uint(zigzag(i64::from(self.offset_s)));
        w.uint(self.dropped);
        let mut strings = Strings::default();
        for network in &self.networks {
            strings.add(network);
        }
        let outbounds = (self.flows.iter().map(|(k, _)| k))
            .chain(self.tests.iter().map(|(k, _)| k))
            .filter_map(|(_, o, _)| o.as_deref());
        for outbound in outbounds {
            strings.add(outbound);
        }
        self.origins.strings(&mut strings);
        self.targets.strings(&mut strings);
        self.visits.strings(&mut strings);
        strings.encode(w);
        w.uint(self.networks.len() as u64);
        self.flows.encode(&strings, w);
        self.tests.encode(&strings, w);
        // Where the app rows of earlier builds were: two empty lists.
        w.uint(0);
        w.uint(0);
        self.origins.encode(&strings, w);
        self.targets.encode(&strings, w);
        self.visits.encode(&strings, w);
        self.routers.encode(w);
    }
    /// A table written by [`Table::encode`]; the running hour's limits
    /// apply when `bounded`.
    pub fn decode(r: &mut Reader<'_>, bounded: bool) -> io::Result<Table> {
        Table::decode_body(r.record()?, bounded)
    }
    /// [`Table::decode`] for the body of the record.
    fn decode_body(mut t: Reader<'_>, bounded: bool) -> io::Result<Table> {
        let (local, offset_s) = Table::head(&mut t)?;
        let mut table = Table::unbounded(local, offset_s);
        table.merge_body(&mut t, usize::MAX, 0)?;
        if bounded {
            table.bounded = true;
            table.flows.rows.shrink_to_fit();
            table.tests.rows.shrink_to_fit();
            table.origins.shrink_to_fit();
            table.targets.shrink_to_fit();
            table.visits.shrink_to_fit();
        }
        Ok(table)
    }
    /// The hour or day and the offset a record's body starts with.
    fn head(t: &mut Reader<'_>) -> io::Result<(i64, i32)> {
        let local = unzigzag(t.uint()?);
        let offset_s = i32::try_from(unzigzag(t.uint()?)).map_err(|_| codec::corrupt("offset"))?;
        Ok((local, offset_s))
    }
    /// Adds the rows of the rest of a record's body, after its
    /// [`Table::head`], one at a time, at most `targets` target rows kept
    /// (its rows as seen at `stamp`).
    fn merge_body(&mut self, t: &mut Reader<'_>, targets: usize, stamp: u32) -> io::Result<()> {
        self.dropped = self.dropped.saturating_add(t.uint()?);
        let names = Names::decode(t)?;
        let count = t.uint()?;
        if count > names.len() as u64 {
            return Err(codec::corrupt("networks"));
        }
        let networks = (0..count as usize)
            .map(|i| self.network(names.get(i)))
            .collect::<Option<Vec<u16>>>()
            .ok_or_else(|| codec::corrupt("networks"))?;
        let key = |t: &mut Reader<'_>| -> io::Result<(u16, Option<Arc<str>>, Transport)> {
            let network = networks[t.index(networks.len())?];
            let outbound = names.decode_opt(t)?;
            Ok((network, outbound, Transport::from_u8(t.byte()?)?))
        };
        for _ in 0..t.uint()? {
            let (network, outbound, transport) = key(t)?;
            let row = FlowRow::decode(&mut t.record()?)?;
            self.flows.merge(network, outbound, transport, &row);
        }
        for _ in 0..t.uint()? {
            let (network, outbound, transport) = key(t)?;
            let row = TestRow::decode(&mut t.record()?)?;
            self.tests.merge(network, outbound, transport, &row);
        }
        // Records from before the app rows end here.
        if t.is_empty() {
            return Ok(());
        }
        // The app rows of earlier builds, not kept.
        for _ in 0..2 {
            for _ in 0..t.uint()? {
                key(t)?;
                t.record()?;
            }
        }
        // Records from before the origin and target rows end here.
        if t.is_empty() {
            return Ok(());
        }
        self.origins.decode(t, &names, &networks)?;
        self.targets.decode(t, &names, &networks, targets, stamp)?;
        // Records from before the visits and the routers end here.
        if t.is_empty() {
            return Ok(());
        }
        let visits = TargetLimits {
            hour: targets,
            day: targets,
        }
        .visits()
        .day;
        self.visits.decode(t, &names, &networks, visits)?;
        self.routers.decode(t, &networks)?;
        Ok(())
    }
}

/// Days since 1970-01-01 of a civil date.
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = i64::from((m + 9) % 12);
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `YYYY-MM-DD` of a day since 1970-01-01.
pub(crate) fn date(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// The day of a `YYYY-MM-DD` date, when it is one.
fn parse_date(s: &str) -> Option<i64> {
    let mut parts = s.splitn(3, '-');
    let y = parts.next()?.parse().ok()?;
    let m = parts.next()?.parse().ok()?;
    let d = parts.next()?.parse().ok()?;
    let days = days_from_civil(y, m, d);
    (date(days) == s).then_some(days)
}

fn hours_file(dir: &Path, utc_day: i64) -> PathBuf {
    dir.join(format!("hours-{}.bin", date(utc_day)))
}

fn day_file(dir: &Path, local_day: i64) -> PathBuf {
    dir.join(format!("day-{}.bin", date(local_day)))
}

pub(crate) const RENAMES_FILE: &str = "renames.bin";

/// The days with a file of `prefix` (`hours-` or `day-`), oldest first.
pub(crate) fn days(dir: &Path, prefix: &str) -> Vec<i64> {
    let mut days: Vec<i64> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name();
            parse_date(name.to_str()?.strip_prefix(prefix)?.strip_suffix(".bin")?)
        })
        .collect();
    days.sort_unstable();
    days
}

/// The UTC day an hour started in.
pub(crate) fn utc_day(table: &Table) -> i64 {
    (table.local * 3600 - i64::from(table.offset_s)).div_euclid(86_400)
}

/// The local day of `now_ms` at `offset_s`.
pub(crate) fn local_day(now_ms: u64, offset_s: i32) -> i64 {
    ((now_ms / 1000) as i64 + i64::from(offset_s)).div_euclid(86_400)
}

/// Reads an unsigned LEB128 number; none at the end of the input.
fn read_uint(r: &mut impl Read) -> io::Result<Option<u64>> {
    let mut v = 0u64;
    for i in 0..10 {
        let mut b = [0u8];
        if r.read(&mut b)? == 0 {
            return if i == 0 {
                Ok(None)
            } else {
                Err(io::ErrorKind::UnexpectedEof.into())
            };
        }
        v |= u64::from(b[0] & 0x7f) << (7 * i);
        if b[0] & 0x80 == 0 {
            return Ok(Some(v));
        }
    }
    Err(codec::corrupt("number"))
}

fn check_header(file: &mut impl Read, magic: &[u8; 4]) -> io::Result<()> {
    let mut head = [0u8; 5];
    file.read_exact(&mut head)?;
    codec::header(&head, magic, VERSION).map(|_| ())
}

/// Writes `body` as a compressed record.
fn packed(w: &mut Writer, plain: Vec<u8>) {
    let packed = miniz_oxide::deflate::compress_to_vec(&plain, LEVEL);
    drop(plain);
    w.uint(packed.len() as u64);
    w.raw(&packed);
}

/// Calls `visit` with each record of the file at `path`, written by
/// [`packed`], reading and decompressing one at a time. Nothing for a
/// missing file.
pub(crate) fn each_record(
    path: &Path,
    magic: &[u8; 4],
    visit: &mut dyn FnMut(Reader<'_>) -> io::Result<()>,
) -> io::Result<()> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let mut r = BufReader::new(file);
    check_header(&mut r, magic)?;
    let mut body = Vec::new();
    while let Some(n) = read_uint(&mut r)? {
        if n > MAX_RECORD as u64 {
            return Err(codec::corrupt("record length"));
        }
        body.resize(n as usize, 0);
        r.read_exact(&mut body)?;
        let plain = miniz_oxide::inflate::decompress_to_vec_with_limit(&body, MAX_RECORD)
            .map_err(|_| codec::corrupt("compressed record"))?;
        visit(Reader::new(&plain))?;
    }
    Ok(())
}

/// Where the last complete record of `file` ends, reading only lengths;
/// an error for a file of another format.
fn complete_end(file: &mut File, magic: &[u8; 4]) -> io::Result<u64> {
    let len = file.metadata()?.len();
    file.seek(SeekFrom::Start(0))?;
    let mut r = BufReader::new(file);
    check_header(&mut r, magic)?;
    let mut end = 5u64;
    loop {
        let n = match read_uint(&mut r) {
            Ok(Some(n)) => n,
            Ok(None) | Err(_) => return Ok(end),
        };
        let next = r.stream_position()?.saturating_add(n);
        if next > len {
            return Ok(end);
        }
        r.seek_relative(n as i64)?;
        end = next;
    }
}

/// Appends `table` to the file of the UTC day it started in. A record a
/// crash cut short at the end goes first; a file of another format is
/// replaced, and returned as the problem.
pub(crate) fn append(dir: &Path, table: &Table) -> io::Result<Option<io::Error>> {
    let path = hours_file(dir, utc_day(table));
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)?;
    let mut problem = None;
    let end = if file.metadata()?.len() == 0 {
        0
    } else {
        match complete_end(&mut file, HOURS_MAGIC) {
            Ok(end) => end,
            Err(e) => {
                problem = Some(io::Error::new(e.kind(), format!("{}: {e}", path.display())));
                0
            }
        }
    };
    file.set_len(end)?;
    file.seek(SeekFrom::Start(end))?;
    let mut w = Writer::default();
    if end == 0 {
        codec::write_header(&mut w, HOURS_MAGIC, VERSION);
    }
    packed(&mut w, table.body());
    file.write_all(&w.into_bytes())?;
    Ok(problem)
}

/// The hours saved in the file of `utc_day`, read one at a time.
pub(crate) fn read_hours(
    dir: &Path,
    utc_day: i64,
    visit: &mut dyn FnMut(Table) -> io::Result<()>,
) -> io::Result<()> {
    each_record(&hours_file(dir, utc_day), HOURS_MAGIC, &mut |r| {
        visit(Table::decode_body(r, false)?)
    })
}

/// The rows of `local_day`; none without a file.
pub(crate) fn read_day(dir: &Path, local_day: i64) -> io::Result<Option<Table>> {
    let mut day = None;
    each_record(&day_file(dir, local_day), DAYS_MAGIC, &mut |r| {
        day = Some(Table::decode_body(r, false)?);
        Ok(())
    })?;
    Ok(day)
}

/// Writes `day`, dropping it before compressing.
fn write_day(dir: &Path, day: Table) -> io::Result<()> {
    let path = day_file(dir, day.local);
    let plain = day.body();
    drop(day);
    let mut w = Writer::default();
    codec::write_header(&mut w, DAYS_MAGIC, VERSION);
    packed(&mut w, plain);
    crate::state::write_atomic(&path, &w.into_bytes())
}

fn located(path: &Path, e: io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("{}: {e}", path.display()))
}

/// Merges the hour files older than [`HOUR_DAYS`] into the files of their
/// local days, each day keeping at most `limits.day` target rows, and
/// removes day files older than [`DAY_DAYS`] and files dated more than a
/// day ahead (from a clock that went back). Unreadable files are removed
/// and go into `problems`.
pub(crate) fn compact(
    dir: &Path,
    now_ms: u64,
    offset_s: i32,
    limits: TargetLimits,
    problems: &mut Vec<io::Error>,
) -> io::Result<()> {
    let today = (now_ms / DAY_MS) as i64;
    let mut result = Ok(());
    for utc_day in days(dir, "hours-") {
        let path = hours_file(dir, utc_day);
        if utc_day > today + 1 {
            let _ = std::fs::remove_file(&path);
        } else if utc_day < today - HOUR_DAYS {
            if let Err(e) = compact_hours(dir, utc_day, limits.day, problems) {
                result = result.and(Err(e));
            }
            let _ = std::fs::remove_file(&path);
        }
    }
    let today = local_day(now_ms, offset_s);
    for local_day in days(dir, "day-") {
        if local_day < today - DAY_DAYS || local_day > today + 1 {
            let _ = std::fs::remove_file(day_file(dir, local_day));
        }
    }
    result
}

/// Merges the hours of the file of `utc_day` into the files of their
/// local days, a record at a time and a local day at a time (the hours
/// are in order unless the clock went back, which only costs another
/// write); the caller removes the file. A day starts from what its file
/// has, then takes the hours in order, keeping at most `targets` target
/// rows. Of an unreadable file, the hours before the damage count.
/// Merging is not repeated after a failed write, so a day may miss the
/// hours of a file but never counts them twice.
fn compact_hours(
    dir: &Path,
    utc_day: i64,
    targets: usize,
    problems: &mut Vec<io::Error>,
) -> io::Result<()> {
    let mut day: Option<Table> = None;
    let mut result = Ok(());
    let mut stamp = 0u32;
    let path = hours_file(dir, utc_day);
    let read = each_record(&path, HOURS_MAGIC, &mut |mut r| {
        let (local_hour, _) = Table::head(&mut r)?;
        let local_day = local_hour.div_euclid(24);
        if let Some(done) = day.take_if(|d| d.local != local_day) {
            result = std::mem::replace(&mut result, Ok(())).and(write_day(dir, done));
        }
        stamp = stamp.saturating_add(1);
        match &mut day {
            Some(day) => day,
            None => day.insert(open_day(dir, local_day, targets, problems)),
        }
        .merge_body(&mut r, targets, stamp)
    });
    if let Err(e) = read {
        problems.push(located(&path, e));
    }
    if let Some(done) = day {
        result = result.and(write_day(dir, done));
    }
    result
}

/// What the file of `local_day` has, to add hours to; what cannot be read
/// of it goes into `problems`.
fn open_day(dir: &Path, local_day: i64, targets: usize, problems: &mut Vec<io::Error>) -> Table {
    let mut day = Table::unbounded(local_day, 0);
    let path = day_file(dir, local_day);
    let read = each_record(&path, DAYS_MAGIC, &mut |mut r| {
        Table::head(&mut r)?;
        day.merge_body(&mut r, targets, 0)
    });
    if let Err(e) = read {
        problems.push(located(&path, e));
    }
    day
}

/// A node of a subscription renamed by an update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Rename {
    pub at_ms: u64,
    pub old: Arc<str>,
    /// Empty when the old identity disappeared, even if its tag was reused.
    pub new: Arc<str>,
}

/// The renames of the last [`DAY_DAYS`], oldest first.
#[derive(Debug, Default)]
pub(crate) struct Renames {
    pub list: Vec<Rename>,
    /// Renames dropped beyond [`RENAMES`], always the oldest: when there
    /// are any, renames up to the first kept one may be missing, and rows
    /// recorded before it are incomplete to follow. Cleared once renames
    /// expire, since the dropped ones expired before them.
    pub dropped: u64,
}

impl Renames {
    /// `renames.bin`; none without the file.
    pub fn read(dir: &Path) -> io::Result<Renames> {
        let mut renames = Renames::default();
        each_record(&dir.join(RENAMES_FILE), RENAMES_MAGIC, &mut |mut r| {
            renames.dropped = r.uint()?;
            let names = Names::decode(&mut r)?;
            for _ in 0..r.uint()? {
                renames.list.push(Rename {
                    at_ms: r.uint()?,
                    old: names.decode_str(&mut r)?,
                    new: names.decode_str(&mut r)?,
                });
            }
            Ok(())
        })?;
        Ok(renames)
    }
    /// Adds pending renames to the saved list, applying the same limit
    /// to in-memory queries and to the file. A failed write may already
    /// have evicted part of the pending list. Returns new evictions.
    pub(super) fn extend(&mut self, new: &Renames, now_ms: u64) -> usize {
        let oldest = now_ms.saturating_sub((DAY_DAYS as u64 + 1) * DAY_MS);
        let before = self.list.len();
        self.list.retain(|r| r.at_ms >= oldest);
        if self.list.len() < before {
            self.dropped = 0;
        }
        if new.list.iter().all(|r| r.at_ms >= oldest) {
            self.dropped = self.dropped.saturating_add(new.dropped);
        }
        self.list
            .extend(new.list.iter().filter(|r| r.at_ms >= oldest).cloned());
        self.list.sort_by_key(|r| r.at_ms);
        let drop = self.list.len().saturating_sub(RENAMES);
        self.list.drain(..drop);
        self.dropped = self.dropped.saturating_add(drop as u64);
        drop
    }

    #[cfg(test)]
    pub fn save(dir: &Path, new: &[Rename], now_ms: u64) -> io::Result<Option<io::Error>> {
        Self {
            list: new.to_vec(),
            dropped: 0,
        }
        .save_pending(dir, now_ms)
    }

    /// Save pending changes. A malformed file is replaced and reported.
    /// A transient read error must leave the existing file untouched.
    pub(super) fn save_pending(&self, dir: &Path, now_ms: u64) -> io::Result<Option<io::Error>> {
        let path = dir.join(RENAMES_FILE);
        let (mut saved, problem) = match Renames::read(dir) {
            Ok(renames) => (renames, None),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
                ) =>
            {
                (Renames::default(), Some(located(&path, e)))
            }
            Err(e) => return Err(e),
        };
        saved.extend(self, now_ms);
        let Renames {
            list: renames,
            dropped,
        } = saved;
        let mut w = Writer::default();
        codec::write_header(&mut w, RENAMES_MAGIC, VERSION);
        let mut body = Writer::default();
        {
            let w = &mut body;
            w.uint(dropped);
            let mut strings = Strings::default();
            for r in &renames {
                strings.add(&r.old);
                strings.add(&r.new);
            }
            strings.encode(w);
            w.uint(renames.len() as u64);
            for r in &renames {
                w.uint(r.at_ms);
                strings.encode_str(w, &r.old);
                strings.encode_str(w, &r.new);
            }
        }
        packed(&mut w, body.into_bytes());
        crate::state::write_atomic(&path, &w.into_bytes())?;
        Ok(problem)
    }
    /// The name the outbound recorded as `name` at `at_ms` has now,
    /// following the renames since then in order; the renames of one
    /// update (one moment) apply together, so two nodes that swapped
    /// names each keep their own rows.
    pub fn current<'a>(&'a self, name: &'a str, at_ms: u64) -> Option<&'a str> {
        let mut name = name;
        let start = self.list.partition_point(|r| r.at_ms < at_ms);
        let mut renames = &self.list[start..];
        while let Some(first) = renames.first() {
            let n = renames
                .iter()
                .take_while(|r| r.at_ms == first.at_ms)
                .count();
            if let Some(r) = renames[..n].iter().find(|r| *r.old == *name) {
                if r.new.is_empty() {
                    // The bucket straddling a replacement may contain both
                    // endpoints. Never blame the new node for either.
                    return None;
                }
                name = &r.new;
            }
            renames = &renames[n..];
        }
        Some(name)
    }
}

/// Tables at full load, for the memory tests
/// (`tests/insight_layers_memory.rs`) and the disk test.
pub(crate) mod load {
    use super::*;
    use crate::insight::{
        Family, Key, STAGES, Subject,
        hist::{BUCKETS, lower_ms},
        transfer::{Delta, Direction, DirectionDelta},
    };

    /// A name of 30 bytes, like `🇭🇰 Hong Kong 01` or a network
    /// identifier.
    pub fn name(what: &str, i: usize) -> String {
        format!("{what}{i:0>width$}", width = 30 - what.len())
    }

    /// A value in bucket `i`.
    fn in_bucket(i: usize) -> f64 {
        lower_ms(i) * 1.1
    }

    /// A finished flow through `outbound` with `values` in each stage.
    pub fn sample(network: &str, outbound: &str, transport: Transport, ms: f64) -> Sample {
        let mut values = [Some(ms); STAGES];
        values[0] = None;
        Sample {
            key: Key {
                network: Arc::from(network),
                subject: Subject::NoDomain,
                outbound: Some(Arc::from(outbound)),
                family: Family::V4,
                transport,
            },
            group: None,
            values,
            failed: None,
            up: 20_000,
            down: 3_000_000,
            origin: None,
            target: None,
            direct: false,
            kernel: false,
            processing_ms: None,
        }
    }

    /// The transfer of an outbound over an hour: typical, its speeds over
    /// 10 buckets down and 5 up and its queueing delays over 6; or the
    /// largest, every bucket a second of bulk transfer can reach.
    pub fn transfer(largest: bool) -> OutboundTransfer {
        let (down, up, queue) = if largest {
            (BUCKETS, BUCKETS, BUCKETS)
        } else {
            (10, 5, 6)
        };
        let mut t = OutboundTransfer::default();
        for (dir, buckets, from) in [(Direction::Down, down, 20), (Direction::Up, up, 15)] {
            let from = if largest { 0 } else { from };
            for i in from..from + buckets {
                let bps = in_bucket(i) * 100_000.0;
                t.add_second(dir, (bps / 8.0) as u64, 1000, 2);
            }
        }
        for i in 0..queue {
            t.add_flow(&Delta {
                down: DirectionDelta {
                    bulk_ms: 1000,
                    stalls: 1,
                    stall_ms: 1500,
                    ..DirectionDelta::default()
                },
                queue_ms: Some(in_bucket(if largest { i } else { 8 + i })),
                ..Delta::default()
            });
        }
        t
    }

    /// The running hour at its limits: [`FLOW_ROWS`] outbounds over three
    /// networks, each with flows in 10 buckets of every stage and a
    /// transfer (typical or the largest), and [`TEST_ROWS`] tested
    /// outbounds with latencies in 8 buckets; the shape's limit of target
    /// rows, 30-byte sites through the outbounds with each time in 6
    /// buckets, each hour other sites, and one more each network (in the
    /// other rows); the routers' round trips in 4; with `desktop`, the
    /// desktop's limit of targets, [`ORIGIN_ROWS`] apps with 42-character
    /// bundle identifiers and one more (in the other row), the system's
    /// unknown process and the kernel's purposes on each network, and the
    /// limit of visits, the apps at those sites.
    pub fn full_hour(local_hour: i64, offset_s: i32, largest: bool, desktop: bool) -> Table {
        use super::super::rollups::{ORIGIN_ROWS, TargetLimits};
        use rivulet_control::types::{FlowOriginKind, FlowTargetKind};
        let mut table = Table::new(local_hour, offset_s);
        let networks: Vec<String> = (0..3).map(|i| name("network", i)).collect();
        for i in 0..FLOW_ROWS {
            let network = &networks[i % 3];
            let outbound = name("node", i);
            for k in 0..10 {
                table.add_flow(&sample(
                    network,
                    &outbound,
                    Transport::Tcp,
                    in_bucket(14 + k),
                ));
            }
        }
        for (_, row) in &mut table.flows.rows {
            row.transfer = Some(Box::new(transfer(largest)));
        }
        for i in 0..TEST_ROWS {
            for k in 0..8 {
                let test = Test {
                    failed: None,
                    latency_ms: Some(in_bucket(16 + k)),
                };
                table.add_test(&networks[i % 3], &name("node", i), &test);
            }
        }
        let limits = if desktop {
            TargetLimits::DESKTOP
        } else {
            TargetLimits::PHONE
        };
        let first = usize::try_from(local_hour.rem_euclid(1 << 20)).unwrap() * limits.hour;
        for i in 0..limits.hour + 3 {
            let mut s = sample(
                &networks[i % 3],
                &name("node", i % FLOW_ROWS),
                Transport::Tcp,
                0.0,
            );
            s.target = Some((FlowTargetKind::Domain, Arc::from(name("site", first + i))));
            for k in 0..6 {
                s.values[4] = Some(in_bucket(14 + k));
                s.values[5] = Some(in_bucket(18 + k));
                s.processing_ms = Some(in_bucket(12 + k));
                table.add_target(&s, limits.hour);
            }
            if desktop && i <= limits.visits().hour {
                let app = format!("com.example.{}", name("app", i % ORIGIN_ROWS));
                s.origin = Some((FlowOriginKind::App, Arc::from(app)));
                table.add_visit(&s, limits.visits().hour);
            }
        }
        for network in &networks {
            let answers: Vec<f64> = (0..4).map(|k| in_bucket(6 + k)).collect();
            table.add_router(network, &answers, 1);
        }
        if desktop {
            let mut origin = |network: &String, kind, key: String| {
                let mut s = sample(network, "node-0", Transport::Tcp, 20.0);
                s.origin = Some((kind, Arc::from(key)));
                table.add_origin(&s);
            };
            for i in 0..=ORIGIN_ROWS {
                let app = format!("com.example.{}", name("app", i));
                origin(&networks[i % 3], FlowOriginKind::App, app);
            }
            for network in &networks {
                origin(network, FlowOriginKind::System, "unknown".into());
                for purpose in [
                    "endpoints",
                    "icons",
                    "subscriptions",
                    "rule_sets",
                    "dns",
                    "nodes",
                    "diagnostics",
                    "other",
                ] {
                    origin(network, FlowOriginKind::Rivulet, purpose.into());
                }
            }
        }
        table
    }

    /// Two UTC days of full hours of the shape with the largest
    /// transfers, at UTC+8 so that each spans two local days: each hour
    /// appended as the writer does, then both files merged into local
    /// days, the second into the day files the first wrote. `measured`
    /// runs each step.
    pub fn written(dir: &Path, desktop: bool, measured: &mut dyn FnMut(&mut dyn FnMut())) {
        let limits = if desktop {
            super::super::rollups::TargetLimits::DESKTOP
        } else {
            super::super::rollups::TargetLimits::PHONE
        };
        std::fs::create_dir_all(dir).unwrap();
        let offset_s = 8 * 3600;
        let first_day = 20_000;
        for utc_hour in first_day * 24..(first_day + 2) * 24 {
            let table = full_hour(utc_hour + 8, offset_s, true, desktop);
            measured(&mut || {
                append(dir, &table).unwrap();
            });
        }
        let now_ms = ((first_day + 2 + HOUR_DAYS) * 86_400_000) as u64;
        measured(&mut || {
            let mut problems = Vec::new();
            compact(dir, now_ms, offset_s, limits, &mut problems).unwrap();
            assert!(problems.is_empty(), "{problems:?}");
        });
    }
}

#[cfg(test)]
mod tests;
