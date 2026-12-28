//! Compact evidence of routing loops and user flows failing on known sessions.
//! Never serialize an underlying event, flow or peer string here.
use rivulet_control::{
    StateProblem, StateStore,
    types::{
        FlowSessionKey, IncidentAction, IncidentRecovery, InsightIncidents, InsightIncidentsQuery,
        RoutingLoopIncident, SessionFailures,
    },
};
use serde::{Deserialize, Serialize};
use std::{fs, io, path::Path};

const FILE: &str = "incidents-v1.json";
const RETENTION_MS: u64 = 7 * 24 * 60 * 60_000;
const GAP_MS: u64 = 60_000;
const LIMIT: usize = 256;

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub(super) struct Book {
    // Oldest last alert first. A repeated alert moves a record to the end.
    loops: Vec<RoutingLoopIncident>,
    evicted_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    failures: Vec<SessionFailures>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    removed_ms: Option<u64>,
    #[serde(skip)]
    dirty: bool,
}

impl Book {
    pub(super) fn load(dir: &Path) -> (Self, Option<StateProblem>) {
        let path = dir.join(FILE);
        match fs::read(path)
            .and_then(|bytes| serde_json::from_slice(&bytes).map_err(io::Error::other))
        {
            Ok(book) => (book, None),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (Self::default(), None),
            Err(e) => (
                Self::default(),
                Some(StateProblem::unreadable(StateStore::Timeline, e)),
            ),
        }
    }

    fn expire(&mut self, now: u64) {
        let cutoff = now.saturating_sub(RETENTION_MS);
        if self.failures.first().is_some_and(|i| i.last_ms < cutoff) {
            self.failures.retain(|i| i.last_ms >= cutoff);
            self.dirty = true;
        }
        if self.removed_ms.is_some_and(|t| t < cutoff) {
            self.removed_ms = None;
            self.dirty = true;
        }
        if self.loops.first().is_some_and(|i| i.last_ms < cutoff) {
            self.loops.retain(|i| i.last_ms >= cutoff);
            self.dirty = true;
        }
        if self.evicted_ms.is_some_and(|t| t < cutoff) {
            self.evicted_ms = None;
            self.dirty = true;
        }
    }

    // Share the existing batch writer. A failed session never schedules
    // a timer, wakes the writer or causes a per-flow write of its own.
    pub(super) fn failure(&mut self, session: FlowSessionKey, at: u64) {
        self.expire(at);
        let previous = self.failures.iter().rposition(|f| {
            f.session == session && super::review::adjacent(f.first_ms, f.last_ms, at)
        });
        let item = if let Some(index) = previous {
            let mut f = self.failures.remove(index);
            f.failed = f.failed.saturating_add(1);
            f.first_ms = f.first_ms.min(at);
            f.last_ms = f.last_ms.max(at);
            f
        } else {
            SessionFailures {
                session,
                first_ms: at,
                last_ms: at,
                failed: 1,
            }
        };
        let index = self.failures.partition_point(|i| i.last_ms <= item.last_ms);
        self.failures.insert(index, item);
        if self.failures.len() > LIMIT {
            let at = self.failures.remove(0).last_ms;
            self.removed_ms = Some(self.removed_ms.unwrap_or(0).max(at));
        }
        self.dirty = true;
    }

    pub(super) fn history(&self, now: u64, until: u64) -> (Vec<SessionFailures>, bool) {
        let range = now.saturating_sub(RETENTION_MS)..until;
        let items = self
            .failures
            .iter()
            .rev()
            .filter(|i| range.contains(&i.last_ms))
            .cloned()
            .collect();
        (items, self.removed_ms.is_some_and(|t| t >= range.start))
    }

    pub(super) fn record(&mut self, at: u64, net: Option<&str>, inbound: &str, transport: &str) {
        self.expire(at);
        let previous = self.loops.iter().rposition(|i| {
            i.network_id.as_deref() == net
                && i.inbound == inbound
                && i.transport == transport
                && i.last_ms.abs_diff(at) <= GAP_MS
                && at.abs_diff(i.first_ms) <= RETENTION_MS
        });
        let item = if let Some(index) = previous {
            let mut i = self.loops.remove(index);
            i.alerts = i.alerts.saturating_add(1);
            i.first_ms = i.first_ms.min(at);
            i.last_ms = i.last_ms.max(at);
            i
        } else {
            RoutingLoopIncident {
                first_ms: at,
                last_ms: at,
                alerts: 1,
                network_id: net.map(str::to_owned),
                inbound: inbound.to_owned(),
                transport: transport.to_owned(),
                action: IncidentAction::Dropped,
                recovery: IncidentRecovery::Unconfirmed,
            }
        };
        // Publishers can arrive out of timestamp order.
        let index = self.loops.partition_point(|i| i.last_ms <= item.last_ms);
        self.loops.insert(index, item);
        if self.loops.len() > LIMIT {
            let at = self.loops.remove(0).last_ms;
            self.evicted_ms = Some(self.evicted_ms.unwrap_or(0).max(at));
        }
        self.dirty = true;
    }

    pub(super) fn query(&self, query: &InsightIncidentsQuery, now: u64) -> InsightIncidents {
        let since = query
            .since_ms
            .unwrap_or_default()
            .max(now.saturating_sub(RETENTION_MS));
        let range = since..=now;
        InsightIncidents {
            since_ms: since,
            as_of_ms: now,
            truncated: self.evicted_ms.is_some_and(|t| range.contains(&t)),
            routing_loops: self
                .loops
                .iter()
                .rev()
                .filter(|i| {
                    range.contains(&i.last_ms)
                        && (query.network.is_none() || query.network == i.network_id)
                })
                .cloned()
                .collect(),
        }
    }

    // Snapshot under the recording lock. Serialize and sync only on the writer.
    pub(super) fn snapshot(&mut self, now: u64) -> Option<Self> {
        self.expire(now);
        std::mem::take(&mut self.dirty).then(|| self.clone())
    }

    pub(super) fn retry(&mut self) {
        self.dirty = true;
    }

    pub(super) fn save(&self, dir: &Path) -> io::Result<()> {
        rivulet_core::fs::private_dir(dir)?;
        crate::state::write_atomic(&dir.join(FILE), &serde_json::to_vec(self)?)
    }
}
