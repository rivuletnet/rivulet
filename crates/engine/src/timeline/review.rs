//! One retrospective over recorded ends. Build controls from the same read,
//! so scrolling the snapshot cannot move its comparison window.
use super::{KEEP_MS, Line, Timeline};
use rivulet_control::{
    Event, FlowEndReason, StateProblem,
    types::{
        Flow, FlowSessionKey, FlowState, InsightReview, InsightReviewQuery, ReviewBurst,
        ReviewChange, ReviewDownload, ReviewFlow, ReviewPeer, ReviewScope, SessionObservation,
    },
};
use std::collections::{BTreeMap, VecDeque};

const CONTEXT: u64 = 5_000;
const ROWS: usize = 32_768;
const BURSTS: usize = 16;
const EXAMPLES: usize = 32;

pub(super) fn key(flow: &Flow) -> Option<FlowSessionKey> {
    let s = flow.detail.as_ref()?.session.as_ref()?;
    Some(FlowSessionKey {
        id: s.id,
        established_ms: s.established_ms,
    })
}

/// The network or the node failed it: an application that breaks off its own
/// side does not count, as everywhere.
pub(super) fn failed(flow: &Flow) -> bool {
    flow.state == FlowState::Closed
        && flow
            .timing
            .as_ref()
            .is_some_and(|t| t.failed_stage.is_some())
}

// A bound on both the gap and the full span keeps a busy minute from
// becoming one event. No rounding to second boundaries.
pub(super) fn adjacent(first: u64, last: u64, at: u64) -> bool {
    at <= last.saturating_add(1_000)
        && at.saturating_add(1_000) >= first
        && last.max(at) - first.min(at) <= 5_000
}

struct Row {
    flow: ReviewFlow,
    failed: bool,
    completed: bool,
    download: Option<u64>,
}

fn label(mut text: String) -> String {
    if text.len() > 80 {
        text.truncate(text.floor_char_boundary(77));
        text.push('…');
    }
    text
}

impl Row {
    fn new(f: Flow, ended_ms: u64) -> Self {
        let download = f
            .timing
            .as_ref()
            .and_then(|t| t.first_download_ms)
            .filter(|ms| ms.is_finite() && *ms >= 0.0)
            .map(|ms| f.started_ms.saturating_add(ms.round() as u64));
        let failed = failed(&f);
        Self {
            failed,
            completed: !failed && f.end.is_some_and(|e| e.reason == FlowEndReason::Completed),
            download,
            flow: ReviewFlow {
                id: f.id,
                started_ms: f.started_ms,
                ended_ms,
                session: f.detail.and_then(|d| d.session).map(|s| FlowSessionKey {
                    id: s.id,
                    established_ms: s.established_ms,
                }),
                outbound: f.route.outbound,
                stage: f.timing.and_then(|t| t.failed_stage),
                app: f
                    .origin
                    .and_then(|o| o.name)
                    .or(f.app)
                    .or(f.process)
                    .map(label),
                domain: f.registrable_domain.or(f.domain).map(label),
                site_name: None,
            },
        }
    }
}

#[derive(Default)]
struct Snapshot {
    rows: VecDeque<Row>,
    signals: Vec<(FlowSessionKey, SessionObservation)>,
    changes: Vec<ReviewChange>,
    partial: bool,
}

impl Snapshot {
    fn record(&mut self, line: Line) {
        match line {
            Line::Flow { flow, .. }
                if flow.state == FlowState::Closed && !crate::flows::is_rivulet(&flow) =>
            {
                if let Some(end) = flow.ended_ms {
                    if self.rows.len() == ROWS {
                        self.partial = true;
                        self.rows.pop_front();
                    }
                    self.rows.push_back(Row::new(*flow, end));
                }
            }
            Line::Session { key, event } => {
                if self.signals.len() < ROWS {
                    self.signals.push((key, *event));
                } else {
                    self.partial = true;
                }
            }
            Line::Event(e) => {
                if let Event::NetworkChanged(n) = e.event {
                    if self.changes.len() < 256 {
                        self.changes.push(ReviewChange {
                            at_ms: e.at_ms,
                            change: n.change,
                        });
                    } else {
                        self.partial = true;
                    }
                }
            }
            Line::Flow { .. } => {}
        }
    }

    fn burst(&self, errors: &[&ReviewFlow], since: u64, until: u64) -> ReviewBurst {
        let first_ms = errors[0].ended_ms;
        let last_ms = errors.last().unwrap().ended_ms;
        let since_ms = since.max(first_ms.saturating_sub(CONTEXT));
        let until_ms = until.min(last_ms.saturating_add(CONTEXT + 1));
        let window = since_ms..until_ms;
        let mut linked = 0;
        let mut unlinked = 0;
        let mut session = None;
        let mut outbound = &errors[0].outbound;
        let mut counts = BTreeMap::new();
        for f in errors {
            if let Some(key) = f.session {
                let n = counts.entry((key.established_ms, key.id)).or_insert(0);
                *n += 1;
                if *n > linked {
                    linked = *n;
                    session = Some(key);
                    outbound = &f.outbound;
                }
            } else {
                unlinked += 1;
            }
        }
        use ReviewScope::*;
        let mut peers = [Session, OtherSession, NoSession, OtherOutbound].map(|scope| ReviewPeer {
            scope,
            closed: 0,
            completed: 0,
            failed: 0,
            downloaded: 0,
        });
        let mut next_download: Option<ReviewDownload> = None;
        let start = self.rows.partition_point(|r| r.flow.ended_ms < since_ms);
        for row in self
            .rows
            .range(start..)
            .take_while(|r| r.flow.ended_ms < until_ms)
        {
            let f = &row.flow;
            let index = if session.is_some() && f.session == session {
                0
            } else if f.outbound != *outbound {
                3
            } else if f.session.is_none() {
                2
            } else {
                1
            };
            let peer = &mut peers[index];
            peer.closed += 1;
            peer.failed += u64::from(row.failed);
            peer.completed += u64::from(row.completed);
            if let Some(at_ms) = row
                .download
                .filter(|t| window.contains(t) && *t <= f.ended_ms)
            {
                peer.downloaded += 1;
                if index == 1
                    && let Some(key) = f.session
                    && key.established_ms > last_ms
                    && at_ms >= key.established_ms
                    && next_download.as_ref().is_none_or(|d| d.at_ms > at_ms)
                {
                    next_download = Some(ReviewDownload {
                        at_ms,
                        id: f.id,
                        session: key,
                    });
                }
            }
        }
        let signals = self
            .signals
            .iter()
            .filter(|(k, e)| Some(*k) == session && window.contains(&e.at_ms))
            .map(|(_, e)| *e)
            .take(2)
            .collect();
        let changes = self
            .changes
            .iter()
            .filter(|e| window.contains(&e.at_ms))
            .cloned()
            .collect();
        let examples = errors
            .iter()
            .take(EXAMPLES)
            .map(|f| {
                let mut f = (*f).clone();
                f.outbound = label(f.outbound);
                f
            })
            .collect();
        ReviewBurst {
            first_ms,
            last_ms,
            since_ms,
            until_ms,
            failed: errors.len() as u64,
            session,
            outbound: label(outbound.clone()),
            linked,
            unlinked,
            peers: peers.into(),
            signals,
            changes,
            next_download,
            examples,
        }
    }
}

impl Timeline {
    pub(crate) fn review(
        &self,
        q: InsightReviewQuery,
        now: u64,
    ) -> (InsightReview, Vec<StateProblem>) {
        let until_ms = q.until_ms.unwrap_or(u64::MAX).min(now.saturating_add(1));
        let wanted = q
            .since_ms
            .unwrap_or_else(|| until_ms.saturating_sub(900_000));
        let since_ms = wanted.max(now.saturating_sub(KEEP_MS)).min(until_ms);
        let mut snapshot = Snapshot::default();
        let warnings = self.visit(since_ms, until_ms, &mut |line| snapshot.record(line));
        let (history, history_truncated) =
            self.state.lock().unwrap().incidents.history(now, until_ms);
        snapshot.partial |= !warnings.is_empty() || wanted != since_ms;
        let mut review = snapshot.summarize(since_ms, until_ms);
        review.history = history;
        review.history_truncated = history_truncated;
        (review, warnings)
    }
}

impl Snapshot {
    fn summarize(mut self, since_ms: u64, until_ms: u64) -> InsightReview {
        self.rows
            .make_contiguous()
            .sort_unstable_by_key(|r| (r.flow.ended_ms, r.flow.id));
        self.signals.sort_unstable_by_key(|(_, e)| e.at_ms);
        self.changes.sort_unstable_by_key(|e| e.at_ms);
        let errors = self
            .rows
            .iter()
            .filter(|r| r.failed)
            .map(|r| &r.flow)
            .collect::<Vec<_>>();
        let mut ranges = VecDeque::new();
        let mut burst_count = 0;
        let mut start = 0;
        while start < errors.len() {
            let mut end = start + 1;
            while end < errors.len()
                && adjacent(
                    errors[start].ended_ms,
                    errors[end - 1].ended_ms,
                    errors[end].ended_ms,
                )
            {
                end += 1;
            }
            burst_count += 1;
            if ranges.len() == BURSTS {
                ranges.pop_front();
            }
            ranges.push_back(start..end);
            start = end;
        }
        let bursts = ranges
            .into_iter()
            .rev()
            .map(|r| self.burst(&errors[r], since_ms, until_ms))
            .collect();
        InsightReview {
            since_ms,
            until_ms,
            closed: self.rows.len() as u64,
            failed: errors.len() as u64,
            first_ms: self.rows.front().map(|r| r.flow.ended_ms),
            last_ms: self.rows.back().map(|r| r.flow.ended_ms),
            partial: self.partial,
            burst_count,
            bursts,
            history: Vec::new(),
            history_truncated: false,
        }
    }
}
