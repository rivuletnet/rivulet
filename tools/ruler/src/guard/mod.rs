//! Keeping measurements to themselves: every command that produces numbers
//! takes the machine-wide lock, waits until the machine is quiet, watches the
//! background while it measures and judges each round (or repetition) by it,
//! and cleans up after itself even when stopped.

pub mod cleanup;
pub mod host;
pub mod load;
pub mod lock;
pub mod monitor;

pub use cleanup::{mark, stopping, temp_prefix};

use serde::{Deserialize, Serialize};
use std::{
    fmt::Write as _,
    time::{Duration, Instant},
};

/// Fewest undisturbed rounds a run keeps before it is void.
const MIN_KEPT: usize = crate::stats::MIN_SAMPLES;
/// How often the quiet check reads the machine while waiting.
const RECHECK: Duration = Duration::from_secs(3);
/// Length of one quiet check's CPU reading.
const READ_FOR: Duration = Duration::from_secs(2);
/// How often a waiting run says why.
const REPORT_EVERY: Duration = Duration::from_secs(60);

/// One environment check, by the name `--relax` takes.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Check {
    /// One-minute load average.
    Load,
    /// CPU used by other processes (before and during the measurement).
    Cpu,
    /// CPU stolen by the host (virtual machines).
    Steal,
    /// Available memory.
    Memory,
    /// Thermal throttling (macOS).
    Thermal,
    /// Mains power and low power mode.
    Power,
}

impl Check {
    const ALL: [Check; 6] = [
        Check::Load,
        Check::Cpu,
        Check::Steal,
        Check::Memory,
        Check::Thermal,
        Check::Power,
    ];

    /// The name `--relax` takes.
    pub fn name(self) -> &'static str {
        match self {
            Check::Load => "load",
            Check::Cpu => "cpu",
            Check::Steal => "steal",
            Check::Memory => "memory",
            Check::Thermal => "thermal",
            Check::Power => "power",
        }
    }

    /// Parses `--relax` (`all` relaxes every check).
    pub fn parse_list(names: &[String]) -> Result<Vec<Check>, String> {
        let mut out = Vec::new();
        for name in names.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
            if name == "all" {
                out.extend(Check::ALL);
                continue;
            }
            let check = Check::ALL
                .into_iter()
                .find(|c| c.name() == name)
                .ok_or_else(|| {
                    format!(
                        "unknown check {name:?} for --relax; known: all, {}",
                        Check::ALL.map(Check::name).join(", ")
                    )
                })?;
            out.push(check);
        }
        out.sort();
        out.dedup();
        Ok(out)
    }
}

/// What a command measures, which sets how quiet the machine must be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// CPU time, throughput, latency, memory (`run`): sensitive to any load.
    Performance,
    /// Recovery in seconds (`resilience`, `soak`): only heavy load matters.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Reliability,
}

/// When the machine counts as quiet.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Thresholds {
    /// Highest one-minute load average per CPU (at least 1 in all).
    pub load_per_cpu: f64,
    /// Highest share of all CPUs other processes may use.
    pub background: f64,
    /// Highest share of CPU time the host may steal.
    pub steal: f64,
    /// Lowest share of memory that must be available (Linux; macOS needs a
    /// `normal` memory pressure level instead).
    pub memory: f64,
}

impl Thresholds {
    /// The defaults for `kind`.
    pub fn of(kind: Kind) -> Self {
        match kind {
            Kind::Performance => Self {
                load_per_cpu: 0.25,
                background: 0.10,
                steal: 0.05,
                memory: 0.20,
            },
            Kind::Reliability => Self {
                load_per_cpu: 1.0,
                background: 0.50,
                steal: 0.20,
                memory: 0.10,
            },
        }
    }
}

/// The readings of one quiet check.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Readings {
    /// CPUs.
    pub cpus: usize,
    /// One-minute load average.
    pub load: Option<f64>,
    /// Share of all CPUs other processes used over two seconds.
    pub background: Option<f64>,
    /// Share stolen by the host, where reported.
    pub steal: Option<f64>,
    /// The busiest other processes: name and CPUs used.
    pub busiest: Vec<(String, f64)>,
    /// Share of memory available (Linux).
    pub memory: Option<f64>,
    /// The memory pressure level (macOS).
    #[serde(default)]
    pub memory_pressure: Option<String>,
    /// Whether the CPUs are throttled for heat, where reported.
    pub throttled: Option<bool>,
    /// The thermal state in the system's words.
    pub thermal: Option<String>,
    /// Whether the power state is fine for measuring, where reported.
    pub power_ok: Option<bool>,
    /// The power state.
    pub power: Option<String>,
}

fn pct(share: f64) -> String {
    format!("{:.0}%", share * 100.0)
}

fn busiest(list: &[(String, f64)]) -> String {
    if list.is_empty() {
        return String::new();
    }
    let names: Vec<String> = list
        .iter()
        .map(|(n, cpus)| format!("{n} {cpus:.1}"))
        .collect();
    format!(" (busiest: {})", names.join(", "))
}

/// Reads everything the quiet check looks at (takes about two seconds).
pub fn read() -> Readings {
    let cpu = load::snapshot().ok().and_then(|a| {
        std::thread::sleep(READ_FOR);
        load::snapshot().ok().map(|b| load::interval(&a, &b))
    });
    let thermal = load::thermal();
    let power = load::power();
    Readings {
        cpus: load::cpus(),
        load: load::load_average(),
        background: cpu.as_ref().map(|c| c.background),
        steal: cpu.as_ref().and_then(|c| c.steal),
        busiest: cpu.map(|c| c.busiest).unwrap_or_default(),
        memory: load::memory_available(),
        memory_pressure: load::memory_pressure(),
        throttled: thermal.as_ref().map(|t| t.0),
        thermal: thermal.map(|t| t.1),
        power_ok: power.as_ref().map(|p| p.0),
        power: power.map(|p| p.1),
    }
}

/// What is not quiet about `r`, by check.
pub fn problems(r: &Readings, t: &Thresholds) -> Vec<(Check, String)> {
    let mut out = Vec::new();
    let load_max = (t.load_per_cpu * r.cpus as f64).max(1.0);
    if let Some(l) = r.load
        && l > load_max
    {
        out.push((Check::Load, format!("load average {l:.2} > {load_max:.2}")));
    }
    if let Some(b) = r.background
        && b > t.background
    {
        out.push((
            Check::Cpu,
            format!(
                "other processes use {} of the CPUs > {}{}",
                pct(b),
                pct(t.background),
                busiest(&r.busiest)
            ),
        ));
    }
    if let Some(s) = r.steal
        && s > t.steal
    {
        out.push((
            Check::Steal,
            format!(
                "the host steals {} of the CPU time > {}",
                pct(s),
                pct(t.steal)
            ),
        ));
    }
    if let Some(m) = r.memory
        && m < t.memory
    {
        out.push((
            Check::Memory,
            format!("{} of the memory available < {}", pct(m), pct(t.memory)),
        ));
    }
    if let Some(level) = &r.memory_pressure
        && level != "normal"
    {
        out.push((
            Check::Memory,
            format!("memory pressure is {level}, not normal"),
        ));
    }
    if r.throttled == Some(true) {
        out.push((
            Check::Thermal,
            format!(
                "throttled for heat: {}",
                r.thermal.as_deref().unwrap_or("?")
            ),
        ));
    }
    if r.power_ok == Some(false) {
        out.push((
            Check::Power,
            format!(
                "power: {} (needs mains power, low power mode off)",
                r.power.as_deref().unwrap_or("?")
            ),
        ));
    }
    out
}

/// Options shared by every measuring command.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Checks that do not hold the run back (still read and recorded).
    pub relax: Vec<Check>,
    /// Longest wait for a quiet machine.
    pub quiet_timeout: Duration,
}

/// The quiet check as it went.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct QuietRecord {
    /// Seconds waited until the machine was quiet.
    pub waited_s: f64,
    /// What held it back at first, if anything.
    pub at_first: Vec<String>,
    /// The readings it passed with.
    pub readings: Readings,
}

/// One judged window: a round of `run`, a repetition of `resilience`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct WindowRecord {
    /// For example `round 3`.
    pub label: String,
    /// One-second readings inside.
    pub n: usize,
    /// Mean share of all CPUs other processes used.
    pub background: f64,
    /// Largest one-second share.
    pub background_max: f64,
    /// Mean share stolen by the host, where reported.
    pub steal: Option<f64>,
    /// Why it counts as disturbed, if it does.
    pub disturbed: Option<String>,
}

/// Everything the guard did, as written to the results.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct GuardRecord {
    /// The lock file.
    pub lock: String,
    /// Seconds waited for the lock.
    pub lock_waited_s: f64,
    /// Who held it when the run started waiting.
    pub lock_waited_for: Option<String>,
    /// What the quiet check required.
    pub thresholds: Option<Thresholds>,
    /// Checks relaxed with `--relax`.
    pub relaxed: Vec<Check>,
    /// The quiet check.
    pub quiet: QuietRecord,
    /// Every judged window.
    pub windows: Vec<WindowRecord>,
    /// Labels of the windows left out of the statistics.
    pub excluded: Vec<String>,
    /// Why the whole run is void, if it is.
    pub void: Option<String>,
}

impl GuardRecord {
    /// A few lines for the summary.
    pub fn summary(&self, unit: &str) -> String {
        let mut s = String::new();
        let lock = if self.lock_waited_s >= 1.0 {
            format!(
                "waited {:.0} s for the lock ({})",
                self.lock_waited_s,
                self.lock_waited_for.as_deref().unwrap_or("?")
            )
        } else {
            "lock free".into()
        };
        let q = &self.quiet.readings;
        let reading = |v: Option<f64>, f: fn(f64) -> String| v.map_or("-".into(), f);
        let _ = writeln!(
            s,
            "guard: {lock}; quiet after {:.0} s (load {}, other CPU {}, steal {}, {})",
            self.quiet.waited_s,
            reading(q.load, |l| format!("{l:.2}")),
            reading(q.background, pct),
            reading(q.steal, pct),
            match (&q.memory_pressure, q.memory) {
                (Some(level), _) => format!("memory pressure {level}"),
                (None, m) => format!("memory free {}", reading(m, pct)),
            },
        );
        if !self.relaxed.is_empty() {
            let _ = writeln!(
                s,
                "RELAXED checks: {}",
                self.relaxed
                    .iter()
                    .map(|c| c.name())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        let worst = self
            .windows
            .iter()
            .map(|w| w.background)
            .fold(0.0, f64::max);
        if self.excluded.is_empty() {
            let _ = writeln!(
                s,
                "background during {unit}: at most {} of the CPUs on average; none disturbed",
                pct(worst)
            );
        } else {
            let _ = writeln!(
                s,
                "DISTURBED {unit} left out ({} of {}): {}",
                self.excluded.len(),
                self.windows.len(),
                self.windows
                    .iter()
                    .filter_map(|w| w
                        .disturbed
                        .as_ref()
                        .map(|why| format!("{}: {why}", w.label)))
                    .take(4)
                    .collect::<Vec<_>>()
                    .join("; ")
            );
        }
        if let Some(why) = &self.void {
            let _ = writeln!(s, "VOID: {why}; the numbers below are not to be used");
        }
        s
    }
}

/// Whether `excluded` of `total` windows are too many to keep the run.
pub fn too_many(excluded: usize, total: usize, unit: &str) -> Option<String> {
    if excluded == 0 {
        return None;
    }
    let kept = total - excluded;
    (excluded * 3 > total || (total >= MIN_KEPT && kept < MIN_KEPT))
        .then(|| format!("{excluded} of {total} {unit} were disturbed"))
}

/// The guard of one measuring command; releases the lock when dropped.
#[derive(Debug)]
pub struct Guard {
    _lock: lock::Lock,
    thresholds: Thresholds,
    options: Options,
    monitor: Option<monitor::Monitor>,
    record: GuardRecord,
}

impl Guard {
    /// Watches for signals, takes the lock for `what` and removes what
    /// gone runs left behind.
    pub fn acquire(what: &str, kind: Kind, options: Options) -> Result<Self, String> {
        cleanup::install_signal_handler();
        let lock = lock::acquire(what)?;
        if let Some(text) = cleanup::leftovers().describe() {
            eprintln!("{text}");
        }
        let thresholds = Thresholds::of(kind);
        let record = GuardRecord {
            lock: lock.path.display().to_string(),
            lock_waited_s: lock.waited.as_secs_f64(),
            lock_waited_for: lock.waited_for.clone(),
            thresholds: Some(thresholds.clone()),
            relaxed: options.relax.clone(),
            ..GuardRecord::default()
        };
        Ok(Self {
            _lock: lock,
            thresholds,
            options,
            monitor: None,
            record,
        })
    }

    fn relaxed(&self, check: Check) -> bool {
        self.options.relax.contains(&check)
    }

    /// Waits until the machine is quiet (relaxed checks do not count), then
    /// starts watching the background.
    pub fn wait_quiet(&mut self) -> Result<(), String> {
        let began = Instant::now();
        let mut reported: Option<Instant> = None;
        loop {
            if stopping() {
                return Err("stopped by a signal".into());
            }
            let readings = read();
            let blocking: Vec<String> = problems(&readings, &self.thresholds)
                .into_iter()
                .filter(|(c, _)| !self.relaxed(*c))
                .map(|(_, why)| why)
                .collect();
            if blocking.is_empty() {
                self.record.quiet.waited_s = began.elapsed().as_secs_f64();
                self.record.quiet.readings = readings;
                self.monitor = Some(monitor::Monitor::start());
                return Ok(());
            }
            if self.record.quiet.at_first.is_empty() {
                self.record.quiet.at_first = blocking.clone();
            }
            if began.elapsed() >= self.options.quiet_timeout {
                return Err(format!(
                    "the machine did not become quiet within {:.0} s: {}. \
                     Wait for it, or pass --relax <check> (recorded in the results)",
                    self.options.quiet_timeout.as_secs_f64(),
                    blocking.join("; ")
                ));
            }
            if reported.is_none_or(|at| at.elapsed() >= REPORT_EVERY) {
                eprintln!(
                    "waiting for a quiet machine ({:.0} s so far): {}",
                    began.elapsed().as_secs_f64(),
                    blocking.join("; ")
                );
                reported = Some(Instant::now());
            }
            std::thread::sleep(RECHECK);
        }
    }

    /// The background during `from..to`, without judging it.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn background(&self, from: Instant, to: Instant) -> monitor::WindowStats {
        self.monitor
            .as_ref()
            .map(|m| m.window(from, to))
            .unwrap_or_default()
    }

    /// Judges the window `from..to` named `label`; returns why it counts as
    /// disturbed, if it does.
    pub fn judge(&mut self, label: &str, from: Instant, to: Instant) -> Option<String> {
        let w = self
            .monitor
            .as_ref()
            .map(|m| m.window(from, to))
            .unwrap_or_default();
        let mut why = Vec::new();
        if w.n > 0 && !self.relaxed(Check::Cpu) && w.mean > self.thresholds.background {
            why.push(format!(
                "other processes used {} of the CPUs{}",
                pct(w.mean),
                busiest(&w.busiest)
            ));
        }
        if let Some(steal) = w.steal
            && !self.relaxed(Check::Steal)
            && steal > self.thresholds.steal
        {
            why.push(format!("the host stole {}", pct(steal)));
        }
        let disturbed = (!why.is_empty()).then(|| why.join(", "));
        self.record.windows.push(WindowRecord {
            label: label.into(),
            n: w.n,
            background: w.mean,
            background_max: w.max,
            steal: w.steal,
            disturbed: disturbed.clone(),
        });
        if disturbed.is_some() {
            self.record.excluded.push(label.into());
        }
        disturbed
    }

    /// The record, with the verdict on the whole run for `total` windows of
    /// `unit` (for example `rounds`).
    pub fn finish(&mut self, total: usize, unit: &str) -> GuardRecord {
        self.monitor = None;
        self.record.void = too_many(self.record.excluded.len(), total, unit);
        self.record.clone()
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        // Every program it lists has been stopped by now.
        cleanup::forget_programs();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quiet(cpus: usize) -> Readings {
        Readings {
            cpus,
            load: Some(0.3),
            background: Some(0.02),
            steal: Some(0.0),
            busiest: Vec::new(),
            memory: Some(0.6),
            memory_pressure: None,
            throttled: Some(false),
            thermal: None,
            power_ok: Some(true),
            power: Some("AC Power".into()),
        }
    }

    #[test]
    fn quiet_and_busy_machines() {
        let t = Thresholds::of(Kind::Performance);
        assert!(problems(&quiet(8), &t).is_empty());
        let mut busy = quiet(8);
        busy.load = Some(5.0);
        busy.background = Some(0.45);
        busy.busiest = vec![("rustc".into(), 3.2)];
        busy.memory = Some(0.05);
        busy.power_ok = Some(false);
        let found: Vec<Check> = problems(&busy, &t).into_iter().map(|p| p.0).collect();
        assert_eq!(
            found,
            [Check::Load, Check::Cpu, Check::Memory, Check::Power]
        );
        let text = problems(&busy, &t)[1].1.clone();
        assert!(text.contains("45%") && text.contains("rustc 3.2"), "{text}");
        // macOS: the pressure level, not a free share.
        let mut mac = quiet(8);
        mac.memory = None;
        mac.memory_pressure = Some("normal".into());
        assert!(problems(&mac, &t).is_empty());
        mac.memory_pressure = Some("warn".into());
        let found = problems(&mac, &t);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, Check::Memory);
        assert!(
            found[0].1.contains("memory pressure is warn"),
            "{}",
            found[0].1
        );
        // A reliability run tolerates what a performance run does not.
        let mut some = quiet(8);
        some.background = Some(0.3);
        some.load = Some(3.0);
        assert!(problems(&some, &Thresholds::of(Kind::Reliability)).is_empty());
        assert_eq!(problems(&some, &t).len(), 2);
        // A one-CPU machine may still have a load of 1.
        let mut one = quiet(1);
        one.load = Some(0.9);
        assert!(problems(&one, &t).is_empty());
    }

    #[test]
    fn relax_lists_parse() {
        assert_eq!(
            Check::parse_list(&["cpu".into(), "load".into(), "cpu".into()]).unwrap(),
            [Check::Load, Check::Cpu]
        );
        assert_eq!(Check::parse_list(&["all".into()]).unwrap().len(), 6);
        assert!(Check::parse_list(&["noise".into()]).is_err());
        assert!(Check::parse_list(&[]).unwrap().is_empty());
    }

    #[test]
    fn too_many_disturbed_windows_void_the_run() {
        assert_eq!(too_many(0, 10, "rounds"), None);
        assert_eq!(too_many(3, 10, "rounds"), None);
        assert!(too_many(4, 10, "rounds").is_some());
        // Three rounds: one disturbed leaves two, too few for a verdict.
        assert!(too_many(1, 3, "rounds").is_some());
        assert_eq!(too_many(1, 5, "rounds"), None);
        assert_eq!(
            too_many(2, 5, "rounds").unwrap(),
            "2 of 5 rounds were disturbed"
        );
    }

    #[test]
    fn the_summary_says_what_was_left_out() {
        let mut r = GuardRecord {
            relaxed: vec![Check::Power],
            ..GuardRecord::default()
        };
        r.windows.push(WindowRecord {
            label: "round 2".into(),
            n: 5,
            background: 0.4,
            background_max: 0.7,
            steal: None,
            disturbed: Some("other processes used 40% of the CPUs".into()),
        });
        r.excluded.push("round 2".into());
        r.void = too_many(1, 3, "rounds");
        let text = r.summary("rounds");
        assert!(text.contains("RELAXED checks: power"), "{text}");
        assert!(
            text.contains("DISTURBED rounds left out (1 of 1): round 2"),
            "{text}"
        );
        assert!(text.contains("VOID: 1 of 3 rounds"), "{text}");
    }
}
