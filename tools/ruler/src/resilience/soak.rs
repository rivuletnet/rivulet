//! `rivulet-ruler soak`: one client under steady traffic for hours or days,
//! sampling its memory, file descriptors and threads (plus Rivulet's own
//! `stats.get`), then telling whether any of them keeps growing.
//!
//! The network is the resilience suite's, without faults. The probe runs
//! the whole time (a fresh connection every 100 ms, keep-alive connections,
//! and every tenth fresh connection downloads 1 MiB). Samples are appended
//! to `soak.jsonl` as they are taken, so `soak-report` can analyze a run
//! that is still going or was cut short.

use crate::stats::median;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt::Write as _};

/// One sample.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SoakSample {
    /// Seconds since the client started.
    pub t_s: f64,
    /// Values by series name.
    pub values: BTreeMap<String, f64>,
}

/// The trend of one series.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Trend {
    /// Series name.
    pub series: String,
    /// Median of the first quarter (after the warm-up).
    pub first: f64,
    /// Median of the last quarter.
    pub last: f64,
    /// Least-squares slope per hour.
    pub slope_per_hour: f64,
    /// Whether it keeps growing: the last quarter is above the first by
    /// more than the tolerance, and so is the fitted line.
    pub growing: bool,
}

/// Background share counted as busy in the report (the reliability
/// threshold of the guard).
const BUSY_BACKGROUND: f64 = 0.5;

/// Series that are judged, with the absolute growth tolerated.
const SERIES: [(&str, f64); 5] = [
    ("rss_kib", 2048.0),
    ("fds", 8.0),
    ("threads", 2.0),
    ("active_flows", 16.0),
    ("resident_kib", 2048.0),
];

/// Trends of the judged series. The first `warmup_s` are left out.
pub fn trends(samples: &[SoakSample], warmup_s: f64) -> Vec<Trend> {
    let kept: Vec<&SoakSample> = samples.iter().filter(|s| s.t_s >= warmup_s).collect();
    let mut out = Vec::new();
    for (series, tolerance) in SERIES {
        let points: Vec<(f64, f64)> = kept
            .iter()
            .filter_map(|s| s.values.get(series).map(|v| (s.t_s, *v)))
            .collect();
        if points.len() < 8 {
            continue;
        }
        let quarter = points.len() / 4;
        let first = median(&points[..quarter].iter().map(|p| p.1).collect::<Vec<_>>());
        let last = median(
            &points[points.len() - quarter..]
                .iter()
                .map(|p| p.1)
                .collect::<Vec<_>>(),
        );
        let n = points.len() as f64;
        let mx = points.iter().map(|p| p.0).sum::<f64>() / n;
        let my = points.iter().map(|p| p.1).sum::<f64>() / n;
        let sxx: f64 = points.iter().map(|p| (p.0 - mx).powi(2)).sum();
        let sxy: f64 = points.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
        let slope = if sxx > 0.0 { sxy / sxx } else { 0.0 };
        let span = points.last().expect("points").0 - points[0].0;
        let allowed = tolerance.max(first.abs() * 0.05);
        let growing = last - first > allowed && slope * span > allowed;
        out.push(Trend {
            series: series.into(),
            first,
            last,
            slope_per_hour: slope * 3600.0,
            growing,
        });
    }
    out
}

/// A short report of a soak run.
pub fn report(samples: &[SoakSample], warmup_s: f64, header: &str) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "{header}");
    let span = samples.last().map_or(0.0, |l| l.t_s);
    let total = |key: &str| {
        samples
            .iter()
            .filter_map(|x| x.values.get(key))
            .sum::<f64>()
    };
    let _ = writeln!(
        s,
        "{} samples over {:.1} h; probe requests ok {}, failed {}",
        samples.len(),
        span / 3600.0,
        total("requests_ok"),
        total("requests_failed")
    );
    let background: Vec<f64> = samples
        .iter()
        .filter_map(|x| x.values.get("background_cpu").copied())
        .collect();
    if !background.is_empty() {
        let busy = background.iter().filter(|&&b| b > BUSY_BACKGROUND).count();
        let _ = writeln!(
            s,
            "other processes: median {:.0}%, at most {:.0}% of the CPUs; {busy} samples above {:.0}% (recorded, not left out: memory and descriptors do not depend on it)",
            median(&background) * 100.0,
            background.iter().copied().fold(0.0, f64::max) * 100.0,
            BUSY_BACKGROUND * 100.0
        );
    }
    let trends = trends(samples, warmup_s);
    if trends.is_empty() {
        let _ = writeln!(s, "too few samples after the warm-up for a trend");
    }
    let _ = writeln!(
        s,
        "{:<14} {:>12} {:>12} {:>14}  verdict",
        "series", "first 1/4", "last 1/4", "slope per h"
    );
    for t in &trends {
        let _ = writeln!(
            s,
            "{:<14} {:>12.0} {:>12.0} {:>14.1}  {}",
            t.series,
            t.first,
            t.last,
            t.slope_per_hour,
            if t.growing { "GROWING" } else { "stable" }
        );
    }
    s
}

#[cfg(target_os = "linux")]
pub use linux::{Options, run};

#[cfg(target_os = "linux")]
mod linux {
    use super::{SoakSample, report};
    use crate::{
        adapter::{Adapter as _, Rivulet, SingBox},
        fetch,
        probe::{self, Record},
        procstat,
        resilience::{
            netns::{self, Topology},
            scenario::{Access, DNS_TTL_S},
            services::{self, DnsMode, SITE_NAME, SITE_TOKEN},
            subjects::{self, Kind},
        },
        util,
    };
    use std::{
        collections::BTreeMap,
        fs,
        io::{BufRead as _, BufReader, Write as _},
        path::PathBuf,
        process::{Command, Stdio},
        sync::{Arc, Mutex},
        time::{Duration, Instant, SystemTime},
    };

    /// Options of `soak`.
    #[derive(Debug, Clone)]
    pub struct Options {
        /// `rivulet` or `sing-box`.
        pub client: String,
        /// Access.
        pub access: Access,
        /// How long.
        pub duration: Duration,
        /// Pause between samples.
        pub every: Duration,
        /// Left out of the trend.
        pub warmup: Duration,
        /// Rivulet executable instead of the workspace build.
        pub rivulet: Option<PathBuf>,
        /// Build the workspace's rivulet first.
        pub build: bool,
        /// sing-box executable.
        pub sing_box: Option<PathBuf>,
        /// Output directory.
        pub out: Option<PathBuf>,
        /// Lock and quiet-machine checks.
        pub guard: crate::guard::Options,
    }

    fn fds(pid: u32) -> Option<f64> {
        fs::read_dir(format!("/proc/{pid}/fd"))
            .ok()
            .map(|d| d.count() as f64)
    }

    /// Runs the soak and prints the report.
    pub fn run(options: Options) -> Result<(), String> {
        if !rustix::process::geteuid().is_root() {
            return Err(
                "soak builds network namespaces and needs root; run it with sudo -E".into(),
            );
        }
        let root = util::workspace_root();
        let mut guard = crate::guard::Guard::acquire(
            &format!(
                "soak {} for {} s",
                options.client,
                options.duration.as_secs()
            ),
            crate::guard::Kind::Reliability,
            options.guard.clone(),
        )?;
        let started = SystemTime::now();
        let out = options.out.clone().unwrap_or_else(|| {
            root.join("target/agent/ruler")
                .join(format!("soak-{}", util::compact(started)))
        });
        if options.client == "rivulet" {
            util::check_control_socket(&out.join("work/client"))?;
        }
        // A second soak in the same directory would rewrite the node's
        // certificate under the first one (it reloads changed files).
        if out.join("soak.jsonl").exists() {
            return Err(format!(
                "{} already holds a soak; pick another --out",
                out.display()
            ));
        }
        for dir in ["work/node", "work/client", "work/pki"] {
            fs::create_dir_all(out.join(dir))
                .map_err(|e| format!("create {}: {e}", out.display()))?;
        }
        let sing_box = SingBox::new(&root, options.sing_box.clone())?;
        if options.sing_box.is_none() {
            fetch::verify_installed(&fetch::cronet_path(&root))?;
        }
        let (kind, program, version) = match options.client.as_str() {
            "rivulet" => {
                let r = Rivulet::new(&root, options.rivulet.clone(), options.build)?;
                (Kind::Rivulet, r.path().to_owned(), r.program().clone())
            }
            "sing-box" => (
                Kind::SingBox,
                sing_box.path().to_owned(),
                sing_box.program().clone(),
            ),
            other => return Err(format!("unknown client {other:?}; use rivulet or sing-box")),
        };
        guard.wait_quiet()?;
        let pki = subjects::pki(&out.join("work/pki"))?;
        let topology = Topology::build(&netns::id(0))?;
        let _site = services::site(&topology.site)?;
        let _router = services::router(&topology.isp, Arc::new(DnsMode::default()), DNS_TTL_S, 10)?;
        let mut node = subjects::start_node(
            &topology,
            sing_box.path(),
            &pki,
            &out.join("work/node"),
            &out.join("node.log"),
        )?;
        let node_addr = format!("{}:443", netns::addr::NODE)
            .parse()
            .expect("address");
        subjects::wait_for(&mut node, Duration::from_secs(15), || {
            if subjects::listening(&topology.isp, node_addr) {
                Ok(())
            } else {
                Err("node not listening".into())
            }
        })?;
        let work = out.join("work/client");
        let mut client = subjects::start_client(
            &topology,
            kind,
            options.access,
            &program,
            &pki.ca_pem,
            &work,
            &out.join("client.log"),
        )?;
        subjects::wait_for(&mut client, Duration::from_secs(30), || {
            subjects::check_path(&topology, options.access)
        })?;
        let began = Instant::now();
        let ruler = std::env::current_exe().map_err(|e| format!("current executable: {e}"))?;
        let mut command = topology.exec_in(&topology.client, &ruler.display().to_string());
        command
            .args([
                "probe", "--host", SITE_NAME, "--port", "80", "--expect", SITE_TOKEN,
            ])
            .args(["--bulk-every", "10", "--bulk-bytes", "1048576"]);
        if options.access == Access::Socks {
            command.args(["--socks", subjects::SOCKS]);
        }
        let mut probe = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("start probe: {e}"))?;
        let counts = Arc::new(Mutex::new((0u64, 0u64)));
        {
            let counts = counts.clone();
            let stdout = probe.stdout.take().expect("piped");
            let mut raw = fs::File::create(out.join("probe-failures.jsonl"))
                .map_err(|e| format!("create probe log: {e}"))?;
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    if let Some(Record::Request { ok, .. }) = probe::parse(&line).first() {
                        let mut c = counts.lock().expect("lock");
                        if *ok {
                            c.0 += 1;
                        } else {
                            c.1 += 1;
                            let _ = writeln!(raw, "{line}");
                        }
                    }
                }
            });
        }
        let header = format!(
            "soak {} {} ({}) over {}",
            options.client,
            version.version,
            version.build.get("git").cloned().unwrap_or_default(),
            options.access.name()
        );
        let _ = fs::write(out.join("header.txt"), &header);
        let samples_path = out.join("soak.jsonl");
        let mut file = fs::File::create(&samples_path)
            .map_err(|e| format!("create {}: {e}", samples_path.display()))?;
        let mut samples = Vec::new();
        eprintln!(
            "soak: sampling every {} s for {} s into {}",
            options.every.as_secs(),
            options.duration.as_secs(),
            util::display_path(&samples_path, &root)
        );
        eprintln!(
            "soak: ends in {}",
            util::minutes(options.duration.as_secs_f64())
        );
        while began.elapsed() < options.duration {
            let sample_began = Instant::now();
            std::thread::sleep(options.every);
            if !client.alive() {
                return Err("the client exited during the soak".into());
            }
            let mut values = BTreeMap::new();
            if let Ok(m) = procstat::memory(client.pid) {
                values.insert("rss_kib".to_owned(), m.rss_kib as f64);
            }
            if let Some(n) = fds(client.pid) {
                values.insert("fds".to_owned(), n);
            }
            if let Some(n) = procstat::threads(client.pid) {
                values.insert("threads".to_owned(), n as f64);
            }
            if let Ok(cpu) = procstat::cpu(client.pid) {
                values.insert("cpu_s".to_owned(), cpu.total_ns() as f64 / 1e9);
            }
            if kind == Kind::Rivulet {
                let mut stats = Command::new(&program);
                subjects::rivulet_dirs(&mut stats, &work);
                if let Ok(o) = stats.args(["--json", "insight", "traffic"]).output()
                    && let Ok(reply) = serde_json::from_slice::<serde_json::Value>(&o.stdout)
                {
                    // A kernel from before `--json` printed only the result.
                    let v = reply.get("result").unwrap_or(&reply);
                    for (key, name) in [
                        ("active_flows", "active_flows"),
                        ("resident_bytes", "resident_kib"),
                    ] {
                        if let Some(x) = v[key].as_f64() {
                            let x = if key == "resident_bytes" {
                                x / 1024.0
                            } else {
                                x
                            };
                            values.insert(name.to_owned(), x);
                        }
                    }
                }
            }
            let background = guard.background(sample_began, Instant::now());
            if background.n > 0 {
                values.insert("background_cpu".to_owned(), background.mean);
            }
            let (ok, failed) = std::mem::take(&mut *counts.lock().expect("lock"));
            values.insert("requests_ok".to_owned(), ok as f64);
            values.insert("requests_failed".to_owned(), failed as f64);
            let sample = SoakSample {
                t_s: began.elapsed().as_secs_f64(),
                values,
            };
            let _ = writeln!(file, "{}", serde_json::to_string(&sample).expect("JSON"));
            let _ = file.sync_data();
            samples.push(sample);
        }
        if let Some(mut stdin) = probe.stdin.take() {
            let _ = writeln!(stdin, "stop");
        }
        let _ = probe.wait();
        client.stop(Duration::from_secs(5));
        node.stop(Duration::from_secs(5));
        let text = report(&samples, options.warmup.as_secs_f64(), &header);
        let _ = fs::write(out.join("summary.txt"), &text);
        print!("{text}");
        Ok(())
    }
}

/// Reads `soak.jsonl` from a run directory.
pub fn load(dir: &std::path::Path) -> Result<(Vec<SoakSample>, String), String> {
    let path = dir.join("soak.jsonl");
    let text =
        std::fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let header = std::fs::read_to_string(dir.join("header.txt"))
        .unwrap_or_else(|_| format!("soak {}", dir.display()));
    Ok((
        text.lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect(),
        header,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn samples(f: impl Fn(f64) -> f64) -> Vec<SoakSample> {
        (0..60)
            .map(|i| {
                let t = f64::from(i) * 60.0;
                SoakSample {
                    t_s: t,
                    values: BTreeMap::from([
                        ("rss_kib".to_owned(), f(t)),
                        ("fds".to_owned(), 20.0 + f64::from(i % 3)),
                    ]),
                }
            })
            .collect()
    }

    #[test]
    fn growth_is_detected_and_noise_is_not() {
        let leaking = samples(|t| 10_000.0 + t * 2.0);
        let t = trends(&leaking, 300.0);
        let rss = t.iter().find(|t| t.series == "rss_kib").unwrap();
        assert!(rss.growing, "{rss:?}");
        assert!((rss.slope_per_hour - 7200.0).abs() < 1.0);
        let fds = t.iter().find(|t| t.series == "fds").unwrap();
        assert!(!fds.growing, "{fds:?}");
        let flat = samples(|t| 10_000.0 + (t / 60.0 % 5.0) * 100.0);
        assert!(!trends(&flat, 300.0)[0].growing);
        let text = report(&leaking, 300.0, "soak test");
        assert!(text.contains("GROWING"), "{text}");
    }
}
