//! Leaving nothing behind: on `SIGTERM`, `SIGINT` or `SIGHUP` a run stops
//! its programs, deletes its network namespaces (with the links, TUN
//! devices and firewall rules inside them) and its temporary directories,
//! then exits; the kernel releases the lock. What a run killed with
//! `SIGKILL` leaves is found later by owner and removed by
//! `rivulet-ruler cleanup`, which every measurement also does when it starts.
//!
//! Ownership marks: every program a run starts gets
//! `RIVULET_RULER_OWNER=<pid>` in its environment, its namespaces are named
//! `rlrz-<pid>-…` and its temporary directories `rlr-<pid>-…`.

use super::load;
use rustix::process::{Pid, Signal, kill_process, test_kill_process};
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::{
        Once,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// Environment variable naming the run that started a program.
pub const OWNER_ENV: &str = "RIVULET_RULER_OWNER";

static STOPPING: AtomicBool = AtomicBool::new(false);
static INSTALL: Once = Once::new();

/// Whether the run is being stopped by a signal: start nothing new.
pub fn stopping() -> bool {
    STOPPING.load(Ordering::SeqCst)
}

/// Marks `command` as started by this run.
pub fn mark(command: &mut Command) {
    command.env(OWNER_ENV, std::process::id().to_string());
}

/// Prefix of this run's temporary directories.
pub fn temp_prefix() -> String {
    format!("rlr-{}-", std::process::id())
}

fn alive(pid: u32) -> bool {
    Pid::from_raw(pid as i32).is_some_and(|p| {
        // EPERM: it exists but belongs to someone else.
        matches!(test_kill_process(p), Ok(()) | Err(rustix::io::Errno::PERM))
    })
}

fn signal(pid: u32, signal: Signal) {
    if let Some(p) = Pid::from_raw(pid as i32) {
        let _ = kill_process(p, signal);
    }
}

/// Stops `pids`: `SIGCONT` (a stopped client cannot exit) and `SIGTERM`,
/// then `SIGKILL` for those still there after `grace`.
fn stop_all(pids: &[u32], grace: Duration) {
    for &pid in pids {
        signal(pid, Signal::CONT);
        signal(pid, Signal::TERM);
    }
    let deadline = Instant::now() + grace;
    while Instant::now() < deadline && pids.iter().any(|&p| alive(p) && !zombie(p)) {
        std::thread::sleep(Duration::from_millis(50));
    }
    for &pid in pids {
        if alive(pid) {
            signal(pid, Signal::KILL);
        }
    }
}

#[cfg(target_os = "linux")]
fn zombie(pid: u32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|s| {
            s.rsplit_once(')')
                .map(|(_, r)| r.trim_start().starts_with('Z'))
        })
        .unwrap_or(false)
}

#[cfg(not(target_os = "linux"))]
fn zombie(_pid: u32) -> bool {
    false
}

/// Programs marked with an owner: `(pid, owner)`.
#[cfg(target_os = "linux")]
fn marked() -> Vec<(u32, u32)> {
    let needle = format!("{OWNER_ENV}=");
    let mut out = Vec::new();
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
        let Ok(env) = fs::read(entry.path().join("environ")) else {
            continue;
        };
        for var in env.split(|&b| b == 0) {
            if let Some(owner) = std::str::from_utf8(var)
                .ok()
                .and_then(|v| v.strip_prefix(&needle))
                .and_then(|v| v.parse::<u32>().ok())
            {
                out.push((pid, owner));
            }
        }
    }
    out
}

#[cfg(not(target_os = "linux"))]
fn marked() -> Vec<(u32, u32)> {
    // Other systems do not show another process's environment; the
    // programs list is all there is.
    Vec::new()
}

/// The list of programs this run started (`<pid> <name>` lines), for
/// systems where their environment cannot be read back.
fn programs_file() -> PathBuf {
    std::env::temp_dir().join(format!("{}programs", temp_prefix()))
}

fn base_name(name: &str) -> String {
    let name = name.rsplit('/').next().unwrap_or(name);
    // Linux keeps 15 bytes of a program's name.
    name.chars().take(15).collect()
}

/// Records that this run started `program` as `pid`.
pub fn register(pid: u32, program: &std::ffi::OsStr) {
    use std::io::Write as _;
    if let Ok(mut file) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(programs_file())
    {
        let _ = writeln!(file, "{pid} {}", base_name(&program.to_string_lossy()));
    }
}

/// Drops this run's programs list (at its normal end).
pub fn forget_programs() {
    let _ = fs::remove_file(programs_file());
}

/// The name process `pid` runs now.
fn program_of(pid: u32) -> Option<String> {
    #[cfg(target_os = "linux")]
    let name = fs::read_to_string(format!("/proc/{pid}/comm")).ok();
    #[cfg(not(target_os = "linux"))]
    let name = crate::util::output("ps", &["-p", &pid.to_string(), "-o", "comm="]);
    name.map(|n| base_name(n.trim()))
}

/// Programs in the lists of runs, still running under the recorded name:
/// `(pid, owner)`.
fn registered() -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    for (path, owner) in temp_dirs() {
        if !path.to_string_lossy().ends_with("-programs") {
            continue;
        }
        for line in fs::read_to_string(&path).unwrap_or_default().lines() {
            let Some((pid, name)) = line.split_once(' ') else {
                continue;
            };
            let Ok(pid) = pid.parse::<u32>() else {
                continue;
            };
            if program_of(pid).as_deref() == Some(name) {
                out.push((pid, owner));
            }
        }
    }
    out
}

fn temp_bases() -> Vec<PathBuf> {
    let mut bases = vec![std::env::temp_dir(), PathBuf::from("/tmp")];
    bases.dedup();
    bases
}

/// Temporary directories (and programs lists) of runs: `(path, owner)`.
fn temp_dirs() -> Vec<(PathBuf, u32)> {
    let mut out = Vec::new();
    for base in temp_bases() {
        let Ok(dir) = fs::read_dir(&base) else {
            continue;
        };
        for entry in dir.flatten() {
            let name = entry.file_name();
            let Some(owner) = name
                .to_str()
                .and_then(|n| n.strip_prefix("rlr-"))
                .and_then(|n| n.split('-').next())
                .and_then(|p| p.parse::<u32>().ok())
            else {
                continue;
            };
            if !out.iter().any(|(p, _): &(PathBuf, u32)| *p == entry.path()) {
                out.push((entry.path(), owner));
            }
        }
    }
    out
}

/// What a cleanup removed.
#[derive(Debug, Default)]
pub struct Removed {
    /// Network namespaces.
    pub namespaces: Vec<String>,
    /// Programs stopped.
    pub processes: Vec<u32>,
    /// Temporary directories.
    pub directories: Vec<PathBuf>,
    /// What could not be done.
    pub problems: Vec<String>,
}

impl Removed {
    /// One line for the terminal, `None` when there was nothing.
    pub fn describe(&self) -> Option<String> {
        if self.namespaces.is_empty()
            && self.processes.is_empty()
            && self.directories.is_empty()
            && self.problems.is_empty()
        {
            return None;
        }
        let mut s = format!(
            "removed {} network namespaces, {} programs and {} temporary directories left by runs that are gone",
            self.namespaces.len(),
            self.processes.len(),
            self.directories.len()
        );
        for p in &self.problems {
            s.push_str(&format!("\n  {p}"));
        }
        Some(s)
    }
}

/// Removes what runs matching `owned` left: namespaces (and what runs in
/// them), marked programs, temporary directories.
fn remove(owned: &dyn Fn(u32) -> bool, grace: Duration) -> Removed {
    let mut removed = Removed::default();
    let mut pids: Vec<u32> = marked()
        .into_iter()
        .chain(registered())
        .filter(|&(_, owner)| owned(owner))
        .map(|(pid, _)| pid)
        .collect();
    #[cfg(target_os = "linux")]
    let namespaces = {
        let found = crate::resilience::netns::owned_namespaces(owned);
        if rustix::process::geteuid().is_root() || found.is_empty() {
            found
        } else {
            removed.problems.push(format!(
                "{} network namespaces of gone runs need root: sudo rivulet-ruler cleanup",
                found.len()
            ));
            Vec::new()
        }
    };
    #[cfg(target_os = "linux")]
    for ns in &namespaces {
        pids.extend(crate::resilience::netns::pids_in(ns));
    }
    let own = std::process::id();
    pids.retain(|&p| p != own);
    pids.sort_unstable();
    pids.dedup();
    stop_all(&pids, grace);
    removed.processes = pids;
    #[cfg(target_os = "linux")]
    for ns in namespaces {
        match crate::resilience::netns::delete(&ns) {
            Ok(()) => removed.namespaces.push(ns),
            Err(e) => removed.problems.push(e),
        }
    }
    #[cfg(target_os = "macos")]
    crate::link::macos::cleanup(owned, &mut removed);
    #[cfg(target_os = "macos")]
    crate::tun_buffers::cleanup(owned, &mut removed);
    for (path, owner) in temp_dirs() {
        if owned(owner) {
            let gone = if path.is_dir() {
                fs::remove_dir_all(&path)
            } else {
                fs::remove_file(&path)
            };
            match gone {
                Ok(()) => removed.directories.push(path),
                Err(e) => removed
                    .problems
                    .push(format!("remove {}: {e}", path.display())),
            }
        }
    }
    removed
}

/// Removes what runs that no longer exist left behind.
pub fn leftovers() -> Removed {
    remove(
        &|owner| owner != std::process::id() && !alive(owner),
        Duration::from_secs(2),
    )
}

/// Removes everything this run started; used when it is stopped by a signal.
pub fn this_run() -> Removed {
    let own = std::process::id();
    // Programs this run started but did not mark (short commands) are its
    // descendants.
    #[cfg(target_os = "macos")]
    let network = crate::link::macos::mutation_lock();
    let children = load::descendants(own);
    stop_all(&children, Duration::from_secs(3));
    #[cfg(target_os = "macos")]
    drop(network);
    let mut removed = remove(&|owner| owner == own, Duration::from_secs(3));
    removed.processes.extend(children);
    removed
}

/// Installs the handler of `SIGTERM`, `SIGINT` and `SIGHUP` (once).
pub fn install_signal_handler() {
    INSTALL.call_once(|| {
        let spawned = std::thread::Builder::new()
            .name("ruler-signals".into())
            .spawn(|| {
                use tokio::signal::unix::{SignalKind, signal};
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                let number = runtime.block_on(async {
                    let (Ok(mut term), Ok(mut int), Ok(mut hup)) = (
                        signal(SignalKind::terminate()),
                        signal(SignalKind::interrupt()),
                        signal(SignalKind::hangup()),
                    ) else {
                        return None;
                    };
                    tokio::select! {
                        _ = term.recv() => Some(15),
                        _ = int.recv() => Some(2),
                        _ = hup.recv() => Some(1),
                    }
                });
                let Some(number) = number else { return };
                STOPPING.store(true, Ordering::SeqCst);
                eprintln!("rivulet-ruler: stopped by signal {number}; cleaning up");
                // A namespace a trial was building meanwhile shows up late.
                let mut removed = this_run();
                std::thread::sleep(Duration::from_millis(300));
                let again = this_run();
                removed.namespaces.extend(again.namespaces);
                removed.problems.extend(again.problems);
                eprintln!(
                    "rivulet-ruler: stopped {} programs, deleted {} network namespaces and {} temporary directories{}",
                    removed.processes.len(),
                    removed.namespaces.len(),
                    removed.directories.len(),
                    if removed.problems.is_empty() {
                        String::new()
                    } else {
                        format!("; problems: {}", removed.problems.join("; "))
                    }
                );
                std::process::exit(128 + number);
            });
        if spawned.is_err() {
            eprintln!("rivulet-ruler: could not watch for signals; an interrupted run may leave things behind");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::process::Stdio;

    fn wait_for_registration(pid: u32, owner: u32, require_list: bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let has_mark = !cfg!(target_os = "linux") || marked().contains(&(pid, owner));
            if has_mark && (!require_list || registered().contains(&(pid, owner))) {
                return;
            }
            assert!(alive(pid), "process {pid} exited before it was visible");
            assert!(
                Instant::now() < deadline,
                "process {pid} with owner {owner} was not visible"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn programs_of_a_gone_run_are_stopped() {
        // Give each test process its own owner value above the PID limit.
        let gone = 999_999_999 - std::process::id();
        let mut command = Command::new("cat");
        command
            .stdin(Stdio::piped())
            .env(OWNER_ENV, gone.to_string());
        let mut child = command.spawn().unwrap();
        let pid = child.id();
        // Keep stdin open so the child lives until cleanup signals it.
        let list = std::env::temp_dir().join(format!("rlr-{gone}-programs"));
        fs::write(&list, format!("{pid} cat\n1 not-what-runs-there\n")).unwrap();
        wait_for_registration(pid, gone, true);
        assert!(!registered().contains(&(1, gone)));
        assert!(alive(pid));
        assert!(!alive(gone));
        let removed = remove(&|owner| owner == gone, Duration::from_secs(2));
        assert!(removed.processes.contains(&pid), "{removed:?}");
        assert!(!removed.processes.contains(&1), "{removed:?}");
        assert!(!list.exists());
        child.wait().unwrap();

        let mut ours = Command::new("cat");
        ours.stdin(Stdio::piped());
        mark(&mut ours);
        let mut ours = ours.spawn().unwrap();
        wait_for_registration(ours.id(), std::process::id(), false);
        ours.kill().unwrap();
        ours.wait().unwrap();
    }

    #[test]
    fn temp_dirs_are_found_by_owner() {
        let dir = tempfile::Builder::new()
            .prefix(&temp_prefix())
            .tempdir()
            .unwrap();
        let found = temp_dirs();
        assert!(
            found
                .iter()
                .any(|(p, o)| p.file_name() == dir.path().file_name() && *o == std::process::id()),
            "{found:?}"
        );
    }
}
