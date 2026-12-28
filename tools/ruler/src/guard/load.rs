//! How busy the machine is apart from this run: CPU time of the whole
//! system against the CPU time of this process and everything it started
//! (its process tree), plus load average, memory, temperature and power.
//!
//! The tree's CPU time counts each live process's own time and the time of
//! the children it already reaped, so a client that exits between two
//! readings still counts as ours.

#![cfg_attr(target_os = "macos", allow(unsafe_code))]

use std::{collections::BTreeMap, io};

/// Cumulative CPU time of the whole system, in nanoseconds summed over CPUs.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SystemCpu {
    /// Time some CPU was busy (user, nice, system, interrupts).
    pub busy_ns: u64,
    /// Time a virtual CPU waited for the host (Linux guests).
    pub steal_ns: Option<u64>,
    /// All time, idle included.
    pub total_ns: u64,
}

/// One reading of the system and of this run's process tree.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    /// The system.
    pub system: SystemCpu,
    /// This process and its descendants.
    pub tree_ns: u64,
    /// Other processes: name and cumulative CPU nanoseconds (Linux).
    pub others: Option<BTreeMap<u32, (String, u64)>>,
}

/// What happened between two snapshots.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Interval {
    /// Share of all CPUs used by other processes (0 to 1).
    pub background: f64,
    /// Share of all CPUs stolen by the host, where reported.
    pub steal: Option<f64>,
    /// The busiest other processes: name and CPUs used.
    pub busiest: Vec<(String, f64)>,
}

/// Kernel threads that do this run's work, by a part of their name, so
/// their CPU time counts as the run's and not as a disturbance (Linux): the
/// WireGuard suite's peer is a kernel WireGuard interface, whose crypto runs
/// on `kworker` threads named after it, and whose packets the softirq
/// threads carry.
static OWN_THREADS: std::sync::Mutex<Vec<&'static str>> = std::sync::Mutex::new(Vec::new());

/// Counts kernel threads whose name contains one of `patterns` as this
/// run's from now on.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn count_threads_as_ours(patterns: &[&'static str]) {
    let mut own = OWN_THREADS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for pattern in patterns {
        if !own.contains(pattern) {
            own.push(pattern);
        }
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn own_thread(name: &str) -> bool {
    OWN_THREADS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .any(|p| name.contains(p))
}

/// Number of CPUs the system counts in its totals.
pub fn cpus() -> usize {
    imp::cpus().unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get()))
}

/// Reads only the machine-wide counters, without enumerating processes.
pub fn system_cpu() -> io::Result<SystemCpu> {
    imp::system()
}

/// Reads the system and this run's process tree.
pub fn snapshot() -> io::Result<Snapshot> {
    imp::snapshot(std::process::id())
}

/// What changed from `a` to the later `b`.
pub fn interval(a: &Snapshot, b: &Snapshot) -> Interval {
    let total = b.system.total_ns.saturating_sub(a.system.total_ns);
    if total == 0 {
        return Interval::default();
    }
    let busy = b.system.busy_ns.saturating_sub(a.system.busy_ns);
    let ours = b.tree_ns.saturating_sub(a.tree_ns);
    let share = |ns: u64| (ns as f64 / total as f64).clamp(0.0, 1.0);
    let cpus = cpus() as f64;
    let mut busiest: Vec<(String, f64)> = match (&a.others, &b.others) {
        (Some(before), Some(after)) => after
            .iter()
            .filter_map(|(pid, (name, ns))| {
                let start = before.get(pid).map_or(0, |(_, n)| *n);
                let used = ns.saturating_sub(start);
                (used > 0).then(|| (name.clone(), share(used) * cpus))
            })
            .collect(),
        _ => imp::busiest_now(),
    };
    busiest.sort_by(|x, y| y.1.total_cmp(&x.1));
    busiest.truncate(3);
    Interval {
        background: share(busy.saturating_sub(ours)),
        steal: match (a.system.steal_ns, b.system.steal_ns) {
            (Some(x), Some(y)) => Some(share(y.saturating_sub(x))),
            _ => None,
        },
        busiest,
    }
}

/// Every descendant of `pid` (children, their children, ...).
pub fn descendants(pid: u32) -> Vec<u32> {
    imp::descendants(pid)
}

/// The one-minute load average.
pub fn load_average() -> Option<f64> {
    imp::load_average()
}

/// Share of memory available for new work (0 to 1), where it means
/// something (Linux: `MemAvailable`). macOS keeps memory full of cache and
/// compressed pages, so it reports [`memory_pressure`] instead.
pub fn memory_available() -> Option<f64> {
    imp::memory_available()
}

/// The system's memory pressure level (macOS): `normal`, `warn` or
/// `critical`.
pub fn memory_pressure() -> Option<String> {
    imp::memory_pressure()
}

/// Names `kern.memorystatus_vm_pressure_level` (the dispatch memory
/// pressure flags: 1 normal, 2 warn, 4 critical).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn pressure_name(level: u32) -> String {
    match level {
        1 => "normal".into(),
        2 => "warn".into(),
        4 => "critical".into(),
        other => format!("level {other}"),
    }
}

/// Whether the CPUs are slowed down for heat, and the system's words for it.
pub fn thermal() -> Option<(bool, String)> {
    imp::thermal()
}

/// The power source and whether it is fine for measuring (on mains power,
/// low power mode off).
pub fn power() -> Option<(bool, String)> {
    imp::power()
}

/// Parses `pmset -g therm`: throttled when a speed limit below 100 or a
/// recorded thermal warning shows up.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn parse_therm(text: &str) -> (bool, String) {
    let mut hot = false;
    let mut words = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        for part in line.split(',') {
            if let Some((key, value)) = part.split_once('=') {
                let (key, value) = (key.trim(), value.trim());
                if key.ends_with("Speed_Limit") && value.parse::<u32>().is_ok_and(|v| v < 100) {
                    hot = true;
                }
                words.push(format!("{key}={value}"));
            }
        }
        let lower = line.to_ascii_lowercase();
        if lower.contains("warning level") && !lower.starts_with("note: no") {
            hot = true;
            words.push(line.to_owned());
        }
    }
    let words = if words.is_empty() {
        "no thermal limit".to_owned()
    } else {
        words.join(" ")
    };
    (hot, words)
}

/// Parses `pmset -g batt` (first line) and `pmset -g` (low power mode).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn parse_power(batt: &str, settings: &str) -> (bool, String) {
    let source = batt
        .lines()
        .next()
        .and_then(|l| l.split('\'').nth(1))
        .unwrap_or("unknown")
        .to_owned();
    let low = settings
        .lines()
        .find(|l| l.trim_start().starts_with("lowpowermode"))
        .and_then(|l| l.split_whitespace().nth(1))
        == Some("1");
    let ok = source == "AC Power" && !low;
    let text = if low {
        format!("{source}, low power mode")
    } else {
        source
    };
    (ok, text)
}

#[cfg(target_os = "linux")]
mod imp {
    use super::{Snapshot, SystemCpu};
    use std::{collections::BTreeMap, fs, io};

    fn tick_ns() -> u64 {
        1_000_000_000 / rustix::param::clock_ticks_per_second()
    }

    pub fn cpus() -> Option<usize> {
        let stat = fs::read_to_string("/proc/stat").ok()?;
        let n = stat
            .lines()
            .filter(|l| l.starts_with("cpu") && l.as_bytes().get(3).is_some_and(u8::is_ascii_digit))
            .count();
        (n > 0).then_some(n)
    }

    pub fn system() -> io::Result<SystemCpu> {
        let stat = fs::read_to_string("/proc/stat")?;
        let line = stat
            .lines()
            .find(|l| l.starts_with("cpu "))
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no cpu line"))?;
        let v: Vec<u64> = line
            .split_whitespace()
            .skip(1)
            .filter_map(|x| x.parse().ok())
            .collect();
        let at = |i: usize| v.get(i).copied().unwrap_or(0);
        // user nice system idle iowait irq softirq steal (guest is in user)
        let busy = at(0) + at(1) + at(2) + at(5) + at(6);
        let total = busy + at(3) + at(4) + at(7);
        let t = tick_ns();
        Ok(SystemCpu {
            busy_ns: busy * t,
            steal_ns: Some(at(7) * t),
            total_ns: total * t,
        })
    }

    struct Proc {
        ppid: u32,
        name: String,
        /// Own CPU time, in ticks.
        own: u64,
        /// CPU time of the children it reaped, in ticks.
        reaped: u64,
    }

    fn processes() -> BTreeMap<u32, Proc> {
        let mut out = BTreeMap::new();
        let Ok(dir) = fs::read_dir("/proc") else {
            return out;
        };
        for entry in dir.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.parse::<u32>().ok())
            else {
                continue;
            };
            let Ok(stat) = fs::read_to_string(entry.path().join("stat")) else {
                continue;
            };
            let Some((head, rest)) = stat.rsplit_once(')') else {
                continue;
            };
            let name = head.split_once('(').map_or("?", |(_, n)| n).to_owned();
            let f: Vec<&str> = rest.split_whitespace().collect();
            let num = |i: usize| f.get(i).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            out.insert(
                pid,
                Proc {
                    ppid: num(1) as u32,
                    name,
                    own: num(11) + num(12),
                    reaped: num(13) + num(14),
                },
            );
        }
        out
    }

    fn tree(all: &BTreeMap<u32, Proc>, root: u32) -> Vec<u32> {
        let mut children: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for (pid, p) in all {
            children.entry(p.ppid).or_default().push(*pid);
        }
        let mut out = vec![root];
        let mut i = 0;
        while i < out.len() {
            if let Some(c) = children.get(&out[i]) {
                out.extend(c.iter().copied().filter(|&p| p != root));
            }
            i += 1;
        }
        out
    }

    pub fn snapshot(root: u32) -> io::Result<Snapshot> {
        let system = system()?;
        let all = processes();
        let mut ours = tree(&all, root);
        ours.extend(
            all.iter()
                .filter(|(pid, p)| super::own_thread(&p.name) && !ours.contains(pid))
                .map(|(pid, _)| *pid)
                .collect::<Vec<_>>(),
        );
        let t = tick_ns();
        let tree_ns = ours
            .iter()
            .filter_map(|p| all.get(p))
            .map(|p| (p.own + p.reaped) * t)
            .sum();
        let others = all
            .iter()
            .filter(|(pid, _)| !ours.contains(pid))
            // Own time only: a build's compilers count as themselves, not
            // again as the `cargo` or `make` that reaped them.
            .map(|(pid, p)| (*pid, (p.name.clone(), p.own * t)))
            .collect();
        Ok(Snapshot {
            system,
            tree_ns,
            others: Some(others),
        })
    }

    pub fn busiest_now() -> Vec<(String, f64)> {
        Vec::new()
    }

    pub fn descendants(pid: u32) -> Vec<u32> {
        let mut out = tree(&processes(), pid);
        out.retain(|&p| p != pid);
        out
    }

    pub fn load_average() -> Option<f64> {
        fs::read_to_string("/proc/loadavg")
            .ok()?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    }

    pub fn memory_available() -> Option<f64> {
        let info = fs::read_to_string("/proc/meminfo").ok()?;
        let kib = |key: &str| {
            info.lines()
                .find_map(|l| l.strip_prefix(key))
                .and_then(|v| v.split_whitespace().next()?.parse::<f64>().ok())
        };
        Some(kib("MemAvailable:")? / kib("MemTotal:")?)
    }

    pub fn memory_pressure() -> Option<String> {
        None
    }

    pub fn thermal() -> Option<(bool, String)> {
        None
    }

    pub fn power() -> Option<(bool, String)> {
        let entries = fs::read_dir("/sys/class/power_supply").ok()?;
        for entry in entries.flatten() {
            let path = entry.path();
            let kind = fs::read_to_string(path.join("type")).unwrap_or_default();
            if kind.trim() == "Mains" {
                let online = fs::read_to_string(path.join("online")).unwrap_or_default();
                return Some(if online.trim() == "1" {
                    (true, "AC".into())
                } else {
                    (false, "battery".into())
                });
            }
        }
        None
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::{Snapshot, SystemCpu, parse_power, parse_therm};
    use crate::util::output;
    use std::{io, mem::MaybeUninit, sync::OnceLock};

    /// Darwin CPU load counters use ticks of 1/100 s.
    const TICK_NS: u64 = 10_000_000;

    pub fn cpus() -> Option<usize> {
        output("sysctl", &["-n", "hw.logicalcpu"])?.parse().ok()
    }

    // host_statistics can return cached CPU counters to third-party callers.
    // Read the per-CPU clocks directly for the shorter sample windows.
    #[allow(deprecated)]
    pub fn system() -> io::Result<SystemCpu> {
        static HOST: OnceLock<libc::mach_port_t> = OnceLock::new();
        let mut processors = 0;
        let mut info = std::ptr::null_mut();
        let mut count = 0;
        // SAFETY: all three outputs are writable and the call initializes
        // them on success. The process keeps one send right to the host port.
        let result = unsafe {
            let host = *HOST.get_or_init(|| libc::mach_host_self());
            libc::host_processor_info(
                host,
                libc::PROCESSOR_CPU_LOAD_INFO,
                &mut processors,
                &mut info,
                &mut count,
            )
        };
        if result != libc::KERN_SUCCESS {
            return Err(io::Error::other(format!("host_processor_info: {result}")));
        }
        let count = count as usize;
        let states = libc::CPU_STATE_MAX as usize;
        let cpu = if !info.is_null() && processors > 0 && count == processors as usize * states {
            // SAFETY: on success Mach returned count initialized integer_t
            // values in a mapped buffer. This slice is dropped before unmapping.
            let ticks = unsafe { std::slice::from_raw_parts(info, count) };
            let mut busy = 0;
            let mut idle = 0;
            for processor in ticks.chunks_exact(states) {
                let at = |i: libc::c_int| u64::from(processor[i as usize] as u32);
                busy += at(libc::CPU_STATE_USER)
                    + at(libc::CPU_STATE_SYSTEM)
                    + at(libc::CPU_STATE_NICE);
                idle += at(libc::CPU_STATE_IDLE);
            }
            Ok(SystemCpu {
                busy_ns: busy * TICK_NS,
                steal_ns: None,
                total_ns: (busy + idle) * TICK_NS,
            })
        } else {
            Err(io::Error::other("unexpected host_processor_info buffer"))
        };
        if !info.is_null() {
            // SAFETY: this mapping belongs to the caller and no reference
            // into it remains live. Mach returned its size in integer_t units.
            unsafe {
                libc::vm_deallocate(
                    libc::mach_task_self(),
                    info as _,
                    (count * size_of::<libc::integer_t>()) as _,
                );
            }
        }
        cpu
    }

    fn children(pid: u32) -> Vec<u32> {
        let mut buffer = vec![0 as libc::pid_t; 4096];
        // SAFETY: `buffer` is writable for the byte size passed, and the call
        // writes at most that many bytes of process ids into it.
        let result = unsafe {
            libc::proc_listchildpids(
                pid as libc::pid_t,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * size_of::<libc::pid_t>()) as libc::c_int,
            )
        };
        if result <= 0 {
            return Vec::new();
        }
        // Whether the result counts ids or bytes differs between releases;
        // the buffer was zeroed, so the ids are its non-zero entries.
        buffer
            .into_iter()
            .filter(|&p| p > 0)
            .map(|p| p as u32)
            .collect()
    }

    pub fn descendants(pid: u32) -> Vec<u32> {
        let mut out = children(pid);
        let mut i = 0;
        while i < out.len() {
            for p in children(out[i]) {
                if !out.contains(&p) {
                    out.push(p);
                }
            }
            i += 1;
        }
        out
    }

    fn reaped_children_ns() -> u64 {
        let mut usage = MaybeUninit::<libc::rusage>::zeroed();
        // SAFETY: `usage` is a writable `rusage` that outlives the call.
        if unsafe { libc::getrusage(libc::RUSAGE_CHILDREN, usage.as_mut_ptr()) } != 0 {
            return 0;
        }
        // SAFETY: the call succeeded; the struct was zeroed before.
        let usage = unsafe { usage.assume_init() };
        let ns = |t: libc::timeval| t.tv_sec as u64 * 1_000_000_000 + t.tv_usec as u64 * 1000;
        ns(usage.ru_utime) + ns(usage.ru_stime)
    }

    pub fn snapshot(root: u32) -> io::Result<Snapshot> {
        let system = system()?;
        let mut tree_ns = reaped_children_ns();
        for pid in std::iter::once(root).chain(descendants(root)) {
            if let Ok(cpu) = crate::procstat::cpu(pid) {
                tree_ns += cpu.total_ns();
            }
        }
        Ok(Snapshot {
            system,
            tree_ns,
            others: None,
        })
    }

    pub fn busiest_now() -> Vec<(String, f64)> {
        let ours: Vec<u32> = std::iter::once(std::process::id())
            .chain(descendants(std::process::id()))
            .collect();
        output("ps", &["-A", "-r", "-o", "pid=,%cpu=,comm="])
            .unwrap_or_default()
            .lines()
            .filter_map(|l| {
                let mut f = l.split_whitespace();
                let pid: u32 = f.next()?.parse().ok()?;
                let pct: f64 = f.next()?.parse().ok()?;
                let name = f.collect::<Vec<_>>().join(" ");
                let name = name.rsplit('/').next().unwrap_or(&name).to_owned();
                (!ours.contains(&pid) && pct > 0.0).then_some((name, pct / 100.0))
            })
            .take(5)
            .collect()
    }

    pub fn load_average() -> Option<f64> {
        output("sysctl", &["-n", "vm.loadavg"])?
            .trim_matches(|c| c == '{' || c == '}' || c == ' ')
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    }

    pub fn memory_available() -> Option<f64> {
        None
    }

    pub fn memory_pressure() -> Option<String> {
        output("sysctl", &["-n", "kern.memorystatus_vm_pressure_level"])?
            .parse()
            .ok()
            .map(super::pressure_name)
    }

    pub fn thermal() -> Option<(bool, String)> {
        output("pmset", &["-g", "therm"]).map(|t| parse_therm(&t))
    }

    pub fn power() -> Option<(bool, String)> {
        let batt = output("pmset", &["-g", "batt"])?;
        let settings = output("pmset", &["-g"]).unwrap_or_default();
        Some(parse_power(&batt, &settings))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kernel_threads_of_the_run_are_named() {
        assert!(!own_thread("kworker/3:3+wg-crypt-wgk0"));
        count_threads_as_ours(&["wg-crypt-"]);
        assert!(own_thread("kworker/3:3+wg-crypt-wgk0"));
        assert!(own_thread("kworker/0:1-wg-crypt-wg0"));
        assert!(!own_thread("cc1"));
    }

    #[test]
    fn pressure_levels_are_named() {
        assert_eq!(pressure_name(1), "normal");
        assert_eq!(pressure_name(2), "warn");
        assert_eq!(pressure_name(4), "critical");
        assert_eq!(pressure_name(0), "level 0");
    }

    #[test]
    fn therm_and_power_parse() {
        let (hot, _) = parse_therm(
            "Note: No thermal warning level has been recorded\nNote: No performance warning level has been recorded",
        );
        assert!(!hot);
        let (hot, words) = parse_therm(
            "CPU_Scheduler_Limit \t= 100\nCPU_Available_CPUs \t= 8\nCPU_Speed_Limit \t= 72",
        );
        assert!(hot, "{words}");
        assert!(words.contains("CPU_Speed_Limit=72"), "{words}");
        assert!(parse_therm("Thermal warning level set to 2.").0);
        assert_eq!(
            parse_power(
                "Now drawing from 'AC Power'\n -InternalBattery-0",
                "lowpowermode 0"
            ),
            (true, "AC Power".into())
        );
        assert!(!parse_power("Now drawing from 'Battery Power'", "").0);
        assert_eq!(
            parse_power("Now drawing from 'AC Power'", " lowpowermode         1"),
            (false, "AC Power, low power mode".into())
        );
    }

    #[test]
    fn interval_subtracts_this_run() {
        let at = |busy: u64, tree: u64, total: u64| Snapshot {
            system: SystemCpu {
                busy_ns: busy,
                steal_ns: Some(0),
                total_ns: total,
            },
            tree_ns: tree,
            others: Some(BTreeMap::new()),
        };
        // 1000 ns of capacity: 600 busy, 400 of them ours.
        let i = interval(&at(0, 0, 0), &at(600, 400, 1000));
        assert!((i.background - 0.2).abs() < 1e-9, "{i:?}");
        assert_eq!(i.steal, Some(0.0));
        // Our own time can exceed what the system counted (other clocks).
        assert_eq!(interval(&at(0, 0, 0), &at(100, 300, 1000)).background, 0.0);
    }

    #[test]
    fn readings_work_here() {
        let a = snapshot().unwrap();
        // Burn a little CPU in this process: it must not count as background.
        let began = std::time::Instant::now();
        let mut x = 0u64;
        while began.elapsed() < std::time::Duration::from_millis(300) {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
        }
        std::hint::black_box(x);
        let b = snapshot().unwrap();
        assert!(b.tree_ns > a.tree_ns, "our CPU time did not grow");
        let i = interval(&a, &b);
        assert!((0.0..=1.0).contains(&i.background), "{i:?}");
        assert!(cpus() >= 1);
        assert!(load_average().is_some());
        if cfg!(target_os = "macos") {
            assert!(memory_pressure().is_some());
            assert!(memory_available().is_none());
        } else {
            assert!(memory_available().is_some_and(|m| (0.0..=1.0).contains(&m)));
        }
    }
}
