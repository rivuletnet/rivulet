//! CPU pinning (Linux): the client under test gets one half of the allowed
//! CPUs, the driver and target the other, so they do not compete for cores.
//! Other systems have no affinity API; there nothing is pinned.

use std::{
    io,
    process::{Child, Command},
};

/// The CPU split of a run.
#[derive(Clone, Debug, Default)]
pub struct Pinning {
    /// CPUs for the client process.
    pub client: Vec<usize>,
    /// CPUs for the driver and target threads.
    pub driver: Vec<usize>,
}

impl Pinning {
    /// Whether pinning is active.
    pub fn active(&self) -> bool {
        !self.client.is_empty()
    }

    /// Description for fingerprints and summaries.
    pub fn describe(&self) -> String {
        if self.active() {
            format!(
                "client {} / driver {}",
                list(&self.client),
                list(&self.driver)
            )
        } else if cfg!(target_os = "linux") {
            "off".into()
        } else {
            "unsupported".into()
        }
    }
}

/// Compact CPU list such as `0-3,6`.
pub fn list(cpus: &[usize]) -> String {
    let mut parts = Vec::new();
    let mut i = 0;
    while i < cpus.len() {
        let start = cpus[i];
        while i + 1 < cpus.len() && cpus[i + 1] == cpus[i] + 1 {
            i += 1;
        }
        parts.push(if cpus[i] == start {
            start.to_string()
        } else {
            format!("{start}-{}", cpus[i])
        });
        i += 1;
    }
    parts.join(",")
}

/// Plans the split if `enabled` and at least two CPUs are allowed.
pub fn plan(enabled: bool) -> Pinning {
    #[cfg(target_os = "linux")]
    if enabled && let Ok(set) = rustix::thread::sched_getaffinity(None) {
        let cpus: Vec<usize> = (0..rustix::thread::CpuSet::MAX_CPU)
            .filter(|&c| set.is_set(c))
            .collect();
        if cpus.len() >= 2 {
            let half = cpus.len() / 2;
            return Pinning {
                client: cpus[..half].to_vec(),
                driver: cpus[half..].to_vec(),
            };
        }
    }
    let _ = enabled;
    Pinning::default()
}

/// Restricts the calling thread to `cpus`; no-op when empty or unsupported.
pub fn pin_current_thread(cpus: &[usize]) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    if !cpus.is_empty() {
        let mut set = rustix::thread::CpuSet::new();
        for &cpu in cpus {
            set.set(cpu);
        }
        rustix::thread::sched_setaffinity(None, &set)?;
    }
    let _ = cpus;
    Ok(())
}

/// Spawns `command` restricted to `cpus`. The affinity mask is inherited from
/// the spawning thread, so the spawn happens on a short-lived thread pinned
/// first; every thread the child ever creates inherits the mask.
pub fn spawn(command: &mut Command, cpus: &[usize]) -> io::Result<Child> {
    crate::guard::mark(command);
    let child = spawn_pinned(command, cpus)?;
    crate::guard::cleanup::register(child.id(), command.get_program());
    Ok(child)
}

fn spawn_pinned(command: &mut Command, cpus: &[usize]) -> io::Result<Child> {
    if cpus.is_empty() {
        return command.spawn();
    }
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                pin_current_thread(cpus)?;
                command.spawn()
            })
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("spawn thread panicked")))
    })
}

/// The CPUs process `pid` may run on, as the kernel reports them.
pub fn allowed(pid: u32) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        status
            .lines()
            .find_map(|l| l.strip_prefix("Cpus_allowed_list:"))
            .map(|v| v.trim().to_owned())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        None
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn lists() {
        assert_eq!(super::list(&[0, 1, 2, 3, 6]), "0-3,6");
        assert_eq!(super::list(&[4]), "4");
    }
}
