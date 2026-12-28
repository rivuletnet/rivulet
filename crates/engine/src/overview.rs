//! The queries of the insight screens that take more than the insight
//! layers: the traffic's bars, the router, the running problems and the
//! ways a site could go.
use crate::{
    engine::{EngineError, Inner},
    insight::{
        nodes::Context,
        problems::Seen,
        usage::{Choices, Holding},
    },
    sites,
    snapshot::{Role, Snapshot},
    timeline::Line,
};
use rivulet_control::types::{
    Flow, FlowFilter, FlowScope, InsightBar, InsightOriginSite, InsightOrigins,
    InsightOriginsQuery, InsightOutboundBytes, InsightOutboundUsage, InsightOutboundUsageQuery,
    InsightOverview, InsightOverviewQuery, InsightProblem, InsightProblemDetail,
    InsightProblemQuery, InsightProblems, InsightProblemsQuery, InsightServices, InsightSiteDetail,
    InsightSiteQuery, InsightSites, InsightSitesQuery, InsightWay, Network, TrafficPoint,
    TrafficQuery, TrafficResolution,
};
use rivulet_route::{Facts, Resolution};
use std::{
    collections::{BTreeSet, HashMap},
    io,
};

const HTTPS: u16 = 443;
const MINUTE_MS: u64 = 60_000;
const HOUR_MS: u64 = 60 * MINUTE_MS;
/// Bars when the query does not say, and at most.
const BARS: u32 = 96;
const MOST_BARS: u32 = 400;

/// The spacings kept, finest first: the points' length, how long they are
/// kept, and their name. The finest is left out for whole days: its last
/// hour next to quarters would not line up.
const SPACINGS: [(u64, u64, TrafficResolution); 3] = [
    (MINUTE_MS, HOUR_MS, TrafficResolution::Minute),
    (15 * MINUTE_MS, 48 * HOUR_MS, TrafficResolution::QuarterHour),
    (HOUR_MS, u64::MAX, TrafficResolution::Hour),
];

/// The networks the device was on: from when on each, oldest first.
type Been = [(u64, Option<String>)];

/// Whether the device was on `network` for most of `since..until`; none
/// when nothing says where it was.
fn mostly_on(been: &Been, network: &str, since: u64, until: u64) -> Option<bool> {
    let first = been.partition_point(|(at, _)| *at <= since);
    let mut on = std::collections::BTreeMap::<&Option<String>, u64>::new();
    let mut from = since;
    let mut current = first.checked_sub(1).map(|i| &been[i].1);
    for (at, id) in been[first..].iter().take_while(|(at, _)| *at < until) {
        if let Some(id) = current {
            *on.entry(id).or_default() += at - from;
        }
        (from, current) = (*at, Some(id));
    }
    if let Some(id) = current {
        *on.entry(id).or_default() += until - from;
    }
    let (longest, _) = on.into_iter().max_by_key(|(_, ms)| *ms)?;
    Some(longest.as_deref() == Some(network))
}

/// The bars of `points`, each `step` long, over `since..until`.
fn bars(points: &[TrafficPoint], (since, until): (u64, u64), step: u64) -> Vec<InsightBar> {
    let mut bars: Vec<InsightBar> = (0..(until - since).div_ceil(step))
        .map(|i| InsightBar {
            start_ms: since + i * step,
            duration_ms: step,
            uploaded_bytes: 0,
            downloaded_bytes: 0,
            outbounds: Vec::new(),
        })
        .collect();
    for point in points {
        if !(since..until).contains(&point.time_ms) {
            continue;
        }
        let bar = &mut bars[((point.time_ms - since) / step) as usize];
        bar.uploaded_bytes += point.total.uploaded_bytes;
        bar.downloaded_bytes += point.total.downloaded_bytes;
        for (outbound, bytes) in &point.outbounds {
            match bar.outbounds.iter_mut().find(|o| o.outbound == *outbound) {
                Some(of) => {
                    of.uploaded_bytes += bytes.uploaded_bytes;
                    of.downloaded_bytes += bytes.downloaded_bytes;
                }
                None => bar.outbounds.push(InsightOutboundBytes {
                    outbound: outbound.clone(),
                    uploaded_bytes: bytes.uploaded_bytes,
                    downloaded_bytes: bytes.downloaded_bytes,
                }),
            }
        }
    }
    for bar in &mut bars {
        bar.outbounds.sort_by(|a, b| {
            let bytes = |o: &InsightOutboundBytes| o.uploaded_bytes + o.downloaded_bytes;
            bytes(b)
                .cmp(&bytes(a))
                .then_with(|| a.outbound.cmp(&b.outbound))
        });
    }
    bars
}

fn error(e: io::Error) -> EngineError {
    match e.kind() {
        io::ErrorKind::InvalidInput => EngineError::InvalidRequest(e.to_string()),
        _ => EngineError::Io(e),
    }
}

impl Inner {
    /// What the running problems say now, for a query that marks what they
    /// affect. Reads files, as all of these.
    fn sight<T>(
        &self,
        with: impl FnOnce(&Context, &Holding, u64) -> io::Result<T>,
    ) -> Result<T, EngineError> {
        let (result, settled) =
            self.with_problems(|seen: &Seen<'_>, now| with(seen.ctx, &self.insight.holding(), now));
        self.problems_saved(settled);
        result.map_err(error)
    }

    /// `insight.overview`.
    pub(crate) fn overview(
        &self,
        query: &InsightOverviewQuery,
    ) -> Result<InsightOverview, EngineError> {
        self.measure_router();
        let network = query.network_id.as_deref();
        let now = self.now_ms();
        let span = self
            .insight
            .span(query.since_ms, query.until_ms, now)
            .map_err(error)?;
        let current = self.flows.network();
        let totals = self.insight.totals(
            &span,
            network,
            current
                .as_deref()
                .map(|n| (n, span.now - span.now % HOUR_MS)),
            &|| self.open_samples(),
        );
        // The query's own ends, not those of the rows: the bars are finer.
        let until = query.until_ms.unwrap_or(now).min(now);
        let since = query
            .since_ms
            .unwrap_or(until.saturating_sub(24 * HOUR_MS))
            .min(until);
        let most = u64::from(query.bars.unwrap_or(BARS).clamp(1, MOST_BARS));
        let length = (until - since).max(1);
        let (unit, resolution) = SPACINGS
            .iter()
            .find(|(unit, kept, _)| {
                now.saturating_sub(since) <= *kept && (*kept > HOUR_MS || length < HOUR_MS)
                    || *unit == HOUR_MS
            })
            .map(|(unit, _, resolution)| (*unit, *resolution))
            .expect("the hours are always kept");
        let step = length.div_ceil(most).div_ceil(unit).max(1) * unit;
        // The points are aligned to the clock.
        let since = since - since % unit;
        let history = self.ledger.history(&TrafficQuery {
            resolution,
            since_ms: Some(since),
            until_ms: Some(until),
        });
        let been = network.map(|_| self.insight.networks_been());
        let mut unknown = false;
        let known: Vec<Option<bool>> = history
            .points
            .iter()
            .map(|p| {
                let (Some(network), Some(been)) = (network, &been) else {
                    return Some(true);
                };
                mostly_on(been, network, p.time_ms, p.time_ms + p.interval_ms.max(1))
            })
            .collect();
        let mut points = history.points;
        let mut i = 0;
        points.retain(|p| {
            let on = known[i];
            i += 1;
            unknown |= on.is_none() && !p.total.is_zero();
            on == Some(true)
        });
        let bars = bars(&points, (since, until.max(since + 1)), step);
        Ok(InsightOverview {
            at_ms: now,
            since_ms: since,
            until_ms: until,
            uploaded_bytes: bars.iter().map(|b| b.uploaded_bytes).sum(),
            downloaded_bytes: bars.iter().map(|b| b.downloaded_bytes).sum(),
            bars,
            flows: totals.flows,
            sites: totals.sites,
            apps: totals.apps,
            outbounds: totals.outbounds,
            flows_kept_since_ms: now.saturating_sub(crate::timeline::KEEP_MS),
            router: self.router_wire(&totals.router),
            incomplete: totals.incomplete || unknown,
        })
    }

    /// `insight.sites`.
    pub(crate) fn sites(&self, query: &InsightSitesQuery) -> Result<InsightSites, EngineError> {
        self.sight(|ctx, holding, now| {
            self.insight
                .sites(query, ctx, holding, now, &|| self.open_samples())
        })
    }

    /// `insight.site`.
    pub(crate) fn site(&self, query: &InsightSiteQuery) -> Result<InsightSiteDetail, EngineError> {
        let site = sites::key_of(&query.site).to_owned();
        self.sight(|ctx, holding, now| {
            let choices = self.choices(&site, ctx);
            let mut detail = self
                .insight
                .site(query, ctx, holding, &choices, now, &|| self.open_samples())?;
            (detail.test_target, detail.test_url) = self.to_test(&detail.usage.site.key, now);
            Ok(detail)
        })
    }

    /// What to test of the site with key `site`, as a target and as a URL.
    fn to_test(&self, site: &str, now: u64) -> (String, String) {
        let filter = FlowFilter {
            service: Some(site.to_owned()),
            ..FlowFilter::default()
        };
        let mut best = Reached::default();
        for entry in self.flows.filtered(&filter) {
            best.see(site, &entry.to_wire());
        }
        for flow in self.recent.filtered(FlowScope::Closed, &filter) {
            best.see(site, &flow);
        }
        // Memory holds the latest flows of all sites, the files those of an hour.
        let since = now.saturating_sub(crate::timeline::KEEP_MS);
        if !best.itself && self.recent.closed_complete_after_ms() >= since {
            let (lines, warnings) = self.timeline.read_matching(since, u64::MAX, |line| {
                matches!(line, Line::Flow { flow, tags, .. }
                    if flow.ended_ms.is_some() && crate::flows::matches(flow, tags, &filter))
            });
            for warning in warnings {
                self.publish(rivulet_control::Event::StateProblem(warning));
            }
            for line in &lines {
                if let Line::Flow { flow, .. } = line {
                    best.see(site, flow);
                }
            }
        }
        best.target_and_url(site)
    }

    /// `insight.outbound_usage`.
    pub(crate) fn outbound_usage(
        &self,
        query: &InsightOutboundUsageQuery,
    ) -> Result<InsightOutboundUsage, EngineError> {
        self.sight(|ctx, holding, now| {
            self.insight
                .outbound_usage(query, ctx, holding, &ctx.udp, now, &|| self.open_samples())
        })
    }

    /// `insight.origins`, with the sites' conditions.
    pub(crate) fn origins(
        &self,
        query: &InsightOriginsQuery,
    ) -> Result<InsightOrigins, EngineError> {
        if !query.sites {
            let now = self.now_ms();
            return self
                .insight
                .origins(query, now, &|| self.open_samples())
                .map_err(error);
        }
        self.sight(|_, holding, now| {
            let mut out = self.insight.origins(query, now, &|| self.open_samples())?;
            for site in out.origins.iter_mut().flat_map(|o| &mut o.sites) {
                let site: &mut InsightOriginSite = site;
                if let Some(held) = holding.sites.get(&site.site.key) {
                    site.condition = held.condition;
                }
            }
            Ok(out)
        })
    }

    /// `insight.problems`.
    pub(crate) fn problems(
        &self,
        query: &InsightProblemsQuery,
    ) -> Result<InsightProblems, EngineError> {
        let (result, settled) =
            self.with_problems(|seen, now| self.insight.problems(query, seen, now));
        self.problems_saved(settled);
        result.map_err(error)
    }

    /// `insight.problem`, without the flows still kept, which the caller
    /// counts.
    pub(crate) fn problem(
        &self,
        query: &InsightProblemQuery,
    ) -> Result<InsightProblemDetail, EngineError> {
        let (result, settled) =
            self.with_problems(|seen, now| self.insight.problem(query.id, seen, now));
        self.problems_saved(settled);
        match result.map_err(error)? {
            Some((problem, curve)) => Ok(InsightProblemDetail {
                problem,
                curve,
                flows: None,
            }),
            None => Err(EngineError::NotFound(format!("problem {}", query.id))),
        }
    }

    /// Says where each site of `insight.services` goes now.
    pub(crate) fn note_ways(&self, report: &mut InsightServices) {
        let domains: BTreeSet<&str> = report
            .rows
            .iter()
            .filter_map(|row| row.domain.as_deref())
            .collect();
        let latest = self.latest_of(domains.iter().map(|domain| sites::key_of(domain)));
        let snapshot = self.snapshot.load();
        let way = |domain: &str| {
            let latest = latest.get(sites::key_of(domain))?;
            let (outbound, _) = self.next(&snapshot, latest.typical()?);
            (!outbound.is_empty()).then(|| InsightWay {
                domain: domain.to_owned(),
                outbound,
            })
        };
        report.ways = domains.into_iter().filter_map(way).collect();
    }

    /// The latest flows in memory of the sites with the keys `sites`.
    fn latest_of<'a>(&self, sites: impl Iterator<Item = &'a str>) -> HashMap<&'a str, Latest> {
        let mut latest: HashMap<&str, Latest> =
            sites.map(|site| (site, Latest::default())).collect();
        if latest.is_empty() {
            return latest;
        }
        for entry in self.flows.select(|_| true) {
            let domain = entry.domain().map(|(name, _)| name.as_str());
            if let Some(latest) = domain.and_then(|d| latest.get_mut(sites::key_of(d))) {
                latest.saw(entry.network, entry.started_ms, || {
                    let facts = entry.route().explain.map(|(_, facts)| facts);
                    (entry.to_wire(), facts)
                });
            }
        }
        self.recent.visit_routed(&mut |flow, facts| {
            let domain = flow.registrable_domain.as_deref();
            if let Some(latest) = domain.and_then(|d| latest.get_mut(sites::key_of(d))) {
                latest.saw(flow.network, flow.started_ms, || {
                    (flow.clone(), Some(facts.clone()))
                });
            }
        });
        latest
    }

    /// The outbound another flow like `flow` takes now, and the group whose
    /// choice takes it there.
    fn next(&self, snapshot: &Snapshot, flow: &Routed) -> (String, Option<String>) {
        let (flow, facts) = flow;
        let next = facts.clone().and_then(|mut facts| {
            // A temporary rule may have decided before the first IP rule.
            // The dial that followed can still have looked up the destination.
            if facts.resolved.is_none()
                && let Some(dns) = flow.detail.as_ref().and_then(|detail| detail.dns.as_ref())
            {
                let ips: Vec<_> = dns
                    .lookups
                    .iter()
                    .flat_map(|lookup| &lookup.addresses)
                    .filter_map(|ip| ip.parse().ok())
                    .collect();
                if !ips.is_empty() {
                    facts.resolved = Some(Resolution::Addresses(ips));
                }
            }
            self.goes(snapshot, flow, facts)
        });
        next.unwrap_or_else(|| {
            let group = flow.route.selectors.first().map(|s| s.group.clone());
            (flow.route.outbound.clone(), group)
        })
    }

    /// Where the site with key `site` goes now, by its latest flow in
    /// memory, the group that takes it there and the nodes its members lead
    /// to.
    fn choices(&self, site: &str, ctx: &Context) -> Choices {
        let latest = self.latest_of(std::iter::once(site));
        let Some(flow) = latest.get(site).and_then(Latest::typical) else {
            return Choices {
                udp: ctx.udp.clone(),
                ..Choices::default()
            };
        };
        let snapshot = self.snapshot.load();
        let (current, group) = self.next(&snapshot, flow);
        let group = group.filter(|tag| {
            // It may be gone from the configuration since.
            snapshot.components.iter().any(|(id, instance)| {
                id.tag.as_str() == tag
                    && matches!(instance.role, Role::Selector(_) | Role::AutoGroup(_))
            })
        });
        Choices {
            current: Some(current).filter(|tag| !tag.is_empty()),
            members: group
                .as_ref()
                .and_then(|g| ctx.members.get(g))
                .cloned()
                .unwrap_or_default(),
            group,
            udp: ctx.udp.clone(),
        }
    }
}

/// A flow, and what routing knew about it.
type Routed = (Flow, Option<Facts>);

/// The latest flow of a site over each network, and how many there were.
#[derive(Debug, Default)]
struct Latest(Vec<(usize, Routed)>);

impl Latest {
    fn saw(&mut self, network: Network, started_ms: u64, flow: impl FnOnce() -> Routed) {
        match self.0.iter_mut().find(|(_, (f, _))| f.network == network) {
            Some((count, latest)) => {
                *count += 1;
                if started_ms > latest.0.started_ms {
                    *latest = flow();
                }
            }
            None => self.0.push((1, flow())),
        }
    }

    /// That of the network most of them use: a flow that takes another way
    /// for its UDP alone does not make a site go that way.
    fn typical(&self) -> Option<&Routed> {
        let most = |(count, (flow, _)): &&(usize, Routed)| (*count, flow.network == Network::Tcp);
        self.0.iter().max_by_key(most).map(|(_, latest)| latest)
    }
}

/// The host of a site to test, from its flows: the site itself or its
/// `www`, whichever came last, even if it failed. Another host may be a
/// service of its own, as Google's for messages is; the one that worked last
/// stands in where the site itself was never gone to, and may not exist.
#[derive(Debug, Default)]
struct Reached {
    itself: bool,
    at_ms: u64,
    host: Option<(String, u16)>,
}

impl Reached {
    fn see(&mut self, site: &str, flow: &Flow) {
        let Some(host) = flow.target.as_ref().and_then(|t| t.host.as_deref()) else {
            return;
        };
        let Some((_, port)) = flow.destination.rsplit_once(':') else {
            return;
        };
        let Ok(port) = port.parse::<u16>() else {
            return;
        };
        // The test goes over TCP: where QUIC goes there is a server for it,
        // where other datagrams go there need be none.
        if flow.network != rivulet_control::types::Network::Tcp && port != HTTPS {
            return;
        }
        let itself = host == site || host.strip_prefix("www.") == Some(site);
        if !itself && flow.downloaded_bytes == 0 {
            return;
        }
        if self.host.is_none() || (itself, flow.started_ms) > (self.itself, self.at_ms) {
            (self.itself, self.at_ms) = (itself, flow.started_ms);
            self.host = Some((host.to_owned(), port));
        }
    }

    fn target_and_url(self, site: &str) -> (String, String) {
        let (host, port) = self.host.unwrap_or_else(|| (site.to_owned(), HTTPS));
        let host = match host.parse::<std::net::Ipv6Addr>() {
            Ok(address) => format!("[{address}]"),
            Err(_) => host,
        };
        let url = match port {
            HTTPS => format!("https://{host}/"),
            80 => format!("http://{host}/"),
            _ => format!("https://{host}:{port}/"),
        };
        (format!("{host}:{port}"), url)
    }
}

/// Whether the single flows of a problem can still be kept, and the period
/// to look in.
pub(crate) fn flows_of(problem: &InsightProblem, now: u64) -> Option<(u64, u64)> {
    let since = problem
        .started_ms
        .max(now.saturating_sub(crate::timeline::KEEP_MS));
    let until = problem.ended_ms.unwrap_or(now).saturating_add(1);
    (since < until).then_some((since, until))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rivulet_control::types::TrafficBytes;

    fn point(time_ms: u64, down: u64) -> TrafficPoint {
        let bytes = TrafficBytes {
            uploaded_bytes: 1,
            downloaded_bytes: down,
        };
        TrafficPoint {
            time_ms,
            interval_ms: 10,
            total: bytes,
            outbounds: [("a".to_owned(), bytes)].into(),
            split: None,
            peak_download_rate: 0,
            peak_upload_rate: 0,
            partial: false,
        }
    }

    #[test]
    fn bars_leave_no_gap_and_lose_no_byte() {
        let points = [point(0, 5), point(10, 7), point(50, 9)];
        let bars = bars(&points, (0, 60), 20);
        let down: Vec<u64> = bars.iter().map(|b| b.downloaded_bytes).collect();
        assert_eq!(down, [12, 0, 9]);
        assert_eq!(bars[0].outbounds.len(), 1);
        assert_eq!(bars[0].outbounds[0].downloaded_bytes, 12);
        assert!(bars[1].outbounds.is_empty());
    }

    #[test]
    fn a_stretch_counts_for_the_network_it_was_mostly_on() {
        let been = [
            (100, Some("home".to_owned())),
            (200, None),
            (210, Some("cafe".to_owned())),
        ];
        assert_eq!(mostly_on(&been, "home", 0, 50), None);
        assert_eq!(mostly_on(&been, "home", 100, 150), Some(true));
        assert_eq!(mostly_on(&been, "home", 150, 220), Some(true));
        assert_eq!(mostly_on(&been, "cafe", 150, 220), Some(false));
        assert_eq!(mostly_on(&been, "cafe", 200, 260), Some(true));
        // Part of it from before anything was known.
        assert_eq!(mostly_on(&been, "home", 50, 120), Some(true));
    }
}
