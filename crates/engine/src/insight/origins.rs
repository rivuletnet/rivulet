//! `insight.origins` and `insight.apps`: the origin rows of the hour and
//! day layers.
//!
//! An origin fails more on a network when its failures there, against the
//! other origins' there together (the kernel's own excepted, and those
//! beyond an hour's rows included), meet the rule of a finding of failing
//! more, with at least [`judge::MORE_FLOWS`] flows of the others to
//! compare with. One that reached most of the sites it went to does not:
//! what fails is a site of its or two, however often it tries them again.
//! `insight.apps` reads the `app` origins the same way; the
//! rest of the flows, but the kernel's, are its unknown ones.
use super::{
    HOUR_MS, Insight, OpenFlows,
    hours::{self},
    judge,
    nodes::At,
    query::failure_counts,
    rollups::{CountRow, VisitRow},
};
use crate::flows::origin::UNKNOWN_PROCESS;
use rivulet_control::types::{
    FlowOriginKind, InsightApp, InsightAppFailingMore, InsightAppPoint, InsightApps,
    InsightAppsQuery, InsightCondition, InsightCounts, InsightOrigin, InsightOriginSite,
    InsightOrigins, InsightOriginsQuery,
};
use std::{
    collections::{BTreeMap, HashMap},
    io,
    sync::Arc,
};

/// Days a period spans at most.
const MAX_DAYS: u64 = super::nodes::MAX_DAYS as u64;
/// Origins or targets listed when the query does not say.
pub(super) const LIMIT: u32 = 20;

/// Flows, failures by stage and bytes, as they add up.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Counts {
    pub flows: u64,
    pub failures: [u64; 5],
    pub up: u64,
    pub down: u64,
}

impl Counts {
    pub fn add(&mut self, row: &CountRow) {
        self.flows += u64::from(row.flows);
        for (a, b) in self.failures.iter_mut().zip(row.failures) {
            *a += u64::from(b);
        }
        self.up += row.up;
        self.down += row.down;
    }
    pub fn merge(&mut self, other: &Counts) {
        self.flows += other.flows;
        for (a, b) in self.failures.iter_mut().zip(other.failures) {
            *a += b;
        }
        self.up += other.up;
        self.down += other.down;
    }
    pub fn failed(&self) -> u64 {
        self.failures.iter().sum()
    }
    pub fn bytes(&self) -> u64 {
        self.up.saturating_add(self.down)
    }
    pub fn wire(&self) -> InsightCounts {
        InsightCounts {
            flows: self.flows,
            failed: self.failed(),
            failures: failure_counts(&self.failures),
            uploaded_bytes: self.up,
            downloaded_bytes: self.down,
        }
    }
}

pub(super) fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

/// The period of a query at `now_ms`: 24 hours up to now unless it says
/// otherwise, at most 35 days.
pub(super) fn period(
    since_ms: Option<u64>,
    until_ms: Option<u64>,
    now_ms: u64,
) -> io::Result<(u64, u64)> {
    let until = until_ms.unwrap_or(now_ms);
    let since = since_ms.unwrap_or_else(|| until.saturating_sub(24 * HOUR_MS));
    if since > until {
        return Err(invalid("since_ms is after until_ms"));
    }
    if until - since > MAX_DAYS * 24 * HOUR_MS {
        return Err(invalid("the period is longer than 35 days"));
    }
    Ok((since, until))
}

/// An origin's network, kind and key (none for those beyond an hour's
/// rows).
type Who = (Arc<str>, FlowOriginKind, Option<Arc<str>>);

/// The sites an origin went to on a network, by key, and whether anything
/// came from each.
type Reached = BTreeMap<String, bool>;

/// What the origin rows of a period add up to.
#[derive(Default)]
struct Read {
    by: BTreeMap<Who, Counts>,
    /// For the origin asked for, by hour or day: its start and whether it
    /// is a day.
    series: BTreeMap<(u64, bool), Counts>,
    /// The sites each origin went to, by key.
    sites: BTreeMap<(FlowOriginKind, Arc<str>), BTreeMap<String, VisitRow>>,
    reached: BTreeMap<(Arc<str>, FlowOriginKind, Arc<str>), Reached>,
    incomplete: bool,
}

/// An origin's flows and the networks it fails more on.
#[derive(Default)]
struct Summed {
    counts: Counts,
    failing_more: Vec<InsightAppFailingMore>,
}

/// Named origins by kind and key.
type Named = BTreeMap<(FlowOriginKind, Arc<str>), Summed>;

impl Read {
    /// Each named origin's flows across networks, with the networks it
    /// fails more on, and the rows beyond an hour's of each kind. Flows of
    /// no known process are of several, so that nothing is said of them.
    fn sum(&self) -> (Named, HashMap<FlowOriginKind, Counts>) {
        // Each network's flows together, the kernel's own excepted, to
        // compare an origin with the rest.
        let mut networks: HashMap<&Arc<str>, Counts> = HashMap::new();
        for ((network, kind, _), counts) in &self.by {
            if *kind != FlowOriginKind::Rivulet {
                networks.entry(network).or_default().merge(counts);
            }
        }
        let mut named = Named::new();
        let mut others: HashMap<FlowOriginKind, Counts> = HashMap::new();
        for ((network, kind, key), counts) in &self.by {
            let Some(key) = key else {
                others.entry(*kind).or_default().merge(counts);
                continue;
            };
            let summed = named.entry((*kind, key.clone())).or_default();
            summed.counts.merge(counts);
            let mut all = networks.get(network).copied().unwrap_or_default();
            if *kind == FlowOriginKind::Rivulet {
                // Compared with every other flow there.
                all.merge(counts);
            }
            let (failed, flows) = (counts.failed(), counts.flows);
            let others_flows = all.flows - flows;
            let others_failed = all.failed() - failed;
            // One without a name for where it went is judged by its flows.
            let who = (network.clone(), *kind, key.clone());
            let gets_through = self.reached.get(&who).is_some_and(|sites| {
                sites.values().filter(|reached| **reached).count() * 2 > sites.len()
            });
            let known = *kind != FlowOriginKind::System || **key != *UNKNOWN_PROCESS;
            if known
                && !gets_through
                && others_flows >= judge::MORE_FLOWS
                && judge::failing_more(failed, flows, judge::rate(others_failed, others_flows))
            {
                summed.failing_more.push(InsightAppFailingMore {
                    network: network.to_string(),
                    failed,
                    flows,
                    others_failed,
                    others_flows,
                });
            }
        }
        (named, others)
    }
}

impl Insight {
    /// The origin rows of the period on `network` (all when none), with
    /// the series of `of`; those of the flows `open` now too when the
    /// period reaches now.
    fn read_origins(
        &self,
        (since, until): (u64, u64),
        network: Option<&str>,
        of: Option<(FlowOriginKind, &str)>,
        now_ms: u64,
        open: OpenFlows<'_>,
    ) -> Read {
        let offset_s = (self.offset)(now_ms);
        let first = hours::local_day(since, offset_s) - 1;
        let last = hours::local_day(until, offset_s) + 1;
        let wanted = |n: &str| network.is_none_or(|w| w == n);
        let in_period = |at: &At| (since..until).contains(&at.start_ms);
        let mut read = Read::default();
        let open = (since..=until)
            .contains(&now_ms)
            .then_some((open, super::OpenRows::Origins));
        self.layer_tables_open(
            first,
            last,
            now_ms,
            &in_period,
            open,
            &mut |table, at, _| {
                read.incomplete |= table.dropped > 0;
                for ((n, kind, key), row) in table.origins.iter() {
                    let Some(network) = table.networks.get(usize::from(*n)) else {
                        continue;
                    };
                    if !wanted(network) {
                        continue;
                    }
                    if let (Some((k, id)), Some(key)) = (of, key)
                        && k == *kind
                        && id == &**key
                    {
                        read.series
                            .entry((at.start_ms, at.hour.is_none()))
                            .or_default()
                            .add(row);
                    }
                    read.by
                        .entry((network.clone(), *kind, key.clone()))
                        .or_default()
                        .add(row);
                }
                for ((n, kind, key, domain), row) in table.visits.iter() {
                    if let Some(network) = table.networks.get(usize::from(*n))
                        && wanted(network)
                    {
                        *read
                            .reached
                            .entry((network.clone(), *kind, key.clone()))
                            .or_default()
                            .entry(crate::sites::key_of(domain).to_owned())
                            .or_default() |= row.down > 0;
                        read.sites
                            .entry((*kind, key.clone()))
                            .or_default()
                            .entry(crate::sites::key_of(domain).to_owned())
                            .or_default()
                            .merge(row);
                    }
                }
            },
        );
        read
    }

    /// `insight.origins` at `now_ms`, with the flows `open` now.
    pub fn origins(
        &self,
        query: &InsightOriginsQuery,
        now_ms: u64,
        open: OpenFlows<'_>,
    ) -> io::Result<InsightOrigins> {
        let (since, until) = period(query.since_ms, query.until_ms, now_ms)?;
        let mut out = InsightOrigins {
            at_ms: now_ms,
            since_ms: since,
            until_ms: until,
            supported: self.origins_supported(),
            reason: None,
            origins: Vec::new(),
            other: None,
            incomplete: false,
        };
        if !out.supported {
            out.reason = Some("process_platform_unsupported".into());
            return Ok(out);
        }
        let read = self.read_origins(
            (since, until),
            query.network_id.as_deref(),
            None,
            now_ms,
            open,
        );
        let wanted = |kind: &FlowOriginKind| query.kind.is_none_or(|k| k == *kind);
        let (named, others) = read.sum();
        let mut other = None::<Counts>;
        for (_, counts) in others.iter().filter(|(k, _)| wanted(k)) {
            other.get_or_insert_default().merge(counts);
        }
        let mut origins: Vec<((FlowOriginKind, Arc<str>), Summed)> =
            named.into_iter().filter(|((k, _), _)| wanted(k)).collect();
        origins.sort_by(|(a_key, a), (b_key, b)| {
            (b.counts.bytes(), b.counts.flows)
                .cmp(&(a.counts.bytes(), a.counts.flows))
                .then_with(|| a_key.cmp(b_key))
        });
        let limit = query.limit.unwrap_or(LIMIT) as usize;
        for (_, rest) in origins.drain(limit.min(origins.len())..) {
            other.get_or_insert_default().merge(&rest.counts);
        }
        out.origins = origins
            .into_iter()
            .map(|((kind, key), summed)| InsightOrigin {
                kind,
                key: key.to_string(),
                name: (kind == FlowOriginKind::App)
                    .then(|| crate::process::app_name(&key))
                    .flatten(),
                counts: summed.counts.wire(),
                failing_more: summed.failing_more,
                sites: if query.sites {
                    read.sites
                        .get(&(kind, key.clone()))
                        .map(origin_sites)
                        .unwrap_or_default()
                } else {
                    Vec::new()
                },
            })
            .collect();
        out.other = other.map(|o| o.wire());
        out.incomplete = read.incomplete;
        Ok(out)
    }

    /// `insight.apps` at `now_ms`: the `app` origins, with the flows
    /// `open` now.
    pub fn apps(
        &self,
        query: &InsightAppsQuery,
        now_ms: u64,
        open: OpenFlows<'_>,
    ) -> io::Result<InsightApps> {
        let (since, until) = period(query.since_ms, query.until_ms, now_ms)?;
        let mut out = InsightApps {
            series: None,
            at_ms: now_ms,
            since_ms: since,
            until_ms: until,
            supported: self.origins_supported(),
            reason: None,
            apps: Vec::new(),
            other: None,
            unknown: InsightCounts::default(),
            incomplete: false,
        };
        if !out.supported {
            out.reason = Some("process_platform_unsupported".into());
            return Ok(out);
        }
        let of = query.app.as_deref().map(|app| (FlowOriginKind::App, app));
        let read = self.read_origins((since, until), query.network.as_deref(), of, now_ms, open);
        let (named, others) = read.sum();
        let mut unknown = Counts::default();
        for (kind, counts) in &others {
            if !matches!(kind, FlowOriginKind::App | FlowOriginKind::Rivulet) {
                unknown.merge(counts);
            }
        }
        let mut apps: Vec<(u64, InsightApp)> = Vec::new();
        for ((kind, key), summed) in named {
            match kind {
                FlowOriginKind::App => apps.push((
                    summed.counts.bytes(),
                    InsightApp {
                        app: key.to_string(),
                        counts: summed.counts.wire(),
                        failing_more: summed.failing_more,
                    },
                )),
                FlowOriginKind::Rivulet => {}
                _ => unknown.merge(&summed.counts),
            }
        }
        apps.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.app.cmp(&b.1.app)));
        if query.app.is_some() {
            out.series = Some(
                read.series
                    .iter()
                    .map(|((start_ms, daily), counts)| InsightAppPoint {
                        start_ms: *start_ms,
                        daily: *daily,
                        counts: counts.wire(),
                    })
                    .collect(),
            );
        }
        out.apps = apps.into_iter().map(|(_, a)| a).collect();
        out.other = others.get(&FlowOriginKind::App).map(Counts::wire);
        out.unknown = unknown.wire();
        out.incomplete = read.incomplete;
        Ok(out)
    }
}

/// The sites of an origin, most bytes first; the caller knows how each is
/// doing.
fn origin_sites(sites: &BTreeMap<String, VisitRow>) -> Vec<InsightOriginSite> {
    let mut out: Vec<(&String, &VisitRow)> = sites.iter().collect();
    out.sort_by(|a, b| b.1.bytes().cmp(&a.1.bytes()).then_with(|| a.0.cmp(b.0)));
    out.into_iter()
        .map(|(site, row)| InsightOriginSite {
            site: crate::sites::site(site),
            condition: InsightCondition::Fine,
            flows: u64::from(row.flows),
            uploaded_bytes: row.up,
            downloaded_bytes: row.down,
        })
        .collect()
}

#[cfg(test)]
mod tests;
