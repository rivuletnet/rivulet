//! `insight.nodes`, `insight.node` and `insight.networks`: the outbound
//! hour and day layers read back.
//!
//! Rows are by the outbound's name when they were recorded; the renames
//! of subscription updates carry them to the current name. A node's
//! success counts its real flows that did not fail resolving the node,
//! connecting or in TLS, and its speed tests without an error.
//!
//! - **Slow hours** are the local hours at which the node, or the network
//!   it was used on, was slow on [`AGAIN`] or more of the last 7 local days,
//!   as the problems tell ([`super::problems`]). Nothing is judged anew: the
//!   round trips of those hours (connecting, for a node without any) only
//!   give the numbers.
//! - **Failing for a week** counts the last 7 local days on which the
//!   node was tried on a network while another node of its subscription
//!   (of a group it is in, for one outside subscriptions) succeeded there
//!   the same day, on networks without a captive portal: at least
//!   [`FAILING_DAYS`] such days and [`FAILING_ATTEMPTS`] tries, none
//!   successful. On every network that is long failing; while it
//!   succeeded on another network, failing on those networks only.
//! - **Networks** compare the same nodes' round trips: on a network
//!   against the other networks together, both sides with at least
//!   [`MIN_SAMPLES`]. With at least [`PAIRED_NODES`] such nodes, the
//!   network is slower when at least 2 in 3 are, by the rule of a slow
//!   hour; it fails more by the rule of a finding of failing more against
//!   the other networks together.
use super::{
    HOUR_MS, Insight, OpenFlows,
    hist::Hist,
    hours::{self, FlowRow, Renames, Table, TestRow},
    judge, local_hour,
    problems::Spell,
};
use rivulet_config::subscriptions::ProcessStep;
use rivulet_control::types::{
    InsightAttempts, InsightNetworkConclusion, InsightNetworkSummary, InsightNetworkVerdict,
    InsightNetworks, InsightNetworksQuery, InsightNode, InsightNodeDay, InsightNodeFailedOn,
    InsightNodeHour, InsightNodeNetwork, InsightNodeProfile, InsightNodeQuery, InsightNodeSeries,
    InsightNodeSuggestion, InsightNodeVerdict, InsightNodeVerdictKind, InsightNodes,
    InsightNodesQuery, InsightPaired, InsightPairedNode, InsightSlowCause, InsightSlowHours,
    InsightSpread, InsightStage, NetworkKind,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    io,
    sync::Arc,
};

const DAY_MS: u64 = 24 * HOUR_MS;
/// Local days a query reads at most.
pub(crate) const MAX_DAYS: u32 = 35;
/// Local days a query reads when not told.
const DAYS: u32 = 7;
/// Local days the slow hours and the verdicts look at.
const WEEK: i64 = 7;
/// Days an hour was slow on that make it a slow hour: once is an incident.
const AGAIN: usize = 2;
/// Samples either side of a paired node needs.
pub const MIN_SAMPLES: u64 = 20;
/// Days a node failing for a week was tried on, at least.
pub(crate) const FAILING_DAYS: usize = 3;
/// Tries of a node failing for a week, at least.
pub(crate) const FAILING_ATTEMPTS: u64 = 6;
/// Common nodes a network comparison needs: with one, the network and
/// the node cannot be told apart.
pub(crate) const PAIRED_NODES: usize = 2;

/// What the queries know of the outbounds and networks besides the
/// layers.
#[derive(Debug, Default)]
pub(crate) struct Context {
    /// The subscription of each subscription node.
    pub subscription: HashMap<String, String>,
    /// The names in the source of subscription nodes, which `process`
    /// steps match.
    pub original: HashMap<String, String>,
    /// The members of each group, for nodes outside subscriptions.
    pub groups: Vec<Vec<String>>,
    /// The nodes each group's members lead to now, by the group's tag.
    pub members: BTreeMap<String, Vec<String>>,
    /// Whether each outbound that is no group carries UDP.
    pub udp: HashMap<String, bool>,
    /// Outbounds that reach their node over QUIC.
    pub over_quic: HashSet<String>,
    /// Outbounds that connect directly.
    pub direct: HashSet<String>,
    /// Outbounds that are neither nodes nor direct (block).
    pub not_nodes: HashSet<String>,
    /// The current network.
    pub current: Option<String>,
    /// The kinds of the networks the daemon remembers.
    pub kinds: HashMap<String, NetworkKind>,
    /// The lasting conclusions about networks.
    pub conclusions: HashMap<String, Vec<InsightNetworkConclusion>>,
}

impl Context {
    fn is_node(&self, outbound: &str) -> bool {
        !self.direct.contains(outbound) && !self.not_nodes.contains(outbound)
    }
    fn captive(&self, network: &str) -> bool {
        self.conclusions
            .get(network)
            .is_some_and(|c| c.contains(&InsightNetworkConclusion::CaptivePortal))
    }
    /// The nodes whose success tells that `outbound`'s failures are its
    /// own: the rest of its subscription, or of the groups it is in.
    fn peers(&self, outbound: &str) -> HashSet<&str> {
        let mut peers: HashSet<&str> = match self.subscription.get(outbound) {
            Some(subscription) => self
                .subscription
                .iter()
                .filter(|(_, s)| *s == subscription)
                .map(|(o, _)| o.as_str())
                .collect(),
            None => self
                .groups
                .iter()
                .filter(|members| members.iter().any(|m| m == outbound))
                .flatten()
                .map(String::as_str)
                .collect(),
        };
        peers.retain(|p| *p != outbound && self.is_node(p));
        peers
    }
}

/// Where a table of the layers belongs.
pub(super) struct At {
    /// The local day.
    pub day: i64,
    /// The local hour since 1970, for an hour.
    pub hour: Option<i64>,
    /// When it started; for a day, at the offset now.
    pub start_ms: u64,
}

impl At {
    /// When it ended or will.
    pub fn end_ms(&self) -> u64 {
        self.start_ms + if self.hour.is_some() { HOUR_MS } else { DAY_MS }
    }
    fn hour_of_day(&self) -> Option<usize> {
        self.hour.map(|h| h.rem_euclid(24) as usize)
    }
}

/// A row of a table, with its network and its outbound's current name
/// (none for the network's other row).
pub(super) enum Row<'a> {
    Flow(&'a FlowRow),
    Test(&'a TestRow),
}

/// What reads the rows: where, the network, the outbound and the row.
pub(super) type Visit<'v> = dyn FnMut(&At, &str, Option<&str>, Row<'_>) + 'v;

fn hour_at(table: &Table) -> At {
    let start_s = table.local * 3600 - i64::from(table.offset_s);
    At {
        day: table.local.div_euclid(24),
        hour: Some(table.local),
        start_ms: u64::try_from(start_s).unwrap_or(0) * 1000,
    }
}

fn day_at(table: &Table, offset_s: i32) -> At {
    let start_s = table.local * 86_400 - i64::from(offset_s);
    At {
        day: table.local,
        hour: None,
        start_ms: u64::try_from(start_s).unwrap_or(0) * 1000,
    }
}

/// Calls `visit` with every row of `table`.
fn each_row(table: &Table, at: &At, renames: &Renames, visit: &mut Visit<'_>) {
    fn name<'a>(renames: &'a Renames, o: &'a Option<Arc<str>>, at: &At) -> Option<&'a str> {
        o.as_deref().and_then(|o| renames.current(o, at.start_ms))
    }
    for ((network, outbound, _), row) in table.flows.iter() {
        let Some(network) = table.networks.get(usize::from(*network)) else {
            continue;
        };
        visit(at, network, name(renames, outbound, at), Row::Flow(row));
    }
    for ((network, outbound, _), row) in table.tests.iter() {
        let Some(network) = table.networks.get(usize::from(*network)) else {
            continue;
        };
        visit(at, network, name(renames, outbound, at), Row::Test(row));
    }
}

/// Tries and successes, as they add up.
#[derive(Clone, Copy, Debug, Default)]
struct Tries {
    attempts: u64,
    succeeded: u64,
}

impl Tries {
    fn add(&mut self, other: Tries) {
        self.attempts += other.attempts;
        self.succeeded += other.succeeded;
    }
    fn wire(self) -> InsightAttempts {
        InsightAttempts {
            attempts: self.attempts,
            succeeded: self.succeeded,
        }
    }
}

impl Row<'_> {
    fn tries(&self) -> Tries {
        match self {
            Row::Flow(r) => {
                let failed: u32 = r.failures[..3].iter().sum();
                Tries {
                    attempts: u64::from(r.flows),
                    succeeded: u64::from(r.flows.saturating_sub(failed)),
                }
            }
            Row::Test(r) => {
                let failed: u32 = r.failures.iter().sum();
                Tries {
                    attempts: u64::from(r.tests),
                    succeeded: u64::from(r.tests.saturating_sub(failed)),
                }
            }
        }
    }
}

pub(super) fn spread(hist: &Hist) -> Option<InsightSpread> {
    Some(InsightSpread {
        samples: hist.total(),
        median_ms: hist.quantile(0.5)?,
        p90_ms: hist.quantile(0.9)?,
    })
}

/// What a node did: flows and tests, the round trip, connecting and the
/// tests' latency.
#[derive(Clone, Debug, Default)]
struct Cell {
    flows: Tries,
    tests: Tries,
    rtt: Hist,
    connect: Hist,
    latency: Hist,
}

impl Cell {
    fn add(&mut self, row: &Row<'_>) {
        match row {
            Row::Flow(r) => {
                self.flows.add(row.tries());
                self.connect.merge(&r.stages[0], 1);
                self.rtt.merge(&r.stages[2], 1);
            }
            Row::Test(r) => {
                self.tests.add(row.tries());
                self.latency.merge(&r.latency, 1);
            }
        }
    }
    fn merge(&mut self, other: &Cell) {
        self.flows.add(other.flows);
        self.tests.add(other.tests);
        self.rtt.merge(&other.rtt, 1);
        self.connect.merge(&other.connect, 1);
        self.latency.merge(&other.latency, 1);
    }
    fn attempts(&self) -> u64 {
        self.flows.attempts + self.tests.attempts
    }
}

/// Round trips (or connecting) and connecting directly by local hour of
/// the day.
#[derive(Clone, Debug, Default)]
struct Hours {
    rtt: [Hist; 24],
    connect: [Hist; 24],
}

impl Hours {
    fn add(&mut self, hour: usize, row: &FlowRow) {
        self.connect[hour].merge(&row.stages[0], 1);
        self.rtt[hour].merge(&row.stages[2], 1);
    }
    fn merge(&mut self, other: &Hours) {
        for h in 0..24 {
            self.rtt[h].merge(&other.rtt[h], 1);
            self.connect[h].merge(&other.connect[h], 1);
        }
    }
    /// The round trips, or connecting for a node without any.
    fn stage(&self) -> (InsightStage, &[Hist; 24]) {
        if self.rtt.iter().any(|h| !h.is_empty()) {
            (InsightStage::NodeRtt, &self.rtt)
        } else {
            (InsightStage::Connect, &self.connect)
        }
    }
}

fn merged(hists: &[Hist]) -> Hist {
    let mut all = Hist::default();
    for h in hists {
        all.merge(h, 1);
    }
    all
}

/// The local days something was slow on, by the hour.
type SlowDays = [BTreeSet<i64>; 24];

/// The local days and hours of `spell`, `offset_s` east of UTC.
fn mark(days: &mut SlowDays, spell: &Spell, offset_s: i32) {
    for hour in local_hour(spell.started_ms, offset_s)..=local_hour(spell.until_ms, offset_s) {
        days[hour.rem_euclid(24) as usize].insert(hour.div_euclid(24));
    }
}

/// The slow local hours of a node with the round trips `hours`, adjacent
/// ones with the same cause together (across midnight too), given the days
/// the `node` and its `networks` were slow on.
fn slow_hours(hours: &[Hist; 24], node: &SlowDays, networks: &SlowDays) -> Vec<InsightSlowHours> {
    let Some(usual) = merged(hours).quantile(0.5) else {
        return Vec::new();
    };
    let causes: Vec<Option<InsightSlowCause>> = (0..24)
        .map(|h| {
            let (node, network) = (node[h].len(), networks[h].len());
            // Slow at times, but not on the whole.
            if node.max(network) < AGAIN || hours[h].quantile(0.5)? <= usual {
                return None;
            }
            Some(if network > node {
                InsightSlowCause::LocalNetwork
            } else {
                InsightSlowCause::Node
            })
        })
        .collect();
    // Start at a boundary, so that a run across midnight stays whole.
    let Some(start) = (0..24).find(|&h| causes[h] != causes[(h + 23) % 24]) else {
        return match causes[0] {
            Some(cause) => vec![run(hours, 0, 24, usual, cause)],
            None => Vec::new(),
        };
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i < 24 {
        let h = (start + i) % 24;
        let Some(cause) = causes[h] else {
            i += 1;
            continue;
        };
        let len = (i..24)
            .take_while(|&j| causes[(start + j) % 24] == Some(cause))
            .count();
        out.push(run(hours, h, len, usual, cause));
        i += len;
    }
    out.sort_by_key(|r| r.start_hour);
    out
}

fn run(
    hours: &[Hist; 24],
    start: usize,
    len: usize,
    usual: f64,
    cause: InsightSlowCause,
) -> InsightSlowHours {
    let mut hist = Hist::default();
    for i in 0..len {
        hist.merge(&hours[(start + i) % 24], 1);
    }
    InsightSlowHours {
        start_hour: start as u8,
        hours: len as u8,
        samples: hist.total(),
        median_ms: hist.quantile(0.5).unwrap_or(usual),
        usual_ms: usual,
        cause,
    }
}

/// Tries by outbound, network and local day over the last 7 days, every
/// network: what the verdicts read.
type Week = HashMap<(Arc<str>, Arc<str>, i64), Tries>;

/// What the last 7 days say about each node in `week`.
fn verdicts(week: &Week, ctx: &Context) -> HashMap<Arc<str>, InsightNodeVerdict> {
    let mut succeeded: HashMap<(&str, i64), HashSet<&str>> = HashMap::new();
    let mut by: HashMap<&str, Vec<(&str, i64, Tries)>> = HashMap::new();
    for ((outbound, network, day), tries) in week {
        if tries.succeeded > 0 {
            succeeded
                .entry((network, *day))
                .or_default()
                .insert(outbound);
        }
        by.entry(outbound)
            .or_default()
            .push((network, *day, *tries));
    }
    let mut out = HashMap::new();
    for (outbound, cells) in by {
        if !ctx.is_node(outbound) {
            continue;
        }
        let peers = ctx.peers(outbound);
        let controlled = |network: &str, day: i64| {
            !ctx.captive(network)
                && succeeded
                    .get(&(network, day))
                    .is_some_and(|s| s.iter().any(|o| peers.contains(o)))
        };
        let worked: BTreeSet<&str> = cells
            .iter()
            .filter(|(_, _, t)| t.succeeded > 0)
            .map(|(n, _, _)| *n)
            .collect();
        // Evidence: tried without success while a peer succeeded.
        let mut evidence: BTreeMap<&str, (BTreeSet<i64>, u64)> = BTreeMap::new();
        for (network, day, tries) in &cells {
            if tries.attempts > 0 && !worked.contains(network) && controlled(network, *day) {
                let e = evidence.entry(network).or_default();
                e.0.insert(*day);
                e.1 += tries.attempts;
            }
        }
        let enough =
            |days: usize, attempts: u64| days >= FAILING_DAYS && attempts >= FAILING_ATTEMPTS;
        let (kind, failed_on): (_, Vec<_>) = if worked.is_empty() {
            let days: BTreeSet<i64> = evidence.values().flat_map(|(d, _)| d).copied().collect();
            let attempts: u64 = evidence.values().map(|(_, a)| a).sum();
            if !enough(days.len(), attempts) {
                continue;
            }
            (
                InsightNodeVerdictKind::LongFailing,
                evidence.into_iter().collect(),
            )
        } else {
            let on: Vec<_> = evidence
                .into_iter()
                .filter(|(_, (d, a))| enough(d.len(), *a))
                .collect();
            if on.is_empty() {
                continue;
            }
            (InsightNodeVerdictKind::FailingOnNetwork, on)
        };
        let days: BTreeSet<i64> = failed_on
            .iter()
            .flat_map(|(_, (d, _))| d)
            .copied()
            .collect();
        out.insert(
            Arc::from(outbound),
            InsightNodeVerdict {
                kind,
                days: days.len() as u32,
                attempts: failed_on.iter().map(|(_, (_, a))| a).sum(),
                networks: failed_on
                    .into_iter()
                    .map(|(network, (days, attempts))| InsightNodeFailedOn {
                        network: network.to_string(),
                        days: days.len() as u32,
                        attempts,
                    })
                    .collect(),
            },
        );
    }
    out
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn days_of(days: Option<u32>) -> io::Result<u32> {
    match days.unwrap_or(DAYS) {
        d @ 1..=MAX_DAYS => Ok(d),
        _ => Err(invalid("days must be from 1 to 35")),
    }
}

/// A node's days, hours and slow hours.
fn series(
    days: &BTreeMap<i64, Cell>,
    first: i64,
    last: i64,
    hours: &[Hist; 24],
    slow_hours: Vec<InsightSlowHours>,
) -> InsightNodeSeries {
    InsightNodeSeries {
        days: (first..=last)
            .map(|day| {
                let cell = days.get(&day).cloned().unwrap_or_default();
                InsightNodeDay {
                    day: hours::date(day),
                    flows: cell.flows.wire(),
                    tests: cell.tests.wire(),
                    node_rtt: spread(&cell.rtt),
                    connect: spread(&cell.connect),
                    test_latency: spread(&cell.latency),
                }
            })
            .collect(),
        hours: (0..24)
            .map(|h| InsightNodeHour {
                hour: h as u8,
                samples: hours[h].total(),
                median_ms: hours[h].quantile(0.5),
                p90_ms: hours[h].quantile(0.9),
            })
            .collect(),
        slow_hours,
    }
}

impl Insight {
    /// Calls `visit` with every table of the hour and day layers whose
    /// local day is in `first..=last` and that `keep` wants, in memory or
    /// saved, with the renames of nodes (those not saved yet too).
    /// Unreadable files have nothing to give.
    pub(super) fn layer_tables(
        &self,
        first: i64,
        last: i64,
        now_ms: u64,
        keep: &dyn Fn(&At) -> bool,
        visit: &mut dyn FnMut(&Table, &At, &Renames),
    ) {
        self.layer_tables_open(first, last, now_ms, keep, None, visit);
    }

    /// [`Insight::layer_tables`], and with `open`, a table of the flows
    /// open now in the running hour, under their current names. `open` is
    /// called under the lock that records the flows that end, so that a
    /// flow counts either as open or in its hour, never both.
    pub(super) fn layer_tables_open(
        &self,
        first: i64,
        last: i64,
        now_ms: u64,
        keep: &dyn Fn(&At) -> bool,
        open: Option<(OpenFlows<'_>, super::OpenRows)>,
        visit: &mut dyn FnMut(&Table, &At, &Renames),
    ) {
        self.tick(now_ms);
        let files = self.files.lock().unwrap();
        let offset_s = (self.offset)(now_ms);
        let mut renames = Renames::read(&self.dir).unwrap_or_default();
        let days = first..=last;
        let state = self.state.lock().unwrap();
        renames.extend(&state.unsaved_renames, now_ms);
        let mut read = |table: &Table, at: At| {
            if days.contains(&at.day) && keep(&at) {
                visit(table, &at, &renames);
            }
        };
        for table in state.unsaved_outbounds.iter().chain([&state.outbounds]) {
            if !table.is_empty() {
                read(table, hour_at(table));
            }
        }
        let open = open.map(|(open, rows)| (open(), rows));
        drop(state);
        // An hour of a local day started in the UTC day before or after.
        for utc in hours::days(&self.dir, "hours-")
            .into_iter()
            .filter(|d| (first - 1..=last + 1).contains(d))
        {
            let _ = hours::read_hours(&self.dir, utc, &mut |table| {
                read(&table, hour_at(&table));
                Ok(())
            });
        }
        for day in hours::days(&self.dir, "day-")
            .into_iter()
            .filter(|d| days.contains(d))
        {
            if let Ok(Some(table)) = hours::read_day(&self.dir, day) {
                read(&table, day_at(&table, offset_s));
            }
        }
        drop(files);
        if let Some((open, rows)) = open {
            let table = self.open_table(open, rows, now_ms);
            visit(&table, &hour_at(&table), &Renames::default());
        }
    }

    /// Calls `visit` with every outbound row of [`Insight::layer_tables`],
    /// under the current names. True when what was read is incomplete: a
    /// table with flows or tests not counted, or renames dropped from
    /// before a table, so that its rows may not all reach their current
    /// names.
    pub(super) fn layer_rows(
        &self,
        first: i64,
        last: i64,
        now_ms: u64,
        keep: &dyn Fn(&At) -> bool,
        visit: &mut Visit<'_>,
    ) -> bool {
        let mut incomplete = false;
        self.layer_tables(first, last, now_ms, keep, &mut |table, at, renames| {
            // Renames up to the first kept one may be missing.
            let complete_from = match renames.list.first() {
                Some(first) if renames.dropped > 0 => first.at_ms,
                _ => 0,
            };
            incomplete |= table.dropped > 0 || at.start_ms < complete_from;
            each_row(table, at, renames, visit);
        });
        incomplete
    }

    /// The times nodes and networks were slow since the local day `first`,
    /// the nodes by their current names, on the networks `on` takes.
    fn slow_since(&self, first: i64, now_ms: u64, on: impl Fn(&str) -> bool) -> Vec<Spell> {
        let offset_s = (self.offset)(now_ms);
        let since = (first * DAY_MS as i64 - i64::from(offset_s) * 1000).max(0) as u64;
        let mut spells = self.slow_spells(since);
        spells.retain(|spell| spell.network.as_deref().is_some_and(&on));
        let mut renames = Renames::read(&self.dir).unwrap_or_default();
        renames.extend(&self.state.lock().unwrap().unsaved_renames, now_ms);
        spells.retain_mut(|spell| match &spell.node {
            Some(node) => {
                spell.node = renames.current(node, spell.started_ms).map(str::to_owned);
                spell.node.is_some()
            }
            None => true,
        });
        spells
    }

    /// Today's local day at `now_ms`.
    fn today(&self, now_ms: u64) -> i64 {
        hours::local_day(now_ms, (self.offset)(now_ms))
    }

    /// `insight.nodes` at `now_ms`.
    pub fn nodes(
        &self,
        query: &InsightNodesQuery,
        ctx: &Context,
        now_ms: u64,
    ) -> io::Result<InsightNodes> {
        let days = days_of(query.days)?;
        let today = self.today(now_ms);
        let first = today - i64::from(days) + 1;
        let week_first = today - WEEK + 1;
        let wanted = |network: &str| query.network.as_deref().is_none_or(|n| n == network);
        let mut cells: HashMap<Arc<str>, Cell> = HashMap::new();
        let mut hours: HashMap<Arc<str>, Hours> = HashMap::new();
        let mut week = Week::new();
        let incomplete = self.layer_rows(
            first.min(week_first),
            today,
            now_ms,
            &|_| true,
            &mut |at, network, outbound, row| {
                let Some(outbound) = outbound else {
                    return;
                };
                let recent = at.day >= week_first;
                if !ctx.is_node(outbound) {
                    return;
                }
                if recent {
                    week.entry((Arc::from(outbound), Arc::from(network), at.day))
                        .or_default()
                        .add(row.tries());
                }
                if !wanted(network) {
                    return;
                }
                if at.day >= first {
                    cells.entry(Arc::from(outbound)).or_default().add(&row);
                }
                if let (true, Some(h), Row::Flow(r)) = (recent, at.hour_of_day(), &row) {
                    hours.entry(Arc::from(outbound)).or_default().add(h, r);
                }
            },
        );
        let verdicts = verdicts(&week, ctx);
        if let Some(subscription) = &query.subscription {
            cells.retain(|o, _| ctx.subscription.get(&**o) == Some(subscription));
            for (o, s) in &ctx.subscription {
                if s == subscription {
                    cells.entry(Arc::from(o.as_str())).or_default();
                }
            }
        }
        let offset_s = (self.offset)(now_ms);
        let mut slow_nodes: HashMap<String, SlowDays> = HashMap::new();
        let mut slow_networks = SlowDays::default();
        for spell in self.slow_since(week_first, now_ms, wanted) {
            let days = match &spell.node {
                Some(node) => slow_nodes.entry(node.clone()).or_default(),
                None => &mut slow_networks,
            };
            mark(days, &spell, offset_s);
        }
        let never = SlowDays::default();
        let mut nodes: Vec<(u64, InsightNodeProfile)> = cells
            .into_iter()
            .map(|(outbound, cell)| {
                let slow = slow_nodes.get(&*outbound).unwrap_or(&never);
                let slow = hours
                    .get(&outbound)
                    .map(|h| slow_hours(h.stage().1, slow, &slow_networks))
                    .unwrap_or_default();
                (
                    cell.attempts(),
                    InsightNodeProfile {
                        subscription: ctx.subscription.get(&*outbound).cloned(),
                        flows: cell.flows.wire(),
                        tests: cell.tests.wire(),
                        node_rtt: spread(&cell.rtt),
                        connect: spread(&cell.connect),
                        slow_hours: slow,
                        verdict: verdicts.get(&outbound).cloned(),
                        outbound: outbound.to_string(),
                    },
                )
            })
            .collect();
        nodes.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.outbound.cmp(&b.1.outbound)));
        // An `exclude` step for each subscription's nodes failing for a
        // week, by their names in the source.
        let mut failing: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (outbound, verdict) in &verdicts {
            if verdict.kind != InsightNodeVerdictKind::LongFailing {
                continue;
            }
            if let Some(subscription) = ctx.subscription.get(&**outbound)
                && query
                    .subscription
                    .as_ref()
                    .is_none_or(|s| s == subscription)
                && ctx.original.contains_key(&**outbound)
            {
                failing.entry(subscription).or_default().push(outbound);
            }
        }
        let suggestions = failing
            .into_iter()
            .map(|(subscription, mut nodes)| {
                nodes.sort_unstable();
                InsightNodeSuggestion {
                    subscription: subscription.to_owned(),
                    step: ProcessStep::exclude_exactly(
                        nodes.iter().map(|n| ctx.original[*n].as_str()),
                    ),
                    nodes: nodes.into_iter().map(str::to_owned).collect(),
                }
            })
            .collect();
        Ok(InsightNodes {
            at_ms: now_ms,
            since_day: hours::date(first),
            until_day: hours::date(today),
            nodes: nodes.into_iter().map(|(_, n)| n).collect(),
            suggestions,
            incomplete,
        })
    }

    /// `insight.node` at `now_ms`.
    pub fn node(
        &self,
        query: &InsightNodeQuery,
        ctx: &Context,
        now_ms: u64,
    ) -> io::Result<InsightNode> {
        let days = days_of(query.days)?;
        let today = self.today(now_ms);
        let first = today - i64::from(days) + 1;
        let week_first = today - WEEK + 1;
        let wanted = |network: &str| query.network.as_deref().is_none_or(|n| n == network);
        let mut cells: BTreeMap<Arc<str>, BTreeMap<i64, Cell>> = BTreeMap::new();
        let mut hours: BTreeMap<Arc<str>, Hours> = BTreeMap::new();
        let mut week = Week::new();
        let incomplete = self.layer_rows(
            first.min(week_first),
            today,
            now_ms,
            &|_| true,
            &mut |at, network, outbound, row| {
                let Some(outbound) = outbound else {
                    return;
                };
                let recent = at.day >= week_first;
                if recent && ctx.is_node(outbound) {
                    week.entry((Arc::from(outbound), Arc::from(network), at.day))
                        .or_default()
                        .add(row.tries());
                }
                if !wanted(network) {
                    return;
                }
                let mine = outbound == query.outbound;
                if mine && at.day >= first {
                    cells
                        .entry(Arc::from(network))
                        .or_default()
                        .entry(at.day)
                        .or_default()
                        .add(&row);
                }
                if let (true, Some(h), Row::Flow(r)) = (recent && mine, at.hour_of_day(), &row) {
                    hours.entry(Arc::from(network)).or_default().add(h, r);
                }
            },
        );
        let mut verdicts = verdicts(&week, ctx);
        let mut all_hours = Hours::default();
        for h in hours.values() {
            all_hours.merge(h);
        }
        // The stage of the hours, the same on each network.
        let (hour_stage, _) = all_hours.stage();
        let pick = |h: &Hours| match hour_stage {
            InsightStage::NodeRtt => h.rtt.clone(),
            _ => h.connect.clone(),
        };
        let mut all_days: BTreeMap<i64, Cell> = BTreeMap::new();
        for days in cells.values() {
            for (day, cell) in days {
                all_days.entry(*day).or_default().merge(cell);
            }
        }
        let offset_s = (self.offset)(now_ms);
        let spells = self.slow_since(week_first, now_ms, wanted);
        let slow = |hours: &[Hist; 24], on: Option<&str>| {
            let (mut node, mut networks) = (SlowDays::default(), SlowDays::default());
            for spell in &spells {
                if on.is_some() && spell.network.as_deref() != on {
                    continue;
                }
                match &spell.node {
                    Some(tag) if *tag == query.outbound => mark(&mut node, spell, offset_s),
                    Some(_) => {}
                    None => mark(&mut networks, spell, offset_s),
                }
            }
            slow_hours(hours, &node, &networks)
        };
        let empty = Hours::default();
        let mut networks: Vec<(u64, InsightNodeNetwork)> = cells
            .iter()
            .map(|(network, days)| {
                let h = pick(hours.get(network).unwrap_or(&empty));
                let slow = slow(&h, Some(network));
                (
                    days.values().map(Cell::attempts).sum(),
                    InsightNodeNetwork {
                        network: network.to_string(),
                        series: series(days, first, today, &h, slow),
                    },
                )
            })
            .collect();
        networks.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.network.cmp(&b.1.network)));
        let all_hours = pick(&all_hours);
        let slow = slow(&all_hours, None);
        Ok(InsightNode {
            at_ms: now_ms,
            subscription: ctx.subscription.get(&query.outbound).cloned(),
            hour_stage,
            series: series(&all_days, first, today, &all_hours, slow),
            networks: networks.into_iter().map(|(_, n)| n).collect(),
            verdict: verdicts.remove(query.outbound.as_str()),
            outbound: query.outbound.clone(),
            incomplete,
        })
    }

    /// `insight.networks` at `now_ms`.
    pub fn networks(
        &self,
        query: &InsightNetworksQuery,
        ctx: &Context,
        now_ms: u64,
    ) -> io::Result<InsightNetworks> {
        let until = query.until_ms.unwrap_or(now_ms);
        let since = query
            .since_ms
            .unwrap_or_else(|| until.saturating_sub(u64::from(DAYS) * DAY_MS));
        if since > until {
            return Err(invalid("since_ms is after until_ms"));
        }
        if until - since > u64::from(MAX_DAYS) * DAY_MS {
            return Err(invalid("the period is longer than 35 days"));
        }
        let offset_s = (self.offset)(now_ms);
        let first = hours::local_day(since, offset_s) - 1;
        let last = hours::local_day(until, offset_s) + 1;
        #[derive(Default)]
        struct Network {
            days: BTreeSet<i64>,
            hours: BTreeSet<i64>,
            flows: u64,
            up: u64,
            down: u64,
            direct: Hist,
            node: Tries,
            rtt: HashMap<Arc<str>, Hist>,
        }
        let mut by: BTreeMap<Arc<str>, Network> = BTreeMap::new();
        let in_period = |at: &At| (since..until).contains(&at.start_ms);
        let incomplete = self.layer_rows(
            first,
            last,
            now_ms,
            &in_period,
            &mut |at, network, outbound, row| {
                let Row::Flow(r) = row else {
                    return;
                };
                if r.flows == 0 {
                    return;
                }
                let n = by.entry(Arc::from(network)).or_default();
                n.days.insert(at.day);
                n.hours.extend(at.hour);
                n.flows += u64::from(r.flows);
                n.up += r.up;
                n.down += r.down;
                match outbound {
                    Some(o) if ctx.direct.contains(o) => n.direct.merge(&r.stages[0], 1),
                    Some(o) if ctx.is_node(o) => {
                        n.node.add(row.tries());
                        n.rtt
                            .entry(Arc::from(o))
                            .or_default()
                            .merge(&r.stages[2], 1);
                    }
                    _ => {}
                }
            },
        );
        let mut all_rtt: HashMap<&str, Hist> = HashMap::new();
        let mut all_node = Tries::default();
        for n in by.values() {
            all_node.add(n.node);
            for (o, h) in &n.rtt {
                all_rtt.entry(o).or_default().merge(h, 1);
            }
        }
        let mut networks: Vec<InsightNetworkSummary> = by
            .iter()
            .map(|(network, n)| {
                let mut nodes: Vec<InsightPairedNode> = n
                    .rtt
                    .iter()
                    .filter_map(|(o, here)| {
                        let mut others = all_rtt[&**o].clone();
                        others.subtract(here);
                        if here.total() < MIN_SAMPLES || others.total() < MIN_SAMPLES {
                            return None;
                        }
                        let (median, others_median) = (here.quantile(0.5)?, others.quantile(0.5)?);
                        Some(InsightPairedNode {
                            outbound: o.to_string(),
                            ratio: median / others_median.max(f64::MIN_POSITIVE),
                            samples: here.total(),
                            median_ms: median,
                            others_samples: others.total(),
                            others_median_ms: others_median,
                        })
                    })
                    .collect();
                nodes.sort_by(|a, b| {
                    b.samples
                        .cmp(&a.samples)
                        .then_with(|| a.outbound.cmp(&b.outbound))
                });
                let mut ratios: Vec<f64> = nodes.iter().map(|p| p.ratio).collect();
                ratios.sort_by(f64::total_cmp);
                let median_ratio = (!ratios.is_empty()).then(|| {
                    let m = ratios.len() / 2;
                    if ratios.len() % 2 == 1 {
                        ratios[m]
                    } else {
                        (ratios[m - 1] + ratios[m]) / 2.0
                    }
                });
                let mut verdicts = Vec::new();
                let slower = nodes
                    .iter()
                    .filter(|p| judge::clearly_slower(p.median_ms, p.others_median_ms))
                    .count();
                if nodes.len() >= PAIRED_NODES && slower * 3 >= nodes.len() * 2 {
                    verdicts.push(InsightNetworkVerdict::Slower {
                        nodes: nodes.len() as u32,
                        slower: slower as u32,
                    });
                }
                let failed = n.node.attempts - n.node.succeeded;
                let others_flows = all_node.attempts - n.node.attempts;
                let others_failed = (all_node.attempts - all_node.succeeded) - failed;
                let others_rate = judge::rate(others_failed, others_flows);
                if others_flows >= judge::MORE_FLOWS
                    && judge::failing_more(failed, n.node.attempts, others_rate)
                {
                    verdicts.push(InsightNetworkVerdict::FailingMore {
                        failed,
                        flows: n.node.attempts,
                        others_rate,
                    });
                }
                InsightNetworkSummary {
                    network: network.to_string(),
                    kind: ctx.kinds.get(&**network).copied(),
                    days: n.days.len() as u32,
                    hours: n.hours.len() as u32,
                    flows: n.flows,
                    uploaded_bytes: n.up,
                    downloaded_bytes: n.down,
                    direct_connect: spread(&n.direct),
                    node_flows: n.node.attempts,
                    node_failed: failed,
                    paired: InsightPaired {
                        median_ratio,
                        nodes,
                    },
                    verdicts,
                    conclusions: ctx.conclusions.get(&**network).cloned().unwrap_or_default(),
                }
            })
            .collect();
        networks.sort_by(|a, b| {
            let elsewhere = |n: &InsightNetworkSummary| ctx.current.as_deref() != Some(&n.network);
            elsewhere(a)
                .cmp(&elsewhere(b))
                .then_with(|| b.flows.cmp(&a.flows))
                .then_with(|| a.network.cmp(&b.network))
        });
        Ok(InsightNetworks {
            at_ms: now_ms,
            since_ms: since,
            until_ms: until,
            networks,
            incomplete,
        })
    }
}

#[cfg(test)]
mod tests;
