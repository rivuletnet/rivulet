//! `rivulet insight` over a period: the overview, the problems, the sites
//! and the outbounds. The words for a problem and for a part of the way
//! come from the text table (`apps/text.toml`).
use super::{
    Names, age, bytes, counts_row, fitted, incomplete, local, millis, next, plural, table,
    total_bytes, wire_name, zone,
};
use crate::text;
use rivulet_control::types::{
    ConclusionLevel, ConclusionObjectKind, InsightAppBytes, InsightCondition, InsightCurve,
    InsightLeg, InsightMeasure, InsightOutboundUsage, InsightOverview, InsightProblem,
    InsightProblemDetail, InsightProblemMeasure, InsightProblems, InsightRouterState,
    InsightSiteDetail, InsightSiteOutbound, InsightSites, SiteKey,
};
use std::fmt::Write as _;

/// Local `2026-12-23 21:02`.
fn minute(ms: u64) -> String {
    local(ms)[..16].to_owned()
}

/// The period an answer covers, whole hours or days of it.
fn period(since: u64, until: u64) -> String {
    format!("{} to {} {}", minute(since), minute(until), zone())
}

fn or_dash(text: Option<String>) -> String {
    text.unwrap_or_else(|| "-".into())
}

/// The median now, or `-` without enough samples.
fn now(m: &InsightMeasure) -> String {
    or_dash(m.now_ms.map(millis))
}

/// The usual median and range: `60 (50-80)`.
fn usual(m: &InsightMeasure) -> String {
    let range = m
        .usual_low_ms
        .zip(m.usual_high_ms)
        .map(|(low, high)| format!(" ({}-{})", millis(low), millis(high)));
    or_dash(
        m.usual_ms
            .map(|ms| format!("{}{}", millis(ms), range.unwrap_or_default())),
    )
}

/// How something is doing now, in the words of the conclusions.
fn state(condition: InsightCondition) -> String {
    let key = match condition {
        InsightCondition::Fine => return "fine".into(),
        InsightCondition::Slow => "slower",
        InsightCondition::Failing => "failing_more",
    };
    text::get(text::CONCLUSION, key).unwrap_or(key).to_owned()
}

fn site_name(site: &SiteKey) -> String {
    match &site.name {
        // One another site has too comes with the domain.
        Some(name) if name.ends_with(')') && name.contains(&site.key) => name.clone(),
        Some(name) => format!("{name} ({})", site.key),
        None => site.key.clone(),
    }
}

/// `3/40`, or `-` when none failed.
fn failed(failed: u64, flows: u64) -> String {
    if failed == 0 {
        "-".into()
    } else {
        format!("{failed}/{flows}")
    }
}

pub(super) fn leg(leg: InsightLeg) -> String {
    let name = wire_name(leg);
    text::get(text::LEG, &name).map_or(name, str::to_owned)
}

/// What a problem happened to.
fn subject(p: &InsightProblem, names: &Names) -> String {
    match p.object.kind {
        ConclusionObjectKind::Network => names.network(&p.object.name),
        ConclusionObjectKind::Site => p
            .site
            .as_ref()
            .map_or_else(|| p.object.name.clone(), site_name),
        _ => p.object.name.clone(),
    }
}

/// A problem's headline, which its `text` names: `tokyo losing packets`,
/// `github.com does not load`.
fn title(p: &InsightProblem, names: &Names) -> String {
    let kind = wire_name(p.kind);
    let named = p.text.as_deref().and_then(|t| t.strip_prefix("problem."));
    let phrase = named
        .and_then(|key| text::get(text::PROBLEM, key))
        .or_else(|| text::get(text::PROBLEM, &format!("{kind}/{}", p.object.kind.name())))
        .or_else(|| text::get(text::PROBLEM, &kind));
    let subject = subject(p, names);
    match phrase {
        Some(phrase) => text::fill(phrase, &[("subject", &subject)]),
        None => format!("{subject} {}", kind.replace('_', " ")),
    }
}

/// Where the problem lies, as far as the evidence tells: `slow at tokyo`.
fn place(p: &InsightProblem, names: &Names) -> Option<String> {
    let phrase = text::get(text::LEG, &format!("{}/slow", wire_name(p.slow_in?)))?;
    // The node, when only one can be meant.
    let mut slow = p
        .measures
        .iter()
        .filter(|m| m.slow && m.leg == InsightLeg::Node)
        .filter_map(|m| m.outbound.as_deref());
    let node = match (slow.next(), slow.next()) {
        _ if p.object.kind == ConclusionObjectKind::Node => p.object.name.as_str(),
        (Some(one), None) => one,
        _ => "the nodes",
    };
    Some(text::fill(
        phrase,
        &[("outbound", node), ("subject", &subject(p, names))],
    ))
}

/// The time that says most about a problem: of the part it lies in.
fn telling(p: &InsightProblem) -> Option<&InsightProblemMeasure> {
    let of =
        |wanted: &dyn Fn(&InsightProblemMeasure) -> bool| p.measures.iter().find(|m| wanted(m));
    of(&|m| m.slow && Some(m.leg) == p.slow_in).or_else(|| of(&|m| m.slow))
}

/// The problems as a table; `none` stands for an empty one.
fn problem_table(list: &[&InsightProblem], names: &Names) -> String {
    if list.is_empty() {
        return "no problems\n".into();
    }
    let rows: Vec<Vec<String>> = list
        .iter()
        .map(|p| {
            let lasted = age(p.started_ms, p.last_ms);
            let (then, usually) = match telling(p) {
                Some(m) => (
                    or_dash(m.time.now_ms.map(|ms| format!("{} ms", millis(ms)))),
                    or_dash(m.time.usual_ms.map(|ms| format!("{} ms", millis(ms)))),
                ),
                None => {
                    let flows: u64 = p.outbounds.iter().map(|o| o.flows).sum();
                    let lost: u64 = p.outbounds.iter().map(|o| o.failed).sum();
                    if lost == 0 {
                        ("-".into(), "-".into())
                    } else {
                        (format!("{lost}/{flows} failed"), "-".into())
                    }
                }
            };
            vec![
                p.id.to_string(),
                minute(p.started_ms),
                match p.ended_ms {
                    Some(_) => lasted,
                    None => format!("{lasted}, still"),
                },
                title(p, names),
                or_dash(place(p, names)),
                then,
                usually,
            ]
        })
        .collect();
    fitted(
        &[
            "ID",
            &format!("FROM ({})", zone()),
            "LASTED",
            "WHAT",
            "WHERE",
            "THEN",
            "USUALLY",
        ],
        &rows,
        &[3, 4],
    )
}

/// `rivulet insight problems`: the running ones first, each the latest
/// first.
pub(crate) fn problems(p: &InsightProblems, names: &Names) -> String {
    let list: Vec<&InsightProblem> = p.problems.iter().collect();
    let mut out = problem_table(&list, names);
    if let Some(from) = p.complete_since_ms {
        let _ = writeln!(out, "incomplete: older than {} were dropped", minute(from));
    }
    if !list.is_empty() {
        out.push_str(&next(&[("insight problems", "<id>", "one of them")]));
    }
    out
}

/// Those with more than weak evidence.
fn told(p: &InsightProblems) -> Vec<&InsightProblem> {
    p.problems
        .iter()
        .filter(|p| p.level != ConclusionLevel::RecordOnly)
        .collect()
}

/// The problems of the period an answer covers, under it: its medians
/// hide what lasted for a part of it.
pub(crate) fn meanwhile(p: &InsightProblems, names: &Names) -> String {
    let told = told(p);
    if told.is_empty() {
        return String::new();
    }
    format!(
        "\nproblems in this period\n{}{}",
        problem_table(&told, names),
        next(&[("insight problems", "<id>", "one of them")])
    )
}

/// `rivulet insight status`: traffic, the router and the problems of a
/// period; those only recorded are left to `insight problems`.
pub(crate) fn overview(o: &InsightOverview, p: &InsightProblems, names: &Names) -> String {
    let mut out = format!("{}\n", period(o.since_ms, o.until_ms));
    let mut line = |label: &str, value: String| {
        let _ = writeln!(out, "  {label:<10} {value}");
    };
    line(
        "traffic",
        format!(
            "down {}  up {}  {} flow{}",
            bytes(o.downloaded_bytes),
            bytes(o.uploaded_bytes),
            o.flows,
            plural(o.flows)
        ),
    );
    let moved = |b: &rivulet_control::types::InsightBar| b.downloaded_bytes + b.uploaded_bytes;
    if let Some(bar) = o
        .bars
        .iter()
        .max_by_key(|b| moved(b))
        .filter(|b| moved(b) > 0)
    {
        line(
            "busiest",
            format!(
                "{}, {}: down {}  up {}",
                minute(bar.start_ms),
                age(0, bar.duration_ms),
                bytes(bar.downloaded_bytes),
                bytes(bar.uploaded_bytes)
            ),
        );
    }
    let mut through: Vec<(&str, u64)> = Vec::new();
    for one in o.bars.iter().flat_map(|b| &b.outbounds) {
        let moved = one.downloaded_bytes + one.uploaded_bytes;
        match through.iter_mut().find(|(name, _)| *name == one.outbound) {
            Some((_, sum)) => *sum += moved,
            None => through.push((&one.outbound, moved)),
        }
    }
    through.sort_by_key(|(_, moved)| std::cmp::Reverse(*moved));
    let total: u64 = through.iter().map(|(_, moved)| moved).sum();
    if total > 0 {
        let shares: Vec<String> = through
            .iter()
            .take(4)
            .map(|(name, moved)| format!("{name} {:.0}%", *moved as f64 * 100.0 / total as f64))
            .collect();
        line("through", shares.join(", "));
    }
    let apps = o
        .apps
        .map_or_else(String::new, |n| format!(", {n} app{}", plural(n)));
    line(
        "reached",
        format!("{} site{}{apps}", o.sites, plural(o.sites)),
    );
    let router = match o.router.state {
        InsightRouterState::Measured => {
            let ms = o.router.time.now_ms.or(o.router.latest_ms);
            let usually = o.router.time.usual_ms;
            format!(
                "{}{}",
                ms.map_or_else(|| "-".into(), |ms| format!("{} ms now", millis(ms))),
                usually.map_or_else(String::new, |ms| format!(", usually {} ms", millis(ms)))
            )
        }
        other => wire_name(other).replace('_', " "),
    };
    line("router", router);
    incomplete(&mut out, o.incomplete);
    let told = told(p);
    let untold = p.problems.len() - told.len();
    out.push_str("\nproblems\n");
    out.push_str(&problem_table(&told, names));
    if untold > 0 {
        let _ = writeln!(
            out,
            "and {untold} with weak evidence: {} insight problems",
            super::program()
        );
    }
    out.push('\n');
    if !told.is_empty() {
        out.push_str(&next(&[("insight problems", "<id>", "one problem")]));
    }
    out.push_str(&next(&[
        ("insight sites", "", "sites, with the same period"),
        ("insight outbounds", "", "outbounds, with the same period"),
    ]));
    out
}

/// The times over a period in at most 24 lines: each the lowest and the
/// highest median of its stretch.
fn curve(c: &InsightCurve) -> String {
    let through = c
        .outbound
        .as_ref()
        .map_or_else(String::new, |o| format!(", through {o}"));
    let mut out = format!("{}{through}, median ms", leg(c.leg));
    if let Some(ms) = c.usual_ms {
        let _ = write!(out, "; usually {}", millis(ms));
        if let Some((low, high)) = c.usual_low_ms.zip(c.usual_high_ms) {
            let _ = write!(out, ", {} to {}", millis(low), millis(high));
        }
    }
    out.push('\n');
    let sampled = |p: &rivulet_control::types::InsightCurvePoint| p.median_ms.is_some();
    let (Some(first), Some(last)) = (
        c.points.iter().position(sampled),
        c.points.iter().rposition(sampled),
    ) else {
        out.push_str("too few samples\n");
        return out;
    };
    // From the last one without: the curve starts where samples do, not
    // where the trouble did.
    let points = &c.points[first.saturating_sub(1)..=last];
    let rows: Vec<Vec<String>> = points
        .chunks(points.len().div_ceil(24))
        .map(|stretch| {
            let medians = || stretch.iter().filter_map(|p| p.median_ms);
            let low = medians().min_by(f64::total_cmp);
            let high = medians().max_by(f64::total_cmp);
            let value = low.zip(high).map(|(low, high)| {
                let (low, high) = (millis(low), millis(high));
                if low == high {
                    low
                } else {
                    format!("{low}-{high}")
                }
            });
            let above = high
                .zip(c.usual_high_ms)
                .is_some_and(|(high, usual)| high > usual);
            vec![
                minute(stretch[0].start_ms),
                or_dash(value),
                if above { "above usual" } else { "" }.to_owned(),
            ]
        })
        .collect();
    out.push_str(&table(&[&format!("FROM ({})", zone()), "MS", ""], &rows));
    out
}

/// `Chrome 1.2 GB, git 30 MB`.
fn apps(list: &[InsightAppBytes]) -> String {
    list.iter()
        .take(8)
        .map(|a| {
            format!(
                "{} {}",
                a.name.as_ref().unwrap_or(&a.key),
                bytes(a.uploaded_bytes + a.downloaded_bytes)
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// `rivulet insight problems <ID>`: when it was, where it lay, the times
/// then beside the usual ones, what it affected and what was done.
pub(crate) fn problem(d: &InsightProblemDetail, names: &Names) -> String {
    let p = &d.problem;
    let mut out = format!("problem {}: {}", p.id, title(p, names));
    if let Some(place) = place(p, names) {
        let _ = write!(out, ", {place}");
    }
    out.push('\n');
    let mut line = |label: &str, value: String| {
        if !value.is_empty() {
            let _ = writeln!(out, "  {label:<10} {value}");
        }
    };
    line(
        "when",
        match p.ended_ms {
            Some(end) => format!(
                "{} ({}){}",
                period(p.started_ms, end),
                age(p.started_ms, end),
                p.end
                    .as_ref()
                    .map_or_else(String::new, |e| format!(", {}", super::conclusions::end(e)))
            ),
            None => format!(
                "since {} {} ({}), still running",
                minute(p.started_ms),
                zone(),
                age(p.started_ms, p.last_ms)
            ),
        },
    );
    if let Some(network) = &p.network_id {
        line("network", names.network(network));
    }
    if let Some(joined) = p.network_changed_ms {
        line("joined it", local(joined));
    }
    if p.level == ConclusionLevel::RecordOnly {
        line("evidence", "weak: only recorded".into());
    }
    if let Some(action) = p.action {
        line(
            "handled",
            text::get(text::ACTION, action.name())
                .unwrap_or(action.name())
                .to_owned(),
        );
    }
    if let Some(s) = &p.switch {
        let reason = s
            .reason
            .as_deref()
            .and_then(|key| text::get(text::REASON, key))
            .map_or_else(String::new, |r| format!(", {r}"));
        let failures = s
            .failures
            .map_or_else(String::new, |n| format!(" after {n} failure{}", plural(n)));
        line(
            "switched",
            format!("{}: {} to {}{reason}{failures}", s.group, s.from, s.to),
        );
    }
    let mut also: Vec<String> = p
        .parts
        .iter()
        .map(|part| match part.object.kind {
            ConclusionObjectKind::Network => names.network(&part.object.name),
            ConclusionObjectKind::Site => site_name(&SiteKey {
                key: part.object.name.clone(),
                name: part.site_name.clone(),
            }),
            _ => part.object.name.clone(),
        })
        .filter(|name| !name.is_empty())
        .collect();
    also.sort_unstable();
    also.dedup();
    line("same cause", also.join(", "));
    line(
        "traffic",
        format!(
            "down {}  up {}",
            bytes(p.downloaded_bytes),
            bytes(p.uploaded_bytes)
        ),
    );
    line("apps", apps(&p.apps));
    if !p.measures.is_empty() {
        let rows: Vec<Vec<String>> = p
            .measures
            .iter()
            .map(|m| {
                vec![
                    leg(m.leg),
                    or_dash(m.outbound.clone()),
                    now(&m.time),
                    usual(&m.time),
                    m.time.samples.to_string(),
                    if m.slow { "slower" } else { "" }.to_owned(),
                ]
            })
            .collect();
        out.push_str("\ntimes then, median ms\n");
        out.push_str(&fitted(
            &["PART", "THROUGH", "THEN", "USUALLY", "SAMPLES", ""],
            &rows,
            &[1],
        ));
    }
    if !p.outbounds.is_empty() {
        let rows: Vec<Vec<String>> = p
            .outbounds
            .iter()
            .map(|o| vec![o.outbound.clone(), failed(o.failed, o.flows)])
            .collect();
        out.push('\n');
        out.push_str(&fitted(&["THROUGH", "FAILED"], &rows, &[0]));
    }
    if !p.sites.is_empty() {
        let rows: Vec<Vec<String>> = p
            .sites
            .iter()
            .map(|s| {
                vec![
                    site_name(&s.site),
                    state(s.condition),
                    now(&s.response),
                    usual(&s.response),
                    s.flows.to_string(),
                    failed(s.failed, s.flows),
                ]
            })
            .collect();
        let _ = writeln!(
            out,
            "\nsites then: {}, {} affected; first byte in median ms",
            p.sites_total, p.sites_affected
        );
        out.push_str(&fitted(
            &["SITE", "STATE", "FIRST BYTE", "USUALLY", "FLOWS", "FAILED"],
            &rows,
            &[0],
        ));
    }
    if let Some(c) = &d.curve {
        out.push('\n');
        out.push_str(&curve(c));
    }
    out.push('\n');
    // As an argument: no space to quote.
    let at = |ms| minute(ms).replacen(' ', "T", 1);
    let from = format!("--since {}", at(p.started_ms));
    let period = match p.ended_ms {
        // The minute it ended in, whole.
        Some(end) => format!("{from} --until {}", at(end + 60_000)),
        None => from,
    };
    match p.object.kind {
        ConclusionObjectKind::Node => out.push_str(&next(&[(
            "insight outbounds",
            &format!("{} {period}", p.object.name),
            "the node then",
        )])),
        ConclusionObjectKind::Site => out.push_str(&next(&[(
            "insight sites",
            &format!("{} {period}", p.object.name),
            "the site then",
        )])),
        _ => {}
    }
    if let Some(flows) = d.flows.filter(|n| *n > 0) {
        out.push_str(&next(&[(
            "flows closed",
            &period,
            &format!("the {flows} flow{} still kept", plural(flows)),
        )]));
    }
    out
}

/// `rivulet insight sites`: failing and slow ones first, then by bytes.
pub(crate) fn sites(s: &InsightSites) -> String {
    let mut out = format!(
        "sites, {}; first byte in median ms\n",
        period(s.since_ms, s.until_ms)
    );
    incomplete(&mut out, s.incomplete);
    if s.sites.is_empty() && s.other.is_none() {
        out.push_str("no flows\n");
        return out;
    }
    let total = total_bytes(s.sites.iter().map(|x| &x.counts).chain(s.other.as_ref()));
    let mut rows: Vec<Vec<String>> = s
        .sites
        .iter()
        .map(|x| {
            let mut row = counts_row(site_name(&x.site), &x.counts, total, state(x.condition));
            row.splice(
                1..1,
                [
                    or_dash(x.outbound.clone()),
                    now(&x.response),
                    or_dash(x.response.usual_ms.map(millis)),
                ],
            );
            row
        })
        .collect();
    if let Some(other) = &s.other {
        let mut row = counts_row("(other)".into(), other, total, "-".into());
        row.splice(1..1, ["-".into(), "-".into(), "-".into()]);
        rows.push(row);
    }
    out.push_str(&fitted(
        &[
            "SITE",
            "THROUGH",
            "FIRST BYTE",
            "USUALLY",
            "FLOWS",
            "FAILED",
            "BYTES",
            "NOW",
        ],
        &rows,
        &[0, 1, 5],
    ));
    if s.total > s.sites.len() as u64 {
        let _ = writeln!(
            out,
            "{} of {} sites: --limit shows more",
            s.sites.len(),
            s.total
        );
    }
    out
}

/// `rivulet insight sites <SITE>`: the way to it in parts through each
/// outbound it could go through.
pub(crate) fn site(d: &InsightSiteDetail) -> String {
    let mut out = format!(
        "{}, {}\n",
        site_name(&d.usage.site),
        period(d.since_ms, d.until_ms)
    );
    let mut line = |label: &str, value: String| {
        if !value.is_empty() {
            let _ = writeln!(out, "  {label:<10} {value}");
        }
    };
    let counts = &d.usage.counts;
    line(
        "traffic",
        format!(
            "down {}  up {}  {} flow{}, {} failed",
            bytes(counts.downloaded_bytes),
            bytes(counts.uploaded_bytes),
            counts.flows,
            plural(counts.flows),
            counts.failed
        ),
    );
    if d.usage.condition != InsightCondition::Fine {
        let number = d
            .usage
            .problem
            .map_or_else(String::new, |id| format!(", problem {id}"));
        line("state", format!("{} now{number}", state(d.usage.condition)));
    }
    if let Some(slow) = d.slow_in {
        line("slower in", leg(slow));
    }
    line("domains", d.domains.join(", "));
    line("group", d.group.clone().unwrap_or_default());
    line("apps", apps(&d.apps));
    if !d.outbounds.is_empty() {
        let part = |o: &InsightSiteOutbound, leg: InsightLeg| {
            or_dash(
                o.segments
                    .iter()
                    .find(|s| s.leg == leg)
                    .and_then(|s| s.time.now_ms)
                    .map(millis),
            )
        };
        let rows: Vec<Vec<String>> = d
            .outbounds
            .iter()
            .map(|o| {
                vec![
                    if o.current { "*" } else { "" }.to_owned(),
                    o.outbound.clone(),
                    now(&o.response),
                    or_dash(o.response.usual_ms.map(millis)),
                    part(o, InsightLeg::Node),
                    part(o, InsightLeg::Site),
                    part(o, InsightLeg::Processing),
                    o.counts.flows.to_string(),
                    failed(o.counts.failed, o.counts.flows),
                    match o.udp {
                        Some(true) => "yes",
                        Some(false) => "no",
                        None => "?",
                    }
                    .into(),
                    state(o.condition),
                ]
            })
            .collect();
        out.push_str("\nthrough each outbound, median ms (* the one in use)\n");
        out.push_str(&fitted(
            &[
                "",
                "THROUGH",
                "FIRST BYTE",
                "USUALLY",
                "NODE",
                "SITE",
                "WORK",
                "FLOWS",
                "FAILED",
                "UDP",
                "NOW",
            ],
            &rows,
            &[1],
        ));
    }
    out.push('\n');
    let members: Vec<&str> = d.outbounds.iter().map(|o| o.outbound.as_str()).collect();
    if members.len() > 1 {
        out.push_str(&next(&[(
            "nodes test",
            &format!("--url {} {}", d.test_url, members.join(" ")),
            "compare them now",
        )]));
    }
    out.push_str(&next(&[("why", &d.usage.site.key, "the rule behind it")]));
    out
}

/// `rivulet insight outbounds [OUTBOUND]`: failing and slow ones first,
/// then by bytes; one with its times over the period.
pub(crate) fn outbounds(o: &InsightOutboundUsage) -> String {
    let mut out = format!(
        "outbounds, {}; round trip in median ms\n",
        period(o.since_ms, o.until_ms)
    );
    incomplete(&mut out, o.incomplete);
    if o.outbounds.is_empty() {
        out.push_str("no flows\n");
    } else {
        let total = total_bytes(o.outbounds.iter().map(|x| &x.counts));
        let rows: Vec<Vec<String>> = o
            .outbounds
            .iter()
            .map(|x| {
                let mut row = counts_row(x.outbound.clone(), &x.counts, total, state(x.condition));
                row.splice(1..1, [now(&x.time), usual(&x.time), x.sites.to_string()]);
                row
            })
            .collect();
        out.push_str(&fitted(
            &[
                "OUTBOUND",
                "ROUND TRIP",
                "USUALLY",
                "SITES",
                "FLOWS",
                "FAILED",
                "BYTES",
                "NOW",
            ],
            &rows,
            &[0, 5],
        ));
    }
    if let Some(c) = &o.curve {
        out.push('\n');
        out.push_str(&curve(c));
    }
    out
}
