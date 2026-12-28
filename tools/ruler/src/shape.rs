//! A scope per measured process. The keeper preserves its counters after exit.

use std::{collections::HashSet, fs, io, path::PathBuf, process::Command, time::Duration};

use rivulet_core::ios_shape;

pub const MEMORY_HIGH: u64 = 40 << 20;

/// The scope's hard and soft limits must exclude Linux socket memory.
pub fn check_socket_accounting() -> Result<(), String> {
    let cmdline =
        fs::read_to_string("/proc/cmdline").map_err(|e| format!("read /proc/cmdline: {e}"))?;
    if !has_nosocket(&cmdline) {
        return Err("--shape ios needs Linux booted with cgroup.memory=nosocket".into());
    }
    Ok(())
}

fn has_nosocket(cmdline: &str) -> bool {
    cmdline
        .split_whitespace()
        .filter_map(|arg| arg.strip_prefix("cgroup.memory="))
        .any(|options| options.split(',').any(|option| option == "nosocket"))
}

/// Sample socket buffers separately during a burst. The network namespace
/// also holds the driver's sockets, so keep only sockets owned by the client.
pub async fn sample_socket_peak(pid: u32, period: Duration, peak: &mut u64) -> Result<(), String> {
    let target = pid.to_string();
    let mut tick = tokio::time::interval(period);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        let inodes = socket_inodes(pid).map_err(|e| format!("list sockets of PID {pid}: {e}"))?;
        let out = tokio::process::Command::new("nsenter")
            .args(["-t", &target, "-n", "--", "ss", "-HOnatume"])
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|e| format!("sample sockets of PID {pid}: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "sample sockets of PID {pid}: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        *peak = (*peak).max(socket_memory(
            &String::from_utf8_lossy(&out.stdout),
            &inodes,
        ));
    }
}

fn socket_inodes(pid: u32) -> io::Result<HashSet<String>> {
    let mut inodes = HashSet::new();
    for entry in fs::read_dir(format!("/proc/{pid}/fd"))? {
        let link = match fs::read_link(entry?.path()) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            result => result?,
        };
        if let Some(inode) = link
            .to_str()
            .and_then(|s| s.strip_prefix("socket:["))
            .and_then(|s| s.strip_suffix(']'))
        {
            inodes.insert(inode.to_owned());
        }
    }
    Ok(inodes)
}

fn socket_memory(output: &str, inodes: &HashSet<String>) -> u64 {
    output
        .lines()
        .filter_map(|line| {
            let inode = line
                .split_whitespace()
                .find_map(|field| field.strip_prefix("ino:"))?;
            if !inodes.contains(inode) {
                return None;
            }
            let (_, memory) = line.split_once("skmem:(")?;
            let (memory, _) = memory.split_once(')')?;
            // Receive allocation, queued sends and forward allocation. The send
            // allocation and backlog fields can overlap the queued memory.
            Some(
                memory
                    .split(',')
                    .filter_map(|field| {
                        let (kind, value) = field.split_at_checked(1)?;
                        matches!(kind, "r" | "w" | "f")
                            .then(|| value.parse::<u64>().ok())
                            .flatten()
                    })
                    .sum::<u64>(),
            )
        })
        .sum()
}

pub struct Scope {
    unit: String,
}

impl Scope {
    pub fn wrap(command: &Command, pid: u32, id: u64) -> (Self, Command) {
        let unit = format!("rivulet-ruler-{pid}-{id}.scope");
        let mut wrapped = Command::new("systemd-run");
        wrapped
            .args(["--scope", "--quiet", "--unit", &unit, "-p", "OOMPolicy=continue"])
            .args(["-p", &format!("MemoryMax={}", ios_shape::MEMORY_LIMIT)])
            .args(["-p", &format!("MemoryHigh={MEMORY_HIGH}")])
            .args([
                "--", "/bin/sh", "-c",
                // Keep one OOM-exempt task alive briefly after the DUT exits.
                // This also self-cleans if the ruler dies before stopping us.
                r#"/bin/sh -c 'echo -1000 > /proc/self/oom_score_adj; while kill -0 "$1" 2>/dev/null; do sleep 1; done; sleep 10' keeper "$$" </dev/null >/dev/null 2>&1 &
                   exec "$@""#,
                "scope",
            ])
            .env_clear()
            .arg(command.get_program())
            .args(command.get_args());
        for (key, value) in command.get_envs() {
            if let Some(value) = value {
                wrapped.env(key, value);
            }
        }
        if let Some(dir) = command.get_current_dir() {
            wrapped.current_dir(dir);
        }
        (Self { unit }, wrapped)
    }

    pub fn read(&self) -> Result<Stats, String> {
        let dir = PathBuf::from("/sys/fs/cgroup/system.slice").join(&self.unit);
        let read = |name: &str| {
            fs::read_to_string(dir.join(name)).map_err(|e| format!("{} {name}: {e}", self.unit))
        };
        let peak = read("memory.peak")?
            .trim()
            .parse::<u64>()
            .map_err(|e| e.to_string())?;
        let events = read("memory.events")?;
        let count = |event: &str| {
            events
                .lines()
                .find_map(|line| {
                    let (key, value) = line.split_once(' ')?;
                    (key == event).then(|| value.parse::<u64>().ok()).flatten()
                })
                .ok_or_else(|| format!("{} missing memory.events {event}", self.unit))
        };
        Ok(Stats {
            peak,
            high: count("high")?,
            max: count("max")?,
            oom: count("oom")?,
            oom_kill: count("oom_kill")?,
        })
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        let _ = Command::new("systemctl")
            .args(["--quiet", "stop", &self.unit])
            .status();
    }
}

pub struct Stats {
    pub peak: u64,
    pub high: u64,
    pub max: u64,
    pub oom: u64,
    pub oom_kill: u64,
}

/// The TUN settings reported by the running client's network namespace.
pub fn tun_settings(pid: u32) -> Result<Vec<crate::adapter::Param>, String> {
    use crate::adapter::{TUN_NAME, param};
    let namespace = format!("--net=/proc/{pid}/ns/net");
    let inspect = |program, args: &[&str]| {
        let output = Command::new("nsenter")
            .args([&namespace, "--", program])
            .args(args)
            .output()
            .map_err(|e| format!("inspect TUN: {e}"))?;
        if !output.status.success() {
            return Err(format!(
                "inspect TUN: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        String::from_utf8(output.stdout).map_err(|e| format!("inspect TUN: {e}"))
    };
    let link: serde_json::Value = serde_json::from_str(&inspect(
        "ip",
        &["-j", "-d", "link", "show", "dev", TUN_NAME],
    )?)
    .map_err(|e| format!("decode TUN link: {e}"))?;
    let data = &link[0];
    let flags = &data["linkinfo"]["info_data"];
    let mtu = data["mtu"].as_u64().ok_or("TUN MTU missing")?.to_string();
    let queues = if flags["multi_queue"].as_bool() == Some(false) {
        1
    } else {
        flags["numqueues"]
            .as_u64()
            .ok_or("TUN queue count missing")?
    }
    .to_string();
    let vnet_hdr = flags["vnet_hdr"]
        .as_bool()
        .ok_or("TUN vnet_hdr missing")?
        .to_string();
    let features = inspect("ethtool", &["-k", TUN_NAME])?;
    let offload = features
        .lines()
        .find_map(|line| {
            line.strip_prefix("tcp-segmentation-offload: ")?
                .split_whitespace()
                .next()
        })
        .ok_or("TUN segmentation offload state missing")?;
    let measured = |name, value| param(name, value, value, "kernel");
    Ok(vec![
        param("tun_mtu", &ios_shape::MTU.to_string(), &mtu, "kernel"),
        measured("tun_queues", &queues),
        measured("tun_vnet_hdr", &vnet_hdr),
        measured("tun_tso", offload),
    ])
}

impl Scope {
    pub fn record(&self, sample: &mut crate::report::Sample) {
        match self.read() {
            Ok(stats) => {
                sample.values.extend([
                    ("memory_peak_bytes".into(), stats.peak as f64),
                    ("memory_events_high".into(), stats.high as f64),
                    ("memory_events_max".into(), stats.max as f64),
                    ("memory_events_oom".into(), stats.oom as f64),
                    ("memory_events_oom_kill".into(), stats.oom_kill as f64),
                ]);
                if stats.oom_kill > 0 {
                    sample.ok = false;
                    sample.error = Some(match sample.error.take() {
                        Some(error) => format!("cgroup OOM kill: {error}"),
                        None => "cgroup OOM kill".into(),
                    });
                }
            }
            Err(error) => {
                sample.ok = false;
                sample.error.get_or_insert(error);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shape_requires_socket_accounting_to_be_disabled() {
        assert!(has_nosocket("ro cgroup.memory=nobpf,nosocket"));
        assert!(!has_nosocket("ro other=cgroup.memory=nosocket"));
        assert!(!has_nosocket("ro cgroup.memory=not-nosocket"));
    }

    #[test]
    fn socket_sample_excludes_other_owners_and_overlapping_counters() {
        let output = "\
tcp ESTAB 1 2 local peer ino:10 skmem:(r4096,rb128000,t8192,tb64000,f512,w2048,o0,bl1024,d0)\n\
tcp ESTAB 0 0 local peer ino:20 skmem:(r16384,rb128000,t0,tb64000,f0,w0,o0,bl0,d0)\n\
udp UNCONN 0 0 local peer ino:30 skmem:(r1024,rb128000,t0,tb64000,f0,w0,o0,bl0,d0)";
        let client_inodes = ["10".into(), "30".into()].into_iter().collect();
        assert_eq!(socket_memory(output, &client_inodes), 7680);
    }
}
