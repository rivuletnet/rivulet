//! Diagnostic reports (`insight.report`): what the daemon knows of a
//! period, as lines of JSON a page at a time, with private values kept or
//! replaced by codes by category ([`privacy`]).
//!
//! The first line is the `report` record: the period, what was kept and
//! removed, how far back each kind of record reaches, and what the fields
//! mean. Each other line is `{"kind": K, K: {...}}`, the parts in a fixed
//! order (`PARTS`). Nothing is held between pages: the cursor carries the
//! period, the categories, the key of the codes and where to go on, and
//! each page reads its parts again and skips what was sent. The first
//! page reads everything once more first, to count what the header
//! tells. Reading goes a line or a table at a time, so a page takes
//! about its own size besides the largest part's aggregates.
mod privacy;
#[cfg(test)]
mod tests;

use crate::{
    insight::{Insight, nodes::Context},
    timeline::{Kind, Line, Timeline},
};
pub(crate) use privacy::Known;
use privacy::{Privacy, Tally};
use rivulet_control::{
    StateProblem,
    types::{
        GroupStatus, InsightAppsQuery, InsightFinding, InsightNetworkConclusion, InsightNodesQuery,
        InsightReport, InsightReportCursor, InsightReportQuery, LogLevel, NetworkIdentity,
        ReportCategory,
    },
};
use serde_json::{Map, Value, json};
use std::{collections::HashMap, io, ops::ControlFlow, sync::Arc};

/// The platform, as the header names it.
pub(crate) const PLATFORM: &str = if cfg!(target_os = "ios") {
    "ios"
} else if cfg!(target_os = "android") {
    "android"
} else if cfg!(target_os = "macos") {
    "macos"
} else if cfg!(target_os = "linux") {
    "linux"
} else {
    "other"
};
/// Format of the report.
const VERSION: u32 = 1;
/// A page holds at most this many bytes of lines.
pub(crate) const PAGE_BYTES: usize = 256 << 10;
/// Flows kept, the newest.
pub(crate) const MAX_FLOWS: u64 = 2000;
/// Log lines kept, the newest.
pub(crate) const MAX_LOGS: usize = 1000;
const HOUR_MS: u64 = 3_600_000;
const DAY_MS: u64 = 24 * HOUR_MS;
/// The longest period.
const MAX_PERIOD_MS: u64 = 35 * DAY_MS;

/// The parts, in order: the kind of their records.
const PARTS: [&str; 12] = [
    "config",
    "network",
    "conclusion",
    "group",
    "finding",
    "node",
    "outbound",
    "app",
    "service",
    "event",
    "log",
    "flow",
];

/// A log line that logs an event.
pub(crate) struct LogLine {
    pub time_ms: u64,
    pub level: LogLevel,
    /// The event as JSON.
    pub event: Box<[u8]>,
}

/// What a page reads, gathered by the control handler for the period.
pub(crate) struct Sources {
    pub insight: Arc<Insight>,
    pub timeline: Arc<Timeline>,
    /// The newest [`MAX_LOGS`] log lines of the period that log events,
    /// oldest first.
    pub logs: Vec<LogLine>,
    /// Log lines of the period that log no event.
    pub logs_without_event: u64,
    /// Log lines of the period with events beyond [`MAX_LOGS`].
    pub logs_beyond: u64,
    /// The summary of the configuration (`config` record).
    pub config: Value,
    pub networks: Vec<NetworkIdentity>,
    pub current: Option<String>,
    pub conclusions: HashMap<String, Vec<InsightNetworkConclusion>>,
    /// The conclusions that hold now, those only recorded included.
    pub holds: Vec<rivulet_control::types::Conclusion>,
    pub groups: Vec<(String, GroupStatus)>,
    pub findings: Vec<InsightFinding>,
    pub nodes: Context,
    /// Names of the configuration and the networks, by what they are.
    pub known: HashMap<String, Known>,
    pub platform: &'static str,
    /// The daemon's build, as `daemon.info` gives it.
    pub build: String,
    pub offset_s: i32,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

/// The cursor of the page `query` asks for at `now_ms`, and whether it is
/// the first page.
pub(crate) fn cursor(
    query: InsightReportQuery,
    now_ms: u64,
) -> io::Result<(InsightReportCursor, bool)> {
    if let Some(after) = query.after {
        if query.since_ms.is_some() || query.until_ms.is_some() || query.keep.is_some() {
            return Err(invalid("after comes without since_ms, until_ms and keep"));
        }
        if privacy::key_of(&after.key).is_none() || after.part as usize >= PARTS.len() {
            return Err(invalid("not a cursor of a report"));
        }
        return Ok((after, false));
    }
    let until = query.until_ms.unwrap_or(now_ms);
    let since = query
        .since_ms
        .unwrap_or_else(|| until.saturating_sub(HOUR_MS));
    if since > until {
        return Err(invalid("since_ms is after until_ms"));
    }
    if until - since > MAX_PERIOD_MS {
        return Err(invalid("the period is longer than 35 days"));
    }
    let mut keep = query.keep.unwrap_or_else(|| {
        ReportCategory::ALL
            .into_iter()
            .filter(|c| c.kept_by_default())
            .collect()
    });
    keep.sort();
    keep.dedup();
    Ok((
        InsightReportCursor {
            key: privacy::key_hex(&privacy::new_key()),
            at_ms: now_ms,
            since_ms: since,
            until_ms: until,
            keep,
            part: 0,
            sent: 0,
            flows_skipped: 0,
        },
        true,
    ))
}

/// Where flows, events and log lines reach back to.
fn recent_since(cursor: &InsightReportCursor) -> u64 {
    cursor
        .since_ms
        .max(cursor.at_ms.saturating_sub(crate::timeline::KEEP_MS))
}

/// The local days the node part looks at.
fn node_days(cursor: &InsightReportCursor) -> u32 {
    ((cursor.until_ms - cursor.since_ms).div_ceil(DAY_MS)).clamp(1, 35) as u32
}

impl Sources {
    /// Calls `sink` with each record of part `part`, stopping when it
    /// says so. Warnings of unreadable state files go to `warnings`.
    fn part(
        &self,
        part: usize,
        cursor: &InsightReportCursor,
        warnings: &mut Vec<StateProblem>,
        sink: &mut dyn FnMut(Value) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        let (since, until, at) = (cursor.since_ms, cursor.until_ms, cursor.at_ms);
        let all = |records: Vec<Value>, sink: &mut dyn FnMut(Value) -> ControlFlow<()>| {
            records.into_iter().try_for_each(&mut *sink)
        };
        match PARTS[part] {
            "config" => sink(self.config.clone()),
            "network" => self.networks.iter().try_for_each(|n| {
                let mut record = to_map(n);
                record.insert(
                    "current".into(),
                    json!(self.current.as_deref() == Some(n.id.as_str())),
                );
                sink(Value::Object(record))
            }),
            "conclusion" => {
                let mut by: Vec<_> = self.conclusions.iter().collect();
                by.sort_by(|a, b| a.0.cmp(b.0));
                by.into_iter().try_for_each(|(network, kinds)| {
                    sink(json!({"network_id": network, "conclusions": kinds}))
                })?;
                self.holds
                    .iter()
                    .try_for_each(|c| sink(json!({"holds": c})))
            }
            "group" => self.groups.iter().try_for_each(|(tag, status)| {
                let mut record = to_map(status);
                if let Some(kind) = record.remove("kind") {
                    record.insert("group_kind".into(), kind);
                }
                record.insert("group".into(), json!(tag));
                sink(Value::Object(record))
            }),
            "finding" => self
                .findings
                .iter()
                .try_for_each(|f| sink(Value::Object(to_map(f)))),
            "node" => {
                let query = InsightNodesQuery {
                    days: Some(node_days(cursor)),
                    ..Default::default()
                };
                let nodes = self.insight.nodes(&query, &self.nodes, at);
                let records = nodes
                    .map(|n| n.nodes.iter().map(|p| Value::Object(to_map(p))).collect())
                    .unwrap_or_default();
                all(records, sink)
            }
            "outbound" => {
                let from = since.max(at.saturating_sub(crate::insight::OUTBOUNDS_KEEP_MS));
                all(self.insight.report_outbounds(from, until, at).0, sink)
            }
            "app" => {
                let query = InsightAppsQuery {
                    app: None,
                    network: None,
                    since_ms: Some(since),
                    until_ms: Some(until),
                };
                // What ended in the period; the flows open now are not records.
                let Ok(apps) = self.insight.apps(&query, at, &Vec::new) else {
                    return ControlFlow::Continue(());
                };
                let mut records: Vec<Value> =
                    apps.apps.iter().map(|a| Value::Object(to_map(a))).collect();
                if let Some(other) = &apps.other {
                    let mut record = to_map(other);
                    record.insert("other".into(), json!(true));
                    records.push(Value::Object(record));
                }
                if apps.supported {
                    let mut record = to_map(&apps.unknown);
                    record.insert("unknown".into(), json!(true));
                    records.push(Value::Object(record));
                }
                all(records, sink)
            }
            "service" => {
                let from = since.max(at.saturating_sub(crate::insight::SERVICES_KEEP_MS));
                match self.insight.report_services(from, until) {
                    Ok(records) => all(records, sink),
                    Err(e) => {
                        let warning =
                            StateProblem::unreadable(rivulet_control::StateStore::Insight, e);
                        if !warnings.contains(&warning) {
                            warnings.push(warning);
                        }
                        ControlFlow::Continue(())
                    }
                }
            }
            "event" | "flow" => {
                let (kind, mut skip) = if PARTS[part] == "event" {
                    (Kind::Events, 0)
                } else {
                    (Kind::Flows, cursor.flows_skipped)
                };
                if part == cursor.part as usize {
                    skip = skip.saturating_add(cursor.sent);
                }
                let (flow, problems) =
                    self.timeline
                        .scan(recent_since(cursor), until, kind, |line| {
                            if skip > 0 {
                                skip -= 1;
                                return ControlFlow::Continue(());
                            }
                            match line {
                                Line::Flow { flow, .. } => sink(Value::Object(to_map(&flow))),
                                Line::Event(entry) => sink(Value::Object(to_map(&entry))),
                                Line::Session { .. } => ControlFlow::Continue(()),
                            }
                        });
                warnings.extend(problems);
                flow
            }
            "log" => self.logs.iter().try_for_each(|line| {
                let event: Value = serde_json::from_slice(&line.event).unwrap_or(Value::Null);
                sink(json!({"time_ms": line.time_ms, "level": line.level, "event": event}))
            }),
            other => unreachable!("part {other}"),
        }
    }

    /// The `report` record.
    fn header(&self, cursor: &InsightReportCursor, tally: &Tally, records: &[u64]) -> Value {
        let recent = recent_since(cursor);
        let categories: Vec<Value> = ReportCategory::ALL
            .iter()
            .zip(&tally.seen)
            .map(|(c, seen)| {
                json!({"category": c, "values": seen.len(), "kept": cursor.keep.contains(c)})
            })
            .collect();
        let records: Map<String, Value> = PARTS
            .iter()
            .zip(records)
            .map(|(kind, n)| ((*kind).to_owned(), json!(n)))
            .collect();
        json!({
            "version": VERSION,
            "at_ms": cursor.at_ms,
            "since_ms": cursor.since_ms,
            "until_ms": cursor.until_ms,
            "offset_s": self.offset_s,
            "platform": self.platform,
            "kernel_version": env!("CARGO_PKG_VERSION"),
            "build": self.build,
            "keep": cursor.keep,
            "categories": categories,
            "apps_supported": self.insight.origins_supported(),
            "removed": {
                "never": tally.never,
                "text": tally.text,
                "flows_beyond_limit": cursor.flows_skipped,
                "logs_beyond_limit": self.logs_beyond,
                "log_lines_without_event": self.logs_without_event,
            },
            "records": records,
            "covered": {
                "flow": {"since_ms": recent},
                "event": {"since_ms": recent},
                "log": {"since_ms": self.logs.first().map_or(recent, |l| l.time_ms.max(cursor.since_ms))},
                "service": {"since_ms": cursor.since_ms.max(cursor.at_ms.saturating_sub(crate::insight::SERVICES_KEEP_MS))},
                "outbound": {"since_ms": cursor.since_ms.max(cursor.at_ms.saturating_sub(crate::insight::OUTBOUNDS_KEEP_MS))},
                "app": {"since_ms": cursor.since_ms.max(cursor.at_ms.saturating_sub(crate::insight::OUTBOUNDS_KEEP_MS))},
                "node": {"days": node_days(cursor)},
            },
            "fields": fields(),
        })
    }
}

/// `value` as a JSON object.
fn to_map(value: impl serde::Serialize) -> Map<String, Value> {
    match serde_json::to_value(value) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

/// The line of a record of `kind` with content `content`.
fn line(kind: &str, content: Value) -> String {
    let mut record = Map::with_capacity(2);
    record.insert("kind".into(), json!(kind));
    record.insert(kind.into(), content);
    serde_json::to_string(&record).expect("a record encodes")
}

/// The page `cursor` points to, `first` with the header; warnings of
/// unreadable state files.
pub(crate) fn page(
    src: &Sources,
    mut cursor: InsightReportCursor,
    first: bool,
) -> io::Result<(InsightReport, Vec<StateProblem>)> {
    let key = privacy::key_of(&cursor.key).ok_or_else(|| invalid("not a cursor of a report"))?;
    let mut warnings = Vec::new();
    let mut lines = Vec::new();
    let mut size = 0;
    if first {
        let mut counted = Privacy::new(key, &cursor.keep, &src.known);
        let mut records = [0u64; PARTS.len()];
        let (mut events, mut flows) = (0, 0);
        let (skipped, problems) = src.timeline.report_counts(
            recent_since(&cursor),
            cursor.until_ms,
            MAX_FLOWS as usize,
            |line| {
                let record = match line {
                    Line::Flow { flow, .. } => {
                        flows += 1;
                        to_map(&flow)
                    }
                    Line::Event(entry) => {
                        events += 1;
                        to_map(&entry)
                    }
                    Line::Session { .. } => return,
                };
                counted.record(Value::Object(record));
            },
        );
        cursor.flows_skipped = skipped;
        warnings.extend(problems);
        for (part, n) in records.iter_mut().enumerate() {
            match PARTS[part] {
                "event" => *n = events,
                "flow" => *n = flows,
                _ => {
                    let _ = src.part(part, &cursor, &mut warnings, &mut |record| {
                        counted.record(record);
                        *n += 1;
                        ControlFlow::Continue(())
                    });
                }
            }
        }
        let header = line("report", src.header(&cursor, &counted.tally, &records));
        size += header.len();
        lines.push(header);
    }
    let mut privacy = Privacy::new(key, &cursor.keep, &src.known);
    let mut next = None;
    for (part, kind) in PARTS.iter().enumerate().skip(cursor.part as usize) {
        let skip = if part == cursor.part as usize {
            cursor.sent
        } else {
            0
        };
        // Timeline parts skip at decode time, before conversion to JSON.
        let mut index = if matches!(*kind, "event" | "flow") {
            skip
        } else {
            0
        };
        let flow = src.part(part, &cursor, &mut warnings, &mut |record| {
            index += 1;
            if index <= skip {
                return ControlFlow::Continue(());
            }
            let text = line(kind, privacy.record(record));
            if size + text.len() > PAGE_BYTES && !lines.is_empty() {
                next = Some((part, index - 1));
                return ControlFlow::Break(());
            }
            size += text.len();
            lines.push(text);
            ControlFlow::Continue(())
        });
        if flow.is_break() {
            break;
        }
    }
    let next = next.map(|(part, sent)| InsightReportCursor {
        part: part as u32,
        sent,
        ..cursor
    });
    Ok((InsightReport { lines, next }, warnings))
}

/// What the fields of each record mean, for readers without the
/// documentation.
fn fields() -> Value {
    json!({
        "report": {
            "at_ms": "When the report was asked for (Unix milliseconds); every time in it is Unix milliseconds.",
            "since_ms": "The start of the period.",
            "until_ms": "The end of the period.",
            "offset_s": "The local time's offset from UTC in seconds.",
            "keep": "The categories kept as they are; values of the others are codes such as domain-3fa9c1, the same value the same code throughout this report only.",
            "categories": "How many distinct values of each category the report has, and whether they are kept.",
            "removed": "Strings left out: never (credentials, accounts, device names, paths, URLs), text (free text and strings of no known kind), and records beyond the limits.",
            "records": "Records of each kind.",
            "covered": "How far back each kind of record reaches: flows, events and logs the last hour, services 48 hours, outbounds and apps 35 days; nodes look at whole local days.",
            "kernel_version": "The daemon's version and build, as daemon.info gives them.",
            "apps_supported": "Whether this platform tells which app a flow came from."
        },
        "config": {
            "nodes": "Outbounds by protocol.",
            "groups": "Each group: its type and how many members.",
            "subscriptions": "Each subscription and how many nodes it has.",
            "rules": "Routing rules: how many, how many use each kind of condition, and the outbound of flows no rule matches.",
            "rule_sets": "The rule sets.",
            "dns": "DNS rules, servers by type and the address strategy.",
            "facts": "Settings whose values are switches, numbers or of known kinds, by key (config.facts)."
        },
        "network": {"id": "The network's identifier.", "kind": "Wi-Fi, cellular, wired or other.", "current": "Whether the device is on it now.", "*": "Otherwise as network.list gives it."},
        "conclusion": {"network_id": "A network.", "conclusions": "What is concluded of it across visits: IPv6, QUIC unreachable, an MTU black hole, a captive portal.", "holds": "A conclusion that holds now, as conclusions.list with all gives it: those only recorded included, such as the stalls counted where connections cannot be clamped."},
        "group": {"group": "The group.", "group_kind": "Its strategy.", "tcp": "Its current member for TCP.", "udp": "For UDP.", "*": "Otherwise as the groups of runtime.state."},
        "finding": {"*": "An inference of now, as insight.findings gives it: what is slower or failing more than usual, and the common cause."},
        "node": {"*": "A node over the last local days, as insight.nodes gives it: tries and successes, round trip and connecting, slow hours and its verdict."},
        "outbound": {"network": "A network.", "outbound": "The outbound by its current name.", "flows": "Flows that went through it.", "failed": "Of them failed.", "failures": "Failed flows by stage.", "stages": "Spread of connect, TLS, round trip to the node and node to site: samples, median and 90th percentile in milliseconds.", "tests": "Speed tests of it.", "tests_failed": "Of them failed.", "test_latency": "Spread of the tests' latency."},
        "app": {"app": "The app.", "other": "Apps beyond what an hour keeps, together.", "unknown": "Flows of no known app.", "failing_more": "Networks where it failed clearly more than the other flows there.", "*": "Otherwise as insight.apps gives it."},
        "service": {"network": "A network.", "service": "The service, or domain for the registrable domain when no service is known.", "subject": "Which of them, or no_domain or other.", "outbound": "The outbound.", "family": "IPv4 or IPv6 when known.", "transport": "TCP or UDP.", "stages": "Spread of each stage of setting up its flows.", "*": "Counts as in outbound."},
        "event": {"at_ms": "When it was sent.", "network_id": "The network then.", "event": "The event, as events.subscribe sends it."},
        "log": {"time_ms": "When it was logged.", "level": "Its level.", "event": "The event the line logs; the line's text is left out."},
        "flow": {"*": "A finished flow, as flows.list gives it."}
    })
}
