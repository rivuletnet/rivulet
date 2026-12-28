//! Human-readable output. `--json` bypasses all of this.
pub(crate) mod conclusions;
pub(crate) mod insight;
mod plan_facts;

use crate::{
    args::When,
    paths::{Paths, Scope},
};
use rivulet_config::{Change, Plan};
use rivulet_control::{
    Event, Update,
    types::{
        AgentChange, ConfigFact, DaemonInfo, DiagnoseStep, Diagnosis, FlowList, FlowPathSource,
        FlowScope, FlowState, FlowTransferDirection, GroupStatus, HistoryEntry, InsightCause,
        InsightCauseKind, InsightCounts, InsightFamily, InsightFinding, InsightKey, InsightMeasure,
        InsightNodes, InsightRow, InsightServices, InsightStage, InsightStageSummary, InsightState,
        LatencyErrorKind, LatencyResult, LogEntry, Network, Overlay, OverlayAdded, Preview,
        RuntimeState, SectionChange, Stats,
    },
};
use serde_json::Value;
use std::{fmt::Write as _, time::SystemTime};

// Scope the command prefix to human-readable suggestions for this invocation.
// Never rewrite arbitrary output (including file contents, names and JSON).
tokio::task_local! { pub(crate) static SYSTEM_COMMAND: bool; }

pub(crate) fn program() -> &'static str {
    if SYSTEM_COMMAND.try_with(|v| *v).unwrap_or(false) {
        "sudo rivulet"
    } else {
        "rivulet"
    }
}

#[tokio::test]
async fn suggestions_keep_the_privileges_of_a_system_command() {
    let step = [("why", "example.org", "route")];
    assert_eq!(next(&step), "route: rivulet why example.org\n");
    SYSTEM_COMMAND
        .scope(true, async {
            assert_eq!(next(&step), "route: sudo rivulet why example.org\n");
        })
        .await;
}

/// The columns of a terminal that does not tell its size.
const USUAL_WIDTH: usize = 100;
/// The fewest columns output is fitted into.
const LEAST_WIDTH: usize = 40;

/// The most columns default output takes: the terminal's, and any number
/// when a program or a file reads it. Wider tables shrink their flexible
/// columns and `--wide` shows them whole.
#[cfg(not(test))]
pub(crate) fn width() -> usize {
    use std::io::IsTerminal;
    static WIDTH: std::sync::LazyLock<usize> = std::sync::LazyLock::new(|| {
        if !std::io::stdout().is_terminal() {
            return usize::MAX;
        }
        #[cfg(unix)]
        let columns = rustix::termios::tcgetwinsize(std::io::stdout())
            .ok()
            .map(|size| usize::from(size.ws_col));
        #[cfg(windows)]
        let columns = rivulet_windows::console::columns();
        columns
            .filter(|&columns| columns > 0)
            .unwrap_or(USUAL_WIDTH)
            .max(LEAST_WIDTH)
    });
    *WIDTH
}
#[cfg(test)]
pub(crate) fn width() -> usize {
    USUAL_WIDTH.max(LEAST_WIDTH)
}

/// Left-aligned columns separated by two spaces, by the columns a terminal
/// gives each character (two for CJK).
fn table(header: &[&str], rows: &[Vec<String>]) -> String {
    render(header, rows, &natural_widths(header, rows))
}

/// Like [`table`], fitted into [`width`] columns by cutting the cells of
/// the columns in `flexible` (indices) with `…`, the widest first.
fn fitted(header: &[&str], rows: &[Vec<String>], flexible: &[usize]) -> String {
    let mut widths = natural_widths(header, rows);
    let total =
        |widths: &[usize]| widths.iter().sum::<usize>() + 2 * widths.len().saturating_sub(1);
    let limit = width();
    while total(&widths) > limit {
        let floor = |i: usize| {
            header
                .get(i)
                .map_or(0, |h| unicode_width::UnicodeWidthStr::width(*h))
                .max(8)
        };
        let Some(&widest) = flexible
            .iter()
            .filter(|&&i| i < widths.len() && widths[i] > floor(i))
            .max_by_key(|&&i| widths[i])
        else {
            break;
        };
        // Cut the widest no further than the next widest, so the cuts spread.
        let next = flexible
            .iter()
            .filter(|&&i| i != widest && i < widths.len())
            .map(|&i| widths[i])
            .filter(|&w| w < widths[widest])
            .max()
            .unwrap_or(0);
        let excess = total(&widths) - limit;
        widths[widest] = widths[widest]
            .saturating_sub(excess)
            .max(floor(widest))
            .max(next);
    }
    render(header, rows, &widths)
}

/// Fitted with `flexible` unless `wide`.
fn table_or_fitted(
    header: &[&str],
    rows: &[Vec<String>],
    flexible: &[usize],
    wide: bool,
) -> String {
    if wide {
        table(header, rows)
    } else {
        fitted(header, rows, flexible)
    }
}

fn natural_widths(header: &[&str], rows: &[Vec<String>]) -> Vec<usize> {
    use unicode_width::UnicodeWidthStr;
    let mut widths: Vec<usize> = header.iter().map(|h| h.width()).collect();
    for row in rows {
        for (w, cell) in widths.iter_mut().zip(row) {
            *w = (*w).max(cell.width());
        }
    }
    widths
}

fn render(header: &[&str], rows: &[Vec<String>], widths: &[usize]) -> String {
    use unicode_width::UnicodeWidthStr;
    let mut out = String::new();
    let line = |out: &mut String, cells: &mut dyn Iterator<Item = &str>| {
        let mut text = String::new();
        for (cell, &width) in cells.zip(widths) {
            let cell = cut(cell, width);
            let pad = width.saturating_sub(cell.width());
            let _ = write!(text, "{cell}{:pad$}  ", "");
        }
        let _ = writeln!(out, "{}", text.trim_end());
    };
    line(&mut out, &mut header.iter().copied());
    for row in rows {
        line(&mut out, &mut row.iter().map(String::as_str));
    }
    out
}

/// `text` with each line longer than [`width`] broken at its last gap of
/// two spaces that fits, which separates the parts of a line, else at its
/// last space (or at the edge, for a word that does not fit), the
/// continuation indented `indent` columns past the line's own indentation.
/// For the views of text, where cutting would lose what was said.
pub(crate) fn wrap(text: &str, indent: usize) -> String {
    use unicode_width::UnicodeWidthChar;
    let limit = width();
    let mut out = String::new();
    for line in text.lines() {
        let lead = line.len() - line.trim_start_matches(' ').len();
        let prefix = " ".repeat((lead + indent).min(limit / 2));
        let mut rest = line;
        let mut first = true;
        loop {
            let start = if first { 0 } else { prefix.len() };
            let mut used = start;
            let mut space = None;
            let mut gap = None;
            let mut end = rest.len();
            let mut previous = None;
            for (i, c) in rest.char_indices() {
                let w = c.width().unwrap_or(0);
                if used + w > limit {
                    end = i;
                    break;
                }
                if c == ' ' && i > 0 && (!first || i > lead) {
                    space = Some(i);
                    if previous == Some(' ') {
                        gap = Some(i - 1);
                    }
                }
                previous = Some(c);
                used += w;
            }
            let space = gap.or(space);
            if end == rest.len() {
                if !first {
                    out.push_str(&prefix);
                }
                out.push_str(rest);
                out.push('\n');
                break;
            }
            let cut_at = space.unwrap_or(end);
            if !first {
                out.push_str(&prefix);
            }
            out.push_str(rest[..cut_at].trim_end());
            out.push('\n');
            rest = rest[cut_at..].trim_start_matches(' ');
            first = false;
            if rest.is_empty() {
                break;
            }
        }
    }
    out
}

/// `text` in at most `width` columns, ending in `…` when cut.
pub(crate) fn cut(text: &str, width: usize) -> std::borrow::Cow<'_, str> {
    use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};
    if text.width() <= width {
        return text.into();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if used + w + 1 > width {
            break;
        }
        out.push(c);
        used += w;
    }
    out.push('…');
    out.into()
}

/// The networks' names by identifier, to show a network by its name.
#[derive(Debug, Default)]
pub(crate) struct Names {
    networks: std::collections::HashMap<String, String>,
}
impl Names {
    pub(crate) fn new(list: &[rivulet_control::types::NetworkIdentity]) -> Self {
        Self {
            networks: list
                .iter()
                .map(|n| (n.id.clone(), n.name.clone()))
                .collect(),
        }
    }
    /// The network's name, or its identifier when the kernel does not know it.
    pub(crate) fn network(&self, id: &str) -> String {
        self.networks
            .get(id)
            .cloned()
            .unwrap_or_else(|| id.to_owned())
    }
}

/// `rivulet paths`.
pub(crate) fn paths(p: &Paths, kernel: Option<&str>) -> String {
    let scope = match p.scope {
        Scope::User => "user",
        Scope::System => "system",
    };
    let rows = [
        ("scope", scope.to_string()),
        ("config file", p.config_file.display().to_string()),
        ("config dir", p.config_dir.display().to_string()),
        ("state dir", p.state_dir.display().to_string()),
        ("cache dir", p.cache_dir.display().to_string()),
        ("runtime dir", p.runtime_dir.display().to_string()),
        ("socket", p.socket.display().to_string()),
    ];
    let mut out = String::new();
    // Whose files these are: a running kernel's, or those one would use.
    let kernel = kernel.map(|kernel| ("kernel", kernel.to_owned()));
    for (name, value) in kernel.into_iter().chain(rows) {
        let _ = writeln!(out, "{name:<12} {value}");
    }
    out
}

/// The current time in Unix milliseconds.
pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// A remaining time such as `9m30s`, `45s` or `2d3h`, to the second.
fn remaining(ms: u64) -> String {
    let secs = ms.div_ceil(1000);
    let (d, h, m, s) = (
        secs / 86_400,
        secs % 86_400 / 3600,
        secs % 3600 / 60,
        secs % 60,
    );
    match (d, h, m) {
        (0, 0, 0) => format!("{s}s"),
        (0, 0, _) if s == 0 => format!("{m}m"),
        (0, 0, _) => format!("{m}m{s}s"),
        (0, _, 0) => format!("{h}h"),
        (0, _, _) => format!("{h}h{m}m"),
        (_, 0, _) => format!("{d}d"),
        _ => format!("{d}d{h}h"),
    }
}

/// The time left until `at`, as seen at `now`: `in 9m30s`, or `due`.
fn left(at: u64, now: u64) -> String {
    if at <= now {
        "due".into()
    } else {
        format!("in {}", remaining(at - now))
    }
}

/// The result of `rivulet upgrade`.
pub(crate) fn upgrade(result: &rivulet_control::types::UpgradeResult) -> String {
    let mut out = format!(
        "upgraded: process {} ({}) took over from process {} ({}) in {} ms\n",
        result.new_pid, result.new_build, result.old_pid, result.old_build, result.elapsed_ms
    );
    if result.draining_flows > 0 {
        let _ = writeln!(
            out,
            "the old process finishes {} connections ({} through TUN), for at most {} s",
            result.draining_flows, result.tun_flows, result.drain_timeout_s
        );
    }
    out
}

/// The result of `rivulet upgrade --install`.
pub(crate) fn installed(result: &rivulet_control::types::UpdateResult) -> String {
    let mut out = format!("installed {}\n", result.installed);
    if let Some(upgrade) = &result.upgrade {
        out.push_str(&self::upgrade(upgrade));
    }
    if result.restart {
        out.push_str("the supervisor restarts on it\n");
    }
    out
}

/// `rivulet standby status`.
pub(crate) fn standby(standby: &rivulet_control::types::Standby) -> String {
    format!("standby: {}\n", if standby.standby { "on" } else { "off" })
}

/// `rivulet status`, as seen at `now` (Unix milliseconds): the kernel, the
/// network, the outbounds in use, the traffic and what is wrong with the
/// components. `state` and `stats` are absent when the kernel did not answer.
pub(crate) fn status(
    info: &DaemonInfo,
    state: Option<&RuntimeState>,
    stats: Option<&Stats>,
    now: u64,
) -> String {
    let mut rows: Vec<(&str, String)> = Vec::new();
    // Kernels from before `build` report only the version.
    let build = if info.build.is_empty() {
        &info.version
    } else {
        &info.build
    };
    let mut kernel = build.clone();
    // Kernels from before `pid` report zero.
    if info.pid > 0 {
        let _ = write!(kernel, ", process {}", info.pid);
    }
    // Kernels from before `started_at_ms` report zero.
    if info.started_at_ms > 0 {
        let since = info.active_since_ms.unwrap_or(info.started_at_ms);
        let _ = write!(kernel, ", up {}", age(since, now));
    }
    if info.standby {
        kernel.push_str(", on standby");
    }
    rows.push(("kernel", kernel));
    if let Some(details) = info
        .block_when_down
        .as_ref()
        .and_then(|b| b.details.as_ref())
    {
        rows.push(("traffic", reason(details)));
    }
    let mut config = format!("generation {}", info.generation);
    if let Some(profile) = &info.profile {
        let _ = write!(config, ", profile {}", profile.name);
    }
    if let Some(state) = state {
        let _ = write!(config, ", mode {}", state.mode);
    }
    match (info.overlays.count, info.overlays.next_expiry_ms) {
        (0, _) => {}
        (n, Some(at)) => {
            let _ = write!(
                config,
                ", {n} temporary modification{}, next ends {}",
                plural(n),
                if at <= now {
                    "now".into()
                } else {
                    left(at, now)
                }
            );
        }
        (n, None) => {
            let _ = write!(config, ", {n} temporary modification{}", plural(n));
        }
    }
    rows.push(("config", config));
    let network = match (&info.network, info.network_resolving) {
        (Some(n), _) => format!("{} ({})", n.name, wire_name(n.kind)),
        (None, true) => "identifying".into(),
        (None, false) => "none".into(),
    };
    rows.push(("network", network));
    if let Some(state) = state {
        let groups = in_use(state);
        if !groups.is_empty() {
            rows.push(("using", groups));
        }
    }
    let listening: Vec<String> = info
        .listeners
        .iter()
        .map(|l| match l.addresses.as_slice() {
            [] => format!("{} ({})", l.tag, l.protocol),
            addresses => format!("{} {}", l.tag, addresses.join(" ")),
        })
        .collect();
    if !listening.is_empty() {
        rows.push(("inbounds", listening.join(", ")));
    }
    if let Some(stats) = stats {
        rows.push((
            "traffic",
            format!(
                "up {}, down {}, {} open flow{}, memory {}",
                bytes(stats.uploaded_bytes),
                bytes(stats.downloaded_bytes),
                stats.active_flows,
                plural(stats.active_flows),
                match stats.resident_bytes {
                    0 => "unknown".into(),
                    n => bytes(n),
                }
            ),
        ));
    }
    if let Some(s) = stats.filter(|s| s.memory_estimates.is_some()) {
        memory_rows(s, &mut rows);
    }
    if let Some(previous) = &info.previous {
        rows.push((
            "upgrade",
            format!(
                "process {} is finishing its connections ({} through TUN)",
                previous.pid, previous.tun_flows
            ),
        ));
    }
    if let Some(seconds) = info.fakeip_grace_remaining_s {
        rows.push(("fakeip", format!("redeemable for {seconds} more seconds")));
    }
    if let Some(state) = state {
        for c in state
            .components
            .iter()
            .filter(|c| matches!(c.status.as_str(), "error" | "failed" | "unavailable"))
        {
            rows.push(("problem", format!("{} {} is {}", c.kind, c.tag, c.status)));
        }
    }
    let mut out = String::new();
    let label = rows
        .iter()
        .map(|(name, _)| name.len() + 1)
        .max()
        .unwrap_or(9)
        .max(9);
    for (name, value) in rows {
        let _ = writeln!(out, "{}", cut(&format!("{name:<label$}{value}"), width()));
    }
    out
}

/// The conclusions part of `rivulet status`: what needs you and what tells
/// why, and with `all` the rest; the most important first.
pub(crate) fn status_conclusions(
    list: &[rivulet_control::types::Conclusion],
    all: bool,
    names: &Names,
    now: u64,
) -> String {
    use rivulet_control::types::ConclusionLevel;
    let shown: Vec<_> = list
        .iter()
        .filter(|c| all || c.level >= ConclusionLevel::TellsWhy)
        .collect();
    if shown.is_empty() {
        return if all {
            "\nno conclusions\n".into()
        } else {
            "\nnothing needs you\n".into()
        };
    }
    format!("\n{}", conclusions::brief(&shown, names, now))
}

/// What `rivulet why` needs to find the conclusions on a destination's
/// path: the current network and every conclusion that holds.
#[derive(Clone, Copy)]
pub(crate) struct OnPath<'a> {
    pub(crate) network: Option<&'a str>,
    pub(crate) conclusions: &'a [rivulet_control::types::Conclusion],
    pub(crate) names: &'a Names,
}

/// `s` when `n` is not one.
pub(crate) fn plural(n: impl Into<u64>) -> &'static str {
    if n.into() == 1 { "" } else { "s" }
}

/// The member each group uses now, such as `proxy → tokyo, udp → snell`:
/// the groups traffic uses, manual ones first.
fn in_use(state: &RuntimeState) -> String {
    let mut parts: Vec<String> = Vec::new();
    for (group, member) in &state.selectors {
        parts.push(format!("{group} → {member}"));
    }
    for (group, status) in &state.groups {
        if status.manual || !status.in_use {
            continue;
        }
        match (&status.tcp, &status.udp) {
            (Some(tcp), Some(udp)) if tcp != udp => {
                parts.push(format!("{group} → {tcp} (UDP {udp})"))
            }
            (Some(member), _) | (None, Some(member)) => parts.push(format!("{group} → {member}")),
            (None, None) => {}
        }
    }
    parts.join(", ")
}

/// A network as `rivulet status` and `rivulet events` show it, such as
/// `Home (wifi 1f3a9c0d5e7b2468)`.
fn network_line(n: &rivulet_control::types::NetworkIdentity) -> String {
    format!("{} ({} {})", n.name, wire_name(n.kind), n.id)
}

/// `rivulet networks list`: one network a row, the current one first and
/// marked; `wide` adds the identifiers.
pub(crate) fn networks(
    list: &[rivulet_control::types::NetworkIdentity],
    current: Option<&str>,
    wide: bool,
) -> String {
    use rivulet_control::types::NetworkNameSource;
    if list.is_empty() {
        return "no networks\n".into();
    }
    let mut list: Vec<_> = list.iter().collect();
    list.sort_by_key(|n| current != Some(n.id.as_str()));
    let rows: Vec<Vec<String>> = list
        .iter()
        .map(|n| {
            let mut row = vec![
                if current == Some(n.id.as_str()) {
                    "*"
                } else {
                    ""
                }
                .into(),
                n.name.clone(),
                wire_name(n.kind),
                match n.name_source {
                    NetworkNameSource::User => "you",
                    NetworkNameSource::Wifi => "wi-fi",
                    NetworkNameSource::Derived => "gateway",
                }
                .into(),
                n.wifi_name.clone().unwrap_or_else(|| "-".into()),
                n.gateway.clone().unwrap_or_else(|| "-".into()),
            ];
            if wide {
                row.push(n.id.clone());
            }
            row
        })
        .collect();
    let mut header = vec!["", "NAME", "KIND", "NAMED BY", "WI-FI", "GATEWAY"];
    if wide {
        header.push("ID");
    }
    table_or_fitted(&header, &rows, &[1, 4, 5], wide)
}

/// What a patch's operations address, such as `upsert outbound 'a'; set route`.
pub(crate) fn ops_summary(ops: &Value) -> String {
    let parts: Vec<String> = ops
        .as_array()
        .into_iter()
        .flatten()
        .map(|op| match op["op"].as_str() {
            Some("set") => format!("set {}", text(&op["section"])),
            Some(name @ ("insert_rule" | "replace_rule" | "remove_rule")) => {
                let at = ["rule", "before", "after"]
                    .into_iter()
                    .find(|k| !op[*k].is_null())
                    .map(|k| match &op[k] {
                        Value::String(n) => format!(" {k} '{n}'"),
                        // Counted from one, as `rivulet rules list` does.
                        other if k == "rule" => format!(" rule {}", ordinal(other)),
                        other => format!(" {k} rule {}", ordinal(other)),
                    })
                    .unwrap_or_default();
                let what = op["value"]["name"]
                    .as_str()
                    .map(|n| format!(" '{n}'"))
                    .unwrap_or_default();
                format!("{name}{what} in {}{at}", text(&op["section"]))
            }
            Some("rename") => format!(
                "rename {} '{}' to '{}'",
                text(&op["section"]),
                text(&op["name"]),
                text(&op["to"])
            ),
            Some(name) => format!("{name} {} '{}'", text(&op["section"]), text(&op["name"])),
            None => "?".into(),
        })
        .collect();
    if parts.is_empty() {
        "-".into()
    } else {
        parts.join("; ")
    }
}

pub(crate) fn review(t: &rivulet_control::types::InsightReview) -> String {
    let mut out = format!(
        "{} – {}  {} closed, {} errors ({} clusters)\n",
        local(t.since_ms),
        local(t.until_ms),
        t.closed,
        t.failed,
        t.burst_count
    );
    if t.partial {
        out.push_str("partial record\n");
    }
    if t.burst_count > t.bursts.len() as u64 {
        let _ = writeln!(out, "showing the latest {} clusters", t.bursts.len());
    }
    for b in &t.bursts {
        let _ = writeln!(
            out,
            "{}  {} errors in {} ms  {} without a session",
            local(b.first_ms),
            b.failed,
            b.last_ms - b.first_ms,
            b.unlinked
        );
        if let Some(s) = b.session {
            let _ = writeln!(
                out,
                "  {} on session {}@{}",
                b.linked, s.id, s.established_ms
            );
        }
        let _ = writeln!(out, "  outbound: {}", b.outbound);
        for s in &b.signals {
            let _ = writeln!(out, "  {}  {:?} {:?}", s.at_ms, s.protocol, s.signal);
        }
        for c in &b.changes {
            let _ = writeln!(out, "  {}  network {:?}", c.at_ms, c.change);
        }
        let _ = writeln!(out, "  ends in [{}, {})", b.since_ms, b.until_ms);
        for p in &b.peers {
            let _ = writeln!(
                out,
                "    {:?}: {} closed, {} errors, {} completed, {} first bytes",
                p.scope, p.closed, p.failed, p.completed, p.downloaded
            );
        }
        if let Some(d) = &b.next_download {
            let _ = writeln!(
                out,
                "  {}  downstream on new session {}@{}  flow {}",
                d.at_ms, d.session.id, d.session.established_ms, d.id
            );
        }
    }
    if !t.history.is_empty() || t.history_truncated {
        out.push_str("retained session failures (up to seven days)\n");
        if t.history_truncated {
            out.push_str("older records discarded\n");
        }
        for h in &t.history {
            let _ = writeln!(
                out,
                "  {}  {} errors  {}@{}",
                local(h.last_ms),
                h.failed,
                h.session.id,
                h.session.established_ms
            );
        }
    }
    out
}

/// `rivulet insight incidents`: each entry covers a whole incident, not a count of packets.
pub(crate) fn incidents(t: &rivulet_control::types::InsightIncidents, names: &Names) -> String {
    let mut out = String::new();
    if t.truncated {
        out.push_str("older incidents in this period may have been discarded\n");
    }
    if t.routing_loops.is_empty() {
        out.push_str("no recorded routing loops\n");
        return out;
    }
    for i in &t.routing_loops {
        let action = match i.action {
            rivulet_control::types::IncidentAction::Dropped => "dropped",
        };
        let recovery = match i.recovery {
            rivulet_control::types::IncidentRecovery::Unconfirmed => "unconfirmed",
        };
        let network = i
            .network_id
            .as_deref()
            .map_or_else(|| "unknown network".to_owned(), |id| names.network(id));
        let _ = writeln!(
            out,
            "{} – {}  {}  {} {}\n  routing loop  alerts: {}  {action}  recovery {recovery}",
            local(i.first_ms),
            local(i.last_ms),
            network,
            i.inbound,
            i.transport,
            i.alerts
        );
    }
    out
}

/// `rivulet insight timeline`: one line per event, oldest first.
pub(crate) fn timeline(t: &rivulet_control::types::InsightTimeline, names: &Names) -> String {
    if t.entries.is_empty() {
        return "no events\n".into();
    }
    let mut out = String::new();
    let mut network = None;
    for entry in &t.entries {
        // The network once, when it changes.
        if entry.network_id != network {
            network = entry.network_id.clone();
            if let Some(id) = &network {
                let _ = writeln!(out, "on {}", names.network(id));
            }
        }
        let line = format!(
            "{} {}{}",
            local(entry.at_ms),
            event_named(&entry.event, names),
            entry.event.by(entry.actor.as_deref())
        );
        let _ = writeln!(out, "{}", cut(&line, width()));
    }
    out
}

/// `rivulet overlays list`, as seen at `now` (Unix milliseconds).
pub(crate) fn overlays(list: &[Overlay], now: u64) -> String {
    if list.is_empty() {
        return "no temporary modifications\n".into();
    }
    let rows: Vec<_> = list
        .iter()
        .map(|o| {
            vec![
                o.id.to_string(),
                local(o.created_at_ms),
                o.expires_at_ms
                    .map_or_else(|| "-".into(), |at| left(at, now)),
                o.actor.clone().unwrap_or_else(|| "-".into()),
                ops_summary(&o.ops),
                o.note.clone().unwrap_or_default(),
            ]
        })
        .collect();
    fitted(
        &[
            "ID",
            &format!("ADDED ({})", zone()),
            "EXPIRES",
            "ACTOR",
            "CHANGES",
            "NOTE",
        ],
        &rows,
        &[3, 4, 5],
    )
}

/// `rivulet overlays add`, as seen at `now` (Unix milliseconds).
pub(crate) fn overlay_added(added: &OverlayAdded, now: u64) -> String {
    let expires = added.expires_at_ms.map_or_else(String::new, |at| {
        format!("; expires {} {} ({})", local(at), zone(), left(at, now))
    });
    format!(
        "added temporary modification {}; applied generation {}{expires}\n",
        added.id, added.generation
    )
}

/// The command that writes `patch`, read from `source`, to the configuration
/// file. A patch with a credential is not repeated.
pub(crate) fn lasting(source: &crate::args::PatchSource, patch: &str) -> String {
    let quoted = |word: &str| format!("'{}'", word.replace('\'', r"'\''"));
    let source = match &source.file {
        Some(file) if file.as_os_str() != "-" => {
            let file = file.to_string_lossy();
            let plain = |c: char| c.is_ascii_alphanumeric() || "-_./".contains(c);
            if file.chars().all(plain) {
                file.into_owned()
            } else {
                quoted(&file)
            }
        }
        _ if rivulet_config::secrets::hide_text(patch) != patch => {
            "--inline '<the same patch>'".into()
        }
        _ => format!("--inline {}", quoted(patch.trim())),
    };
    format!("{} config edit {source}", program())
}

/// The lines `after` changes in `before`: removed lines with `-`, added
/// ones with `+`, each with its line number in the version it is from. Prints
/// the lines of `shown_before` and `shown_after`, the same texts with their
/// credentials hidden.
pub(crate) fn line_diff(
    before: &str,
    after: &str,
    shown_before: &str,
    shown_after: &str,
) -> String {
    let lines = |text| str::lines(text).collect::<Vec<_>>();
    let (mut old, mut new) = (lines(before), lines(after));
    let (shown_old, shown_new) = (lines(shown_before), lines(shown_after));
    if old.len() != shown_old.len() || new.len() != shown_new.len() {
        // A text that could not be read was hidden as a whole.
        (old, new) = (shown_old.clone(), shown_new.clone());
    }
    let (n, m) = (old.len(), new.len());
    // Too large to align line by line: say so instead.
    if n.saturating_mul(m) > 4_000_000 {
        return "the configuration file would change (too large to show the lines)\n".into();
    }
    let mut lcs = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i][j] = if old[i] == new[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let mut out = String::new();
    let (mut i, mut j) = (0, 0);
    while i < n || j < m {
        if i < n && j < m && old[i] == new[j] {
            i += 1;
            j += 1;
        } else if j == m || (i < n && lcs[i + 1][j] >= lcs[i][j + 1]) {
            let _ = writeln!(out, "{:>5} - {}", i + 1, shown_old[i]);
            i += 1;
        } else {
            let _ = writeln!(out, "{:>5} + {}", j + 1, shown_new[j]);
            j += 1;
        }
    }
    if out.is_empty() {
        "the configuration file would not change\n".into()
    } else {
        format!("configuration file changes:\n{out}")
    }
}

fn kind(id: &rivulet_config::ComponentId) -> String {
    serde_json::to_value(id.kind)
        .ok()
        .and_then(|v| v.as_str().map(|s| s.replace('_', " ")))
        .unwrap_or_default()
}

fn change_summary(plan: &Plan) -> String {
    let count = |c: Change| plan.components.iter().filter(|x| x.change == c).count() as u64;
    summary(
        [
            count(Change::Added),
            count(Change::Removed),
            count(Change::Modified),
        ],
        [
            plan.route_rules_changed,
            plan.route_settings_changed,
            plan.dns_rules_changed,
            plan.dns_settings_changed,
            plan.control_changed,
            plan.subscriptions_changed,
            plan.latency_test_changed,
        ],
    )
}

/// Components added, removed and modified, and the sections that changed.
fn summary(components: [u64; 3], sections: [bool; 7]) -> String {
    let mut parts = Vec::new();
    for (n, name) in components.into_iter().zip(["added", "removed", "modified"]) {
        if n > 0 {
            parts.push(format!("{n} {name}"));
        }
    }
    for (changed, name) in sections.into_iter().zip([
        "route rules",
        "route settings",
        "dns rules",
        "dns settings",
        "control",
        "subscriptions",
        "latency test",
    ]) {
        if changed {
            parts.push(name.to_string());
        }
    }
    if parts.is_empty() {
        "no changes".into()
    } else {
        parts.join(", ")
    }
}

/// A history entry's change: its configuration's, then the other parts it
/// changed.
fn history_changes(entry: &HistoryEntry) -> String {
    use rivulet_control::types::{HistoryKind, HistoryLayer as L, HistoryVerb};
    if entry.switched {
        return "another configuration".into();
    }
    let c = &entry.changes;
    let count = |verb: HistoryVerb| {
        c.items
            .iter()
            .filter(|i| i.change == verb && i.kind != HistoryKind::Rule)
            .map(|i| i.count)
            .sum()
    };
    let config = summary(
        [
            count(HistoryVerb::Added),
            count(HistoryVerb::Removed),
            count(HistoryVerb::Modified),
        ],
        [
            c.route_rules_changed,
            c.route_settings_changed,
            c.dns_rules_changed,
            c.dns_settings_changed,
            c.control_changed,
            c.subscriptions_changed,
            c.latency_test_changed,
        ],
    );
    let layers = entry.changed.iter().map(|layer| match layer {
        L::Device => "device settings",
        L::Overlays => "temporary modifications",
        L::BaseDir => "base directory",
        L::Managed => "managed source",
        L::Config => "configuration",
    });
    let mut parts: Vec<&str> = layers.collect();
    if !entry.ended.is_empty() {
        parts.push("temporary modifications");
    }
    let notes: Vec<_> = c
        .rule_notes
        .iter()
        .map(|note| {
            let key = if note.first == note.last {
                "history_rule_note"
            } else if note.below {
                "history_rule_footer"
            } else {
                "history_rule_heading"
            };
            let phrase = crate::text::get(crate::text::MESSAGE, key).expect("rule comment phrase");
            crate::text::fill(
                phrase,
                &[
                    ("first", &(note.first + 1).to_string()),
                    ("last", &(note.last + 1).to_string()),
                ],
            )
        })
        .collect();
    parts.extend(notes.iter().map(String::as_str));
    if parts.is_empty() || config != "no changes" {
        parts.insert(0, &config);
    }
    parts.join(", ")
}

pub(crate) fn dns_advisories(out: &mut String, dns: &serde_json::Value) {
    for notice in dns["advisories"].as_array().into_iter().flatten() {
        if let (Some(code), Some(message)) = (
            notice["reason"]["code"].as_str(),
            notice["message"].as_str(),
        ) {
            let _ = writeln!(out, "hint [{code}]: {message}");
        }
    }
}

/// `rivulet config plan`: what changes, with the effective settings the
/// preview lists: `all` of them, or those that change and are worth showing.
/// `more` says how to see the settings that stay.
pub(crate) fn plan(preview: &Preview, all: bool, more: &str) -> String {
    let diff = &preview.diff;
    let mut out = format!(
        "plan against generation {}: {}\n",
        preview.base_generation,
        change_summary(diff)
    );
    for c in &diff.components {
        let sign = match c.change {
            Change::Added => '+',
            Change::Removed => '-',
            _ => '~',
        };
        let _ = writeln!(out, "  {sign} {} '{}'", kind(&c.id), c.id.tag);
    }
    let rebuilt: Vec<_> = diff
        .affected
        .iter()
        .filter(|a| diff.components.iter().all(|c| c.id != a.id))
        .collect();
    if !rebuilt.is_empty() {
        let _ = writeln!(out, "rebuilt because of their dependencies:");
        for a in rebuilt {
            let _ = writeln!(
                out,
                "  {} '{}': {}",
                kind(&a.id),
                a.id.tag,
                a.reasons.join("; ")
            );
        }
    }
    if !preview.rebuilt.is_empty() {
        let _ = writeln!(out, "also rebuilt by the engine:");
        for r in &preview.rebuilt {
            let _ = writeln!(
                out,
                "  {} '{}': {}",
                r.kind.replace('_', " "),
                r.tag,
                r.reason
            );
        }
    }
    if !preview.invalidated.is_empty() {
        let _ = writeln!(out, "temporary modifications that would be removed:");
        for i in &preview.invalidated {
            let _ = writeln!(out, "  {}: {}", i.id, i.reason);
        }
    }
    if !preview.findings.is_empty() {
        let _ = writeln!(out, "rule findings:");
        out.push_str(&findings("  ", &preview.findings));
    }
    let _ = writeln!(
        out,
        "{} active flow{} use affected components",
        preview.affected_flows,
        if preview.affected_flows == 1 { "" } else { "s" }
    );
    if let Some(dns) = &preview.dns {
        dns_advisories(&mut out, dns);
    }
    let shown = |fact: &&ConfigFact| all || plan_facts::notable(fact);
    plan_facts::write(&mut out, preview.facts.iter().filter(shown));
    if preview.facts_unchanged > 0 {
        let _ = writeln!(
            out,
            "{} more settings unchanged; {more}",
            preview.facts_unchanged
        );
    }
    if preview.facts_omitted > 0 {
        let _ = writeln!(
            out,
            "{} more settings left out: too many for one reply",
            preview.facts_omitted
        );
    }
    out
}

/// A rule position as people read it: from 1. Positions on the wire count
/// from 0.
fn ordinal(value: &Value) -> String {
    value
        .as_u64()
        .map_or_else(|| text(value), |i| (i + 1).to_string())
}

/// The wire name of a `flow_rejected` cause.
fn reject_cause(c: rivulet_control::RejectCause) -> &'static str {
    match c {
        rivulet_control::RejectCause::Rule => "rule",
        rivulet_control::RejectCause::FlowLimit => "flow_limit",
        rivulet_control::RejectCause::Block => "block",
        rivulet_control::RejectCause::Unsupported => "unsupported",
        rivulet_control::RejectCause::Observation => "observation",
    }
}

/// This machine's offset from UTC now, in seconds: every time the command
/// shows is at this offset, and column headers name it ([`zone`]). Tests
/// use UTC.
#[cfg(not(test))]
fn zone_offset() -> i32 {
    use std::sync::OnceLock;
    static OFFSET: OnceLock<i32> = OnceLock::new();
    *OFFSET.get_or_init(|| {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        rivulet_engine::local_offset_s(now)
    })
}
#[cfg(test)]
fn zone_offset() -> i32 {
    0
}

/// The default file of `rivulet report` asked for at `now_ms`:
/// `rivulet-report-YYYYMMDD-HHMMSS.jsonl` in local time.
pub fn report_file(now_ms: u64) -> String {
    let stamp: String = local(now_ms)
        .chars()
        .filter_map(|c| match c {
            '-' | ':' => None,
            ' ' => Some('-'),
            c => Some(c),
        })
        .collect();
    format!("rivulet-report-{stamp}.jsonl")
}

/// What `rivulet report` wrote.
pub fn report_written(path: &std::path::Path, lines: usize, size: usize) -> String {
    format!(
        "{}: {lines} lines, {}\n",
        path.display(),
        bytes(size as u64)
    )
}

/// The moment the command line names, seen at `now` (Unix milliseconds).
pub(crate) fn moment(when: When, now: u64) -> u64 {
    moment_at(when, now, zone_offset())
}

/// The moment a period that starts at `since` ends: a time without a date
/// is the first one after its start, which may be yet to come.
pub(crate) fn until(when: When, since: Option<When>, now: u64) -> u64 {
    until_at(when, since, now, zone_offset())
}

fn until_at(when: When, since: Option<When>, now: u64, offset_s: i32) -> u64 {
    let end = moment_at(when, now, offset_s);
    let early = since.is_some_and(|since| moment_at(since, now, offset_s) > end);
    if early && matches!(when, When::At { date: None, .. }) {
        end + DAY as u64 * 1000
    } else {
        end
    }
}

const DAY: i64 = 86_400;

fn moment_at(when: When, now: u64, offset_s: i32) -> u64 {
    let (date, second) = match when {
        When::Ago(ms) => return now.saturating_sub(ms),
        When::At { date, second } => (date, i64::from(second)),
    };
    let utc = |day: i64| ((day * DAY + second - i64::from(offset_s)) * 1000).max(0) as u64;
    if let Some((year, month, day)) = date {
        // Days-from-civil (Howard Hinnant), the inverse of `utc`'s.
        let (year, month) = (i64::from(year), i64::from(month));
        let year = if month <= 2 { year - 1 } else { year };
        let (era, yoe) = (year.div_euclid(400), year.rem_euclid(400));
        let doy = (153 * ((month + 9) % 12) + 2) / 5 + i64::from(day) - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        return utc(era * 146_097 + doe - 719_468);
    }
    let today = (now as i64 / 1000 + i64::from(offset_s)).div_euclid(DAY);
    let at = utc(today);
    if at > now { utc(today - 1) } else { at }
}

/// Unix milliseconds as local `YYYY-MM-DD HH:MM:SS`.
fn local(ms: u64) -> String {
    at_offset(ms, zone_offset())
}

/// The local offset as headers name it: `UTC+08:00`.
fn zone() -> String {
    offset_label(zone_offset())
}

/// Formats Unix milliseconds as `YYYY-MM-DD HH:MM:SS` at `offset_s`
/// seconds east of UTC.
fn at_offset(ms: u64, offset_s: i32) -> String {
    utc(ms.saturating_add_signed(i64::from(offset_s) * 1000))
}

/// `UTC`, or `UTC+08:00` for an offset of eight hours east.
fn offset_label(offset_s: i32) -> String {
    if offset_s == 0 {
        return "UTC".into();
    }
    let sign = if offset_s < 0 { '-' } else { '+' };
    let minutes = offset_s.unsigned_abs() / 60;
    format!("UTC{sign}{:02}:{:02}", minutes / 60, minutes % 60)
}

/// Formats Unix milliseconds as UTC `YYYY-MM-DD HH:MM:SS`.
fn utc(ms: u64) -> String {
    let secs = ms / 1000;
    let (days, rest) = (secs / 86_400, secs % 86_400);
    // Civil-from-days (Howard Hinnant), valid for every u64 day count we can meet.
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

pub(crate) fn config(view: &rivulet_control::types::ConfigView) -> String {
    let mut text = String::new();
    if !view.managed_sections.is_empty() {
        let _ = writeln!(
            text,
            "// Sections supplied by the provider: {}",
            view.managed_sections.join(", ")
        );
    }
    let _ = writeln!(text, "{:#}", view.config);
    text
}

pub(crate) fn managed(status: &rivulet_control::types::ManagedStatus) -> String {
    serde_json::to_string_pretty(status).expect("managed status serializes") + "\n"
}

/// What becomes of the provider's rules and nodes once the file has its own.
pub(crate) fn takeover(nodes: &rivulet_control::types::TakeoverNodes) -> String {
    let mut text = "the rules no longer follow the provider\n".to_owned();
    if let Some(name) = &nodes.subscription {
        let _ = writeln!(text, "nodes keep updating from the subscription '{name}'");
    }
    if nodes.fixed_nodes > 0 {
        let _ = writeln!(text, "nodes that no longer update: {}", nodes.fixed_nodes);
    }
    text
}

pub(crate) fn profiles(profiles: &[rivulet_control::types::ProfileInfo]) -> String {
    let rows = profiles
        .iter()
        .map(|p| {
            vec![
                if p.current { "*" } else { "" }.into(),
                p.name.clone(),
                p.modified_at_ms.map_or_else(|| "-".into(), local),
                p.source.clone().unwrap_or_else(|| "-".into()),
                // When the provider last answered, whether it had anything new or not.
                p.checked_at_ms
                    .or(p.updated_at_ms)
                    .map_or_else(|| "-".into(), local),
            ]
        })
        .collect::<Vec<_>>();
    table(
        &[
            "",
            "PROFILE",
            &format!("MODIFIED ({})", zone()),
            "PROVIDER",
            &format!("UPDATED ({})", zone()),
        ],
        &rows,
    )
}

/// `rivulet devices list`.
pub(crate) fn devices(devices: &[rivulet_control::types::LinkedDevice]) -> String {
    if devices.is_empty() {
        return "no paired devices\n".into();
    }
    let now = now_ms();
    let rows = devices
        .iter()
        .map(|d| {
            vec![
                d.name.clone(),
                wire_name(d.platform),
                wire_name(d.state),
                d.last_seen_ms.map_or_else(|| "-".into(), |t| ago(t, now)),
                d.follows.clone().unwrap_or_else(|| "-".into()),
                // Only who entered a code here can follow.
                if d.role == rivulet_control::types::LinkRole::Guest {
                    on(d.may_follow)
                } else {
                    "-".into()
                },
                level(
                    d.access.is_some(),
                    d.access.as_ref().is_some_and(|a| a.manage),
                ),
                level(d.lets_look, d.lets_manage),
            ]
        })
        .collect::<Vec<_>>();
    fitted(
        &[
            "DEVICE",
            "SYSTEM",
            "STATE",
            "SEEN",
            "FOLLOWS",
            "MAY FOLLOW",
            "MAY HERE",
            "MAY THERE",
        ],
        &rows,
        &[0, 4],
    )
}

/// What letting `device` manage this one means, in words for whoever has not
/// done it before.
pub(crate) fn may_manage(
    device: &rivulet_control::types::LinkedDevice,
    profiles: &[rivulet_control::types::ProfileInfo],
) -> String {
    let name = &device.name;
    let mut text = format!(
        "'{name}' can then switch nodes, change rules and use another profile of this device \
         without asking you.\n\
         It can cut this device off the network, or let sites bypass the proxy and see your real \
         address.\n\
         It sees which sites you visit and with which app, but no passwords and nothing inside \
         encrypted pages.\n"
    );
    let following = profiles
        .iter()
        .filter(|p| p.follows.as_ref().is_some_and(|f| f.device == device.id));
    for profile in following {
        let _ = writeln!(
            text,
            "The profile '{}' here follows '{name}': it can put that one in use, and your traffic \
             goes through servers it chooses.",
            profile.name
        );
    }
    text.push_str(&format!(
        "The app tells you of every change, and `{} changes undo` takes it back within an \
         hour. Allow this only for a device of your own.\n",
        program()
    ));
    text
}

/// How far one device may go with another.
fn level(look: bool, manage: bool) -> String {
    match (look, manage) {
        (_, true) => "manage",
        (true, false) => "look",
        _ => "off",
    }
    .into()
}

/// Whether who made a change undid it.
fn undone(why: &rivulet_control::Reason) -> bool {
    *why == rivulet_control::Reason::change_undone()
}

/// `rivulet changes list`.
pub(crate) fn changes(list: &[AgentChange]) -> String {
    if list.is_empty() {
        return "no changes by agents or paired devices\n".into();
    }
    let now = now_ms();
    let rows: Vec<_> = list
        .iter()
        .map(|c| {
            let by = c.actor.clone().unwrap_or_else(|| "-".into());
            let state = match (&c.taken_back, c.confirming_until_ms) {
                (Some(why), _) if undone(why) => "undone".into(),
                (Some(_), _) => "taken back".into(),
                (None, Some(until)) => format!("to be confirmed, {}", left(until, now)),
                (None, None) if c.left => "not confirmed, could not be taken back".into(),
                (None, None) if c.undoable => "in effect".into(),
                (None, None) => "in effect, cannot be undone".into(),
            };
            vec![c.id.to_string(), by, ago(c.at_ms, now), changed(c), state]
        })
        .collect();
    let mut out = fitted(&["ID", "BY", "WHEN", "CHANGES", "STATE"], &rows, &[1, 3]);
    for (id, why) in list
        .iter()
        .filter_map(|c| Some((c.id, c.taken_back.as_ref().filter(|why| !undone(why))?)))
    {
        let _ = writeln!(out, "{id}: {}", reason(why));
    }
    out
}

/// What a change did, in the names the configuration has for it.
fn changed(c: &AgentChange) -> String {
    let mut parts = Vec::new();
    let sections = |list: &[SectionChange], what: &str| -> Vec<String> {
        let one = |s: &SectionChange| format!("{what}{} ({})", s.section.key(), s.changed);
        list.iter().map(one).collect()
    };
    parts.extend(c.profile.iter().map(|name| format!("profile {name}")));
    parts.extend(sections(&c.sections, ""));
    if c.file && c.sections.is_empty() {
        parts.push("comments".into());
    }
    parts.extend(sections(&c.temporary, "temporary "));
    if c.removed_overlays > 0 {
        parts.push(format!("removed temporary ({})", c.removed_overlays));
    }
    let selected = c.selections.iter();
    parts.extend(selected.map(|s| format!("{}: {}", s.group, s.member)));
    parts.extend(c.mode.iter().map(|mode| format!("mode {mode}")));
    parts.extend(c.capture.is_some().then(|| "capture".to_owned()));
    parts.extend(
        c.standby
            .map(|on| format!("standby {}", if on { "on" } else { "off" })),
    );
    parts.extend(c.device.iter().map(|key| format!("device {key}")));
    parts.join(", ")
}

fn on(on: bool) -> String {
    if on { "on" } else { "off" }.into()
}

/// `rivulet devices pair`, once a device used the code.
pub(crate) fn paired(paired: &[rivulet_control::types::LinkedDevice], follow: bool) -> String {
    let mut out = devices(paired);
    if follow && let [device] = paired {
        let _ = writeln!(
            out,
            "\n{0} paired to follow this device, so that is allowed now; to stop: {2} devices disallow-follow {1}",
            device.name,
            shell_word(&device.name),
            program()
        );
    }
    out
}

/// `text` as one word of a shell command, quoted when it has to be.
fn shell_word(text: &str) -> String {
    let plain = !text.is_empty()
        && !text.starts_with('-')
        && text
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | ':'));
    if plain {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

/// `rivulet devices join`.
pub(crate) fn joined(joined: &rivulet_control::types::LinkJoined) -> String {
    let mut out = devices(std::slice::from_ref(&joined.device));
    if !joined.profiles.is_empty() {
        out += "\n";
        out += &linked_profiles(&joined.profiles);
    }
    out
}

/// `rivulet devices profiles`.
pub(crate) fn linked_profiles(profiles: &[rivulet_control::types::LinkProfile]) -> String {
    let rows = profiles
        .iter()
        .map(|p| {
            vec![
                if p.current { "*" } else { "" }.into(),
                p.name.clone(),
                p.modified_at_ms.map_or_else(|| "-".into(), local),
                p.followed_by.clone().unwrap_or_else(|| "-".into()),
            ]
        })
        .collect::<Vec<_>>();
    fitted(
        &[
            "",
            "PROFILE",
            &format!("MODIFIED ({})", zone()),
            "FOLLOWED BY",
        ],
        &rows,
        &[1, 3],
    )
}

/// `rivulet devices pair`: what another device scans.
pub(crate) fn link_code(code: &rivulet_control::types::LinkCode) -> String {
    let drawing = match width() {
        // Nobody scans a file.
        usize::MAX => String::new(),
        columns => qr(&code.code, columns).unwrap_or_default(),
    };
    format!(
        "{drawing}{}\nholds for one device until {}\n",
        code.code,
        local(code.expires_ms)
    )
}

/// A QR code of half blocks, two rows of modules to a line: black on white
/// whatever the terminal's colours are, with the quiet zone readers need.
/// `None` where it does not fit.
fn qr(text: &str, columns: usize) -> Option<String> {
    use qrcodegen::{QrCode, QrCodeEcc};
    const QUIET: i32 = 4;
    let code = QrCode::encode_text(text, QrCodeEcc::Low).ok()?;
    let range = -QUIET..code.size() + QUIET;
    if range.len() > columns {
        return None;
    }
    let mut out = String::new();
    for y in range.clone().step_by(2) {
        out.push_str("\x1b[38;5;16;48;5;231m");
        for x in range.clone() {
            out.push(match (code.get_module(x, y), code.get_module(x, y + 1)) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            });
        }
        out.push_str("\x1b[0m\n");
    }
    Some(out)
}

/// `rivulet follow status`.
pub(crate) fn following(status: &rivulet_control::types::FollowStatus) -> String {
    use rivulet_control::types::{FollowAdded, FollowLeftOutCause, FollowState};
    let now = now_ms();
    let source = &status.source;
    let mut out = format!(
        "{} follows {} on {}\n",
        status.name,
        source.profile,
        source.device_name.as_deref().unwrap_or(&source.device)
    );
    out += &format!(
        "state: {}\n",
        match status.state {
            FollowState::Waiting => "waiting for the first version, traffic is refused",
            FollowState::Current => "up to date",
            FollowState::Unreachable => "the device cannot be reached, using the last version",
            FollowState::Refused =>
                "the newest version does not work here, using the last one that does",
            FollowState::Gone =>
                "the device has no such configuration any more, using the last version",
            FollowState::Unpaired => "not paired any more, using the last version",
            FollowState::NotAllowed =>
                "the device does not allow following it, using the last version",
        }
    );
    if let Some(problem) = &status.problem {
        out += &format!("reason: {}\n", problem.error);
        if let Some(step) = problem.details.as_ref().and_then(next_step) {
            out += &format!("{step}\n");
        }
    }
    if let Some(version) = &status.version {
        out += &format!("received: {}\n", local(version.received_at_ms));
    }
    if let Some(checked) = status.checked_at_ms {
        out += &format!("checked: {}\n", ago(checked, now));
    }
    for left in &status.left_out {
        let kind = match left.kind {
            FollowAdded::Node => "node",
            FollowAdded::Endpoint => "endpoint",
            FollowAdded::Subscription => "subscription",
        };
        out += &match (left.cause, &left.group) {
            (FollowLeftOutCause::GroupGone, Some(group)) => {
                format!(
                    "{kind} {} is not in {group}: no such group any more\n",
                    left.name
                )
            }
            (FollowLeftOutCause::NameTaken, _) => {
                format!("{kind} {} is left out: the name is taken\n", left.name)
            }
            _ => format!(
                "{kind} {} is left out: it does not work with this version\n",
                left.name
            ),
        };
    }
    out
}

/// `rivulet history`.
pub(crate) fn history(entries: &[HistoryEntry]) -> String {
    history_at(entries, zone_offset())
}

fn history_at(entries: &[HistoryEntry], offset_s: i32) -> String {
    let rows: Vec<_> = entries
        .iter()
        .map(|e| {
            vec![
                e.generation.to_string(),
                at_offset(e.applied_at_ms, offset_s),
                e.source
                    .map_or_else(|| "-".into(), |s| wire_name(s).replace('_', " ")),
                e.profile.clone().unwrap_or_else(|| "-".into()),
                e.actor.clone().unwrap_or_else(|| "-".into()),
                history_changes(e),
                if e.overlays.is_empty() {
                    "-".into()
                } else {
                    e.overlays
                        .iter()
                        .map(|o| o.id.to_string())
                        .collect::<Vec<_>>()
                        .join(",")
                },
            ]
        })
        .collect();
    let applied = format!("APPLIED ({})", offset_label(offset_s));
    fitted(
        &[
            "GEN", &applied, "SOURCE", "PROFILE", "ACTOR", "CHANGES", "OVERLAYS",
        ],
        &rows,
        &[3, 4, 5],
    )
}

/// `rivulet state`.
fn capture_summary(status: &rivulet_control::types::CaptureStatus) -> String {
    let state = |on: Option<bool>| match on {
        Some(true) => "on",
        Some(false) => "off",
        None => "unknown",
    };
    let (desired, actual) = (&status.desired, &status.actual);
    let inbound = desired
        .inbound
        .as_ref()
        .map_or(String::new(), |tag| format!(" ({tag})"));
    format!(
        "system proxy: desired {}{inbound}, actual {}\nTUN: desired {}, actual {}",
        state(Some(desired.system_proxy)),
        state(actual.system_proxy),
        state(Some(desired.tun)),
        state(actual.tun),
    )
}

pub(crate) fn capture(status: &rivulet_control::types::CaptureStatus) -> String {
    let mut out = format!("{}\n", capture_summary(status));
    if let Some(name) = &status.device_name {
        let _ = writeln!(out, "device: {name}");
    }
    if status.platform_controlled {
        let _ = writeln!(out, "capture is controlled by the platform");
    }
    if let Some(reason) = &status.reason {
        let _ = writeln!(out, "{reason}");
    }
    if let Some(proxy) = &status.system_proxy {
        for service in &proxy.services {
            let _ = writeln!(
                out,
                "network service: {}",
                service.name.as_deref().unwrap_or(&service.id)
            );
        }
        let _ = writeln!(out, "system proxy owned by Rivulet: {}", proxy.owned);
        for (name, endpoint) in [
            ("HTTP", &proxy.http),
            ("HTTPS", &proxy.https),
            ("SOCKS", &proxy.socks),
        ] {
            if endpoint.enabled {
                let _ = writeln!(
                    out,
                    "{name}: {} port {}",
                    endpoint.host.as_deref().unwrap_or("unknown"),
                    endpoint
                        .port
                        .map_or("unknown".into(), |port| port.to_string())
                );
            } else {
                let _ = writeln!(out, "{name}: disabled");
            }
        }
        if proxy.pac_enabled || proxy.auto_discovery {
            let _ = writeln!(
                out,
                "automatic proxy: PAC {}, discovery {}",
                proxy.pac_enabled, proxy.auto_discovery
            );
        }
    }
    if let Some(tun) = &status.tun {
        if let Some(reason) = &tun.wake_dns {
            reason_line(&mut out, "  wake DNS", reason);
        }
        let _ = writeln!(out, "TUN interface: {}", tun.interface);
        if let Some(reason) = &tun.reason {
            let _ = writeln!(out, "{reason}");
        }
        if let Some(routes) = &tun.routes_present {
            let _ = writeln!(out, "routes present: {}", routes.join(", "));
        }
        if let Some(routes) = &tun.routes_missing
            && !routes.is_empty()
        {
            let _ = writeln!(out, "routes missing: {}", routes.join(", "));
        }
    }
    out
}

/// `rivulet mode`: the current mode and the ones to switch to.
pub(crate) fn modes(s: &RuntimeState) -> String {
    let mut out = format!("mode: {}\n", s.mode);
    if !s.modes.is_empty() {
        let _ = writeln!(out, "modes: {}", s.modes.join(", "));
    }
    out
}

fn group_latency(s: &RuntimeState, member: Option<&String>) -> String {
    member.and_then(|m| s.latency.get(m)).map_or_else(
        || "-".into(),
        |r| match r.unified_ms.or(r.cold_ms) {
            Some(ms) => format!("{ms} ms"),
            None => "failed".into(),
        },
    )
}

pub(crate) fn members(s: &RuntimeState, name: &str, group: &GroupStatus) -> String {
    let tcp = group.tcp.as_ref().or(s.selectors.get(name));
    let rows = group
        .members
        .iter()
        .map(|member| {
            let current = match (tcp == Some(member), group.udp.as_ref() == Some(member)) {
                (true, true) => "TCP, UDP",
                (true, false) => "TCP",
                (false, true) => "UDP",
                _ => "-",
            };
            vec![
                shell_word(member),
                current.into(),
                group_latency(s, Some(member)),
            ]
        })
        .collect::<Vec<_>>();
    table(&["MEMBER", "IN USE", "LATENCY"], &rows)
}

/// `rivulet groups list`: each group with the member it uses (and the one
/// for UDP when different), its size, the latency last measured through
/// the member in use and when an automatic group last probed.
pub(crate) fn groups(s: &RuntimeState) -> String {
    if s.groups.is_empty() && s.selectors.is_empty() {
        return "no groups\n".into();
    }
    let now = now_ms();
    let members = |group: &GroupStatus| {
        let whole = group.subscriptions.iter();
        let whole = whole.filter_map(|of| s.subscriptions.get(&of.name));
        group.members.len() + whole.map(Vec::len).sum::<usize>()
    };
    let rows: Vec<Vec<String>> = s
        .groups
        .iter()
        .map(|(tag, group)| {
            let using = group.tcp.as_ref().or(s.selectors.get(tag));
            let udp = match (&group.udp, using) {
                (Some(udp), Some(using)) if udp != using => udp.clone(),
                (None, Some(_)) => "refused".into(),
                _ => "-".into(),
            };
            vec![
                tag.clone(),
                if group.manual {
                    "manual".into()
                } else {
                    wire_name(group.kind)
                },
                using.cloned().unwrap_or_else(|| "-".into()),
                udp,
                members(group).to_string(),
                group_latency(s, using),
                group
                    .last_probe_ms
                    .map_or_else(|| "-".into(), |time| format!("{} ago", age(time, now))),
            ]
        })
        .collect();
    fitted(
        &[
            "GROUP", "KIND", "USING", "UDP", "MEMBERS", "LATENCY", "PROBED",
        ],
        &rows,
        &[0, 2, 3],
    )
}

/// `rivulet config facts`: each effective setting and where it comes from.
pub(crate) fn config_facts(facts: &rivulet_control::types::ConfigFacts) -> String {
    let mut out = format!("generation {}\n", facts.generation);
    plan_facts::write(&mut out, &facts.facts);
    wrap(&out, 4)
}

pub(crate) fn diagnose(result: &Diagnosis) -> String {
    fn line<T>(label: &str, step: &DiagnoseStep<T>, details: impl FnOnce(&T) -> String) -> String {
        let mut body = step.result.as_ref().map(details).unwrap_or_default();
        if let Some(reason) = &step.skipped {
            body = format!("skipped ({reason})");
        }
        if let Some(failure) = &step.failure {
            let class = enum_name(failure.class).replace('_', " ");
            let separator = if body.is_empty() { "" } else { " — " };
            let _ = write!(body, "{separator}{class}: {}", failure.message);
        }
        for assumption in &step.assumptions {
            let _ = write!(body, " [{assumption}]");
        }
        format!(
            "{label} ({} ms): {}",
            step.elapsed_ms,
            body.replace(['\r', '\n'], " ")
        )
    }

    [
        line("Capture", &result.capture, |capture| {
            capture_summary(capture).replace('\n', "; ")
        }),
        line("DNS", &result.dns, |dns| {
            dns.queries
                .iter()
                .map(|query| {
                    let source = query
                        .hosts
                        .as_ref()
                        .and_then(|hosts| hosts.get("source"))
                        .and_then(Value::as_str)
                        .or(query.answer_server.as_deref())
                        .or(query.server.as_deref())
                        .unwrap_or("route");
                    let rule = query
                        .rules
                        .as_ref()
                        .and_then(|trace| trace["decision"]["rule"].as_u64())
                        .map(|rule| format!(" by rule {}", rule + 1))
                        .unwrap_or_default();
                    let answer = query.failure.as_ref().map_or_else(
                        || {
                            if query.addresses.is_empty() {
                                "no addresses".into()
                            } else {
                                query
                                    .addresses
                                    .iter()
                                    .map(ToString::to_string)
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            }
                        },
                        |failure| failure.message.clone(),
                    );
                    let cache = query
                        .cache
                        .map(|cache| format!(", cache {}", enum_name(cache)))
                        .unwrap_or_default();
                    format!("{} via {source}{rule}{cache}: {answer}", query.query_type)
                })
                .collect::<Vec<_>>()
                .join("; ")
        }),
        line("Route", &result.route, |route| {
            let mut rule = match route.rule {
                Some(rule) => format!("rule {}", rule + 1),
                None if let Some(key) = route.trace["decision"]["inferred"].as_str() => {
                    format!("inferred {key} (default for this target)")
                }
                None => "final".into(),
            };
            if let Some(name) = &route.rule_name {
                let _ = write!(rule, " ({name})");
            }
            if !route.chain.is_empty() {
                let _ = write!(rule, " -> {}", route.chain.join(" -> "));
            }
            rule
        }),
        line("Probe", &result.probe, |probe| {
            if let Some(udp) = probe.udp_supported {
                if udp {
                    "UDP supported".into()
                } else {
                    String::new()
                }
            } else {
                let reached = if probe.tls_handshake {
                    "TCP connected, TLS verified"
                } else if probe.tcp_connected {
                    "TCP connected"
                } else {
                    ""
                };
                let Some(way) = &probe.way else {
                    return reached.into();
                };
                let ms =
                    |time: &InsightMeasure| format!("{:.0} ms", time.now_ms.unwrap_or_default());
                let parts: Vec<_> = way
                    .segments
                    .iter()
                    .map(|part| format!("{} {}", insight::leg(part.leg), ms(&part.time)))
                    .collect();
                let mut text = format!("{reached}; {} through {}", ms(&way.response), way.outbound);
                if !parts.is_empty() {
                    let _ = write!(text, " ({})", parts.join(", "));
                }
                text
            }
        }),
        line("Events", &result.events, |events| {
            if events.is_empty() {
                "no related events in the last 10 minutes".into()
            } else {
                events
                    .iter()
                    .map(|event| {
                        let kind = enum_name(event.kind).replace('_', " ");
                        let subject = event.name.clone().unwrap_or_else(|| event.tags.join(", "));
                        let separator = if subject.is_empty() { "" } else { " " };
                        format!(
                            "{} {kind}{separator}{subject}: {}",
                            event.at_ms, event.message
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("; ")
            }
        }),
    ]
    .join("\n")
        + "\n"
}

fn latency_kind(kind: LatencyErrorKind) -> String {
    enum_name(kind)
}

fn enum_name(value: impl serde::Serialize) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "error".into())
}

/// One test's outcome: `61 ms (new connection 324 ms, HTTP 204)`, or the
/// failed stage and why.
fn latency_outcome(r: &LatencyResult) -> String {
    match (r.cold_ms, &r.error) {
        (Some(cold), _) => {
            let mut details = vec![format!("new connection {cold} ms")];
            details.extend(r.status.map(|s| format!("HTTP {s}")));
            match r.unified_ms {
                Some(ms) => format!("{ms} ms ({})", details.join(", ")),
                None => details.join(", "),
            }
        }
        (None, Some(e)) => format!("{}: {}", latency_kind(e.kind), e.message),
        (None, None) => "no result".into(),
    }
}

fn ms_or_dash(ms: Option<u64>) -> String {
    ms.map_or_else(|| "-".into(), |ms| format!("{ms} ms"))
}

/// `rivulet test`: the unified latency, the new connection's and the
/// result; with `verbose`, the new connection's stages too.
pub(crate) fn latency(results: &[LatencyResult], verbose: bool) -> String {
    if results.is_empty() {
        return "nothing to test: no groups; name outbounds to test\n".into();
    }
    let rows: Vec<_> = results
        .iter()
        .map(|r| {
            let result = match (&r.error, r.status) {
                (Some(e), _) => format!("{}: {}", latency_kind(e.kind), e.message),
                (None, Some(s)) => format!("HTTP {s}"),
                (None, None) => String::new(),
            };
            let mut row = vec![
                r.outbound.clone(),
                ms_or_dash(r.unified_ms),
                ms_or_dash(r.cold_ms),
            ];
            if verbose {
                let s = r.segments.clone().unwrap_or_default();
                row.extend(
                    [s.resolve_ms, s.connect_ms, s.handshake_ms, s.request_ms].map(ms_or_dash),
                );
            }
            row.push(result);
            row
        })
        .collect();
    let mut urls: Vec<&str> = results.iter().map(|r| r.url.as_str()).collect();
    urls.dedup();
    let mut header = vec!["OUTBOUND", "LATENCY", "NEW CONNECTION"];
    if verbose {
        header.extend(["RESOLVE", "CONNECT", "HANDSHAKE", "REQUEST"]);
    }
    header.push("RESULT");
    let mut out = table(&header, &rows);
    let _ = writeln!(out, "\nurl: {}", urls.join(", "));
    out
}

fn network(n: Network) -> &'static str {
    match n {
        Network::Tcp => "tcp",
        Network::Udp => "udp",
        Network::Icmp => "icmp",
        Network::Ip => "ip",
    }
}

fn flow_state(s: FlowState) -> &'static str {
    match s {
        FlowState::Connecting => "connecting",
        FlowState::Established => "established",
        FlowState::Dropped => "dropped",
        FlowState::Closed => "closed",
        FlowState::Rejected => "rejected",
    }
}

/// How long ago `since` was at `now` (Unix milliseconds), rounded down to
/// the second: `45s`, `9m31s`, `2h5m`.
fn age(since: u64, now: u64) -> String {
    remaining(now.saturating_sub(since) / 1000 * 1000)
}

/// The wire name of a value serialized as a string, such as an end reason.
fn wire_name<T: serde::Serialize>(value: T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// The DOMAIN column of `rivulet flows`: a name other than the one in the
/// destination, with where it came from, such as `www.example.com (sniff)`.
fn shown_domain(f: &rivulet_control::types::Flow) -> String {
    match (&f.domain, f.domain_source) {
        (Some(_), Some(rivulet_control::types::DomainSource::Request)) | (None, _) => String::new(),
        (Some(name), Some(source)) => format!("{name} ({})", wire_name(source)),
        (Some(name), None) => name.clone(),
    }
}

/// How `rivulet flows count` names an origin.
fn origin_label(o: &rivulet_control::types::FlowOrigin) -> String {
    use rivulet_control::types::FlowOriginKind as Kind;
    match (o.kind, &o.name) {
        (Kind::Local, _) => "local".into(),
        (kind, Some(name)) => format!("{} {name} ({})", wire_name(kind), o.key),
        (kind, None) => format!("{} {}", wire_name(kind), o.key),
    }
}

/// A group's main outbound, with the number of others: `tokyo +2`.
fn group_outbound(group: &rivulet_control::types::FlowGroup) -> String {
    match (&group.outbound, group.other_outbounds) {
        (None, _) => "-".into(),
        (Some(outbound), 0) => outbound.clone(),
        (Some(outbound), others) => format!("{outbound} +{others}"),
    }
}

/// How `rivulet flows --by` names a target.
fn target_label(t: &rivulet_control::types::FlowTarget) -> String {
    use rivulet_control::types::FlowTargetKind as Kind;
    match t.kind {
        Kind::Domain | Kind::Address => t.key.clone(),
        Kind::Peer => format!("peer {}", t.name.as_deref().unwrap_or(&t.key)),
        Kind::Lan => "lan".into(),
    }
}

/// `rivulet flows count`: groups of the kept flows, each followed by its
/// groups by the other axis, indented; `wide` adds the rejected flows,
/// the upload and the speeds.
pub(crate) fn flow_groups(g: &rivulet_control::types::FlowGroups, wide: bool) -> String {
    use rivulet_control::types::{FlowAxis, FlowGroup};
    if g.groups.is_empty() {
        return "no flows\n".into();
    }
    let label = |group: &FlowGroup| match (&group.origin, &group.target) {
        (Some(o), _) => origin_label(o),
        (None, Some(t)) => target_label(t),
        (None, None) => String::new(),
    };
    let row = |name: String, group: &FlowGroup| {
        let mut row = vec![
            name,
            group_outbound(group),
            group.flows.to_string(),
            group.active.to_string(),
            group.failed_hosts.to_string(),
        ];
        if wide {
            row.extend([
                group.failed.to_string(),
                group.rejected.to_string(),
                bytes(group.uploaded_bytes),
                bytes(group.downloaded_bytes),
                rate(group.upload_rate),
                rate(group.download_rate),
            ]);
        } else {
            row.push(bytes(group.downloaded_bytes));
        }
        row.push(local(group.last_ms)[11..].to_string());
        row
    };
    let mut rows = Vec::new();
    for group in &g.groups {
        rows.push(row(label(group), group));
        for inner in &group.groups {
            rows.push(row(format!("  {}", label(inner)), inner));
        }
    }
    let first = match g.by {
        FlowAxis::Origin => "ORIGIN / TARGET",
        FlowAxis::Target => "TARGET / ORIGIN",
    };
    let last = format!("LAST ({})", zone());
    let header: Vec<&str> = if wide {
        vec![
            first,
            "VIA",
            "FLOWS",
            "OPEN",
            "FAILED HOSTS",
            "FAILED",
            "REJECTED",
            "UP",
            "DOWN",
            "UP/S",
            "DOWN/S",
            &last,
        ]
    } else {
        vec![first, "VIA", "FLOWS", "OPEN", "FAILED HOSTS", "DOWN", &last]
    };
    let mut out = table_or_fitted(&header, &rows, &[0, 1], wide);
    if g.total > g.groups.len() as u64 {
        let _ = writeln!(out, "({} of {} groups)", g.groups.len(), g.total);
    }
    out
}

/// The column sets of a flow list; see [`crate::args::FlowColumns`].
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FlowColumns {
    pub timing: bool,
    pub transfer: bool,
    pub wide: bool,
}
impl From<crate::args::FlowColumns> for FlowColumns {
    fn from(c: crate::args::FlowColumns) -> Self {
        Self {
            timing: c.timing,
            transfer: c.transfer,
            wide: c.wide,
        }
    }
}

/// Who started a flow, by name: the app, the system process, the kernel's
/// purpose or the other device; its source address only when nothing else
/// is known.
fn flow_origin(f: &rivulet_control::types::Flow) -> String {
    use rivulet_control::types::FlowOriginKind as Kind;
    match &f.origin {
        Some(o) => match o.kind {
            Kind::App => o.name.clone().unwrap_or_else(|| o.key.clone()),
            Kind::Rivulet => format!("rivulet {}", o.key),
            Kind::System | Kind::Device | Kind::Local => o.key.clone(),
        },
        None => f
            .app
            .clone()
            .or_else(|| f.process.clone())
            .unwrap_or_else(|| f.source.clone()),
    }
}

/// Where a flow goes: its domain, with the port unless 443, or the address.
fn flow_target(f: &rivulet_control::types::Flow) -> String {
    let Some(domain) = &f.domain else {
        return f.destination.clone();
    };
    match f.destination.rsplit_once(':') {
        Some((_, port)) if port != "443" => format!("{domain}:{port}"),
        _ => domain.clone(),
    }
}

/// How a flow ended: the reason, and the error when there was one with what
/// the outbound knows about it.
fn flow_end(f: &rivulet_control::types::Flow) -> String {
    f.end.as_ref().map_or_else(String::new, |e| match &e.error {
        Some(error) => format!("{}: {error}{}", wire_name(e.reason), known_cause(e)),
        None => wire_name(e.reason),
    })
}

/// ` (nas offline · last seen 2026-12-21 08:14)`: a failure's reason, when
/// it says more than the error's category does.
fn known_cause(end: &rivulet_control::types::FlowEndInfo) -> String {
    end.details
        .as_ref()
        .filter(|details| {
            let code = details.code.as_str();
            !code.starts_with("outbound.") && !code.starts_with("flow.")
        })
        .map_or_else(String::new, |details| format!(" ({})", reason(details)))
}

/// How a closed flow went, briefly: `ok`, the stage it failed in, or how
/// it ended otherwise.
fn flow_result(f: &rivulet_control::types::Flow) -> String {
    match (
        f.timing.as_deref().and_then(|t| t.failed_stage),
        f.end.as_ref().map(|e| e.reason),
    ) {
        (Some(stage), _) => format!(
            "failed in {}{}",
            insight_stage_name(stage),
            f.end.as_ref().map_or_else(String::new, known_cause)
        ),
        (None, Some(rivulet_control::FlowEndReason::Completed)) => "ok".into(),
        _ => flow_end(f),
    }
}

/// Why a flow was refused: the cause and the rule's reason.
fn flow_refusal(f: &rivulet_control::types::Flow) -> (String, String) {
    f.rejection.as_ref().map_or_else(Default::default, |r| {
        let reason = match r.method {
            rivulet_control::RejectMethod::Drop => format!("{} (dropped)", r.reason),
            rivulet_control::RejectMethod::Default => r.reason.clone(),
        };
        (reject_cause(r.cause).to_string(), reason)
    })
}

/// The transport of a flow with the protocol the kernel saw, such as `tcp/tls`.
fn flow_transport(f: &rivulet_control::types::Flow) -> String {
    f.sniff
        .as_ref()
        .and_then(|s| s.protocol.as_deref())
        .map_or_else(
            || network(f.network).into(),
            |protocol| format!("{}/{protocol}", network(f.network)),
        )
}

/// The stage times of a flow in milliseconds: connecting, the round trip
/// to the node, the node to the site (`~` when estimated), the first
/// download and the stage it failed in; `wide` adds resolving, the
/// handshake and the handoff.
fn timing_cells(f: &rivulet_control::types::Flow, wide: bool) -> Vec<String> {
    let ms = |v: Option<f64>| v.map_or_else(|| "-".into(), |v| format!("{v:.0}"));
    let t = f.timing.as_deref().cloned().unwrap_or_default();
    let connect = if t.reused && t.connect_ms.is_none() {
        "reused".into()
    } else {
        ms(t.connect_ms)
    };
    let site = match t.site_ms {
        Some(v) if t.site_estimated => format!("~{v:.0}"),
        v => ms(v),
    };
    let mut cells = Vec::new();
    if wide {
        cells.extend([ms(t.resolve_ms), connect, ms(t.tls_ms)]);
    } else {
        cells.push(connect);
    }
    cells.extend([ms(t.node_rtt_ms), site]);
    if wide {
        cells.push(ms(t.handoff_ms));
    }
    cells.extend([
        ms(t.first_download_ms),
        t.failed_stage.map(stage_name).unwrap_or_default(),
    ]);
    cells
}

fn timing_header(wide: bool) -> Vec<String> {
    let mut header: Vec<String> = Vec::new();
    if wide {
        header.extend(
            [
                InsightStage::Resolve,
                InsightStage::Connect,
                InsightStage::Tls,
            ]
            .into_iter()
            .map(stage_header),
        );
    } else {
        header.push(stage_header(InsightStage::Connect));
    }
    header.extend(
        [InsightStage::NodeRtt, InsightStage::Site]
            .into_iter()
            .map(stage_header),
    );
    if wide {
        header.push("HANDOFF".into());
    }
    header.extend([
        stage_header(InsightStage::FirstDownload),
        "FAILED IN".into(),
    ]);
    header
}

/// Per direction, the speed while the flow was busy and how often and
/// how long it stalled (`!` counts the stalls it ended in); with `wide`,
/// the fastest second of each direction and the path's round trip, queue,
/// reordering and retransmissions too.
fn transfer_cells(f: &rivulet_control::types::Flow, wide: bool) -> Vec<String> {
    let speed = |bps: Option<u64>| bps.map_or_else(|| "-".into(), |v| rate(v / 8));
    let direction = |d: Option<&FlowTransferDirection>| {
        let Some(d) = d else {
            return ["-".to_string(), "-".into(), "-".into()];
        };
        let stalls = match (d.stalls, d.unrecovered) {
            (0, 0) => "0".to_string(),
            (n, 0) => format!("{n} ({})", seconds(d.stall_ms)),
            (n, lost) => format!("{n} ({}) {lost}!", seconds(d.stall_ms)),
        };
        [speed(d.rate_bps), speed(d.peak_bps), stalls]
    };
    let share = |marked: Option<u64>, of: Option<u64>| match (marked, of) {
        (Some(marked), Some(of)) if of > 0 => format!("{:.1}%", marked as f64 * 100.0 / of as f64),
        _ => "-".to_string(),
    };
    let t = f.transfer.as_deref();
    let [down, down_peak, down_stalls] = direction(t.and_then(|t| t.down.as_ref()));
    let [up, up_peak, up_stalls] = direction(t.and_then(|t| t.up.as_ref()));
    if !wide {
        return vec![down, down_stalls, up, up_stalls];
    }
    let mut cells = vec![down, down_peak, down_stalls, up, up_peak, up_stalls];
    match t.and_then(|t| t.path.as_ref()) {
        None => cells.extend(std::iter::repeat_n("-".to_string(), 5)),
        Some(p) => {
            let rtt = match (p.rtt_ms, p.base_rtt_ms) {
                (Some(rtt), Some(base)) => format!("{} ({})", millis(rtt), millis(base)),
                (rtt, base) => rtt.or(base).map_or_else(|| "-".into(), millis),
            };
            let source = match p.source {
                FlowPathSource::Tcp => "tcp",
                FlowPathSource::Quic => "quic",
                FlowPathSource::Session => "session",
            };
            cells.extend([
                rtt,
                p.queue_ms.map_or_else(|| "-".into(), millis),
                share(p.in_out_of_order, p.in_segments),
                share(p.out_retransmitted, p.out_segments),
                source.to_string(),
            ]);
        }
    }
    cells
}

fn transfer_header(wide: bool) -> Vec<&'static str> {
    if wide {
        vec![
            "DOWN",
            "DOWN PEAK",
            "DOWN STALLS",
            "UP",
            "UP PEAK",
            "UP STALLS",
            "RTT (BASE)",
            "QUEUE",
            "OUT OF ORDER",
            "RETRANSMIT",
            "PATH",
        ]
    } else {
        vec!["DOWN", "DOWN STALLS", "UP", "UP STALLS"]
    }
}

/// `rivulet flows list|closed|rejected`: who started each flow, where it
/// goes and through which outbound, then its traffic, or how it ended or
/// why it was refused; `columns` adds stage times, transfer quality or
/// every column. `now` is Unix milliseconds.
pub(crate) fn flows(
    list: &FlowList,
    offset: u64,
    scope: FlowScope,
    now: u64,
    columns: FlowColumns,
) -> String {
    let mut out = String::new();
    if let Some(trace) = &list.trace {
        let _ = writeln!(
            out,
            "session {}@{}",
            trace.session.id, trace.session.established_ms
        );
        let events = &trace.events;
        if events.is_empty() {
            out.push_str("no session signals recorded in this window\n");
        }
        for event in events {
            let _ = write!(
                out,
                "{}.{:03}  {}  {}  {}",
                local(event.at_ms),
                event.at_ms % 1000,
                wire_name(event.protocol),
                wire_name(event.phase),
                wire_name(event.signal)
            );
            if let Some(code) = event.code {
                let _ = write!(out, "  code {code}");
            }
            if let Some(last) = event.last_stream_id {
                let _ = write!(out, "  last stream {last}");
            }
            if let Some(active) = event.active_streams {
                let _ = write!(out, "  open streams {active}");
            }
            out.push('\n');
        }
    }
    if list.total == 0 {
        out.push_str(match scope {
            FlowScope::Active => "no open flows\n",
            FlowScope::Closed => "no recently closed flows\n",
            FlowScope::Rejected => "no recently rejected flows\n",
        });
        return out;
    }
    let wide = columns.wide;
    let extra = columns.timing || columns.transfer;
    // The stage and transfer columns leave room for the destination only.
    let from = wide || !extra;
    let mut header: Vec<String> = ["ID", "FROM", "TO", "VIA"].map(String::from).to_vec();
    // A refused flow went through no outbound.
    if scope == FlowScope::Rejected {
        header.pop();
    }
    if !from {
        header.remove(1);
    }
    if wide {
        header.extend(
            [
                "NET",
                "INBOUND",
                "SOURCE",
                "DESTINATION",
                "DOMAIN",
                "REGISTRABLE",
            ]
            .map(String::from),
        );
    }
    let ended = format!("ENDED ({})", zone());
    let at = format!("TIME ({})", zone());
    let scope_header: Vec<&str> = match (scope, wide, extra) {
        (FlowScope::Active, true, _) => vec![
            "STATE", "AGE", "UP", "DOWN", "UP/S", "DOWN/S", "GEN", "ROUTE", "PROCESS", "APP",
        ],
        (FlowScope::Active, false, false) => vec!["AGE", "UP", "DOWN", "DOWN/S"],
        (FlowScope::Closed, true, _) => {
            vec![
                &ended, "LASTED", "UP", "DOWN", "END", "ROUTE", "PROCESS", "APP",
            ]
        }
        (FlowScope::Closed, false, false) => vec![&ended, "DOWN", "END"],
        (FlowScope::Rejected, true, _) => vec![&at, "CAUSE", "REASON", "PROCESS", "APP"],
        (FlowScope::Rejected, false, _) => vec![&at, "CAUSE", "REASON"],
        (_, false, true) => vec![],
    };
    header.extend(scope_header.iter().map(|h| h.to_string()));
    if columns.timing && scope != FlowScope::Rejected {
        header.extend(timing_header(wide));
    }
    if columns.transfer && scope != FlowScope::Rejected {
        header.extend(transfer_header(wide).into_iter().map(String::from));
    }
    let rows: Vec<Vec<String>> = list
        .flows
        .iter()
        .map(|f| {
            let mut row = vec![
                f.id.to_string(),
                flow_origin(f),
                flow_target(f),
                f.route.outbound.clone(),
            ];
            if scope == FlowScope::Rejected {
                row.pop();
            }
            if !from {
                row.remove(1);
            }
            if wide {
                row.extend([
                    flow_transport(f),
                    f.route
                        .kernel
                        .as_ref()
                        .map_or_else(|| f.inbound.clone(), |k| format!("{} ({})", k.key, k.class)),
                    f.source.clone(),
                    f.destination.clone(),
                    shown_domain(f),
                    f.registrable_domain.clone().unwrap_or_default(),
                ]);
            }
            let ended_ms = f.ended_ms.unwrap_or(f.started_ms);
            let process = f.process.clone().unwrap_or_default();
            let app = f.app.clone().unwrap_or_default();
            match (scope, wide, extra) {
                (FlowScope::Active, true, _) => row.extend([
                    flow_state(f.state).into(),
                    age(f.started_ms, now),
                    bytes(f.uploaded_bytes),
                    bytes(f.downloaded_bytes),
                    rate(f.upload_rate),
                    rate(f.download_rate),
                    f.generation.to_string(),
                    f.route.reason.clone(),
                    process,
                    app,
                ]),
                (FlowScope::Active, false, false) => row.extend([
                    age(f.started_ms, now),
                    bytes(f.uploaded_bytes),
                    bytes(f.downloaded_bytes),
                    rate(f.download_rate),
                ]),
                (FlowScope::Closed, true, _) => row.extend([
                    local(ended_ms)[11..].to_string(),
                    age(f.started_ms, ended_ms),
                    bytes(f.uploaded_bytes),
                    bytes(f.downloaded_bytes),
                    flow_end(f),
                    f.route.reason.clone(),
                    process,
                    app,
                ]),
                (FlowScope::Closed, false, false) => row.extend([
                    local(ended_ms)[11..].to_string(),
                    bytes(f.downloaded_bytes),
                    flow_result(f),
                ]),
                (FlowScope::Rejected, _, _) => {
                    let (cause, reason) = flow_refusal(f);
                    row.extend([local(ended_ms)[11..].to_string(), cause, reason]);
                    if wide {
                        row.extend([process, app]);
                    }
                }
                (_, false, true) => {}
            }
            if columns.timing && scope != FlowScope::Rejected {
                row.extend(timing_cells(f, wide));
            }
            if columns.transfer && scope != FlowScope::Rejected {
                row.extend(transfer_cells(f, wide));
            }
            row
        })
        .collect();
    let header: Vec<&str> = header.iter().map(String::as_str).collect();
    // FROM, TO and the reasons give way; the numbers do not.
    let flexible: Vec<usize> = header
        .iter()
        .enumerate()
        .filter(|(_, h)| matches!(**h, "FROM" | "TO" | "VIA" | "END" | "REASON"))
        .map(|(i, _)| i)
        .collect();
    out.push_str(&table_or_fitted(&header, &rows, &flexible, wide));
    page_footer(&mut out, list, offset);
    out
}

fn page_footer(out: &mut String, list: &FlowList, offset: u64) {
    let shown = list.flows.len() as u64;
    if shown < list.total {
        let _ = writeln!(
            out,
            "showing {}-{} of {}",
            offset + 1,
            offset + shown,
            list.total
        );
    }
}

/// `rivulet flows show`: everything the kernel keeps of one flow, a fact
/// a line; facts it did not get are left out.
pub(crate) fn flow_show(
    f: &rivulet_control::types::Flow,
    scope: FlowScope,
    names: &Names,
    now: u64,
) -> String {
    flow_show_at(f, scope, names, now, zone_offset())
}

fn flow_show_at(
    f: &rivulet_control::types::Flow,
    scope: FlowScope,
    names: &Names,
    now: u64,
    offset_s: i32,
) -> String {
    let at = |ms: u64| at_offset(ms, offset_s);
    let mut out = format!(
        "flow {} from {} to {}\n",
        f.id,
        flow_origin(f),
        flow_target(f)
    );
    let mut line = |label: &str, value: String| {
        if !value.is_empty() {
            let _ = writeln!(out, "  {label:<10} {value}");
        }
    };
    match scope {
        FlowScope::Rejected => {
            let (cause, reason) = flow_refusal(f);
            line("refused", format!("{} {cause}: {reason}", at(f.started_ms)));
        }
        _ => {
            line("via", format!("{} ({})", f.route.outbound, f.route.reason));
            let state = match f.ended_ms {
                Some(ended) => format!(
                    "{}, ended {} after {}",
                    Some(flow_end(f))
                        .filter(|end| !end.is_empty())
                        .unwrap_or_else(|| flow_state(f.state).into()),
                    at(ended),
                    age(f.started_ms, ended)
                ),
                None => format!(
                    "{} since {} ({})",
                    flow_state(f.state),
                    at(f.started_ms),
                    age(f.started_ms, now)
                ),
            };
            line("state", state);
            line(
                "traffic",
                format!(
                    "up {}  down {}",
                    bytes(f.uploaded_bytes),
                    bytes(f.downloaded_bytes)
                ),
            );
        }
    }
    line("transport", flow_transport(f));
    line(
        "inbound",
        f.route
            .kernel
            .as_ref()
            .map_or_else(|| f.inbound.clone(), |k| format!("{} ({})", k.key, k.class)),
    );
    line("source", f.source.clone());
    line("address", f.destination.clone());
    line("domain", shown_domain(f));
    if let Some(network) = &f.network_id {
        line("network", names.network(network));
    }
    line("generation", f.generation.to_string());
    if f.timing.is_some() {
        let cells = timing_cells(f, true);
        let parts: Vec<String> = timing_header(true)
            .iter()
            .zip(&cells)
            .filter(|(_, v)| *v != "-" && !v.is_empty())
            .map(|(h, v)| format!("{} {v}", h.to_lowercase()))
            .collect();
        line("stages", format!("{} (ms)", parts.join("  ")));
    }
    if f.transfer.is_some() {
        let cells = transfer_cells(f, true);
        let parts: Vec<String> = transfer_header(true)
            .iter()
            .zip(&cells)
            .filter(|(_, v)| *v != "-")
            .map(|(h, v)| format!("{} {v}", h.to_lowercase()))
            .collect();
        line("transfer", parts.join("  "));
    }
    if let Some(d) = f.detail.as_deref() {
        for (label, value) in detail_lines(d, &at) {
            line(label, value);
        }
    }
    // Continuation lines start under the values.
    wrap(&out, 11)
}

/// What the kernel saw of a flow besides its route: the address reached,
/// the process, the first handshake, the session, who ended it, its rate
/// over time and its DNS.
fn detail_lines(
    d: &rivulet_control::types::FlowDetail,
    at: &dyn Fn(u64) -> String,
) -> Vec<(&'static str, String)> {
    let mut lines = Vec::new();
    if let Some(remote) = &d.remote {
        lines.push(("remote", remote.clone()));
    }
    let process: Vec<String> = [
        d.pid.map(|pid| pid.to_string()),
        d.uid.map(|uid| format!("uid {uid}")),
        d.process_path.clone(),
    ]
    .into_iter()
    .flatten()
    .collect();
    if !process.is_empty() {
        lines.push(("process", process.join("  ")));
    }
    if let Some(h) = &d.handshake {
        let mut parts = vec![
            if h.quic {
                "quic"
            } else if h.host.is_some() {
                "http"
            } else {
                "tls"
            }
            .to_string(),
        ];
        if let Some(sni) = &h.sni {
            parts.push(format!("sni {sni}"));
        }
        if !h.alpn.is_empty() {
            parts.push(format!("alpn {}", h.alpn.join(",")));
        }
        if let Some(host) = &h.host {
            parts.push(format!("host {host}"));
        }
        lines.push(("handshake", parts.join("  ")));
    }
    if let Some(s) = &d.session {
        lines.push((
            "session",
            format!(
                "{}@{}  since {}  {} flows",
                s.id,
                s.established_ms,
                at(s.established_ms),
                s.flows
            ),
        ));
    }
    if let Some(by) = d.closed_by {
        lines.push(("closed by", wire_name(by)));
    }
    if let Some(how) = &d.dropped {
        lines.push(("dropped", how.clone()));
    }
    if let Some(r) = &d.rate {
        let per_second = |points: &[u64]| {
            let peak = points.iter().copied().max().unwrap_or(0);
            rate(peak.saturating_mul(1000) / r.step_ms.max(1))
        };
        lines.push((
            "rate",
            format!(
                "{} points of {} from {}  peak down {}  up {}",
                r.down.len().max(r.up.len()),
                seconds(r.step_ms),
                at(r.start_ms),
                per_second(&r.down),
                per_second(&r.up)
            ),
        ));
    }
    if let Some(dns) = &d.dns {
        if let Some(q) = &dns.fakeip {
            lines.push((
                "fakeip",
                format!("{}  asked {}", q.query_type, at(q.queried_ms)),
            ));
        }
        for l in &dns.lookups {
            let mut parts = vec![l.query_type.clone()];
            parts.push(
                l.server
                    .as_ref()
                    .map_or_else(|| "hosts".into(), |s| format!("via {s}")),
            );
            if !l.addresses.is_empty() {
                parts.push(l.addresses.join(","));
            }
            if let Some(ttl) = l.ttl {
                parts.push(format!("ttl {ttl}s"));
            }
            parts.push(format!("{} ms", millis(l.elapsed_ms)));
            if l.cached {
                parts.push("cached".into());
            }
            lines.push(("lookup", parts.join("  ")));
        }
    }
    lines
}

/// Milliseconds as seconds to a tenth, such as `4.4s`.
fn seconds(ms: u64) -> String {
    format!("{:.1}s", ms as f64 / 1000.0)
}

/// A duration in milliseconds, to a tenth below 10 ms.
fn millis(ms: f64) -> String {
    if ms < 10.0 {
        format!("{ms:.1}")
    } else {
        format!("{ms:.0}")
    }
}

/// `tcp/v4`, `udp`, or empty for `other`.
fn insight_transport(key: &InsightKey) -> String {
    let transport = key.transport.map(wire_name).unwrap_or_default();
    match key.family {
        Some(InsightFamily::Ipv4) => format!("{transport}/v4"),
        Some(InsightFamily::Ipv6) => format!("{transport}/v6"),
        None => transport,
    }
}

/// Failed flows by stage: `2 tls`, `3 tls 2 connect 1`.
fn insight_failures(counts: &InsightCounts) -> String {
    match counts.failures.as_slice() {
        [] => "0".into(),
        [one] => format!("{} {}", one.flows, stage_name(one.stage)),
        many => {
            let stages: Vec<String> = many
                .iter()
                .map(|f| format!("{} {}", stage_name(f.stage), f.flows))
                .collect();
            format!("{}: {}", counts.failed, stages.join(", "))
        }
    }
}

const INSIGHT_STAGES: [InsightStage; 6] = [
    InsightStage::Resolve,
    InsightStage::Connect,
    InsightStage::Tls,
    InsightStage::NodeRtt,
    InsightStage::Site,
    InsightStage::FirstDownload,
];

/// A stage as a column header: its words in capitals.
fn stage_header(stage: InsightStage) -> String {
    stage_name(stage).to_uppercase()
}

fn stage_of(stages: &[InsightStageSummary], stage: InsightStage) -> Option<&InsightStageSummary> {
    stages.iter().find(|s| s.stage == stage)
}

/// What is inferred of a row: `slower connect,tls`, `failing more`, `lossy`,
/// or `-`.
fn insight_state(states: &[InsightState], slower: &[InsightStage]) -> String {
    if states.is_empty() {
        return "-".into();
    }
    states
        .iter()
        .map(|s| match s {
            InsightState::Slower if !slower.is_empty() => {
                let stages: Vec<String> = slower.iter().map(|s| stage_name(*s)).collect();
                format!("slower {}", stages.join(","))
            }
            other => wire_name(*other).replace('_', " "),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// A stage's words, from the text table.
fn stage_name(stage: impl serde::Serialize) -> String {
    let name = wire_name(stage);
    crate::text::get(crate::text::STAGE, &name).map_or(name, str::to_owned)
}

/// Where the trouble lies: `through outbound 'tokyo'`, and whether that is
/// certain.
fn cause_text(cause: &InsightCause) -> String {
    let part = match cause.kind {
        InsightCauseKind::LocalNetwork => "of the local network".into(),
        InsightCauseKind::Dns => "of its DNS servers".into(),
        InsightCauseKind::Outbound => format!(
            "through outbound '{}'",
            cause.outbound.as_deref().unwrap_or_default()
        ),
        InsightCauseKind::Service => {
            format!(
                "to {}",
                cause
                    .site_name
                    .as_deref()
                    .or(cause.service.as_deref())
                    .unwrap_or_default()
            )
        }
    };
    match (cause.unsure, cause.kind) {
        (false, _) => part,
        (true, InsightCauseKind::Outbound) => format!("{part} or the local network"),
        (true, _) => format!("{part} or on the way there"),
    }
}

/// A finding in one line, as in `rivulet events`.
fn finding_line(f: &InsightFinding) -> String {
    let states: Vec<String> = f
        .states
        .iter()
        .map(|s| wire_name(*s).replace('_', " "))
        .collect();
    let mut line = format!(
        "(inferred) {} on {}, {} aggregate{}",
        states.join(" and "),
        f.network,
        f.evidence.len(),
        if f.evidence.len() == 1 { "" } else { "s" }
    );
    if let Some(cause) = &f.cause {
        let _ = write!(line, ", {}", cause_text(cause));
        if cause.kind == InsightCauseKind::Service {
            let mut paths: Vec<_> = f
                .evidence
                .iter()
                .filter_map(|e| e.key.outbound.as_deref())
                .collect();
            paths.sort_unstable();
            paths.dedup();
            if !paths.is_empty() {
                let _ = write!(line, " ({})", paths.join(", "));
            }
        }
    }
    if !f.slower_stages.is_empty() {
        let stages: Vec<String> = f.slower_stages.iter().map(|s| stage_name(*s)).collect();
        let _ = write!(line, "; slower: {}", stages.join(", "));
    }
    if let Some(ended) = f.ended {
        let _ = write!(line, "; ended: {}", wire_name(ended));
    }
    line
}

/// A line saying the figures below miss some hours or renames.
fn incomplete(out: &mut String, incomplete: bool) {
    if incomplete {
        out.push_str("incomplete: some hours or node renames were not all kept\n");
    }
}

/// Successes of tries: `28/30`, or `-` without tries.
fn attempts(a: &rivulet_control::types::InsightAttempts) -> String {
    if a.attempts == 0 {
        "-".into()
    } else {
        format!("{}/{}", a.succeeded, a.attempts)
    }
}

/// A spread: `42 (p90 60)`, or `-`.
fn spread(s: Option<&rivulet_control::types::InsightSpread>) -> String {
    match s {
        Some(s) => format!("{} (p90 {})", millis(s.median_ms), millis(s.p90_ms)),
        None => "-".into(),
    }
}

/// Slow local hours: `19-22 local network`, the end hour excluded.
fn slow_hours(slow: &[rivulet_control::types::InsightSlowHours]) -> String {
    if slow.is_empty() {
        return "-".into();
    }
    slow.iter()
        .map(|s| {
            let cause = match s.cause {
                rivulet_control::types::InsightSlowCause::LocalNetwork => "local network",
                rivulet_control::types::InsightSlowCause::Node => "node",
            };
            format!(
                "{}-{} {cause}",
                s.start_hour,
                (u16::from(s.start_hour) + u16::from(s.hours)) % 24
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// A node's verdict: `failing for a week (3 days, 6 tries)`.
fn node_verdict(v: Option<&rivulet_control::types::InsightNodeVerdict>, names: &Names) -> String {
    use rivulet_control::types::InsightNodeVerdictKind;
    let Some(v) = v else {
        return "-".into();
    };
    let what = match v.kind {
        InsightNodeVerdictKind::LongFailing => "failing for a week".to_string(),
        InsightNodeVerdictKind::FailingOnNetwork => format!(
            "failing on {}",
            v.networks
                .iter()
                .map(|n| names.network(&n.network))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    format!("{what} ({} days, {} tries)", v.days, v.attempts)
}

/// `rivulet nodes list`: each node's record, most tries first, and the
/// steps that would exclude the nodes failing for a week.
pub(crate) fn insight_nodes(n: &rivulet_control::types::InsightNodes, names: &Names) -> String {
    let mut out = format!("nodes, {} to {}\n", n.since_day, n.until_day);
    incomplete(&mut out, n.incomplete);
    if n.nodes.is_empty() {
        out.push_str("no nodes\n");
        return out;
    }
    let (used, unused): (Vec<_>, Vec<_>) = n
        .nodes
        .iter()
        .partition(|p| p.flows.attempts + p.tests.attempts > 0);
    let rows: Vec<Vec<String>> = used
        .iter()
        .map(|p| {
            vec![
                p.outbound.clone(),
                p.subscription.clone().unwrap_or_else(|| "-".into()),
                attempts(&p.flows),
                attempts(&p.tests),
                spread(p.node_rtt.as_ref()),
                spread(p.connect.as_ref()),
                slow_hours(&p.slow_hours),
                node_verdict(p.verdict.as_ref(), names),
            ]
        })
        .collect();
    if !rows.is_empty() {
        out.push_str(&fitted(
            &[
                "NODE",
                "SUB",
                "FLOWS OK",
                "TESTS OK",
                "TO NODE",
                "CONNECT",
                "SLOW HOURS",
                "VERDICT",
            ],
            &rows,
            &[0, 1, 6, 7],
        ));
    }
    if !unused.is_empty() {
        if !rows.is_empty() {
            out.push('\n');
        }
        out.push_str("no flows or tests in these days\n");
        let rows: Vec<Vec<String>> = unused
            .iter()
            .map(|p| {
                let subscription = p.subscription.clone();
                vec![
                    p.outbound.clone(),
                    subscription.unwrap_or_else(|| "-".into()),
                ]
            })
            .collect();
        out.push_str(&fitted(&["NODE", "SUBSCRIPTION"], &rows, &[0, 1]));
    }
    for s in &n.suggestions {
        let step = serde_json::to_string(&s.step).unwrap_or_default();
        let _ = writeln!(
            out,
            "\nsubscription {}: append {step} to its process to drop {}",
            s.subscription,
            s.nodes.join(", ")
        );
    }
    out
}

/// `rivulet nodes show`: a node by day, by local hour and by network.
pub(crate) fn insight_node(n: &rivulet_control::types::InsightNode, names: &Names) -> String {
    let mut out = n.outbound.clone();
    if let Some(s) = &n.subscription {
        let _ = write!(out, " ({s})");
    }
    out.push('\n');
    incomplete(&mut out, n.incomplete);
    let rows: Vec<Vec<String>> = n
        .series
        .days
        .iter()
        .map(|d| {
            vec![
                d.day.clone(),
                attempts(&d.flows),
                attempts(&d.tests),
                spread(d.node_rtt.as_ref()),
                spread(d.connect.as_ref()),
                spread(d.test_latency.as_ref()),
            ]
        })
        .collect();
    out.push_str(&table(
        &["DAY", "FLOWS OK", "TESTS OK", "TO NODE", "CONNECT", "TEST"],
        &rows,
    ));
    let hours: Vec<Vec<String>> = n
        .series
        .hours
        .iter()
        .filter(|h| h.samples > 0)
        .map(|h| {
            vec![
                format!("{:02}", h.hour),
                h.samples.to_string(),
                h.median_ms.map_or("-".into(), millis),
                h.p90_ms.map_or("-".into(), millis),
            ]
        })
        .collect();
    let stage = stage_name(n.hour_stage);
    let _ = writeln!(out, "\n{stage} by local hour, last 7 days");
    if hours.is_empty() {
        out.push_str("no samples\n");
    } else {
        out.push_str(&table(&["HOUR", "SAMPLES", "MEDIAN", "P90"], &hours));
    }
    let _ = writeln!(out, "slow hours: {}", slow_hours(&n.series.slow_hours));
    let _ = writeln!(out, "verdict: {}", node_verdict(n.verdict.as_ref(), names));
    if !n.networks.is_empty() {
        let rows: Vec<Vec<String>> = n
            .networks
            .iter()
            .map(|net| {
                let mut flows = rivulet_control::types::InsightAttempts::default();
                let mut tests = flows;
                for d in &net.series.days {
                    flows.attempts += d.flows.attempts;
                    flows.succeeded += d.flows.succeeded;
                    tests.attempts += d.tests.attempts;
                    tests.succeeded += d.tests.succeeded;
                }
                vec![
                    names.network(&net.network),
                    attempts(&flows),
                    attempts(&tests),
                    slow_hours(&net.series.slow_hours),
                ]
            })
            .collect();
        out.push('\n');
        out.push_str(&fitted(
            &["NETWORK", "FLOWS OK", "TESTS OK", "SLOW HOURS"],
            &rows,
            &[0, 3],
        ));
    }
    out
}

/// `rivulet insight networks`: the networks with traffic side by side,
/// the current one first; `wide` adds the days, the paired round trips
/// and the lasting conclusions.
pub(crate) fn insight_networks(
    n: &rivulet_control::types::InsightNetworks,
    names: &Names,
    wide: bool,
) -> String {
    use rivulet_control::types::InsightNetworkVerdict;
    let mut out = format!("networks, {} to {}\n", local(n.since_ms), local(n.until_ms));
    incomplete(&mut out, n.incomplete);
    if n.networks.is_empty() {
        out.push_str("no flows\n");
        return out;
    }
    let rows: Vec<Vec<String>> = n
        .networks
        .iter()
        .map(|net| {
            let paired = match net.paired.median_ratio {
                Some(r) => format!("x{r:.2} over {}", net.paired.nodes.len()),
                None => "-".into(),
            };
            let verdicts: Vec<String> = net
                .verdicts
                .iter()
                .map(|v| match v {
                    InsightNetworkVerdict::Slower { nodes, slower } => {
                        format!("slower ({slower} of {nodes} nodes)")
                    }
                    InsightNetworkVerdict::FailingMore {
                        failed,
                        flows,
                        others_rate,
                    } => format!(
                        "failing more ({failed}/{flows}, elsewhere {:.1}%)",
                        others_rate * 100.0
                    ),
                })
                .collect();
            let mut row = vec![
                names.network(&net.network),
                net.kind.map_or("-".into(), wire_name),
            ];
            if wide {
                row.push(net.days.to_string());
            }
            row.extend([
                net.flows.to_string(),
                bytes(net.uploaded_bytes + net.downloaded_bytes),
                spread(net.direct_connect.as_ref()),
                if net.node_flows == 0 {
                    "-".into()
                } else {
                    format!(
                        "{:.1}% of {}",
                        net.node_failed as f64 * 100.0 / net.node_flows as f64,
                        net.node_flows
                    )
                },
            ]);
            if wide {
                row.push(paired);
            }
            row.push(if verdicts.is_empty() {
                "-".into()
            } else {
                verdicts.join(", ")
            });
            if wide {
                row.push(if net.conclusions.is_empty() {
                    "-".into()
                } else {
                    net.conclusions
                        .iter()
                        .map(wire_name)
                        .collect::<Vec<_>>()
                        .join(", ")
                });
            }
            row
        })
        .collect();
    if wide {
        out.push_str(&table(
            &[
                "NETWORK",
                "KIND",
                "DAYS",
                "FLOWS",
                "BYTES",
                "DIRECT CONNECT",
                "NODES FAILED",
                "PAIRED RTT",
                "VERDICT",
                "CONCLUSIONS",
            ],
            &rows,
        ));
    } else {
        out.push_str(&fitted(
            &[
                "NETWORK",
                "KIND",
                "FLOWS",
                "BYTES",
                "DIRECT CONNECT",
                "NODES FAILED",
                "VERDICT",
            ],
            &rows,
            &[0, 6],
        ));
    }
    out
}

/// A row of flows, failures and bytes, with the bytes' share of `total`.
fn counts_row(name: String, c: &InsightCounts, total: u64, state: String) -> Vec<String> {
    let moved = c.uploaded_bytes + c.downloaded_bytes;
    vec![
        name,
        c.flows.to_string(),
        if c.failed == 0 {
            "-".into()
        } else {
            format!(
                "{:.1}% ({})",
                c.failed as f64 * 100.0 / c.flows.max(1) as f64,
                insight_failures(c)
            )
        },
        format!(
            "{} ({:.0}%)",
            bytes(moved),
            if total == 0 {
                0.0
            } else {
                moved as f64 * 100.0 / total as f64
            }
        ),
        state,
    ]
}

/// The networks something fails clearly more on, or `-`.
fn failing_more(on: &[rivulet_control::types::InsightAppFailingMore], names: &Names) -> String {
    if on.is_empty() {
        return "-".into();
    }
    let networks: Vec<String> = on.iter().map(|f| names.network(&f.network)).collect();
    format!("failing more on {}", networks.join(", "))
}

/// The bytes of all `counts`.
fn total_bytes<'a>(counts: impl IntoIterator<Item = &'a InsightCounts>) -> u64 {
    counts
        .into_iter()
        .map(|c| c.uploaded_bytes + c.downloaded_bytes)
        .sum()
}

/// `rivulet insight origins`: who opened flows, most bytes first, then the
/// rest; `wide` adds what each origin is grouped by.
pub(crate) fn insight_origins(
    o: &rivulet_control::types::InsightOrigins,
    names: &Names,
    wide: bool,
) -> String {
    if !o.supported {
        return "this platform does not tell who opened a flow\n".into();
    }
    let mut out = format!("origins, {} to {}\n", local(o.since_ms), local(o.until_ms));
    if o.incomplete {
        out.push_str("incomplete: flows on networks beyond what an hour keeps were not counted\n");
    }
    if o.origins.is_empty() && o.other.is_none() {
        out.push_str("no flows\n");
        return out;
    }
    let total = total_bytes(o.origins.iter().map(|x| &x.counts).chain(o.other.as_ref()));
    let mut rows: Vec<Vec<String>> = o
        .origins
        .iter()
        .map(|x| {
            let label = match &x.name {
                Some(name) if wide => format!("{name} ({})", x.key),
                Some(name) => name.clone(),
                None => x.key.clone(),
            };
            let mut row = counts_row(
                label,
                &x.counts,
                total,
                failing_more(&x.failing_more, names),
            );
            row.insert(0, wire_name(x.kind));
            row
        })
        .collect();
    if let Some(other) = &o.other {
        let mut row = counts_row("(other)".into(), other, total, "-".into());
        row.insert(0, "-".into());
        rows.push(row);
    }
    out.push_str(&table_or_fitted(
        &["KIND", "ORIGIN", "FLOWS", "FAILED", "BYTES", "STATE"],
        &rows,
        &[1, 3, 5],
        wide,
    ));
    out
}

/// `rivulet insight targets [TARGET]`: where flows went, most bytes
/// first, then the rest; for one target, its outbounds with the stage
/// that belongs to it.
pub(crate) fn insight_targets(t: &rivulet_control::types::InsightTargets) -> String {
    let mut out = format!("targets, {} to {}\n", local(t.since_ms), local(t.until_ms));
    if t.incomplete {
        out.push_str(
            "incomplete: flows on networks beyond what an hour keeps were not counted, \
             or renames of nodes were dropped\n",
        );
    }
    if t.targets.is_empty() && t.other.is_none() {
        out.push_str("no flows\n");
        return out;
    }
    let total = total_bytes(t.targets.iter().map(|x| &x.counts).chain(t.other.as_ref()));
    let mut rows: Vec<Vec<String>> = t
        .targets
        .iter()
        .map(|x| {
            let mut row = counts_row(x.key.clone(), &x.counts, total, String::new());
            row.pop();
            row.insert(0, wire_name(x.kind));
            row
        })
        .collect();
    if let Some(other) = &t.other {
        let mut row = counts_row("(other)".into(), other, total, String::new());
        row.pop();
        row.insert(0, "-".into());
        rows.push(row);
    }
    out.push_str(&fitted(
        &["KIND", "TARGET", "FLOWS", "FAILED", "BYTES"],
        &rows,
        &[1, 3],
    ));
    if let Some(outbounds) = &t.outbounds {
        let total = total_bytes(outbounds.iter().map(|x| &x.counts));
        let rows: Vec<Vec<String>> = outbounds
            .iter()
            .map(|x| {
                let mut row = counts_row(
                    x.outbound.clone().unwrap_or_else(|| "(replaced)".into()),
                    &x.counts,
                    total,
                    String::new(),
                );
                row.pop();
                row.push(x.stage.as_ref().map_or_else(
                    || "-".into(),
                    |s| {
                        format!(
                            "{}/{} ({})",
                            millis(s.median_ms),
                            millis(s.p90_ms),
                            s.samples
                        )
                    },
                ));
                row.push(x.stage_failure_rate.map_or_else(
                    || "-".into(),
                    |r| format!("{:.1}% ({})", r * 100.0, x.stage_failed),
                ));
                row
            })
            .collect();
        out.push_str(
            "\nby outbound; the stage is the node reaching the target, or connecting directly\n",
        );
        out.push_str(&table(
            &[
                "OUTBOUND",
                "FLOWS",
                "FAILED",
                "BYTES",
                "STAGE MS",
                "STAGE FAILED",
            ],
            &rows,
        ));
    }
    out
}

/// `rivulet insight traffic --since`: the traffic of the whole device by the hour,
/// the running hour last.
pub(crate) fn traffic_hours(h: &rivulet_control::types::TrafficHistory) -> String {
    let (down, up) = h.points.iter().fold((0u64, 0u64), |(d, u), p| {
        (
            d.saturating_add(p.total.downloaded_bytes),
            u.saturating_add(p.total.uploaded_bytes),
        )
    });
    let Some(first) = h.points.first() else {
        return "no traffic kept for the period\n".into();
    };
    let mut out = format!(
        "traffic by the hour, from {}: {} down, {} up\n",
        &local(first.time_ms)[..16],
        bytes(down),
        bytes(up)
    );
    let rows: Vec<Vec<String>> = h
        .points
        .iter()
        .map(|p| {
            let start = &local(p.time_ms)[..16];
            vec![
                if p.partial {
                    format!("{start} (running)")
                } else {
                    start.to_owned()
                },
                bytes(p.total.downloaded_bytes),
                bytes(p.total.uploaded_bytes),
                rate(p.peak_download_rate),
                rate(p.peak_upload_rate),
            ]
        })
        .collect();
    out.push_str(&table(
        &["FROM", "DOWN", "UP", "PEAK DOWN", "PEAK UP"],
        &rows,
    ));
    out
}

/// The host of a `host:port` destination, without the brackets of an IPv6
/// address.
pub(crate) fn destination_host(destination: &str) -> String {
    let host = match destination.rsplit_once(':') {
        Some((host, port)) if port.parse::<u16>().is_ok() => host,
        _ => destination,
    };
    host.trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned()
}

/// `rivulet why`: the route (the outcome of `route.explain`, without the
/// rules it passed unless `verbose`), the recent
/// flows to `site`, and how the site's flows did on this network in the last
/// 15 minutes, stage by stage against the usual values.
#[allow(
    clippy::too_many_arguments,
    reason = "one argument per part of the output"
)]
pub(crate) fn why(
    again: &str,
    verbose: bool,
    site: &str,
    route: &Value,
    udp: Option<&Value>,
    beside: Option<&str>,
    path: OnPath<'_>,
    open: Option<&FlowList>,
    closed: Option<&FlowList>,
    sites: Option<&InsightServices>,
    now: u64,
) -> String {
    let mut out = String::new();
    let explained = explain(route);
    let mut lines = explained.lines();
    if let Some(first) = lines.next() {
        out.push_str(&wrap(first, 2));
    }
    for line in lines.filter(|l| {
        verbose
            || l.starts_with("=>")
            || l.starts_with("   ")
            || l.starts_with("refused")
            || l.starts_with("undecided")
    }) {
        out.push_str(&wrap(line, 2));
    }
    // QUIC, which a browser tries too, unless a rule on it said so above.
    let outcome =
        |v: &Value| route_outcome(&v["trace"]["decision"], &v["route"], &v["trace"]["events"]);
    if !explained.contains("quic over udp")
        && let Some(udp) = udp.and_then(outcome)
        && Some(&udp) != outcome(route).as_ref()
    {
        out.push_str(&wrap(&format!("=> over udp (QUIC): {udp}"), 2));
    }
    if let Some(beside) = beside {
        out.push_str(&wrap(beside, 2));
    }
    // The conclusions on the path: the network, the outbound and the
    // groups it went through, and the site.
    let mut on: Vec<&str> = route["route"]["chain"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    on.extend(route["route"]["outbound"].as_str());
    let held: Vec<_> = path
        .conclusions
        .iter()
        .filter(|c| {
            use rivulet_control::types::ConclusionObjectKind as Kind;
            match c.object.kind {
                Kind::Network => Some(c.object.name.as_str()) == path.network,
                Kind::Node | Kind::Group => on.contains(&c.object.name.as_str()),
                Kind::Site => c.object.name == site,
                _ => false,
            }
        })
        .collect();
    if !held.is_empty() {
        let _ = writeln!(out, "\nconclusions on the path");
        out.push_str(&conclusions::brief(&held, path.names, now));
    }
    let flows: Vec<&rivulet_control::types::Flow> = open
        .into_iter()
        .chain(closed)
        .flat_map(|l| &l.flows)
        .collect();
    out.push('\n');
    if flows.is_empty() {
        let _ = writeln!(out, "no recent flows to {site}");
    } else {
        let _ = writeln!(out, "recent flows to {site}");
        let rows: Vec<Vec<String>> = flows
            .iter()
            .map(|f| {
                let (when, result) = match f.ended_ms {
                    None => ("now".into(), format!("open {}", age(f.started_ms, now))),
                    Some(ended) => (format!("{} ago", age(ended, now)), flow_result(f)),
                };
                vec![
                    f.id.to_string(),
                    flow_origin(f),
                    flow_target(f),
                    f.route.outbound.clone(),
                    when,
                    bytes(f.downloaded_bytes),
                    result,
                ]
            })
            .collect();
        out.push_str(&fitted(
            &["ID", "FROM", "TO", "VIA", "WHEN", "DOWN", "RESULT"],
            &rows,
            &[1, 2, 3, 6],
        ));
    }
    let rows: Vec<&InsightRow> = sites
        .into_iter()
        .flat_map(|s| &s.rows)
        .filter(|r| r.key.name.as_deref() == Some(site))
        .collect();
    if !rows.is_empty() {
        out.push('\n');
        let _ = writeln!(
            out,
            "{site} on this network, last 15 minutes (median ms, usual)"
        );
        for row in rows {
            let stages: Vec<String> = INSIGHT_STAGES
                .iter()
                .filter_map(|stage| {
                    let s = stage_of(&row.stages, *stage)?;
                    let usual = s
                        .reference
                        .as_ref()
                        .and_then(|r| r.median_ms)
                        .map(|m| format!(" ({})", millis(m)))
                        .unwrap_or_default();
                    Some(format!(
                        "{} {}{usual}",
                        stage_name(*stage),
                        millis(s.median_ms)
                    ))
                })
                .collect();
            let line = format!(
                "  via {} {}: {} flows, {} failed, {}; {}",
                row.key.outbound.as_deref().unwrap_or("-"),
                insight_transport(&row.key),
                row.counts.flows,
                row.counts.failed,
                insight_state(&row.states, &row.slower_stages),
                stages.join(", ")
            );
            out.push_str(&wrap(&line, 2));
        }
    }
    out.push('\n');
    if route["route"]["outbound"]
        .as_str()
        .is_some_and(|to| to != "direct")
    {
        out.push_str(&next(&[("nodes list", "", "its node beside the others")]));
    }
    if !verbose {
        out.push_str(&next(&[("why -v", again, "every rule on the way")]));
    }
    out.push_str(&next(&[("diagnose", again, "connect there now")]));
    out
}

/// The node `route` goes through beside the fastest other member of its
/// group, when it is clearly slower: the round trip to each (connecting,
/// without one) on this network. Nothing when there are too few samples.
pub(crate) fn slower_node(
    route: &Value,
    nodes: &InsightNodes,
    mut state: RuntimeState,
) -> Option<String> {
    use rivulet_control::types::{InsightNodeProfile, InsightSpread};
    use rivulet_engine::{NODE_MIN_SAMPLES, clearly_slower};
    type Read = fn(&InsightNodeProfile) -> Option<&InsightSpread>;
    let node = route["route"]["outbound"].as_str()?;
    state.expand();
    let groups = &state.groups;
    let (group, members) = route["route"]["chain"]
        .as_array()?
        .iter()
        .rev()
        .filter_map(|tag| groups.get_key_value(tag.as_str()?))
        .filter(|(_, group)| group.manual)
        .map(|(tag, group)| (tag, &group.members))
        .find(|(_, members)| members.iter().any(|m| m == node))?;
    let stages: [(InsightStage, Read); 2] = [
        (InsightStage::NodeRtt, |n| n.node_rtt.as_ref()),
        (InsightStage::Connect, |n| n.connect.as_ref()),
    ];
    stages.into_iter().find_map(|(stage, read)| {
        let median = |name: &str| {
            let spread = read(nodes.nodes.iter().find(|n| n.outbound == name)?)?;
            (spread.samples >= NODE_MIN_SAMPLES).then_some(spread.median_ms)
        };
        let own = median(node)?;
        let (other, best) = members
            .iter()
            .filter(|m| *m != node)
            .filter_map(|m| Some((m, median(m)?)))
            .min_by(|a, b| a.1.total_cmp(&b.1))?;
        clearly_slower(own, best).then(|| {
            format!(
                "slow {}: {node} {} ms, {other} {} ms, also in {group} (medians, 7 days)",
                stage_name(stage),
                millis(own),
                millis(best)
            )
        })
    })
}

/// The commands that follow a result, one a line: each with what it is
/// asked about and what it shows.
pub(crate) fn next(steps: &[(&str, &str, &str)]) -> String {
    steps
        .iter()
        .map(|(command, about, shows)| {
            format!(
                "{shows}: {}\n",
                format!("{} {command} {about}", program()).trim_end()
            )
        })
        .collect()
}

/// A flow's stage, as insight names it.
fn insight_stage_name(stage: rivulet_control::types::TimingStage) -> String {
    stage_name(stage)
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "-".into(),
        other => other.to_string(),
    }
}

/// Where a routing decision sends a flow and the rule that decided; `None`
/// without a decision.
fn route_outcome(decision: &Value, route: &Value, events: &Value) -> Option<String> {
    let named = events
        .as_array()
        .into_iter()
        .flatten()
        .find(|event| event["event"] == "rule" && event["rule"] == decision["rule"])
        .and_then(|event| event["name"].as_str())
        .map(|name| format!(" \"{name}\""))
        .unwrap_or_default();
    let matched = match decision["rule"].as_u64() {
        Some(rule) => format!("rule {}{named}", rule + 1),
        None if let Some(key) = decision["inferred"].as_str() => {
            format!("inferred {key} (default for this target)")
        }
        None if decision.is_object() => "final".into(),
        None => String::new(),
    };
    let action = &decision["action"];
    if let Some(outbound) = route["outbound"].as_str() {
        let chain: Vec<_> = route["chain"]
            .as_array()
            .map(|c| c.iter().map(text).collect())
            .unwrap_or_default();
        let via = if chain.len() > 1 {
            format!(" via {}", chain.join(" -> "))
        } else {
            String::new()
        };
        Some(format!("outbound {outbound}{via} ({matched})"))
    } else if let Some(error) = route["error"].as_str() {
        Some(format!("unusable route ({matched}): {error}"))
    } else if let Some(reject) = action.get("reject") {
        // The usual way of rejecting goes without saying.
        let method = match text(reject).as_str() {
            "default" => String::new(),
            method => format!("{method}, "),
        };
        Some(format!("reject ({method}{matched})"))
    } else if !action.is_null() {
        Some(format!("{action} ({matched})"))
    } else {
        None
    }
}

/// `rivulet why -v`: the rules consulted, in order, and the outcome.
pub(crate) fn explain(v: &Value) -> String {
    let mut out = String::new();
    if let Some(flow) = v.get("flow") {
        let _ = writeln!(
            out,
            "flow {} to {} (generation {})",
            text(flow),
            text(&v["destination"]),
            text(&v["generation"])
        );
    } else {
        let inbound = v["inbound"]
            .as_str()
            .map(|i| format!(" from {i}"))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "{} over {}{inbound} in mode {} (generation {})",
            text(&v["destination"]),
            text(&v["network"]),
            text(&v["mode"]),
            text(&v["generation"])
        );
    }
    if v["summary"]["kernel"].is_null()
        && let (Some(code), Some(message)) = (
            v["rejection"]["code"].as_str(),
            v["rejection"]["reason"].as_str(),
        )
    {
        let _ = writeln!(out, "refused [{code}]: {message}");
        return out;
    }
    if let Some(note) = v["trace"]["inference_note"].as_str() {
        let _ = writeln!(out, "  {note}");
    }
    let network = &v["trace"]["current_network"];
    if let Some(kind) = network["network_type"].as_str() {
        let name = network["wifi_ssid"].as_str();
        let name = name.map(|n| format!(" \"{n}\"")).unwrap_or_default();
        let _ = writeln!(out, "  current network: {kind}{name}");
    }
    let events = v["trace"]["events"].as_array().cloned().unwrap_or_default();
    for event in &events {
        match event["event"].as_str() {
            Some("rule") => {
                let name = event["name"]
                    .as_str()
                    .map(|n| format!(" \"{n}\""))
                    .unwrap_or_default();
                let reason = event["reason"]
                    .as_str()
                    .map(|r| format!(" ({r})"))
                    .unwrap_or_default();
                let _ = writeln!(
                    out,
                    "  rule {}{name}: {}{reason}",
                    ordinal(&event["rule"]),
                    text(&event["result"])
                );
                if let Some(entries) = event["rule_set_entries"].as_array() {
                    for entry in entries {
                        let _ = writeln!(
                            out,
                            "    rule set {}: line {}",
                            text(&entry["name"]),
                            text(&entry["line"])
                        );
                    }
                }
            }
            Some("requested") => {
                let _ = writeln!(
                    out,
                    "  rule {}: needs {}",
                    ordinal(&event["rule"]),
                    text(&event["need"])
                );
            }
            Some("process") => {
                let identity = &event["identity"];
                let owner = identity["package"]
                    .as_str()
                    .or_else(|| identity["path"].as_str())
                    .or_else(|| identity["name"].as_str())
                    .or_else(|| event["reason"].as_str())
                    .unwrap_or("unidentified");
                let _ = writeln!(
                    out,
                    "  process: {owner} ({} ms)",
                    text(&event["elapsed_ms"])
                );
            }
            Some("protocol") => {
                let protocol = event["protocol"].as_str().unwrap_or("unidentified");
                let _ = writeln!(
                    out,
                    "  protocol: {protocol} ({} ms)",
                    text(&event["elapsed_ms"])
                );
            }
            Some("domain_fact") => {
                let _ = writeln!(out, "  domain fact: {}", event["fact"]);
            }
            Some(other) => {
                let _ = writeln!(out, "  {other}: {event}");
            }
            None => {}
        }
    }
    let resolution = &v["resolution"];
    if resolution.is_object() {
        let _ = writeln!(
            out,
            "  resolved {} via {}: {}",
            text(&resolution["name"]),
            resolution["servers"]
                .as_array()
                .filter(|s| !s.is_empty())
                .map_or_else(
                    || "-".into(),
                    |s| s.iter().map(text).collect::<Vec<_>>().join(", ")
                ),
            text(&resolution["result"])
        );
    }
    if let Some(pending) = v["pending"].as_str() {
        let _ = writeln!(out, "undecided: the next rule needs {pending}");
    }
    let decision = &v["trace"]["decision"];
    let route = &v["route"];
    if v["trace"].is_null()
        && let (Some(error), Some(code)) = (route["error"].as_str(), route["code"].as_str())
    {
        let _ = writeln!(out, "=> unusable route [{code}]: {error}");
    } else if let Some(outcome) = route_outcome(decision, route, &v["trace"]["events"]) {
        let _ = writeln!(out, "=> {outcome}");
        if let Some(note) = route["unsupported"].as_str() {
            let _ = writeln!(out, "   {note}");
        }
        if route["error"].is_string()
            && let Some(code) = route["code"].as_str()
        {
            let _ = writeln!(out, "   {code} {}", route["params"]);
        }
    }
    if let Some(choices) = route["selectors"]
        .as_array()
        .or_else(|| v["summary"]["selectors"].as_array())
    {
        for choice in choices {
            if let Some(why) = choice.get("decision") {
                let _ = writeln!(out, "   {} {}", text(&why["code"]), why["params"]);
            }
        }
    }
    // Where a rule on the protocol of the first payload changes the outcome;
    // protocols with the same outcome share a line.
    let mut protocols: Vec<(String, Vec<String>)> = Vec::new();
    for case in v["by_protocol"].as_array().into_iter().flatten() {
        let outcome = match case["pending"].as_str() {
            Some(pending) => format!("undecided, the next rule needs {pending}"),
            None => route_outcome(&case["decision"], &case["route"], &v["trace"]["events"])
                .unwrap_or_else(|| "-".into()),
        };
        let name = if case["network"] == v["network"] {
            text(&case["protocol"])
        } else {
            format!(
                "{} over {}",
                text(&case["protocol"]),
                text(&case["network"])
            )
        };
        match protocols.iter_mut().find(|(o, _)| *o == outcome) {
            Some((_, names)) => names.push(name),
            None => protocols.push((outcome, vec![name])),
        }
    }
    for (outcome, names) in protocols {
        let _ = writeln!(out, "   if it is {}: {outcome}", names.join(" or "));
    }
    if let Some(code) = v["rejection"]["code"].as_str() {
        let _ = writeln!(out, "rejection: {code} {}", v["rejection"]["params"]);
    }
    if let Some(summary) = v.get("summary").filter(|s| !s.is_null()) {
        let _ = writeln!(
            out,
            "recorded route: {} ({})",
            text(&summary["outbound"]),
            text(&summary["reason"])
        );
        if let Some(origin) = summary.get("kernel") {
            let _ = writeln!(
                out,
                "kernel: {} ({})",
                text(&origin["key"]),
                text(&origin["class"])
            );
            if let Some(decision) = origin.get("decision") {
                let _ = writeln!(
                    out,
                    "decision: {} {}",
                    text(&decision["code"]),
                    decision["params"]
                );
            }
        }
        if let Some(keys) = summary["fact_keys"].as_array() {
            let keys = keys.iter().filter_map(Value::as_str).collect::<Vec<_>>();
            if !keys.is_empty() {
                let _ = writeln!(out, "configuration: {}", keys.join(", "));
            }
        }
    }
    out
}

/// A byte count in decimal units, as the panel shows it: the largest unit
/// that keeps the number at or above 1, with three significant digits, such
/// as `512 B`, `1.54 KB`, `27.4 GB`.
pub(crate) fn bytes(n: u64) -> String {
    scaled(n, 1000)
}

/// Traffic of a provider's plan, such as `200 GB`: the panels it is compared with count in steps
/// of 1024 and write GB all the same.
pub(crate) fn plan_bytes(n: u64) -> String {
    scaled(n, 1024)
}

fn scaled(n: u64, step: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut unit = 0;
    let mut scale = 1u64;
    while n / scale >= step && unit + 1 < UNITS.len() {
        scale *= step;
        unit += 1;
    }
    if unit == 0 {
        return format!("{n} B");
    }
    let value = n as f64 / scale as f64;
    let text = if value >= 99.95 {
        format!("{value:.0}")
    } else if value >= 9.995 {
        format!("{value:.1}")
    } else {
        format!("{value:.2}")
    };
    format!("{text} {}", UNITS[unit])
}

/// A speed in bytes per second, such as `1.54 KB/s`.
fn rate(n: u64) -> String {
    format!("{}/s", bytes(n))
}

/// Available process, pool and component counters. These overlap.
fn memory_rows(s: &Stats, rows: &mut Vec<(&'static str, String)>) {
    if let Some(process) = s.memory_estimates.as_ref().and_then(|m| m.process.as_ref()) {
        for (name, value) in [
            ("allocator in use", process.allocator_used),
            ("allocator unused", process.allocator_free),
            ("malloc dirty", process.allocator_dirty),
            ("other dirty", process.other_dirty),
            ("anonymous resident", process.anonymous_resident),
            ("mapped resident", process.mapped_resident),
            ("known stacks", process.stack_resident),
            ("swapped/compressed", process.swapped),
        ] {
            if let Some(n) = value {
                rows.push((name, bytes(n)));
            }
        }
    }
    if let Some(pool) = s.buffer_pool {
        rows.push((
            "buffers",
            format!(
                "{} in use, {} idle",
                bytes(pool.used_bytes),
                bytes(pool.idle_bytes)
            ),
        ));
    }
    if let Some(m) = &s.memory_estimates {
        for (key, n) in [
            ("DNS answers", m.dns_answers),
            ("DNS reverse", m.dns_reverse),
            ("FakeIP", m.fakeip),
            ("rule sets", m.rule_sets),
            ("insight and history", m.history),
            ("flow records", m.flow_records),
            ("Tailscale", m.tailscale),
        ] {
            rows.push((key, format!("~{}", bytes(n))));
        }
    }
}

/// `rivulet insight traffic`: the traffic since the kernel started, in
/// total and per outbound; with `wide`, the kernel's own counters too.
pub(crate) fn stats(s: &Stats, wide: bool) -> String {
    let mut out = format!(
        "up {}, down {}, {} open flow{}, {} rejected, {} retried\n",
        bytes(s.uploaded_bytes),
        bytes(s.downloaded_bytes),
        s.active_flows,
        plural(s.active_flows),
        s.rejected_flows,
        s.retried_flows,
    );
    if wide {
        let memory = match s.resident_bytes {
            0 => "unknown".to_string(),
            n => bytes(n),
        };
        let mut rows = vec![
            ("reclaimed", s.reclaimed_flows.to_string()),
            ("unsupported", s.unsupported_flows.to_string()),
            ("dropped", s.dropped_flows.to_string()),
            (
                "process lookups",
                format!(
                    "{} ({} failed, {} batches)",
                    s.process_lookups, s.process_lookup_failures, s.process_lookup_batches
                ),
            ),
            (
                "QUIC batch fallbacks",
                s.quic_udp_batch_fallbacks.to_string(),
            ),
            ("utun batch fallbacks", s.utun_batch_fallbacks.to_string()),
            ("memory", memory),
        ];
        memory_rows(s, &mut rows);
        rows.push(("tasks", s.tasks.to_string()));
        out.push('\n');
        for (name, value) in rows {
            let _ = writeln!(out, "{name:<22}{value}");
        }
    }
    if !s.outbounds.is_empty() {
        let rows: Vec<_> = s
            .outbounds
            .iter()
            .map(|o| {
                vec![
                    o.tag.clone(),
                    bytes(o.uploaded_bytes),
                    bytes(o.downloaded_bytes),
                    o.active_flows.to_string(),
                ]
            })
            .collect();
        out.push('\n');
        out.push_str(&fitted(&["OUTBOUND", "UP", "DOWN", "FLOWS"], &rows, &[0]));
    }
    out
}

/// One line of `rivulet logs`: local time with milliseconds, level and message.
pub(crate) fn log_line(e: &LogEntry) -> String {
    // One entry a line, however long, so that grep finds whole entries.
    format!(
        "{}.{:03} {:<5} {}\n",
        local(e.time_ms),
        e.time_ms % 1000,
        e.level.as_str().to_uppercase(),
        e.message
    )
}

fn visible_params(reason: &rivulet_control::Reason) -> impl Iterator<Item = (&String, &Value)> {
    reason
        .params
        .iter()
        .filter(|(_, v)| !v.as_array().is_some_and(Vec::is_empty))
}

/// The text table's phrase for `reason`, or its code without one.
pub(crate) fn reason(reason: &rivulet_control::Reason) -> String {
    let code = reason.code.as_str();
    match worded(crate::text::REASON, reason) {
        // None, or one of placeholders alone, without their values.
        None => code.into(),
        Some(phrase) if phrase.is_empty() => code.into(),
        Some(phrase) => phrase,
    }
}

/// What to do about `reason`, when the text table has something to say.
pub(crate) fn next_step(reason: &rivulet_control::Reason) -> Option<String> {
    worded(crate::text::NEXT, reason).filter(|phrase| !phrase.is_empty())
}

/// The wording of `reason` its params ask for in a family of the text table, filled.
fn worded(family: &[(&str, &str)], reason: &rivulet_control::Reason) -> Option<String> {
    let code = reason.code.as_str();
    let param = |name: &str| reason.params.get(name).and_then(Value::as_str);
    let kind = param("platform").map(|platform| match platform {
        "ios" | "android" => "phone",
        _ => "computer",
    });
    let find = |key: &str| family.iter().find(|(c, _)| *c == key);
    let (_, phrase) = [kind, param("role")]
        .into_iter()
        .flatten()
        .find_map(|variant| find(&format!("{code}/{variant}")))
        .or_else(|| find(code))?;
    let mut args: Vec<(&str, String)> = reason
        .params
        .iter()
        .filter(|(_, value)| !value.is_null())
        .map(|(name, value)| {
            let value = if name == "first_rules" {
                value
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(text)
                    .collect::<Vec<_>>()
                    .join(", ")
            } else {
                text(value)
            };
            (name.as_str(), value)
        })
        .collect();
    // What the table's header asks clients to work out.
    let number = |name: &str| reason.params.get(name).and_then(Value::as_u64);
    let seconds = |ms: u64| match ms {
        0..1000 => format!("{ms} ms"),
        _ if ms.is_multiple_of(1000) => format!("{} s", ms / 1000),
        _ => format!("{:.1} s", ms as f64 / 1000.0),
    };
    args.extend(number("timeout_ms").map(|ms| ("timeout", seconds(ms))));
    args.extend(number("elapsed_ms").map(|ms| ("elapsed", format!("{ms} ms"))));
    args.extend(number("limit_bytes").map(|n| ("size_limit", bytes(n))));
    args.extend(number("last_seen_ms").map(|ms| ("seen", local(ms)[..16].to_owned())));
    args.extend(number("last_seen_ms").map(|ms| ("ago", ago(ms, now_ms()))));
    args.extend(param("here").map(|here| ("here_word", shell_word(here))));
    if let Some((_, path)) = args.iter_mut().find(|(name, _)| *name == "link_path") {
        let key = format!("link_path.{path}");
        if let Some((_, word)) = crate::text::WORD.iter().find(|(k, _)| *k == key) {
            *path = (*word).to_owned();
        }
    }
    let args: Vec<(&str, &str)> = args.iter().map(|(n, v)| (*n, v.as_str())).collect();
    Some(crate::text::fill(phrase, &args))
}

fn reason_line(out: &mut String, label: &str, reason: &rivulet_control::Reason) {
    let code = text(&serde_json::json!(reason.code));
    let params: std::collections::BTreeMap<_, _> = visible_params(reason).collect();
    if params.is_empty() {
        let _ = writeln!(out, "{label}  {code}");
    } else {
        let _ = writeln!(out, "{label}  {code} {}", serde_json::json!(params));
    }
}

/// `rivulet dns`: the rule, server, cache and answer of one query.
pub(crate) fn dns(report: &rivulet_control::types::DnsExplanation) -> String {
    use rivulet_control::types::{DnsExplanation, DnsServerView};
    fn server_path(server: &DnsServerView) -> String {
        match server.kind.as_str() {
            "fake_ip" => format!("{} (fake_ip, local)", server.tag),
            "group" => format!("{} (group)", server.tag),
            _ => format!("{} ({}, via {})", server.tag, server.kind, server.egress),
        }
    }
    let DnsExplanation {
        name,
        query_type,
        origin,
        generation,
        result,
        ..
    } = report;
    let mut out = format!(
        "{} {query_type} (origin {}, generation {generation})\n",
        name.trim_end_matches('.'),
        text(&serde_json::json!(origin))
    );
    if let (Some(route), Some(key)) = (&report.route, &report.fact_key) {
        let origin = if let Some(i) = route.rule {
            format!(
                "rule {}{}",
                i + 1,
                route
                    .name
                    .as_ref()
                    .map_or(String::new(), |name| format!(" ({name})"))
            )
        } else {
            route
                .inferred
                .clone()
                .unwrap_or_else(|| "route.final".into())
        };
        let via = route
            .outbound
            .as_ref()
            .map_or(String::new(), |tag| format!(" -> {tag}"));
        let _ = writeln!(
            out,
            "destination  {} ({origin}{via})",
            key.trim_start_matches("dns.answer.")
        );
    }
    if let Some(hosts) = &report.hosts {
        if hosts.source == "system_hosts" {
            let lines = hosts
                .lines
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>();
            let label = if lines.len() == 1 { "line" } else { "lines" };
            let _ = writeln!(
                out,
                "source  system hosts file {label} {}",
                lines.join(", ")
            );
        } else {
            let _ = writeln!(out, "source  {}", hosts.source);
        }
    }
    if let Some(note) = report
        .rules
        .as_ref()
        .and_then(|t| t.inference_note.as_deref())
    {
        let _ = writeln!(out, "{note}");
    }
    let rule = if let Some(shortcut) = &report.shortcut {
        format!("none ({})", shortcut.replace('_', " "))
    } else if let Some(trace) = &report.rules
        && let Some(decision) = &trace.decision
    {
        if let Some(index) = decision.rule {
            let name = trace
                .events
                .iter()
                .find(|e| e.rule == index)
                .and_then(|e| e.name.as_ref())
                .map(|n| format!(" \"{n}\""))
                .unwrap_or_default();
            format!("rule {}{name}", index + 1)
        } else if let Some(key) = &decision.inferred {
            format!("inferred {key} (default for this target)")
        } else {
            "final".into()
        }
    } else {
        "-".into()
    };
    if report.route.is_none() {
        let _ = writeln!(out, "rule    {rule}");
    }
    if let Some(key) = &report.fact_key
        && (report.shortcut.is_some()
            || matches!(report.origin, rivulet_control::types::DnsOrigin::Outbound))
    {
        let _ = writeln!(out, "fact    {key}");
    }
    if let Some(detour) = report.selection.as_ref().and_then(|s| s.detour.as_deref()) {
        let _ = writeln!(out, "detour  {detour} (receives the domain)");
        if let Some(reason) = &report.reason {
            reason_line(&mut out, "reason", reason);
        }
        return out;
    }
    let selected = report.selection.as_ref().and_then(|s| s.server.as_ref());
    let server = if let Some(tag) = selected {
        report
            .servers
            .iter()
            .find(|s| &s.tag == tag)
            .map(server_path)
            .unwrap_or_else(|| tag.clone())
    } else if let Some(method) = report.selection.as_ref().and_then(|s| s.method.as_ref()) {
        format!("rejected ({method})")
    } else {
        "-".into()
    };
    let _ = writeln!(out, "server  {server}");
    for server in &report.servers {
        if let Some(reason) = &server.kernel_decision {
            reason_line(&mut out, &server.tag, reason);
        }
    }
    let _ = writeln!(out, "cache   {}", text(&serde_json::json!(report.cache)));
    if let Some(error) = &result.error {
        let _ = writeln!(out, "result  error: {error}");
    } else {
        let addresses = if result.addresses.is_empty() {
            "no addresses".into()
        } else {
            result
                .addresses
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        };
        let ttl = result
            .ttl
            .map(|t| format!(" (ttl {t})"))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "result  {} {addresses}{ttl}",
            result.rcode.as_deref().unwrap_or("-").to_ascii_uppercase()
        );
    }
    if let Some(tag) = &report.answer_server
        && Some(tag) != selected
        && let Some(path) = report.servers.iter().find(|s| &s.tag == tag)
    {
        let _ = writeln!(out, "answer server  {}", server_path(path));
    }
    if let Some(kind) = result.kind {
        let _ = writeln!(out, "answer kind  {}", text(&serde_json::json!(kind)));
    }
    if let Some(reason) = &report.reason {
        reason_line(&mut out, "reason", reason);
    }
    if let Some(reason) = &result.details {
        reason_line(&mut out, "result reason", reason);
    }
    out
}

/// One line of `rivulet events`, stamped with the receive time in local time.
pub(crate) fn update(u: &Update) -> String {
    update_at(u, now_ms())
}

/// An overlay in an event line: its identifier, who added it and what it changes.
fn overlay_brief(o: &Overlay) -> String {
    let actor = o
        .actor
        .as_ref()
        .map(|a| format!(" by {a}"))
        .unwrap_or_default();
    format!("{}{actor}: {}", o.id, ops_summary(&o.ops))
}

/// [`update`] received at `now` (Unix milliseconds).
fn update_at(u: &Update, now: u64) -> String {
    let time = &local(now)[11..];
    let body = match u {
        Update::Lost(n) => format!("lost {n} events (too slow)"),
        Update::There(there) if there.missed => {
            "connected; what happened before is not listed".into()
        }
        Update::There(_) => "connected again; nothing was missed".into(),
        Update::Away(away) => format!("not connected: {}", away.message),
        Update::Event(n) => format!(
            "gen {} {}{}",
            n.generation,
            event(&n.event),
            n.event.by(n.actor.as_deref())
        ),
    };
    format!("{time} {body}\n")
}

/// An event in `rivulet events`: its kind and what happened.
pub(crate) fn app_update(status: &rivulet_control::types::AppUpdate) -> String {
    let key = format!("update_phase.{}", enum_name(status.phase));
    let mut line = crate::text::get(crate::text::WORD, &key)
        .unwrap_or("update")
        .to_owned();
    if let Some(release) = &status.release {
        line.push_str(&format!(" {}", release.version));
        if status.phase == rivulet_control::types::UpdatePhase::Downloading {
            line.push_str(&format!(" ({}/{} bytes)", status.downloaded, release.size));
        }
    }
    for detail in status.path.iter().chain(&status.error) {
        line.push_str(&format!(" · {detail}"));
    }
    line
}

pub(crate) fn update_summary(status: &rivulet_control::types::AppUpdate) -> String {
    if status.phase == rivulet_control::types::UpdatePhase::NoSource {
        return if cfg!(target_os = "linux") {
            "This build has no built-in update source.\n\
             Download and extract the new Linux archive. In the extracted directory, run:\n  \
             sudo install -m 755 ./rivulet /usr/local/bin/rivulet\n\
             If you use the system service, also run:\n  \
             sudo /usr/local/bin/rivulet service install"
                .into()
        } else {
            "This build has no built-in update source. Install the new release from the download for your platform.".into()
        };
    }
    let line = app_update(status);
    #[cfg(target_os = "linux")]
    if status.phase == rivulet_control::types::UpdatePhase::Ready {
        return format!("{line}\nInstall with {} update --install", program());
    }
    line
}

#[cfg(target_os = "linux")]
#[test]
fn missing_update_source_shows_the_archive_upgrade_in_order() {
    let status = serde_json::from_value(serde_json::json!({
        "phase":"no_source","daily":false,"downloaded":0
    }))
    .unwrap();
    let text = update_summary(&status);
    let (_, steps) = text
        .split_once("sudo install -m 755 ./rivulet /usr/local/bin/rivulet")
        .unwrap();
    assert!(steps.contains("sudo /usr/local/bin/rivulet service install"));
}

fn event(e: &Event) -> String {
    event_named(e, &Names::default())
}

/// An event as one line, networks by `names`.
fn event_named(e: &Event, names: &Names) -> String {
    match e {
        Event::FlowOpened(f) => format!(
            "flow_opened #{} {} {} {} -> {} via {}",
            f.id,
            network(f.network),
            f.inbound,
            f.source,
            f.destination,
            f.route.outbound
        ),
        Event::FlowClosed(f) => format!("flow_closed #{} via {}", f.id, f.route.outbound),
        Event::FlowRejected(r) => format!(
            "flow_rejected #{} {} {} {} -> {} [{}] by {}{}",
            r.id,
            network(r.network),
            r.inbound,
            r.source,
            r.destination,
            reject_cause(r.cause),
            r.reason,
            match r.method {
                rivulet_control::RejectMethod::Drop => " (dropped)",
                rivulet_control::RejectMethod::Default => "",
            }
        ),
        Event::ProfileChanged(p) => format!("current configuration profile: {}", p.name),
        Event::ProfileListChanged(_) => "configuration profile list changed".into(),
        Event::AgentChanges(_) => "changes by agents listed".into(),
        Event::UpdateChanged(status) => app_update(status),
        Event::LinkChanged(s) => format!("link_changed: {} paired", s.devices.len()),
        Event::LinkViewed(v) => format!(
            "link_viewed by {}{}",
            v.name,
            v.viewer
                .as_ref()
                .map_or_else(String::new, |viewer| format!(" ({viewer})"))
        ),
        Event::FollowChanged(s) => format!("follow_changed {}: {}", s.name, wire_name(s.state)),
        Event::ConfigApplied(v) => format!(
            "config_applied generation {}{}{}",
            v.generation,
            v.source
                .map(|s| format!(" ({})", wire_name(s).replace('_', " ")))
                .unwrap_or_default(),
            v.actor
                .as_deref()
                .map(|a| format!(" by {a}"))
                .unwrap_or_default()
        ),
        Event::CaptureChanged(change) => format!(
            "capture_changed{} {}",
            if change.external { " (observed)" } else { "" },
            capture_summary(&change.status),
        ),
        Event::ModeChanged(m) => format!(
            "mode_changed {} -> {}{}",
            m.previous,
            m.mode,
            m.actor
                .as_deref()
                .map(|a| format!(" by {a}"))
                .unwrap_or_default()
        ),
        Event::RuleSetFailed(f) => format!(
            "rule_set_failed {} [{}] {}; {}{}",
            f.tag,
            wire_name(f.category),
            f.error,
            match f.fallback {
                rivulet_control::RuleSetFallback::Cached => "using the cached copy",
                rivulet_control::RuleSetFallback::Previous => "using the previous content",
                rivulet_control::RuleSetFallback::Empty => "empty until it succeeds",
            },
            f.next_attempt_ms
                .map(|at| format!(", retrying {}", left(at, now_ms())))
                .unwrap_or_default()
        ),
        Event::ComponentError(c) => format!("component_error {}: {}", c.tag, c.message),
        Event::ComponentRebuilt(r) => format!(
            "component_rebuilt {} '{}': {}",
            r.kind.replace('_', " "),
            r.tag,
            r.reason
        ),
        Event::SelectorChanged(s) => format!("selector_changed {} -> {}", s.group, s.member),
        Event::GroupSwitched(s) if s.network == Network::Udp && s.member.is_none() => format!(
            "group_switched {} udp: {}",
            s.group,
            s.details.as_ref().map(reason).unwrap_or_default()
        ),
        Event::GroupSwitched(s) => format!(
            "group_switched {} {}: {} -> {} ({})",
            s.group,
            wire_name(s.network),
            s.previous.as_deref().unwrap_or("-"),
            s.member.as_deref().unwrap_or("-"),
            wire_name(s.reason),
        ),
        Event::LatencyTested(r) => format!("latency_tested {}: {}", r.outbound, latency_outcome(r)),
        Event::SubscriptionUpdated(c) => format!(
            "subscription_updated {}: {} added, {} removed, {} renamed",
            c.tag, c.added, c.removed, c.renamed
        ),
        Event::ManagedPending(pending) => format!("managed_pending: {}", pending.reason),
        Event::ManagedFailed(f) => format!("managed_failed: {}", f.error),
        Event::SubscriptionFailed(f) => format!("subscription_failed {}: {}", f.tag, f.error),
        Event::RuleSetUpdated(tag) => format!("rule_set_updated {tag}"),
        Event::OverlayAdded(o) => format!("overlay_added {}", overlay_brief(o)),
        Event::OverlayRemoved(o) => format!("overlay_removed {}", overlay_brief(o)),
        Event::OverlayExpired(o) => format!("overlay_expired {}", overlay_brief(o)),
        Event::OverlayInvalidated(i) => format!(
            "overlay_invalidated {} ({})",
            overlay_brief(&i.overlay),
            i.reason
        ),
        Event::FakeipChanged(reason) => format!(
            "{} {}",
            reason.code.as_str(),
            serde_json::json!(reason.params)
        ),
        Event::SocketFailed(reason) => format!(
            "socket_failed {}",
            reason
                .params
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("local")
        ),
        Event::StateProblem(p) => format!("state_problem {p}"),
        Event::ConfigProblem(p) => format!("config_problem {p}"),
        Event::ResourceProblem(p) => format!("resource_problem {p}"),
        Event::RoutingProblem(p) => format!("routing_problem {p}"),
        Event::SystemProblem(p) => format!("system_problem {p}"),
        Event::ControlProblem(p) => format!("control_problem {p}"),
        Event::RoutesChanged(c) => format!("routes_changed {c}"),
        Event::NetworkChanged(n) => format!(
            "network_changed {} after {} change, was {}",
            n.network.as_ref().map_or("offline".into(), network_line),
            wire_name(n.change),
            n.previous.as_deref().unwrap_or("offline")
        ),
        Event::NetworkNamed(n) => format!("network_named {}", network_line(n)),
        Event::ObservationAdded(o) => {
            format!("observation_added {}", conclusions::observation(o, names))
        }
        Event::InsightFindingStarted(f) => format!("insight_finding_started {}", finding_line(f)),
        Event::InsightFindingEnded(f) => format!("insight_finding_ended {}", finding_line(f)),
        Event::AttentionRaised(item) => format!(
            "attention_raised {}{}",
            conclusions::attention(&item.text, &item.kind, names),
            if item.quiet { " (quiet)" } else { "" }
        ),
        Event::AttentionUpdated(item) => format!(
            "attention_updated {}",
            conclusions::attention(&item.text, &item.kind, names)
        ),
        Event::AttentionResolved(r) => format!(
            "attention_resolved {} ({})",
            conclusions::attention(&r.text, &r.kind, names),
            wire_name(r.ended).replace('_', " ")
        ),
        Event::ObservationCleared(o) => {
            format!("observation_cleared {}", conclusions::observation(o, names))
        }
        Event::ConclusionStarted(c) => format!(
            "conclusion_started {}: {}{}",
            conclusions::level(c.level),
            conclusions::headline(c, names),
            if c.quiet { " (quiet)" } else { "" }
        ),
        Event::ConclusionUpdated(c) => format!(
            "conclusion_updated {}: {}",
            conclusions::level(c.level),
            conclusions::headline(c, names)
        ),
        Event::ConclusionEnded(e) => format!(
            "conclusion_ended {} ({})",
            conclusions::headline(&e.conclusion, names),
            conclusions::end(&e.ended)
        ),
        Event::MemoryReclaimed(m) => format!(
            "memory_reclaimed {} from {}",
            bytes(m.freed_bytes),
            wire_name(m.source)
        ),
        Event::SystemResumed(r) => format!(
            "system_resumed after {} ms ({}){}",
            r.slept_ms,
            match r.detected_by {
                rivulet_control::types::ResumeSource::Notification => "notification",
                rivulet_control::types::ResumeSource::ClockGap => "clock gap",
                rivulet_control::types::ResumeSource::Continued => "SIGCONT",
            },
            match r.short_sleeps {
                0 => String::new(),
                n => format!(", {n} short sleeps before"),
            }
        ),
        Event::Traffic(t) => format!(
            "traffic up {} down {} ({} flows moving)",
            rate(t.point.total.uploaded_bytes * 1000 / t.point.interval_ms.max(1)),
            rate(t.point.total.downloaded_bytes * 1000 / t.point.interval_ms.max(1)),
            t.flows.len()
        ),
        Event::TrafficTotal(p) => format!(
            "traffic_total up {} down {}",
            rate(p.total.uploaded_bytes * 1000 / p.interval_ms.max(1)),
            rate(p.total.downloaded_bytes * 1000 / p.interval_ms.max(1)),
        ),
        Event::Log(l) => format!("log {} {}", l.level.as_str(), l.message),
        Event::TaildropReceived(r) => format!(
            "taildrop_received {}: '{}' ({}) from {}",
            r.tag,
            r.name,
            bytes(r.size),
            r.from
        ),
        // The step's kind, then its fields as sent.
        Event::Lifecycle(step) => {
            let mut value = serde_json::to_value(step).unwrap_or_default();
            let kind = value
                .as_object_mut()
                .and_then(|o| o.remove("kind"))
                .and_then(|k| k.as_str().map(str::to_owned))
                .unwrap_or_default();
            match value.as_object() {
                Some(fields) if !fields.is_empty() => format!("lifecycle {kind} {value}"),
                _ => format!("lifecycle {kind}"),
            }
        }
        Event::TaildropSending(t) => format!(
            "taildrop_sending {}: '{}' to {} [{}] {} of {}{}",
            t.tag,
            t.name,
            t.target,
            wire_name(t.state),
            bytes(t.sent),
            bytes(t.size),
            t.error
                .as_deref()
                .map(|e| format!(": {e}"))
                .unwrap_or_default()
        ),
        Event::TailscaleStatus(s) => format!(
            "tailscale_status {}: {}, {} peers {}{}{}",
            s.tag,
            tailscale_state(s.state),
            s.peers.len(),
            if s.complete { "listed" } else { "changed" },
            if s.removed.is_empty() {
                String::new()
            } else {
                format!(", {} gone", s.removed.len())
            },
            s.error
                .as_deref()
                .map(|e| format!(" ({e})"))
                .unwrap_or_default()
        ),
    }
}

fn tailscale_state(state: rivulet_control::types::TailscaleState) -> &'static str {
    use rivulet_control::types::TailscaleState;
    match state {
        TailscaleState::Starting => "starting",
        TailscaleState::NeedsLogin => "needs login",
        TailscaleState::NeedsApproval => "waiting for an admin to approve this device",
        TailscaleState::Running => "running",
    }
}

/// How long ago `ms` (Unix milliseconds) was, roughly.
pub(crate) fn ago(ms: u64, now: u64) -> String {
    let s = now.saturating_sub(ms) / 1000;
    match s {
        0..60 => format!("{s}s ago"),
        60..3600 => format!("{}m ago", s / 60),
        3600..86_400 => format!("{}h ago", s / 3600),
        _ => format!("{}d ago", s / 86_400),
    }
}

/// What a route rule of `config` does, such as `-> proxy` or `reject`.
fn rule_target(rule: &Value) -> String {
    let target = if rule["action"] == "reject" {
        if rule["method"] == "drop" {
            "reject (drop)".to_owned()
        } else {
            "reject".to_owned()
        }
    } else {
        format!("-> {}", rule["to"].as_str().unwrap_or("?"))
    };
    if rule["disabled"] == true {
        format!("{target} (disabled)")
    } else {
        target
    }
}

/// `rivulet rules`: one row per route rule of the configuration in effect
/// with its hit count and, when any has one, its comment, then `final`. The
/// blocks of the file are set off, with what is written above and below.
pub(crate) fn rule_hits(
    hits: &rivulet_control::types::RouteHits,
    view: &rivulet_control::types::ConfigView,
    now: u64,
) -> String {
    let config = &view.config;
    let last = |c: &rivulet_control::types::HitCount| {
        c.last_hit_ms
            .map_or_else(|| "never".into(), |at| ago(at, now))
    };
    let rules = config["rules"].as_array();
    let mut rows = Vec::new();
    for (key, count) in &hits.inferred {
        rows.push(vec![
            "inferred".into(),
            key.clone(),
            key.strip_prefix("route.tailnet.").map_or_else(
                || "-> direct".into(),
                |s| format!("-> {}", s.replace("%2E", ".").replace("%25", "%")),
            ),
            count.hits.to_string(),
            last(count),
            String::new(),
        ]);
    }
    rows.extend(hits.rules.iter().map(|r| {
        let rule = rules
            .and_then(|list| list.get(r.index as usize))
            .unwrap_or(&Value::Null);
        vec![
            (r.index + 1).to_string(),
            r.name.clone().unwrap_or_else(|| "-".into()),
            rule_target(rule),
            r.count.hits.to_string(),
            last(&r.count),
            view.rule_comments
                .iter()
                .find(|c| c.index == r.index)
                .and_then(|c| c.beside.as_ref())
                .map_or_else(String::new, |text| {
                    text.lines().collect::<Vec<_>>().join(" / ")
                }),
        ]
    }));
    rows.push(vec![
        "final".into(),
        "-".into(),
        format!("-> {}", config["final"].as_str().unwrap_or("?")),
        hits.fallback.hits.to_string(),
        last(&hits.fallback),
        String::new(),
    ]);
    let mut columns = vec!["RULE", "NAME", "ACTION", "HITS", "LAST HIT", "COMMENT"];
    if rows.iter().all(|row| row[5].is_empty()) {
        columns.pop();
        for row in &mut rows {
            row.pop();
        }
    }
    // Only the comment gives way to the width of the terminal.
    let table = fitted(&columns, &rows, &[5]);
    let mut lines = table.lines();
    let mut out = String::new();
    let mut put = |line: &str| {
        out.push_str(line);
        out.push('\n');
    };
    for line in lines.by_ref().take(1 + hits.inferred.len()) {
        put(line);
    }
    let note = |put: &mut dyn FnMut(&str), text: &Option<String>| {
        for line in text.iter().flat_map(|text| text.lines()) {
            put(format!("// {line}").trim_end());
        }
    };
    let blocks = &view.rule_blocks;
    for (rule, line) in hits.rules.iter().zip(lines.by_ref()) {
        if let Some(block) = blocks.iter().find(|b| b.first == rule.index) {
            if block.spaced {
                put("");
            }
            note(&mut put, &block.above);
        }
        put(line);
        let last = blocks.iter().rfind(|b| b.first <= rule.index);
        let next = rule.index + 1;
        if next == hits.rules.len() as u64 || blocks.iter().any(|b| b.first == next) {
            note(&mut put, &last.and_then(|block| block.below.clone()));
        }
    }
    lines.for_each(put);
    out
}

fn outcome(o: &rivulet_control::types::RouteOutcome) -> String {
    let rule = match (o.rule, &o.name) {
        (Some(i), Some(name)) => format!("rule {} ({name})", i + 1),
        (Some(i), None) => format!("rule {}", i + 1),
        (None, _) if let Some(key) = &o.inferred => format!("inferred {key}"),
        (None, _) => "final".into(),
    };
    let action = match (&o.outbound, o.reject) {
        (Some(tag), _) => format!("-> {tag}"),
        (None, Some(rivulet_control::RejectMethod::Drop)) => "reject (drop)".into(),
        (None, _) => "reject".into(),
    };
    format!("{rule} {action}{}", if o.unresolved { " *" } else { "" })
}

/// `rivulet rules --preview`: the kept flows the candidate rules route
/// differently.
pub(crate) fn route_preview(p: &rivulet_control::types::RoutePreview) -> String {
    let mut out = format!(
        "{} flow{} checked against generation {}; {} would be routed differently\n",
        p.flows,
        if p.flows == 1 { "" } else { "s" },
        p.base_generation,
        p.changed.len()
    );
    if p.changed.is_empty() {
        return out;
    }
    let rows: Vec<Vec<String>> = p
        .changed
        .iter()
        .map(|c| {
            let destination = match &c.domain {
                Some(domain) if !c.destination.starts_with(domain.as_str()) => {
                    format!("{domain} ({})", c.destination)
                }
                _ => c.destination.clone(),
            };
            vec![
                c.flow.to_string(),
                wire_name(c.scope),
                destination,
                outcome(&c.before),
                outcome(&c.after),
            ]
        })
        .collect();
    out.push('\n');
    out.push_str(&table(
        &["FLOW", "SCOPE", "DESTINATION", "NOW", "CANDIDATE"],
        &rows,
    ));
    if p.changed
        .iter()
        .any(|c| c.before.unresolved || c.after.unresolved)
    {
        out.push_str(
            "* a rule needed the destination's addresses and the flow had none; the preview does \
             not resolve, so its IP conditions counted as not holding\n",
        );
    }
    out
}

/// The nonzero item counts of a rule set, such as `domain 12, suffix 3401`.
fn rule_set_items(items: &rivulet_control::types::RuleSetItems) -> String {
    let parts: Vec<String> = [
        ("domain", items.domain),
        ("suffix", items.domain_suffix),
        ("keyword", items.domain_keyword),
        ("regex", items.domain_regex),
        ("ip", items.ip_cidr),
        ("source ip", items.source_ip_cidr),
    ]
    .into_iter()
    .filter(|(_, n)| *n > 0)
    .map(|(what, n)| format!("{what} {n}"))
    .collect();
    if parts.is_empty() {
        "-".into()
    } else {
        parts.join(", ")
    }
}

/// `rivulet rule-sets match`: each matching entry, then the rule sets that
/// could not be searched.
pub(crate) fn rule_set_match(m: &rivulet_control::types::RuleSetMatch) -> String {
    let mut out = String::new();
    if m.matches.is_empty() {
        let _ = writeln!(out, "{} matches no loaded rule set", m.target);
    }
    for hit in &m.matches {
        let line = hit
            .line
            .map_or_else(String::new, |line| format!(" (line {line})"));
        let _ = writeln!(
            out,
            "{}: entry {}{line}: {} {}{}",
            hit.tag,
            hit.entry + 1,
            hit.field,
            hit.value,
            if hit.other_conditions {
                " (the entry has other conditions too)"
            } else {
                ""
            }
        );
    }
    for u in &m.unavailable {
        let _ = writeln!(out, "{}: not searched: {}", u.tag, u.reason);
    }
    out
}

/// One line per rule finding, as `rivulet check` and `rivulet plan` print
/// them, each prefixed with `prefix`.
pub(crate) fn findings(prefix: &str, findings: &[rivulet_control::types::RuleFinding]) -> String {
    let mut out = String::new();
    for f in findings {
        let name = |n: &Option<String>| n.as_ref().map(|n| format!(" ({n})")).unwrap_or_default();
        let level = match f.level {
            rivulet_control::types::FindingLevel::Hint => "hint",
            rivulet_control::types::FindingLevel::Warning => "warning",
        };
        let by = f
            .shadowed_by
            .map(|by| format!(": rule {}{}", by + 1, name(&f.shadowed_by_name)))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "{prefix}{} rule {}{}: {level}: {}{by}",
            f.policy,
            f.rule + 1,
            name(&f.name),
            f.message,
        );
    }
    out
}

pub(crate) fn subscriptions(
    list: &[rivulet_control::types::SubscriptionStatus],
    now: u64,
) -> String {
    use rivulet_config::subscriptions::{ProcessEffect, SortOrder};
    use std::fmt::Write;
    if list.is_empty() {
        return "no subscriptions\n".into();
    }
    let mut out = String::new();
    for item in list {
        let _ = write!(
            out,
            "{}: {}, {} node{}",
            item.tag,
            wire_name(item.kind),
            item.nodes,
            plural(item.nodes as u64)
        );
        // Of a failed update the last good one is not known, only its nodes'.
        let failed = item.details.is_some() || item.category.is_some();
        match (item.checked_ms.filter(|_| !failed), item.updated_ms) {
            (Some(checked), changed) => {
                let _ = write!(out, ", updated {}", ago(checked, now));
                if let Some(changed) = changed.filter(|&c| ago(c, now) != ago(checked, now)) {
                    let _ = write!(out, ", nodes changed {}", ago(changed, now));
                }
            }
            (None, Some(changed)) => {
                let _ = write!(out, ", nodes changed {}", ago(changed, now));
            }
            (None, None) => {}
        }
        if let Some(next) = item.next_update_ms {
            let _ = write!(out, ", next {}", left(next, now));
        }
        out.push('\n');
        if let Some(reason) = &item.kernel_decision {
            reason_line(&mut out, "  download", reason);
        }
        if let Some(reason) = &item.details {
            reason_line(&mut out, "  last update failed", reason);
        } else if let Some(category) = item.category {
            let _ = writeln!(out, "  last update failed: {}", wire_name(category));
        }
        for skipped in &item.skipped {
            let _ = writeln!(
                out,
                "  skipped {} ({}, such as {})",
                skipped.count,
                wire_name(skipped.reason).replace('_', " "),
                skipped.example
            );
        }
        for (index, effect) in item.process.iter().enumerate() {
            let _ = write!(out, "  process {}: ", index + 1);
            match effect {
                ProcessEffect::Include(count) => {
                    let _ = writeln!(out, "include removed {count}");
                }
                ProcessEffect::Exclude(count) => {
                    let _ = writeln!(out, "exclude removed {count}");
                }
                ProcessEffect::Rename(effect) => {
                    let _ = writeln!(
                        out,
                        "rename changed {}, skipped {}",
                        effect.changed.len(),
                        effect.errors
                    );
                    for change in &effect.changed {
                        let _ = writeln!(out, "    {:?} -> {:?}", change.before, change.after);
                    }
                }
                ProcessEffect::Dedupe(count) => {
                    let _ = writeln!(out, "dedupe removed {count}");
                }
                ProcessEffect::Sort(effect) => {
                    let order = match effect.order {
                        SortOrder::Name => "name",
                        SortOrder::Original => "original",
                    };
                    let _ = writeln!(out, "sort by {order} moved {}", effect.moved);
                }
            }
        }
        if let Some(info) = item.userinfo {
            let mut parts = Vec::new();
            if info.upload.is_some() || info.download.is_some() {
                parts.push(format!(
                    "used {}",
                    plan_bytes(info.upload.unwrap_or(0) + info.download.unwrap_or(0))
                ));
            }
            if let Some(total) = info.total {
                parts.push(format!("of {}", plan_bytes(total)));
            }
            if let Some(expire) = info.expire {
                parts.push(format!(
                    "expires {} {}",
                    local(expire.saturating_mul(1000)),
                    zone()
                ));
            }
            if !parts.is_empty() {
                let _ = writeln!(out, "  plan: {}", parts.join(" "));
            }
        }
    }
    wrap(&out, 2)
}

/// `rivulet rule-sets list`: each rule set with its entries and update
/// schedule; `wide` adds the format and where it comes from.
pub(crate) fn rule_sets(
    list: &[rivulet_control::types::RuleSetStatus],
    now: u64,
    wide: bool,
) -> String {
    use rivulet_control::types::{RuleSetResult, RuleSetType};
    if list.is_empty() {
        return "no rule sets\n".into();
    }
    let rows: Vec<Vec<String>> = list
        .iter()
        .map(|s| {
            let remote = s.kind == RuleSetType::Remote;
            let checked = match (s.result, s.checked_at_ms) {
                (Some(result), at) => {
                    let what = match result {
                        RuleSetResult::Updated => "updated",
                        RuleSetResult::NotModified => "not modified",
                        RuleSetResult::Failed => "failed",
                    };
                    match at {
                        Some(at) => format!("{what} {}", ago(at, now)),
                        None => what.to_owned(),
                    }
                }
                (None, Some(at)) => ago(at, now),
                (None, None) if remote => "never".into(),
                (None, None) => "-".into(),
            };
            let next = match s.next_update_ms {
                Some(at) => left(at, now),
                None if remote => "running".into(),
                None => "-".into(),
            };
            let mut row = vec![
                s.tag.clone(),
                if remote { "remote" } else { "local" }.into(),
            ];
            if wide {
                row.push(s.format.clone());
            }
            row.extend([
                s.entries.to_string(),
                rule_set_items(&s.items),
                s.updated_at_ms.map_or("-".into(), |at| ago(at, now)),
                checked,
                next,
            ]);
            if wide {
                row.push(s.source.clone());
            }
            row
        })
        .collect();
    let mut out = if wide {
        table(
            &[
                "NAME",
                "TYPE",
                "FORMAT",
                "ENTRIES",
                "ITEMS",
                "UPDATED",
                "LAST CHECK",
                "NEXT",
                "SOURCE",
            ],
            &rows,
        )
    } else {
        fitted(
            &[
                "NAME",
                "TYPE",
                "ENTRIES",
                "ITEMS",
                "UPDATED",
                "LAST CHECK",
                "NEXT",
            ],
            &rows,
            &[0, 3, 5],
        )
    };
    for s in list {
        if let Some(reason) = &s.kernel_decision {
            reason_line(&mut out, &s.tag, reason);
        }
        if !s.skipped.is_empty() {
            let reasons: Vec<_> = s
                .skipped
                .iter()
                .map(|(reason, n)| format!("{reason}: {n}"))
                .collect();
            let _ = writeln!(out, "{}: skipped {}", s.tag, reasons.join(", "));
        }
        if s.no_resolve != 0 {
            let _ = writeln!(out, "{}: ignored no-resolve: {}", s.tag, s.no_resolve);
        }
        if let Some(error) = &s.error {
            let code = s
                .details
                .as_ref()
                .map(|reason| reason.code.as_str().to_owned())
                .or_else(|| s.category.map(wire_name));
            if let Some(code) = code {
                let _ = writeln!(out, "{}: [{code}] {error}", s.tag);
            } else {
                let _ = writeln!(out, "{}: {error}", s.tag);
            }
        }
    }
    out
}

/// An event's endpoint state without its peers, which the event lists only
/// as changes, unless it lists them all.
pub(crate) fn tailscale_top(
    u: rivulet_control::types::TailscaleStatusUpdate,
) -> rivulet_control::types::TailscaleStatus {
    rivulet_control::types::TailscaleStatus {
        kernel_decision: None,
        wake_relay: u.wake_relay,
        tag: u.tag,
        state: u.state,
        login_url: u.login_url,
        login_lapsed: u.login_lapsed,
        error: u.error,
        details: u.details,
        node: u.node,
        magic_dns_suffix: u.magic_dns_suffix,
        home_relay: u.home_relay,
        home_relay_name: u.home_relay_name,
        exit_node: u.exit_node,
        configured_exit_node: u.configured_exit_node,
        exit_node_off: u.exit_node_off,
        port_mapping: u.port_mapping,
        taildrop: u.taildrop,
        peers: if u.complete { u.peers } else { Vec::new() },
    }
}

/// `rivulet tailscale ping`: one answer.
pub(crate) fn tailscale_ping(r: &rivulet_control::types::TailscalePingResult) -> String {
    let via = match (&r.direct_address, &r.relay) {
        (Some(address), _) => format!(" via {address}"),
        (None, Some(relay)) => format!(" via DERP({relay})"),
        (None, None) => String::new(),
    };
    let port = r
        .peerapi_port
        .map(|p| format!(", peerAPI port {p}"))
        .unwrap_or_default();
    format!(
        "pong from {} ({}){via} in {:.1} ms{port}\n",
        r.peer,
        r.node_ip.as_deref().unwrap_or(&r.ip),
        r.latency_ms
    )
}

/// `rivulet tailscale status`: each endpoint, this node, then its peers.
pub(crate) fn tailscale(list: &[rivulet_control::types::TailscaleStatus], now: u64) -> String {
    use rivulet_control::types::TailscalePath;
    if list.is_empty() {
        return "no tailscale endpoints\n".into();
    }
    let mut out = String::new();
    for s in list {
        let _ = writeln!(out, "{}  {}", s.tag, tailscale_state(s.state));
        if let Some(reason) = &s.wake_relay {
            reason_line(&mut out, "  wake", reason);
        }
        if let Some(reason) = &s.kernel_decision {
            reason_line(&mut out, "  control", reason);
        }
        if let Some(url) = &s.login_url {
            let _ = writeln!(out, "  login   open {url} to approve this node");
        }
        if let Some(error) = &s.error {
            let _ = writeln!(out, "  error   {error}");
        }
        if let Some(node) = &s.node {
            let _ = writeln!(
                out,
                "  node    {}  {}{}",
                node.name,
                node.addresses.join(", "),
                node.user
                    .as_deref()
                    .map(|u| format!("  ({u})"))
                    .unwrap_or_default()
            );
        }
        if let Some(node) = &s.node
            && (!node.advertised_routes.is_empty() || node.advertises_exit_node)
        {
            let mut offered = node.advertised_routes.clone();
            if node.advertises_exit_node {
                offered.push("exit node".to_owned());
            }
            let approved = if node.approved_routes.is_empty() {
                "none".to_owned()
            } else {
                node.approved_routes.join(" ")
            };
            let _ = writeln!(
                out,
                "  routes  offered {}  approved {approved}",
                offered.join(" ")
            );
        }
        if let Some(relay) = &s.home_relay {
            match &s.home_relay_name {
                Some(name) => {
                    let _ = writeln!(out, "  relay   {relay} ({name})");
                }
                None => {
                    let _ = writeln!(out, "  relay   {relay}");
                }
            }
        }
        if let Some(exit) = &s.exit_node {
            let peer = exit.peer.as_deref().unwrap_or(&exit.selector);
            let state = match &exit.problem {
                None => "in use".to_owned(),
                Some(problem) => format!("not usable: {problem}"),
            };
            let lan = if exit.allow_lan_access {
                ", local networks direct"
            } else {
                ""
            };
            let chosen = match (exit.chosen, &s.configured_exit_node) {
                (false, _) => String::new(),
                (true, Some(configured)) => format!(", chosen over {configured}"),
                (true, None) => ", chosen".to_owned(),
            };
            let _ = writeln!(out, "  exit    {peer}  {state}{lan}{chosen}");
        } else if s.exit_node_off {
            let over = s
                .configured_exit_node
                .as_deref()
                .map(|c| format!(", chosen over {c}"))
                .unwrap_or_default();
            let _ = writeln!(out, "  exit    none{over}");
        } else if let Some(configured) = &s.configured_exit_node {
            let _ = writeln!(out, "  exit    {configured}  (setting)");
        }
        if let Some(m) = &s.port_mapping {
            let line = match (&m.protocol, &m.external_address) {
                (Some(protocol), Some(address)) => format!("{protocol} {address}"),
                _ => {
                    let seen: Vec<&str> =
                        [(m.nat_pmp, "nat-pmp"), (m.pcp, "pcp"), (m.upnp, "upnp")]
                            .into_iter()
                            .filter_map(|(on, name)| on.then_some(name))
                            .collect();
                    if seen.is_empty() {
                        "none (the router offers no port mapping)".to_owned()
                    } else {
                        format!("none yet (the router offers {})", seen.join(", "))
                    }
                }
            };
            let _ = writeln!(out, "  portmap {line}");
        }
        if let Some(t) = &s.taildrop {
            let line = match (t.enabled, t.to_directory, t.waiting) {
                (false, _, _) => "off (the tailnet does not enable file sharing)".to_owned(),
                (true, true, _) => "on, received files go to taildrop_directory".to_owned(),
                (true, false, 0) => "on, no files waiting".to_owned(),
                (true, false, n) => format!(
                    "on, {n} file{} waiting ({} tailscale file get <directory>)",
                    if n == 1 { "" } else { "s" },
                    program()
                ),
            };
            let _ = writeln!(out, "  files   {line}");
        }
        for p in &s.peers {
            let online = match (p.online, p.last_seen_ms) {
                (Some(true), _) => "online".to_owned(),
                (_, Some(seen)) => format!("last seen {}", ago(seen, now)),
                (Some(false), None) => "offline".to_owned(),
                (None, None) => "-".to_owned(),
            };
            let path = match (p.path, &p.relay) {
                (TailscalePath::Relay, Some(r)) => format!("relay {r}"),
                (TailscalePath::Relay, None) => "relay".to_owned(),
                (TailscalePath::Direct, _) => {
                    let mut path = match &p.direct_address {
                        Some(addr) => format!("direct {addr}"),
                        None => "direct".to_owned(),
                    };
                    if let Some(ms) = p.latency_ms {
                        path.push_str(&format!(" {ms:.1} ms"));
                    }
                    path
                }
                (TailscalePath::Idle, _) => "idle".to_owned(),
            };
            let address = p.addresses.first().map(String::as_str).unwrap_or("-");
            let mut line = format!("  peer    {}  {address}  {online}  {path}", p.name);
            if !p.subnets.is_empty() {
                let accepted = if p.subnets_accepted {
                    ""
                } else {
                    ", not accepted"
                };
                line.push_str(&format!("  subnets {}{accepted}", p.subnets.join(" ")));
            }
            if p.exit_node_in_use {
                line.push_str("  exit node (in use)");
            } else if p.exit_node {
                line.push_str("  exit node");
            }
            if p.taildrop_target {
                line.push_str("  files");
            }
            if let (Some(rx), Some(tx)) = (p.rx_bytes, p.tx_bytes) {
                line.push_str(&format!("  in {} out {}", bytes(rx), bytes(tx)));
            }
            if let Some(at) = p.last_handshake_ms {
                line.push_str(&format!("  handshake {}", ago(at, now)));
                if p.post_quantum {
                    line.push_str(" pq");
                }
            }
            let _ = writeln!(out, "{line}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Updated is when the provider last answered, as in the apps, which is
    /// not when the nodes last changed.
    #[test]
    fn a_profile_that_follows_the_device_is_named_before_it_may_manage() {
        let device = serde_json::from_value(serde_json::json!({
            "id": "a", "name": "desk", "platform": "linux", "role": "host", "state": "connected",
            "paired_at_ms": 1,
        }))
        .unwrap();
        let profile = |name: &str, follows: &str| {
            serde_json::from_value(serde_json::json!({
                "name": name, "current": false,
                "follows": {"device": follows, "profile": "daily"},
            }))
            .unwrap()
        };
        let told = may_manage(&device, &[profile("home", "a"), profile("other", "b")]);
        assert!(
            told.contains("The profile 'home' here follows 'desk'"),
            "{told}"
        );
        assert!(!told.contains("'other'"), "{told}");
        assert!(!may_manage(&device, &[]).contains("follows"));
    }

    #[test]
    fn a_subscription_says_when_it_was_updated_and_when_its_nodes_changed() {
        const MINUTE: u64 = 60_000;
        let line = |change: serde_json::Value| {
            let mut item = serde_json::json!({"name": "air", "type": "remote", "nodes": 2,
                "skipped": [], "updated_ms": MINUTE, "checked_ms": 9 * MINUTE});
            for (key, value) in change.as_object().unwrap() {
                item[key] = value.clone();
            }
            subscriptions(&[serde_json::from_value(item).unwrap()], 10 * MINUTE)
        };
        let said = [
            line(serde_json::json!({})),
            line(serde_json::json!({"updated_ms": 9 * MINUTE})),
            line(serde_json::json!({"category": "timeout"})),
            line(serde_json::json!({"checked_ms": null})),
        ];
        let expected = [
            ", updated 1m ago, nodes changed 9m ago\n",
            ", updated 1m ago\n",
            ", nodes changed 9m ago\n  last update failed: timeout\n",
            ", nodes changed 9m ago\n",
        ];
        for (said, expected) in said.iter().zip(expected) {
            assert_eq!(said, &format!("air: remote, 2 nodes{expected}"));
        }
    }

    #[test]
    fn latency_shows_both_figures_and_stages_when_verbose() {
        let results: Vec<LatencyResult> = serde_json::from_value(serde_json::json!([
            {"outbound": "node", "url": "https://example.test/", "tested_at_ms": 1,
             "cold_ms": 324, "unified_ms": 61, "status": 204,
             "segments": {"resolve_ms": 0, "connect_ms": 202, "handshake_ms": 61, "request_ms": 61}},
            {"outbound": "slow", "url": "https://example.test/", "tested_at_ms": 1,
             "cold_ms": 900, "status": 204, "segments": {"resolve_ms": 3}},
            {"outbound": "no", "url": "https://example.test/", "tested_at_ms": 1,
             "error": {"kind": "blocked", "message": "refused"}},
        ]))
        .unwrap();
        let text = latency(&results, false);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[0].split_whitespace().collect::<Vec<_>>(),
            ["OUTBOUND", "LATENCY", "NEW", "CONNECTION", "RESULT"]
        );
        assert_eq!(
            lines[1].split_whitespace().collect::<Vec<_>>(),
            ["node", "61", "ms", "324", "ms", "HTTP", "204"]
        );
        assert_eq!(
            lines[2].split_whitespace().collect::<Vec<_>>(),
            ["slow", "-", "900", "ms", "HTTP", "204"]
        );
        assert!(lines[3].starts_with("no") && lines[3].contains("blocked: refused"));

        let text = latency(&results, true);
        let lines: Vec<&str> = text.lines().collect();
        assert!(
            lines[0].contains("RESOLVE") && lines[0].contains("REQUEST"),
            "{text}"
        );
        assert_eq!(
            lines[1].split_whitespace().collect::<Vec<_>>(),
            [
                "node", "61", "ms", "324", "ms", "0", "ms", "202", "ms", "61", "ms", "61", "ms",
                "HTTP", "204"
            ]
        );
        assert_eq!(
            lines[2].split_whitespace().collect::<Vec<_>>(),
            [
                "slow", "-", "900", "ms", "3", "ms", "-", "-", "-", "HTTP", "204"
            ]
        );
        assert_eq!(
            latency_outcome(&results[0]),
            "61 ms (new connection 324 ms, HTTP 204)"
        );
        assert_eq!(
            latency_outcome(&results[1]),
            "new connection 900 ms, HTTP 204"
        );
    }

    #[test]
    fn tailscale_shows_the_chosen_exit_node_port_mapping_and_latency() {
        let status: rivulet_control::types::TailscaleStatus =
            serde_json::from_value(serde_json::json!({
                "name": "ts", "state": "running",
                "exit_node": {"selector": "office", "peer": "office.tailnet.test", "usable": true,
                              "allow_lan_access": false, "chosen": true},
                "configured_exit_node": "home",
                "port_mapping": {"upnp": true, "nat_pmp": false, "pcp": false, "protocol": "upnp",
                                 "external_address": "198.51.100.7:41641"},
                "peers": [{"id": "1", "name": "office.tailnet.test", "hostname": "office",
                           "addresses": ["100.64.0.2"], "path": "direct",
                           "direct_address": "198.51.100.9:41641", "latency_ms": 12.345,
                           "subnets": [], "subnets_accepted": false, "exit_node": true,
                           "exit_node_in_use": true, "tags": []}]
            }))
            .unwrap();
        let text = tailscale(std::slice::from_ref(&status), 0);
        assert!(
            text.contains("  exit    office.tailnet.test  in use, chosen over home\n"),
            "{text}"
        );
        assert!(
            text.contains("  portmap upnp 198.51.100.7:41641\n"),
            "{text}"
        );
        assert!(text.contains("direct 198.51.100.9:41641 12.3 ms"), "{text}");
        let mut none = status;
        none.exit_node = None;
        none.port_mapping = Some(rivulet_control::types::TailscalePortMapping {
            upnp: false,
            nat_pmp: true,
            pcp: true,
            protocol: None,
            external_address: None,
        });
        let text = tailscale(std::slice::from_ref(&none), 0);
        assert!(text.contains("  exit    home  (setting)\n"), "{text}");
        let off = rivulet_control::types::TailscaleStatus {
            exit_node_off: true,
            ..none.clone()
        };
        assert!(tailscale(&[off], 0).contains("  exit    none, chosen over home\n"));
        assert!(
            text.contains("  portmap none yet (the router offers nat-pmp, pcp)\n"),
            "{text}"
        );
    }

    #[test]
    fn rule_findings_and_rule_set_matches_read_as_one_line_each() {
        use rivulet_control::types::{RuleFinding, RuleSetMatch};
        let findings: Vec<RuleFinding> = serde_json::from_value(serde_json::json!([
            {"policy": "route", "rule": 3, "name": "国内直连", "level": "warning",
             "message": "an earlier rule always matches first, so this rule never matches",
             "shadowed_by": 1, "shadowed_by_name": "cn"},
            {"policy": "dns", "rule": 0, "level": "hint", "message": "this rule applies only to IP targets"},
        ]))
        .unwrap();
        assert_eq!(
            super::findings("f: ", &findings),
            "f: route rule 4 (国内直连): warning: an earlier rule always matches first, so this rule never matches: rule 2 (cn)\n\
             f: dns rule 1: hint: this rule applies only to IP targets\n"
        );
        let m: RuleSetMatch = serde_json::from_value(serde_json::json!({
            "target": "www.google.com",
            "matches": [{"name": "geo", "entry": 0, "field": "domain_suffix", "value": "google.com",
                         "other_conditions": false},
                        {"name": "ports", "entry": 2, "field": "domain", "value": "www.google.com",
                         "other_conditions": true}],
            "unavailable": [{"name": "remote", "reason": "not downloaded yet"}],
        }))
        .unwrap();
        assert_eq!(
            rule_set_match(&m),
            "geo: entry 1: domain_suffix google.com\n\
             ports: entry 3: domain www.google.com (the entry has other conditions too)\n\
             remote: not searched: not downloaded yet\n"
        );
        let items = rivulet_control::types::RuleSetItems {
            domain: 2,
            domain_suffix: 30_000,
            ip_cidr: 5,
            ..Default::default()
        };
        assert_eq!(rule_set_items(&items), "domain 2, suffix 30000, ip 5");
    }

    #[test]
    fn utc_formats_known_instants() {
        assert_eq!(utc(0), "1970-01-01 00:00:00");
        assert_eq!(utc(951_782_400_000), "2000-02-29 00:00:00");
        assert_eq!(utc(1_795_788_245_000), "2026-11-27 14:04:05");
        assert_eq!(
            at_offset(1_795_788_245_000, 8 * 3600),
            "2026-11-27 22:04:05"
        );
        assert_eq!(
            at_offset(1_795_788_245_000, -(5 * 3600 + 1800)),
            "2026-11-27 08:34:05"
        );
        assert_eq!(offset_label(0), "UTC");
        assert_eq!(offset_label(8 * 3600), "UTC+08:00");
        assert_eq!(offset_label(-(5 * 3600 + 1800)), "UTC-05:30");
    }

    #[test]
    fn history_shows_local_times_and_every_change() {
        let entry = |generation: u64, source: &str, changed: serde_json::Value| -> HistoryEntry {
            serde_json::from_value(serde_json::json!({
                "generation": generation,
                "changes": {
                    "items": [{"kind": "node", "change": "added", "count": 12, "names": ["a"]},
                              {"kind": "rule", "change": "added", "count": 3, "names": ["b"]}],
                    "rules_moved": false,
                    "route_rules_changed": false, "dns_rules_changed": false,
                    "route_settings_changed": false, "dns_settings_changed": false,
                    "control_changed": false, "latency_test_changed": false,
                    "subscriptions_changed": true,
                },
                "applied_at_ms": 1_795_788_245_000u64,
                "source": source,
                "changed": changed,
            }))
            .map(|mut entry: HistoryEntry| {
                if generation != 1 {
                    entry.changes = Default::default();
                }
                entry
            })
            .unwrap()
        };
        let mut notes = entry(4, "write", serde_json::json!([]));
        notes.changes.rule_notes = serde_json::from_value(serde_json::json!([
            {"first":0,"last":0},{"first":1,"last":3},{"first":4,"last":5,"below":true}
        ]))
        .unwrap();
        assert_eq!(
            history_changes(&notes),
            "changed the comment on rule 1, changed the heading of rules 2–4, changed the comment below rules 5–6"
        );
        let text = history_at(
            &[
                entry(1, "startup", serde_json::json!([])),
                entry(2, "device", serde_json::json!(["device"])),
                entry(
                    3,
                    "startup_changed",
                    serde_json::json!(["base_dir", "config"]),
                ),
            ],
            8 * 3600,
        );
        let lines: Vec<_> = text.lines().collect();
        assert!(lines[0].contains("APPLIED (UTC+08:00)"), "{text}");
        assert!(lines[1].contains("2026-11-27 22:04:05"), "{text}");
        assert!(lines[1].contains("12 added, subscriptions"), "{text}");
        assert!(lines[2].contains("device settings"), "{text}");
        assert!(lines[3].contains("base directory, configuration"), "{text}");
        assert!(!text.contains("no changes"), "{text}");
    }

    #[test]
    fn byte_counts_use_decimal_units_like_the_panel() {
        assert_eq!(bytes(512), "512 B");
        assert_eq!(bytes(999), "999 B");
        assert_eq!(bytes(1000), "1.00 KB");
        assert_eq!(bytes(1536), "1.54 KB");
        assert_eq!(bytes(999_999), "1000 KB");
        assert_eq!(bytes(18_600_000), "18.6 MB");
        assert_eq!(bytes(27_400_000_000), "27.4 GB");
        assert_eq!(bytes(5_000_000_000_000_000), "5000 TB");
        // What the panel of a provider calls 200 GB.
        assert_eq!(plan_bytes(200 << 30), "200 GB");
        assert_eq!(plan_bytes(3 << 29), "1.50 GB");
        assert_eq!(rate(1_240_000), "1.24 MB/s");
    }

    #[test]
    fn why_names_a_faster_member_only_with_enough_samples() {
        let node = |name: &str, samples: u64, median_ms: f64| {
            serde_json::json!({
                "outbound": name,
                "flows": {"attempts": 30, "succeeded": 30}, "tests": {"attempts": 0, "succeeded": 0},
                "node_rtt": {"samples": samples, "median_ms": median_ms, "p90_ms": median_ms},
            })
        };
        let line = |tokyo: (u64, f64), hongkong: (u64, f64)| {
            let nodes: InsightNodes = serde_json::from_value(serde_json::json!({
                "at_ms": 0, "since_day": "2026-12-18", "until_day": "2026-12-24",
                "nodes": [node("tokyo", tokyo.0, tokyo.1), node("hongkong", hongkong.0, hongkong.1)],
            }))
            .unwrap();
            let route = serde_json::json!({
                "route": {"outbound": "tokyo", "chain": ["proxy", "streaming", "tokyo"]},
            });
            let group = |members: &[&str]| {
                serde_json::json!({"kind": "selector", "manual": true, "members": members,
                    "in_use": true})
            };
            let state = serde_json::from_value(serde_json::json!({
                "mode": "rule", "selectors": {}, "components": [],
                "groups": {
                    "proxy": group(&["streaming", "hongkong"]),
                    "streaming": group(&["tokyo", "hongkong", "new"]),
                },
            }));
            slower_node(&route, &nodes, state.unwrap())
        };
        assert_eq!(
            line((40, 424.0), (20, 18.0)).as_deref(),
            Some("slow to node: tokyo 424 ms, hongkong 18 ms, also in streaming (medians, 7 days)")
        );
        // Too few samples on either side, too little apart, or the faster one.
        assert_eq!(line((19, 424.0), (20, 18.0)), None);
        assert_eq!(line((40, 424.0), (19, 18.0)), None);
        assert_eq!(line((40, 40.0), (40, 18.0)), None);
        assert_eq!(line((40, 18.0), (40, 424.0)), None);
    }

    #[test]
    fn a_temporary_modification_tells_how_to_keep_it() {
        let source = |file: Option<&str>, inline: Option<&str>| crate::args::PatchSource {
            file: file.map(Into::into),
            inline: inline.map(ToOwned::to_owned),
        };
        let patch = r#"[{"op":"remove","section":"nodes","name":"it's"}]"#;
        assert_eq!(
            lasting(&source(Some("dir/patch.jsonc"), None), patch),
            "rivulet config edit dir/patch.jsonc"
        );
        assert_eq!(
            lasting(&source(Some("my patch.jsonc"), None), patch),
            "rivulet config edit 'my patch.jsonc'"
        );
        for typed in [source(None, Some(patch)), source(Some("-"), None)] {
            assert_eq!(
                lasting(&typed, patch),
                r#"rivulet config edit --inline '[{"op":"remove","section":"nodes","name":"it'\''s"}]'"#
            );
        }
        let secret = r#"[{"op":"upsert","section":"nodes","name":"n","value":{"name":"n","type":"socks","server":"a.example:1","password":"hunter2"}}]"#;
        let told = lasting(&source(None, Some(secret)), secret);
        assert!(!told.contains("hunter2"), "{told}");
    }

    #[test]
    fn plan_lists_rule_sets_like_components() {
        let preview: Preview = serde_json::from_value(serde_json::json!({
            "base_generation": 3,
            "diff": {
                "components": [
                    {"kind": "rule_set", "name": "ads", "change": "modified"},
                    {"kind": "rule_set", "name": "new-list", "change": "added"},
                ],
                "affected": [
                    {"kind": "rule_set", "name": "ads", "reasons": ["rule set modified"]},
                    {"kind": "rule_set", "name": "new-list", "reasons": ["rule set added"]},
                ],
                "route_rules_changed": false,
                "dns_rules_changed": false,
                "route_settings_changed": true,
                "dns_settings_changed": false,
            },
            "affected_flows": 0,
        }))
        .unwrap();
        assert_eq!(
            plan(&preview, false, "--all lists them"),
            "plan against generation 3: 1 added, 1 modified, route settings\n  \
             ~ rule set 'ads'\n  + rule set 'new-list'\n0 active flows use affected components\n"
        );
    }

    #[test]
    fn plan_lists_engine_rebuilds_like_dependencies() {
        let preview: Preview = serde_json::from_value(serde_json::json!({
            "base_generation": 4,
            "diff": {
                "components": [
                ],
                "affected": [],
                "route_rules_changed": false,
                "dns_rules_changed": false,
                "route_settings_changed": false,
                "dns_settings_changed": true,
            },
            "affected_flows": 2,
            "rebuilt": [
                {"kind": "outbound", "name": "direct", "reason": "dns.strategy changed"},
                {"kind": "dns_server", "name": "group", "reason": "rule set 'ads' changed"},
            ],
        }))
        .unwrap();
        assert_eq!(
            plan(&preview, false, "--all lists them"),
            "plan against generation 4: dns settings\n\
             also rebuilt by the engine:\n  \
             outbound 'direct': dns.strategy changed\n  \
             dns server 'group': rule set 'ads' changed\n\
             2 active flows use affected components\n"
        );
    }

    #[test]
    fn a_clock_time_is_the_latest_that_passed() {
        // 2026-12-24 00:30 at UTC+8.
        let now = 1_798_043_400_000;
        let east = 8 * 3600;
        let show = |when| at_offset(moment_at(when, now, east), east);
        let at = |date, hour: u32| When::At {
            date,
            second: hour * 3600,
        };
        assert_eq!(show(When::Ago(60_000)), "2026-12-24 00:29:00");
        assert_eq!(show(at(None, 21)), "2026-12-23 21:00:00");
        assert_eq!(show(at(None, 0)), "2026-12-24 00:00:00");
        assert_eq!(show(at(Some((2028, 2, 29)), 21)), "2028-02-29 21:00:00");
        assert_eq!(show(at(Some((2027, 3, 1)), 0)), "2027-03-01 00:00:00");
        // Up to then: 22:00 to 02:00 is now, 22:00 to 23:00 last night.
        let to = |until, since| at_offset(until_at(until, Some(since), now, east), east);
        assert_eq!(to(at(None, 2), at(None, 22)), "2026-12-24 02:00:00");
        assert_eq!(to(at(None, 23), at(None, 22)), "2026-12-23 23:00:00");
        assert_eq!(
            to(When::Ago(7_200_000), When::Ago(0)),
            "2026-12-23 22:30:00"
        );
    }

    #[test]
    fn rebuilt_components_show_their_reason() {
        let update: Update = serde_json::from_value(serde_json::json!({"event": {
            "generation": 4,
            "kind": "component_rebuilt",
            "data": {"kind": "dns_server", "name": "doh", "reason": "file 'ca.pem' changed"},
        }}))
        .unwrap();
        assert_eq!(
            update_at(&update, 0),
            "00:00:00 gen 4 component_rebuilt dns server 'doh': file 'ca.pem' changed\n"
        );
    }

    #[test]
    fn rejected_flows_show_their_cause() {
        let update: Update = serde_json::from_value(serde_json::json!({"event": {
            "generation": 2,
            "kind": "flow_rejected",
            "data": {
                "id": 7,
                "inbound": "mixed-in",
                "source": "127.0.0.1:50000",
                "destination": "example.com:443",
                "network": "tcp",
                "cause": "flow_limit",
                "reason": "flow limit reached",
                "method": "default",
            },
        }}))
        .unwrap();
        assert_eq!(
            update_at(&update, 0),
            "00:00:00 gen 2 flow_rejected #7 tcp mixed-in 127.0.0.1:50000 -> example.com:443 \
             [flow_limit] by flow limit reached\n"
        );
    }

    fn flow(extra: serde_json::Value) -> serde_json::Value {
        let mut flow = serde_json::json!({
            "id": 3, "generation": 1, "inbound": "mixed-in",
            "source": "127.0.0.1:50000", "destination": "example.com:443",
            "network": "tcp", "route": {"outbound": "a", "reason": "final"},
            "state": "established", "uploaded_bytes": 2048, "downloaded_bytes": 10,
            "upload_rate": 1536, "download_rate": 0, "started_ms": 1_000,
        });
        flow.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        flow
    }

    fn listed(flow: serde_json::Value) -> FlowList {
        serde_json::from_value(serde_json::json!({"flows": [flow], "total": 1})).unwrap()
    }

    #[test]
    fn failures_name_the_observed_domain_and_distinct_outbounds() {
        use rivulet_control::types::{AttentionKind, AttentionServiceDown};
        let detail = conclusions::attention(
            "conclusion.service_down",
            &AttentionKind::ServiceDown(AttentionServiceDown {
                network: "net".into(),
                service: "example.org".into(),
                site_name: None,
                outbounds: vec!["direct".into(), "tokyo".into()],
                failure_rate: 0.75,
            }),
            &Names::default(),
        );
        assert_eq!(
            detail,
            "example.org failing more · 75% failed through 2 outbounds"
        );
        let evidence = ["tokyo", "direct", "tokyo"].map(|path| serde_json::json!({
            "key": {"network": "net", "kind": "domain", "name": "example.org", "outbound": path},
            "states": ["failing_more"], "since_ms": 0, "flows": 20, "failure_rate": 0.75,
        }));
        let finding = serde_json::from_value(serde_json::json!({
            "network": "net", "states": ["failing_more"], "since_ms": 0, "window_start_ms": 0,
            "cause": {"kind": "service", "service": "example.org"}, "evidence": evidence,
        }))
        .unwrap();
        assert_eq!(
            finding_line(&finding),
            "(inferred) failing more on net, 3 aggregates, to example.org (direct, tokyo)"
        );
    }

    #[test]
    fn a_report_is_named_by_its_local_time_and_tells_its_size() {
        assert_eq!(
            report_file(1_797_000_000_000),
            "rivulet-report-20261211-144000.jsonl"
        );
        assert_eq!(
            report_written(std::path::Path::new("r.jsonl"), 3, 2048),
            "r.jsonl: 3 lines, 2.05 KB\n"
        );
    }

    #[test]
    fn traffic_hours_list_each_hour_and_the_running_one() {
        let h: rivulet_control::types::TrafficHistory = serde_json::from_value(serde_json::json!({
            "resolution": "hour",
            "points": [
                {"time_ms": 0, "interval_ms": 3_600_000, "uploaded_bytes": 1000,
                 "downloaded_bytes": 2_000_000, "peak_download_rate": 50_000},
                {"time_ms": 3_600_000, "interval_ms": 600_000, "uploaded_bytes": 10,
                 "downloaded_bytes": 20, "partial": true},
            ],
        }))
        .unwrap();
        let text = traffic_hours(&h);
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].ends_with(": 2.00 MB down, 1.01 KB up"), "{text}");
        assert!(lines[1].starts_with("FROM"), "{text}");
        assert!(lines[2].contains("2.00 MB  1.00 KB  50.0 KB/s"), "{text}");
        assert!(lines[3].contains(" (running)"), "{text}");
        let empty: rivulet_control::types::TrafficHistory =
            serde_json::from_value(serde_json::json!({"resolution": "hour", "points": []}))
                .unwrap();
        assert_eq!(traffic_hours(&empty), "no traffic kept for the period\n");
    }

    #[test]
    fn log_lines_show_time_level_and_message() {
        let entry = LogEntry {
            seq: 1,
            time_ms: 1_795_788_245_042,
            level: rivulet_control::types::LogLevel::Warn,
            message: "something".into(),
            event: None,
        };
        assert_eq!(
            log_line(&entry),
            "2026-11-27 14:04:05.042 WARN  something\n"
        );
    }

    #[test]
    fn remaining_times_round_up_to_the_second() {
        assert_eq!(remaining(1), "1s");
        assert_eq!(remaining(45_000), "45s");
        assert_eq!(remaining(600_000), "10m");
        assert_eq!(remaining(570_500), "9m31s");
        assert_eq!(remaining(7_500_000), "2h5m");
        assert_eq!(remaining(3_600_000), "1h");
        assert_eq!(remaining(190_800_000), "2d5h");
    }

    #[test]
    fn overlays_list_what_they_change() {
        let list: Vec<Overlay> = serde_json::from_value(serde_json::json!([{
            "id": 4,
            "ops": [
                {"op": "upsert", "section": "dns.servers", "name": "d", "value": {}},
                {"op": "set", "section": "rules", "value": []},
            ],
            "actor": "agent",
            "note": "debugging",
            "created_at_ms": 0,
            "expires_at_ms": 90_000,
        }]))
        .unwrap();
        assert_eq!(
            overlays(&list, 30_000),
            "ID  ADDED (UTC)          EXPIRES  ACTOR  CHANGES                            NOTE\n\
             4   1970-01-01 00:00:00  in 1m    agent  upsert dns.servers 'd'; set rules  debugging\n"
        );
        assert_eq!(overlays(&[], 0), "no temporary modifications\n");
        assert_eq!(
            ops_summary(&serde_json::json!([
                {"op": "insert_rule", "section": "rules", "before": 1, "value": {"name": "docs"}},
                {"op": "remove_rule", "section": "dns.rules", "rule": 0},
                {"op": "insert_rule", "section": "rules", "after": "ads", "value": {}},
            ])),
            "insert_rule 'docs' in rules before rule 2; remove_rule in dns.rules rule 1; \
             insert_rule in rules after 'ads'"
        );
    }

    #[test]
    fn line_diffs_show_changed_lines() {
        assert_eq!(
            line_diff("a\nb\nc\n", "a\nB\nc\nd\n", "a\nx\nc\n", "a\nx\nc\nd\n"),
            "configuration file changes:\n    2 - x\n    2 + x\n    4 + d\n"
        );
        assert_eq!(
            line_diff("a\n", "a\n", "a\n", "a\n"),
            "the configuration file would not change\n"
        );
    }

    #[test]
    fn rules_are_listed_as_they_are_written() {
        use rivulet_control::types::{ConfigView, RouteHits};
        let hits: RouteHits = serde_json::from_value(serde_json::json!({
            "rules": [{"index": 0, "hits": 3}, {"index": 1, "hits": 0}, {"index": 2, "hits": 0}],
            "final": {"hits": 1},
        }))
        .unwrap();
        let view = |more: Value| -> ConfigView {
            let mut view = serde_json::json!({
                "generation": 1,
                "config": {"rules": [{"to": "a"}, {"to": "a"}, {"to": "b"}], "final": "b"},
                "file": {"config": {}, "from_file": true},
                "overlays": [],
            });
            view.as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            serde_json::from_value(view).unwrap()
        };
        let plain = "RULE   NAME  ACTION  HITS  LAST HIT\n\
                     1      -     -> a    3     never\n\
                     2      -     -> a    0     never\n\
                     3      -     -> b    0     never\n\
                     final  -     -> b    1     never\n";
        assert_eq!(rule_hits(&hits, &view(serde_json::json!({})), 0), plain);
        let written = view(serde_json::json!({
            "rule_blocks": [
                {"first": 0, "above": "office\nuntil May", "below": "that was it"},
                {"first": 2, "spaced": true, "above": "abroad"},
            ],
            "rule_comments": [
                {"index": 1, "text": "slow\notherwise", "beside": "slow\notherwise"},
                {"index": 2, "text": "abroad"},
            ],
        }));
        assert_eq!(
            rule_hits(&hits, &written, 0),
            "RULE   NAME  ACTION  HITS  LAST HIT  COMMENT\n\
             // office\n\
             // until May\n\
             1      -     -> a    3     never\n\
             2      -     -> a    0     never     slow / otherwise\n\
             // that was it\n\
             \n\
             // abroad\n\
             3      -     -> b    0     never\n\
             final  -     -> b    1     never\n"
        );
    }

    #[test]
    fn tables_align_columns() {
        let t = table(&["A", "LONG"], &[vec!["xyz".into(), "1".into()]]);
        assert_eq!(t, "A    LONG\nxyz  1\n");
        // Two columns for each CJK character.
        let t = table(&["NAME", "FROM"], &[vec!["家里 5G".into(), "wifi".into()]]);
        assert_eq!(t, "NAME     FROM\n家里 5G  wifi\n");
    }
    fn names() -> Names {
        Names::new(
            &serde_json::from_value::<Vec<rivulet_control::types::NetworkIdentity>>(
                serde_json::json!([
                    {"id": "1f3a9c0d5e7b2468", "kind": "wifi", "name": "home", "name_source": "user",
                        "wifi_name": "home-5g", "gateway": "192.168.1.1"},
                    {"id": "8bd0a1c2e3f40516", "kind": "cellular", "name": "Cellular"},
                ]),
            )
            .unwrap(),
        )
    }

    const PLAIN: FlowColumns = FlowColumns {
        timing: false,
        transfer: false,
        wide: false,
    };

    /// Asserts every line of `text` fits the default width.
    fn narrow(text: &str) {
        for line in text.lines() {
            assert!(
                unicode_width::UnicodeWidthStr::width(line) <= width(),
                "{line}\n{text}"
            );
        }
    }

    #[test]
    fn rule_sets_show_the_schedule_and_errors() {
        let list: Vec<rivulet_control::types::RuleSetStatus> =
            serde_json::from_value(serde_json::json!([
                {"name": "ads", "type": "local", "format": "source", "source": "ads.json",
                 "path": "/etc/rivulet/ads.json", "entries": 3, "updated_at_ms": 40_000},
                {"name": "geo", "type": "remote", "format": "binary",
                 "source": "https://example.com/geo.srs", "entries": 120,
                 "updated_at_ms": 0, "checked_at_ms": 50_000, "result": "failed",
                 "error": "HTTP 404", "category": "status", "code":"download.status", "params":{"status":404},
                 "next_update_ms": 90_000, "update_interval_ms": 86_400_000},
                {"name": "new", "type": "remote", "format": "source",
                 "source": "http://example.com/new.json", "entries": 0},
            ]))
            .unwrap();
        assert_eq!(
            rule_sets(&list, 60_000, false),
            "NAME  TYPE    ENTRIES  ITEMS  UPDATED  LAST CHECK      NEXT\n\
             ads   local   3        -      20s ago  -               -\n\
             geo   remote  120      -      1m ago   failed 10s ago  in 30s\n\
             new   remote  0        -      -        never           running\n\
             geo: [download.status] HTTP 404\n"
        );
        let wide = rule_sets(&list, 60_000, true);
        assert!(wide.starts_with("NAME  TYPE    FORMAT  ENTRIES"), "{wide}");
        assert!(wide.contains("https://example.com/geo.srs"), "{wide}");
    }

    #[test]
    fn flows_name_the_app_and_the_site() {
        let f = flow(serde_json::json!({
            "destination": "192.0.2.1:443", "domain": "www.example.com", "domain_source": "sniff",
            "origin": {"kind": "app", "key": "com.google.Chrome", "name": "Google Chrome"},
        }));
        assert_eq!(
            flows(&listed(f), 0, FlowScope::Active, 96_000, PLAIN),
            "ID  FROM           TO               VIA  AGE    UP       DOWN  DOWN/S\n\
             3   Google Chrome  www.example.com  a    1m35s  2.05 KB  10 B  0 B/s\n"
        );
        let other_port = flow(serde_json::json!({
            "destination": "192.0.2.1:8443", "domain": "example.com",
        }));
        let text = flows(&listed(other_port), 0, FlowScope::Active, 0, PLAIN);
        assert!(text.contains("  example.com:8443  "), "{text}");
        let wide = flows(
            &listed(flow(serde_json::json!({}))),
            0,
            FlowScope::Active,
            0,
            FlowColumns {
                wide: true,
                ..PLAIN
            },
        );
        assert!(wide.contains("STATE        AGE"), "{wide}");
        assert!(wide.contains("mixed-in"), "{wide}");
    }

    /// Rules on the protocol cannot match a bare destination; what they
    /// would do is said below the outcome, a line for each outcome.
    #[test]
    fn explanations_say_what_the_protocol_changes() {
        let case = |protocol: &str, network: &str, rule: u64, outbound: Option<&str>| {
            serde_json::json!({
                "protocol": protocol, "network": network, "pending": null,
                "decision": {"rule": rule, "action": match outbound {
                    Some(to) => serde_json::json!({"route": to}),
                    None => serde_json::json!({"reject": "default"}),
                }},
                "route": outbound.map(|o| serde_json::json!({"outbound": o, "chain": [o]})),
            })
        };
        let explained = serde_json::json!({
            "destination": "a.example:443", "network": "tcp", "mode": "rule", "generation": 3,
            "trace": {"events": [], "decision": {"rule": null, "action": {"route": "b"}}},
            "route": {"outbound": "b", "chain": ["b"], "selectors": []},
            "by_protocol": [
                case("quic", "udp", 4, None),
                case("bittorrent", "tcp", 6, Some("direct")),
                case("stun", "tcp", 6, Some("direct")),
            ],
        });
        let expected = "a.example:443 over tcp in mode rule (generation 3)\n\
             => outbound b (final)\n\
             \x20  if it is quic over udp: reject (rule 5)\n\
             \x20  if it is bittorrent or stun: outbound direct (rule 7)\n";
        assert_eq!(explain(&explained), expected);
        let path = OnPath {
            network: None,
            conclusions: &[],
            names: &Names::default(),
        };
        let why = why(
            "a.example",
            false,
            "a.example",
            &explained,
            None,
            None,
            path,
            None,
            None,
            None,
            0,
        );
        assert!(why.starts_with(expected), "{why}");
        assert!(!why.contains("(QUIC)"), "{why}");
        // Where QUIC goes elsewhere without a rule on it by name.
        let rejected = serde_json::json!({
            "network": "udp",
            "trace": {
                "events": [{"event": "rule", "rule": 0, "name": "no quic", "result": "matched"}],
                "decision": {"rule": 0, "action": {"reject": "default"}},
            },
        });
        let mut plain = explained;
        plain["by_protocol"] = serde_json::json!([]);
        for (udp, shown) in [(&rejected, true), (&plain, false)] {
            let why = super::why(
                "a.example",
                false,
                "a.example",
                &plain,
                Some(udp),
                None,
                path,
                None,
                None,
                None,
                0,
            );
            let line = "=> over udp (QUIC): reject (rule 1 \"no quic\")\n";
            assert_eq!(why.contains(line), shown, "{why}");
        }
    }

    #[test]
    fn closed_and_rejected_flows_show_how_they_ended() {
        let closed = flow(serde_json::json!({
            "state": "closed", "ended_ms": 61_000,
            "end": {"reason": "error", "error": "connect: refused"},
        }));
        assert_eq!(
            flows(&listed(closed), 0, FlowScope::Closed, 0, PLAIN),
            "ID  FROM             TO               VIA  ENDED (UTC)  DOWN  END\n\
             3   127.0.0.1:50000  example.com:443  a    00:01:01     10 B  error: connect: refused\n"
        );
        // What the outbound knows about the failure; the category's own
        // reason says nothing new.
        let end = |code: &str, params: Value| {
            let f: rivulet_control::types::Flow = serde_json::from_value(flow(serde_json::json!({
                "state": "closed", "ended_ms": 61_000,
                "end": {"reason": "error", "error": "connect: timeout", "code": code, "params": params},
            })))
            .unwrap();
            flow_end(&f)
        };
        assert_eq!(
            end("outbound.timeout", serde_json::json!({})),
            "error: connect: timeout"
        );
        let offline = |seen: Value| {
            end(
                "tailscale.peer_offline",
                serde_json::json!({"device": "nas", "last_seen_ms": seen}),
            )
        };
        assert_eq!(
            offline(serde_json::json!(1_000_000_000_000u64)),
            format!(
                "error: connect: timeout (nas offline · last seen {})",
                &local(1_000_000_000_000)[..16]
            )
        );
        assert_eq!(
            offline(Value::Null),
            "error: connect: timeout (nas offline)"
        );
        let rejected = flow(serde_json::json!({
            "state": "rejected", "ended_ms": 1_000,
            "rejection": {"cause": "rule", "reason": "rule 2 (ads)", "method": "drop"},
        }));
        assert_eq!(
            flows(&listed(rejected), 0, FlowScope::Rejected, 0, PLAIN),
            "ID  FROM             TO               TIME (UTC)  CAUSE  REASON\n\
             3   127.0.0.1:50000  example.com:443  00:00:01    rule   rule 2 (ads) (dropped)\n"
        );
        let empty = FlowList {
            trace: None,
            flows: Vec::new(),
            total: 0,
        };
        assert_eq!(
            flows(&empty, 0, FlowScope::Closed, 0, PLAIN),
            "no recently closed flows\n"
        );
        assert_eq!(
            flows(&empty, 0, FlowScope::Active, 0, PLAIN),
            "no open flows\n"
        );
    }

    fn timed() -> serde_json::Value {
        flow(serde_json::json!({
            "state": "closed", "ended_ms": 61_000,
            "timing": {
                "resolve_ms": 4.25, "connect_ms": 30.0, "tls_ms": 33.5,
                "node_rtt_ms": 30.0, "site_ms": 80.0, "site_estimated": true,
                "handoff_ms": 70.0, "first_download_ms": 190.125,
            },
            "transfer": {
                "down": {
                    "bulk_ms": 9000, "rate_bps": 40_000_000, "peak_bps": 80_000_000,
                    "stalls": 2, "stall_ms": 4420, "unrecovered": 1,
                },
                "up": {"bulk_ms": 0},
                "path": {
                    "source": "tcp", "rtt_ms": 52.1, "base_rtt_ms": 41.9, "queue_ms": 10.2,
                    "in_segments": 29000, "in_out_of_order": 186,
                    "out_segments": 120, "out_retransmitted": 0,
                },
            },
        }))
    }

    #[test]
    fn flow_stages_and_transfers_are_columns_that_add_up() {
        let timing = FlowColumns {
            timing: true,
            ..PLAIN
        };
        assert_eq!(
            flows(&listed(timed()), 0, FlowScope::Closed, 0, timing),
            "ID  TO               VIA  CONNECT  TO NODE  NODE REACHING SITE  FIRST BYTE  FAILED IN\n\
             3   example.com:443  a    30       30       ~80                 190\n"
        );
        let reused = flow(serde_json::json!({
            "timing": {"reused": true, "failed_stage": "confirm"},
        }));
        let text = flows(&listed(reused), 0, FlowScope::Active, 0, timing);
        assert!(
            text.ends_with(
                "a    reused   -        -                   -           node reaching site\n"
            ),
            "{text}"
        );
        let transfer = FlowColumns {
            transfer: true,
            ..PLAIN
        };
        assert_eq!(
            flows(&listed(timed()), 0, FlowScope::Closed, 0, transfer),
            "ID  TO               VIA  DOWN       DOWN STALLS  UP  UP STALLS\n\
             3   example.com:443  a    5.00 MB/s  2 (4.4s) 1!  -   0\n"
        );
        let both = flows(
            &listed(timed()),
            0,
            FlowScope::Closed,
            0,
            FlowColumns {
                timing: true,
                transfer: true,
                wide: true,
            },
        );
        for column in [
            "HANDOFF",
            "DOWN PEAK",
            "RTT (BASE)",
            "RETRANSMIT",
            "REGISTRABLE",
        ] {
            assert!(both.contains(column), "{column}\n{both}");
        }
        assert!(both.contains("52 (42)     10     0.6%"), "{both}");
    }

    #[test]
    fn a_flow_shows_what_was_seen_and_skips_the_rest() {
        let seen: rivulet_control::types::Flow = serde_json::from_value(flow(serde_json::json!({
            "state": "closed", "ended_ms": 61_000, "network_id": "1f3a9c0d5e7b2468",
            "detail": {
                "remote": "203.0.113.5:443", "pid": 4242, "uid": 501, "process_path": "/usr/bin/curl",
                "handshake": {"sni": "example.com", "alpn": ["h2", "http/1.1"]},
                "session": {"id": 7, "established_ms": 0, "flows": 2},
                "closed_by": "remote",
                "dropped": "remote download: connection reset",
                "rate": {"start_ms": 6_000, "step_ms": 2_000, "up": [0, 4_000], "down": [2_000_000, 0]},
                "dns": {
                    "fakeip": {"queried_ms": 500, "query_type": "A"},
                    "lookups": [{
                        "query_type": "AAAA", "server": "remote", "addresses": ["2001:db8::1"],
                        "ttl": 60, "elapsed_ms": 12.5, "cached": true,
                    }],
                },
            },
        })))
        .unwrap();
        let text = flow_show_at(&seen, FlowScope::Closed, &names(), 0, 0);
        for expected in [
            "flow 3 from 127.0.0.1:50000 to example.com:443",
            "  via        a (final)",
            "  state      closed, ended 1970-01-01 00:01:01 after 1m",
            "  network    home",
            "  remote     203.0.113.5:443",
            "  process    4242  uid 501  /usr/bin/curl",
            "  handshake  tls  sni example.com  alpn h2,http/1.1",
            "  session    7@0  since 1970-01-01 00:00:00  2 flows",
            "  closed by  remote",
            "  dropped    remote download: connection reset",
            "  rate       2 points of 2.0s from 1970-01-01 00:00:06  peak down 1.00 MB/s  up 2.00 KB/s",
            "  fakeip     A  asked 1970-01-01 00:00:00",
            "  lookup     AAAA  via remote  2001:db8::1  ttl 60s  12 ms  cached",
        ] {
            assert!(text.contains(expected), "{expected}\n{text}");
        }
        let bare: rivulet_control::types::Flow =
            serde_json::from_value(flow(serde_json::json!({}))).unwrap();
        assert_eq!(
            flow_show_at(&bare, FlowScope::Active, &names(), 0, 0),
            "flow 3 from 127.0.0.1:50000 to example.com:443\n  \
             via        a (final)\n  \
             state      established since 1970-01-01 00:00:01 (0s)\n  \
             traffic    up 2.05 KB  down 10 B\n  \
             transport  tcp\n  \
             inbound    mixed-in\n  \
             source     127.0.0.1:50000\n  \
             address    example.com:443\n  \
             generation 1\n"
        );
        let timed: rivulet_control::types::Flow = serde_json::from_value(timed()).unwrap();
        let text = flow_show_at(&timed, FlowScope::Closed, &names(), 0, 0);
        assert!(
            text.contains(
                "  stages     resolve 4  connect 30  handshake 34  to node 30  node reaching site ~80  \
                 handoff 70\n             first byte 190 (ms)\n"
            ),
            "{text}"
        );
        assert!(text.contains("  transfer   down 5.00 MB/s"), "{text}");
    }

    #[test]
    fn flow_groups_list_each_group_and_its_split() {
        let groups: rivulet_control::types::FlowGroups = serde_json::from_value(serde_json::json!({
            "by": "origin", "total": 3,
            "groups": [
                {"origin": {"kind": "app", "key": "com.google.Chrome", "name": "Google Chrome"},
                 "flows": 3, "active": 1,
                 "failed": 13, "failed_hosts": 1, "rejected": 0, "uploaded_bytes": 2048, "downloaded_bytes": 10,
                 "upload_rate": 0, "download_rate": 0, "last_ms": 61_000,
                 "outbound": "tokyo", "other_outbounds": 1,
                 "groups": [
                    {"target": {"kind": "domain", "key": "githubusercontent.com"}, "flows": 2,
                     "last_ms": 61_000, "outbound": "tokyo"},
                    {"target": {"kind": "peer", "key": "n1", "name": "nas.tail.ts.net"},
                     "flows": 1, "last_ms": 1_000}]},
                {"origin": {"kind": "rivulet", "key": "endpoints"}, "flows": 9, "last_ms": 0,
                 "groups": [{"target": {"kind": "lan", "key": "lan"}, "flows": 9, "last_ms": 0}]},
            ],
        }))
        .unwrap();
        assert_eq!(
            flow_groups(&groups, false),
            "ORIGIN / TARGET                        VIA       FLOWS  OPEN  FAILED HOSTS  DOWN  LAST (UTC)\n\
             app Google Chrome (com.google.Chrome)  tokyo +1  3      1     1             10 B  00:01:01\n  \
             githubusercontent.com                tokyo     2      0     0             0 B   00:01:01\n  \
             peer nas.tail.ts.net                 -         1      0     0             0 B   00:00:01\n\
             rivulet endpoints                      -         9      0     0             0 B   00:00:00\n  \
             lan                                  -         9      0     0             0 B   00:00:00\n\
             (2 of 3 groups)\n"
        );
    }

    #[test]
    fn insight_nodes_lists_records_and_the_steps() {
        let nodes: rivulet_control::types::InsightNodes =
            serde_json::from_value(serde_json::json!({
                "at_ms": 0, "since_day": "2026-11-21", "until_day": "2026-11-27",
                "nodes": [
                    {"outbound": "air/香港 01", "subscription": "air",
                     "flows": {"attempts": 0, "succeeded": 0},
                     "tests": {"attempts": 6, "succeeded": 0},
                     "verdict": {"kind": "long_failing", "days": 3, "attempts": 6,
                        "networks": [{"network": "1f3a9c0d5e7b2468", "days": 3, "attempts": 6}]}},
                    {"outbound": "tokyo",
                     "flows": {"attempts": 30, "succeeded": 28},
                     "tests": {"attempts": 0, "succeeded": 0},
                     "node_rtt": {"samples": 30, "median_ms": 42.0, "p90_ms": 60.0},
                     "slow_hours": [{"start_hour": 23, "hours": 2, "samples": 40,
                        "median_ms": 120.0, "usual_ms": 42.0, "cause": "local_network"}]},
                ],
                "suggestions": [{"subscription": "air",
                    "step": {"exclude": "^(?:香港 01)$"}, "nodes": ["air/香港 01"]}],
            }))
            .unwrap();
        let text = insight_nodes(&nodes, &names());
        narrow(&text);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "nodes, 2026-11-21 to 2026-11-27");
        assert!(
            lines[1].starts_with("NODE         SUB  FLOWS OK  TESTS OK"),
            "{text}"
        );
        assert!(
            lines[2].contains("0/6") && lines[2].contains("failing for a week"),
            "{text}"
        );
        assert!(
            lines[3].contains("28/30") && lines[3].contains("42 (p90 60)"),
            "{text}"
        );
        assert!(lines[3].contains("23-1 local network"), "{text}");
        assert!(
            text.contains(
                r#"subscription air: append {"exclude":"^(?:香港 01)$"} to its process to drop air/香港 01"#
            ),
            "{text}"
        );
        let local: rivulet_control::types::InsightNodeVerdict =
            serde_json::from_value(serde_json::json!({
                "kind": "failing_on_network", "days": 2, "attempts": 5,
                "networks": [{"network": "1f3a9c0d5e7b2468", "days": 2, "attempts": 5}],
            }))
            .unwrap();
        assert_eq!(
            node_verdict(Some(&local), &names()),
            "failing on home (2 days, 5 tries)"
        );
    }

    #[test]
    fn insight_origins_and_targets_read_as_tables() {
        let origins: rivulet_control::types::InsightOrigins =
            serde_json::from_value(serde_json::json!({
                "at_ms": 0, "since_ms": 0, "until_ms": 0, "supported": true,
                "origins": [
                    {"kind": "app", "key": "com.apple.Safari", "name": "Safari", "flows": 4, "failed": 0,
                     "uploaded_bytes": 100, "downloaded_bytes": 200,
                     "failing_more": [{"network": "1f3a9c0d5e7b2468", "failed": 10, "flows": 40,
                        "others_failed": 1, "others_flows": 101}]},
                    {"kind": "rivulet", "key": "subscriptions", "flows": 1, "failed": 1,
                     "failures": [{"stage": "connect", "flows": 1}],
                     "uploaded_bytes": 50, "downloaded_bytes": 50},
                ],
                "other": {"flows": 2, "failed": 0, "uploaded_bytes": 0, "downloaded_bytes": 0},
            }))
            .unwrap();
        let n = names();
        let text = insight_origins(&origins, &n, false);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[1..].join("\n"),
            "KIND     ORIGIN         FLOWS  FAILED              BYTES        STATE\n\
             app      Safari         4      -                   300 B (75%)  failing more on home\n\
             rivulet  subscriptions  1      100.0% (1 connect)  100 B (25%)  -\n\
             -        (other)        2      -                   0 B (0%)     -"
        );
        assert!(insight_origins(&origins, &n, true).contains("Safari (com.apple.Safari)"));

        let targets: rivulet_control::types::InsightTargets =
            serde_json::from_value(serde_json::json!({
                "at_ms": 0, "since_ms": 0, "until_ms": 0,
                "targets": [{"kind": "domain", "key": "google.com", "flows": 10, "failed": 2,
                    "uploaded_bytes": 10, "downloaded_bytes": 90}],
                "outbounds": [{"outbound": "tokyo", "flows": 10, "failed": 2,
                    "uploaded_bytes": 10, "downloaded_bytes": 90,
                    "stage": {"samples": 8, "median_ms": 31.2, "p90_ms": 80.4},
                    "stage_failed": 1, "stage_failure_rate": 0.111}],
            }))
            .unwrap();
        let text = insight_targets(&targets);
        assert!(text.contains("domain  google.com"), "{text}");
        let tokyo = text.lines().find(|l| l.starts_with("tokyo")).unwrap();
        assert!(tokyo.contains("31/80 (8)"), "{text}");
        assert!(tokyo.ends_with("11.1% (1)"), "{text}");
    }

    #[test]
    fn insight_networks_compares_the_same_nodes() {
        let networks: rivulet_control::types::InsightNetworks =
            serde_json::from_value(serde_json::json!({
                "at_ms": 0, "since_ms": 0, "until_ms": 0,
                "networks": [{
                    "network": "1f3a9c0d5e7b2468", "kind": "wifi", "days": 2, "hours": 5,
                    "flows": 100, "uploaded_bytes": 1000, "downloaded_bytes": 1000,
                    "node_flows": 80, "node_failed": 8,
                    "paired": {"median_ratio": 2.0, "nodes": [
                        {"outbound": "a", "ratio": 2.0, "samples": 20, "median_ms": 100.0,
                         "others_samples": 30, "others_median_ms": 50.0},
                        {"outbound": "b", "ratio": 2.0, "samples": 20, "median_ms": 100.0,
                         "others_samples": 30, "others_median_ms": 50.0}]},
                    "verdicts": [{"kind": "slower", "nodes": 2, "slower": 2}],
                    "conclusions": ["captive_portal"],
                }],
            }))
            .unwrap();
        let n = names();
        let text = insight_networks(&networks, &n, false);
        assert_eq!(
            text.lines().nth(2).unwrap(),
            "home     wifi  100    2.00 KB  -               10.0% of 80   slower (2 of 2 nodes)"
        );
        let wide = insight_networks(&networks, &n, true);
        let row = wide.lines().nth(2).unwrap();
        assert!(row.contains("x2.00 over 2"), "{wide}");
        assert!(row.ends_with("captive_portal"), "{wide}");
    }

    #[test]
    fn status_fits_one_screen() {
        let s: Stats = serde_json::from_value(serde_json::json!({
            "uploaded_bytes": 10, "downloaded_bytes": 20, "active_flows": 1,
            "resident_bytes": 12_500_000,
        }))
        .unwrap();
        let info: DaemonInfo = serde_json::from_value(serde_json::json!({
            "version": "0", "generation": 3, "features": [], "pid": 42, "started_at_ms": 60_000,
            "network": {"id": "1f3a9c0d5e7b2468", "kind": "wifi", "name": "家里",
                "gateway": "192.168.1.1"},
            "overlays": {"count": 2, "next_expiry_ms": 600_000},
            "previous": {"pid": 41, "tun_flows": 3, "passed_packets": 10},
        }))
        .unwrap();
        assert_eq!(
            status(&info, None, Some(&s), 7_500_000),
            "kernel   0, process 42, up 2h4m\n\
             config   generation 3, 2 temporary modifications, next ends now\n\
             network  家里 (wifi)\n\
             traffic  up 10 B, down 20 B, 1 open flow, memory 12.5 MB\n\
             upgrade  process 41 is finishing its connections (3 through TUN)\n"
        );
        assert!(status(&info, None, None, 0).contains(", next ends in 10m\n"));
        let resolving: DaemonInfo = serde_json::from_value(serde_json::json!({
            "version": "0", "generation": 3, "features": [], "network_resolving": true,
        }))
        .unwrap();
        assert_eq!(
            status(&resolving, None, None, 0),
            "kernel   0\nconfig   generation 3\nnetwork  identifying\n"
        );
        let changed: Event = serde_json::from_value(serde_json::json!({
            "kind": "network_changed",
            "data": {"previous": "0000000000000001", "change": "interface",
                "network": {"id": "8bd0a1c2e3f40516", "kind": "cellular", "name": "Cellular"}},
        }))
        .unwrap();
        assert_eq!(
            event(&changed),
            "network_changed Cellular (cellular 8bd0a1c2e3f40516) after interface change, was 0000000000000001"
        );
    }

    #[test]
    fn networks_are_listed_by_name_with_the_current_first() {
        let list: Vec<rivulet_control::types::NetworkIdentity> =
            serde_json::from_value(serde_json::json!([
                {"id": "1f3a9c0d5e7b2468", "kind": "wifi", "name": "家里", "name_source": "user",
                    "wifi_name": "home-5g", "gateway": "192.168.1.1"},
                {"id": "8bd0a1c2e3f40516", "kind": "cellular", "name": "Cellular"},
            ]))
            .unwrap();
        assert_eq!(
            networks(&list, Some("8bd0a1c2e3f40516"), false),
            "   NAME      KIND      NAMED BY  WI-FI    GATEWAY\n\
             *  Cellular  cellular  gateway   -        -\n   \
             家里      wifi      you       home-5g  192.168.1.1\n"
        );
        assert!(networks(&list, None, true).contains("  1f3a9c0d5e7b2468\n"));
        assert_eq!(networks(&[], None, false), "no networks\n");
        let named: Event = serde_json::from_value(serde_json::json!({
            "kind": "network_named", "data": list[0],
        }))
        .unwrap();
        assert_eq!(event(&named), "network_named 家里 (wifi 1f3a9c0d5e7b2468)");
    }

    #[test]
    fn traffic_lists_outbounds_and_the_counters_when_wide() {
        let s: Stats = serde_json::from_value(serde_json::json!({
            "uploaded_bytes": 10, "downloaded_bytes": 20, "active_flows": 1,
            "resident_bytes": 12_500_000,
            "buffer_pool": {"used_bytes": 131_072, "idle_bytes": 1_048_576},
            "outbounds": [
                {"name": "a", "uploaded_bytes": 10, "downloaded_bytes": 20, "active_flows": 1},
                {"name": "proxy-hk", "uploaded_bytes": 0, "downloaded_bytes": 0, "active_flows": 0},
            ],
        }))
        .unwrap();
        assert_eq!(
            stats(&s, false),
            "up 10 B, down 20 B, 1 open flow, 0 rejected, 0 retried\n\n\
             OUTBOUND  UP    DOWN  FLOWS\n\
             a         10 B  20 B  1\n\
             proxy-hk  0 B   0 B   0\n"
        );
        let wide = stats(&s, true);
        assert!(
            wide.contains("\nmemory                12.5 MB\nbuffers               131 KB in use, 1.05 MB idle\n"),
            "{wide}"
        );
    }

    #[test]
    fn a_pairing_code_is_drawn_where_it_fits() {
        let text = "rivulet://pair?v=1&k=AAAA&s=BBBB&p=27843";
        let code = qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Low).unwrap();
        let side = usize::try_from(code.size()).unwrap() + 8;
        assert_eq!(qr(text, side - 1), None);
        let drawing = qr(text, side).unwrap();
        assert_eq!(drawing.lines().count(), side.div_ceil(2));
        let first = drawing.lines().nth(2).unwrap();
        // The corner square's edge after the quiet zone.
        assert!(first.contains("m    █▀▀▀▀▀█ "), "{first:?}");
    }
}
