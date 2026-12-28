//! The parts of a diagnostic report (`insight.report`) read from the
//! insight layers: the aggregates of the five-minute layer over the
//! period, and each outbound's flows and tests of the hour and day
//! layers. Each record is the content under its `kind`.
use super::{
    HOUR_MS, Insight, Key, Stats, Subject,
    hist::Hist,
    hours,
    nodes::{Row, spread},
    query::{counts, summaries, wire_key},
};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// `value`'s fields added to `record`.
fn flatten(record: &mut Map<String, Value>, value: impl serde::Serialize) {
    if let Ok(Value::Object(fields)) = serde_json::to_value(value) {
        record.extend(fields);
    }
}

/// An outbound's flows and tests, as they add up.
#[derive(Default)]
struct Outbound {
    flows: u64,
    failures: [u64; 5],
    up: u64,
    down: u64,
    /// Connect, TLS, round trip to the node and node to site.
    stages: [Hist; 4],
    tests: u64,
    tests_failed: u64,
    latency: Hist,
}

impl Insight {
    /// Each aggregate of the five-minute intervals starting in
    /// `since..until`, merged: what went where, how often it failed and
    /// how long each stage took.
    pub(crate) fn report_services(&self, since: u64, until: u64) -> std::io::Result<Vec<Value>> {
        let mut merged: BTreeMap<Key, Stats> = BTreeMap::new();
        self.slots_in(since, until, &|_| true, &mut |_, key, stats| {
            merged.entry(key).or_default().merge(&stats);
        })?;
        Ok(merged
            .into_iter()
            .map(|(key, stats)| {
                let wire = wire_key(&key);
                let mut record = Map::new();
                record.insert("network".into(), json!(wire.network));
                match &key.subject {
                    Subject::Service(name) => {
                        record.insert("service".into(), json!(name));
                    }
                    Subject::Domain(name) => {
                        record.insert("domain".into(), json!(name));
                    }
                    Subject::NoDomain | Subject::Other | Subject::Server(_) => {}
                }
                record.insert("subject".into(), json!(wire.kind));
                if let Some(outbound) = wire.outbound {
                    record.insert("outbound".into(), json!(outbound));
                }
                if let Some(family) = wire.family {
                    record.insert("family".into(), json!(family));
                }
                if let Some(transport) = wire.transport {
                    record.insert("transport".into(), json!(transport));
                }
                flatten(&mut record, counts(&stats));
                record.insert("stages".into(), json!(summaries(&stats.stages, |_| None)));
                Value::Object(record)
            })
            .collect())
    }

    /// Each outbound's flows and tests on each network in the hours and
    /// days starting in `since..until`, by its current name; whether some
    /// of them are incomplete.
    pub(crate) fn report_outbounds(
        &self,
        since: u64,
        until: u64,
        now_ms: u64,
    ) -> (Vec<Value>, bool) {
        let offset_s = (self.offset)(now_ms);
        let first = hours::local_day(since, offset_s) - 1;
        let last = hours::local_day(until.max(since + 1) - 1, offset_s) + 1;
        let mut by: BTreeMap<(String, String), Outbound> = BTreeMap::new();
        let in_period = |at: &super::nodes::At| (since..until).contains(&at.start_ms);
        let incomplete = self.layer_rows(
            first,
            last,
            now_ms,
            &in_period,
            &mut |_, network, outbound, row| {
                let Some(outbound) = outbound else { return };
                let o = by
                    .entry((network.to_owned(), outbound.to_owned()))
                    .or_default();
                match row {
                    Row::Flow(r) => {
                        o.flows += u64::from(r.flows);
                        for (a, b) in o.failures.iter_mut().zip(r.failures) {
                            *a += u64::from(b);
                        }
                        o.up += r.up;
                        o.down += r.down;
                        for (a, b) in o.stages.iter_mut().zip(&r.stages) {
                            a.merge(b, 1);
                        }
                    }
                    Row::Test(r) => {
                        o.tests += u64::from(r.tests);
                        o.tests_failed += r.failures.iter().map(|f| u64::from(*f)).sum::<u64>();
                        o.latency.merge(&r.latency, 1);
                    }
                }
            },
        );
        let records = by
            .into_iter()
            .map(|((network, outbound), o)| {
                let mut record = Map::new();
                record.insert("network".into(), json!(network));
                record.insert("outbound".into(), json!(outbound));
                flatten(
                    &mut record,
                    rivulet_control::types::InsightCounts {
                        flows: o.flows,
                        failed: o.failures.iter().sum(),
                        failures: super::query::failure_counts(&o.failures),
                        uploaded_bytes: o.up,
                        downloaded_bytes: o.down,
                    },
                );
                let mut stages = Map::new();
                for (name, hist) in ["connect", "tls", "node_rtt", "site"]
                    .into_iter()
                    .zip(&o.stages)
                {
                    if let Some(s) = spread(hist) {
                        stages.insert(name.into(), json!(s));
                    }
                }
                record.insert("stages".into(), Value::Object(stages));
                record.insert("tests".into(), json!(o.tests));
                record.insert("tests_failed".into(), json!(o.tests_failed));
                if let Some(s) = spread(&o.latency) {
                    record.insert("test_latency".into(), json!(s));
                }
                Value::Object(record)
            })
            .collect();
        (records, incomplete)
    }
}

/// How far back each layer reaches at `now_ms`.
pub(crate) const SERVICES_KEEP_MS: u64 = super::KEEP_MS;
/// The hour and day layers.
pub(crate) const OUTBOUNDS_KEEP_MS: u64 = 35 * 24 * HOUR_MS;
