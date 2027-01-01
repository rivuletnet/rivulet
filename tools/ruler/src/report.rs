//! Result files, the run summary and `compare`.

use crate::guard::GuardRecord;
use crate::{
    adapter::{Param, Program},
    fingerprint::Fingerprint,
    procstat::CpuDelta,
    profile::{Profile, UdpPath},
    stats::{self, Better, DecidedBy, Decision, Difference, Summary, Verdict},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

/// Version of the result file layout.
pub const SCHEMA_VERSION: u32 = 1;

pub const TUN_CPU_KEY: &str = "tun_cpu_accounting";
pub const HOST_CPU_METRIC: &str = "host_cpu_ms_per_gib";

/// One sample: one scenario, one client, one round.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Sample {
    /// Round, from 1.
    pub round: u32,
    /// Client slot.
    pub slot: String,
    /// Scenario identifier.
    pub scenario: String,
    /// Whether the sample completed with every byte verified. Failed samples
    /// are voided: kept here, excluded from every statistic.
    pub ok: bool,
    /// What went wrong, for voided samples.
    pub error: Option<String>,
    /// A verified payload mismatch or truncation.
    #[serde(default)]
    pub integrity_failure: bool,
    /// Metric values.
    pub values: BTreeMap<String, f64>,
    /// CPU time of the client during the measured window, where measured.
    pub cpu: Option<CpuDelta>,
    /// Host and helper CPU readings used for the TUN estimate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_cpu: Option<crate::procstat::HostCpuDelta>,
    /// Length of the measured window in seconds, where meaningful.
    pub elapsed_s: Option<f64>,
    /// Verified payload bytes, for transfers.
    pub bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub udp_trial: Option<crate::udp::RateTrial>,
}

/// A client slot as it ran.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ClientInfo {
    /// Slot name: the client kind, or `<kind>.aa` for the A/A copy.
    pub slot: String,
    /// Adapter kind.
    pub kind: String,
    /// For an A/A copy, the slot it duplicates.
    pub aa_of: Option<String>,
    /// The executable.
    pub program: Program,
    /// Key parameters.
    pub params: Vec<Param>,
    /// CPUs the process was allowed to run on, if pinned.
    pub cpus: Option<String>,
    /// Threads after the first warm-up, where the system reports it.
    pub threads: Option<u64>,
}

/// One metric of one scenario across all slots.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MetricResult {
    /// Scenario identifier.
    pub scenario: String,
    /// Scenario label.
    pub scenario_label: String,
    /// Metric key.
    pub metric: String,
    /// Metric label.
    pub label: String,
    /// Unit.
    pub unit: String,
    /// Which way is good.
    pub better: Better,
    /// Per slot summaries.
    pub slots: BTreeMap<String, Summary>,
    /// Slots with a round limited by the driver, target queue or search ceiling.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub lower_bounds: BTreeSet<String>,
    /// The shared baseline produced an impossible CPU estimate in a retained
    /// round. Keep the readings, but do not judge any slot on that baseline.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unresolved: bool,
    /// The A/A difference this run measured, if it had an A/A pair.
    pub aa: Option<Difference>,
    /// Noise threshold derived from the A/A pair (unpaired, as `compare`
    /// between runs needs it).
    pub noise: Option<f64>,
    /// The A/A difference paired by round.
    #[serde(default)]
    pub aa_paired: Option<Difference>,
    /// Noise threshold from the paired A/A difference, for the paired
    /// verdicts within this run.
    #[serde(default)]
    pub paired_noise: Option<f64>,
    /// The verdicts the summary shows, keyed `"<b> vs <a>"`: the subject
    /// (Rivulet, else the first client) against every other client.
    #[serde(default)]
    pub verdicts: BTreeMap<String, Decision>,
}

impl MetricResult {
    fn invalid_host_cpu(&self) -> bool {
        // Older results have no unresolved flag.
        self.unresolved
            || (self.metric.starts_with("host_cpu_")
                && self
                    .slots
                    .values()
                    .any(|s| s.values.iter().any(|&v| v <= 0.0)))
    }

    /// Judges slot `b` against slot `a` of this run, both paired by round
    /// (when enough rounds have both) and as two groups; the more
    /// conservative verdict stands.
    pub fn judge(&self, a: &Summary, b: &Summary) -> Decision {
        let pairs = a.pairs(b);
        let paired = (pairs.len() >= stats::MIN_SAMPLES).then(|| {
            stats::judge_paired(
                &pairs,
                self.better,
                self.paired_noise.unwrap_or(stats::NOISE_FLOOR),
            )
        });
        let unpaired = stats::judge(
            &a.values,
            &b.values,
            self.better,
            self.noise.unwrap_or(stats::NOISE_FLOOR),
        );
        stats::conservative(paired, unpaired)
    }
}

/// Information about the ruler binary.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ToolInfo {
    /// Package version.
    pub version: String,
    /// SHA-256 of the ruler executable.
    pub sha256: String,
    /// `release` or `debug`.
    pub build: String,
}

/// A whole run, as written to `results.json`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Results {
    /// [`SCHEMA_VERSION`].
    pub schema_version: u32,
    /// The ruler.
    pub tool: ToolInfo,
    /// Start time, RFC 3339 UTC.
    pub started_at: String,
    /// Wall time of the whole run.
    pub duration_s: f64,
    /// Time waiting for ephemeral TCP ports outside samples.
    #[serde(default)]
    pub port_wait_s: f64,
    /// Resolved parameters.
    pub profile: Profile,
    /// Environment.
    pub fingerprint: Fingerprint,
    /// Client slots in run order.
    pub clients: Vec<ClientInfo>,
    /// Summaries.
    pub metrics: Vec<MetricResult>,
    /// UDP carrier by route and slot.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub udp_paths: BTreeMap<String, BTreeMap<String, UdpPath>>,
    /// Voided samples.
    pub voided: Vec<Sample>,
    /// File with every raw sample, one JSON object per line.
    pub samples_file: String,
    /// The lock, the quiet check and the background during each round.
    #[serde(default)]
    pub guard: Option<GuardRecord>,
}

/// Builds the metric summaries from raw samples, leaving out the rounds in
/// `excluded` (disturbed by background load).
pub fn aggregate(
    profile: &Profile,
    clients: &[ClientInfo],
    samples: &[Sample],
    excluded: &BTreeSet<u32>,
) -> Vec<MetricResult> {
    let mut out = Vec::new();
    for scenario in &profile.scenarios {
        let mut specs = scenario.workload.metrics();
        let tun = profile.suite == crate::profile::Suite::Tun;
        if tun {
            use crate::profile::{MetricSpec, Workload};
            let keys = match scenario.workload {
                Workload::Transfer { .. } => Some(("cpu_ms_per_gib", HOST_CPU_METRIC)),
                Workload::SmallMessages { .. } => Some((
                    "cpu_ms_per_million_messages",
                    "host_cpu_ms_per_million_messages",
                )),
                Workload::UdpRate { .. } => Some((
                    "cpu_ms_per_million_packets",
                    "host_cpu_ms_per_million_packets",
                )),
                Workload::Setup { .. } => {
                    specs.push(MetricSpec {
                        key: "cpu_ms_per_connection",
                        label: "CPU",
                        unit: "ms/conn",
                        better: Better::Lower,
                    });
                    Some(("cpu_ms_per_connection", "host_cpu_ms_per_connection"))
                }
                _ => None,
            };
            if let Some((process_key, host_key)) = keys {
                let index = specs
                    .iter()
                    .position(|spec| spec.key == process_key)
                    .expect("process CPU metric");
                specs[index].label = "process CPU";
                let mut host = specs[index];
                host.key = host_key;
                host.label = "host CPU";
                specs.insert(index, host);
            }
        }
        for spec in specs {
            let mut slots = BTreeMap::new();
            let mut unresolved = false;
            let process_key = spec.key.strip_prefix("host_");
            for client in clients {
                let values: Vec<(u32, f64)> = samples
                    .iter()
                    .filter(|s| s.ok && s.slot == client.slot && s.scenario == scenario.id)
                    .filter(|s| !excluded.contains(&s.round))
                    .filter_map(|s| {
                        let &value = s.values.get(spec.key).filter(|v| v.is_finite())?;
                        if let Some(key) = process_key {
                            unresolved |=
                                value <= 0.0 || s.values.get(key).is_some_and(|&cpu| value < cpu);
                        }
                        Some((s.round, value))
                    })
                    .collect();
                if !values.is_empty() {
                    slots.insert(client.slot.clone(), stats::summarize_rounds(&values));
                }
            }
            if slots.is_empty() {
                continue;
            }
            let mut aa = None;
            let mut noise: Option<f64> = None;
            let mut aa_paired = None;
            let mut paired_noise: Option<f64> = None;
            for client in clients {
                let Some(base) = &client.aa_of else { continue };
                if let (Some(a), Some(b)) = (slots.get(base), slots.get(&client.slot)) {
                    if unresolved {
                        continue;
                    }
                    let d = stats::difference(&a.values, &b.values);
                    let n = stats::noise(&d);
                    if noise.is_none_or(|old| n > old) {
                        noise = Some(n);
                        aa = Some(d);
                    }
                    let pairs = a.pairs(b);
                    if pairs.len() >= stats::MIN_SAMPLES {
                        let d = stats::paired_difference(&pairs);
                        let n = stats::noise(&d);
                        if paired_noise.is_none_or(|old| n > old) {
                            paired_noise = Some(n);
                            aa_paired = Some(d);
                        }
                    }
                }
            }
            let lower_bounds = if spec.key == "packets_per_s" {
                samples
                    .iter()
                    .filter(|s| {
                        s.scenario == scenario.id
                            && s.ok
                            && !excluded.contains(&s.round)
                            && s.udp_trial.as_ref().is_some_and(|trial| trial.lower_bound)
                    })
                    .map(|s| s.slot.clone())
                    .collect()
            } else {
                BTreeSet::new()
            };
            let mut metric = MetricResult {
                scenario: scenario.id.clone(),
                scenario_label: scenario.label.clone(),
                metric: spec.key.into(),
                label: format!("{} {}", spec.label, spec.unit),
                unit: spec.unit.into(),
                better: spec.better,
                slots,
                lower_bounds,
                unresolved,
                aa,
                noise,
                aa_paired,
                paired_noise,
                verdicts: BTreeMap::new(),
            };
            if !(unresolved || tun && spec.key.starts_with("cpu_ms_"))
                && let Some(subject) = subject_of(clients)
            {
                for other in clients
                    .iter()
                    .filter(|c| c.aa_of.is_none() && c.slot != subject.slot)
                {
                    if !metric.lower_bounds.contains(&other.slot)
                        && !metric.lower_bounds.contains(&subject.slot)
                        && let (Some(a), Some(b)) = (
                            metric.slots.get(&other.slot),
                            metric.slots.get(&subject.slot),
                        )
                    {
                        let d = metric.judge(a, b);
                        metric
                            .verdicts
                            .insert(format!("{} vs {}", subject.slot, other.slot), d);
                    }
                }
            }
            out.push(metric);
        }
    }
    out
}

/// Formats a value with about three significant digits.
pub fn number(value: f64) -> String {
    if !value.is_finite() {
        return "-".into();
    }
    let magnitude = value.abs();
    if magnitude >= 100.0 {
        format!("{value:.0}")
    } else if magnitude >= 10.0 {
        format!("{value:.1}")
    } else {
        format!("{value:.2}")
    }
}

fn rate_number(value: f64, lower_bound: bool) -> String {
    let number = number(value);
    if lower_bound {
        format!("{number}*")
    } else {
        number
    }
}

fn verdict_cell(d: &Decision) -> String {
    let pct = d.point * 100.0;
    // Marks a verdict where the paired and the unpaired comparison differed.
    let mark = if d.paired.is_some() && d.decided_by != DecidedBy::Both {
        "*"
    } else {
        ""
    };
    match d.verdict {
        Verdict::Better | Verdict::Worse => format!("{} {pct:+.1}%{mark}", d.verdict.label()),
        Verdict::WithinNoise => format!("~ {pct:+.1}%{mark}"),
        Verdict::Insufficient => format!("n/a{mark}"),
    }
}

/// The slot the summary judges against the others, from the client list.
fn subject_of(clients: &[ClientInfo]) -> Option<&ClientInfo> {
    let primary: Vec<_> = clients.iter().filter(|c| c.aa_of.is_none()).collect();
    primary
        .iter()
        .find(|c| c.kind == "rivulet")
        .or(primary.first())
        .copied()
}

fn short(sha: &str) -> &str {
    &sha[..sha.len().min(12)]
}

/// The slot whose results the summary judges against the others: Rivulet if
/// it ran, otherwise the first client.
fn subject(results: &Results) -> Option<&ClientInfo> {
    subject_of(&results.clients)
}

pub const LINK_KEY: &str = "link";
pub const SHAPE_KEY: &str = "shape";

fn link_label(fingerprint: &Fingerprint) -> &str {
    fingerprint
        .strict
        .get(LINK_KEY)
        .map_or("lan", String::as_str)
}

/// The terminal summary of a run: a few dozen lines.
pub fn summary(results: &Results, dir: &str) -> String {
    let mut s = String::new();
    let fp = &results.fingerprint.strict;
    let get = |k: &str| fp.get(k).map_or("unknown", String::as_str);
    let _ = writeln!(
        s,
        "rivulet-ruler {} | profile {} | {} rounds | {} | {:.0} s",
        results.tool.version,
        results.profile.name,
        results.profile.rounds,
        results.started_at,
        results.duration_s
    );
    let _ = writeln!(
        s,
        "env: {} | {} | {} | {} CPUs | pinning {} | power {} | ruler {}",
        get("machine"),
        get("os_version"),
        get("kernel"),
        get("logical_cpus"),
        get("pinning"),
        get("power_source"),
        get("ruler_build"),
    );
    if matches!(
        results.profile.suite.link(),
        crate::profile::Link::Loopback | crate::profile::Link::Tun
    ) {
        let _ = writeln!(
            s,
            "client-to-server link: {}",
            link_label(&results.fingerprint)
        );
    }
    if let Some(version) = fp.get("tsubasa_version") {
        let _ = writeln!(s, "Tsubasa server: {version}");
    }
    match &results.guard {
        Some(guard) => s.push_str(&guard.summary("rounds")),
        None => {
            if let Some(load) = results.fingerprint.info.get("load_average") {
                let _ = writeln!(s, "load average at start: {load}");
            }
        }
    }
    let _ = writeln!(s, "clients:");
    for c in &results.clients {
        let extra = c
            .program
            .build
            .get("git")
            .map(|g| format!(" (git {g})"))
            .unwrap_or_default();
        let aa = c
            .aa_of
            .as_ref()
            .map(|b| format!(" [A/A copy of {b}]"))
            .unwrap_or_default();
        let _ = writeln!(
            s,
            "  {:<12} {}{}  sha256 {}{}",
            c.slot,
            c.program.version,
            extra,
            short(&c.program.sha256),
            aa
        );
    }
    let unaligned: Vec<String> = results
        .clients
        .iter()
        .flat_map(|c| {
            c.params.iter().filter(|p| !p.aligned).map(move |p| {
                format!(
                    "{} {}={} (asked {})",
                    c.slot, p.name, p.effective, p.requested
                )
            })
        })
        .collect();
    if unaligned.is_empty() {
        let _ = writeln!(
            s,
            "alignment: all key parameters aligned (log level {}, TCP_NODELAY both sides, default worker threads)",
            crate::adapter::LOG_LEVEL
        );
    } else {
        let _ = writeln!(s, "NOT ALIGNED: {}", unaligned.join("; "));
    }
    for (route, slots) in &results.udp_paths {
        let carriers: BTreeSet<_> = slots
            .values()
            .copied()
            .filter(|p| *p != UdpPath::Unsupported)
            .collect();
        if carriers.len() > 1 {
            let labels: Vec<_> = slots
                .iter()
                .map(|(slot, p)| format!("{slot} {}", p.label()))
                .collect();
            let _ = writeln!(
                s,
                "NOT ALIGNED: {route} UDP carriers ({})",
                labels.join(", ")
            );
        }
        for (slot, path) in slots {
            if *path == UdpPath::Unsupported {
                let _ = writeln!(s, "{route} UDP {slot}: {}", path.label());
            }
        }
    }
    if results.metrics.iter().any(|m| !m.lower_bounds.is_empty()) {
        let _ = writeln!(
            s,
            "UDP rates marked * include a round limited by the driver, target queue or search ceiling"
        );
    }
    if results.profile.suite == crate::profile::Suite::Vless {
        let _ = writeln!(
            s,
            "payload: inner TLS 1.3 on all routes for Vision direct copy; its driver and target CPU is outside the client metrics, but its cost limits throughput"
        );
    }
    if results
        .fingerprint
        .strict
        .get("os")
        .is_some_and(|os| os == "macos")
    {
        let _ = writeln!(s, "ephemeral TCP port wait: {:.1} s", results.port_wait_s);
    }
    if results.voided.is_empty() {
        let _ = writeln!(s, "voided samples: 0 (all bytes verified)");
    } else {
        let corrupt = results
            .voided
            .iter()
            .filter(|s| s.integrity_failure)
            .count();
        let _ = writeln!(
            s,
            "VOIDED SAMPLES: {} ({} data integrity, {} operational failures)",
            results.voided.len(),
            corrupt,
            results.voided.len() - corrupt,
        );
        for v in results.voided.iter().take(5) {
            let _ = writeln!(
                s,
                "  round {} {} {}: {}",
                v.round,
                v.slot,
                v.scenario,
                v.error.as_deref().unwrap_or("?")
            );
        }
    }
    let primary: Vec<&ClientInfo> = results
        .clients
        .iter()
        .filter(|c| c.aa_of.is_none())
        .collect();
    let subject = subject(results);
    let others: Vec<&ClientInfo> = primary
        .iter()
        .copied()
        .filter(|c| Some(c.slot.as_str()) != subject.map(|s| s.slot.as_str()))
        .collect();
    let _ = writeln!(s);
    let mut header = format!("{:<12} {:<16}", "scenario", "metric");
    for c in &primary {
        let _ = write!(header, " {:>10}", c.slot);
    }
    if let Some(subject) = subject {
        for o in &others {
            let _ = write!(header, " {:>22}", format!("{} vs {}", subject.slot, o.slot));
        }
    }
    let _ = write!(header, " {:>7}", "noise");
    let _ = writeln!(s, "{header}");
    for m in &results.metrics {
        let mut row = format!("{:<12} {:<16}", m.scenario_label, m.label);
        for c in &primary {
            let v = m.slots.get(&c.slot).map_or(f64::NAN, |x| x.median);
            let value = rate_number(v, m.lower_bounds.contains(&c.slot));
            let _ = write!(row, " {value:>10}");
        }
        if let Some(subject) = subject {
            for o in &others {
                let key = format!("{} vs {}", subject.slot, o.slot);
                let cell = match (
                    m.verdicts.get(&key),
                    m.slots.get(&o.slot),
                    m.slots.get(&subject.slot),
                ) {
                    _ if m.lower_bounds.contains(&o.slot)
                        || m.lower_bounds.contains(&subject.slot) =>
                    {
                        "lower bound".into()
                    }
                    _ if m.metric.starts_with("cpu_ms_")
                        && results.fingerprint.strict.contains_key(TUN_CPU_KEY) =>
                    {
                        "-".into()
                    }
                    (_, Some(_), Some(_)) if m.invalid_host_cpu() => "unresolved".into(),
                    (Some(d), _, _) => verdict_cell(d),
                    // Results written before verdicts were stored.
                    (None, Some(a), Some(b)) => verdict_cell(&m.judge(a, b)),
                    _ => "-".into(),
                };
                let _ = write!(row, " {cell:>22}");
            }
        }
        let noise = m
            .paired_noise
            .or(m.noise)
            .map_or("-".into(), |n| format!("{:.1}%", n * 100.0));
        let _ = write!(row, " {noise:>7}");
        let _ = writeln!(s, "{row}");
    }
    let _ = writeln!(s);
    let _ = writeln!(
        s,
        "medians over rounds; a verdict needs both the per-round ratios (rounds alternate the order) and the medians to agree, \"*\" = they did not and the more conservative stands; \"~\" = within noise. noise = paired A/A bound (floor {:.0}%){}",
        stats::NOISE_FLOOR * 100.0,
        if results.clients.iter().any(|c| c.aa_of.is_some()) {
            ""
        } else {
            "; no A/A slot, floor only"
        }
    );
    let _ = writeln!(
        s,
        "full results: {dir}/results.json, raw samples: {dir}/{}",
        results.samples_file
    );
    s
}

/// The outcome of `compare`.
#[derive(Debug)]
pub struct Comparison {
    /// The text to print.
    pub text: String,
    /// Whether the fingerprints differed (only possible with `force`).
    pub forced: bool,
}

/// Compares two runs, `b` against `a`. Refuses differing fingerprints or
/// profiles unless `force`. Simulated link conditions must always match.
pub fn compare(
    a: &Results,
    b: &Results,
    force: bool,
    include_aa: bool,
) -> Result<Comparison, String> {
    if a.fingerprint.strict.get(SHAPE_KEY) != b.fingerprint.strict.get(SHAPE_KEY) {
        return Err("refusing to compare: resource shapes differ".into());
    }
    let (a_link, b_link) = (link_label(&a.fingerprint), link_label(&b.fingerprint));
    if a_link != b_link {
        return Err(format!(
            "refusing to compare: client-to-server links differ ({a_link} -> {b_link})"
        ));
    }
    if a.fingerprint.strict.get(TUN_CPU_KEY) != b.fingerprint.strict.get(TUN_CPU_KEY) {
        return Err("refusing to compare: TUN CPU accounting differs".into());
    }
    let mut problems: Vec<String> = a
        .fingerprint
        .differences(&b.fingerprint)
        .into_iter()
        .map(|(k, x, y)| format!("{k}: {x} -> {y}"))
        .collect();
    if a.profile != b.profile {
        problems.push(format!(
            "profile parameters differ ({} rounds {} scale {} vs {} rounds {} scale {})",
            a.profile.name,
            a.profile.rounds,
            a.profile.scale,
            b.profile.name,
            b.profile.rounds,
            b.profile.scale
        ));
    }
    if a.schema_version != b.schema_version {
        problems.push(format!(
            "schema {} -> {}",
            a.schema_version, b.schema_version
        ));
    }
    if !problems.is_empty() && !force {
        return Err(format!(
            "refusing to compare: the environment fingerprints differ\n  {}\n(pass --force to compare anyway)",
            problems.join("\n  ")
        ));
    }
    let mut s = String::new();
    if !problems.is_empty() {
        let _ = writeln!(s, "FORCED COMPARISON, fingerprints differ:");
        for p in &problems {
            let _ = writeln!(s, "  {p}");
        }
    }
    let _ = writeln!(
        s,
        "A = {} ({}), B = {} ({}); change is B against A",
        a.started_at, a.profile.name, b.started_at, b.profile.name
    );
    let slots: Vec<&ClientInfo> = a
        .clients
        .iter()
        .filter(|c| include_aa || c.aa_of.is_none())
        .filter(|c| b.clients.iter().any(|d| d.slot == c.slot))
        .collect();
    if slots.is_empty() {
        return Err("the two results have no client in common".into());
    }
    for ca in slots {
        let cb = b
            .clients
            .iter()
            .find(|c| c.slot == ca.slot)
            .expect("filtered");
        let _ = writeln!(s);
        if ca.program.sha256 == cb.program.sha256 {
            let _ = writeln!(
                s,
                "{}: same executable ({})",
                ca.slot,
                short(&ca.program.sha256)
            );
        } else {
            let _ = writeln!(
                s,
                "{}: {} {} -> {} {}",
                ca.slot,
                ca.program.version,
                short(&ca.program.sha256),
                cb.program.version,
                short(&cb.program.sha256)
            );
        }
        for (route, paths) in &a.udp_paths {
            if let (Some(old), Some(new)) = (
                paths.get(&ca.slot),
                b.udp_paths.get(route).and_then(|paths| paths.get(&ca.slot)),
            ) && old != new
            {
                let _ = writeln!(
                    s,
                    "NOT ALIGNED: {route} UDP: {} -> {}",
                    old.label(),
                    new.label()
                );
            }
        }
        let _ = writeln!(
            s,
            "  {:<12} {:<16} {:>10} {:>10} {:>9}  verdict",
            "scenario", "metric", "A", "B", "change"
        );
        for ma in &a.metrics {
            let Some(mb) = b
                .metrics
                .iter()
                .find(|m| m.scenario == ma.scenario && m.metric == ma.metric)
            else {
                continue;
            };
            let (Some(sa), Some(sb)) = (ma.slots.get(&ca.slot), mb.slots.get(&ca.slot)) else {
                continue;
            };
            let threshold = ma
                .noise
                .into_iter()
                .chain(mb.noise)
                .fold(stats::NOISE_FLOOR, f64::max);
            let diagnostic =
                ma.metric.starts_with("cpu_ms_") && a.fingerprint.strict.contains_key(TUN_CPU_KEY);
            let unresolved = ma.invalid_host_cpu() || mb.invalid_host_cpu();
            let limited_a = ma.lower_bounds.contains(&ca.slot);
            let limited_b = mb.lower_bounds.contains(&ca.slot);
            let (change, verdict) = if diagnostic {
                ("-".into(), "diagnostic")
            } else if unresolved {
                ("-".into(), "unresolved")
            } else {
                let j = stats::judge(&sa.values, &sb.values, ma.better, threshold);
                (
                    format!("{:+.1}%", j.difference.point * 100.0),
                    if limited_a || limited_b {
                        "lower bound"
                    } else {
                        j.verdict.label()
                    },
                )
            };
            let _ = writeln!(
                s,
                "  {:<12} {:<16} {:>10} {:>10} {:>9}  {}",
                ma.scenario_label,
                ma.label,
                rate_number(sa.median, limited_a),
                rate_number(sb.median, limited_b),
                change,
                verdict
            );
        }
    }
    let measured = a
        .metrics
        .iter()
        .chain(&b.metrics)
        .any(|m| m.noise.is_some());
    let _ = writeln!(
        s,
        "\nthreshold per metric = max(A/A noise of either run, {:.0}%){}",
        stats::NOISE_FLOOR * 100.0,
        if measured {
            ""
        } else {
            "; neither run had an A/A slot, so only the floor applies"
        }
    );
    Ok(Comparison {
        text: s,
        forced: !problems.is_empty(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::Suite;

    #[test]
    fn impossible_host_cpu_keeps_readings_but_voids_only_the_cpu_decision() {
        let profile =
            Profile::resolve("quick", Suite::Tun, Some(3), 1.0, &["setup".into()]).unwrap();
        let clients = ["rivulet", "rivulet.aa", "sing-box"].map(|slot| ClientInfo {
            slot: slot.into(),
            kind: slot.trim_end_matches(".aa").into(),
            aa_of: slot.strip_suffix(".aa").map(String::from),
            program: Program {
                path: String::new(),
                version: String::new(),
                sha256: String::new(),
                build: BTreeMap::new(),
            },
            params: Vec::new(),
            cpus: None,
            threads: None,
        });
        let mut samples = Vec::new();
        for round in 1..=3 {
            for client in &clients {
                let host = if round == 1 && client.aa_of.is_some() {
                    0.082
                } else {
                    0.314
                };
                samples.push(Sample {
                    round,
                    slot: client.slot.clone(),
                    scenario: profile.scenarios[0].id.clone(),
                    ok: true,
                    error: None,
                    integrity_failure: false,
                    values: BTreeMap::from([
                        ("host_cpu_ms_per_connection".into(), host),
                        ("cpu_ms_per_connection".into(), 0.216),
                        ("p50_us".into(), 200.0),
                    ]),
                    cpu: None,
                    host_cpu: None,
                    elapsed_s: None,
                    bytes: None,
                    udp_trial: None,
                });
            }
        }
        let all = aggregate(&profile, &clients, &samples, &BTreeSet::new());
        let host = all
            .iter()
            .find(|m| m.metric.starts_with("host_cpu_"))
            .unwrap();
        assert!(host.invalid_host_cpu());
        assert_eq!(host.slots["rivulet.aa"].values[0], 0.082);
        assert!(host.aa.is_none() && host.verdicts.is_empty());
        assert!(
            !all.iter()
                .find(|m| m.metric == "p50_us")
                .unwrap()
                .verdicts
                .is_empty()
        );

        let clean = aggregate(&profile, &clients, &samples, &BTreeSet::from([1]));
        let host = clean
            .iter()
            .find(|m| m.metric.starts_with("host_cpu_"))
            .unwrap();
        assert!(!host.invalid_host_cpu());
        assert!(host.aa.is_some() && !host.verdicts.is_empty());
    }
}
