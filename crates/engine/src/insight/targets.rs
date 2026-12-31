//! `insight.targets`: the target rows of the hour and day layers, and of
//! the flows open now.
use super::{
    Insight, OpenFlows,
    hist::Hist,
    hours,
    nodes::{At, spread},
    origins::{Counts, LIMIT, period},
    rollups::TargetRow,
};
use rivulet_control::types::{
    FlowTargetKind, InsightTarget, InsightTargetOutbound, InsightTargets, InsightTargetsQuery,
};
use std::{collections::BTreeMap, io, sync::Arc};

/// A target's flows through an outbound, with the stage that belongs to
/// the target.
#[derive(Default)]
struct Through {
    counts: Counts,
    stage: Hist,
    stage_failed: u64,
}

impl Through {
    fn add(&mut self, row: &TargetRow) {
        self.counts.add(&row.counts);
        self.stage.merge(&row.stage, 1);
        self.stage_failed += u64::from(row.stage_failed);
    }
    fn wire(self, outbound: Option<String>) -> InsightTargetOutbound {
        let reached = self.stage.total() + self.stage_failed;
        InsightTargetOutbound {
            outbound,
            counts: self.counts.wire(),
            stage: spread(&self.stage),
            stage_failed: self.stage_failed,
            stage_failure_rate: if reached == 0 {
                None
            } else {
                Some(self.stage_failed as f64 / reached as f64)
            },
        }
    }
}

impl Insight {
    /// `insight.targets` at `now_ms`, with the flows `open` now.
    pub fn targets(
        &self,
        query: &InsightTargetsQuery,
        now_ms: u64,
        open: OpenFlows<'_>,
    ) -> io::Result<InsightTargets> {
        let (since, until) = period(query.since_ms, query.until_ms, now_ms)?;
        let offset_s = (self.offset)(now_ms);
        let first = hours::local_day(since, offset_s) - 1;
        let last = hours::local_day(until, offset_s) + 1;
        let wanted_network = |n: &str| query.network_id.as_deref().is_none_or(|w| w == n);
        let wanted = |kind: FlowTargetKind, key: &str| {
            query.kind.is_none_or(|k| k == kind) && query.target.as_deref().is_none_or(|t| t == key)
        };
        let in_period = |at: &At| (since..until).contains(&at.start_ms);
        let mut by: BTreeMap<(FlowTargetKind, Arc<str>), Counts> = BTreeMap::new();
        let mut other = None::<Counts>;
        let mut outbounds: BTreeMap<Option<String>, Through> = BTreeMap::new();
        let mut incomplete = false;
        let open = (since..=until)
            .contains(&now_ms)
            .then_some((open, super::OpenRows::Targets));
        self.layer_tables_open(
            first,
            last,
            now_ms,
            &in_period,
            open,
            &mut |table, at, renames| {
                // Renames up to the first kept one may be missing.
                let complete_from = match renames.list.first() {
                    Some(first) if renames.dropped > 0 => first.at_ms,
                    _ => 0,
                };
                incomplete |= table.dropped > 0;
                for ((n, target, outbound), row) in table.targets.iter() {
                    let Some(network) = table.networks.get(usize::from(*n)) else {
                        continue;
                    };
                    if !wanted_network(network) {
                        continue;
                    }
                    let Some((kind, key)) = target else {
                        if query.kind.is_none() && query.target.is_none() {
                            other.get_or_insert_default().add(&row.counts);
                        }
                        continue;
                    };
                    if !wanted(*kind, key) {
                        continue;
                    }
                    by.entry((*kind, key.clone())).or_default().add(&row.counts);
                    if query.target.is_some() {
                        incomplete |= at.start_ms < complete_from;
                        let name = outbound
                            .as_deref()
                            .and_then(|o| renames.current(o, at.start_ms))
                            .map(str::to_owned);
                        outbounds.entry(name).or_default().add(row);
                    }
                }
            },
        );
        let mut targets: Vec<((FlowTargetKind, Arc<str>), Counts)> = by.into_iter().collect();
        targets.sort_by(|(a_key, a), (b_key, b)| {
            (b.bytes(), b.flows)
                .cmp(&(a.bytes(), a.flows))
                .then_with(|| a_key.cmp(b_key))
        });
        let limit = query.limit.unwrap_or(LIMIT) as usize;
        for (_, rest) in targets.drain(limit.min(targets.len())..) {
            other.get_or_insert_default().merge(&rest);
        }
        let outbounds = query.target.is_some().then(|| {
            let mut list: Vec<(Option<String>, Through)> = outbounds.into_iter().collect();
            list.sort_by(|(a_name, a), (b_name, b)| {
                b.counts
                    .flows
                    .cmp(&a.counts.flows)
                    .then_with(|| a_name.cmp(b_name))
            });
            list.into_iter()
                .map(|(name, through)| through.wire(name))
                .collect()
        });
        Ok(InsightTargets {
            at_ms: now_ms,
            since_ms: since,
            until_ms: until,
            targets: targets
                .into_iter()
                .map(|((kind, key), counts)| InsightTarget {
                    kind,
                    key: key.to_string(),
                    counts: counts.wire(),
                })
                .collect(),
            other: other.map(|o| o.wire()),
            outbounds,
            incomplete,
        })
    }
}

#[cfg(test)]
mod tests;
