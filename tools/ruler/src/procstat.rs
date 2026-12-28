//! CPU time and memory of another process, read from the operating system.
//!
//! The driver and target run in the same process, so one reading covers both.

#![cfg_attr(target_os = "macos", allow(unsafe_code))]

use serde::{Deserialize, Serialize};
use std::io;

/// A CPU time reading of one process.
#[derive(Clone, Debug)]
pub struct CpuSample {
    /// User plus system time from the process-wide counters, in nanoseconds.
    total_ns: u64,
    /// Granularity of `total_ns`.
    resolution_ns: u64,
    /// Per-thread on-CPU nanoseconds (Linux schedstat), keyed by thread ID.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    threads: Option<Vec<(u32, u64)>>,
}

/// CPU time spent between two readings.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CpuDelta {
    /// Nanoseconds of CPU time.
    pub ns: u64,
    /// How it was measured: `schedstat` (per-thread nanoseconds), `ticks`
    /// (process clock ticks) or `rusage` (macOS `proc_pid_rusage`).
    pub method: String,
    /// Granularity of the measurement in nanoseconds.
    pub resolution_ns: u64,
}

impl CpuSample {
    /// User plus system time since the process started, in nanoseconds.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn total_ns(&self) -> u64 {
        self.total_ns
    }

    /// CPU time from `self` to the later reading `after`.
    ///
    /// On Linux the per-thread nanosecond counters are preferred. They are used
    /// only when no thread from the first reading disappeared and they agree
    /// with the coarser process-wide counter within its granularity, since
    /// exited threads drop out of the per-thread sum.
    pub fn until(&self, after: &CpuSample) -> CpuDelta {
        let coarse = after.total_ns.saturating_sub(self.total_ns);
        #[cfg(target_os = "linux")]
        if let (Some(a), Some(b)) = (&self.threads, &after.threads) {
            let kept = a.iter().all(|(tid, _)| b.iter().any(|(t, _)| t == tid));
            let fine = b
                .iter()
                .map(|(_, ns)| ns)
                .sum::<u64>()
                .saturating_sub(a.iter().map(|(_, ns)| ns).sum::<u64>());
            let tolerance = 2 * self.resolution_ns + coarse / 20;
            if kept && fine.abs_diff(coarse) <= tolerance {
                return CpuDelta {
                    ns: fine,
                    method: "schedstat".into(),
                    resolution_ns: 1,
                };
            }
        }
        CpuDelta {
            ns: coarse,
            method: if cfg!(target_os = "macos") {
                "rusage"
            } else {
                "ticks"
            }
            .into(),
            resolution_ns: self.resolution_ns,
        }
    }
}

/// Memory of one process.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct Memory {
    /// Resident set size in KiB.
    pub rss_kib: u64,
    /// Physical footprint in KiB (macOS only), the figure iOS memory limits use.
    pub footprint_kib: Option<u64>,
}

#[cfg(target_os = "linux")]
mod imp {
    use super::{CpuSample, Memory};
    use std::{fs, io};

    fn ticks_per_second() -> u64 {
        rustix::param::clock_ticks_per_second()
    }

    pub fn cpu(pid: u32) -> io::Result<CpuSample> {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat"))?;
        let fields: Vec<&str> = stat
            .rsplit_once(')')
            .map(|(_, rest)| rest.split_whitespace().collect())
            .unwrap_or_default();
        let field = |index: usize| -> io::Result<u64> {
            fields
                .get(index)
                .and_then(|v| v.parse().ok())
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "bad /proc stat"))
        };
        // After the command name: state is index 0, utime 11, stime 12.
        let ticks = field(11)? + field(12)?;
        let tick_ns = 1_000_000_000 / ticks_per_second();
        let mut threads = Vec::new();
        let mut complete = true;
        for entry in fs::read_dir(format!("/proc/{pid}/task"))? {
            let entry = entry?;
            let Some(tid) = entry.file_name().to_str().and_then(|s| s.parse().ok()) else {
                continue;
            };
            match fs::read_to_string(entry.path().join("schedstat")) {
                Ok(text) => match text.split_whitespace().next().and_then(|v| v.parse().ok()) {
                    Some(ns) => threads.push((tid, ns)),
                    None => complete = false,
                },
                // The thread exited while listing.
                Err(_) => complete = false,
            }
        }
        Ok(CpuSample {
            total_ns: ticks * tick_ns,
            resolution_ns: tick_ns,
            threads: complete.then_some(threads),
        })
    }

    pub fn memory(pid: u32) -> io::Result<Memory> {
        let status = fs::read_to_string(format!("/proc/{pid}/status"))?;
        let rss = status
            .lines()
            .find_map(|line| line.strip_prefix("VmRSS:"))
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no VmRSS"))?;
        Ok(Memory {
            rss_kib: rss,
            footprint_kib: None,
        })
    }

    pub fn threads(pid: u32) -> Option<u64> {
        let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        status
            .lines()
            .find_map(|line| line.strip_prefix("Threads:"))
            .and_then(|v| v.trim().parse().ok())
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::{CpuSample, Memory};
    use std::{io, mem::MaybeUninit, sync::OnceLock};

    fn rusage(pid: u32) -> io::Result<libc::rusage_info_v2> {
        let mut info = MaybeUninit::<libc::rusage_info_v2>::zeroed();
        // SAFETY: `info` is a writable buffer of exactly the struct that the
        // RUSAGE_INFO_V2 flavor fills, and it outlives the call.
        let result = unsafe {
            libc::proc_pid_rusage(
                pid as libc::c_int,
                libc::RUSAGE_INFO_V2,
                info.as_mut_ptr().cast::<libc::rusage_info_t>(),
            )
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the call succeeded, so the kernel initialized the struct; it
        // was zeroed before, so every field holds a valid integer either way.
        Ok(unsafe { info.assume_init() })
    }

    /// Nanoseconds per Mach absolute-time unit as `(numer, denom)`; rusage CPU
    /// times are reported in these units (24 MHz ticks on Apple silicon).
    fn timebase() -> (u64, u64) {
        static TIMEBASE: OnceLock<(u64, u64)> = OnceLock::new();
        *TIMEBASE.get_or_init(|| {
            crate::util::output("sysctl", &["-n", "hw.tbfrequency"])
                .and_then(|v| v.parse::<u64>().ok())
                .filter(|&hz| hz > 0)
                .map_or((1, 1), |hz| (1_000_000_000, hz))
        })
    }

    pub fn cpu(pid: u32) -> io::Result<CpuSample> {
        let info = rusage(pid)?;
        let (numer, denom) = timebase();
        let units = u128::from(info.ri_user_time + info.ri_system_time);
        Ok(CpuSample {
            total_ns: (units * u128::from(numer) / u128::from(denom)) as u64,
            resolution_ns: numer.div_ceil(denom).max(1),
            threads: None,
        })
    }

    pub fn memory(pid: u32) -> io::Result<Memory> {
        let info = rusage(pid)?;
        Ok(Memory {
            rss_kib: info.ri_resident_size / 1024,
            footprint_kib: Some(info.ri_phys_footprint / 1024),
        })
    }

    pub fn threads(_pid: u32) -> Option<u64> {
        None
    }
}

/// Reads the CPU time of process `pid`.
pub fn cpu(pid: u32) -> io::Result<CpuSample> {
    imp::cpu(pid)
}

/// Reads the memory of process `pid`.
pub fn memory(pid: u32) -> io::Result<Memory> {
    imp::memory(pid)
}

/// The number of threads of process `pid`, where the system reports it cheaply.
pub fn threads(pid: u32) -> Option<u64> {
    imp::threads(pid)
}

/// Raw readings behind the TUN host CPU estimate.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct HostCpuDelta {
    pub busy_ns: u64,
    pub helpers_ns: u64,
    pub window_ns: u64,
    pub idle_busy_ns: u64,
    pub idle_helpers_ns: u64,
    pub idle_window_ns: u64,
}

impl HostCpuDelta {
    pub fn attributable_ns(&self) -> f64 {
        let idle = self.idle_busy_ns.saturating_sub(self.idle_helpers_ns) as f64;
        self.busy_ns as f64
            - self.helpers_ns as f64
            - idle * self.window_ns as f64 / self.idle_window_ns as f64
    }
}

pub struct HostCpuSample {
    at: std::time::Instant,
    busy_ns: u64,
    helpers: Vec<CpuSample>,
}

impl HostCpuSample {
    pub fn read(server: Option<u32>) -> io::Result<Self> {
        let busy_ns = crate::guard::load::system_cpu()?.busy_ns;
        let at = std::time::Instant::now();
        let helpers = std::iter::once(std::process::id())
            .chain(server)
            .map(cpu)
            .collect::<io::Result<_>>()?;
        Ok(Self {
            at,
            busy_ns,
            helpers,
        })
    }

    pub fn until(&self, after: &Self) -> HostCpuWindow {
        HostCpuWindow {
            busy_ns: after.busy_ns.saturating_sub(self.busy_ns),
            helpers_ns: self
                .helpers
                .iter()
                .zip(&after.helpers)
                .map(|(a, b)| a.until(b).ns)
                .sum(),
            window_ns: (after.at - self.at).as_nanos() as u64,
        }
    }
}

#[derive(Clone, Copy)]
pub struct HostCpuWindow {
    busy_ns: u64,
    helpers_ns: u64,
    window_ns: u64,
}

impl HostCpuWindow {
    // Keep one real window, including its raw counters. A transient burst
    // in one interval must not become the cost subtracted from every slot.
    pub fn median_idle(mut windows: [Self; 3]) -> Self {
        let rate = |w: &Self| w.busy_ns.saturating_sub(w.helpers_ns) as f64 / w.window_ns as f64;
        windows.sort_by(|a, b| rate(a).total_cmp(&rate(b)));
        windows[1]
    }

    pub fn subtract_idle(self, idle: Self) -> HostCpuDelta {
        HostCpuDelta {
            busy_ns: self.busy_ns,
            helpers_ns: self.helpers_ns,
            window_ns: self.window_ns,
            idle_busy_ns: idle.busy_ns,
            idle_helpers_ns: idle.helpers_ns,
            idle_window_ns: idle.window_ns,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{HostCpuDelta, HostCpuWindow};

    #[test]
    fn idle_uses_the_median_residual_rate_not_the_largest_burst() {
        let window = |busy_ns, helpers_ns, window_ns| HostCpuWindow {
            busy_ns,
            helpers_ns,
            window_ns,
        };
        let idle = HostCpuWindow::median_idle([
            window(740, 0, 1000),
            window(70, 50, 1000),
            window(60, 0, 2000),
        ]);
        let delta = window(290, 78, 200).subtract_idle(idle);
        assert_eq!(delta.idle_busy_ns, 60);
        assert_eq!(delta.idle_window_ns, 2000);
        assert_eq!(delta.attributable_ns(), 206.0);
        // Finer-grained helper counters can exceed the host tick count.
        assert_eq!(
            window(290, 78, 200)
                .subtract_idle(window(0, 5, 1000))
                .attributable_ns(),
            212.0
        );
    }

    #[test]
    fn host_cpu_subtracts_helpers_and_scales_the_idle_residual() {
        let delta = HostCpuDelta {
            busy_ns: 140,
            helpers_ns: 60,
            window_ns: 100,
            idle_busy_ns: 50,
            idle_helpers_ns: 10,
            idle_window_ns: 200,
        };
        assert_eq!(delta.attributable_ns(), 60.0);
        assert_eq!(
            HostCpuDelta {
                busy_ns: 70,
                ..delta
            }
            .attributable_ns(),
            -10.0
        );
    }
}
