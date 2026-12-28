//! The environment fingerprint recorded with every result.
//!
//! `strict` holds what must be identical for two results to be comparable:
//! the machine, the system, the power state, the CPU layout and the measurement
//! method. `info` holds context that is recorded but does not block a
//! comparison (toolchain, load average at the start, thermal state).

use crate::util::output;
#[cfg(target_os = "linux")]
use crate::util::read_trimmed;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Bumped whenever a change to the ruler makes old numbers incomparable.
pub const METHOD_VERSION: u32 = 1;

/// The fingerprint.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Fingerprint {
    /// Must match between compared results.
    pub strict: BTreeMap<String, String>,
    /// Recorded for context only.
    pub info: BTreeMap<String, String>,
}

impl Fingerprint {
    /// Keys whose strict values differ, with both values.
    pub fn differences(&self, other: &Self) -> Vec<(String, String, String)> {
        let missing = || "(missing)".to_owned();
        let mut keys: Vec<_> = self.strict.keys().chain(other.strict.keys()).collect();
        keys.sort();
        keys.dedup();
        keys.into_iter()
            .filter_map(|key| {
                let a = self.strict.get(key).cloned().unwrap_or_else(missing);
                let b = other.strict.get(key).cloned().unwrap_or_else(missing);
                (a != b).then(|| (key.clone(), a, b))
            })
            .collect()
    }
}

/// Collects the fingerprint of this machine. `extra` adds run-specific strict
/// entries (CPU pinning, profile, ruler build).
pub fn collect(extra: BTreeMap<String, String>) -> Fingerprint {
    let mut strict = BTreeMap::new();
    let mut info = BTreeMap::new();
    let put = |map: &mut BTreeMap<String, String>, key: &str, value: Option<String>| {
        map.insert(key.into(), value.unwrap_or_else(|| "unknown".into()));
    };
    put(&mut strict, "os", Some(std::env::consts::OS.into()));
    put(&mut strict, "arch", Some(std::env::consts::ARCH.into()));
    put(&mut strict, "kernel", output("uname", &["-sr"]));
    put(
        &mut strict,
        "logical_cpus",
        std::thread::available_parallelism()
            .ok()
            .map(|n| n.to_string()),
    );
    put(
        &mut strict,
        "method_version",
        Some(METHOD_VERSION.to_string()),
    );
    #[cfg(target_os = "macos")]
    {
        put(
            &mut strict,
            "os_version",
            output("sw_vers", &["-productVersion"]).map(|v| {
                match output("sw_vers", &["-buildVersion"]) {
                    Some(build) => format!("{v} ({build})"),
                    None => v,
                }
            }),
        );
        put(
            &mut strict,
            "machine",
            output("sysctl", &["-n", "hw.model"]),
        );
        put(
            &mut strict,
            "cpu",
            output("sysctl", &["-n", "machdep.cpu.brand_string"]),
        );
        put(
            &mut strict,
            "memory_bytes",
            output("sysctl", &["-n", "hw.memsize"]),
        );
        let batt = output("pmset", &["-g", "batt"]);
        put(
            &mut strict,
            "power_source",
            batt.as_deref()
                .and_then(|b| b.lines().next())
                .and_then(|line| line.split('\'').nth(1).map(str::to_owned)),
        );
        let pmset = output("pmset", &["-g"]).unwrap_or_default();
        put(
            &mut strict,
            "low_power_mode",
            pmset
                .lines()
                .find(|l| l.trim_start().starts_with("lowpowermode"))
                .and_then(|l| l.split_whitespace().nth(1).map(str::to_owned))
                .or(Some("unsupported".into())),
        );
        put(
            &mut strict,
            "virtualization",
            output("sysctl", &["-n", "kern.hv_vmm_present"]).map(|v| {
                if v == "1" {
                    "vm".to_owned()
                } else {
                    "none".to_owned()
                }
            }),
        );
        put(
            &mut info,
            "thermal",
            output("pmset", &["-g", "therm"]).map(|t| {
                t.lines()
                    .filter(|l| l.contains('='))
                    .map(str::trim)
                    .collect::<Vec<_>>()
                    .join("; ")
            }),
        );
        put(
            &mut info,
            "load_average",
            output("sysctl", &["-n", "vm.loadavg"]),
        );
    }
    #[cfg(target_os = "linux")]
    {
        let os_release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
        put(
            &mut strict,
            "os_version",
            os_release
                .lines()
                .find_map(|l| l.strip_prefix("PRETTY_NAME="))
                .map(|v| v.trim_matches('"').to_owned()),
        );
        put(
            &mut strict,
            "machine",
            read_trimmed("/sys/devices/virtual/dmi/id/product_name")
                .or_else(|| read_trimmed("/proc/device-tree/model")),
        );
        let cpuinfo = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
        let field = |name: &str| {
            cpuinfo.lines().find_map(|l| {
                let (key, value) = l.split_once(':')?;
                (key.trim() == name).then(|| value.trim().to_owned())
            })
        };
        put(
            &mut strict,
            "cpu",
            field("model name").or_else(|| {
                Some(format!(
                    "implementer {} part {}",
                    field("CPU implementer")?,
                    field("CPU part")?
                ))
            }),
        );
        put(
            &mut strict,
            "memory_bytes",
            std::fs::read_to_string("/proc/meminfo").ok().and_then(|m| {
                m.lines()
                    .find_map(|l| l.strip_prefix("MemTotal:"))
                    .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
                    .map(|kib| (kib * 1024).to_string())
            }),
        );
        put(&mut strict, "power_source", linux_power());
        put(
            &mut strict,
            "cpu_governor",
            read_trimmed("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor")
                .or(Some("none".into())),
        );
        put(
            &mut strict,
            "virtualization",
            output("systemd-detect-virt", &[]).or(Some("none".into())),
        );
        put(&mut info, "load_average", read_trimmed("/proc/loadavg"));
    }
    put(&mut info, "rustc", output("rustc", &["--version"]));
    strict.extend(extra);
    Fingerprint { strict, info }
}

#[cfg(target_os = "linux")]
fn linux_power() -> Option<String> {
    let entries = std::fs::read_dir("/sys/class/power_supply").ok()?;
    let mut sources = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let kind = std::fs::read_to_string(path.join("type")).unwrap_or_default();
        if kind.trim() == "Mains" {
            let online = std::fs::read_to_string(path.join("online")).unwrap_or_default();
            sources.push(if online.trim() == "1" {
                "AC"
            } else {
                "battery"
            });
        }
    }
    Some(
        sources
            .first()
            .copied()
            .unwrap_or("none reported")
            .to_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn differences_list_changed_and_missing_keys() {
        let mut a = Fingerprint::default();
        a.strict.insert("os".into(), "linux".into());
        a.strict.insert("cpus".into(), "8".into());
        let mut b = a.clone();
        assert!(a.differences(&b).is_empty());
        b.strict.insert("cpus".into(), "4".into());
        b.strict.insert("power".into(), "AC".into());
        b.info.insert("load".into(), "9".into());
        let d = a.differences(&b);
        assert_eq!(d.len(), 2);
        assert_eq!(d[0], ("cpus".into(), "8".into(), "4".into()));
        assert_eq!(d[1].1, "(missing)");
    }
}
