//! Fixed-time transfers. A fixed-size workload can end before the first credit update.
//! Run one isolated worker per sample so even the warm-up starts with a fresh tunnel.
use crate::{
    GuardArgs,
    adapter::{Adapter, Rivulet, SingBox},
    fetch, guard, pin, shape, tsubasa, util,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
    time::{Instant, SystemTime},
};

const PROTOCOLS: &[&str] = &[
    "raw",
    "direct",
    "vless",
    "vmess",
    "trojan",
    "ss",
    "ss2022",
    "anytls",
    "socks",
    "http",
    "naive-h2",
    "naive-h3",
    "hysteria2",
    "tuic",
    "trusttunnel-h2",
    "trusttunnel-h3",
    "tsubasa-streams",
    "tsubasa",
    "masque-h2",
    "masque-h3",
    "wireguard",
    "snell5",
    "snell6",
];
const WORKER: &str = include_str!("../scripts/bdp.py");

#[derive(Debug, clap::Args)]
#[command(
    after_long_help = "Run in an isolated Linux VM with Python 3.12+, iproute2, ethtool, util-linux,
OpenSSL and wireguard-tools. Run rivulet-ruler fetch --bdp before using peers.
Each sample warms up for 4 s and measures 10 s. Allow about 25 min for all.
Exit 3 marks an invalid run, including any flow with zero progress for all 10 s.

Wire utilization = wire rate in the tested direction / link capacity.
Transfer efficiency = received payload rate / wire rate in that direction.
Effective utilization = received payload rate / link capacity.
All ratios use rates. Reverse traffic is excluded. Queueing and bytes in flight
can put a sample slightly above 100%. Efficiency is n/a without wire traffic.

Examples:
  sudo rivulet-ruler bdp --protocols raw,direct
  sudo rivulet-ruler bdp --protocols tsubasa-streams,hysteria2 --flows 4
  sudo rivulet-ruler bdp --sing-box --protocols wireguard,tuic --rounds 2
  sudo rivulet-ruler bdp --baseline /path/to/previous/rivulet --rounds 3"
)]
pub struct Args {
    /// Comma-separated list or all (Snell on arm64 only). Use fetch --bdp for peers.
    /// raw, direct, vless, vmess, trojan, ss, ss2022, snell5, snell6, anytls, socks, http,
    /// naive-h2, naive-h3, hysteria2, tuic, trusttunnel-h2, trusttunnel-h3, tsubasa-streams,
    /// tsubasa (IP packets), masque-h2, masque-h3, wireguard.
    #[arg(long, value_delimiter = ',', default_value = "all")]
    protocols: Vec<String>,
    /// Existing release client. Defaults to target/release/rivulet.
    #[arg(long)]
    rivulet: Option<PathBuf>,
    /// Also run this release binary, alternating order between rounds.
    #[arg(long)]
    baseline: Option<PathBuf>,
    /// Compare with the verified sing-box fixture. With all, select only
    /// matched protocols. Uses normal memory settings for both clients.
    #[arg(long, conflicts_with_all = ["baseline", "shape"])]
    sing_box: bool,
    /// Base round trip in milliseconds, split equally over the two directions.
    #[arg(long, default_value_t = 180, value_parser = clap::value_parser!(u32).range(1..=1000))]
    rtt_ms: u32,
    /// Rate in Mbit/s in each direction. No injected loss.
    #[arg(long, default_value_t = 200, value_parser = clap::value_parser!(u32).range(1..=1000))]
    rate_mbps: u32,
    /// Concurrent TCP streams.
    #[arg(long, value_delimiter = ',', default_value = "1,4", value_parser = clap::value_parser!(u32).range(1..=64))]
    flows: Vec<u32>,
    /// Download, upload or both.
    #[arg(long, value_delimiter = ',', default_value = "down,up", value_parser = ["down","up"])]
    direction: Vec<String>,
    /// Raise TCP read and write ceilings in the isolated namespaces to 32 MiB.
    #[arg(long)]
    wide: bool,
    /// Model iOS transfer budgets. Tsubasa derives keys before the memory cap.
    #[arg(long, value_parser = ["ios"])]
    shape: Option<String>,
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
    rounds: u32,
    /// New JSON Lines file. Defaults to target/agent/ruler/bdp-<timestamp>.jsonl.
    #[arg(long)]
    out: Option<PathBuf>,
    #[command(flatten)]
    guard: GuardArgs,
}

fn protocols(names: &[String], sing_box: bool) -> Result<Vec<&str>, String> {
    let supported = |name: &str| {
        (!name.starts_with("snell") || cfg!(target_arch = "aarch64"))
            && (!sing_box
                || matches!(
                    name,
                    "raw"
                        | "direct"
                        | "wireguard"
                        | "snell6"
                        | "vless"
                        | "vmess"
                        | "trojan"
                        | "ss"
                        | "ss2022"
                        | "anytls"
                        | "socks"
                        | "http"
                        | "naive-h2"
                        | "hysteria2"
                        | "tuic"
                ))
    };
    if names == ["all"] {
        return Ok(PROTOCOLS.iter().copied().filter(|p| supported(p)).collect());
    }
    for name in names {
        if !PROTOCOLS.contains(&name.as_str()) || !supported(name) {
            return Err(format!(
                "unsupported protocol {name:?}; choose from {} (Snell needs arm64)",
                PROTOCOLS
                    .iter()
                    .copied()
                    .filter(|p| supported(p))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    Ok(names.iter().map(String::as_str).collect())
}

fn server(root: &Path, protocol: &str) -> Result<Option<PathBuf>, String> {
    Ok(Some(match protocol {
        "direct" | "raw" | "wireguard" => return Ok(None),
        "tsubasa" | "tsubasa-streams" => tsubasa::server_path(root)?,
        "snell5" => fetch::snell_server_path(root, fetch::SNELL_SERVERS[0].0),
        "snell6" => fetch::snell_server_path(root, fetch::SNELL_SERVERS[1].0),
        "masque-h2" | "masque-h3" => fetch::xray_path(root),
        "trusttunnel-h2" | "trusttunnel-h3" => {
            root.join(fetch::FIXTURES).join("trusttunnel_endpoint")
        }
        _ => fetch::sing_box_path(root),
    }))
}

#[derive(Serialize, Deserialize)]
struct Metrics {
    elapsed: f64,
    bytes_per_second: Vec<Vec<u64>>,
    wire_mbps: f64,
    drops: u64,
    #[serde(flatten)]
    diagnostics: BTreeMap<String, Value>,
}

#[derive(Debug, Serialize)]
struct Progress {
    mbps: f64,
    flow_mbps: Vec<f64>,
    slowest_mbps: f64,
    stalled_flows: usize,
    longest_idle_seconds: Vec<usize>,
    wire_utilization_pct: f64,
    transfer_efficiency_pct: Option<f64>,
    effective_utilization_pct: f64,
    // Original JSONL name for effective utilization.
    utilization_pct: f64,
    unused_mbps: f64,
    wire_overhead_mbps: f64,
}

fn measure(params: &Value) -> Result<Metrics, String> {
    let work = tempfile::Builder::new()
        .prefix(&guard::temp_prefix())
        .tempdir()
        .map_err(|e| e.to_string())?;
    let mut command = Command::new("timeout");
    command
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .current_dir(work.path())
        .args([
            "-k", "3", "75", "unshare", "--net", "--", "python3", "-I", "-c", WORKER,
        ])
        .arg(params.to_string());
    guard::mark(&mut command);
    let output = command
        .output()
        .map_err(|e| format!("start bdp worker: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "worker {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    serde_json::from_slice(&output.stdout).map_err(|e| format!("invalid bdp sample: {e}"))
}

// Only count complete seconds. A low average and a complete stall are different
// failures. Retain even a fully stalled stream in the throughput denominator.
fn progress(
    slices: &[Vec<u64>],
    flows: usize,
    elapsed: f64,
    capacity: f64,
    wire: f64,
) -> Result<Progress, String> {
    if slices.len() != 10 || slices.iter().any(|s| s.len() != flows) || elapsed <= 0.0 {
        return Err("incomplete bdp sample".into());
    }
    let mut totals = vec![0_u64; flows];
    let mut idle = vec![0; flows];
    let mut gaps = vec![0; flows];
    for slice in slices {
        for (i, &bytes) in slice.iter().enumerate() {
            totals[i] += bytes;
            idle[i] = if bytes == 0 { idle[i] + 1 } else { 0 };
            gaps[i] = gaps[i].max(idle[i]);
        }
    }
    let mbps = |bytes: u64| bytes as f64 * 8e-6 / elapsed;
    let total = mbps(totals.iter().sum());
    let effective = 100.0 * total / capacity;
    Ok(Progress {
        mbps: total,
        flow_mbps: totals.iter().copied().map(mbps).collect(),
        slowest_mbps: mbps(*totals.iter().min().ok_or("no flows")?),
        stalled_flows: totals.iter().filter(|&&n| n == 0).count(),
        longest_idle_seconds: gaps,
        wire_utilization_pct: 100.0 * wire / capacity,
        transfer_efficiency_pct: if wire > 0.0 {
            Some(100.0 * total / wire)
        } else {
            None
        },
        effective_utilization_pct: effective,
        utilization_pct: effective,
        unused_mbps: (capacity - wire).max(0.0),
        wire_overhead_mbps: wire - total,
    })
}

fn sample(params: &Value, flows: u32, rate: u32, row: &mut Value) -> Result<&'static str, String> {
    let data = measure(params)?;
    let rates = progress(
        &data.bytes_per_second,
        flows as usize,
        data.elapsed,
        rate.into(),
        data.wire_mbps,
    )?;
    let efficiency = rates
        .transfer_efficiency_pct
        .map_or_else(|| "n/a".to_owned(), |pct| format!("{pct:.1}%"));
    print!(
        "{:.2} Mbps, slowest {:.2} Mbps, wire {:.2} Mbps, wire utilization {:.1}%, transfer efficiency {efficiency}, effective utilization {:.1}%",
        rates.mbps,
        rates.slowest_mbps,
        data.wire_mbps,
        rates.wire_utilization_pct,
        rates.effective_utilization_pct,
    );
    row["metrics"] = json!(data);
    row["progress"] = json!(rates);
    Ok(if rates.stalled_flows > 0 {
        "stalled"
    } else if data.drops > 0 {
        "queue drops"
    } else {
        "ok"
    })
}

fn record(file: &mut File, row: &Value) -> Result<(), String> {
    writeln!(file, "{row}").map_err(|e| format!("write bdp result: {e}"))
}

pub fn run(args: Args) -> Result<ExitCode, String> {
    let protocols = protocols(&args.protocols, args.sing_box)?;
    if !rustix::process::geteuid().is_root() {
        return Err("bdp requires root in an isolated Linux VM".into());
    }
    if args.shape.is_some() {
        shape::check_socket_accounting()?;
    }
    let root = util::workspace_root();
    let mut guard = guard::Guard::acquire("bdp", guard::Kind::Performance, args.guard.options()?)?;
    let cpus = pin::plan(true);
    if !cpus.active() {
        return Err("bdp needs at least two CPUs".into());
    }
    let mut hashes = BTreeMap::new();
    let client = Rivulet::new(&root, args.rivulet, false)?;
    let mut binaries = vec![("rivulet", client.path().to_owned())];
    hashes.insert("rivulet".to_owned(), client.program().sha256.clone());
    if let Some(path) = args.baseline {
        let old = Rivulet::baseline(&root, path)?;
        binaries.push(("baseline", old.path().to_owned()));
        hashes.insert("baseline".to_owned(), old.program().sha256.clone());
    } else if args.sing_box {
        let other = SingBox::new(&root, None)?;
        binaries.push(("sing-box", other.path().to_owned()));
        hashes.insert("sing-box".to_owned(), other.program().sha256.clone());
        if protocols.contains(&"naive-h2") {
            let lib = fetch::cronet_path(&root);
            hashes.insert(
                util::display_path(&lib, &root),
                fetch::verify_installed(&lib)?,
            );
        }
    }
    for protocol in &protocols {
        if let Some(peer) = server(&root, protocol)? {
            let name = util::display_path(&peer, &root);
            if let std::collections::btree_map::Entry::Vacant(entry) = hashes.entry(name) {
                entry.insert(
                    fetch::verify_installed(&peer)
                        .map_err(|e| format!("{e}. For bdp use `rivulet-ruler fetch --bdp`"))?,
                );
            }
        }
    }
    let out = args.out.unwrap_or_else(|| {
        root.join("target/agent/ruler")
            .join(format!("bdp-{}.jsonl", util::compact(SystemTime::now())))
    });
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let mut file = File::create_new(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    eprintln!("bdp results: {}", out.display());
    let mut params = json!({
        "rtt_ms":args.rtt_ms,"rate_mbps":args.rate_mbps,"wide":args.wide,
        "shape":args.shape,"memory_max":rivulet_core::ios_shape::MEMORY_LIMIT,
        "memory_high":shape::MEMORY_HIGH, "client_cpus":pin::list(&cpus.client),
        "driver_cpus":pin::list(&cpus.driver), "warmup_seconds":4, "seconds":10,
    });
    if args.sing_box {
        params["sing_box_version"] = json!(fetch::SING_BOX_VERSION);
    }
    record(
        &mut file,
        &json!({"type":"environment","version":1,"settings":params,
        "arch":std::env::consts::ARCH,"kernel":util::output("uname",&["-r"]),
        "sha256":hashes,"worker":util::sha256(WORKER.as_bytes()), "protocols":protocols,
        "rounds":args.rounds,"flows":args.flows,"directions":args.direction}),
    )?;
    guard.wait_quiet()?;
    let mut failed = false;
    let mut count = 0;
    for round in 1..=args.rounds {
        // Alternate within a sweep and reverse each pair on the next sweep.
        let mut order = binaries.clone();
        for &protocol in &protocols {
            params["server"] = json!(server(&root, protocol)?);
            for direction in &args.direction {
                for &flows in &args.flows {
                    for (name, binary) in &order {
                        if protocol == "raw" && *name != "rivulet" {
                            continue;
                        }
                        let name = if protocol == "raw" { "kernel" } else { *name };
                        let label = format!("{round} {name} {protocol} {direction} x{flows}");
                        let mut row = json!({"type":"sample","round":round,"client":name,"protocol":protocol,"direction":direction,"flows":flows});
                        params["case"] = row.clone();
                        params["binary"] = json!(binary.canonicalize().map_err(|e| e.to_string())?);
                        let start = Instant::now();
                        print!("{label}: ");
                        let verdict = sample(&params, flows, args.rate_mbps, &mut row)
                            .unwrap_or_else(|error| {
                                print!("{error}");
                                row["error"] = json!(error);
                                "failed"
                            });
                        let disturbed = guard.judge(&label, start, Instant::now());
                        count += 1;
                        failed |= verdict != "ok";
                        println!(
                            " [{verdict}]{}",
                            if disturbed.is_some() {
                                " (disturbed)"
                            } else {
                                ""
                            }
                        );
                        row["status"] = json!(verdict);
                        row["disturbed"] = json!(disturbed);
                        record(&mut file, &row)?;
                    }
                    if protocol != "raw" {
                        order.reverse();
                    }
                }
            }
        }
        binaries.reverse();
    }
    let result = guard.finish(count, "samples");
    record(&mut file, &json!({"type":"guard","result":result}))?;
    if failed {
        return Ok(ExitCode::from(crate::EXIT_VOIDED));
    }
    Ok(crate::void_exit(result.void))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn comparison_only_selects_matching_transports() {
        let all = ["all".to_owned()];
        let paired = protocols(&all, true).unwrap();
        assert!(paired.contains(&"wireguard"));
        assert!(!paired.contains(&"naive-h3"));
        assert!(protocols(&["tsubasa".to_owned()], true).is_err());
        assert!(protocols(&all, false).unwrap().contains(&"tsubasa"));
    }

    #[test]
    fn distinguish_unused_capacity_from_transport_overhead() {
        let slices = vec![vec![10_000_000]; 10];
        let rates = progress(&slices, 1, 10.0, 200., 100.).unwrap();
        assert_eq!(rates.wire_utilization_pct, 50.);
        assert_eq!(rates.transfer_efficiency_pct, Some(80.));
        assert_eq!(rates.effective_utilization_pct, 40.);
        assert_eq!(rates.utilization_pct, rates.effective_utilization_pct);
        assert_eq!(rates.unused_mbps, 100.);
        assert_eq!(rates.wire_overhead_mbps, 20.);
        let busy = progress(&slices, 1, 10.0, 200., 201.).unwrap();
        assert!(busy.wire_utilization_pct > 100.);
        let idle = progress(&vec![vec![0]; 10], 1, 10.0, 200., 0.).unwrap();
        assert_eq!(idle.wire_utilization_pct, 0.);
        assert_eq!(idle.effective_utilization_pct, 0.);
        assert!(json!(idle)["transfer_efficiency_pct"].is_null());
    }

    #[test]
    fn aggregate_can_hide_starvation() {
        let slices = vec![vec![12_500_000, 0, 12_500_000, 0]; 10];
        let rates = progress(&slices, 4, 10.0, 200., 200.).unwrap();
        assert_eq!(rates.mbps, 200.0);
        assert_eq!(rates.stalled_flows, 2);
        assert_eq!(rates.longest_idle_seconds, [0, 10, 0, 10]);
        assert_eq!(rates.slowest_mbps, 0.0);
    }
    #[test]
    fn intermittent_idle_is_not_a_dead_flow() {
        let mut samples = vec![vec![1_000_000, 0]; 10];
        samples[3][1] = 2_000_000;
        assert_eq!(
            progress(&samples, 2, 10.0, 200., 10.)
                .unwrap()
                .longest_idle_seconds,
            [0, 6]
        );
        assert_eq!(
            progress(&samples, 2, 10.0, 200., 10.)
                .unwrap()
                .stalled_flows,
            0
        );
        assert!(progress(&samples[..9], 2, 9.0, 200., 10.).is_err());
        assert!(progress(&samples, 3, 10.0, 200., 10.).is_err());
    }
}
