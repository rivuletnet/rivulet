//! `rivulet-ruler`: the black-box performance ruler.
//!
//! ```text
//! load driver --SOCKS5--> [client under test] --direct--> target (echo / sink / source)
//! load driver --SOCKS5--> [client under test] ==protocol==> [fixed server] --> target
//! ```
//!
//! The driver and target share this process. Each client runs separately,
//! so process CPU and memory exclude the driver, target and fixed servers.
//! The TUN suite also estimates system-wide CPU attributable to the client.

mod adapter;
#[cfg(target_os = "linux")]
mod bdp;
mod driver;
mod fetch;
mod fingerprint;
mod guard;
mod insight;
mod link;
mod minimal;
mod pattern;
mod pin;
mod ports;
mod probe;
mod procstat;
mod profile;
mod protocols;
mod report;
// Only Linux runs the suite; elsewhere just the analysis is built (for
// `soak-report` and the tests).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod resilience;
mod rng;
mod run;
mod server;
mod shape;
mod socks;
mod stats;
mod tailscaled;
mod target;
#[cfg(target_os = "linux")]
mod tsnet;
mod tsubasa;
#[cfg(target_os = "macos")]
mod tun_buffers;
#[cfg(target_os = "linux")]
mod tunnet;
mod udp;
mod util;
#[cfg(target_os = "linux")]
mod wgnet;
mod wire;

use clap::{Args, Parser, Subcommand};
use profile::Suite;
use std::{net::SocketAddr, path::PathBuf, process::ExitCode};

/// Exit code when a run finished but voided samples (a client corrupted or lost data).
const EXIT_VOIDED: u8 = 3;
/// Exit code when `compare` refuses differing fingerprints.
const EXIT_REFUSED: u8 = 2;
/// Exit code when too many rounds were disturbed by background load.
const EXIT_DISTURBED: u8 = 4;

/// The measurement lock and the quiet-machine checks.
#[derive(Debug, Args)]
struct GuardArgs {
    /// Checks that may fail without holding the run back (still read and
    /// recorded): load, cpu, steal, memory, thermal, power, or all.
    #[arg(long, value_delimiter = ',', value_name = "CHECKS")]
    relax: Vec<String>,
    /// Longest wait for a quiet machine, for example 10m.
    #[arg(long, default_value = "10m", value_name = "DURATION")]
    quiet_timeout: String,
}

impl GuardArgs {
    fn options(&self) -> Result<guard::Options, String> {
        Ok(guard::Options {
            relax: guard::Check::parse_list(&self.relax)?,
            quiet_timeout: util::parse_duration(&self.quiet_timeout)?,
        })
    }
}

fn void_exit(why: Option<String>) -> ExitCode {
    match why {
        Some(why) => {
            eprintln!("the run is void: {why}");
            ExitCode::from(EXIT_DISTURBED)
        }
        None => ExitCode::SUCCESS,
    }
}

/// Black-box performance ruler for Rivulet and other proxy clients.
#[derive(Debug, Parser)]
#[command(name = "rivulet-ruler", version)]
struct Cli {
    /// Permit an authorized measurement on a physical Mac.
    #[arg(long, global = true)]
    allow_macos_host: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Verify diagnostics using labelled traffic and an isolated engine in this checkout.
    Insight {
        /// New directory for the measured replies, checks and summary.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Replay the same replies in the Apple client tests (macOS).
        #[arg(long)]
        apple: bool,
        /// Replay the same replies in Android unit tests (Android SDK and JDK).
        #[arg(long)]
        android: bool,
    },
    /// Sustained TCP throughput and per-flow progress on a high-BDP link (Linux root).
    #[cfg(target_os = "linux")]
    Bdp(bdp::Args),
    /// Measure the clients and write results to target/agent/ruler/<time stamp>/.
    Run {
        /// `quick` (under a minute) or `full` (a few minutes).
        #[arg(long, default_value = "quick")]
        profile: String,
        /// `direct` (plain forwarding), `socks` (through a SOCKS5 outbound to
        /// the ruler's minimal forwarder), `snell` (Snell v5 and v6
        /// `default` through the official snell-server, Linux arm64 only) or
        /// `shadowsocks` (2022 and AEAD through shadowsocks-rust's ssserver),
        /// `anytls` (through sing-box's anytls inbound), `vless` (through Xray),
        /// `hysteria2` (through the official server), `tsubasa` (IP packets)
        /// or `tsubasa-streams` (TCP streams) through the official Tsubasa
        /// server (Linux root, TCP workloads, `fetch --tsubasa`), or
        /// `tun` (root on Linux or macOS,
        /// direct on Linux, through a local SOCKS5 relay on macOS, and
        /// through Naive on both).
        #[arg(long, default_value = "direct")]
        suite: String,
        /// Simulate the client-to-server hop: lan, cross-border, lossy, wifi, mobile,
        /// or RTT_MS,JITTER_MS,LOSS_PERCENT,RATE_MBPS (0 for unlimited rate).
        #[arg(long, default_value = "lan")]
        link: link::Conditions,
        /// Model the iOS extension on Linux.
        #[arg(long, value_parser = ["ios"])]
        shape: Option<String>,
        /// Number of CPUs for the measured process in the iOS shape.
        #[arg(long, requires = "shape", value_parser = ["2", "4"])]
        shape_cpus: Option<String>,
        /// Advertise this many Mbit/s in both directions for Hysteria2 (Brutal).
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
        hy2_bandwidth: Option<u32>,
        /// Only these scenarios: ids such as `burst-idle` or
        /// `ss-2022/download-8`. `burst-idle` (a burst, then 15 s idle) is
        /// part of `full` only; naming it adds it to `quick`.
        #[arg(long, value_delimiter = ',')]
        scenarios: Vec<String>,
        /// Clients to measure, in order. The first also gets an A/A copy.
        /// Defaults to rivulet, sing-box, minimal and (Linux) min-splice for
        /// `direct`, rivulet and sing-box for protocol suites, plus xray for
        /// `vless` or hysteria for `hysteria2`. The Tsubasa suites use
        /// rivulet and yamabiko, plus meow for `tsubasa-streams`.
        /// The server and yamabiko default to the latest verified pair.
        /// To retest an older version, set RIVULET_TSUBASA_VERSION for both fetch and run.
        #[arg(long, value_delimiter = ',')]
        clients: Vec<String>,
        /// Override the number of rounds.
        #[arg(long)]
        rounds: Option<u32>,
        /// Scale every byte, request and connection count (results with
        /// different scales are not comparable).
        #[arg(long, default_value_t = 1.0)]
        scale: f64,
        /// Do not add the A/A copy of the first client (no noise estimate).
        #[arg(long)]
        no_aa: bool,
        /// Do not split CPUs between client and driver (Linux).
        #[arg(long)]
        no_pin: bool,
        /// Steer the WireGuard peer veth receive queues onto the driver's CPUs (Linux).
        #[arg(long, conflicts_with = "no_pin")]
        wg_peer_rps: bool,
        /// Rivulet executable to use instead of building the workspace's.
        #[arg(long, value_name = "PATH")]
        rivulet: Option<PathBuf>,
        /// An older Rivulet executable, measured in the same rounds as the
        /// client `baseline`: has this build become slower than that one?
        #[arg(long, value_name = "PATH")]
        baseline: Option<PathBuf>,
        /// Use the existing target/release/rivulet without running cargo build.
        #[arg(long)]
        no_build: bool,
        /// sing-box executable to use instead of the verified fixture.
        #[arg(long, value_name = "PATH")]
        sing_box: Option<PathBuf>,
        /// Select sing-box's TUN stack. Omit for the binary's own default.
        #[arg(long, value_parser = ["go", "system", "mixed", "gvisor"])]
        sing_box_tun_stack: Option<String>,
        /// Output directory.
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// Allow a debug build of the ruler (for tests only).
        #[arg(long, hide = true)]
        allow_debug: bool,
        /// Test hook: the minimal forwarder flips the byte at this offset.
        #[arg(long, hide = true)]
        corrupt_minimal_at: Option<u64>,
        #[command(flatten)]
        guard: GuardArgs,
    },
    /// Compare two results.json files: B against A.
    Compare {
        /// Baseline results.json (or its directory).
        a: PathBuf,
        /// New results.json (or its directory).
        b: PathBuf,
        /// Compare even if the environment fingerprints differ.
        #[arg(long)]
        force: bool,
        /// Also list the A/A copies.
        #[arg(long)]
        include_aa: bool,
    },
    /// Download and verify the pinned external programs into target/ruler/fixtures/.
    Fetch {
        /// Fetch only the Linux Tsubasa server, yamabiko and meow clients.
        /// Defaults to the latest verified server and yamabiko pair.
        /// To retest an older version, set RIVULET_TSUBASA_VERSION (e.g. 314.03)
        /// for both fetch and run.
        #[arg(long)]
        tsubasa: bool,
        /// Only the servers for the Linux bdp suite.
        #[arg(long, conflicts_with = "tsubasa")]
        bdp: bool,
    },
    /// Resilience suite (Linux, root): sleep, network changes, node failures,
    /// bad links and captive portals in network namespaces, Rivulet against
    /// sing-box through a Naive node.
    Resilience {
        /// `quick` (3 repetitions) or `full` (5); the run prints how long it
        /// will take before it starts.
        #[arg(long, default_value = "quick")]
        profile: String,
        /// Override the repetitions.
        #[arg(long)]
        reps: Option<u32>,
        /// Only these scenarios (comma-separated ids).
        #[arg(long, value_delimiter = ',')]
        scenarios: Vec<String>,
        /// Clients in order; the first is compared against the others and
        /// gets an A/A copy.
        #[arg(long, value_delimiter = ',', default_value = "rivulet,sing-box")]
        clients: Vec<String>,
        /// Accesses: socks, tun.
        #[arg(long, value_delimiter = ',', default_value = "socks,tun")]
        access: Vec<String>,
        /// No A/A copy (no noise estimate).
        #[arg(long)]
        no_aa: bool,
        /// Rivulet executable to use instead of building the workspace's.
        #[arg(long, value_name = "PATH")]
        rivulet: Option<PathBuf>,
        /// Use the existing target/release/rivulet without running cargo build.
        #[arg(long)]
        no_build: bool,
        /// sing-box executable (client and node) instead of the verified fixture.
        #[arg(long, value_name = "PATH")]
        sing_box: Option<PathBuf>,
        /// Output directory.
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// Save Rivulet insight replies beside the probe results after each trial.
        #[arg(long)]
        insight: bool,
        /// Continue an interrupted run in this directory.
        #[arg(long, value_name = "DIR")]
        resume: Option<PathBuf>,
        #[command(flatten)]
        guard: GuardArgs,
    },
    /// Long run (Linux, root): one client under steady traffic, sampling
    /// memory, file descriptors and threads, then a growth verdict.
    Soak {
        /// `rivulet` or `sing-box`.
        #[arg(long, default_value = "rivulet")]
        client: String,
        /// `socks` or `tun`.
        #[arg(long, default_value = "socks")]
        access: String,
        /// How long, for example 1h or 3d.
        #[arg(long, default_value = "1h")]
        duration: String,
        /// Pause between samples.
        #[arg(long, default_value = "60s")]
        every: String,
        /// Left out of the trend at the start.
        #[arg(long, default_value = "5m")]
        warmup: String,
        /// Rivulet executable to use instead of building the workspace's.
        #[arg(long, value_name = "PATH")]
        rivulet: Option<PathBuf>,
        /// Use the existing target/release/rivulet without running cargo build.
        #[arg(long)]
        no_build: bool,
        /// sing-box executable instead of the verified fixture.
        #[arg(long, value_name = "PATH")]
        sing_box: Option<PathBuf>,
        /// Output directory.
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
        #[command(flatten)]
        guard: GuardArgs,
    },
    /// Remove what interrupted runs left behind: their programs, network
    /// namespaces (root) and temporary directories.
    Cleanup,
    /// Report on a soak run, also while it is still going.
    SoakReport {
        /// The soak's output directory.
        dir: PathBuf,
        /// Left out of the trend at the start.
        #[arg(long, default_value = "5m")]
        warmup: String,
    },
    /// Continuous HTTP client: a fresh connection every interval plus
    /// keep-alive connections; JSON lines on standard output.
    Probe {
        /// SOCKS5 proxy; without it, connect directly (through a TUN).
        #[arg(long)]
        socks: Option<SocketAddr>,
        /// HTTP host.
        #[arg(long)]
        host: String,
        /// HTTP port.
        #[arg(long, default_value_t = 80)]
        port: u16,
        /// Request path.
        #[arg(long, default_value = "/")]
        path: String,
        /// Text the body must contain (otherwise any 2xx passes).
        #[arg(long)]
        expect: Option<String>,
        /// Milliseconds between fresh connections.
        #[arg(long, default_value_t = 100)]
        interval_ms: u64,
        /// Keep-alive connections.
        #[arg(long, default_value_t = 4)]
        long: u32,
        /// Milliseconds between round trips on keep-alive connections.
        #[arg(long, default_value_t = 1000)]
        long_interval_ms: u64,
        /// Limit for one fresh-connection request in milliseconds.
        #[arg(long, default_value_t = 5000)]
        timeout_ms: u64,
        /// Stop after this many seconds (default: on `stop` or end of input).
        #[arg(long)]
        duration_s: Option<u64>,
        /// Every this many fresh connections, download `--bulk-bytes`.
        #[arg(long, default_value_t = 0)]
        bulk_every: u64,
        /// Size of bulk downloads (`GET /bytes/<n>`).
        #[arg(long, default_value_t = 1 << 20)]
        bulk_bytes: u64,
    },
    /// Find sleeps (gaps) in probe output and report how requests recovered
    /// after each wake.
    ProbeReport {
        /// Probe output (JSON lines).
        file: PathBuf,
        /// A gap between fresh requests longer than this is a sleep.
        #[arg(long, default_value_t = 5)]
        gap_s: u64,
    },
    /// Internal: run the minimal forwarder (started by `run`).
    #[command(hide = true)]
    Minimal {
        /// SOCKS5 listen address.
        #[arg(long)]
        listen: SocketAddr,
        /// Test hook: flip the byte at this offset of each direction.
        #[arg(long)]
        corrupt_at: Option<u64>,
        /// Relay with `splice` instead of user-space copies (Linux).
        #[arg(long)]
        splice: bool,
        /// Connect to this address (with the requested port) whatever
        /// address the request names.
        #[arg(long)]
        redirect: Option<std::net::IpAddr>,
    },
}

fn load(path: PathBuf) -> Result<report::Results, String> {
    let path = if path.is_dir() {
        path.join("results.json")
    } else {
        path
    };
    let text =
        std::fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("parse {}: {e}", path.display()))
}

fn main() -> ExitCode {
    let Cli {
        allow_macos_host,
        command,
    } = Cli::parse();
    let measures = match &command {
        #[cfg(target_os = "linux")]
        Command::Bdp(_) => true,
        Command::Run { .. }
        | Command::Resilience { .. }
        | Command::Soak { .. }
        | Command::Probe { .. }
        | Command::Minimal { .. } => true,
        Command::Insight { .. }
        | Command::Compare { .. }
        | Command::Fetch { .. }
        | Command::Cleanup
        | Command::SoakReport { .. }
        | Command::ProbeReport { .. } => false,
    };
    if measures && let Err(message) = guard::host::check(allow_macos_host) {
        eprintln!("rivulet-ruler: {message}");
        return ExitCode::FAILURE;
    }
    let result = match command {
        #[cfg(target_os = "linux")]
        Command::Bdp(args) => bdp::run(args),
        Command::Insight { out, apple, android } => insight::run(out, apple, android).map(|()| ExitCode::SUCCESS),
        Command::Run {
            profile,
            suite,
            link,
            shape,
            shape_cpus,
            hy2_bandwidth,
            scenarios,
            clients,
            rounds,
            scale,
            no_aa,
            no_pin,
            wg_peer_rps,
            rivulet,
            baseline,
            no_build,
            sing_box,
            sing_box_tun_stack,
            out,
            allow_debug,
            corrupt_minimal_at,
            guard,
        } => Suite::parse(&suite)
            .and_then(|suite| {
                let clients = if clients.is_empty() {
                    suite
                        .default_clients()
                        .split(',')
                        .map(str::to_owned)
                        .collect()
                } else {
                    clients
                };
                run::run(run::RunOptions {
                    allow_macos_host,
                    profile,
                    suite,
                    link,
                    shape_cpus: shape.map(|_| if shape_cpus.as_deref() == Some("4") { 4 } else { 2 }),
                    hy2_bandwidth,
                    scenarios,
                    rounds,
                    scale,
                    clients,
                    aa: !no_aa,
                    pin: !no_pin,
                    wg_peer_rps,
                    rivulet,
                    baseline,
                    build: !no_build,
                    sing_box,
                    sing_box_tun_stack,
                    out,
                    allow_debug,
                    corrupt_minimal_at,
                    guard: guard.options()?,
                })
            })
            .map(|outcome| {
                if outcome.integrity_failures > 0 {
                    eprintln!(
                        "{} samples were voided: a client did not deliver every byte intact",
                        outcome.integrity_failures
                    );
                }
                if outcome.other_failures > 0 {
                    eprintln!(
                        "{} samples were voided by connection, environment or other operational failures",
                        outcome.other_failures
                    );
                }
                if outcome.void.is_some() {
                    void_exit(outcome.void)
                } else if outcome.integrity_failures > 0 {
                    ExitCode::from(EXIT_VOIDED)
                } else if outcome.other_failures > 0 {
                    ExitCode::FAILURE
                } else {
                    ExitCode::SUCCESS
                }
            }),
        Command::Compare {
            a,
            b,
            force,
            include_aa,
        } => (|| {
            let (a, b) = (load(a)?, load(b)?);
            match report::compare(&a, &b, force, include_aa) {
                Ok(comparison) => {
                    print!("{}", comparison.text);
                    if comparison.forced {
                        eprintln!(
                            "warning: forced comparison of results from different environments"
                        );
                    }
                    Ok(ExitCode::SUCCESS)
                }
                Err(message) if message.starts_with("refusing") => {
                    eprintln!("{message}");
                    Ok(ExitCode::from(EXIT_REFUSED))
                }
                Err(message) => Err(message),
            }
        })(),
        Command::Fetch { bdp: true, .. } => fetch::bdp(&util::workspace_root()).map(|()| ExitCode::SUCCESS),
        Command::Fetch { tsubasa: true, .. } => tsubasa::fetch(&util::workspace_root()).map(|()| ExitCode::SUCCESS),
        Command::Fetch { tsubasa: false, .. } => fetch::fetch(&util::workspace_root()).map(|()| ExitCode::SUCCESS),
        Command::Cleanup => {
            let removed = guard::cleanup::leftovers();
            println!(
                "{}",
                removed
                    .describe()
                    .unwrap_or_else(|| "nothing left behind by earlier runs".into())
            );
            Ok(if removed.problems.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        #[cfg(target_os = "linux")]
        Command::Resilience {
            profile,
            reps,
            scenarios,
            clients,
            access,
            no_aa,
            rivulet,
            no_build,
            sing_box,
            out,
            resume,
            insight,
            guard,
        } => access
            .iter()
            .map(|a| resilience::scenario::Access::parse(a))
            .collect::<Result<Vec<_>, _>>()
            .and_then(|accesses| {
                resilience::run(resilience::Options {
                    guard: guard.options()?,
                    profile,
                    reps,
                    scenarios,
                    clients,
                    accesses,
                    aa: !no_aa,
                    rivulet,
                    build: !no_build,
                    sing_box,
                    out,
                    resume,
                    insight,
                })
            })
            .map(void_exit),
        #[cfg(target_os = "linux")]
        Command::Soak {
            client,
            access,
            duration,
            every,
            warmup,
            rivulet,
            no_build,
            sing_box,
            out,
            guard,
        } => (|| {
            resilience::soak::run(resilience::soak::Options {
                guard: guard.options()?,
                client,
                access: resilience::scenario::Access::parse(&access)?,
                duration: util::parse_duration(&duration)?,
                every: util::parse_duration(&every)?,
                warmup: util::parse_duration(&warmup)?,
                rivulet,
                build: !no_build,
                sing_box,
                out,
            })
        })()
        .map(|()| ExitCode::SUCCESS),
        #[cfg(not(target_os = "linux"))]
        Command::Resilience { .. } | Command::Soak { .. } => {
            Err("the resilience suite and soak need Linux network namespaces".into())
        }
        Command::SoakReport { dir, warmup } => (|| {
            let (samples, header) = resilience::soak::load(&dir)?;
            let warmup = util::parse_duration(&warmup)?;
            print!(
                "{}",
                resilience::soak::report(&samples, warmup.as_secs_f64(), &header)
            );
            Ok(ExitCode::SUCCESS)
        })(),
        Command::Probe {
            socks,
            host,
            port,
            path,
            expect,
            interval_ms,
            long,
            long_interval_ms,
            timeout_ms,
            duration_s,
            bulk_every,
            bulk_bytes,
        } => probe::run(probe::ProbeOptions {
            socks,
            host,
            port,
            path,
            expect,
            interval: std::time::Duration::from_millis(interval_ms.max(1)),
            long,
            long_interval: std::time::Duration::from_millis(long_interval_ms),
            timeout: std::time::Duration::from_millis(timeout_ms),
            duration: duration_s.map(std::time::Duration::from_secs),
            bulk_every,
            bulk_bytes,
        })
        .map(|()| ExitCode::SUCCESS),
        Command::ProbeReport { file, gap_s } => std::fs::read_to_string(&file)
            .map_err(|e| format!("read {}: {e}", file.display()))
            .map(|text| {
                print!("{}", probe::wake_report(&probe::parse(&text), gap_s));
                ExitCode::SUCCESS
            }),
        Command::Minimal {
            listen,
            corrupt_at,
            splice,
            redirect,
        } => minimal::run(listen, corrupt_at, splice, redirect).map(|()| ExitCode::SUCCESS),
    };
    // Stopped by a signal: what failed meanwhile was the cleanup stopping
    // the programs. The handler exits once it is done.
    while guard::stopping() {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    result.unwrap_or_else(|message| {
        eprintln!("rivulet-ruler: {message}");
        ExitCode::FAILURE
    })
}
