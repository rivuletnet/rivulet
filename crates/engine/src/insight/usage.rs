//! What a period's traffic was, by site and by outbound (`insight.sites`,
//! `insight.site`, `insight.outbound_usage` and the counts of
//! `insight.overview`), from the rows of the hour and day layers and the
//! flows open now.
//!
//! **Now** is the latest stretch with enough samples to give a median
//! ([`ENOUGH`]): the last quarter of an hour by the five-minute intervals
//! when the period reaches now and that has them, else the latest hours or
//! days that do ([`Times`]). What a running problem is about needs only as
//! many as the problem was judged on, and counts from its start, so that
//! the number shown beside a problem is the problem's.
//!
//! **Usual** is what the judgements compare with
//! ([`Insight::usual_tallies`]); what that does not hold falls back to the
//! same rows from the week before the stretch of now.
use super::{
    CONNECTED_STAGE, HOUR_MS, Insight, KEEP_MS, Key, MIN_SAMPLES, NODE_STAGE, OpenFlows, OpenRows,
    RESPONSE_STAGE, SITE_STAGE, SLOT_MS, Stages, Subject, WINDOW_SLOTS,
    hist::Hist,
    hours::{self, HOUR_DAYS, Renames, Table},
    judge::MIN_STAGE_SAMPLES,
    nodes::{At, Context},
    origins::{Counts, period},
    rollups::{TargetRow, VisitRow},
};
use crate::sites;
use rivulet_control::types::{
    FlowOriginKind, FlowTargetKind, InsightAppBytes, InsightCondition, InsightCurve,
    InsightCurvePoint, InsightLeg, InsightMeasure, InsightOutboundUsage, InsightOutboundUsageQuery,
    InsightOutboundUse, InsightSegment, InsightSiteDetail, InsightSiteOutbound, InsightSiteQuery,
    InsightSiteUsage, InsightSites, InsightSitesQuery,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    hash::Hash,
    io,
    sync::Arc,
};

/// Samples a median needs.
pub(super) const ENOUGH: u64 = MIN_SAMPLES;
/// Samples it needs for what a running problem is about: as many as the
/// problem was judged on.
pub(super) const ENOUGH_HELD: u64 = MIN_STAGE_SAMPLES;
const DAY_MS: u64 = 24 * HOUR_MS;
/// How far before a period's end the rows are read, for what was usual.
const BEFORE_MS: u64 = 7 * DAY_MS;
/// How far back the intervals of a running problem are read.
const HELD_MS: u64 = 2 * HOUR_MS;
/// A period that ends this shortly before now reaches it: a client's "now"
/// is a moment old when the query arrives.
const NOW_MS: u64 = 60_000;
/// Sites listed when the query does not say.
const SITES: u32 = 100;

/// What a running problem says of a site or an outbound.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Held {
    pub condition: InsightCondition,
    pub problem: u64,
    pub since_ms: u64,
    pub slow_in: Option<InsightLeg>,
}

/// The sites (by key) and outbounds running problems affect.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Holding {
    pub sites: BTreeMap<String, Held>,
    pub outbounds: BTreeMap<String, Held>,
}

impl Holding {
    /// Adds what a problem says of `what`; the worst stands.
    pub fn add(of: &mut BTreeMap<String, Held>, what: String, held: Held) {
        let worst = |c: InsightCondition| match c {
            InsightCondition::Fine => 0,
            InsightCondition::Slow => 1,
            InsightCondition::Failing => 2,
        };
        if of
            .get(&what)
            .is_none_or(|had| worst(held.condition) > worst(had.condition))
        {
            of.insert(what, held);
        }
    }
}

/// How bad a condition is, the worst first.
fn badness(held: Option<&Held>) -> u8 {
    match held.map(|h| h.condition) {
        Some(InsightCondition::Failing) => 0,
        Some(InsightCondition::Slow) => 1,
        _ => 2,
    }
}

/// The period of a query, its ends moved out to whole hours or local days.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Span {
    pub since: u64,
    pub until: u64,
    pub now: u64,
    offset_s: i32,
}

/// `ms` moved back to the start of its local step of `step` milliseconds.
fn floor(ms: u64, step: u64, offset_s: i32) -> u64 {
    let local = ms as i64 + i64::from(offset_s) * 1000;
    u64::try_from(ms as i64 - local.rem_euclid(step as i64)).unwrap_or(0)
}

impl Span {
    /// Whether it reaches now, so that the running hour and the open flows
    /// belong to it.
    pub fn reaches_now(&self) -> bool {
        self.until.saturating_add(NOW_MS) >= self.now
    }
    /// Whether `at` starts before its end; the running hour does, even at
    /// its very first moment.
    fn started(&self, at: &At) -> bool {
        at.start_ms < self.until || (self.reaches_now() && at.start_ms <= self.now)
    }
    fn covers(&self, at: &At) -> bool {
        self.started(at) && at.end_ms() > self.since
    }
}

/// The samples of a time over a period: the latest stretch that has
/// enough, and those before it. Takes them in any order.
#[derive(Debug, Default)]
pub(super) struct Times {
    /// By the start of the hour or day.
    latest: BTreeMap<u64, Hist>,
    samples: u64,
    before: Hist,
}

impl Times {
    fn add(&mut self, start_ms: u64, in_period: bool, hist: &Hist) {
        if hist.is_empty() {
            return;
        }
        if !in_period {
            self.before.merge(hist, 1);
            return;
        }
        self.samples += hist.total();
        self.latest.entry(start_ms).or_default().merge(hist, 1);
        while let Some(oldest) = self.latest.first_entry()
            && self.samples - oldest.get().total() >= ENOUGH
        {
            let hist = oldest.remove();
            self.samples -= hist.total();
            self.before.merge(&hist, 1);
        }
    }
    /// The time now, or `recent` when that has enough samples, against
    /// `usual` or else what came before.
    fn measure(
        &self,
        recent: Option<&Recent>,
        stage: usize,
        usual: Option<&Hist>,
    ) -> InsightMeasure {
        let recent = recent.and_then(|r| Some((r, r.stages.get(stage)?)));
        let usual = usual.or(Some(&self.before));
        if let Some((r, hist)) = recent
            && hist.total() >= r.needs
        {
            return measure(hist, r.needs, r.since_ms, usual);
        }
        let mut now = Hist::default();
        for hist in self.latest.values() {
            now.merge(hist, 1);
        }
        let from = self.latest.keys().next().copied().unwrap_or(0);
        measure(&now, ENOUGH, from, usual)
    }
}

/// The median of `now`, given from `needs` samples on, against `usual`,
/// given from [`ENOUGH`] on.
pub(crate) fn measure(
    now: &Hist,
    needs: u64,
    from_ms: u64,
    usual: Option<&Hist>,
) -> InsightMeasure {
    let samples = now.total();
    let enough = samples >= needs;
    let usual = usual.filter(|h| h.total() >= ENOUGH);
    InsightMeasure {
        samples,
        enough,
        now_ms: now.quantile(0.5).filter(|_| enough),
        from_ms: (samples > 0).then_some(from_ms),
        usual_ms: usual.and_then(|h| h.quantile(0.5)),
        usual_low_ms: usual.and_then(|h| h.quantile(0.1)),
        usual_high_ms: usual.and_then(|h| h.quantile(0.9)),
    }
}

/// The five-minute intervals up to now of an object.
struct Recent {
    since_ms: u64,
    /// Samples a median of them needs.
    needs: u64,
    stages: Stages,
}

/// The stage that belongs to the site: connecting directly, or the node
/// reaching it.
fn site_stage(direct: bool) -> usize {
    if direct { CONNECTED_STAGE } else { SITE_STAGE }
}

/// The stage a time through an outbound is taken from: one round trip to
/// the node, or connecting directly.
pub(super) fn outbound_stage(direct: bool) -> usize {
    if direct { CONNECTED_STAGE } else { NODE_STAGE }
}

/// A site's flows through an outbound.
#[derive(Default)]
struct Through {
    counts: Counts,
    /// The latest hour or day it had flows in, and how many.
    last: (u64, u32),
    stage: Times,
    response: Times,
    processing: Times,
}

impl Through {
    fn add(&mut self, row: &TargetRow, at: &At, in_period: bool) {
        if in_period {
            self.counts.add(&row.counts);
            let flows = row.counts.flows;
            match at.start_ms.cmp(&self.last.0) {
                std::cmp::Ordering::Greater => self.last = (at.start_ms, flows),
                std::cmp::Ordering::Equal => self.last.1 += flows,
                std::cmp::Ordering::Less => {}
            }
        }
        self.stage.add(at.start_ms, in_period, &row.stage);
        self.response.add(at.start_ms, in_period, &row.response);
        self.processing.add(at.start_ms, in_period, &row.processing);
    }
}

/// A site by outbound (none for flows whose node was replaced).
type Ways = BTreeMap<Option<String>, Through>;

/// A site and an outbound.
type Way = (String, String);

#[derive(Default)]
struct SitesRead {
    sites: BTreeMap<String, Ways>,
    /// The bytes of each domain, by site; for one site only.
    domains: BTreeMap<Arc<str>, u64>,
    apps: BTreeMap<(FlowOriginKind, Arc<str>), VisitRow>,
    other: Option<Counts>,
    incomplete: bool,
}

/// What is asked of the sites.
struct Wanted<'a> {
    network: Option<&'a str>,
    outbound: Option<&'a str>,
    site: Option<&'a str>,
}

/// The outbound the site's latest flows went through, and its flows
/// altogether.
fn latest(ways: &Ways) -> (Option<&str>, Counts) {
    let mut sum = Counts::default();
    let mut last = None::<(&(u64, u32), &str)>;
    for (outbound, through) in ways {
        sum.merge(&through.counts);
        if let Some(outbound) = outbound
            && through.counts.flows > 0
            && last.is_none_or(|(l, _)| through.last > *l)
        {
            last = Some((&through.last, outbound));
        }
    }
    (last.map(|(_, o)| o), sum)
}

/// What the times of sites through outbounds are put beside.
struct Beside {
    usual: HashMap<Way, Stages>,
    nodes: HashMap<String, Stages>,
    recent: HashMap<Way, Recent>,
    recent_nodes: HashMap<String, Recent>,
}

impl Beside {
    /// The parts of the way of a site through `outbound`, and the whole.
    fn times(
        &self,
        site: &str,
        outbound: &str,
        direct: bool,
        through: Option<&Through>,
        node: Option<&Times>,
    ) -> (InsightMeasure, Vec<InsightSegment>) {
        let none = Through::default();
        let through = through.unwrap_or(&none);
        let way = (site.to_owned(), outbound.to_owned());
        let usual = |stage| self.usual.get(&way).and_then(|s: &Stages| s.get(stage));
        let recent = self.recent.get(&way);
        let response = through
            .response
            .measure(recent, RESPONSE_STAGE, usual(RESPONSE_STAGE));
        let mut segments = Vec::new();
        let mut add = |leg, time: InsightMeasure| {
            if time.samples > 0 {
                segments.push(InsightSegment { leg, time });
            }
        };
        if !direct {
            let no_times = Times::default();
            add(
                InsightLeg::Node,
                node.unwrap_or(&no_times).measure(
                    self.recent_nodes.get(outbound),
                    NODE_STAGE,
                    self.nodes.get(outbound).and_then(|s| s.get(NODE_STAGE)),
                ),
            );
        }
        let stage = site_stage(direct);
        add(
            InsightLeg::Site,
            through.stage.measure(recent, stage, usual(stage)),
        );
        // The intervals do not keep it.
        add(
            InsightLeg::Processing,
            through.processing.measure(None, 0, None),
        );
        (response, segments)
    }
}

/// Whether a time is clearly longer than usual.
pub(super) fn clearly_slow(time: &InsightMeasure) -> bool {
    matches!((time.now_ms, time.usual_ms, time.usual_high_ms), (Some(now), Some(usual), Some(high))
        if now > high && super::judge::clearly_slower(now, usual))
}

/// The part that alone is clearly slower than usual.
fn slow_segment(segments: &[InsightSegment]) -> Option<InsightLeg> {
    let mut slow = segments.iter().filter(|s| clearly_slow(&s.time));
    match (slow.next(), slow.next()) {
        (Some(one), None) => Some(one.leg),
        _ => None,
    }
}

/// How a site could go, for comparing outbounds.
#[derive(Clone, Debug, Default)]
pub(crate) struct Choices {
    /// The outbound its next flow takes, as far as its latest ones tell.
    pub current: Option<String>,
    /// The group that carries it.
    pub group: Option<String>,
    /// The group's members, as the nodes they lead to.
    pub members: Vec<String>,
    /// Whether each outbound carries UDP.
    pub udp: HashMap<String, bool>,
}

/// What a period had, counted (`insight.overview`).
#[derive(Debug, Default)]
pub(crate) struct Totals {
    pub flows: u64,
    pub sites: u64,
    pub apps: Option<u64>,
    pub outbounds: u64,
    /// The times to the router asked for, before the moment asked for.
    pub router: Hist,
    pub incomplete: bool,
}

impl Insight {
    /// The period of a query, its ends moved out to what is kept: whole
    /// hours in the last [`HOUR_DAYS`] days, local days before.
    pub(crate) fn span(
        &self,
        since_ms: Option<u64>,
        until_ms: Option<u64>,
        now: u64,
    ) -> io::Result<Span> {
        let (since, until) = period(since_ms, until_ms, now)?;
        let offset_s = (self.offset)(now);
        let hourly = now.saturating_sub(HOUR_DAYS as u64 * DAY_MS);
        let step = |ms: u64| if ms >= hourly { HOUR_MS } else { DAY_MS };
        let until = until.min(now);
        let end = floor(until, step(until), offset_s);
        let until = if end < until {
            end + step(until)
        } else {
            until
        };
        Ok(Span {
            since: floor(since, step(since), offset_s).min(until),
            until: until.min(now),
            now,
            offset_s,
        })
    }

    /// Visits the period and the week before its end. When the period
    /// reaches now, include the requested rows of the open flows.
    fn period_tables(
        &self,
        span: &Span,
        rows: OpenRows,
        open: OpenFlows<'_>,
        visit: &mut dyn FnMut(&Table, &At, bool, &Renames),
    ) {
        let low = span.since.min(span.until.saturating_sub(BEFORE_MS));
        self.layer_tables_open(
            hours::local_day(low, span.offset_s) - 1,
            hours::local_day(span.until, span.offset_s) + 1,
            span.now,
            &|at| span.started(at) && at.end_ms() > low,
            span.reaches_now().then_some((open, rows)),
            &mut |table, at, renames| visit(table, at, span.covers(at), renames),
        );
    }

    fn read_sites(
        &self,
        span: &Span,
        wanted: &Wanted<'_>,
        open: OpenFlows<'_>,
    ) -> (SitesRead, BTreeMap<String, Times>) {
        let mut read = SitesRead::default();
        let mut nodes: BTreeMap<String, Times> = BTreeMap::new();
        let rows = if wanted.site.is_some() {
            OpenRows::Site
        } else {
            OpenRows::Targets
        };
        self.period_tables(span, rows, open, &mut |table, at, in_period, renames| {
            // Renames up to the first kept one may be missing.
            let complete_from = match renames.list.first() {
                Some(first) if renames.dropped > 0 => first.at_ms,
                _ => 0,
            };
            read.incomplete |= in_period && (table.dropped > 0 || at.start_ms < complete_from);
            let on = |n: u16| {
                table
                    .networks
                    .get(usize::from(n))
                    .is_some_and(|n| wanted.network.is_none_or(|w| w == &**n))
            };
            let current = |o: &Option<Arc<str>>| {
                o.as_deref()
                    .and_then(|o| renames.current(o, at.start_ms))
                    .map(str::to_owned)
            };
            let through =
                |o: &Option<String>| wanted.outbound.is_none_or(|w| o.as_deref() == Some(w));
            for ((n, target, outbound), row) in table.targets.iter() {
                if !on(*n) {
                    continue;
                }
                let outbound = current(outbound);
                if !through(&outbound) {
                    continue;
                }
                let Some((FlowTargetKind::Domain, domain)) = target else {
                    if in_period {
                        read.other.get_or_insert_default().add(&row.counts);
                    }
                    continue;
                };
                let site = sites::key_of(domain);
                if wanted.site.is_some_and(|w| w != site) {
                    continue;
                }
                if in_period && wanted.site.is_some() {
                    *read.domains.entry(domain.clone()).or_default() +=
                        row.counts.up.saturating_add(row.counts.down);
                }
                if !read.sites.contains_key(site) {
                    read.sites.insert(site.to_owned(), Ways::new());
                }
                read.sites
                    .get_mut(site)
                    .expect("just added")
                    .entry(outbound)
                    .or_default()
                    .add(row, at, in_period);
            }
            if let Some(site) = wanted.site {
                for ((n, outbound, _), row) in table.flows.iter() {
                    if on(*n)
                        && let Some(outbound) = current(outbound)
                    {
                        nodes.entry(outbound).or_default().add(
                            at.start_ms,
                            in_period,
                            &row.stages[2],
                        );
                    }
                }
                for ((n, kind, origin, domain), row) in table.visits.iter() {
                    if in_period && on(*n) && sites::key_of(domain) == site {
                        read.apps
                            .entry((*kind, origin.clone()))
                            .or_default()
                            .merge(row);
                    }
                }
            }
        });
        // Those of the week before only.
        read.sites
            .retain(|_, ways| ways.values().any(|t| t.counts.flows > 0));
        (read, nodes)
    }

    /// What is usual for the aggregates taken together as `group` says.
    pub(super) fn usual<G: Eq + Hash>(
        &self,
        group: &dyn Fn(&Key) -> Option<G>,
    ) -> HashMap<G, Stages> {
        let mut out: HashMap<G, Stages> = HashMap::new();
        let usual = self.usual_tallies(|key| group(key).is_some());
        for (key, tally) in usual.unwrap_or_default() {
            if let Some(of) = group(&key) {
                out.entry(of).or_default().merge(&tally.stages, 1);
            }
        }
        out
    }

    /// The five-minute intervals up to now of the objects `group` names:
    /// the last quarter of an hour, or for one with a problem since then,
    /// from its start on.
    fn recent<G: Eq + Hash>(
        &self,
        now: u64,
        group: &dyn Fn(&Key) -> Option<G>,
        held: &dyn Fn(&G) -> Option<u64>,
        any_held: bool,
    ) -> io::Result<HashMap<G, Recent>> {
        let slot = now - now % SLOT_MS;
        let window = slot.saturating_sub((WINDOW_SLOTS as u64 - 1) * SLOT_MS);
        let first = if any_held {
            slot.saturating_sub(HELD_MS)
        } else {
            window
        };
        let mut out: HashMap<G, Recent> = HashMap::new();
        self.slots_in(
            first,
            slot + SLOT_MS,
            &|key| group(key).is_some(),
            &mut |start, key, stats| {
                let Some(of) = group(&key) else { return };
                let since = held(&of).map(|at| at.max(first));
                let from = since.map_or(window, |at| at - at % SLOT_MS);
                if start < from {
                    return;
                }
                out.entry(of)
                    .or_insert_with(|| Recent {
                        since_ms: from,
                        needs: if since.is_some() { ENOUGH_HELD } else { ENOUGH },
                        stages: Stages::default(),
                    })
                    .stages
                    .merge(&stats.stages, 1);
            },
        )?;
        Ok(out)
    }

    /// What the times of the sites `of` are put beside.
    fn beside(
        &self,
        span: &Span,
        network: Option<&str>,
        site: Option<&str>,
        holding: &Holding,
    ) -> io::Result<Beside> {
        let on = |key: &Key| network.is_none_or(|n| n == &*key.network);
        let way = |key: &Key| -> Option<Way> {
            let Subject::Domain(domain) = &key.subject else {
                return None;
            };
            let of = sites::key_of(domain);
            (on(key) && site.is_none_or(|s| s == of))
                .then(|| Some((of.to_owned(), key.outbound.as_deref()?.to_owned())))
                .flatten()
        };
        let node = |key: &Key| -> Option<String> {
            (site.is_some() && on(key))
                .then(|| Some(key.outbound.as_deref()?.to_owned()))
                .flatten()
        };
        let held_way = |(site, _): &Way| holding.sites.get(site).map(|h| h.since_ms);
        let held_node = |node: &String| holding.outbounds.get(node).map(|h| h.since_ms);
        let now = span.reaches_now();
        Ok(Beside {
            usual: self.usual(&way),
            nodes: if site.is_some() {
                self.usual(&node)
            } else {
                HashMap::new()
            },
            recent: if now {
                self.recent(span.now, &way, &held_way, !holding.sites.is_empty())?
            } else {
                HashMap::new()
            },
            recent_nodes: if now && site.is_some() {
                self.recent(span.now, &node, &held_node, !holding.outbounds.is_empty())?
            } else {
                HashMap::new()
            },
        })
    }

    /// `insight.sites` at `now`, with the flows `open` now.
    pub fn sites(
        &self,
        query: &InsightSitesQuery,
        ctx: &Context,
        holding: &Holding,
        now: u64,
        open: OpenFlows<'_>,
    ) -> io::Result<InsightSites> {
        let span = self.span(query.since_ms, query.until_ms, now)?;
        let wanted = Wanted {
            network: query.network_id.as_deref(),
            outbound: query.outbound.as_deref(),
            site: None,
        };
        let (read, _) = self.read_sites(&span, &wanted, open);
        let beside = self.beside(&span, wanted.network, None, holding)?;
        let mut other = read.other;
        let held = |site: &str| {
            span.reaches_now()
                .then(|| holding.sites.get(site))
                .flatten()
        };
        let mut rows: Vec<_> = read
            .sites
            .iter()
            .map(|(site, ways)| (site, ways, latest(ways)))
            .collect();
        rows.sort_by(|(a, _, (_, x)), (b, _, (_, y))| {
            badness(held(a))
                .cmp(&badness(held(b)))
                .then_with(|| (y.bytes(), y.flows).cmp(&(x.bytes(), x.flows)))
                .then_with(|| a.cmp(b))
        });
        let total = rows.len() as u64;
        let limit = query.limit.unwrap_or(SITES) as usize;
        for (_, _, (_, rest)) in rows.drain(limit.min(rows.len())..) {
            other.get_or_insert_default().merge(&rest);
        }
        Ok(InsightSites {
            at_ms: now,
            since_ms: span.since,
            until_ms: span.until,
            sites: rows
                .into_iter()
                .map(|(site, ways, (outbound, counts))| {
                    usage(site, ways, outbound, counts, held(site), &beside, ctx)
                })
                .collect(),
            total,
            other: other.map(|o| o.wire()),
            incomplete: read.incomplete,
        })
    }

    /// `insight.site` at `now`, compared through `choices`.
    pub fn site(
        &self,
        query: &InsightSiteQuery,
        ctx: &Context,
        holding: &Holding,
        choices: &Choices,
        now: u64,
        open: OpenFlows<'_>,
    ) -> io::Result<InsightSiteDetail> {
        let span = self.span(query.since_ms, query.until_ms, now)?;
        let site = sites::key_of(&query.site).to_owned();
        let wanted = Wanted {
            network: query.network_id.as_deref(),
            outbound: None,
            site: Some(&site),
        };
        let (read, nodes) = self.read_sites(&span, &wanted, open);
        let beside = self.beside(&span, wanted.network, Some(&site), holding)?;
        let none = Ways::new();
        let ways = read.sites.get(&site).unwrap_or(&none);
        let (went, counts) = latest(ways);
        let current = choices.current.as_deref().or(went);
        // What was found out about the way it went says nothing of another.
        let held = (span.reaches_now() && current == went)
            .then(|| holding.sites.get(&site))
            .flatten();
        // The current one, those used, then the group's other members.
        let mut used: Vec<(&str, Counts)> = ways
            .iter()
            .filter_map(|(o, t)| Some((o.as_deref()?, t.counts)))
            .filter(|(_, c)| c.flows > 0)
            .collect();
        used.sort_by(|(a, x), (b, y)| {
            (Some(*b) == current)
                .cmp(&(Some(*a) == current))
                .then_with(|| y.flows.cmp(&x.flows))
                .then_with(|| a.cmp(b))
        });
        let mut seen = HashSet::new();
        let mut slow_in = None;
        let outbounds = current
            .into_iter()
            .chain(used.iter().map(|(o, _)| *o))
            .chain(choices.members.iter().map(String::as_str))
            .filter(|o| seen.insert(*o))
            .map(|outbound| {
                let through = ways.get(&Some(outbound.to_owned()));
                let (response, segments) = beside.times(
                    &site,
                    outbound,
                    ctx.direct.contains(outbound),
                    through,
                    nodes.get(outbound),
                );
                let is_current = Some(outbound) == current;
                if is_current && let Some(held) = held {
                    slow_in = held.slow_in.or_else(|| slow_segment(&segments));
                }
                InsightSiteOutbound {
                    outbound: outbound.to_owned(),
                    current: is_current,
                    counts: through.map(|t| t.counts).unwrap_or_default().wire(),
                    response,
                    segments,
                    udp: choices.udp.get(outbound).copied(),
                    condition: holding
                        .outbounds
                        .get(outbound)
                        .map(|h| h.condition)
                        .unwrap_or_default(),
                }
            })
            .collect();
        let mut domains: Vec<(Arc<str>, u64)> = read.domains.into_iter().collect();
        domains.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let mut of_site = usage(&site, ways, current, counts, held, &beside, ctx);
        if current != went {
            of_site.condition = current
                .and_then(|o| holding.outbounds.get(o))
                .map(|h| h.condition)
                .unwrap_or_default();
        }
        Ok(InsightSiteDetail {
            at_ms: now,
            since_ms: span.since,
            until_ms: span.until,
            usage: of_site,
            domains: domains.into_iter().map(|(d, _)| d.to_string()).collect(),
            slow_in,
            outbounds,
            group: choices.group.clone(),
            // Which host to test, the flows say.
            test_target: String::new(),
            test_url: String::new(),
            apps: app_bytes(read.apps),
        })
    }

    /// `insight.outbound_usage` at `now`.
    pub fn outbound_usage(
        &self,
        query: &InsightOutboundUsageQuery,
        ctx: &Context,
        holding: &Holding,
        udp: &HashMap<String, bool>,
        now: u64,
        open: OpenFlows<'_>,
    ) -> io::Result<InsightOutboundUsage> {
        #[derive(Default)]
        struct Use {
            counts: Counts,
            times: Times,
            sites: BTreeSet<String>,
        }
        let span = self.span(query.since_ms, query.until_ms, now)?;
        let network = query.network_id.as_deref();
        let only = query.outbound.as_deref();
        let mut by: BTreeMap<String, Use> = BTreeMap::new();
        let mut points: BTreeMap<u64, (u64, Hist)> = BTreeMap::new();
        let mut incomplete = false;
        let rows = OpenRows::Targets;
        self.period_tables(&span, rows, open, &mut |table, at, in_period, renames| {
            incomplete |= in_period && table.dropped > 0;
            let on = |n: u16| {
                table
                    .networks
                    .get(usize::from(n))
                    .is_some_and(|n| network.is_none_or(|w| w == &**n))
            };
            let current = |o: &Option<Arc<str>>| {
                o.as_deref()
                    .and_then(|o| renames.current(o, at.start_ms))
                    .filter(|o| only.is_none_or(|w| w == *o))
                    .map(str::to_owned)
            };
            for ((n, outbound, _), row) in table.flows.iter() {
                if !on(*n) {
                    continue;
                }
                let Some(outbound) = current(outbound) else {
                    continue;
                };
                let hist = &row.stages[if ctx.direct.contains(&outbound) { 0 } else { 2 }];
                if in_period && only.is_some() {
                    points
                        .entry(at.start_ms)
                        .or_insert_with(|| (at.end_ms() - at.start_ms, Hist::default()))
                        .1
                        .merge(hist, 1);
                }
                let of = by.entry(outbound).or_default();
                if in_period {
                    of.counts.merge(&Counts {
                        flows: u64::from(row.flows),
                        failures: row.failures.map(u64::from),
                        up: row.up,
                        down: row.down,
                    });
                }
                of.times.add(at.start_ms, in_period, hist);
            }
            for ((n, target, outbound), _) in table.targets.iter() {
                if in_period
                    && on(*n)
                    && let Some((FlowTargetKind::Domain, domain)) = target
                    && let Some(outbound) = current(outbound)
                {
                    let site = sites::key_of(domain);
                    let sites = &mut by.entry(outbound).or_default().sites;
                    if !sites.contains(site) {
                        sites.insert(site.to_owned());
                    }
                }
            }
        });
        by.retain(|_, u| u.counts.flows > 0);
        let group = |key: &Key| -> Option<String> {
            let outbound = key.outbound.as_deref()?;
            (network.is_none_or(|n| n == &*key.network) && by.contains_key(outbound))
                .then(|| outbound.to_owned())
        };
        let usual = self.usual(&group);
        let recent = if span.reaches_now() {
            self.recent(
                now,
                &group,
                &|o| holding.outbounds.get(o).map(|h| h.since_ms),
                !holding.outbounds.is_empty(),
            )?
        } else {
            HashMap::new()
        };
        let held = |outbound: &str| {
            span.reaches_now()
                .then(|| holding.outbounds.get(outbound))
                .flatten()
        };
        let curve = match only {
            Some(outbound) => {
                let direct = ctx.direct.contains(outbound);
                let stage = outbound_stage(direct);
                let mut curve = InsightCurve {
                    leg: leg_of(direct),
                    outbound: Some(outbound.to_owned()),
                    points: Vec::new(),
                    usual_ms: None,
                    usual_low_ms: None,
                    usual_high_ms: None,
                };
                let fine =
                    span.until - span.since <= DAY_MS + HOUR_MS && span.since + KEEP_MS > now;
                curve.points = if fine {
                    self.slot_points(span.since, span.until, stage, 1, &|key| {
                        network.is_none_or(|n| n == &*key.network)
                            && key.outbound.as_deref() == Some(outbound)
                    })?
                } else {
                    filled(&points, &span)
                };
                if let Some(of) = by.get(outbound) {
                    let m = of.times.measure(
                        recent.get(outbound),
                        stage,
                        usual.get(outbound).and_then(|s| s.get(stage)),
                    );
                    curve.usual_ms = m.usual_ms;
                    curve.usual_low_ms = m.usual_low_ms;
                    curve.usual_high_ms = m.usual_high_ms;
                }
                Some(curve)
            }
            None => None,
        };
        let mut outbounds: Vec<InsightOutboundUse> = by
            .iter()
            .map(|(outbound, of)| {
                let direct = ctx.direct.contains(outbound);
                let stage = outbound_stage(direct);
                let held = held(outbound);
                InsightOutboundUse {
                    outbound: outbound.clone(),
                    direct,
                    condition: held.map(|h| h.condition).unwrap_or_default(),
                    problem: held.map(|h| h.problem),
                    counts: of.counts.wire(),
                    time: of.times.measure(
                        recent.get(outbound),
                        stage,
                        usual.get(outbound).and_then(|s| s.get(stage)),
                    ),
                    sites: of.sites.len() as u64,
                    udp: udp.get(outbound).copied(),
                }
            })
            .collect();
        outbounds.sort_by(|a, b| {
            let bytes = |u: &InsightOutboundUse| {
                u.counts
                    .uploaded_bytes
                    .saturating_add(u.counts.downloaded_bytes)
            };
            badness(held(&a.outbound))
                .cmp(&badness(held(&b.outbound)))
                .then_with(|| (bytes(b), b.counts.flows).cmp(&(bytes(a), a.counts.flows)))
                .then_with(|| a.outbound.cmp(&b.outbound))
        });
        Ok(InsightOutboundUsage {
            at_ms: now,
            since_ms: span.since,
            until_ms: span.until,
            outbounds,
            curve,
            incomplete,
        })
    }

    /// The medians of `stage` over the aggregates `want` picks in
    /// `since..until`, in points of `stride` five-minute intervals.
    pub(super) fn slot_points(
        &self,
        since: u64,
        until: u64,
        stage: usize,
        stride: u64,
        want: &dyn Fn(&Key) -> bool,
    ) -> io::Result<Vec<InsightCurvePoint>> {
        let step = stride.max(1) * SLOT_MS;
        let first = since - since % SLOT_MS;
        let mut by: BTreeMap<u64, Hist> = BTreeMap::new();
        self.slots_in(first, until, want, &mut |start, _, stats| {
            if let Some(hist) = stats.stages.get(stage) {
                by.entry((start - first) / step).or_default().merge(hist, 1);
            }
        })?;
        Ok((0..until.saturating_sub(first).div_ceil(step))
            .map(|i| InsightCurvePoint {
                start_ms: first + i * step,
                duration_ms: step,
                median_ms: by.get(&i).and_then(|h| h.quantile(0.5)),
            })
            .collect())
    }

    /// What the period had on `network`, counted, and the times to the
    /// router of a network before a moment.
    pub(crate) fn totals(
        &self,
        span: &Span,
        network: Option<&str>,
        router: Option<(&str, u64)>,
        open: OpenFlows<'_>,
    ) -> Totals {
        let mut totals = Totals::default();
        let mut sites: BTreeSet<String> = BTreeSet::new();
        let mut apps: BTreeSet<Arc<str>> = BTreeSet::new();
        let mut outbounds: BTreeSet<String> = BTreeSet::new();
        let rows = OpenRows::Totals;
        self.period_tables(span, rows, open, &mut |table, at, in_period, renames| {
            if let Some((of, before)) = router
                && at.end_ms() <= before
            {
                for (n, row) in table.routers.iter() {
                    if table
                        .networks
                        .get(usize::from(*n))
                        .is_some_and(|n| &**n == of)
                    {
                        totals.router.merge(&row.answers, 1);
                    }
                }
            }
            if !in_period {
                return;
            }
            totals.incomplete |= table.dropped > 0;
            let on = |n: u16| {
                table
                    .networks
                    .get(usize::from(n))
                    .is_some_and(|n| network.is_none_or(|w| w == &**n))
            };
            for ((n, outbound, _), row) in table.flows.iter() {
                if !on(*n) {
                    continue;
                }
                totals.flows += u64::from(row.flows);
                if let Some(o) = outbound
                    .as_deref()
                    .and_then(|o| renames.current(o, at.start_ms))
                    && !outbounds.contains(o)
                {
                    outbounds.insert(o.to_owned());
                }
            }
            for ((n, target, _), _) in table.targets.iter() {
                if on(*n)
                    && let Some((FlowTargetKind::Domain, domain)) = target
                {
                    let site = sites::key_of(domain);
                    if !sites.contains(site) {
                        sites.insert(site.to_owned());
                    }
                }
            }
            for ((n, kind, key), _) in table.origins.iter() {
                if on(*n)
                    && *kind == FlowOriginKind::App
                    && let Some(key) = key
                {
                    apps.insert(key.clone());
                }
            }
        });
        totals.sites = sites.len() as u64;
        totals.apps = self.origins_supported().then_some(apps.len() as u64);
        totals.outbounds = outbounds.len() as u64;
        totals
    }
}

/// The part of the way an outbound's own time is of.
pub(super) fn leg_of(direct: bool) -> InsightLeg {
    if direct {
        InsightLeg::Site
    } else {
        InsightLeg::Node
    }
}

/// The points of the hours and days of `span`, those without samples
/// included.
fn filled(points: &BTreeMap<u64, (u64, Hist)>, span: &Span) -> Vec<InsightCurvePoint> {
    let mut out: Vec<InsightCurvePoint> = Vec::new();
    let mut at = span.since;
    let gap = |from: u64, to: u64, out: &mut Vec<InsightCurvePoint>| {
        if from < to {
            out.push(InsightCurvePoint {
                start_ms: from,
                duration_ms: to - from,
                median_ms: None,
            });
        }
    };
    for (start, (duration, hist)) in points {
        gap(at, *start, &mut out);
        out.push(InsightCurvePoint {
            start_ms: *start,
            duration_ms: *duration,
            median_ms: hist.quantile(0.5),
        });
        at = at.max(start + duration);
    }
    gap(at, span.until, &mut out);
    out
}

/// A site's line in the lists.
fn usage(
    site: &str,
    ways: &Ways,
    outbound: Option<&str>,
    counts: Counts,
    held: Option<&Held>,
    beside: &Beside,
    ctx: &Context,
) -> InsightSiteUsage {
    let response = outbound.map_or_else(InsightMeasure::default, |o| {
        let through = ways.get(&Some(o.to_owned()));
        beside
            .times(site, o, ctx.direct.contains(o), through, None)
            .0
    });
    InsightSiteUsage {
        site: sites::site(site),
        condition: held.map(|h| h.condition).unwrap_or_default(),
        problem: held.map(|h| h.problem),
        counts: counts.wire(),
        outbound: outbound.map(str::to_owned),
        response,
    }
}

/// The apps with their bytes, most first.
fn app_bytes(apps: BTreeMap<(FlowOriginKind, Arc<str>), VisitRow>) -> Vec<InsightAppBytes> {
    let mut out: Vec<InsightAppBytes> = apps
        .into_iter()
        .map(|((kind, key), row)| InsightAppBytes {
            kind,
            name: app_name(kind, &key),
            key: key.to_string(),
            flows: u64::from(row.flows),
            uploaded_bytes: row.up,
            downloaded_bytes: row.down,
        })
        .collect();
    out.sort_by(|a, b| {
        let bytes = |a: &InsightAppBytes| a.uploaded_bytes.saturating_add(a.downloaded_bytes);
        bytes(b).cmp(&bytes(a)).then_with(|| a.key.cmp(&b.key))
    });
    out
}

/// The name an origin is shown by.
pub(super) fn app_name(kind: FlowOriginKind, key: &str) -> Option<String> {
    (kind == FlowOriginKind::App)
        .then(|| crate::process::app_name(key))
        .flatten()
}

#[cfg(test)]
mod tests;
