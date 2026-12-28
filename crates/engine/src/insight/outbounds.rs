//! `insight.outbounds`: what went through each outbound of a network over
//! the window of `insight.services`, for the node layer of the apps' home
//! pages. Flows and bytes come from the routes the intervals count and the
//! flows open now, round trips and connecting from the aggregates, every
//! service merged, against the same services' references merged.
use super::{
    Carried, Insight, Key, Route, Tally, Transport,
    hist::Hist,
    query::{self, WIRE_STAGES},
};
use crate::flows::FlowEntry;
use rivulet_control::types::{
    InsightCarried, InsightCauseKind, InsightOutbound, InsightOutboundRoute, InsightOutboundStage,
    InsightOutbounds, InsightRttSource, InsightStage, InsightState,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// A flow open now: its route and the bytes it moved so far.
#[derive(Clone, Debug)]
pub(crate) struct Open {
    pub route: Route,
    pub up: u64,
    pub down: u64,
}

impl Open {
    /// `entry` as open now; none where [`Route::of`] has none.
    pub fn of(entry: &FlowEntry) -> Option<Open> {
        let route = Route::of(entry)?;
        let moved = entry.traffic.load();
        Some(Open {
            route,
            up: moved.uploaded_bytes,
            down: moved.downloaded_bytes,
        })
    }
}

fn stage(stage: InsightStage) -> usize {
    WIRE_STAGES.iter().position(|s| *s == stage).unwrap()
}

/// One transport's flows of an outbound or route.
#[derive(Clone, Copy, Debug, Default)]
struct Both {
    tcp: Carried,
    tcp_open: u64,
    udp: Carried,
    udp_open: u64,
}

impl Both {
    fn add(&mut self, transport: Transport, carried: &Carried, open: bool) {
        let (sum, opened) = match transport {
            Transport::Udp => (&mut self.udp, &mut self.udp_open),
            _ => (&mut self.tcp, &mut self.tcp_open),
        };
        sum.merge(carried);
        if open {
            *opened += carried.flows;
        }
    }
    fn bytes(&self) -> u64 {
        self.tcp.up + self.tcp.down + self.udp.up + self.udp.down
    }
    fn wire(carried: &Carried, open: u64) -> InsightCarried {
        InsightCarried {
            flows: carried.flows,
            open,
            up_bytes: carried.up,
            down_bytes: carried.down,
        }
    }
}

#[derive(Default)]
struct Outbound {
    both: Both,
    routes: BTreeMap<Option<Arc<str>>, Both>,
    node_rtt: Hist,
    connect: Hist,
    keys: BTreeSet<Key>,
    ended: u64,
    failed: u64,
}

fn stage_of(hist: &Hist, usual: &Tally, i: usize) -> Option<InsightOutboundStage> {
    Some(InsightOutboundStage {
        samples: hist.total(),
        median_ms: hist.quantile(0.5)?,
        p90_ms: hist.quantile(0.9)?,
        reference: query::reference(usual, i),
    })
}

impl Insight {
    /// `insight.outbounds` at `now_ms`, on `network` or else `current`,
    /// with the flows `open` now.
    pub fn outbounds(
        &self,
        network: Option<String>,
        current: Option<String>,
        now_ms: u64,
        open: &[Open],
    ) -> InsightOutbounds {
        let Some(network) = network.or(current) else {
            return InsightOutbounds {
                at_ms: now_ms,
                network: None,
                outbounds: Vec::new(),
            };
        };
        let findings = self.findings(Some(&network), now_ms);
        let slots = self.current_window(now_ms);
        let (rtt, connect) = (stage(InsightStage::NodeRtt), stage(InsightStage::Connect));
        let mut by: BTreeMap<Arc<str>, Outbound> = BTreeMap::new();
        for slot in &slots {
            // Old intervals have aggregate counts but no group breakdown.
            // They may also have received new flows since being restored.
            // Both sets cover the same flows, with independent size caps.
            let mut counts = BTreeMap::<_, (Carried, Carried)>::new();
            for (key, stats) in &slot.entries {
                let Some(outbound) = &key.outbound else {
                    continue;
                };
                if *key.network != *network {
                    continue;
                }
                let o = by.entry(outbound.clone()).or_default();
                counts
                    .entry((outbound, key.transport))
                    .or_default()
                    .0
                    .merge(&Carried {
                        flows: stats.flows,
                        failed: stats.failed(),
                        up: stats.up,
                        down: stats.down,
                    });
                if let Some(h) = stats.stages.get(rtt) {
                    o.node_rtt.merge(h, 1);
                }
                if let Some(h) = stats.stages.get(connect) {
                    o.connect.merge(h, 1);
                }
                o.keys.insert(key.clone());
            }
            for (route, carried) in &slot.routes {
                if *route.network != *network || route.outbound.is_empty() {
                    continue;
                }
                let o = by.entry(route.outbound.clone()).or_default();
                counts
                    .entry((&route.outbound, route.transport))
                    .or_default()
                    .1
                    .merge(carried);
                o.routes.entry(route.group.clone()).or_default().add(
                    route.transport,
                    carried,
                    false,
                );
            }
            for ((outbound, transport), (all, routes)) in counts {
                // Two views of the same closures, never additive. Before
                // the failure trailer, only service rows had failures.
                let carried = Carried {
                    flows: all.flows.max(routes.flows),
                    failed: all.failed.max(routes.failed),
                    up: all.up.max(routes.up),
                    down: all.down.max(routes.down),
                };
                let o = by.entry(outbound.clone()).or_default();
                o.ended += carried.flows;
                o.failed += carried.failed;
                o.both.add(transport, &carried, false);
            }
        }
        for flow in open.iter().filter(|f| *f.route.network == *network) {
            let carried = Carried {
                flows: 1,
                failed: 0,
                up: flow.up,
                down: flow.down,
            };
            let o = by.entry(flow.route.outbound.clone()).or_default();
            o.both.add(flow.route.transport, &carried, true);
            o.routes.entry(flow.route.group.clone()).or_default().add(
                flow.route.transport,
                &carried,
                true,
            );
        }
        let wanted: BTreeSet<&Key> = by.values().flat_map(|o| &o.keys).collect();
        let usual = self
            .usual_tallies(|key| wanted.contains(key))
            .unwrap_or_default();
        let mut outbounds: Vec<(u64, InsightOutbound)> = by
            .into_iter()
            .map(|(name, o)| {
                let states = outbound_states(&findings.findings, &name);
                let usual = query::merged(o.keys.iter().filter_map(|key| usual.get(key)));
                let node_rtt = stage_of(&o.node_rtt, &usual, rtt);
                let rtt_source = node_rtt.as_ref().map(|r| {
                    let fresh = o.connect.total();
                    if r.samples.saturating_sub(fresh) * 2 > r.samples {
                        InsightRttSource::Session
                    } else {
                        InsightRttSource::Connect
                    }
                });
                let mut routes: Vec<(u64, InsightOutboundRoute)> = o
                    .routes
                    .iter()
                    .map(|(group, b)| {
                        (
                            b.bytes(),
                            InsightOutboundRoute {
                                group: group.as_ref().map(|g| g.to_string()),
                                tcp: Both::wire(&b.tcp, b.tcp_open),
                                udp: Both::wire(&b.udp, b.udp_open),
                            },
                        )
                    })
                    .collect();
                // Most bytes first; on a tie groups by name, then the
                // outbound on its own.
                routes.sort_by(|a, b| {
                    b.0.cmp(&a.0).then_with(|| match (&a.1.group, &b.1.group) {
                        (Some(x), Some(y)) => x.cmp(y),
                        (x, y) => x.is_none().cmp(&y.is_none()),
                    })
                });
                let outbound = InsightOutbound {
                    outbound: name.to_string(),
                    tcp: Both::wire(&o.both.tcp, o.both.tcp_open),
                    udp: Both::wire(&o.both.udp, o.both.udp_open),
                    routes: routes.into_iter().map(|(_, r)| r).collect(),
                    node_rtt,
                    rtt_source,
                    connect: stage_of(&o.connect, &usual, connect),
                    states,
                    ended: o.ended,
                    failed: o.failed,
                    reference_failure_rate: query::failure_reference(&usual),
                };
                (o.both.bytes(), outbound)
            })
            .collect();
        outbounds.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.outbound.cmp(&b.1.outbound)));
        InsightOutbounds {
            at_ms: now_ms,
            network: Some(network),
            outbounds: outbounds.into_iter().map(|(_, o)| o).collect(),
        }
    }
}

/// The states of the findings whose cause is `outbound`.
fn outbound_states(
    findings: &[rivulet_control::types::InsightFinding],
    outbound: &str,
) -> Vec<InsightState> {
    let of = |f: &&rivulet_control::types::InsightFinding| {
        f.cause.as_ref().is_some_and(|c| {
            c.kind == InsightCauseKind::Outbound && c.outbound.as_deref() == Some(outbound)
        })
    };
    let blamed = findings.iter().find(of);
    blamed.map(|f| f.states.clone()).unwrap_or_default()
}
