//! Traffic accounting and sampling.
//!
//! Relays only add to their flow's counters ([`crate::flows::Traffic`]);
//! everything else happens here, off the data path. Once per sampling
//! interval the sampler takes every flow's new bytes, which gives each
//! flow's speed and one point of total and per-outbound traffic. A flow
//! that ends hands over the bytes it moved since the last sample. Both go
//! through [`Ledger::accounts`], so every byte is counted exactly once, in
//! the totals of `stats.get` and in the history of `traffic.history`.
//!
//! The sampler only runs while something happens (no idle wakeups). After a
//! sample in which nothing moved, with nobody subscribed to `traffic` events,
//! it goes dormant until the next byte moves ([`Pulse`]) or someone
//! subscribes; it then records a zero point for every sampling instant it
//! skipped ([`Ledger::fill`]), so the history is the same as if it had
//! sampled all along.
//!
//! The history keeps one point per sample for a minute, one per clock
//! minute for an hour, one per clock quarter hour for 48 hours and one per
//! clock hour for 35 days. The quarter hours are saved in the state
//! directory, so a day's total survives restarts: summing the points from
//! a local midnight gives it in any time zone, since every zone's offset
//! is a multiple of 15 minutes. The finished hours are saved in a file of
//! their own when an hour ends; the hours the quarter hours cover are
//! rebuilt from them on start, the running one included.
use crate::flows::{FlowEntry, FlowTable, Taken, TrafficRole};
use rivulet_control::types::{
    FlowTraffic, OutboundStats, TrafficBytes, TrafficContribution, TrafficHistory, TrafficMinute,
    TrafficPoint, TrafficQuery, TrafficResolution, TrafficSlice, TrafficSplit,
};
use rivulet_control::{EventHub, EventKind};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, VecDeque},
    future::Future,
    io,
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering, fence},
    },
    time::Duration,
};
use tokio::{
    sync::Notify,
    time::{Instant, sleep_until},
};

/// Points kept at the sampling resolution.
const SECOND_POINTS: usize = 60;
/// Points kept at minute resolution.
const MINUTE_POINTS: usize = 60;
/// Keep bounded value snapshots in memory only. Mobile extensions have a
/// much smaller memory budget; overflow stays visible in the totals.
const MOBILE: bool = cfg!(any(target_os = "ios", target_os = "android"));
const MINUTE_FLOWS: usize = if MOBILE { 24 } else { 512 };
const PER_DIRECTION: usize = if MOBILE { 4 } else { 16 };
/// Points kept at quarter-hour resolution: 48 hours.
const QUARTER_POINTS: usize = 192;
/// Points kept at hour resolution: 35 days.
const HOUR_POINTS: usize = 35 * 24;
const MINUTE_MS: u64 = 60_000;
const QUARTER_MS: u64 = 15 * MINUTE_MS;
const HOUR_MS: u64 = 60 * MINUTE_MS;
/// File in the state directory holding the quarter-hour points.
pub(crate) const TRAFFIC_FILE: &str = "traffic.json";
/// File in the state directory holding the finished hour points.
pub(crate) const HOURS_FILE: &str = "traffic-hours.json";
/// Format of [`TRAFFIC_FILE`] and [`HOURS_FILE`].
const FILE_VERSION: u32 = 1;

/// Total and per-outbound byte counts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Totals {
    pub total: TrafficBytes,
    pub outbounds: BTreeMap<String, TrafficBytes>,
    #[serde(default)]
    split: TrafficSplit,
}
impl Totals {
    fn add(&mut self, taken: &Taken) {
        self.total.add(taken.total);
        for (tag, role, bytes) in &taken.outbounds {
            let counter = match role {
                TrafficRole::Direct => &mut self.split.direct,
                TrafficRole::Mesh => &mut self.split.mesh,
                TrafficRole::Proxy => &mut self.split.proxy,
            };
            *counter = counter
                .saturating_add(bytes.uploaded_bytes)
                .saturating_add(bytes.downloaded_bytes);
            self.outbounds
                .entry(tag.to_string())
                .or_default()
                .add(*bytes);
        }
    }
    /// What `self` has beyond `earlier`, an earlier reading of the same counts.
    pub(crate) fn minus(&self, earlier: &Totals) -> Totals {
        let sub = |a: TrafficBytes, b: TrafficBytes| TrafficBytes {
            uploaded_bytes: a.uploaded_bytes.saturating_sub(b.uploaded_bytes),
            downloaded_bytes: a.downloaded_bytes.saturating_sub(b.downloaded_bytes),
        };
        Totals {
            total: sub(self.total, earlier.total),
            split: TrafficSplit {
                direct: self.split.direct.saturating_sub(earlier.split.direct),
                mesh: self.split.mesh.saturating_sub(earlier.split.mesh),
                proxy: self.split.proxy.saturating_sub(earlier.split.proxy),
            },
            outbounds: self
                .outbounds
                .iter()
                .map(|(tag, bytes)| {
                    let before = earlier.outbounds.get(tag).copied().unwrap_or_default();
                    (tag.clone(), sub(*bytes, before))
                })
                .filter(|(_, bytes)| !bytes.is_zero())
                .collect(),
        }
    }
    pub(crate) fn merge(&mut self, other: &Totals) {
        self.total.add(other.total);
        self.split.add(other.split);
        for (tag, bytes) in &other.outbounds {
            self.outbounds.entry(tag.clone()).or_default().add(*bytes);
        }
    }
}

/// Counts that move together under one lock. Lock order: these accounts,
/// then the flow table, then a flow's meter.
#[derive(Debug, Default)]
pub(crate) struct Accounts {
    /// Bytes accounted since the daemon started.
    totals: Totals,
    /// Bytes of flows that ended since the last sample.
    ended: Totals,
    /// Deltas waiting for the same tick as `ended`.
    contributions: Vec<TrafficContribution>,
}

fn rank(row: &TrafficContribution) -> (Reverse<u64>, u64) {
    (
        Reverse(
            row.bytes
                .downloaded_bytes
                .saturating_add(row.bytes.uploaded_bytes),
        ),
        row.id,
    )
}

/// Reserve space for each direction before ranking the rest by total.
/// This runs both before the tick (many short flows) and at minute eviction.
fn partition_contributors<T: std::borrow::Borrow<TrafficContribution>>(rows: &mut [T]) {
    debug_assert!(rows.len() > MINUTE_FLOWS);
    let mut tail = rows;
    for down in [true, false] {
        tail.select_nth_unstable_by_key(PER_DIRECTION, |item| {
            let row = item.borrow();
            let bytes = if down {
                row.bytes.downloaded_bytes
            } else {
                row.bytes.uploaded_bytes
            };
            (Reverse(bytes), rank(row))
        });
        tail = &mut tail[PER_DIRECTION..];
    }
    tail.select_nth_unstable_by_key(MINUTE_FLOWS - 2 * PER_DIRECTION, |item| rank(item.borrow()));
}

impl Accounts {
    fn track(&mut self, entry: &FlowEntry, taken: &Taken) {
        if taken.total.is_zero() {
            return;
        }
        // Trim in batches so late large downloads can displace small flows
        // without scanning the whole minute on every close.
        if self.contributions.len() == 2 * MINUTE_FLOWS {
            partition_contributors(&mut self.contributions);
            self.contributions.truncate(MINUTE_FLOWS);
        }
        self.contributions.push(contribution(entry, taken));
    }
}

/// A flow may have learned its app and domain since the previous tick.
fn contribution(entry: &FlowEntry, taken: &Taken) -> TrafficContribution {
    // A datagram session can use several routes. A single destination or
    // the session's most recent routing decision cannot explain all bytes.
    let outbound = match taken.outbounds.as_slice() {
        [(tag, _, bytes)] if *bytes == taken.total && tag.as_str().len() <= 255 => {
            Some(tag.to_string())
        }
        _ => None,
    };
    TrafficContribution {
        network_id: entry.network_id().filter(|name| name.len() <= 255),
        outbound,
        id: entry.id,
        generation: entry.generation,
        started_ms: entry.started_ms,
        app: entry.app().filter(|name| name.len() <= 255),
        service: entry
            .domain()
            .and_then(crate::flows::registrable)
            .filter(|name| name.len() <= 255)
            .map(str::to_owned),
        bytes: taken.total,
    }
}

/// Wakes the dormant sampler when payload moves.
///
/// The sampler sets [`Pulse::dormant`] and then looks at every flow's
/// counters once more. The sampler's fence and the order of the writer's
/// counter update and dormant check make sure that at least one side
/// sees the other's write, so the first byte after the sampler goes
/// dormant always wakes it.
#[derive(Debug, Default)]
pub(crate) struct Pulse {
    dormant: AtomicBool,
    wake: Notify,
}
impl Pulse {
    /// Called after adding to a traffic counter.
    #[inline]
    pub fn beat(&self) {
        fence(Ordering::SeqCst);
        self.wake_if_dormant(Ordering::Relaxed);
    }
    #[inline]
    fn wake_if_dormant(&self, order: Ordering) {
        if self.dormant.load(order) && self.dormant.swap(false, Ordering::AcqRel) {
            self.wake.notify_one();
        }
    }
    /// Marks the sampler dormant; it must look at the counters afterwards.
    fn sleep(&self) {
        self.dormant.store(true, Ordering::Relaxed);
        fence(Ordering::SeqCst);
    }
    /// Clears the mark without waking anyone.
    fn stay_awake(&self) {
        self.dormant.store(false, Ordering::Relaxed);
    }
    /// Whether the sampler is dormant.
    pub fn is_dormant(&self) -> bool {
        self.dormant.load(Ordering::Relaxed)
    }
    /// Resolves after a [`Pulse::beat`] that found the sampler dormant.
    pub async fn woken(&self) {
        self.wake.notified().await;
    }
}

/// A traffic counter and the pulse to beat when it grows.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Counter<'a> {
    pub bytes: &'a AtomicU64,
    pub pulse: &'a Pulse,
}
impl Counter<'_> {
    #[inline]
    pub fn add(&self, n: u64) {
        // Put both operations in the sequentially consistent order. If the
        // dormant load precedes the sampler's fence, the counter update
        // precedes it too and is visible to the sampler's subsequent scan.
        self.bytes.fetch_add(n, Ordering::SeqCst);
        self.pulse.wake_if_dormant(Ordering::SeqCst);
    }
}

/// Accounts and history of the traffic through the engine.
#[derive(Debug)]
pub(crate) struct Ledger {
    accounts: Mutex<Accounts>,
    history: Mutex<History>,
    /// Wall time of the last sample, or of the start.
    last_ms: AtomicU64,
    /// Sampling period in milliseconds, for [`Ledger::fill`].
    period_ms: u64,
    pub pulse: std::sync::Arc<Pulse>,
}
impl Default for Ledger {
    fn default() -> Self {
        Self::new(History::default(), 0, Duration::from_secs(1))
    }
}

/// What one sample produced.
#[derive(Debug)]
pub(crate) struct Sample {
    pub point: TrafficPoint,
    /// Flows that moved payload during the interval, when asked for.
    pub flows: Vec<FlowTraffic>,
    /// A minute ended with this sample.
    pub minute_ended: bool,
}

impl Ledger {
    /// Count the time buckets and their per-outbound and per-flow rows,
    /// without cloning a report or reading the history files.
    pub(crate) fn estimated_bytes(&self) -> usize {
        let h = self.history.lock().unwrap();
        let rings = [&h.minutes, &h.quarters, &h.hours.ring];
        let points = h.seconds.capacity() + rings.iter().map(|r| r.done.capacity()).sum::<usize>();
        let rows = h
            .seconds
            .iter()
            .chain(rings.iter().flat_map(|r| r.points()))
            .map(|p| p.outbounds.len())
            .sum::<usize>();
        points * size_of::<TrafficPoint>()
            + rows * size_of::<(String, TrafficBytes)>() * 3 / 2
            + h.hours.done.capacity() * size_of::<Hour>()
            + h.hours
                .done
                .iter()
                .map(|hour| size_of_val(&*hour.outbounds))
                .sum::<usize>()
            + h.contributions.iter().map(BTreeMap::len).sum::<usize>()
                * size_of::<(u64, TrafficContribution)>()
                * 3
                / 2
            + h.peaks.capacity() * size_of::<Peaks>()
    }

    /// A ledger continuing the given history from `now_ms`, sampled every
    /// `period`.
    pub fn new(history: History, now_ms: u64, period: Duration) -> Self {
        Self {
            accounts: Mutex::default(),
            history: Mutex::new(history),
            last_ms: AtomicU64::new(now_ms),
            period_ms: (period.as_millis() as u64).max(1),
            pulse: std::sync::Arc::default(),
        }
    }

    /// Takes a last sample at `now_ms`, so the history has every byte
    /// moved so far, and saves it in `dir`. A dormant sampler's skipped
    /// instants are filled first.
    pub fn close(&self, table: &FlowTable, now_ms: u64, dir: &Path) -> io::Result<()> {
        if self.pulse.is_dormant() {
            let last = self.last_ms.load(Ordering::Relaxed);
            self.fill(now_ms.saturating_sub(last) / self.period_ms);
        }
        let last = self.last_ms.load(Ordering::Relaxed);
        if now_ms > last {
            self.sample(table, now_ms, now_ms - last, false);
        }
        self.save(dir)
    }

    /// Whether the sampler may go dormant after `sample`: nothing moved
    /// in it (so every flow's speed is zero), nothing moved since and
    /// nothing is `busy` waiting. Marks the pulse dormant when it may.
    pub fn may_rest(&self, table: &FlowTable, sample: &Sample, busy: impl Fn() -> bool) -> bool {
        if !sample.point.total.is_zero() {
            return false;
        }
        self.pulse.sleep();
        let moved = table
            .select(|_| true)
            .iter()
            .any(|e| !e.peek().total.is_zero())
            || !self.accounts.lock().unwrap().ended.total.is_zero()
            || busy();
        if moved {
            self.pulse.stay_awake();
        }
        !moved
    }

    /// Records a zero point for each of the next `ticks` sampling instants
    /// a dormant sampler skipped, at the period after the last sample,
    /// which moves forward with them. Only the last 48 hours of instants
    /// are recorded; older points would be dropped at once. Returns
    /// whether a minute ended.
    pub fn fill(&self, ticks: u64) -> bool {
        let limit = QUARTER_MS * QUARTER_POINTS as u64 / self.period_ms;
        let mut last = self.last_ms.load(Ordering::Relaxed);
        let mut history = self.history.lock().unwrap();
        let mut minute_ended = false;
        if ticks > limit {
            last += (ticks - limit) * self.period_ms;
        }
        for _ in 0..ticks.min(limit) {
            let point = TrafficPoint {
                time_ms: last,
                interval_ms: self.period_ms,
                ..TrafficPoint::default()
            };
            last += self.period_ms;
            minute_ended |= history.record(&point, last);
        }
        self.last_ms.store(last, Ordering::Relaxed);
        minute_ended
    }

    /// Removes an ended flow from `table` and accounts the bytes it moved
    /// since the last sample. Returns everything it moved.
    pub fn finish(&self, table: &FlowTable, entry: &FlowEntry) -> TrafficBytes {
        let mut accounts = self.accounts.lock().unwrap();
        table.remove(entry.id);
        let taken = entry.take(crate::flows::Sampling::End { at: Instant::now() });
        accounts.totals.add(&taken);
        accounts.ended.add(&taken);
        accounts.track(entry, &taken);
        entry.traffic.load()
    }

    /// Takes a sample at `now_ms` (Unix milliseconds), `elapsed_ms` after
    /// the previous one: updates every flow's speed, records the point and
    /// returns it, with the flows that moved payload when `flows` is set.
    pub fn sample(&self, table: &FlowTable, now_ms: u64, elapsed_ms: u64, flows: bool) -> Sample {
        let mut moved = Totals::default();
        let mut active = Vec::new();
        let contributions;
        {
            let mut accounts = self.accounts.lock().unwrap();
            let sampling = crate::flows::Sampling::Tick {
                elapsed_ms,
                at: Instant::now(),
            };
            for entry in table.select(|_| true) {
                let taken = entry.take(sampling);
                if taken.total.is_zero() {
                    continue;
                }
                moved.add(&taken);
                accounts.track(&entry, &taken);
                if flows {
                    let (bytes, rate) = (entry.traffic.load(), entry.rate());
                    let learned = entry.take_unannounced_domain();
                    // UDP sessions learn their owner from routing per
                    // destination; any flow from the batch attribution.
                    let owner = entry.take_unannounced_owner()
                        || entry.network == rivulet_control::types::Network::Udp;
                    active.push(FlowTraffic {
                        process: owner.then(|| entry.process_name()).flatten(),
                        app: owner.then(|| entry.app()).flatten(),
                        origin: owner.then(|| entry.origin()),
                        target: learned.is_some().then(|| entry.target()),
                        sniff: if entry.network == rivulet_control::types::Network::Udp {
                            entry.protocol_observation()
                        } else {
                            None
                        },
                        id: entry.id,
                        uploaded_bytes: bytes.uploaded_bytes,
                        downloaded_bytes: bytes.downloaded_bytes,
                        upload_rate: rate.uploaded_bytes,
                        download_rate: rate.downloaded_bytes,
                        domain: learned.map(|(name, _)| name.as_str().to_owned()),
                        registrable_domain: learned
                            .and_then(crate::flows::registrable)
                            .map(str::to_owned),
                        service: None,
                        domain_source: learned.map(|(_, source)| *source),
                        timing: entry.timing.take_unannounced(),
                    });
                }
            }
            accounts.totals.merge(&moved);
            moved.merge(&std::mem::take(&mut accounts.ended));
            contributions = std::mem::take(&mut accounts.contributions);
        }
        let per_second = |bytes: u64| bytes.saturating_mul(1000) / elapsed_ms.max(1);
        let point = TrafficPoint {
            time_ms: now_ms.saturating_sub(elapsed_ms),
            interval_ms: elapsed_ms,
            peak_download_rate: per_second(moved.total.downloaded_bytes),
            peak_upload_rate: per_second(moved.total.uploaded_bytes),
            total: moved.total,
            outbounds: moved.outbounds,
            split: (!moved.total.is_zero()).then_some(moved.split),
            partial: false,
        };
        let minute_ended = {
            let mut history = self.history.lock().unwrap();
            let ended = history.record(&point, now_ms);
            history.attribute(contributions);
            ended
        };
        self.last_ms.store(now_ms, Ordering::Relaxed);
        Sample {
            point,
            flows: active,
            minute_ended,
        }
    }

    /// Bytes since the daemon started, in total and per outbound, including
    /// what active flows moved since the last sample, and the number of
    /// active flows per outbound.
    pub fn totals(&self, table: &FlowTable) -> (Totals, BTreeMap<String, u64>) {
        let accounts = self.accounts.lock().unwrap();
        let mut totals = accounts.totals.clone();
        let mut active = BTreeMap::new();
        for entry in table.select(|_| true) {
            totals.add(&entry.peek());
            for tag in entry.outbounds() {
                *active.entry(tag.to_string()).or_insert(0) += 1;
            }
        }
        (totals, active)
    }

    /// Per-outbound statistics for `stats.get`, of those that carried traffic
    /// or have flows.
    pub fn outbound_stats(&self, table: &FlowTable) -> (TrafficBytes, Vec<OutboundStats>) {
        let (totals, active) = self.totals(table);
        let tags: BTreeSet<_> = totals.outbounds.keys().chain(active.keys()).collect();
        let stats = tags
            .into_iter()
            .cloned()
            .map(|tag| {
                let bytes = totals.outbounds.get(&tag).copied().unwrap_or_default();
                OutboundStats {
                    uploaded_bytes: bytes.uploaded_bytes,
                    downloaded_bytes: bytes.downloaded_bytes,
                    active_flows: active.get(&tag).copied().unwrap_or(0),
                    tag,
                }
            })
            .collect();
        (totals.total, stats)
    }

    /// Everything the ledger knows, for a process taking over: the history
    /// at every resolution, the totals since the start and the wall time
    /// of the last sample.
    pub fn export(&self, table: &FlowTable) -> LedgerExport {
        let (totals, _) = self.totals(table);
        LedgerExport {
            history: self.history.lock().unwrap().clone(),
            totals,
            last_ms: self.last_ms.load(Ordering::Relaxed),
        }
    }

    /// Continues from what another process exported: its history replaces
    /// this one's, its totals add to these.
    pub fn import(&self, export: LedgerExport) {
        let mut history = export.history;
        history.dirty = true;
        if history.hours.ring.running.is_none() && history.hours.done.is_empty() {
            // An older process kept no hours.
            let now_ms = export.last_ms;
            history.rebuild_hours(Vec::new(), now_ms);
        }
        *self.history.lock().unwrap() = history;
        self.accounts.lock().unwrap().totals.merge(&export.totals);
        self.last_ms.fetch_max(export.last_ms, Ordering::Relaxed);
    }

    /// Adds bytes another process moved (its flows draining after an
    /// upgrade): they count in the next sample and in the totals.
    pub fn absorb(&self, moved: &Totals) {
        if moved.total.is_zero() {
            return;
        }
        {
            let mut accounts = self.accounts.lock().unwrap();
            accounts.totals.merge(moved);
            accounts.ended.merge(moved);
        }
        self.pulse.beat();
    }

    /// The points of `query`.
    pub fn history(&self, query: &TrafficQuery) -> TrafficHistory {
        self.history.lock().unwrap().query(query)
    }

    /// Resolve the chart point and its contributors under the same lock.
    pub fn minute(&self, time_ms: u64, now_ms: u64) -> TrafficMinute {
        // The sampler can be asleep. Age the window even without a new point.
        if (now_ms / MINUTE_MS).saturating_sub(time_ms / MINUTE_MS) >= MINUTE_POINTS as u64 {
            return TrafficMinute::default();
        }
        let history = self.history.lock().unwrap();
        let Some((index, point)) = history
            .minutes
            .running
            .iter()
            .chain(history.minutes.done.iter().rev())
            .take(MINUTE_POINTS)
            .enumerate()
            .find(|(_, point)| point.time_ms == time_ms)
        else {
            return TrafficMinute::default();
        };
        let mut other = point.total;
        let mut flows = Vec::new();
        if let Some(rows) = history.contributions.get(index) {
            for row in rows.values() {
                other.uploaded_bytes = other
                    .uploaded_bytes
                    .saturating_sub(row.bytes.uploaded_bytes);
                other.downloaded_bytes = other
                    .downloaded_bytes
                    .saturating_sub(row.bytes.downloaded_bytes);
                flows.push(row.clone());
            }
        }
        TrafficMinute {
            point: Some(point.clone()),
            latest: history
                .latest
                .as_ref()
                .filter(|s| {
                    index == 0
                        && now_ms.saturating_sub(s.time_ms.saturating_add(s.interval_ms)) <= 3000
                })
                .cloned(),
            download_peak: history.peaks.get(index).and_then(|p| p.download.clone()),
            upload_peak: history.peaks.get(index).and_then(|p| p.upload.clone()),
            flows,
            other,
            site_names: BTreeMap::new(),
        }
    }

    /// Saves the quarter-hour points in `dir` if they changed, and the
    /// finished hours if one ended since they were last saved.
    pub fn save(&self, dir: &Path) -> io::Result<()> {
        let mut history = self.history.lock().unwrap();
        if history.dirty {
            let saved = Saved {
                version: FILE_VERSION,
                quarters: history.quarter_points(),
            };
            let bytes = serde_json::to_vec(&saved).map_err(io::Error::other)?;
            crate::state::write_atomic(&dir.join(TRAFFIC_FILE), &bytes)?;
            history.dirty = false;
        }
        if history.hours_dirty {
            let saved = SavedHours {
                version: FILE_VERSION,
                hours: history.hours.done.iter().map(Hour::point).collect(),
            };
            let bytes = serde_json::to_vec(&saved).map_err(io::Error::other)?;
            crate::state::write_atomic(&dir.join(HOURS_FILE), &bytes)?;
            history.hours_dirty = false;
        }
        Ok(())
    }
}

/// Retained points at each resolution, oldest first, each with the
/// interval still running.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub(crate) struct History {
    seconds: VecDeque<TrafficPoint>,
    minutes: Ring,
    /// Newest minute first, aligned with `minutes` even when idle ticks are
    /// filled in. Older handovers have no details, so their bytes stay in
    /// `other`, as do unlabelled drain deltas and rows beyond the limit.
    #[serde(
        default,
        skip_serializing_if = "VecDeque::is_empty",
        deserialize_with = "read_contributions"
    )]
    contributions: VecDeque<BTreeMap<u64, TrafficContribution>>,
    #[serde(default, skip_serializing_if = "VecDeque::is_empty")]
    peaks: VecDeque<Peaks>,
    #[serde(skip)]
    latest: Option<TrafficSlice>,
    quarters: Ring,
    /// Missing from the history of an older process.
    #[serde(default)]
    hours: Hours,
    /// Quarter-hour points changed since they were last saved.
    dirty: bool,
    /// An hour ended since the finished hours were last saved.
    #[serde(default)]
    hours_dirty: bool,
}

// Serde buffers the internally tagged handover message before decoding its
// contents. At that point JSON object keys are plain strings and no longer
// get serde_json's integer-key conversion. Keep the v2 wire format intact.
fn read_contributions<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<VecDeque<BTreeMap<u64, TrafficContribution>>, D::Error> {
    VecDeque::<BTreeMap<String, TrafficContribution>>::deserialize(d)?
        .into_iter()
        .map(|minute| {
            minute
                .into_iter()
                .map(|(key, row)| {
                    if key != row.id.to_string() {
                        return Err(serde::de::Error::custom("invalid traffic contribution ID"));
                    }
                    Ok((row.id, row))
                })
                .collect()
        })
        .collect()
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct Peaks {
    download: Option<TrafficSlice>,
    upload: Option<TrafficSlice>,
}

/// Keep heavy uploaders even during a much larger download. Use the
/// sample's total for the remainder, never a sum of lifetime counters.
fn slice(point: &TrafficPoint, rows: &[TrafficContribution]) -> TrafficSlice {
    let mut ranked: Vec<_> = rows.iter().collect();
    let mut keep = BTreeMap::new();
    for down in [true, false] {
        let key = |row: &&TrafficContribution| {
            let bytes = if down {
                row.bytes.downloaded_bytes
            } else {
                row.bytes.uploaded_bytes
            };
            (Reverse(bytes), row.id)
        };
        if ranked.len() > PER_DIRECTION {
            ranked.select_nth_unstable_by_key(PER_DIRECTION, key);
        }
        for row in ranked.iter().take(PER_DIRECTION) {
            keep.insert(row.id, *row);
        }
    }
    TrafficSlice {
        time_ms: point.time_ms,
        interval_ms: point.interval_ms,
        total: point.total,
        flows: keep.into_values().cloned().collect(),
    }
}

/// What [`Ledger::export`] gives.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct LedgerExport {
    history: History,
    totals: Totals,
    last_ms: u64,
}
impl LedgerExport {
    /// The totals since the start.
    pub fn totals(&self) -> &Totals {
        &self.totals
    }
}

/// Finished points of one clock-aligned resolution and the running one.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct Ring {
    done: VecDeque<TrafficPoint>,
    running: Option<TrafficPoint>,
}
impl Ring {
    /// Adds `point`, sampled at `now_ms`, to the interval of `span`
    /// containing the sampling moment. Returns whether an interval ended.
    fn record(&mut self, point: &TrafficPoint, now_ms: u64, span: u64, keep: usize) -> bool {
        let start = now_ms.saturating_sub(1) / span * span;
        let mut ended = false;
        if self.running.as_ref().is_some_and(|r| r.time_ms != start) {
            let mut finished = self.running.take().unwrap();
            finished.partial = false;
            finished.interval_ms = span;
            self.done.push_back(finished);
            ended = true;
        }
        let running = self.running.get_or_insert_with(|| TrafficPoint {
            time_ms: start,
            partial: true,
            ..TrafficPoint::default()
        });
        running.interval_ms = now_ms - start;
        running.total.add(point.total);
        if let Some(split) = point.split {
            running.split.get_or_insert_default().add(split);
        }
        running.peak_download_rate = running.peak_download_rate.max(point.peak_download_rate);
        running.peak_upload_rate = running.peak_upload_rate.max(point.peak_upload_rate);
        for (tag, bytes) in &point.outbounds {
            running
                .outbounds
                .entry(tag.clone())
                .or_default()
                .add(*bytes);
        }
        // Also forget points from before a long pause, such as a sleep.
        let oldest = start.saturating_sub(span * keep as u64);
        while self.done.len() > keep || self.done.front().is_some_and(|p| p.time_ms < oldest) {
            self.done.pop_front();
        }
        ended
    }
    fn points(&self) -> impl Iterator<Item = &TrafficPoint> {
        self.done.iter().chain(&self.running)
    }
}

/// The hours: the finished ones kept small, and the running one.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct Hours {
    done: VecDeque<Hour>,
    /// Only the running hour; finished ones move to `done`.
    ring: Ring,
}
impl Hours {
    /// Adds `point`, sampled at `now_ms`, to its clock hour. Returns
    /// whether an hour ended.
    fn record(&mut self, point: &TrafficPoint, now_ms: u64) -> bool {
        let ended = self.ring.record(point, now_ms, HOUR_MS, HOUR_POINTS);
        while let Some(finished) = self.ring.done.pop_front() {
            self.push(finished);
        }
        // Also forget hours from before a long pause, such as a sleep.
        let start = now_ms.saturating_sub(1) / HOUR_MS * HOUR_MS;
        let oldest = start.saturating_sub(HOUR_MS * HOUR_POINTS as u64);
        while self.done.len() > HOUR_POINTS || self.done.front().is_some_and(|h| h.time_ms < oldest)
        {
            self.done.pop_front();
        }
        ended
    }
    /// Adds a finished hour after the others, sharing the names of the
    /// outbounds of the hour before.
    fn push(&mut self, point: TrafficPoint) {
        let hour = Hour::new(point, self.done.back());
        self.done.push_back(hour);
    }
    fn points(&self, within: impl Fn(u64) -> bool) -> impl Iterator<Item = TrafficPoint> {
        let running = self.ring.running.clone().filter(|p| within(p.time_ms));
        self.done
            .iter()
            .filter(move |h| within(h.time_ms))
            .map(Hour::point)
            .chain(running)
    }
}

/// A finished hour, kept for 35 days: a [`TrafficPoint`] without the map
/// of outbounds, whose node costs about 500 bytes even for one outbound.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(from = "TrafficPoint", into = "TrafficPoint")]
struct Hour {
    time_ms: u64,
    total: TrafficBytes,
    split: Option<TrafficSplit>,
    peak_download_rate: u64,
    peak_upload_rate: u64,
    /// In name order, the names shared with the hours around it.
    outbounds: Box<[(std::sync::Arc<str>, TrafficBytes)]>,
}
impl Hour {
    /// `point`, sharing the outbound names it has in common with `before`.
    fn new(point: TrafficPoint, before: Option<&Hour>) -> Hour {
        let shared = |name: String| -> std::sync::Arc<str> {
            before
                .and_then(|b| b.outbounds.iter().find(|(n, _)| **n == *name))
                .map_or_else(|| std::sync::Arc::from(name), |(n, _)| n.clone())
        };
        Hour {
            time_ms: point.time_ms,
            total: point.total,
            split: point.split,
            peak_download_rate: point.peak_download_rate,
            peak_upload_rate: point.peak_upload_rate,
            outbounds: point
                .outbounds
                .into_iter()
                .map(|(name, bytes)| (shared(name), bytes))
                .collect(),
        }
    }
    fn point(&self) -> TrafficPoint {
        TrafficPoint {
            time_ms: self.time_ms,
            interval_ms: HOUR_MS,
            total: self.total,
            outbounds: self
                .outbounds
                .iter()
                .map(|(name, bytes)| (name.to_string(), *bytes))
                .collect(),
            split: self.split,
            peak_download_rate: self.peak_download_rate,
            peak_upload_rate: self.peak_upload_rate,
            partial: false,
        }
    }
}
impl From<TrafficPoint> for Hour {
    fn from(point: TrafficPoint) -> Hour {
        Hour::new(point, None)
    }
}
impl From<Hour> for TrafficPoint {
    fn from(hour: Hour) -> TrafficPoint {
        hour.point()
    }
}

impl History {
    /// Records the point of a sample taken at `now_ms`. Returns whether a
    /// minute ended.
    pub fn record(&mut self, point: &TrafficPoint, now_ms: u64) -> bool {
        self.seconds.push_back(point.clone());
        let oldest = now_ms.saturating_sub(SECOND_POINTS as u64 * 1000);
        while self.seconds.len() > SECOND_POINTS
            || self.seconds.front().is_some_and(|p| p.time_ms < oldest)
        {
            self.seconds.pop_front();
        }
        let minute_ended = self.minutes.record(point, now_ms, MINUTE_MS, MINUTE_POINTS);
        self.latest = None;
        if minute_ended || self.peaks.is_empty() {
            self.peaks.push_front(Peaks::default());
            self.peaks
                .truncate(MINUTE_POINTS.min(self.minutes.done.len() + 1));
        }
        if minute_ended || self.contributions.is_empty() {
            self.contributions.push_front(BTreeMap::new());
            self.contributions
                .truncate(MINUTE_POINTS.min(self.minutes.done.len() + 1));
        }
        let quarter_ended = self
            .quarters
            .record(point, now_ms, QUARTER_MS, QUARTER_POINTS);
        self.dirty |= quarter_ended || !point.total.is_zero();
        self.hours_dirty |= self.hours.record(point, now_ms);
        minute_ended
    }

    fn attribute(&mut self, contributions: Vec<TrafficContribution>) {
        if let (Some(point), Some(minute), Some(peaks)) = (
            self.seconds.back(),
            self.minutes.running.as_ref(),
            self.peaks.front_mut(),
        ) && !point.total.is_zero()
        {
            let sample = slice(point, &contributions);
            if point.peak_download_rate > 0 && point.peak_download_rate == minute.peak_download_rate
            {
                peaks.download = Some(sample.clone());
            }
            if point.peak_upload_rate > 0 && point.peak_upload_rate == minute.peak_upload_rate {
                peaks.upload = Some(sample.clone());
            }
            self.latest = Some(sample);
        }
        let Some(rows) = self.contributions.front_mut() else {
            return;
        };
        for row in contributions {
            if let Some(previous) = rows.get_mut(&row.id) {
                // A replacement process can reuse an id from the same minute.
                if (previous.started_ms, previous.generation) == (row.started_ms, row.generation) {
                    previous.bytes.add(row.bytes);
                    if previous.outbound != row.outbound {
                        previous.outbound = None;
                    }
                    if previous.network_id != row.network_id {
                        previous.network_id = None;
                    }
                    if row.app.is_some() {
                        previous.app = row.app;
                    }
                    if row.service.is_some() {
                        previous.service = row.service;
                    }
                }
            } else {
                rows.insert(row.id, row);
            }
        }
        if rows.len() > MINUTE_FLOWS {
            let mut ranked: Vec<_> = rows.values().collect();
            partition_contributors(&mut ranked);
            let evicted: Vec<_> = ranked[MINUTE_FLOWS..].iter().map(|row| row.id).collect();
            for id in evicted {
                rows.remove(&id);
            }
        }
    }

    fn query(&self, query: &TrafficQuery) -> TrafficHistory {
        let within = |time_ms: u64| {
            query.since_ms.is_none_or(|s| time_ms >= s)
                && query.until_ms.is_none_or(|u| time_ms < u)
        };
        let points: Box<dyn Iterator<Item = &TrafficPoint>> = match query.resolution {
            TrafficResolution::Second => Box::new(self.seconds.iter()),
            TrafficResolution::Minute => Box::new(self.minutes.points()),
            TrafficResolution::QuarterHour => Box::new(self.quarters.points()),
            TrafficResolution::Hour => {
                return TrafficHistory {
                    resolution: query.resolution,
                    points: self.hours.points(within).collect(),
                };
            }
        };
        TrafficHistory {
            resolution: query.resolution,
            points: points.filter(|p| within(p.time_ms)).cloned().collect(),
        }
    }

    fn quarter_points(&self) -> Vec<TrafficPoint> {
        self.quarters.points().cloned().collect()
    }

    #[cfg(test)]
    fn hour_points(&self) -> Vec<TrafficPoint> {
        self.hours.points(|_| true).collect()
    }

    /// Reads the quarter-hour points saved in `dir`, dropping those older
    /// than 48 hours at `now_ms`, and the hour points, dropping those older
    /// than 35 days; the running quarter continues if it is still the
    /// current one. The hours the quarters cover and the saved hours lack
    /// (the one running when the daemon stopped, and the current one) are
    /// rebuilt from the quarters. A missing file is an empty history; an
    /// unreadable one is ignored with a warning.
    pub fn load(dir: &Path, now_ms: u64) -> (Self, Option<rivulet_control::StateProblem>) {
        let mut history = Self::default();
        let (quarters, problem) = read_points::<Saved>(&dir.join(TRAFFIC_FILE));
        let current = now_ms.saturating_sub(1) / QUARTER_MS * QUARTER_MS;
        let oldest = current.saturating_sub(QUARTER_MS * QUARTER_POINTS as u64);
        for mut point in quarters {
            if point.time_ms < oldest || point.time_ms > current {
                continue;
            }
            if point.time_ms == current {
                point.partial = true;
                history.quarters.running = Some(point);
            } else {
                point.partial = false;
                point.interval_ms = QUARTER_MS;
                history.quarters.done.push_back(point);
            }
        }
        history
            .quarters
            .done
            .make_contiguous()
            .sort_by_key(|p| p.time_ms);
        while history.quarters.done.len() > QUARTER_POINTS {
            history.quarters.done.pop_front();
        }
        let (saved, hours_problem) = read_points::<SavedHours>(&dir.join(HOURS_FILE));
        history.rebuild_hours(saved, now_ms);
        (history, problem.or(hours_problem))
    }

    /// Sets the hours to the finished ones in `saved`, those older than 35
    /// days at `now_ms` dropped, and the hours the quarters cover that
    /// `saved` lacks, rebuilt from them; the current one keeps running.
    fn rebuild_hours(&mut self, saved: Vec<TrafficPoint>, now_ms: u64) {
        let current = now_ms.saturating_sub(1) / HOUR_MS * HOUR_MS;
        let oldest = current.saturating_sub(HOUR_MS * HOUR_POINTS as u64);
        let mut hours: BTreeMap<u64, TrafficPoint> = saved
            .into_iter()
            .filter(|p| p.time_ms % HOUR_MS == 0 && (oldest..current).contains(&p.time_ms))
            .map(|mut p| {
                p.partial = false;
                p.interval_ms = HOUR_MS;
                (p.time_ms, p)
            })
            .collect();
        let mut rebuilt: BTreeMap<u64, Ring> = BTreeMap::new();
        for quarter in self.quarters.points() {
            let hour = quarter.time_ms / HOUR_MS * HOUR_MS;
            if hour < oldest || hour > current || hours.contains_key(&hour) {
                continue;
            }
            let end = quarter.time_ms + quarter.interval_ms;
            rebuilt
                .entry(hour)
                .or_default()
                .record(quarter, end, HOUR_MS, HOUR_POINTS);
        }
        self.hours = Hours::default();
        for (hour, ring) in rebuilt {
            let Some(mut point) = ring.running else {
                continue;
            };
            if hour == current {
                self.hours.ring.running = Some(point);
            } else {
                point.partial = false;
                point.interval_ms = HOUR_MS;
                hours.insert(hour, point);
                // Saved with the next save.
                self.hours_dirty = true;
            }
        }
        for point in hours.into_values() {
            self.hours.push(point);
        }
    }
}

/// The points of a saved traffic file at `path`: none when it is missing,
/// with a warning when it cannot be read.
fn read_points<T: Points>(
    path: &Path,
) -> (Vec<TrafficPoint>, Option<rivulet_control::StateProblem>) {
    use rivulet_control::{StateProblem, StateStore::TrafficHistory};
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return (Vec::new(), None),
        Err(e) => {
            return (
                Vec::new(),
                Some(StateProblem::unreadable(TrafficHistory, e)),
            );
        }
    };
    match serde_json::from_slice::<T>(&bytes) {
        Ok(saved) if saved.version() == FILE_VERSION => (saved.points(), None),
        Ok(saved) => (
            Vec::new(),
            Some(StateProblem::unsupported_version(
                TrafficHistory,
                saved.version().into(),
            )),
        ),
        Err(e) => (
            Vec::new(),
            Some(StateProblem::unreadable(TrafficHistory, e)),
        ),
    }
}

/// A saved traffic file.
trait Points: serde::de::DeserializeOwned {
    fn version(&self) -> u32;
    fn points(self) -> Vec<TrafficPoint>;
}
impl Points for Saved {
    fn version(&self) -> u32 {
        self.version
    }
    fn points(self) -> Vec<TrafficPoint> {
        self.quarters
    }
}
impl Points for SavedHours {
    fn version(&self) -> u32 {
        self.version
    }
    fn points(self) -> Vec<TrafficPoint> {
        self.hours
    }
}

/// Content of [`HOURS_FILE`].
#[derive(Debug, Serialize, Deserialize)]
struct SavedHours {
    version: u32,
    /// Finished hours, oldest first.
    hours: Vec<TrafficPoint>,
}

/// Content of [`TRAFFIC_FILE`].
#[derive(Debug, Serialize, Deserialize)]
struct Saved {
    version: u32,
    /// Oldest first; the last one may be running.
    quarters: Vec<TrafficPoint>,
}

/// A history of `hours` hours of traffic (at most 35 days and the running
/// hour are kept) through `outbounds` outbounds in every point, with names
/// as long as a subscription's; saved to `dir` when given. For the memory
/// test (`tests/traffic_hours_memory.rs`).
pub(crate) fn full_hours(hours: usize, outbounds: usize, dir: Option<&Path>) -> History {
    let mut history = History::default();
    let start = 1_795_737_600_000;
    let point = |at: u64| TrafficPoint {
        time_ms: at - QUARTER_MS,
        interval_ms: QUARTER_MS,
        total: TrafficBytes {
            uploaded_bytes: 123_456_789,
            downloaded_bytes: 9_876_543_210,
        },
        outbounds: (0..outbounds)
            .map(|i| {
                (
                    format!("香港 {i:02} · IPLC 专线"),
                    TrafficBytes {
                        uploaded_bytes: 1_234_567,
                        downloaded_bytes: 98_765_432,
                    },
                )
            })
            .collect(),
        split: Some(TrafficSplit {
            direct: 1_234_567_890,
            proxy: 8_765_432_100,
            mesh: 0,
        }),
        peak_download_rate: 123_456_789,
        peak_upload_rate: 1_234_567,
        partial: false,
    };
    // One point a quarter hour, so that every hour and quarter is there.
    let quarters = hours as u64 * 4;
    for q in 1..=quarters {
        let at = start + q * QUARTER_MS;
        history.record(&point(at), at);
    }
    if let Some(dir) = dir {
        let ledger = Ledger::new(history, start, Duration::from_secs(1));
        ledger.save(dir).expect("saved");
        return ledger.history.into_inner().unwrap();
    }
    history
}

/// What the sampler does after a sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Next {
    /// Sample again at the next instant.
    Continue,
    /// Nothing is happening: wait for activity before sampling again.
    Rest,
    /// The engine is gone.
    Stop,
}

/// A new subscription may only want logs or status. It may even have
/// ended before the sampler went to sleep. Neither needs another tick.
pub(crate) async fn traffic_requested(events: &EventHub) {
    loop {
        events.subscribed().await;
        if events.wants(EventKind::Traffic) || events.wants(EventKind::TrafficTotal) {
            return;
        }
    }
}

/// Calls `sample` at every multiple of `period` (measured on the monotonic
/// clock, so speeds stay right when the wall clock jumps) with the wall
/// time `now_ms()` and the milliseconds since the previous sampling
/// instant, until it says [`Next::Stop`].
///
/// After [`Next::Rest`] it waits for `activity()` instead; then `fill` is
/// told how many sampling instants passed meanwhile, and sampling resumes
/// at the next instant of the same schedule. An instant missed because the
/// runtime was busy is skipped, and the schedule restarts from then.
pub(crate) async fn every<A: Future<Output = ()>>(
    period: Duration,
    now_ms: impl Fn() -> u64,
    mut sample: impl FnMut(u64, u64) -> Next,
    mut fill: impl FnMut(u64),
    mut activity: impl FnMut() -> A,
) {
    let mut last = Instant::now();
    let mut next = last + period;
    loop {
        sleep_until(next).await;
        let at = next;
        let now = Instant::now();
        next = if now > at + Duration::from_millis(5) {
            now + period
        } else {
            at + period
        };
        let elapsed = at.saturating_duration_since(last).as_millis() as u64;
        last = at;
        match sample(now_ms(), elapsed.max(1)) {
            Next::Continue => {}
            Next::Stop => return,
            Next::Rest => {
                activity().await;
                let now = Instant::now();
                if now >= next {
                    let ticks = (now - next).as_nanos() / period.as_nanos() + 1;
                    let ticks = u32::try_from(ticks).unwrap_or(u32::MAX);
                    fill(u64::from(ticks));
                    last = next + period * (ticks - 1);
                    next = last + period;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flows::{FlowEntry, RouteInfo};
    use rivulet_control::types::{FlowState, Network, RouteSummary};
    use rivulet_core::{cancel::CancellationToken, tag::Tag};
    use std::sync::Arc;

    #[tokio::test(start_paused = true)]
    async fn only_a_live_traffic_subscription_resumes_sampling() {
        use rivulet_control::EventSource;

        let events = EventHub::new(8.try_into().unwrap());
        let _logs = events.subscribe(&[EventKind::Log]);
        let _status = events.subscribe(&[]);
        drop(events.subscribe(&[EventKind::TrafficTotal]));
        let wait = traffic_requested(&events);
        tokio::pin!(wait);
        let minute = Duration::from_secs(60);
        assert!(tokio::time::timeout(minute, &mut wait).await.is_err());
        let total = events.subscribe(&[EventKind::TrafficTotal]);
        tokio::time::timeout(minute, wait).await.unwrap();
        drop(total);
        let _flows = events.subscribe(&[EventKind::Traffic]);
        tokio::time::timeout(minute, traffic_requested(&events))
            .await
            .unwrap();
    }

    fn tag(t: &str) -> Tag {
        Tag::new(t).unwrap()
    }

    fn flow(table: &FlowTable, id: u64, outbound: Option<&str>) -> Arc<FlowEntry> {
        let entry = Arc::new(FlowEntry::new(
            id,
            1,
            tag("in"),
            "127.0.0.1:1000".parse().unwrap(),
            "example.com:443".into(),
            Network::Tcp,
            CancellationToken::new(),
            RouteInfo {
                summary: RouteSummary {
                    adaptations: Vec::new(),
                    kernel: None,
                    fact_keys: Vec::new(),
                    outbound: outbound.unwrap_or_default().into(),
                    reason: "final".into(),
                    selectors: Vec::new(),
                },
                chain: Vec::new(),
                selectors: Vec::new(),
                explain: None,
                resolution: None,
            },
            FlowState::Established,
        ));
        if let Some(o) = outbound {
            entry.attribute(&tag(o), TrafficRole::Proxy);
        }
        table.insert(entry.clone());
        entry
    }

    fn bytes(up: u64, down: u64) -> TrafficBytes {
        TrafficBytes {
            uploaded_bytes: up,
            downloaded_bytes: down,
        }
    }

    fn moved(entry: &FlowEntry, up: u64, down: u64) {
        entry.traffic.up.fetch_add(up, Ordering::Relaxed);
        entry.traffic.down.fetch_add(down, Ordering::Relaxed);
    }

    /// 2026-11-27 00:00:00 UTC: a quarter-hour and minute boundary.
    const MIDNIGHT: u64 = 1_795_737_600_000;

    #[test]
    fn minute_follows_the_tick_across_boundaries_and_close() {
        let (table, ledger) = (FlowTable::default(), Ledger::default());
        let long = flow(&table, 1, Some("a"));
        let boundary = MIDNIGHT + MINUTE_MS;
        moved(&long, 3, 2);
        ledger.sample(&table, boundary - 1000, 1000, false);
        long.note_owner(Arc::new(rivulet_route::ProcessIdentity {
            bundle: Some("example.player".to_owned()),
            ..Default::default()
        }));
        long.learn_domain(
            rivulet_core::addr::DomainName::new("ws.chatgpt.com").unwrap(),
            rivulet_control::types::DomainSource::Request,
        );
        moved(&long, 7, 9);
        ledger.sample(&table, boundary, 1000, false);

        let short = flow(&table, 2, None);
        moved(&short, 4, 77);
        ledger.finish(&table, &short);
        moved(&long, 13, 35);
        ledger.sample(&table, boundary + 891, 1000, false);
        moved(&long, 1, 5);
        ledger.finish(&table, &long);
        let now = boundary + 1891;
        ledger.sample(&table, now, 1000, false);

        let first = ledger.minute(MIDNIGHT, now);
        assert_eq!(first.flows.len(), 1);
        assert_eq!(first.flows[0].bytes, bytes(10, 11));
        assert_eq!(first.flows[0].app.as_deref(), Some("example.player"));
        assert_eq!(first.flows[0].service.as_deref(), Some("chatgpt.com"));
        assert!(first.other.is_zero());
        let second = ledger.minute(boundary, now);
        assert_eq!(second.flows.len(), 2);
        assert_eq!(second.flows[0].bytes, bytes(14, 40));
        assert_eq!(second.flows[1].bytes, bytes(4, 77));
        assert!(second.flows[1].app.is_none() && second.flows[1].service.is_none());
        assert!(second.other.is_zero());
        let point = second.point.unwrap();
        assert_eq!(point.total, bytes(18, 117));
        assert_eq!(point.outbounds["a"], bytes(14, 40));
        assert!(ledger.minute(boundary + 1, now).point.is_none());

        let later = boundary + MINUTE_MS * 59;
        assert!(
            ledger.minute(MIDNIGHT, later).point.is_none(),
            "expired even before wake"
        );
        ledger.fill(59 * 60);
        assert_eq!(ledger.minute(boundary, later).flows[0].bytes, bytes(14, 40));
        let idle = ledger.minute(later, later);
        assert!(idle.flows.is_empty() && idle.other.is_zero());
        assert!(idle.point.unwrap().total.is_zero());
    }

    #[test]
    fn one_transfer_crosses_minute_hour_and_day_without_recounting_at_close() {
        let (table, ledger) = (FlowTable::default(), Ledger::default());
        table.set_network(Some(Arc::new("home".into())));
        let long = flow(&table, 7, Some("proxy"));
        long.note_owner(Arc::new(rivulet_route::ProcessIdentity {
            bundle: Some("example.player".to_owned()),
            ..Default::default()
        }));
        let start = MIDNIGHT - 61 * MINUTE_MS;
        let mut minutes = TrafficBytes::default();
        // More than 24 h of one connection. Read each minute before the ring
        // evicts it. The last delta comes through finish, between samples.
        let count = 25 * 60 + 2;
        for i in 0..count {
            let at = start + i * MINUTE_MS;
            moved(&long, 1, 10);
            ledger.sample(&table, at + 1000, 1000, false);
            if at == MIDNIGHT {
                table.set_network(Some(Arc::new("cellular".into())));
            }
            moved(&long, 4, 1);
            if i == count - 1 {
                ledger.finish(&table, &long);
            }
            ledger.sample(&table, at + MINUTE_MS, 1000, false);
            let m = ledger.minute(at, at + MINUTE_MS);
            let single = &m.flows[0];
            assert_eq!(single.bytes, bytes(5, 11));
            assert_eq!(single.outbound.as_deref(), Some("proxy"));
            assert_eq!(single.network_id.as_deref(), Some("home"));
            assert_eq!(single.app.as_deref(), Some("example.player"));
            assert!(m.other.is_zero());
            let latest = m.latest.unwrap();
            assert_eq!(latest.total, bytes(4, 1));
            assert_eq!(m.download_peak.unwrap().flows[0].bytes, bytes(1, 10));
            assert_eq!(m.upload_peak.unwrap().flows[0].bytes, latest.total);
            minutes.add(single.bytes);
        }
        let now = start + count * MINUTE_MS;
        assert!(ledger.minute(now - MINUTE_MS, now + 4000).latest.is_none());
        ledger.sample(&table, now + 1000, 1000, false);
        assert!(ledger.minute(now, now + 1000).flows.is_empty());
        assert_eq!(minutes, bytes(5 * count, 11 * count));
        assert_eq!(ledger.totals(&table).0.total, minutes);
        let quarters = ledger.history(&TrafficQuery {
            resolution: TrafficResolution::QuarterHour,
            since_ms: None,
            until_ms: None,
        });
        let mut sum = TrafficBytes::default();
        for point in quarters.points {
            sum.add(point.total);
        }
        assert_eq!(sum, minutes);
    }

    #[test]
    fn separate_peaks_keep_opposite_directions_and_mixed_routes_do_not_claim_a_leaf() {
        let (table, ledger) = (FlowTable::default(), Ledger::default());
        let down = flow(&table, 1, Some("a"));
        let up = flow(&table, 2, Some("b"));
        moved(&down, 1, 900);
        ledger.sample(&table, MIDNIGHT + 500, 500, false);
        moved(&up, 800, 1);
        ledger.sample(&table, MIDNIGHT + 1500, 1000, false);
        let m = ledger.minute(MIDNIGHT, MIDNIGHT + 1500);
        assert_eq!(m.point.unwrap().peak_download_rate, 1800);
        assert_eq!(m.download_peak.unwrap().flows[0].id, 1);
        assert_eq!(m.upload_peak.unwrap().flows[0].id, 2);
        let multi = flow(&table, 3, None);
        for name in ["a", "b"] {
            multi
                .leg(&tag(name), TrafficRole::Proxy)
                .up
                .fetch_add(7, Ordering::Relaxed);
            moved(&multi, 7, 0);
        }
        ledger.sample(&table, MIDNIGHT + 2500, 1000, false);
        let m = ledger.minute(MIDNIGHT, MIDNIGHT + 2500);
        let row = &m.latest.unwrap().flows[0];
        assert_eq!(row.bytes, bytes(14, 0));
        assert_eq!(row.outbound, None);
    }

    #[test]
    fn tagged_handover_keeps_minute_contributions_and_checks_their_ids() {
        #[derive(Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum Message {
            Commit { ledger: LedgerExport },
        }

        let (table, ledger) = (FlowTable::default(), Ledger::default());
        let entry = flow(&table, 7, Some("a"));
        moved(&entry, 12, 34);
        let now = MIDNIGHT + 1000;
        ledger.sample(&table, now, 1000, false);
        let mut wire = serde_json::json!({"type": "commit", "ledger": ledger.export(&table)});
        let bytes_on_wire = serde_json::to_vec(&wire).unwrap();
        let Message::Commit { ledger } = serde_json::from_slice(&bytes_on_wire).unwrap();
        let next = Ledger::default();
        next.import(ledger);
        let minute = next.minute(MIDNIGHT, now);
        assert_eq!(minute.flows[0].id, 7);
        assert_eq!(minute.flows[0].bytes, bytes(12, 34));
        assert!(minute.other.is_zero());

        let rows = &mut wire["ledger"]["history"]["contributions"][0];
        let row = rows.as_object_mut().unwrap().remove("7").unwrap();
        for invalid in ["x", "07", "8"] {
            wire["ledger"]["history"]["contributions"][0] = serde_json::json!({(invalid): row});
            assert!(serde_json::from_value::<Message>(wire.clone()).is_err());
        }
    }

    #[test]
    fn minute_history_retains_old_labels_and_peaks_across_handover() {
        let (table, ledger) = (FlowTable::default(), Ledger::default());
        let entry = flow(&table, 17, Some("a"));
        moved(&entry, 7, 9);
        let now = MIDNIGHT + 1000;
        ledger.sample(&table, now, 1000, false);
        let mut export = serde_json::to_value(ledger.export(&table)).unwrap();
        // Minute labels have no subject kind, even when they look like catalog IDs.
        export["history"]["contributions"][0]["17"]["service"] = serde_json::json!("example.com");
        for marked in [false, true] {
            if marked {
                export["atlas"] = true.into();
            }
            let next = Ledger::default();
            next.import(serde_json::from_value(export.clone()).unwrap());
            let minute = next.minute(MIDNIGHT, now);
            assert_eq!(minute.flows[0].service.as_deref(), Some("example.com"));
            assert_eq!(minute.flows[0].bytes, bytes(7, 9));
            assert!(minute.download_peak.is_some());
            assert!(minute.latest.is_none());
        }
    }

    #[test]
    fn one_busy_direction_cannot_evict_the_other_before_a_tick_or_at_minute_rollup() {
        for downloads in [true, false] {
            let (table, ledger) = (FlowTable::default(), Ledger::default());
            let rare = flow(&table, 1, Some("a"));
            let delta = if downloads { (7, 0) } else { (0, 7) };
            moved(&rare, delta.0, delta.1);
            ledger.finish(&table, &rare);
            let count = 3 * MINUTE_FLOWS as u64;
            for id in 2..=count + 1 {
                let short = flow(&table, id, Some("b"));
                if downloads {
                    moved(&short, 0, 1_000);
                } else {
                    moved(&short, 1_000, 0);
                }
                ledger.finish(&table, &short);
            }
            ledger.sample(&table, MIDNIGHT + 1000, 1000, false);
            let minute = ledger.minute(MIDNIGHT, MIDNIGHT + 1000);
            let peak = if downloads {
                minute.upload_peak
            } else {
                minute.download_peak
            };
            for rows in [
                &minute.flows,
                &minute.latest.unwrap().flows,
                &peak.unwrap().flows,
            ] {
                assert!(
                    rows.iter()
                        .any(|r| r.id == 1 && r.bytes == bytes(delta.0, delta.1))
                );
            }
            let mut sum = minute.other;
            for row in minute.flows {
                sum.add(row.bytes);
            }
            let total = if downloads {
                bytes(7, count * 1000)
            } else {
                bytes(count * 1000, 7)
            };
            assert_eq!(sum, total);
        }
    }

    #[test]
    fn minute_keeps_the_remainder_through_handover_and_overflow() {
        let (table, ledger) = (FlowTable::default(), Ledger::default());
        for id in 1..=MINUTE_FLOWS + 2 {
            let short = flow(&table, id as u64, None);
            moved(&short, 2, 3);
            ledger.finish(&table, &short);
        }
        ledger.sample(&table, MIDNIGHT + 1000, 1000, false);
        let mut export = serde_json::to_value(ledger.export(&table)).unwrap();
        let next = Ledger::default();
        next.import(serde_json::from_value(export.clone()).unwrap());
        next.absorb(&Totals {
            total: bytes(9, 6),
            ..Default::default()
        });
        let now = MIDNIGHT + 2000;
        next.sample(&table, now, 1000, false);
        let detail = next.minute(MIDNIGHT, now);
        assert_eq!(detail.flows.len(), MINUTE_FLOWS);
        assert_eq!(detail.other, bytes(13, 12));
        let mut sum = detail.other;
        for row in detail.flows {
            sum.add(row.bytes);
        }
        assert_eq!(detail.point.unwrap().total, sum);

        // A large download late in a busy minute still makes the cut.
        for id in 2000..=2000 + 2 * MINUTE_FLOWS {
            let short = flow(&table, id as u64, None);
            moved(&short, 1, 1);
            next.finish(&table, &short);
        }
        let late = flow(&table, 4000, None);
        moved(&late, 1, 100_000);
        next.sample(&table, now + 1000, 1000, false);
        let detail = next.minute(MIDNIGHT, now + 1000);
        assert_eq!(detail.flows.len(), MINUTE_FLOWS);
        assert_eq!(detail.flows.last().unwrap().bytes, bytes(1, 100_000));
        let mut sum = detail.other;
        for row in detail.flows {
            sum.add(row.bytes);
        }
        assert_eq!(detail.point.unwrap().total, sum);

        // An older kernel supplied minute totals but no contributions.
        export["history"]
            .as_object_mut()
            .unwrap()
            .remove("contributions");
        let old = Ledger::default();
        old.import(serde_json::from_value(export).unwrap());
        let detail = old.minute(MIDNIGHT, now);
        assert!(detail.flows.is_empty());
        assert_eq!(detail.point.unwrap().total, detail.other);
    }

    #[test]
    fn every_byte_is_counted_once() {
        let (table, ledger) = (FlowTable::default(), Ledger::default());
        let a = flow(&table, 1, Some("a"));
        let b = flow(&table, 2, Some("b"));
        moved(&a, 100, 1000);
        moved(&b, 5, 50);
        let s = ledger.sample(&table, MIDNIGHT + 1000, 1000, true);
        assert_eq!(s.point.total, bytes(105, 1050));
        assert_eq!(s.point.outbounds["a"], bytes(100, 1000));
        assert_eq!(s.point.time_ms, MIDNIGHT);
        assert_eq!(s.flows.len(), 2);
        assert_eq!(
            (s.flows[0].upload_rate, s.flows[0].download_rate),
            (100, 1000)
        );
        // Half a second's traffic, then the flow ends before the next sample.
        moved(&a, 7, 70);
        assert_eq!(a.rate(), bytes(100, 1000), "the speed is per interval");
        let (totals, active) = ledger.totals(&table);
        assert_eq!(totals.total, bytes(112, 1120), "stats see unsampled bytes");
        assert_eq!(active["a"], 1);
        assert_eq!(ledger.finish(&table, &a), bytes(107, 1070));
        moved(&b, 1, 1);
        let s = ledger.sample(&table, MIDNIGHT + 2000, 1000, true);
        assert_eq!(
            s.point.total,
            bytes(8, 71),
            "the ended flow's rest counts once"
        );
        assert_eq!(s.point.outbounds["a"], bytes(7, 70));
        assert_eq!(s.flows.iter().map(|f| f.id).collect::<Vec<_>>(), [2]);
        let (totals, active) = ledger.totals(&table);
        assert_eq!(totals.total, bytes(113, 1121));
        assert_eq!(totals.outbounds["a"], bytes(107, 1070));
        assert!(!active.contains_key("a"));
        // Idle flows report zero speed and are not listed.
        let s = ledger.sample(&table, MIDNIGHT + 3000, 1000, true);
        assert!(s.flows.is_empty() && s.point.total.is_zero());
        assert_eq!(b.rate(), bytes(0, 0));
    }

    #[test]
    fn datagram_legs_split_traffic_per_outbound() {
        let (table, ledger) = (FlowTable::default(), Ledger::default());
        let session = flow(&table, 1, None);
        for (outbound, n) in [("a", 10), ("b", 20)] {
            let leg = session.leg(&tag(outbound), TrafficRole::Proxy);
            assert!(Arc::ptr_eq(
                &leg,
                &session.leg(&tag(outbound), TrafficRole::Proxy)
            ));
            leg.up.fetch_add(n, Ordering::Relaxed);
            moved(&session, n, 0);
        }
        let (stats_total, stats) = ledger.outbound_stats(&table);
        assert_eq!(stats_total, bytes(30, 0));
        let summary: Vec<_> = stats
            .iter()
            .map(|s| (s.tag.as_str(), s.uploaded_bytes, s.active_flows))
            .collect();
        assert_eq!(summary, [("a", 10, 1), ("b", 20, 1)]);
        let s = ledger.sample(&table, MIDNIGHT + 500, 500, false);
        assert_eq!(s.point.outbounds["b"], bytes(20, 0));
        assert_eq!(session.rate(), bytes(60, 0), "speed scales to a second");
    }

    fn point(at: u64, up: u64) -> TrafficPoint {
        TrafficPoint {
            time_ms: at - 1000,
            interval_ms: 1000,
            total: bytes(up, 0),
            outbounds: [("a".to_string(), bytes(up, 0))].into(),
            peak_upload_rate: up,
            ..TrafficPoint::default()
        }
    }

    #[test]
    fn one_name_can_carry_several_roles_in_a_saved_quarter() {
        let table = FlowTable::default();
        let ledger = Ledger::default();
        for (id, role) in [
            (1, TrafficRole::Direct),
            (2, TrafficRole::Mesh),
            (3, TrafficRole::Proxy),
        ] {
            let f = flow(&table, id, None);
            f.attribute(&tag("same"), role);
            moved(&f, id, id * 10);
            ledger.finish(&table, &f);
            ledger.sample(&table, MIDNIGHT + id * 1000, 1000, false);
        }
        let bytes = serde_json::to_vec(&ledger.export(&table)).unwrap();
        let restored = Ledger::default();
        restored.import(serde_json::from_slice(&bytes).unwrap());
        let history = restored.history(&TrafficQuery {
            resolution: TrafficResolution::QuarterHour,
            since_ms: None,
            until_ms: None,
        });
        let point = &history.points[0];
        assert_eq!(point.outbounds["same"], point.total);
        assert_eq!(
            point.split,
            Some(TrafficSplit {
                direct: 11,
                mesh: 22,
                proxy: 33
            })
        );
    }

    #[test]
    fn coarser_points_keep_their_fastest_second() {
        let mut history = History::default();
        // One byte per second, but 500 in the 90th second and 300 in the 930th.
        for s in 1..=16 * 60 {
            let up = match s {
                90 => 500,
                930 => 300,
                _ => 1,
            };
            history.record(&point(MIDNIGHT + s * 1000, up), MIDNIGHT + s * 1000);
        }
        let peaks = |resolution| -> Vec<u64> {
            let points = history.query(&TrafficQuery {
                resolution,
                ..TrafficQuery::default()
            });
            points.points.iter().map(|p| p.peak_upload_rate).collect()
        };
        let minutes = peaks(TrafficResolution::Minute);
        assert_eq!(minutes[..3], [1, 500, 1]);
        assert_eq!(minutes[14..], [1, 300]);
        assert_eq!(peaks(TrafficResolution::QuarterHour), [500, 300]);
        // A second's peak is its own speed, scaled to a second.
        let ledger = Ledger::new(History::default(), MIDNIGHT, Duration::from_secs(1));
        let table = FlowTable::default();
        let entry = flow(&table, 1, Some("a"));
        moved(&entry, 50, 200);
        let sample = ledger.sample(&table, MIDNIGHT + 500, 500, false);
        assert_eq!(
            (
                sample.point.peak_upload_rate,
                sample.point.peak_download_rate
            ),
            (100, 400)
        );
    }

    #[test]
    fn history_rolls_seconds_into_minutes_and_quarters() {
        let mut history = History::default();
        // 16 minutes of one byte per second, starting at midnight.
        let mut minutes_ended = 0;
        for s in 1..=16 * 60 {
            minutes_ended +=
                u64::from(history.record(&point(MIDNIGHT + s * 1000, 1), MIDNIGHT + s * 1000));
        }
        assert_eq!(minutes_ended, 15, "the 16th minute is still running");
        let seconds = history.query(&TrafficQuery::default());
        assert_eq!(seconds.points.len(), SECOND_POINTS);
        let minutes = history.query(&TrafficQuery {
            resolution: TrafficResolution::Minute,
            ..TrafficQuery::default()
        });
        assert_eq!(minutes.points.len(), 16);
        assert!(
            minutes.points[..15]
                .iter()
                .all(|p| p.total.uploaded_bytes == 60 && p.interval_ms == MINUTE_MS && !p.partial)
        );
        let last = minutes.points.last().unwrap();
        assert!(last.partial && last.total.uploaded_bytes == 60 && last.interval_ms == MINUTE_MS);
        let quarters = history.query(&TrafficQuery {
            resolution: TrafficResolution::QuarterHour,
            ..TrafficQuery::default()
        });
        let summary: Vec<_> = quarters
            .points
            .iter()
            .map(|p| (p.time_ms - MIDNIGHT, p.total.uploaded_bytes, p.partial))
            .collect();
        assert_eq!(summary, [(0, 900, false), (QUARTER_MS, 60, true)]);
        assert_eq!(quarters.points[0].outbounds["a"].uploaded_bytes, 900);
        // A time range selects points by their start.
        let range = history.query(&TrafficQuery {
            resolution: TrafficResolution::Minute,
            since_ms: Some(MIDNIGHT + 2 * MINUTE_MS),
            until_ms: Some(MIDNIGHT + 4 * MINUTE_MS),
        });
        assert_eq!(range.points.len(), 2);
        // Over an hour, only the last 60 minutes and the running one remain.
        for s in 16 * 60 + 1..=80 * 60 {
            history.record(&point(MIDNIGHT + s * 1000, 1), MIDNIGHT + s * 1000);
        }
        let minutes = history.query(&TrafficQuery {
            resolution: TrafficResolution::Minute,
            ..TrafficQuery::default()
        });
        assert_eq!(minutes.points.len(), MINUTE_POINTS + 1);
        assert_eq!(minutes.points[0].time_ms, MIDNIGHT + 19 * MINUTE_MS);
    }

    #[test]
    fn quarters_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::default();
        let table = FlowTable::default();
        let f = flow(&table, 1, Some("a"));
        // Traffic in two quarters: 00:14 and 00:20.
        for (at, n) in [(14 * MINUTE_MS, 5), (20 * MINUTE_MS, 7)] {
            moved(&f, n, 0);
            ledger.sample(&table, MIDNIGHT + at, 1000, false);
        }
        ledger.save(dir.path()).unwrap();
        // Restarted later in the same quarter: it continues.
        let (history, warning) = History::load(dir.path(), MIDNIGHT + 25 * MINUTE_MS);
        assert!(warning.is_none());
        let ledger = Ledger::new(history, MIDNIGHT + 25 * MINUTE_MS, Duration::from_secs(1));
        let table = FlowTable::default();
        let f = flow(&table, 1, Some("a"));
        moved(&f, 1, 0);
        ledger.sample(&table, MIDNIGHT + 25 * MINUTE_MS, 1000, false);
        let quarters = ledger.history(&TrafficQuery {
            resolution: TrafficResolution::QuarterHour,
            ..TrafficQuery::default()
        });
        let summary: Vec<_> = quarters
            .points
            .iter()
            .map(|p| (p.time_ms - MIDNIGHT, p.total.uploaded_bytes, p.partial))
            .collect();
        assert_eq!(summary, [(0, 5, false), (QUARTER_MS, 8, true)]);
        // Two days later everything is too old.
        ledger.save(dir.path()).unwrap();
        let (history, _) = History::load(dir.path(), MIDNIGHT + 49 * 3_600_000);
        assert!(history.quarter_points().is_empty());
        // An unreadable file is reported and ignored.
        std::fs::write(dir.path().join(TRAFFIC_FILE), b"{").unwrap();
        let (history, warning) = History::load(dir.path(), MIDNIGHT);
        assert!(warning.is_some() && history.quarter_points().is_empty());
    }

    fn of(history: &History, resolution: TrafficResolution) -> Vec<TrafficPoint> {
        history
            .query(&TrafficQuery {
                resolution,
                ..TrafficQuery::default()
            })
            .points
    }

    #[test]
    fn hours_add_up_the_quarters_across_hours_and_midnight() {
        let mut history = History::default();
        // 22:30 to 01:20 across midnight, a point every 10 seconds whose
        // size and peak depend on the minute.
        let start = MIDNIGHT - 90 * MINUTE_MS;
        let mut hours_ended = 0;
        for s in (10..=170 * 60).step_by(10) {
            let at = start + s * 1000;
            let up = 1 + (s / 60) % 7;
            let mut p = point(at, up);
            p.time_ms = at - 10_000;
            p.interval_ms = 10_000;
            p.split = Some(TrafficSplit {
                direct: up,
                ..TrafficSplit::default()
            });
            history.record(&p, at);
            hours_ended += u64::from(history.hours_dirty);
            history.hours_dirty = false;
        }
        assert_eq!(hours_ended, 3, "23:00, 00:00 and 01:00 ended an hour");
        let quarters = of(&history, TrafficResolution::QuarterHour);
        let hours = of(&history, TrafficResolution::Hour);
        let starts: Vec<_> = hours.iter().map(|p| p.time_ms).collect();
        assert_eq!(
            starts,
            [
                MIDNIGHT - 2 * HOUR_MS,
                MIDNIGHT - HOUR_MS,
                MIDNIGHT,
                MIDNIGHT + HOUR_MS
            ]
        );
        for hour in &hours {
            let inside: Vec<_> = quarters
                .iter()
                .filter(|q| q.time_ms / HOUR_MS * HOUR_MS == hour.time_ms)
                .collect();
            let up: u64 = inside.iter().map(|q| q.total.uploaded_bytes).sum();
            assert_eq!(hour.total.uploaded_bytes, up);
            assert_eq!(hour.outbounds["a"].uploaded_bytes, up);
            assert_eq!(hour.split.unwrap().direct, up);
            let peak = inside.iter().map(|q| q.peak_upload_rate).max().unwrap();
            assert_eq!(hour.peak_upload_rate, peak);
        }
        let (last, done) = hours.split_last().unwrap();
        assert!(done.iter().all(|p| !p.partial && p.interval_ms == HOUR_MS));
        assert!(last.partial && last.interval_ms == 20 * MINUTE_MS);
        // The first hour only has its last half hour.
        assert_eq!(hours[0].total.uploaded_bytes, {
            let q = &quarters[..2];
            q[0].total.uploaded_bytes + q[1].total.uploaded_bytes
        });
        // A day from local midnight in a whole-hour zone sums the hours.
        let day: u64 = hours[2..].iter().map(|p| p.total.uploaded_bytes).sum();
        let from_quarters: u64 = quarters
            .iter()
            .filter(|q| q.time_ms >= MIDNIGHT)
            .map(|q| q.total.uploaded_bytes)
            .sum();
        assert_eq!(day, from_quarters);
    }

    #[test]
    fn hours_survive_restarts_and_rebuild_from_quarters() {
        let dir = tempfile::tempdir().unwrap();
        let table = FlowTable::default();
        let ledger = Ledger::new(History::default(), MIDNIGHT, Duration::from_secs(1));
        let f = flow(&table, 1, Some("a"));
        // 00:10 and 00:50: no hour ended, so no file of hours yet.
        for (at, n) in [(10 * MINUTE_MS, 5), (50 * MINUTE_MS, 7)] {
            moved(&f, n, 1);
            ledger.sample(&table, MIDNIGHT + at, 1000, false);
        }
        ledger.save(dir.path()).unwrap();
        assert!(!dir.path().join(HOURS_FILE).exists());
        // 01:05 ends the first hour, which is saved.
        moved(&f, 11, 0);
        ledger.sample(&table, MIDNIGHT + 65 * MINUTE_MS, 1000, false);
        ledger.save(dir.path()).unwrap();
        assert!(dir.path().join(HOURS_FILE).exists());
        let hours = |ledger: &Ledger| -> Vec<(u64, u64, bool)> {
            ledger
                .history(&TrafficQuery {
                    resolution: TrafficResolution::Hour,
                    ..TrafficQuery::default()
                })
                .points
                .iter()
                .map(|p| (p.time_ms - MIDNIGHT, p.total.uploaded_bytes, p.partial))
                .collect()
        };
        assert_eq!(hours(&ledger), [(0, 12, false), (HOUR_MS, 11, true)]);

        // Restarted in the same hour: the running one continues from the
        // quarters.
        let now = MIDNIGHT + 70 * MINUTE_MS;
        let (history, warning) = History::load(dir.path(), now);
        assert!(warning.is_none());
        let ledger = Ledger::new(history, now, Duration::from_secs(1));
        let table = FlowTable::default();
        let f = flow(&table, 1, Some("a"));
        moved(&f, 2, 0);
        ledger.sample(&table, now, 1000, false);
        assert_eq!(hours(&ledger), [(0, 12, false), (HOUR_MS, 13, true)]);
        ledger.save(dir.path()).unwrap();

        // Restarted hours later: the hour that was running is rebuilt.
        let now = MIDNIGHT + 5 * HOUR_MS;
        let (history, _) = History::load(dir.path(), now);
        let ledger = Ledger::new(history, now, Duration::from_secs(1));
        assert_eq!(hours(&ledger), [(0, 12, false), (HOUR_MS, 13, false)]);
        // It is saved with the next save, and both are still there after
        // the quarters are gone.
        ledger.save(dir.path()).unwrap();
        let (history, _) = History::load(dir.path(), MIDNIGHT + 30 * 24 * HOUR_MS);
        assert!(history.quarter_points().is_empty());
        let summary: Vec<_> = history
            .hour_points()
            .iter()
            .map(|p| (p.time_ms - MIDNIGHT, p.total.uploaded_bytes))
            .collect();
        assert_eq!(summary, [(0, 12), (HOUR_MS, 13)]);
        // An unreadable file of hours is reported; the quarters still load.
        std::fs::write(dir.path().join(HOURS_FILE), b"[").unwrap();
        let (history, warning) = History::load(dir.path(), MIDNIGHT + 70 * MINUTE_MS);
        assert!(warning.is_some());
        assert_eq!(history.quarter_points().len(), 3);
        assert_eq!(history.hour_points().len(), 2, "rebuilt from the quarters");
    }

    #[test]
    fn hours_older_than_35_days_are_dropped() {
        let mut history = History::default();
        // One point an hour for 36 days.
        let days = 36;
        for h in 1..=days * 24 {
            let at = MIDNIGHT + h * HOUR_MS;
            history.record(&point(at, 1), at);
        }
        let now = MIDNIGHT + days * 24 * HOUR_MS;
        let hours = history.hour_points();
        assert_eq!(hours.len(), HOUR_POINTS + 1, "35 days and the running hour");
        let oldest = now - HOUR_MS - HOUR_POINTS as u64 * HOUR_MS;
        assert_eq!(hours[0].time_ms, oldest);
        // After a pause, those older than 35 days before the new hour go too.
        let later = now + 10 * 24 * HOUR_MS;
        history.record(&point(later, 1), later);
        let hours = history.hour_points();
        assert!(hours[0].time_ms >= later - HOUR_MS - HOUR_POINTS as u64 * HOUR_MS);
        assert_eq!(hours.len(), HOUR_POINTS - 10 * 24 + 2);
        // Loading drops them too.
        let dir = tempfile::tempdir().unwrap();
        history.hours_dirty = true;
        let ledger = Ledger::new(history, later, Duration::from_secs(1));
        ledger.save(dir.path()).unwrap();
        let (loaded, _) = History::load(dir.path(), later + 20 * 24 * HOUR_MS);
        let hours = loaded.hour_points();
        let current = later + 20 * 24 * HOUR_MS - HOUR_MS;
        assert!(!hours.is_empty());
        assert!(
            hours
                .iter()
                .all(|p| p.time_ms >= current - HOUR_POINTS as u64 * HOUR_MS)
        );
        assert_eq!(hours.len(), HOUR_POINTS - 30 * 24 + 1);
    }

    #[test]
    fn nothing_to_save_without_traffic() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = Ledger::default();
        ledger.sample(&FlowTable::default(), MIDNIGHT + 1000, 1000, false);
        ledger.save(dir.path()).unwrap();
        assert!(!dir.path().join(TRAFFIC_FILE).exists());
    }

    #[tokio::test(start_paused = true)]
    async fn samples_follow_the_period() {
        let start = Instant::now();
        let wall = move || MIDNIGHT + start.elapsed().as_millis() as u64;
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = calls.clone();
        let stop = Arc::new(AtomicU64::new(0));
        let stopped = stop.clone();
        let sampler = tokio::spawn(every(
            Duration::from_secs(1),
            wall,
            move |now, elapsed| {
                seen.lock().unwrap().push((now - MIDNIGHT, elapsed));
                if stopped.load(Ordering::Relaxed) == 0 {
                    Next::Continue
                } else {
                    Next::Stop
                }
            },
            |_| unreachable!("never rests"),
            std::future::pending,
        ));
        tokio::time::sleep(Duration::from_millis(3500)).await;
        assert_eq!(
            *calls.lock().unwrap(),
            [(1000, 1000), (2000, 1000), (3000, 1000)]
        );
        // The sampler stops at the first call after it is told to.
        tokio::time::sleep(Duration::from_millis(700)).await;
        stop.store(1, Ordering::Relaxed);
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(sampler.is_finished());
        assert_eq!(calls.lock().unwrap().len(), 5);
    }

    /// Bytes moved at these times (milliseconds from the start).
    const BURSTS: [(u64, u64); 6] = [
        (500, 100),
        (2500, 50),
        (600_700, 10),
        (601_200, 5),
        (601_900, 7),
        (3_000_300, 1),
    ];
    const END_MS: u64 = 3_100_400;

    fn all_points(ledger: &Ledger) -> Vec<Vec<TrafficPoint>> {
        [
            TrafficResolution::Second,
            TrafficResolution::Minute,
            TrafficResolution::QuarterHour,
        ]
        .into_iter()
        .map(|resolution| {
            ledger
                .history(&TrafficQuery {
                    resolution,
                    ..TrafficQuery::default()
                })
                .points
        })
        .collect()
    }

    /// The history of a sampler that rests while nothing moves is the same
    /// as that of one sampling every second.
    #[tokio::test(start_paused = true)]
    async fn a_resting_sampler_fills_the_same_history() {
        let dir = tempfile::tempdir().unwrap();
        // Every second.
        let steady = Ledger::new(History::default(), MIDNIGHT, Duration::from_secs(1));
        let steady_table = FlowTable::default();
        let f = flow(&steady_table, 1, Some("a"));
        for second in 1..=END_MS / 1000 {
            for (_, n) in BURSTS
                .iter()
                .filter(|(at, _)| (second - 1) * 1000 < *at && *at <= second * 1000)
            {
                moved(&f, *n, 0);
            }
            steady.sample(&steady_table, MIDNIGHT + second * 1000, 1000, false);
        }
        steady
            .close(&steady_table, MIDNIGHT + END_MS, dir.path())
            .unwrap();

        // Resting.
        let start = Instant::now();
        let ledger = Arc::new(Ledger::new(
            History::default(),
            MIDNIGHT,
            Duration::from_secs(1),
        ));
        let table = Arc::new(FlowTable::default());
        let f = flow(&table, 1, Some("a"));
        let samples = Arc::new(AtomicU64::new(0));
        let sampler = tokio::spawn({
            let (ledger, table, samples) = (ledger.clone(), table.clone(), samples.clone());
            let pulse = ledger.pulse.clone();
            let filler = ledger.clone();
            every(
                Duration::from_secs(1),
                move || MIDNIGHT + start.elapsed().as_millis() as u64,
                move |now, elapsed| {
                    samples.fetch_add(1, Ordering::Relaxed);
                    let sample = ledger.sample(&table, now, elapsed, false);
                    if ledger.may_rest(&table, &sample, || false) {
                        Next::Rest
                    } else {
                        Next::Continue
                    }
                },
                move |ticks| {
                    filler.fill(ticks);
                },
                move || {
                    let pulse = pulse.clone();
                    async move { pulse.woken().await }
                },
            )
        });
        for (at, n) in BURSTS {
            tokio::time::sleep_until(start + Duration::from_millis(at)).await;
            Counter {
                bytes: &f.traffic.up,
                pulse: &ledger.pulse,
            }
            .add(n);
        }
        tokio::time::sleep_until(start + Duration::from_millis(END_MS)).await;
        ledger.close(&table, MIDNIGHT + END_MS, dir.path()).unwrap();
        sampler.abort();

        assert!(
            samples.load(Ordering::Relaxed) < 20,
            "the sampler rested: {} samples",
            samples.load(Ordering::Relaxed)
        );
        assert_eq!(all_points(&ledger), all_points(&steady));
        let quarters = &all_points(&ledger)[2];
        assert_eq!(
            quarters.iter().map(|p| p.total.uploaded_bytes).sum::<u64>(),
            173
        );
    }

    #[test]
    fn a_long_rest_fills_only_what_is_kept() {
        let ledger = Ledger::new(History::default(), MIDNIGHT, Duration::from_secs(1));
        // A week of nothing.
        ledger.fill(7 * 24 * 3600);
        assert_eq!(
            ledger.last_ms.load(Ordering::Relaxed),
            MIDNIGHT + 7 * 24 * 3_600_000
        );
        let points = all_points(&ledger);
        assert_eq!(points[0].len(), SECOND_POINTS);
        assert!(points[2].len() <= QUARTER_POINTS + 1);
        assert!(points.iter().flatten().all(|p| p.total.is_zero()));
    }

    #[test]
    fn the_first_byte_wakes_a_resting_sampler() {
        let (table, ledger) = (FlowTable::default(), Ledger::default());
        let f = flow(&table, 1, Some("a"));
        let sample = ledger.sample(&table, MIDNIGHT + 1000, 1000, false);
        assert!(ledger.may_rest(&table, &sample, || false));
        assert!(ledger.pulse.is_dormant());
        // Bytes counted without a beat (as if they raced the sampler's
        // decision) keep it awake.
        let sample = ledger.sample(&table, MIDNIGHT + 2000, 1000, false);
        moved(&f, 1, 0);
        assert!(!ledger.may_rest(&table, &sample, || false));
        assert!(!ledger.pulse.is_dormant());
        ledger.sample(&table, MIDNIGHT + 3000, 1000, false);
        let sample = ledger.sample(&table, MIDNIGHT + 4000, 1000, false);
        assert!(ledger.may_rest(&table, &sample, || false));
        Counter {
            bytes: &f.traffic.up,
            pulse: &ledger.pulse,
        }
        .add(1);
        assert!(!ledger.pulse.is_dormant(), "the beat woke it");
    }
}
