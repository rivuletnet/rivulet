//! Network insight aggregates.
//!
//! Every flow that ends, failed ones included, is added to an aggregate
//! of its network, registrable domain, leaf outbound, address
//! family and transport: counts, failures by stage, bytes, and a histogram
//! ([`hist`]) per stage of its setup. There are three layers:
//!
//! - **Five-minute intervals** of the last 48 hours. Only the running one
//!   is in memory; when it ends it is saved in the file of its UTC hour,
//!   with at most 50 aggregates per network, the rest merged into the
//!   network's `Other`.
//! - **The reference** ([`reference`]): what is usual for an aggregate.
//!   Each local hour is collected in memory and, once the next local hour
//!   starts, merged into it; older days count less and less. At most 500
//!   aggregates; the one without samples for longest goes first. What is
//!   part of a trouble ([`judge`]) is left out.
//! - **The outbound hour and day layers** ([`hours`]): per network ×
//!   outbound × transport, what real flows and speed tests found in each
//!   local hour, kept 8 days by the hour and 35 by the local day; in the
//!   same records, per network the flows of each origin and of each
//!   target through each outbound ([`rollups`]).
//! - What is still in memory: the running interval and hour, and those
//!   waiting to be written.
//!
//! Adding a flow takes a lock and touches only memory. Intervals and hours
//! change when a flow ends or a query comes after the boundary, not on a
//! timer: a change hands the finished ones to a writer task, which saves them
//! in the state directory and rewrites the file of the running ones, so a
//! crash loses at most five minutes. Queries read the files they need.
//!
//! Local hours follow the time zone in effect when an interval starts:
//! every zone's offset is a multiple of 15 minutes, so local hours start
//! on interval boundaries. A change of time zone, daylight saving time or
//! the clock starts a new local hour at the next interval; skipped hours
//! are not made up.
mod clock;
pub(crate) mod codec;
pub(crate) mod hist;
pub(crate) mod hours;
mod judge;
mod lookups;
use lookups::Lookups;
pub(crate) use lookups::Server;
pub(crate) mod nodes;
pub use judge::clearly_slower;
pub(crate) use judge::{
    Attempt, Class, Destination, EVENTS_BEFORE_MS, SILENT_MS, Sight, Through, VOTES, VOTES_MOBILE,
    WINDOW, What, number,
};
pub use nodes::MIN_SAMPLES as NODE_MIN_SAMPLES;
mod origins;
mod outbounds;
pub(crate) mod problems;
mod query;
pub(crate) use query::{escape_service, service_matches};
mod reference;
mod report;
pub(crate) use report::{OUTBOUNDS_KEEP_MS, SERVICES_KEEP_MS};
pub(crate) mod rollups;
mod store;
mod targets;
pub(crate) mod transfer;
pub(crate) mod usage;

use crate::flows::FlowEntry;
use hist::Hist;
use rivulet_control::types::{FlowTiming, Network, TimingStage, TrafficBytes};
use std::{
    collections::{HashMap, VecDeque},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::Notify;

pub use clock::local_offset_s;
pub(crate) use outbounds::Open;

/// Length of an interval.
pub(crate) const SLOT_MS: u64 = 5 * 60_000;
const HOUR_MS: u64 = 3_600_000;
/// How long intervals are kept.
pub(crate) const KEEP_MS: u64 = 48 * HOUR_MS;
/// Intervals in the window of `insight.services`.
pub(crate) const WINDOW_SLOTS: usize = 3;
/// Aggregates per network in a saved interval.
const SLOT_TOP: usize = 50;
/// Aggregates the running interval holds; the flows of further ones go to
/// their network's `Other` at once.
const SLOT_KEYS: usize = 200;
/// Routes (group and outbound by network and transport) an interval
/// counts; flows of further ones count in the aggregates only.
const SLOT_ROUTES: usize = 64;
/// Aggregates the reference keeps, and the running hour collects.
pub(crate) const REFERENCE_KEYS: usize = 500;
/// Reference counts are sixteenths of a sample.
const SCALE: u32 = 16;
/// A reference needs at least this many samples.
const MIN_SAMPLES: u64 = 20;
/// Directory in the state directory.
pub(crate) const DIR: &str = "insight";

/// The stages of a flow with histograms, in their order.
pub(crate) const STAGES: usize = 6;
/// The stage after them, which a flow has many times: from a request to its
/// answer ([`Tally::answer`]).
pub(crate) const ANSWER: usize = STAGES;

/// The stage durations of a flow's timing, in [`STAGES`] order.
fn stage_values(t: &FlowTiming) -> [Option<f64>; STAGES] {
    [
        t.resolve_ms,
        t.connect_ms,
        t.tls_ms,
        t.node_rtt_ms,
        t.site_ms,
        t.first_download_ms,
    ]
}

pub(crate) const FAILURE_STAGES: [TimingStage; 5] = [
    TimingStage::Resolve,
    TimingStage::Connect,
    TimingStage::Tls,
    TimingStage::Confirm,
    TimingStage::Transfer,
];

/// What a flow went to.
#[derive(
    Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub(crate) enum Subject {
    /// Historical catalog ID, kept verbatim and separate from domain baselines.
    Service(Arc<str>),
    Domain(Arc<str>),
    NoDomain,
    Other,
    /// A DNS server, by tag: only among what is usual.
    Server(Arc<str>),
}

impl Subject {
    fn tag(&self) -> u8 {
        match self {
            Subject::Service(_) => 0,
            Subject::Domain(_) => 1,
            Subject::NoDomain => 2,
            Subject::Other => 3,
            Subject::Server(_) => 4,
        }
    }
    pub fn name(&self) -> Option<&Arc<str>> {
        match self {
            Subject::Service(name) | Subject::Domain(name) | Subject::Server(name) => Some(name),
            Subject::NoDomain | Subject::Other => None,
        }
    }
}

/// The address family of a flow's destination address.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub(crate) enum Family {
    Unknown = 0,
    V4 = 1,
    V6 = 2,
}

impl Family {
    pub(crate) fn wire(self) -> Option<rivulet_control::types::InsightFamily> {
        use rivulet_control::types::InsightFamily;
        match self {
            Family::Unknown => None,
            Family::V4 => Some(InsightFamily::Ipv4),
            Family::V6 => Some(InsightFamily::Ipv6),
        }
    }

    fn from_u8(v: u8) -> io::Result<Self> {
        match v {
            0 => Ok(Family::Unknown),
            1 => Ok(Family::V4),
            2 => Ok(Family::V6),
            _ => Err(codec::corrupt("family")),
        }
    }
    fn of(ip: std::net::IpAddr) -> Self {
        match ip.to_canonical() {
            std::net::IpAddr::V4(_) => Family::V4,
            std::net::IpAddr::V6(_) => Family::V6,
        }
    }
}

/// TCP or UDP; `Any` only for `Other`.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub(crate) enum Transport {
    Any = 0,
    Tcp = 1,
    Udp = 2,
}

impl Transport {
    fn of(network: Network) -> Option<Self> {
        match network {
            Network::Tcp => Some(Transport::Tcp),
            Network::Udp => Some(Transport::Udp),
            Network::Icmp | Network::Ip => None,
        }
    }
    fn from_u8(v: u8) -> io::Result<Self> {
        match v {
            0 => Ok(Transport::Any),
            1 => Ok(Transport::Tcp),
            2 => Ok(Transport::Udp),
            _ => Err(codec::corrupt("transport")),
        }
    }
}

/// What an aggregate is kept for.
#[derive(
    Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub(crate) struct Key {
    pub network: Arc<str>,
    pub subject: Subject,
    /// None for `Other` or a flow whose named node was replaced.
    pub outbound: Option<Arc<str>>,
    pub family: Family,
    pub transport: Transport,
}

impl Key {
    /// What `entry` is an example of when it goes through `outbound`; the
    /// network is empty while it is not known. None for one the kernel made
    /// itself or that is neither TCP nor UDP.
    pub(crate) fn of(entry: &FlowEntry, outbound: &str) -> Option<Key> {
        let transport = Transport::of(entry.network).filter(|_| !entry.by_kernel())?;
        let network = entry.network_arc().map_or("", |network| network.as_str());
        let (network, outbound) = (Arc::from(network), Arc::from(outbound));
        Some(Key::along(entry, network, outbound, transport))
    }
    fn along(
        entry: &FlowEntry,
        network: Arc<str>,
        outbound: Arc<str>,
        transport: Transport,
    ) -> Key {
        Key {
            network,
            subject: entry
                .domain()
                .and_then(crate::flows::registrable)
                .map_or(Subject::NoDomain, |name| Subject::Domain(Arc::from(name))),
            outbound: Some(outbound),
            family: match entry.destination.parse::<std::net::SocketAddr>() {
                Ok(addr) => Family::of(addr.ip()),
                Err(_) => entry.timing.destination_family().unwrap_or(Family::Unknown),
            },
            transport,
        }
    }
    /// The network's aggregate of everything beyond the kept ones.
    fn other(network: &Arc<str>) -> Self {
        Key {
            network: network.clone(),
            subject: Subject::Other,
            outbound: None,
            family: Family::Unknown,
            transport: Transport::Any,
        }
    }
}

/// A histogram per stage.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Stages([Hist; STAGES]);

impl Stages {
    fn add(&mut self, values: &[Option<f64>; STAGES]) {
        for (hist, value) in self.0.iter_mut().zip(values) {
            if let Some(ms) = value {
                hist.add_ms(*ms, 1);
            }
        }
    }
    /// Adds `other`, its counts multiplied by `scale`.
    pub fn merge(&mut self, other: &Stages, scale: u32) {
        for (mine, hist) in self.0.iter_mut().zip(&other.0) {
            mine.merge(hist, scale);
        }
    }
    /// Multiplies every count by 0.8.
    pub fn decay(&mut self) {
        for hist in &mut self.0 {
            hist.decay();
        }
    }
    /// The histogram of a stage with samples.
    pub fn get(&self, stage: usize) -> Option<&Hist> {
        Some(&self.0[stage]).filter(|h| !h.is_empty())
    }
    /// A byte with a bit per stage with samples, then their histograms.
    pub fn encode(&self, w: &mut codec::Writer) {
        let mut present = 0u8;
        for (i, hist) in self.0.iter().enumerate() {
            if !hist.is_empty() {
                present |= 1 << i;
            }
        }
        w.byte(present);
        for hist in self.0.iter().filter(|h| !h.is_empty()) {
            hist.encode(w);
        }
    }
    pub fn decode(r: &mut codec::Reader<'_>) -> io::Result<Self> {
        let present = r.byte()?;
        if present >> STAGES != 0 {
            return Err(codec::corrupt("stages"));
        }
        let mut stages = Stages::default();
        for (i, hist) in stages.0.iter_mut().enumerate() {
            if present & (1 << i) != 0 {
                *hist = Hist::decode(r)?;
            }
        }
        Ok(stages)
    }
}

/// An aggregate of an interval.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Stats {
    pub flows: u64,
    /// By [`FAILURE_STAGES`].
    pub failures: [u64; 5],
    pub up: u64,
    pub down: u64,
    pub stages: Stages,
}

impl Stats {
    fn add(&mut self, sample: &Sample) {
        self.flows += 1;
        self.up = self.up.saturating_add(sample.up);
        self.down = self.down.saturating_add(sample.down);
        if let Some(failed) = sample.failed {
            self.failures[failed as usize] += 1;
        }
        self.stages.add(&sample.values);
    }
    pub fn merge(&mut self, other: &Stats) {
        self.flows += other.flows;
        for (a, b) in self.failures.iter_mut().zip(other.failures) {
            *a += b;
        }
        self.up = self.up.saturating_add(other.up);
        self.down = self.down.saturating_add(other.down);
        self.stages.merge(&other.stages, 1);
    }
    pub fn failed(&self) -> u64 {
        self.failures.iter().sum()
    }
    fn encode(&self, w: &mut codec::Writer) {
        w.uint(self.flows);
        for f in self.failures {
            w.uint(f);
        }
        w.uint(self.up);
        w.uint(self.down);
        self.stages.encode(w);
    }
    fn decode(r: &mut codec::Reader<'_>) -> io::Result<Self> {
        let flows = r.uint()?;
        let mut failures = [0; 5];
        for f in &mut failures {
            *f = r.uint()?;
        }
        Ok(Stats {
            flows,
            failures,
            up: r.uint()?,
            down: r.uint()?,
            stages: Stages::decode(r)?,
        })
    }
}

/// What is usual for an aggregate. Counts are whole samples in the running
/// hour and sixteenths of a sample in the reference.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Tally {
    /// Flows, or questions to a DNS server.
    pub flows: u64,
    /// By [`FAILURE_STAGES`].
    pub failures: [u64; 5],
    pub stages: Stages,
    /// From a request to its answer.
    pub answer: Hist,
    /// Segments of TCP, and those of them lost or out of order.
    pub segments: u64,
    pub lost: u64,
}

impl Tally {
    fn add(&mut self, sample: &Sample) {
        self.flows += 1;
        if let Some(failed) = sample.failed {
            self.failures[failed as usize] += 1;
        }
        self.stages.add(&sample.values);
    }
    fn counts(&mut self) -> impl Iterator<Item = &mut u64> {
        [&mut self.flows, &mut self.segments, &mut self.lost]
            .into_iter()
            .chain(&mut self.failures)
    }
    /// Adds `other`, its counts multiplied by `scale`.
    pub fn merge(&mut self, other: &Tally, scale: u32) {
        let mut added = other.clone();
        for (a, b) in self.counts().zip(added.counts()) {
            *a = a.saturating_add(b.saturating_mul(u64::from(scale)));
        }
        self.stages.merge(&other.stages, scale);
        self.answer.merge(&other.answer, scale);
    }
    /// Multiplies every count by 0.8, rounded down like the histograms.
    pub fn decay(&mut self) {
        for count in self.counts() {
            *count = *count * 4 / 5;
        }
        self.stages.decay();
        self.answer.decay();
    }
    pub fn failed(&self) -> u64 {
        self.failures.iter().sum()
    }
    /// Enough flows to say how often they fail.
    pub fn enough(&self) -> bool {
        self.flows >= MIN_SAMPLES * u64::from(SCALE)
    }
    pub fn encode(&self, w: &mut codec::Writer) {
        w.uint(self.flows);
        for f in self.failures {
            w.uint(f);
        }
        self.stages.encode(w);
        self.answer.encode(w);
        w.uint(self.segments);
        w.uint(self.lost);
    }
    pub fn decode(r: &mut codec::Reader<'_>) -> io::Result<Self> {
        let flows = r.uint()?;
        let mut failures = [0; 5];
        for f in &mut failures {
            *f = r.uint()?;
        }
        Ok(Tally {
            flows,
            failures,
            stages: Stages::decode(r)?,
            answer: Hist::decode(r)?,
            segments: r.uint()?,
            lost: r.uint()?,
        })
    }
}

/// What a finished flow adds.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Sample {
    pub key: Key,
    /// The group the rule chose, outermost, when it chose a group.
    pub group: Option<Arc<str>>,
    pub values: [Option<f64>; STAGES],
    /// Index into [`FAILURE_STAGES`].
    pub failed: Option<u8>,
    pub up: u64,
    pub down: u64,
    /// Who opened the flow.
    #[serde(default)]
    pub origin: Option<Origin>,
    /// Where it went.
    #[serde(default)]
    pub target: Option<Target>,
    /// It connected directly, without a node: connecting is the stage
    /// that belongs to its target, rather than the node reaching it.
    #[serde(default)]
    pub direct: bool,
    /// The kernel made it itself: it counts among the origins only.
    #[serde(default)]
    pub kernel: bool,
    /// The target working on its answer (`FlowTiming::processing_ms`).
    #[serde(default)]
    pub processing_ms: Option<f64>,
}

/// The flows open now, as samples of what they moved so far, for the
/// queries that count them with the hours (`insight.origins`,
/// `insight.targets`, `insight.apps`).
pub(crate) type OpenFlows<'a> = &'a dyn Fn() -> Vec<Sample>;

/// Build only the groups consumed by this query. In particular, reading
/// origins needs no target histograms, and a list of targets needs no visits.
#[derive(Clone, Copy)]
enum OpenRows {
    Origins,
    Targets,
    Site,
    Totals,
}

/// An origin: its kind and its key (`FlowOrigin`).
pub(crate) type Origin = (rivulet_control::types::FlowOriginKind, Arc<str>);
/// A target: its kind and its key (`FlowTarget`).
pub(crate) type Target = (rivulet_control::types::FlowTargetKind, Arc<str>);

/// Indices into [`Sample::values`]: connecting, a round trip to the node,
/// the node reaching the target, and until the first data from it.
const CONNECTED_STAGE: usize = 1;
const NODE_STAGE: usize = 3;
const SITE_STAGE: usize = 4;
const RESPONSE_STAGE: usize = 5;
/// Index into [`FAILURE_STAGES`] of connecting.
const CONNECT_STAGE: u8 = 1;
/// ... of the node confirming it reached the target.
const CONFIRM_STAGE: u8 = 3;

impl Sample {
    /// What `entry`, which moved `moved`, adds; nothing for a flow without
    /// a network, an outbound or a TCP or UDP transport. One the kernel
    /// made itself is marked [`Sample::kernel`].
    pub fn of(entry: &FlowEntry, moved: TrafficBytes) -> Option<Sample> {
        let (
            Route {
                network,
                group,
                outbound,
                transport,
            },
            kernel,
        ) = Route::any(entry)?;
        let timing = entry.timing.stages();
        Some(Sample {
            group,
            key: Key::along(entry, network, outbound, transport),
            values: timing.as_deref().map_or([None; STAGES], stage_values),
            processing_ms: timing.as_ref().and_then(|t| t.processing_ms),
            failed: timing
                .and_then(|t| t.failed_stage)
                .and_then(|s| FAILURE_STAGES.iter().position(|f| *f == s))
                .map(|i| i as u8),
            up: moved.uploaded_bytes,
            down: moved.downloaded_bytes,
            origin: Some({
                let o = entry.origin();
                (o.kind, Arc::from(o.key))
            }),
            target: Some({
                let t = entry.target();
                (t.kind, Arc::from(t.key))
            }),
            direct: entry.timing.direct(),
            kernel,
        })
    }
    /// From admission to the first data from the target.
    pub fn response_ms(&self) -> Option<f64> {
        self.values[RESPONSE_STAGE]
    }
    /// The time of the stage that belongs to the target: connecting to it
    /// directly, or the node reaching it.
    pub fn target_ms(&self) -> Option<f64> {
        self.values[if self.direct {
            CONNECTED_STAGE
        } else {
            SITE_STAGE
        }]
    }
    /// It failed where the site may be to blame rather than the way to it.
    pub fn site_failed(&self) -> bool {
        self.failed
            .is_some_and(|stage| self.direct || stage >= CONFIRM_STAGE)
    }
    /// It failed in the stage that belongs to the target.
    pub fn target_failed(&self) -> bool {
        self.failed
            == Some(if self.direct {
                CONNECT_STAGE
            } else {
                CONFIRM_STAGE
            })
    }
}

/// Which way a flow went: its network, the group the rule chose, the
/// outbound it resolved to and its transport.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct Route {
    pub network: Arc<str>,
    pub group: Option<Arc<str>>,
    pub outbound: Arc<str>,
    pub transport: Transport,
}

impl Route {
    /// The route of `entry`; none for a flow without a network, an
    /// outbound or a TCP or UDP transport, or one the kernel made itself.
    pub fn of(entry: &FlowEntry) -> Option<Route> {
        Route::any(entry).and_then(|(route, kernel)| (!kernel).then_some(route))
    }
    /// The route of `entry`, and whether the kernel made it itself; none
    /// for a flow without a network, an outbound or a TCP or UDP
    /// transport.
    fn any(entry: &FlowEntry) -> Option<(Route, bool)> {
        let transport = Transport::of(entry.network)?;
        let network = entry.network_arc()?;
        let route = entry.route();
        let kernel = route.summary.kernel.is_some();
        let outbound: Arc<str> = match route.chain.last() {
            Some(leaf) => Arc::from(leaf.as_str()),
            None if !route.summary.outbound.is_empty() => {
                Arc::from(route.summary.outbound.as_str())
            }
            None => return None,
        };
        let group = match &route.chain[..] {
            [first, _, ..] => Some(Arc::from(first.as_str())),
            _ => None,
        };
        Some((
            Route {
                network: Arc::from(network.as_str()),
                group,
                outbound,
                transport,
            },
            kernel,
        ))
    }
}

/// Route counters survive the independent limit on saved service keys.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Carried {
    pub flows: u64,
    pub failed: u64,
    pub up: u64,
    pub down: u64,
}

impl Carried {
    pub fn add(&mut self, sample: &Sample) {
        self.flows += 1;
        self.failed += u64::from(sample.failed.is_some());
        self.up = self.up.saturating_add(sample.up);
        self.down = self.down.saturating_add(sample.down);
    }
    pub fn merge(&mut self, other: &Carried) {
        self.flows += other.flows;
        self.failed += other.failed;
        self.up = self.up.saturating_add(other.up);
        self.down = self.down.saturating_add(other.down);
    }
}

/// An interval.
#[derive(Debug, Default)]
pub(crate) struct Slot {
    pub start_ms: u64,
    pub entries: HashMap<Key, Stats>,
    /// The flows of each route in the live window, including restored slots.
    pub routes: HashMap<Route, Carried>,
    /// What the DNS servers answered.
    pub lookups: Lookups,
}

impl Slot {
    fn new(start_ms: u64) -> Self {
        Slot {
            start_ms,
            ..Slot::default()
        }
    }
    fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.lookups.is_empty()
    }
    fn add(&mut self, sample: &Sample) {
        let route = Route {
            network: sample.key.network.clone(),
            group: sample.group.clone(),
            outbound: sample.key.outbound.clone().unwrap_or_else(|| Arc::from("")),
            transport: sample.key.transport,
        };
        if self.routes.len() < SLOT_ROUTES || self.routes.contains_key(&route) {
            self.routes.entry(route).or_default().add(sample);
        }
        let key = if self.entries.len() < SLOT_KEYS || self.entries.contains_key(&sample.key) {
            sample.key.clone()
        } else {
            Key::other(&sample.key.network)
        };
        self.entries.entry(key).or_default().add(sample);
    }
}

/// A local hour collected for the reference.
#[derive(Debug)]
pub(crate) struct Hour {
    /// Hours since 1970-01-01 00:00 local time.
    pub local_hour: i64,
    /// When it last had a sample (Unix milliseconds).
    pub last_ms: u64,
    pub entries: HashMap<Key, Tally>,
}

impl Hour {
    fn new(local_hour: i64) -> Self {
        Hour {
            local_hour,
            last_ms: 0,
            entries: HashMap::new(),
        }
    }
    /// What it has of `key`, which showed something at `now_ms`; none when
    /// it has too many aggregates already.
    fn tally(&mut self, key: &Key, now_ms: u64) -> Option<&mut Tally> {
        self.last_ms = self.last_ms.max(now_ms);
        tally_of(&mut self.entries, key)
    }
}

fn tally_of<'a>(entries: &'a mut HashMap<Key, Tally>, key: &Key) -> Option<&'a mut Tally> {
    if !entries.contains_key(key) {
        if entries.len() >= REFERENCE_KEYS {
            return None;
        }
        entries.insert(key.clone(), Tally::default());
    }
    entries.get_mut(key)
}

/// What was seen lately, in two parts, the earlier one first. It counts as
/// usual once it is [`SETTLES_MS`] old, unless a trouble turned out to have
/// begun with it: an application that tries ten times a second would else
/// make failing usual before anyone noticed.
#[derive(Debug, Default)]
struct Fresh {
    /// When the later part began.
    since_ms: u64,
    last_ms: [u64; 2],
    entries: [HashMap<Key, Tally>; 2],
}

/// Longer than a trouble takes to be noticed while there is much to see.
const SETTLES_MS: u64 = 30_000;

impl Fresh {
    fn tally(&mut self, key: &Key, now_ms: u64) -> Option<&mut Tally> {
        self.last_ms[1] = self.last_ms[1].max(now_ms);
        tally_of(&mut self.entries[1], key)
    }
    /// Moves into `hour` what is old enough at `now_ms`.
    fn settle(&mut self, hour: &mut Hour, now_ms: u64) {
        // A clock set back must not keep it waiting.
        while now_ms.abs_diff(self.since_ms) >= SETTLES_MS {
            if self.entries.iter().all(HashMap::is_empty) {
                self.since_ms = now_ms;
                return;
            }
            for (key, seen) in std::mem::take(&mut self.entries[0]) {
                if let Some(tally) = hour.tally(&key, self.last_ms[0]) {
                    tally.merge(&seen, 1);
                }
            }
            self.entries.swap(0, 1);
            self.last_ms = [self.last_ms[1], 0];
            self.since_ms = self.since_ms.saturating_add(SETTLES_MS).min(now_ms);
        }
    }
    /// Drops what `blamed` says is part of a trouble.
    fn drop_blamed(&mut self, blamed: impl Fn(&Key) -> bool) {
        for entries in &mut self.entries {
            entries.retain(|key, _| !blamed(key));
        }
    }
}

/// The local hour of `unix_ms` at `offset_s` seconds east of UTC.
pub(crate) fn local_hour(unix_ms: u64, offset_s: i32) -> i64 {
    ((unix_ms / 1000) as i64 + i64::from(offset_s)).div_euclid(3600)
}

#[derive(Debug)]
struct State {
    slot: Slot,
    /// What counts as usual of the running hour.
    hour: Hour,
    fresh: Fresh,
    /// The UTC offset in effect when the running interval started.
    offset_s: i32,
    /// The running hour's outbound rows.
    outbounds: hours::Table,
    /// Finished intervals and hours the writer has not saved yet.
    unsaved_slots: Vec<Slot>,
    unsaved_hours: Vec<Hour>,
    unsaved_outbounds: Vec<hours::Table>,
    /// Renames of subscription nodes the writer has not saved yet.
    unsaved_renames: hours::Renames,
    /// The last finished intervals as they are saved, for the window of
    /// `insight.outbounds`.
    recent: VecDeque<Arc<Slot>>,
    /// Another process owns the files: record nothing, write nothing.
    detached: bool,
}

impl State {
    fn settle_all(&mut self) {
        self.fresh.settle(&mut self.hour, u64::MAX);
        self.fresh = Fresh::default();
    }
}

/// Commit chronologically. In particular, a later hour must not reach
/// the reference ahead of one that failed to merge.
fn save_ordered<T>(
    batch: &mut Vec<T>,
    mut save: impl FnMut(&T) -> io::Result<()>,
) -> io::Result<()> {
    let mut result = Ok(());
    batch.retain(|item| {
        if result.is_ok() {
            result = save(item);
        }
        result.is_err()
    });
    result
}

/// Put a failed batch before work queued during I/O. A persistent disk
/// failure must not keep an unbounded history alive on the heap.
fn retry_latest<T>(mut failed: Vec<T>, queued: &mut Vec<T>, limit: usize) -> usize {
    if failed.is_empty() {
        return 0;
    }
    failed.append(queued);
    let dropped = failed.len().saturating_sub(limit);
    failed.drain(..dropped);
    *queued = failed;
    dropped
}

/// A sealed interval is newer than a checkpoint of the same interval.
/// Include it in the recent window, never in the next batch to append.
/// The reference and outbound files commit independently of each other.
fn restore_window(dir: &Path, state: &mut State) -> Option<rivulet_control::StateProblem> {
    let start = state.slot.start_ms;
    let since = start.saturating_sub((WINDOW_SLOTS as u64 - 1) * SLOT_MS);
    let (slots, mut problem) = store::read_range(dir, since, start.saturating_add(1));
    if slots.last().is_some_and(|s| s.start_ms == start) {
        state.slot = Slot::new(start.saturating_add(SLOT_MS));
        if let Err(e) = reconcile_hour(dir, state) {
            problem.get_or_insert(e);
        }
    }
    state.recent = slots.into_iter().map(Arc::new).collect();
    problem
        .map(|e| rivulet_control::StateProblem::unreadable(rivulet_control::StateStore::Insight, e))
}

fn reconcile_hour(dir: &Path, state: &mut State) -> io::Result<()> {
    let table = &state.outbounds;
    if !table.is_empty() {
        let mut saved = false;
        hours::read_hours(dir, hours::utc_day(table), &mut |row| {
            saved |= row.local == table.local && row.offset_s == table.offset_s;
            Ok(())
        })?;
        if saved {
            state.outbounds = hours::Table::new(table.local, table.offset_s);
        }
    }
    let hour = &state.hour;
    if !hour.entries.is_empty() {
        let merged = reference::read(dir)?.iter().any(|(key, record)| {
            record.last_ms >= hour.last_ms
                && record.last_hour == hour.local_hour
                && hour.entries.contains_key(key)
        });
        if merged {
            state.hour = Hour::new(hour.local_hour);
        }
    }
    Ok(())
}

/// The insight aggregates of the engine.
pub(crate) struct Insight {
    dir: PathBuf,
    state: Mutex<State>,
    /// Serializes the work on the files.
    files: Mutex<()>,
    wake: Notify,
    retry: AtomicBool,
    offset: Box<dyn Fn(u64) -> i32 + Send + Sync>,
    /// What is wrong now, and where.
    judge: Mutex<judge::Judge>,
    /// File damage and lost writes the writer needs to report.
    problems: Mutex<Vec<rivulet_control::StateProblem>>,
    /// The platform tells who opened a flow.
    origins: AtomicBool,
    /// Target rows an hour and a day keep.
    target_limits: Mutex<rollups::TargetLimits>,
    /// The problems, running and past.
    book: Mutex<problems::Book>,
    /// What happened since the problems were settled.
    notes: Mutex<Vec<problems::Note>>,
    /// Wakes the one who settles them.
    unsettled: Notify,
}

impl std::fmt::Debug for Insight {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Insight")
            .field("dir", &self.dir)
            .finish_non_exhaustive()
    }
}

impl Insight {
    pub(crate) fn estimated_bytes(&self) -> usize {
        let votes = self.judge.lock().unwrap().estimated_bytes();
        let state = self.state.lock().unwrap();
        let slots = std::iter::once(&state.slot)
            .chain(&state.unsaved_slots)
            .chain(state.recent.iter().map(AsRef::as_ref))
            .map(|s| {
                s.entries.capacity() * size_of::<(Key, Stats)>()
                    + s.routes.capacity() * size_of::<(Route, Carried)>()
                    + s.lookups.estimated_bytes()
            })
            .sum::<usize>();
        let tally = std::iter::once(&state.hour)
            .chain(&state.unsaved_hours)
            .map(|h| h.entries.capacity())
            .chain(state.fresh.entries.iter().map(HashMap::capacity))
            .sum::<usize>();
        votes
            + slots
            + tally * size_of::<(Key, Tally)>()
            + state.outbounds.estimated_bytes()
            + state
                .unsaved_outbounds
                .iter()
                .map(hours::Table::estimated_bytes)
                .sum::<usize>()
    }

    /// The aggregates kept in `state_dir`, continuing the running interval
    /// and hour saved there. An unreadable file is reported and ignored.
    /// A `detached` one records and writes nothing until
    /// [`Insight::attach`].
    pub fn load(state_dir: &Path, detached: bool) -> (Self, Option<rivulet_control::StateProblem>) {
        Self::with_offset(state_dir, detached, Box::new(local_offset_s))
    }

    /// [`Insight::load`] with another source of the local offset.
    pub fn with_offset(
        state_dir: &Path,
        detached: bool,
        offset: Box<dyn Fn(u64) -> i32 + Send + Sync>,
    ) -> (Self, Option<rivulet_control::StateProblem>) {
        let dir = state_dir.join(DIR);
        let mut state = State {
            slot: Slot::new(0),
            hour: Hour::new(i64::MIN),
            fresh: Fresh::default(),
            offset_s: 0,
            outbounds: hours::Table::new(i64::MIN, 0),
            unsaved_slots: Vec::new(),
            unsaved_hours: Vec::new(),
            unsaved_outbounds: Vec::new(),
            unsaved_renames: hours::Renames::default(),
            recent: VecDeque::new(),
            detached,
        };
        let mut warning = None;
        if !detached {
            match store::read_current(&dir) {
                Ok(Some(current)) => {
                    state.slot = current.slot;
                    state.hour = current.hour;
                    state.offset_s = current.offset_s;
                    state.outbounds = current.outbounds;
                    warning = restore_window(&dir, &mut state);
                }
                Ok(None) => {}
                Err(e) => {
                    warning = Some(rivulet_control::StateProblem::unreadable(
                        rivulet_control::StateStore::Insight,
                        e,
                    ))
                }
            }
        }
        let insight = Insight {
            dir,
            state: Mutex::new(state),
            files: Mutex::new(()),
            wake: Notify::new(),
            retry: AtomicBool::new(false),
            offset,
            judge: Mutex::default(),
            problems: Mutex::new(Vec::new()),
            origins: AtomicBool::new(false),
            target_limits: Mutex::new(rollups::TargetLimits::DESKTOP),
            book: Mutex::default(),
            notes: Mutex::default(),
            unsettled: Notify::new(),
        };
        if !detached {
            warning = warning.or(insight.load_book());
        }
        (insight, warning)
    }

    /// Adds a finished flow at `now_ms`.
    pub fn record(&self, sample: &Sample, now_ms: u64) {
        self.record_at(sample, now_ms, false);
    }

    /// A drain report can arrive after the original interval was finalized.
    /// Never roll a live window backwards to accommodate a late sample.
    pub(crate) fn record_drained(&self, sample: &Sample, at_ms: u64) {
        self.record_at(sample, at_ms, true);
    }

    fn record_at(&self, sample: &Sample, now_ms: u64, delayed: bool) {
        let usual = self.usual_of(&sample.key, now_ms);
        let mut state = self.state.lock().unwrap();
        let now_ms = if delayed {
            now_ms.max(state.slot.start_ms)
        } else {
            now_ms
        };
        if state.detached {
            return;
        }
        self.roll(&mut state, now_ms);
        let origins = self.origins.load(Ordering::Relaxed);
        if sample.kernel {
            if origins {
                state.outbounds.add_origin(sample);
            }
            return;
        }
        state.slot.add(sample);
        state.hour.last_ms = state.hour.last_ms.max(now_ms);
        if usual && let Some(tally) = state.fresh.tally(&sample.key, now_ms) {
            tally.add(sample);
        }
        state.outbounds.add_flow(sample);
        if origins {
            state.outbounds.add_origin(sample);
        }
        let limits = *self.target_limits.lock().unwrap();
        state.outbounds.add_target(sample, limits.hour);
        if origins {
            state.outbounds.add_visit(sample, limits.visits().hour);
        }
    }

    /// Adds to what is usual what `sight` says that a flow's sample does
    /// not tell when it ends.
    fn learn(&self, sight: &Sight<'_>, now_ms: u64) {
        let add: &dyn Fn(&mut Tally) = match sight.what {
            What::Answered(ms) => &move |t| t.answer.add_ms(ms, 1),
            // Longer than so far, nobody knows how much. Where that is
            // usual, as with a chat that only sends, it is no trouble.
            What::Unanswered(ms) => &move |t| t.answer.add_ms(2.0 * ms, 1),
            What::Unresolved(_) => &|t| t.failures[0] += 1,
            What::Lost { segments, lost, .. } => &move |t| {
                t.segments += segments;
                t.lost += lost;
            },
            _ => return,
        };
        let mut state = self.state.lock().unwrap();
        if state.detached {
            return;
        }
        self.roll(&mut state, now_ms);
        if let Some(tally) = state.fresh.tally(sight.key, now_ms) {
            add(tally);
            // Its questions are all a server has.
            tally.flows += u64::from(matches!(sight.key.subject, Subject::Server(_)));
        }
    }

    /// Sets whether this platform tells who opened a flow: the hour keeps
    /// rows of origins only then.
    pub fn set_origins(&self, supported: bool) {
        self.origins.store(supported, Ordering::Relaxed);
    }

    /// Sets how many target rows an hour and a day keep.
    pub fn set_target_limits(&self, limits: rollups::TargetLimits) {
        *self.target_limits.lock().unwrap() = limits;
    }

    /// The local time's offset from UTC at `now_ms`, in seconds.
    pub fn offset_s(&self, now_ms: u64) -> i32 {
        (self.offset)(now_ms)
    }

    /// Whether this platform tells who opened a flow.
    pub fn origins_supported(&self) -> bool {
        self.origins.load(Ordering::Relaxed)
    }

    /// Group the open samples after releasing the recording lock. Preserve
    /// network admission order even for groups the query doesn't need.
    fn open_table(&self, open: Vec<Sample>, rows: OpenRows, now_ms: u64) -> hours::Table {
        let offset_s = (self.offset)(now_ms);
        let mut table = hours::Table::new(local_hour(now_ms, offset_s), offset_s);
        let origins = self.origins_supported();
        for sample in open {
            if sample.kernel && (!origins || sample.origin.is_none()) {
                continue;
            }
            let Some(network) = table.network(&sample.key.network) else {
                continue;
            };
            if origins
                && matches!(rows, OpenRows::Origins | OpenRows::Totals)
                && let Some(origin) = &sample.origin
            {
                table.origins.add(network, origin, &sample);
            }
            if !sample.kernel {
                if !matches!(rows, OpenRows::Origins) {
                    table.targets.add(
                        network,
                        sample.target.as_ref(),
                        sample.key.outbound.as_ref(),
                        &sample,
                        usize::MAX,
                    );
                }
                if origins && matches!(rows, OpenRows::Origins | OpenRows::Site) {
                    table.add_visit(&sample, usize::MAX);
                }
            }
        }
        table
    }

    /// Adds a speed test that ended at `now_ms` on `network`.
    pub fn record_test(
        &self,
        network: &str,
        result: &rivulet_control::types::LatencyResult,
        now_ms: u64,
    ) {
        let Some(test) = hours::Test::of(result) else {
            return;
        };
        let mut state = self.state.lock().unwrap();
        if state.detached {
            return;
        }
        self.roll(&mut state, now_ms);
        state.outbounds.add_test(network, &result.outbound, &test);
    }

    /// Adds what a burst of pings to the router of `network` got back at
    /// `now_ms`.
    pub fn record_router(&self, network: &str, answers: &[f64], unanswered: u32, now_ms: u64) {
        let mut state = self.state.lock().unwrap();
        if state.detached {
            return;
        }
        self.roll(&mut state, now_ms);
        state.outbounds.add_router(network, answers, unanswered);
    }

    /// Keeps the renames of subscription nodes an update made at
    /// `now_ms`, old and new names, for the queries to follow a node.
    /// They wait for the writer, which bounds what the file keeps; an
    /// update renames at most the nodes of the configuration.
    pub fn renamed<'a>(
        &self,
        renames: impl IntoIterator<Item = (&'a str, Option<&'a str>)>,
        now_ms: u64,
    ) {
        let mut state = self.state.lock().unwrap();
        if state.detached {
            return;
        }
        let before = state.unsaved_renames.list.len();
        for (old, new) in renames {
            state.unsaved_renames.list.push(hours::Rename {
                at_ms: now_ms,
                old: Arc::from(old),
                // An empty tag is impossible in a configuration. It ends
                // this identity without changing the rename file format.
                new: Arc::from(new.unwrap_or_default()),
            });
        }
        if state.unsaved_renames.list.len() > before {
            self.wake.notify_one();
        }
    }

    /// Starts the interval of `now_ms` if it is another one, and a new
    /// local hour if that changed; hands the finished ones to the writer.
    fn roll(&self, state: &mut State, now_ms: u64) {
        state.fresh.settle(&mut state.hour, now_ms);
        let start = now_ms - now_ms % SLOT_MS;
        if start == state.slot.start_ms {
            return;
        }
        let finished = std::mem::replace(&mut state.slot, Slot::new(start));
        let mut wake = false;
        if finished.start_ms != 0 {
            let mut saved = Slot::new(finished.start_ms);
            saved.entries = store::kept(&finished).into_iter().collect();
            saved.routes = finished.routes.clone();
            saved.lookups = finished.lookups.clone();
            state.recent.push_back(Arc::new(saved));
            while state.recent.len() > WINDOW_SLOTS {
                state.recent.pop_front();
            }
        }
        if !finished.is_empty() {
            state.unsaved_slots.push(finished);
            wake = true;
        }
        state.offset_s = (self.offset)(now_ms);
        let hour = local_hour(start, state.offset_s);
        if hour != state.hour.local_hour {
            let finished = std::mem::replace(&mut state.hour, Hour::new(hour));
            if !finished.entries.is_empty() {
                state.unsaved_hours.push(finished);
                wake = true;
            }
        }
        if hour != state.outbounds.local {
            let finished = std::mem::replace(
                &mut state.outbounds,
                hours::Table::new(hour, state.offset_s),
            );
            if !finished.is_empty() {
                state.unsaved_outbounds.push(finished);
                wake = true;
            }
        }
        if wake {
            self.wake.notify_one();
        }
    }

    /// Starts the interval of `now_ms` if it is another one, as a finished
    /// flow does: for a query.
    pub fn tick(&self, now_ms: u64) {
        let mut state = self.state.lock().unwrap();
        if !state.detached {
            self.roll(&mut state, now_ms);
        }
    }

    /// The window of `now_ms`: the last finished intervals and the running
    /// one.
    fn current_window(&self, now_ms: u64) -> Vec<Arc<Slot>> {
        self.tick(now_ms);
        let state = self.state.lock().unwrap();
        let slot = now_ms - now_ms % SLOT_MS;
        let since = slot.saturating_sub((WINDOW_SLOTS as u64 - 1) * SLOT_MS);
        let mut slots: Vec<Arc<Slot>> = state
            .recent
            .iter()
            .filter(|s| (since..slot).contains(&s.start_ms))
            .cloned()
            .collect();
        if state.slot.start_ms == slot {
            slots.push(Arc::new(Slot {
                start_ms: slot,
                entries: state.slot.entries.clone(),
                routes: state.slot.routes.clone(),
                lookups: state.slot.lookups.clone(),
            }));
        }
        slots
    }

    /// Normally idle until the next change. Retry a failed save even
    /// without new traffic, but do not spin on a persistent failure.
    pub async fn wanted(&self) {
        if self.retry.load(Ordering::Relaxed) {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(30), self.wake.notified())
                .await;
        } else {
            self.wake.notified().await;
        }
    }

    /// Saves the finished intervals and hours and the running ones.
    pub fn flush(&self, now_ms: u64) -> io::Result<()> {
        let result = {
            let _files = self.files.lock().unwrap();
            self.save(now_ms)
        };
        self.retry.store(result.is_err(), Ordering::Relaxed);
        result
    }

    fn save(&self, now_ms: u64) -> io::Result<()> {
        let (mut slots, mut hours, mut outbounds, mut renames, offset_s, current) = {
            let mut state = self.state.lock().unwrap();
            if state.detached {
                return Ok(());
            }
            (
                std::mem::take(&mut state.unsaved_slots),
                std::mem::take(&mut state.unsaved_hours),
                std::mem::take(&mut state.unsaved_outbounds),
                std::mem::take(&mut state.unsaved_renames),
                state.offset_s,
                store::encode_current(&state.slot, &state.hour, state.offset_s, &state.outbounds),
            )
        };
        let mut problems = Vec::new();
        let mut result = rivulet_core::fs::private_dir(&self.dir);
        if result.is_ok() {
            // Separate files: an unreadable hour must not prevent a
            // later hour from being written.
            slots.retain(|slot| match store::append_slot(&self.dir, slot) {
                Ok(problem) => {
                    problems.extend(problem);
                    false
                }
                Err(e) => {
                    result = Err(e);
                    true
                }
            });
            result = result.and(save_ordered(&mut hours, |hour| {
                reference::merge(&self.dir, hour)
            }));
            result = result.and(save_ordered(&mut outbounds, |table| {
                problems.extend(hours::append(&self.dir, table)?);
                Ok(())
            }));
            if !renames.list.is_empty() {
                match renames.save_pending(&self.dir, now_ms) {
                    Ok(problem) => {
                        problems.extend(problem);
                        renames = hours::Renames::default();
                    }
                    Err(e) => result = result.and(Err(e)),
                }
            }
            let limits = *self.target_limits.lock().unwrap();
            result = result.and(hours::compact(
                &self.dir,
                now_ms,
                offset_s,
                limits,
                &mut problems,
            ));
            result = result.and(store::prune(&self.dir, now_ms));
            result = result.and(crate::state::write_atomic(
                &self.dir.join(store::CURRENT_FILE),
                &current,
            ));
        }
        if result.is_err() {
            let mut state = self.state.lock().unwrap();
            let lost_names = renames.extend(&state.unsaved_renames, now_ms);
            state.unsaved_renames = renames;
            let dropped = retry_latest(slots, &mut state.unsaved_slots, WINDOW_SLOTS)
                + retry_latest(hours, &mut state.unsaved_hours, 1)
                + retry_latest(outbounds, &mut state.unsaved_outbounds, 1)
                + lost_names;
            if dropped > 0 {
                self.problems
                    .lock()
                    .unwrap()
                    .push(rivulet_control::StateProblem::save_failed(
                        rivulet_control::StateStore::Insight,
                        format!("insight retry limit exceeded, dropped {dropped} pending records"),
                    ));
            }
        }
        if !problems.is_empty() {
            self.problems
                .lock()
                .unwrap()
                .extend(problems.into_iter().map(|e| {
                    rivulet_control::StateProblem::unreadable(
                        rivulet_control::StateStore::Insight,
                        e,
                    )
                }));
        }
        result
    }

    /// The problems the writer found since the last call.
    pub fn take_problems(&self) -> Vec<rivulet_control::StateProblem> {
        std::mem::take(&mut self.problems.lock().unwrap())
    }

    /// Closes the running interval if it ended by `now_ms` and saves
    /// everything, for a shutdown.
    pub fn close(&self, now_ms: u64) -> io::Result<()> {
        {
            let mut state = self.state.lock().unwrap();
            if state.detached {
                return Ok(());
            }
            // Nobody will notice a trouble with it any more.
            state.settle_all();
            self.roll(&mut state, now_ms);
        }
        let book = self.close_book(now_ms);
        self.flush(now_ms).and(book)
    }

    /// Reads the problems the file holds.
    fn load_book(&self) -> Option<rivulet_control::StateProblem> {
        match problems::Book::load(&self.dir) {
            Ok(book) => {
                *self.book.lock().unwrap() = book;
                None
            }
            Err(e) => Some(rivulet_control::StateProblem::unreadable(
                rivulet_control::StateStore::Insight,
                e,
            )),
        }
    }

    /// Saves everything and stops recording and writing: another process
    /// takes over the files.
    pub fn detach(&self, now_ms: u64) -> io::Result<()> {
        let result = self.close(now_ms);
        // Whoever settles the problems finishes first.
        let _book = self.book.lock().unwrap();
        let _files = self.files.lock().unwrap();
        self.state.lock().unwrap().detached = true;
        result
    }

    /// Continues from the files, after [`Insight::detach`] or a load
    /// detached for a handover.
    pub fn attach(&self) -> Option<rivulet_control::StateProblem> {
        let files = self.files.lock().unwrap();
        let mut state = self.state.lock().unwrap();
        state.detached = false;
        state.fresh = Fresh::default();
        state.unsaved_slots.clear();
        state.unsaved_hours.clear();
        state.unsaved_outbounds.clear();
        state.unsaved_renames = hours::Renames::default();
        let warning = match store::read_current(&self.dir) {
            Ok(Some(current)) => {
                state.slot = current.slot;
                state.hour = current.hour;
                state.offset_s = current.offset_s;
                state.outbounds = current.outbounds;
                restore_window(&self.dir, &mut state)
            }
            Ok(None) => {
                state.slot = Slot::new(0);
                state.hour = Hour::new(i64::MIN);
                state.outbounds = hours::Table::new(i64::MIN, 0);
                state.recent.clear();
                None
            }
            Err(e) => Some(rivulet_control::StateProblem::unreadable(
                rivulet_control::StateStore::Insight,
                e,
            )),
        };
        drop(state);
        drop(files);
        warning.or(self.load_book())
    }
}

#[cfg(test)]
mod tests;
