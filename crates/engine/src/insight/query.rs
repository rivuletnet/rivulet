//! `insight.services`, `insight.history` and `insight.export`.
use super::{
    ANSWER, FAILURE_STAGES, HOUR_MS, Hour, Insight, KEEP_MS, Key, MIN_SAMPLES, SCALE, SLOT_MS,
    STAGES, Slot, Stages, Stats, Subject, Tally, Transport,
    codec::Reader,
    hist::{self, Hist},
    judge, reference, store,
};
use rivulet_control::types::{
    InsightCounts, InsightExport, InsightExportCurrent, InsightExportCursor, InsightExportEntry,
    InsightExportHistograms, InsightExportHour, InsightExportKey, InsightExportSlot,
    InsightFailureReference, InsightFailureWeight, InsightFailures, InsightHistogram,
    InsightHistory, InsightHistoryQuery, InsightKey, InsightPoint, InsightReference, InsightRow,
    InsightSeries, InsightServices, InsightStage, InsightStageSummary, InsightSubjectKind, Network,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    sync::Arc,
};

pub(crate) const WIRE_STAGES: [InsightStage; STAGES] = [
    InsightStage::Resolve,
    InsightStage::Connect,
    InsightStage::Tls,
    InsightStage::NodeRtt,
    InsightStage::Site,
    InsightStage::FirstDownload,
];

/// The stage by its number, [`ANSWER`] included.
pub(super) fn wire_stage(stage: usize) -> InsightStage {
    WIRE_STAGES
        .get(stage)
        .copied()
        .unwrap_or(InsightStage::Answer)
}

/// Aggregates of the reference per export page.
const REFERENCE_PAGE: usize = 64;

// History and flow filters accept only a name. Storage and export retain
// the raw ID. Escape the prefix itself so the mapping stays one-to-one.
fn service_prefix(id: &str) -> &'static str {
    const PREFIX: &str = "service:";
    if id.starts_with(PREFIX) || (id.contains('.') && !id.contains(':')) {
        PREFIX
    } else {
        ""
    }
}

pub(crate) fn escape_service(id: &mut String) {
    id.insert_str(0, service_prefix(id));
}

pub(crate) fn service_matches(id: &str, selector: &str) -> bool {
    selector.strip_prefix(service_prefix(id)) == Some(id)
}

pub(crate) fn wire_key(key: &Key) -> InsightKey {
    InsightKey {
        network: key.network.to_string(),
        kind: match key.subject {
            Subject::Service(_) => InsightSubjectKind::Service,
            Subject::Domain(_) => InsightSubjectKind::Domain,
            Subject::NoDomain => InsightSubjectKind::NoDomain,
            Subject::Other => InsightSubjectKind::Other,
            Subject::Server(_) => InsightSubjectKind::Server,
        },
        name: key.subject.name().map(|n| n.to_string()),
        outbound: key.outbound.as_ref().map(|o| o.to_string()),
        family: key.family.wire(),
        transport: match key.transport {
            Transport::Any => None,
            Transport::Tcp => Some(Network::Tcp),
            Transport::Udp => Some(Network::Udp),
        },
    }
}

/// Failed flows by stage, those with any.
pub(crate) fn failure_counts(failures: &[u64; 5]) -> Vec<InsightFailures> {
    FAILURE_STAGES
        .iter()
        .zip(failures)
        .filter(|(_, n)| **n > 0)
        .map(|(stage, flows)| InsightFailures {
            stage: *stage,
            flows: *flows,
        })
        .collect()
}

/// The weights of failed flows by stage: counts divided by `scale`.
fn failure_weights(failures: &[u64; 5], scale: u32) -> Vec<InsightFailureWeight> {
    FAILURE_STAGES
        .iter()
        .zip(failures)
        .filter(|(_, n)| **n > 0)
        .map(|(stage, n)| InsightFailureWeight {
            stage: *stage,
            flows: *n as f64 / f64::from(scale),
        })
        .collect()
}

pub(super) fn counts(stats: &Stats) -> InsightCounts {
    InsightCounts {
        flows: stats.flows,
        failed: stats.failed(),
        failures: failure_counts(&stats.failures),
        uploaded_bytes: stats.up,
        downloaded_bytes: stats.down,
    }
}

pub(super) fn summaries(
    stages: &Stages,
    reference: impl Fn(usize) -> Option<InsightReference>,
) -> Vec<InsightStageSummary> {
    (0..STAGES)
        .filter_map(|i| {
            let hist = stages.get(i)?;
            Some(InsightStageSummary {
                stage: WIRE_STAGES[i],
                samples: hist.total(),
                median_ms: hist.quantile(0.5)?,
                p90_ms: hist.quantile(0.9)?,
                reference: reference(i),
            })
        })
        .collect()
}

/// The usual times `hist` holds, in sixteenths of a sample; none with fewer
/// than [`MIN_SAMPLES`].
fn reference_of(hist: &Hist) -> Option<InsightReference> {
    let samples = hist.total();
    (samples >= MIN_SAMPLES * u64::from(SCALE)).then(|| InsightReference {
        samples: Some(samples as f64 / f64::from(SCALE)),
        p10_ms: hist.quantile(0.1),
        median_ms: hist.quantile(0.5),
        p90_ms: hist.quantile(0.9),
    })
}

/// What is usual over several aggregates together.
pub(super) fn merged<'a>(tallies: impl IntoIterator<Item = &'a Tally>) -> Tally {
    let mut sum = Tally::default();
    for tally in tallies {
        sum.merge(tally, 1);
    }
    sum
}

/// The usual times of `stage`.
pub(super) fn reference(usual: &Tally, stage: usize) -> Option<InsightReference> {
    reference_of(usual.stages.get(stage)?)
}

/// The usual failure rate, of enough flows.
pub(super) fn failure_reference(usual: &Tally) -> Option<f64> {
    usual
        .enough()
        .then(|| judge::rate(usual.failed(), usual.flows))
}

fn histogram(stage: InsightStage, hist: &Hist, scale: u32) -> Option<InsightHistogram> {
    let (first, counts) = hist.run()?;
    Some(InsightHistogram {
        stage,
        first_bucket: first as u32,
        counts: counts
            .iter()
            .map(|&c| f64::from(c) / f64::from(scale))
            .collect(),
    })
}

fn histograms(stages: &Stages, scale: u32) -> Vec<InsightHistogram> {
    (0..STAGES)
        .filter_map(|i| histogram(WIRE_STAGES[i], stages.get(i)?, scale))
        .collect()
}

/// `tally` of `key`, its counts divided by `scale`.
fn export_tally(key: &Key, tally: &Tally, scale: u32) -> InsightExportHistograms {
    let weight = |count: u64| count as f64 / f64::from(scale);
    let mut histograms = histograms(&tally.stages, scale);
    histograms.extend(histogram(wire_stage(ANSWER), &tally.answer, scale));
    InsightExportHistograms {
        key: wire_key(key),
        flows: weight(tally.flows),
        failures: failure_weights(&tally.failures, scale),
        histograms,
        segments: weight(tally.segments),
        lost: weight(tally.lost),
    }
}

fn export_slot(slot: &Slot) -> InsightExportSlot {
    let mut entries: Vec<_> = slot.entries.iter().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    InsightExportSlot {
        start_ms: slot.start_ms,
        entries: entries
            .into_iter()
            .map(|(key, stats)| InsightExportEntry {
                key: wire_key(key),
                counts: counts(stats),
                histograms: histograms(&stats.stages, 1),
            })
            .collect(),
        lookups: slot.lookups.export(),
    }
}

fn export_hour(hour: &Hour) -> InsightExportHour {
    let mut entries: Vec<_> = hour.entries.iter().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    InsightExportHour {
        local_hour: hour.local_hour,
        entries: entries
            .into_iter()
            .map(|(key, tally)| export_tally(key, tally, 1))
            .collect(),
    }
}

/// One series of `insight.history`: its intervals and the aggregates they
/// merge, for their references.
#[derive(Default)]
struct Series {
    points: BTreeMap<u64, Stats>,
    keys: BTreeSet<Key>,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

impl Insight {
    /// What is usual for the aggregates `want` takes: the reference, and the
    /// hours not merged into it yet. Counts are sixteenths of a sample.
    /// Reads a file.
    pub(super) fn usual_tallies(
        &self,
        want: impl Fn(&Key) -> bool,
    ) -> io::Result<BTreeMap<Key, Tally>> {
        // While an hour is merged it is in neither place.
        let _files = self.files.lock().unwrap();
        let mut usual: BTreeMap<Key, Tally> = reference::read(&self.dir)?
            .into_iter()
            .filter(|(key, _)| want(key))
            .map(|(key, record)| (key, record.tally))
            .collect();
        let state = self.state.lock().unwrap();
        for hour in state.unsaved_hours.iter().chain([&state.hour]) {
            for (key, tally) in hour.entries.iter().filter(|(key, _)| want(key)) {
                usual.entry(key.clone()).or_default().merge(tally, SCALE);
            }
        }
        Ok(usual)
    }

    /// Calls `take` with every aggregate passing `want` of the intervals
    /// starting in `since..until`, in memory or saved.
    pub(super) fn slots_in(
        &self,
        since: u64,
        until: u64,
        want: &dyn Fn(&Key) -> bool,
        take: &mut dyn FnMut(u64, Key, Stats),
    ) -> io::Result<()> {
        let _files = self.files.lock().unwrap();
        let in_range = |start: u64| (since..until).contains(&start);
        {
            let state = self.state.lock().unwrap();
            for slot in state.unsaved_slots.iter().chain([&state.slot]) {
                if !in_range(slot.start_ms) {
                    continue;
                }
                for (key, stats) in &slot.entries {
                    if want(key) {
                        take(slot.start_ms, key.clone(), stats.clone());
                    }
                }
            }
        }
        if until <= since {
            return Ok(());
        }
        for hour in since / HOUR_MS..=(until - 1) / HOUR_MS {
            let bytes = store::read_slots(&self.dir, hour)?;
            store::visit_slots(Reader::new(&bytes), &mut |start, key, stats| {
                if in_range(start) && want(&key) {
                    take(start, key, store::decode_stats(stats)?);
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    /// `insight.services` at `now_ms`, on `network` or else `current`.
    pub fn services(
        &self,
        network: Option<String>,
        current: Option<String>,
        now_ms: u64,
    ) -> io::Result<InsightServices> {
        self.tick(now_ms);
        let network = network.or(current);
        let slot = now_ms - now_ms % SLOT_MS;
        let since = slot.saturating_sub(2 * SLOT_MS);
        let mut aggregates: BTreeMap<Key, Stats> = BTreeMap::new();
        if let Some(network) = &network {
            self.slots_in(
                since,
                slot + SLOT_MS,
                &|key| &*key.network == network.as_str(),
                &mut |_, key, stats| aggregates.entry(key).or_default().merge(&stats),
            )?;
        }
        let usual = self
            .usual_tallies(|key| aggregates.contains_key(key))
            .unwrap_or_default();
        let troubles = self.states();
        let rows = aggregates
            .iter()
            .map(|(key, stats)| {
                let usual = usual.get(key);
                let (states, slow) = troubles.get(key).cloned().unwrap_or_default();
                let domain = match &key.subject {
                    Subject::Domain(name) => Some(name.to_string()),
                    _ => None,
                };
                let mut wire = wire_key(key);
                if matches!(key.subject, Subject::Service(_))
                    && let Some(name) = &mut wire.name
                {
                    escape_service(name);
                }
                InsightRow {
                    key: wire,
                    domain,
                    site_name: None,
                    counts: counts(stats),
                    failure_rate: judge::rate(stats.failed(), stats.flows),
                    reference_failure_rate: usual.and_then(failure_reference),
                    stages: summaries(&stats.stages, |i| reference(usual?, i)),
                    states,
                    slower_stages: (0..=ANSWER)
                        .filter(|stage| slow & 1 << stage != 0)
                        .map(wire_stage)
                        .collect(),
                }
            })
            .collect();
        Ok(InsightServices {
            network,
            since_ms: since,
            until_ms: now_ms,
            rows,
            ways: Vec::new(),
            sites: Vec::new(),
            activity: Vec::new(),
            activity_truncated: false,
        })
    }

    /// `insight.history` at `now_ms`; `current` is the current network.
    pub fn history(
        &self,
        query: &InsightHistoryQuery,
        current: Option<String>,
        now_ms: u64,
    ) -> io::Result<InsightHistory> {
        if query.service.is_none() && query.outbound.is_none() {
            return Err(invalid("insight.history needs a service or an outbound"));
        }
        let network = query.network.clone().or(current);
        let since = query
            .since_ms
            .unwrap_or(0)
            .max(now_ms.saturating_sub(KEEP_MS));
        let until = query.until_ms.unwrap_or(u64::MAX).min(now_ms + SLOT_MS);
        let by_outbound = query.service.is_some() && query.outbound.is_none();
        let mut series: BTreeMap<Option<Arc<str>>, Series> = BTreeMap::new();
        if let Some(network) = &network {
            let want = |key: &Key| {
                &*key.network == network.as_str()
                    && query.service.as_deref().is_none_or(|s| match &key.subject {
                        Subject::Service(id) => service_matches(id, s),
                        Subject::Domain(name) => name.as_ref() == s,
                        Subject::NoDomain | Subject::Other | Subject::Server(_) => false,
                    })
                    && query
                        .outbound
                        .as_deref()
                        .is_none_or(|o| key.outbound.as_deref() == Some(o))
            };
            self.slots_in(since, until, &want, &mut |start, key, stats| {
                let outbound = if by_outbound {
                    key.outbound.clone()
                } else {
                    None
                };
                let s = series.entry(outbound).or_default();
                s.points.entry(start).or_default().merge(&stats);
                s.keys.insert(key);
            })?;
        }
        let wanted: BTreeSet<&Key> = series.values().flat_map(|s| &s.keys).collect();
        let usual = self
            .usual_tallies(|key| wanted.contains(key))
            .unwrap_or_default();
        Ok(InsightHistory {
            network,
            series: series
                .into_iter()
                .map(|(outbound, s)| {
                    let usual = merged(s.keys.iter().filter_map(|key| usual.get(key)));
                    let failing = failure_reference(&usual);
                    let point = |(&start_ms, stats): (&u64, &Stats)| InsightPoint {
                        start_ms,
                        counts: counts(stats),
                        stages: summaries(&stats.stages, |i| reference(&usual, i)),
                        failure_reference: failing.map(|rate| InsightFailureReference { rate }),
                        failing_more: failing.is_some_and(|rate| {
                            judge::failing_more(stats.failed(), stats.flows, rate)
                        }),
                    };
                    InsightSeries {
                        outbound: outbound.map(|o| o.to_string()),
                        points: s.points.iter().map(point).collect(),
                    }
                })
                .collect(),
        })
    }

    /// A page of `insight.export` at `now_ms`.
    pub fn export(
        &self,
        after: Option<&InsightExportCursor>,
        now_ms: u64,
    ) -> io::Result<InsightExport> {
        let _files = self.files.lock().unwrap();
        let mut page = InsightExport {
            bucket_bounds_ms: Vec::new(),
            current: None,
            slots: Vec::new(),
            reference: Vec::new(),
            next: None,
        };
        let oldest = now_ms.saturating_sub(KEEP_MS) / HOUR_MS;
        let hours: Vec<u64> = store::slot_hours(&self.dir)?
            .into_iter()
            .filter(|&h| h >= oldest)
            .collect();
        let hour_after = |after: Option<u64>| {
            hours
                .iter()
                .copied()
                .find(|&h| after.is_none_or(|a| h * HOUR_MS > a))
        };
        let (hour, reference_from) = match after {
            None => {
                page.bucket_bounds_ms = (0..=hist::BUCKETS)
                    .map(|i| {
                        if i < hist::BUCKETS {
                            hist::lower_ms(i)
                        } else {
                            hist::upper_ms(i - 1)
                        }
                    })
                    .collect();
                let state = self.state.lock().unwrap();
                page.current = Some(InsightExportCurrent {
                    slots: state
                        .unsaved_slots
                        .iter()
                        .chain([&state.slot])
                        .filter(|s| !s.is_empty())
                        .map(export_slot)
                        .collect(),
                    hours: state
                        .unsaved_hours
                        .iter()
                        .chain([&state.hour])
                        .filter(|h| !h.entries.is_empty())
                        .map(export_hour)
                        .collect(),
                });
                (hour_after(None), None)
            }
            Some(InsightExportCursor {
                reference_keys: Some(from),
                ..
            }) => (None, Some(*from as usize)),
            Some(InsightExportCursor {
                hour_ms: Some(at), ..
            }) => (hour_after(Some(*at)), None),
            Some(_) => return Err(invalid("an empty cursor")),
        };
        let reference_from = match hour {
            Some(hour) => {
                let bytes = store::read_slots(&self.dir, hour)?;
                let mut slots: BTreeMap<u64, Slot> = BTreeMap::new();
                let mut records = Reader::new(&bytes);
                while !records.is_empty() {
                    let (mut routes, mut lookups) = Default::default();
                    let rest = (&mut routes, &mut lookups);
                    let start = store::visit_slot(
                        records.record()?,
                        Some(rest),
                        &mut |start, key, stats| {
                            let slot = slots.entry(start).or_insert_with(|| Slot::new(start));
                            slot.entries
                                .entry(key)
                                .or_default()
                                .merge(&store::decode_stats(stats)?);
                            Ok(())
                        },
                    )?;
                    let slot = slots.entry(start).or_insert_with(|| Slot::new(start));
                    slot.lookups.merge(lookups);
                }
                page.slots = slots.values().map(export_slot).collect();
                page.next = Some(match hour_after(Some(hour * HOUR_MS)) {
                    Some(_) => InsightExportCursor {
                        hour_ms: Some(hour * HOUR_MS),
                        reference_keys: None,
                    },
                    None => InsightExportCursor {
                        hour_ms: None,
                        reference_keys: Some(0),
                    },
                });
                None
            }
            None => reference_from.or(Some(0)),
        };
        if let Some(from) = reference_from {
            let usual = reference::read(&self.dir)?;
            page.next = (usual.len() > from + REFERENCE_PAGE).then(|| InsightExportCursor {
                hour_ms: None,
                reference_keys: Some((from + REFERENCE_PAGE) as u32),
            });
            page.reference = usual
                .iter()
                .skip(from)
                .take(REFERENCE_PAGE)
                .map(|(key, record)| InsightExportKey {
                    last_ms: record.last_ms,
                    usual: export_tally(key, &record.tally, SCALE),
                })
                .collect();
        }
        Ok(page)
    }
}
