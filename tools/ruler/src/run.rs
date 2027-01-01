//! `rivulet-ruler run`: start the clients, interleave the samples, write results.

use crate::{
    adapter::{Adapter, BASELINE, Inbound, Minimal, Rivulet, SingBox},
    driver::{self, SocketFactory, Via},
    fingerprint,
    guard::{self, Guard},
    link::{self, Conditions},
    pin::{self, Pinning},
    ports::PortBudget,
    procstat::{self, HostCpuSample, HostCpuWindow},
    profile::{Direction, Link, Profile, Protocol, Route, Scenario, Suite, UdpPath, Workload},
    report::{self, ClientInfo, Results, Sample, ToolInfo},
    server::{self, FixedServer, Upstream},
    target::Target,
    udp, util,
    wire::Op,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write as _,
    net::{Ipv4Addr, SocketAddr, TcpListener},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
/// How long a client may take to become ready.
const READY_TIMEOUT: Duration = Duration::from_secs(15);
/// Pause after readiness before reading idle memory.
const SETTLE: Duration = Duration::from_millis(300);
/// Pause with many connections open before reading memory.
const HOLD_SETTLE: Duration = Duration::from_millis(300);

/// Options of `run`.
#[derive(Debug, Clone)]
pub struct RunOptions {
    pub allow_macos_host: bool,
    /// `quick` or `full`.
    pub profile: String,
    /// The scenarios to measure.
    pub suite: Suite,
    /// Conditions on the client-to-server hop.
    pub link: Conditions,
    pub shape_cpus: Option<usize>,
    /// Advertised Hysteria2 upload and download bandwidth in Mbit/s.
    pub hy2_bandwidth: Option<u32>,
    /// Only these scenarios (ids, or ids without the route prefix); all
    /// when empty.
    pub scenarios: Vec<String>,
    /// Overrides the profile's rounds.
    pub rounds: Option<u32>,
    /// Scales all sizes and counts.
    pub scale: f64,
    /// Client kinds in order.
    pub clients: Vec<String>,
    /// Add an A/A copy of the first client.
    pub aa: bool,
    /// Pin CPUs where supported.
    pub pin: bool,
    /// Enable peer veth RPS on the driver CPUs for the WireGuard suite.
    pub wg_peer_rps: bool,
    /// Rivulet executable instead of the workspace build.
    pub rivulet: Option<PathBuf>,
    /// An older Rivulet executable to interleave with the current one.
    pub baseline: Option<PathBuf>,
    /// Build the workspace's rivulet first.
    pub build: bool,
    /// sing-box executable instead of the verified fixture.
    pub sing_box: Option<PathBuf>,
    /// Explicit sing-box TUN stack, if requested.
    pub sing_box_tun_stack: Option<String>,
    /// Output directory instead of `target/agent/ruler/<time stamp>`.
    pub out: Option<PathBuf>,
    /// Allow a debug build of the ruler (its driver would be the bottleneck).
    pub allow_debug: bool,
    /// Test hook: the minimal forwarder corrupts the byte at this offset.
    pub corrupt_minimal_at: Option<u64>,
    /// Lock and quiet-machine checks.
    pub guard: guard::Options,
}

/// Outcome of a completed run.
#[derive(Debug)]
pub struct RunOutcome {
    pub integrity_failures: usize,
    pub other_failures: usize,
    /// Why the whole run is void (too many disturbed rounds), if it is.
    pub void: Option<String>,
}

struct Slot {
    id: String,
    adapter: Arc<dyn Adapter>,
    aa_of: Option<String>,
    shape: bool,
    log: PathBuf,
}

struct Running {
    child: Child,
    scope: Option<crate::shape::Scope>,
    pid: u32,
    via: Via,
    work: tempfile::TempDir,
    /// From start to the first round trip through it.
    ready_after: Duration,
    udp_bind: Option<udp::Bind>,
    /// The Tailscale suite's network and this process's place in it.
    tailnet: Option<Tailnet>,
}

/// Where one client process of the TUN suite runs: its own network
/// namespace, with its TUN interface.
#[derive(Clone)]
struct Placement {
    /// The client's command, run inside the namespace.
    wrap: Arc<dyn Fn(&Command) -> Command + Send + Sync>,
    /// Whether the route to the target leads into the client's TUN yet.
    routed: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
    /// Sockets in the namespace: what the TUN takes.
    socket: SocketFactory,
    udp_bind: Option<udp::Bind>,
    /// In the Tailscale suite: the network and this namespace's index.
    tailnet: Option<Tailnet>,
    /// The client's place among the TUN clients sharing the machine (macOS):
    /// its TUN routes [`crate::adapter::tun_target`] of it, where the
    /// driver connects. 0 and the target's own address elsewhere.
    tun_index: u8,
    dest: Option<std::net::IpAddr>,
    /// The client has a SOCKS5 inbound inside the namespace (Tailscale and
    /// WireGuard suites), unless the adapter runs in TUN mode there.
    socks_inside: bool,
    /// The upstream of this client in particular (the WireGuard suite: each
    /// slot is a peer of its own), instead of the suite's shared one.
    upstream: Option<Upstream>,
}

/// The simulated hop on Linux: driver sockets and client processes in client
/// namespaces, with the fixed servers and target in the server namespace.
#[cfg(target_os = "linux")]
fn simulated_setup(
    slots: usize,
    routes: usize,
    conditions: Conditions,
) -> Result<(crate::tunnet::Net, Vec<Vec<Placement>>), String> {
    let net = crate::tunnet::Net::build(slots * routes)?;
    link::apply_netem(&net, conditions, None)?;
    let placements = net
        .clients
        .chunks_exact(routes)
        .map(|group| {
            group
                .iter()
                .map(|space| {
                    let (cmd, socket) = (space.clone(), space.clone());
                    Placement {
                        wrap: Arc::new(move |command| cmd.command(command)),
                        routed: Arc::new(|| Ok(())),
                        socket: Arc::new(move || socket.run(tokio::net::TcpSocket::new_v4)?),
                        udp_bind: None,
                        tailnet: None,
                        tun_index: 0,
                        dest: None,
                        socks_inside: true,
                        upstream: None,
                    }
                })
                .collect()
        })
        .collect();
    Ok((net, placements))
}

/// A client's place in the Tailscale suite's network.
#[derive(Clone)]
struct Tailnet {
    #[cfg(target_os = "linux")]
    net: Arc<crate::tsnet::Net>,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    index: usize,
}

/// The TUN suite's network: kept until the end of the run.
struct TunSetup {
    /// Per slot, per route.
    placements: Vec<Vec<Placement>>,
    /// The target's address and its sockets (in the server namespace).
    target: (std::net::IpAddr, SocketFactory),
    udp_bind: Option<udp::Bind>,
    /// The Naive server.
    naive: Option<FixedServer>,
    _net: Box<dyn std::any::Any>,
}

#[cfg(target_os = "linux")]
fn tun_setup(
    root: &Path,
    slots: usize,
    routes: &[Route],
    cpus: &[usize],
    out: &Path,
    conditions: Conditions,
) -> Result<TunSetup, String> {
    use crate::tunnet;
    let net = tunnet::Net::build(slots * routes.len())?;
    if conditions.shaped() {
        link::apply_netem(&net, conditions, Some(link::TUN_NETEM_LIMIT))?;
    }
    let spaces: Vec<Arc<tunnet::Space>> = net.clients.to_vec();
    let placements = (0..slots)
        .map(|slot| {
            (0..routes.len())
                .map(|route| {
                    let space = spaces[slot * routes.len() + route].clone();
                    let (a, b, c) = (space.clone(), space.clone(), space.clone());
                    Placement {
                        wrap: Arc::new(move |command| a.command(command)),
                        routed: Arc::new(move || b.routes_into_tun()),
                        socket: Arc::new(move || c.run(tokio::net::TcpSocket::new_v4)?),
                        udp_bind: Some(Arc::new(move |addr| {
                            space.run(|| std::net::UdpSocket::bind(addr))?
                        })),
                        tailnet: None,
                        tun_index: 0,
                        dest: None,
                        socks_inside: false,
                        upstream: None,
                    }
                })
                .collect()
        })
        .collect();
    let server = net.server.clone();
    let udp_server = server.clone();
    let target: SocketFactory = Arc::new(move || server.run(tokio::net::TcpSocket::new_v4)?);
    let naive = if routes.iter().any(|r| r.protocol() == Some(Protocol::Naive)) {
        let (path, _) = server::program(root, Protocol::Naive)?;
        let work = tempfile::Builder::new()
            .prefix(&guard::temp_prefix())
            .tempdir()
            .map_err(|e| format!("temporary directory: {e}"))?;
        let log = out.join("clients").join("server-naive.log");
        let (child, ca) = tunnet::start_naive(&path, &net.server, work.path(), cpus, &log)?;
        Some(FixedServer::adopt(
            server::Upstream {
                protocol: Protocol::Naive,
                addr: SocketAddr::from((tunnet::NODE, 443)),
                secret: crate::adapter::NAIVE_PASSWORD.into(),
                ca: Some(ca),
                public_key: None,
                client_address: None,
                hy2_bandwidth: None,
            },
            child,
            work,
        ))
    } else {
        None
    };
    Ok(TunSetup {
        placements,
        target: (tunnet::TARGET.into(), target),
        udp_bind: Some(Arc::new(move |addr| {
            udp_server.run(|| std::net::UdpSocket::bind(addr))?
        })),
        naive,
        _net: Box::new(net),
    })
}

/// macOS: no namespaces, so every client's TUN shares the machine. The
/// `n`-th client process routes only [`crate::adapter::tun_target`]`(n)`
/// into its TUN, where the driver connects; the target, the SOCKS5 relay
/// and the Naive server are on loopback, and the relay and the Naive
/// server send every connection to the target's loopback address whatever
/// address it names.
#[cfg(target_os = "macos")]
fn tun_setup(
    root: &Path,
    slots: usize,
    routes: &[Route],
    _cpus: &[usize],
    out: &Path,
    _conditions: Conditions,
) -> Result<TunSetup, String> {
    if !rustix::process::geteuid().is_root() {
        return Err("the TUN suite needs root (sudo -E)".into());
    }
    let count = slots * routes.len();
    if count > 200 {
        return Err("too many TUN clients".into());
    }
    let placements = (0..slots)
        .map(|slot| {
            (0..routes.len())
                .map(|route| {
                    let index = (slot * routes.len() + route) as u8;
                    let dest = crate::adapter::tun_target(index);
                    Placement {
                        wrap: Arc::new(copy_command),
                        routed: Arc::new(move || routes_into_utun(dest)),
                        socket: Arc::new(tokio::net::TcpSocket::new_v4),
                        udp_bind: Some(Arc::new(std::net::UdpSocket::bind)),
                        tailnet: None,
                        tun_index: index,
                        dest: Some(dest.into()),
                        socks_inside: false,
                        upstream: None,
                    }
                })
                .collect()
        })
        .collect();
    let target: SocketFactory = Arc::new(tokio::net::TcpSocket::new_v4);
    let naive = if routes.iter().any(|r| r.protocol() == Some(Protocol::Naive)) {
        let (path, _) = server::program(root, Protocol::Naive)?;
        let work = tempfile::Builder::new()
            .prefix(&guard::temp_prefix())
            .tempdir()
            .map_err(|e| format!("temporary directory: {e}"))?;
        let log = out.join("clients").join("server-naive.log");
        let (child, ca, addr) = server::start_naive_redirected(&path, work.path(), &log)?;
        Some(FixedServer::adopt(
            server::Upstream {
                protocol: Protocol::Naive,
                addr,
                secret: crate::adapter::NAIVE_PASSWORD.into(),
                ca: Some(ca),
                public_key: None,
                client_address: None,
                hy2_bandwidth: None,
            },
            child,
            work,
        ))
    } else {
        None
    };
    Ok(TunSetup {
        placements,
        target: (std::net::Ipv4Addr::LOCALHOST.into(), target),
        udp_bind: Some(Arc::new(std::net::UdpSocket::bind)),
        naive,
        _net: Box::new(()),
    })
}

/// The same program, arguments and environment.
#[cfg(target_os = "macos")]
fn copy_command(command: &Command) -> Command {
    let mut copy = Command::new(command.get_program());
    copy.env_clear()
        .args(command.get_args())
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    for (key, value) in command.get_envs() {
        if let Some(value) = value {
            copy.env(key, value);
        }
    }
    if let Some(dir) = command.get_current_dir() {
        copy.current_dir(dir);
    }
    copy
}

/// Whether the route to `dest` leads into a utun interface yet.
#[cfg(target_os = "macos")]
fn routes_into_utun(dest: std::net::Ipv4Addr) -> Result<(), String> {
    let output = Command::new("/sbin/route")
        .args(["-n", "get", &dest.to_string()])
        .output()
        .map_err(|e| format!("route get: {e}"))?;
    let text = String::from_utf8_lossy(&output.stdout);
    if text.lines().any(|l| {
        l.trim()
            .strip_prefix("interface: ")
            .is_some_and(|i| i.starts_with("utun"))
    }) {
        Ok(())
    } else {
        Err(format!(
            "the route to {dest} does not use a utun interface yet"
        ))
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn tun_setup(
    _root: &Path,
    _slots: usize,
    _routes: &[Route],
    _cpus: &[usize],
    _out: &Path,
    _conditions: Conditions,
) -> Result<TunSetup, String> {
    Err("the TUN suite runs on Linux and macOS only".into())
}

/// The Tailscale suite's network: Headscale, the peer and one namespace
/// per client process (slot and route), kept until the end of the run.
#[cfg(target_os = "linux")]
fn tailnet_setup(
    root: &Path,
    slots: usize,
    routes: &[Route],
    cpus: &[usize],
    out: &Path,
) -> Result<(TunSetup, Vec<Upstream>), String> {
    use crate::tsnet::{Net, Programs, Reach};
    let programs = Programs::find(root)?;
    let reach: Vec<Reach> = (0..slots)
        .flat_map(|_| routes.iter())
        .map(|r| match r.protocol() {
            Some(Protocol::TailnetDerp) => Reach::Derp,
            _ => Reach::Direct,
        })
        .collect();
    let net = Arc::new(Net::build(&programs, &reach, cpus, &out.join("clients"))?);
    let placements = (0..slots)
        .map(|slot| {
            (0..routes.len())
                .map(|route| {
                    let index = slot * routes.len() + route;
                    let space = net.clients[index].clone();
                    let (a, c) = (space.clone(), space);
                    Placement {
                        wrap: Arc::new(move |command| a.command(command)),
                        // The peer's address is reachable through the
                        // tailnet only: a round trip proves the client.
                        routed: Arc::new(|| Ok(())),
                        socket: Arc::new(move || c.run(tokio::net::TcpSocket::new_v4)?),
                        udp_bind: None,
                        tailnet: Some(Tailnet {
                            net: net.clone(),
                            index,
                        }),
                        tun_index: 0,
                        dest: None,
                        socks_inside: true,
                        upstream: None,
                    }
                })
                .collect()
        })
        .collect();
    let peer = net.peer.clone();
    let target: SocketFactory = Arc::new(move || peer.run(tokio::net::TcpSocket::new_v4)?);
    let upstreams = [Protocol::TailnetDirect, Protocol::TailnetDerp]
        .into_iter()
        .map(|protocol| Upstream {
            protocol,
            addr: SocketAddr::from((crate::tsnet::HEADSCALE, 443)),
            secret: net.auth_key.clone(),
            ca: Some(net.ca.clone()),
            public_key: None,
            client_address: None,
            hy2_bandwidth: None,
        })
        .collect();
    Ok((
        TunSetup {
            placements,
            target: (net.target_ip(), target),
            udp_bind: None,
            naive: None,
            _net: Box::new(net),
        },
        upstreams,
    ))
}

/// The WireGuard suite's network: the kernel WireGuard peer with the
/// target behind it, and one namespace per client process.
#[cfg(target_os = "linux")]
fn wireguard_setup(slots: usize, rps_cpus: &[usize]) -> Result<(TunSetup, Upstream), String> {
    let net = Arc::new(crate::wgnet::Net::build(slots, rps_cpus)?);
    // Kernel WireGuard's crypto workers, and the softirq threads carrying
    // the suite's packets, do the run's work.
    guard::load::count_threads_as_ours(&["wg-crypt-", "ksoftirqd/"]);
    let placements = (0..slots)
        .map(|slot| {
            let space = net.clients[slot].clone();
            let (a, c) = (space.clone(), space);
            vec![Placement {
                wrap: Arc::new(move |command| a.command(command)),
                // The target is reachable through the tunnel only.
                routed: Arc::new(|| Ok(())),
                socket: Arc::new(move || c.run(tokio::net::TcpSocket::new_v4)?),
                udp_bind: None,
                tailnet: None,
                tun_index: 0,
                dest: None,
                socks_inside: true,
                upstream: Some(net.upstream(slot)),
            }]
        })
        .collect();
    let peer = net.peer.clone();
    let target: SocketFactory = Arc::new(move || peer.run(tokio::net::TcpSocket::new_v4)?);
    let upstream = net.upstream(0);
    Ok((
        TunSetup {
            placements,
            target: (crate::wgnet::TARGET.into(), target),
            udp_bind: None,
            naive: None,
            _net: Box::new(net),
        },
        upstream,
    ))
}

#[cfg(not(target_os = "linux"))]
fn wireguard_setup(_slots: usize, _rps_cpus: &[usize]) -> Result<(TunSetup, Upstream), String> {
    Err("the WireGuard suite runs on Linux only (network namespaces, root)".into())
}

#[cfg(not(target_os = "linux"))]
fn tailnet_setup(
    _root: &Path,
    _slots: usize,
    _routes: &[Route],
    _cpus: &[usize],
    _out: &Path,
) -> Result<(TunSetup, Vec<Upstream>), String> {
    Err("the Tailscale suite runs on Linux only (network namespaces, root)".into())
}

impl Running {
    fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn stop(mut self) {
        if let Some(pid) = rustix::process::Pid::from_raw(self.pid as i32) {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        drop(self.work);
    }
}

/// Raises the open-file limit as far as allowed: holding many connections
/// needs several descriptors each, and children inherit the limit.
fn raise_nofile() {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    let limit = getrlimit(Resource::Nofile);
    for want in [65_536u64, 24_576, 10_240, 4096] {
        let want = limit.maximum.map_or(want, |max| want.min(max));
        if limit.current.is_some_and(|cur| cur >= want) {
            return;
        }
        if setrlimit(
            Resource::Nofile,
            Rlimit {
                current: Some(want),
                maximum: limit.maximum,
            },
        )
        .is_ok()
        {
            return;
        }
    }
}

fn free_port() -> Result<SocketAddr, String> {
    let listener =
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| format!("free port: {e}"))?;
    listener.local_addr().map_err(|e| format!("free port: {e}"))
}

/// A temporary directory short enough for a Unix socket path inside it.
fn short_tempdir() -> Result<tempfile::TempDir, String> {
    let default = std::env::temp_dir();
    let base = if default.as_os_str().len() + 40 < 100 {
        default
    } else {
        PathBuf::from("/tmp")
    };
    tempfile::Builder::new()
        .prefix(&guard::temp_prefix())
        .tempdir_in(base)
        .map_err(|e| format!("temporary directory: {e}"))
}

fn adapters(options: &RunOptions, root: &Path) -> Result<Vec<Arc<dyn Adapter>>, String> {
    let mut out: Vec<Arc<dyn Adapter>> = Vec::new();
    for kind in &options.clients {
        let adapter: Arc<dyn Adapter> = match kind.as_str() {
            "rivulet" => Arc::new(Rivulet::new(root, options.rivulet.clone(), options.build)?),
            "sing-box" => Arc::new(
                SingBox::new(root, options.sing_box.clone())?
                    .with_tun_stack(options.sing_box_tun_stack.clone()),
            ),
            "yamabiko" => Arc::new(crate::tsubasa::Client::new(root, "yamabiko")?),
            "meow" => Arc::new(crate::tsubasa::Client::new(root, "meow")?),
            "xray" => Arc::new(crate::protocols::Official::new(root, true)?),
            "hysteria" => Arc::new(crate::protocols::Official::new(root, false)?),
            "minimal" => Arc::new(Minimal::new(
                root,
                options.corrupt_minimal_at,
                false,
                options.allow_macos_host,
            )?),
            "min-splice" => Arc::new(Minimal::new(root, None, true, options.allow_macos_host)?),
            "tailscaled" => Arc::new(crate::tailscaled::Tailscaled::new(root)?),
            #[cfg(target_os = "linux")]
            "wg-kernel" => Arc::new(crate::wgnet::KernelWireGuard::new()?),
            other => {
                return Err(format!(
                    "unknown client {other:?}; known: rivulet, sing-box, xray, hysteria, yamabiko, meow, tailscaled, minimal, min-splice and wg-kernel (Linux)"
                ));
            }
        };
        if out.iter().any(|a| a.kind() == adapter.kind()) {
            return Err(format!(
                "client {kind} listed twice; the A/A copy is added automatically"
            ));
        }
        out.push(adapter);
    }
    if out.is_empty() {
        return Err("no clients".into());
    }
    if let Some(path) = &options.baseline {
        out.insert(1, Arc::new(Rivulet::baseline(root, path.clone())?));
    }
    Ok(out)
}

/// Runs the whole measurement and writes the results.
pub fn run(options: RunOptions) -> Result<RunOutcome, String> {
    let tsubasa_version = options
        .suite
        .is_tsubasa()
        .then(crate::tsubasa::benchmark_version)
        .transpose()?;
    if tsubasa_version.is_some()
        && (!cfg!(target_os = "linux") || !rustix::process::geteuid().is_root())
    {
        return Err(
            "Tsubasa requires Linux root for isolated namespaces and the server TUN".into(),
        );
    }
    if options.wg_peer_rps && options.suite != Suite::WireGuard {
        return Err("--wg-peer-rps requires --suite wireguard".into());
    }
    if cfg!(debug_assertions) && !options.allow_debug {
        return Err(
            "this is a debug build of the ruler; its driver would be the bottleneck. \
                    Use `cargo run --release -p rivulet-ruler -- run ...`"
                .into(),
        );
    }
    if options.hy2_bandwidth.is_some() && options.suite != Suite::Hysteria2 {
        return Err("--hy2-bandwidth needs the hysteria2 suite".into());
    }
    let mut profile = Profile::resolve(
        &options.profile,
        options.suite,
        options.rounds,
        options.scale,
        &options.scenarios,
    )?;
    if options.sing_box_tun_stack.is_some()
        && (options.suite != Suite::Tun || !options.clients.iter().any(|c| c == "sing-box"))
    {
        return Err("--sing-box-tun-stack needs --suite tun and a sing-box client".into());
    }
    if options.shape_cpus.is_some()
        && (!cfg!(target_os = "linux")
            || !options.pin
            || !matches!(
                options.suite.link(),
                Link::Tun | Link::Loopback | Link::Tailnet
            )
            || !rustix::process::geteuid().is_root())
    {
        return Err(
            "--shape ios needs Linux, root, CPU pinning and a SOCKS-access, TUN or Tailscale suite"
                .into(),
        );
    }
    if options.shape_cpus.is_some() {
        crate::shape::check_socket_accounting()?;
    }
    if options.link.shaped() {
        if options.suite.link() != Link::Loopback
            && !(cfg!(target_os = "linux") && options.suite.link() == Link::Tun)
        {
            return Err("--link needs a SOCKS-access suite or the Linux TUN suite".into());
        }
        // The simulated path uses namespace-local ingress on Linux and
        // fixed target ports on macOS. The UDP driver does not use those paths.
        if options.scenarios.is_empty() {
            profile
                .scenarios
                .retain(|scenario| !scenario.workload.is_udp());
        } else if profile
            .scenarios
            .iter()
            .any(|scenario| scenario.workload.is_udp())
        {
            return Err("--link cannot be combined with UDP workloads".into());
        }
        if !rustix::process::geteuid().is_root() {
            return Err(
                "a simulated link needs root (build first, then sudo -E with --no-build)".into(),
            );
        }
        #[cfg(target_os = "macos")]
        link::macos::require_guest()?;
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        return Err("simulated links need Linux or the macOS test VM".into());
    }
    raise_nofile();
    let root = util::workspace_root();
    // Before building anything: a build would disturb a measurement that
    // holds the lock.
    let mut guard = Guard::acquire(
        &format!("run --suite {:?} --profile {}", profile.suite, profile.name),
        guard::Kind::Performance,
        options.guard.clone(),
    )?;
    let routes = profile.suite.routes();
    let started = SystemTime::now();
    let out = options
        .out
        .clone()
        .unwrap_or_else(|| root.join("target/agent/ruler").join(util::compact(started)));
    fs::create_dir_all(out.join("clients"))
        .map_err(|e| format!("create {}: {e}", out.display()))?;

    let list = adapters(&options, &root)?;
    for adapter in &list {
        for scenario in &profile.scenarios {
            if !adapter.supports(&scenario.route, &scenario.link) {
                return Err(format!(
                    "{} does not support scenario {}",
                    adapter.kind(),
                    scenario.id
                ));
            }
        }
    }
    let mut slots: Vec<Slot> = list
        .iter()
        .map(|a| Slot {
            id: a.kind().into(),
            adapter: a.clone(),
            aa_of: None,
            shape: options.shape_cpus.is_some(),
            log: out.join("clients").join(format!("{}.log", a.kind())),
        })
        .collect();
    if options.aa {
        let first = list[0].clone();
        slots.push(Slot {
            id: format!("{}.aa", first.kind()),
            adapter: first.clone(),
            aa_of: Some(first.kind().into()),
            shape: options.shape_cpus.is_some(),
            log: out.join("clients").join(format!("{}.aa.log", first.kind())),
        });
    }

    let mut udp_paths = BTreeMap::new();
    for scenario in profile.scenarios.iter().filter(|s| s.workload.is_udp()) {
        let route_id = scenario.id.split_once('/').expect("route prefix").0;
        udp_paths.entry(route_id.to_owned()).or_insert_with(|| {
            slots
                .iter()
                .map(|slot| (slot.id.clone(), slot.adapter.udp_path(&scenario.route)))
                .collect()
        });
    }

    guard.wait_quiet()?;
    let mut pinning = pin::plan(options.pin);
    if options.wg_peer_rps && !pinning.active() {
        return Err("--wg-peer-rps requires an active Linux client/driver CPU split".into());
    }
    if let Some(cpus) = options.shape_cpus {
        if pinning.client.len() < cpus {
            return Err(format!(
                "--shape ios requires {cpus} client CPUs plus driver CPUs"
            ));
        }
        pinning.client.truncate(cpus);
    }
    let rps_cpus = if options.wg_peer_rps {
        pinning.driver.as_slice()
    } else {
        &[]
    };
    let tool_sha = std::env::current_exe()
        .ok()
        .and_then(|p| util::sha256_file(&p).ok())
        .unwrap_or_default();
    let build = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    #[cfg(target_os = "macos")]
    let cap_tun_buffers = profile.suite == Suite::Tun
        && profile.scenarios.iter().any(|s| {
            matches!(
                s.workload,
                Workload::Transfer { connections, .. }
                    | Workload::SmallMessages { connections, .. }
                    | Workload::HeldMemory { connections }
                    | Workload::BurstIdle { connections, .. }
                    if connections > 1
            )
        });
    let mut extra = BTreeMap::new();
    #[cfg(target_os = "macos")]
    if cap_tun_buffers {
        extra.insert(
            "tun_tcp_autotune_max".into(),
            crate::tun_buffers::LIMIT.to_string(),
        );
    }
    extra.insert("pinning".into(), pinning.describe());
    if options.suite == Suite::WireGuard {
        let placement = if rps_cpus.is_empty() {
            "default".into()
        } else {
            format!("driver CPUs {}", pin::list(rps_cpus))
        };
        extra.insert("wg_peer_ingress_rps".into(), placement);
    }
    if let Some(cpus) = options.shape_cpus {
        use rivulet_core::ios_shape;
        extra.insert(report::SHAPE_KEY.into(), format!("ios/{cpus}"));
        extra.insert("memory.max".into(), ios_shape::MEMORY_LIMIT.to_string());
        extra.insert("memory.high".into(), crate::shape::MEMORY_HIGH.to_string());
        extra.insert("memory.socket_accounting".into(), "disabled".into());
    }
    if profile.suite == Suite::Tun {
        let source = if cfg!(target_os = "macos") {
            "host_processor_info"
        } else {
            "proc_stat"
        };
        extra.insert(
            report::TUN_CPU_KEY.into(),
            format!("{source}-shared-idle-helpers-v2"),
        );
    }
    if let Some(version) = tsubasa_version {
        extra.insert("tsubasa_version".into(), version.into());
        extra.insert("download_start".into(), "all-connections-ready".into());
    }
    let has_udp_rate = profile
        .scenarios
        .iter()
        .any(|s| matches!(s.workload, Workload::UdpRate { .. }));
    if has_udp_rate {
        // Version 1 shared a task with the sender and had no receiver fingerprint.
        extra.insert("udp_rate_receiver_version".into(), "2".into());
    }
    if profile
        .scenarios
        .iter()
        .any(|s| matches!(s.workload, Workload::BurstIdle { .. }))
    {
        extra.insert("burst_start".into(), "all-connections-ready".into());
    }
    if options.link.shaped() {
        let description = options.link.to_string();
        #[cfg(target_os = "linux")]
        let description = if options.link.rate_orders_jitter() {
            format!("{description} (rate-ordered jitter)")
        } else {
            description
        };
        extra.insert(report::LINK_KEY.into(), description);
        #[cfg(target_os = "linux")]
        if options.suite.link() == Link::Tun {
            extra.insert(
                "netem_limit_packets".into(),
                link::TUN_NETEM_LIMIT.to_string(),
            );
        }
    }
    if let Some(mbps) = options.hy2_bandwidth {
        extra.insert("hy2_bandwidth".into(), format!("{mbps} Mbit/s"));
    }
    let relaxed: Vec<&str> = options.guard.relax.iter().map(|c| c.name()).collect();
    extra.insert("ruler_build".into(), build.into());
    extra.insert(
        "profile".into(),
        format!(
            "{} suite={:?} rounds={} scale={}",
            profile.name, profile.suite, profile.rounds, profile.scale
        ),
    );
    let protocols: Vec<Protocol> = routes
        .iter()
        .filter_map(Route::protocol)
        .filter(|p| !p.is_tailnet() && *p != Protocol::WireGuard)
        .collect();
    if profile.suite.link() == Link::Tailnet {
        for (name, path, sha256) in crate::tailscaled::Programs::find(&root)?.identities()? {
            extra.insert(
                format!("program.{name}"),
                format!("{} sha256 {sha256}", util::display_path(&path, &root)),
            );
        }
    }
    for &protocol in &protocols {
        let (path, sha256) = server::program(&root, protocol)?;
        extra.insert(
            format!("server.{}", protocol.name()),
            format!("{} sha256 {sha256}", util::display_path(&path, &root)),
        );
    }
    // Collected before pinning this thread, so it sees every allowed CPU.
    let mut fingerprint = fingerprint::collect(extra);
    fingerprint.info.insert(
        "relaxed_checks".into(),
        if relaxed.is_empty() {
            "none".into()
        } else {
            relaxed.join(",")
        },
    );
    pin::pin_current_thread(&pinning.driver).map_err(|e| format!("pin driver: {e}"))?;
    let workers = if pinning.active() {
        pinning.driver.len()
    } else {
        std::thread::available_parallelism().map_or(4, |n| n.get())
    };
    let driver_cpus = pinning.driver.clone();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .enable_all()
        .on_thread_start(move || {
            let _ = pin::pin_current_thread(&driver_cpus);
        })
        .build()
        .map_err(|e| format!("runtime: {e}"))?;

    // Inherits the driver's CPU mask. A sending task cannot delay a ready
    // target by occupying the same worker during a pacing burst.
    let udp_target = has_udp_rate
        .then(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(workers.min(2))
                .enable_all()
                .build()
        })
        .transpose()
        .map_err(|e| format!("UDP target runtime: {e}"))?;

    let mut ports = PortBudget::new()?;
    runtime.block_on(ports.wait(128))?;
    #[cfg(target_os = "linux")]
    let simulated = (options.suite.is_tsubasa()
        || (options.link.shaped() && options.suite.link() == Link::Loopback))
        .then(|| simulated_setup(slots.len(), routes.len(), options.link))
        .transpose()?;
    #[cfg(target_os = "macos")]
    let tun_buffers = cap_tun_buffers
        .then(crate::tun_buffers::TunBuffers::start)
        .transpose()?;
    // The fixed servers run for the whole measurement, on the driver's CPUs.
    let mut servers: Vec<FixedServer> = Vec::new();
    let mut tailnet_upstreams = Vec::new();
    let mut tun = match profile.suite.link() {
        Link::Tun => Some(tun_setup(
            &root,
            slots.len(),
            &routes,
            &pinning.driver,
            &out,
            options.link,
        )?),
        Link::Tailnet => {
            let (setup, upstreams) =
                tailnet_setup(&root, slots.len(), &routes, &pinning.driver, &out)?;
            tailnet_upstreams = upstreams;
            Some(setup)
        }
        Link::WireGuard => {
            let (setup, upstream) = wireguard_setup(slots.len(), rps_cpus)?;
            tailnet_upstreams = vec![upstream];
            Some(setup)
        }
        Link::Loopback => None,
    };
    if let Some(naive) = tun.as_mut().and_then(|t| t.naive.take()) {
        servers.push(naive);
    }
    for &protocol in &protocols {
        if protocol == Protocol::Naive {
            continue;
        }
        let log = out
            .join("clients")
            .join(format!("server-{}.log", protocol.name()));
        // The macOS TUN suite's relay leads back to the loopback target.
        let redirect = (cfg!(target_os = "macos") && profile.suite.link() == Link::Tun)
            .then_some(std::net::Ipv4Addr::LOCALHOST.into());
        let start = |ip| server::start(&root, protocol, &pinning.driver, &log, redirect, ip);
        #[cfg(target_os = "linux")]
        let fixed = match &simulated {
            Some((net, _)) => net
                .server
                .run(|| start(crate::tunnet::NODE))
                .map_err(|e| format!("enter server namespace: {e}"))??,
            None => start(Ipv4Addr::LOCALHOST)?,
        };
        #[cfg(not(target_os = "linux"))]
        let fixed = start(Ipv4Addr::LOCALHOST)?;
        servers.push(fixed);
    }
    let mut upstreams: Vec<Upstream> = servers
        .iter()
        .map(|s| {
            let mut upstream = s.upstream.clone();
            if upstream.protocol.is_hysteria2() {
                upstream.hy2_bandwidth = options.hy2_bandwidth;
            }
            upstream
        })
        .collect();
    upstreams.extend(tailnet_upstreams);

    let samples_path = out.join("samples.jsonl");
    let mut samples_file =
        fs::File::create(&samples_path).map_err(|e| format!("create samples file: {e}"))?;
    let began = Instant::now();
    let mut samples = Vec::new();
    let mut infos: BTreeMap<String, ClientInfo> = BTreeMap::new();
    let mut excluded: BTreeSet<u32> = BTreeSet::new();
    let unmeasured: BTreeSet<String> = slots
        .iter()
        .filter(|s| !s.adapter.has_process())
        .map(|s| s.id.clone())
        .collect();
    eprintln!(
        "estimated duration: about {} ({} rounds; the first round measures it)",
        util::minutes(profile.estimate_seconds(slots.len())),
        profile.rounds
    );
    let placements = tun.as_ref().map(|t| &t.placements);
    #[cfg(target_os = "linux")]
    let placements = simulated.as_ref().map(|(_, p)| p).or(placements);
    let result = runtime.block_on(async {
        let tls = profile.suite == Suite::Vless;
        let mut target = match &tun {
            Some(t) => {
                let socket = t.target.1.clone();
                Target::start_at(4, t.target.0, move || socket())
                    .map_err(|e| format!("target: {e}"))
            }
            None => {
                #[cfg(target_os = "linux")]
                if let Some((net, _)) = &simulated {
                    if profile.suite.is_tsubasa() {
                        net.server
                            .run(|| Target::tsubasa(4, profile.suite == Suite::TsubasaStreams))
                            .map_err(|e| format!("enter target namespace: {e}"))?
                    } else {
                        let ip = if profile.suite == Suite::Direct {
                            crate::tunnet::NODE
                        } else {
                            Ipv4Addr::LOCALHOST
                        };
                        net.server
                            .run(|| Target::start_on(4, tls, ip))
                            .map_err(|e| format!("enter target namespace: {e}"))?
                    }
                } else {
                    Target::start(4, tls)
                }
                #[cfg(not(target_os = "linux"))]
                Target::start(4, tls)
            }
        }?;
        target.udp_rate_runtime = udp_target.as_ref().map(|rt| rt.handle().clone());
        if let Some(tun) = &tun {
            target.udp_bind = tun.udp_bind.clone();
        }
        #[cfg(target_os = "macos")]
        let simulated_link = if options.link.shaped() {
            let ports = if profile.suite == Suite::Direct {
                (0..4).map(|i| target.addr(i).port()).collect()
            } else {
                upstreams.iter().map(|u| u.addr.port()).collect()
            };
            Some(link::macos::Link::start(
                options.link,
                ports,
                profile.suite == Suite::Hysteria2,
            )?)
        } else {
            None
        };
        for round in 1..=profile.rounds {
            ports.wait(128).await?;
            eprintln!(
                "round {round}/{}: {:.0} s elapsed",
                profile.rounds,
                began.elapsed().as_secs_f64()
            );
            let round_began = Instant::now();
            let mut running = Vec::with_capacity(slots.len());
            let outcome = run_round(
                round,
                &profile,
                &slots,
                &pinning,
                &target,
                &upstreams,
                &servers,
                placements,
                &mut running,
                &mut infos,
                &mut ports,
                &mut |mut sample: Sample| {
                    // A client with no process of its own (kernel
                    // WireGuard) has no CPU or memory to tell.
                    if unmeasured.contains(&sample.slot) {
                        sample
                            .values
                            .retain(|key, _| !key.contains("cpu") && !key.contains("kib"));
                    }
                    let _ = writeln!(
                        samples_file,
                        "{}",
                        serde_json::to_string(&sample).expect("JSON")
                    );
                    samples.push(sample);
                },
            )
            .await;
            for (slot, processes) in slots.iter().zip(running) {
                for (route, process) in routes.iter().zip(processes) {
                    if let Some(scope) = &process.scope {
                        let route = route.protocol().map_or("direct", Protocol::name);
                        let mut sample = blank_named(round, &slot.id, &format!("{route}/cgroup"));
                        sample.ok = true;
                        scope.record(&mut sample);
                        if !sample.ok {
                            excluded.insert(round);
                        }
                        writeln!(
                            samples_file,
                            "{}",
                            serde_json::to_string(&sample).expect("JSON")
                        )
                        .map_err(|e| format!("write cgroup sample: {e}"))?;
                        samples.push(sample);
                    }
                    process.stop();
                }
            }
            if let Err(error) = outcome {
                if options.shape_cpus.is_none() {
                    return Err(error);
                }
                eprintln!("  round {round} voided: {error}");
                excluded.insert(round);
            }
            if let Some(why) = guard.judge(&format!("round {round}"), round_began, Instant::now()) {
                eprintln!("  round {round} disturbed, left out: {why}");
                excluded.insert(round);
            }
            if round == 1 && profile.rounds > 1 {
                let per_round = round_began.elapsed().as_secs_f64();
                eprintln!(
                    "  a round takes about {per_round:.0} s: about {} more (estimated total {})",
                    util::minutes(per_round * f64::from(profile.rounds - 1)),
                    util::minutes(
                        began.elapsed().as_secs_f64() + per_round * f64::from(profile.rounds - 1)
                    )
                );
            }
        }
        #[cfg(target_os = "macos")]
        if let Some(link) = simulated_link {
            link.finish()?;
        }
        Ok::<_, String>(())
    });
    drop(runtime);
    drop(servers);
    drop(tun);
    #[cfg(target_os = "linux")]
    drop(simulated);
    #[cfg(target_os = "macos")]
    if let Some(buffers) = tun_buffers {
        buffers.finish()?;
    }
    result?;

    let clients: Vec<ClientInfo> = slots.iter().filter_map(|s| infos.remove(&s.id)).collect();
    if options.shape_cpus.is_some() {
        for client in &clients {
            for param in client.params.iter().filter(|p| p.source == "kernel") {
                fingerprint.strict.insert(
                    format!("{}.{}", client.slot, param.name),
                    param.effective.clone(),
                );
            }
        }
    }
    let guard_record = guard.finish(profile.rounds as usize, "rounds");
    let metrics = report::aggregate(&profile, &clients, &samples, &excluded);
    let voided: Vec<Sample> = samples.iter().filter(|s| !s.ok).cloned().collect();
    let results = Results {
        schema_version: report::SCHEMA_VERSION,
        tool: ToolInfo {
            version: env!("CARGO_PKG_VERSION").into(),
            sha256: tool_sha,
            build: build.into(),
        },
        started_at: util::rfc3339(started),
        duration_s: began.elapsed().as_secs_f64(),
        port_wait_s: ports.waited.as_secs_f64(),
        profile,
        fingerprint,
        clients,
        metrics,
        udp_paths,
        voided,
        samples_file: "samples.jsonl".into(),
        guard: Some(guard_record),
    };
    fs::write(
        out.join("results.json"),
        serde_json::to_vec_pretty(&results).expect("JSON"),
    )
    .map_err(|e| format!("write results: {e}"))?;
    let text = report::summary(&results, &util::display_path(&out, &root));
    let _ = fs::write(out.join("summary.txt"), &text);
    print!("{text}");
    eprintln!("took {}", util::minutes(results.duration_s));
    Ok(RunOutcome {
        integrity_failures: results
            .voided
            .iter()
            .filter(|s| s.integrity_failure)
            .count(),
        other_failures: results
            .voided
            .iter()
            .filter(|s| !s.integrity_failure)
            .count(),
        void: results.guard.as_ref().and_then(|g| g.void.clone()),
    })
}

#[allow(clippy::too_many_arguments)]
async fn run_round(
    round: u32,
    profile: &Profile,
    slots: &[Slot],
    pinning: &Pinning,
    target: &Target,
    upstreams: &[Upstream],
    servers: &[FixedServer],
    placements: Option<&Vec<Vec<Placement>>>,
    running: &mut Vec<Vec<Running>>,
    infos: &mut BTreeMap<String, ClientInfo>,
    ports: &mut PortBudget,
    record: &mut impl FnMut(Sample),
) -> Result<(), String> {
    let routes = profile.suite.routes();
    // Start every client, one process per route; idle memory is read right
    // after each is ready.
    for (slot_index, slot) in slots.iter().enumerate() {
        running.push(Vec::with_capacity(routes.len()));
        let processes = running.last_mut().expect("slot just added");
        for (route_index, route) in routes.iter().enumerate() {
            let upstream = route
                .protocol()
                .and_then(|p| upstreams.iter().find(|u| u.protocol == p));
            // Each simultaneous session (including A/A) needs its own inner address.
            let mut assigned;
            let upstream = if profile.suite.is_tsubasa() {
                assigned = upstream.ok_or("missing Tsubasa server")?.clone();
                assigned.client_address = Some(crate::tsubasa::client_address(slot_index)?);
                Some(&assigned)
            } else {
                upstream
            };
            let placement = placements.map(|p| &p[slot_index][route_index]);
            let route_name = route.protocol().map_or("direct", Protocol::name);
            let mut failed = blank_named(round, &slot.id, &format!("{route_name}/start"));
            let process = match launch(
                slot,
                route,
                upstream,
                pinning,
                target,
                placement,
                &mut failed,
            )
            .await
            {
                Ok(process) => process,
                Err(error) => {
                    failed.error = Some(error.clone());
                    record(failed);
                    return Err(error);
                }
            };
            let idle = profile
                .scenarios
                .iter()
                .find(|s| s.route == *route && matches!(s.workload, Workload::IdleMemory));
            if let Some(scenario) = idle {
                tokio::time::sleep(SETTLE).await;
                let mut sample = blank(round, slot, scenario);
                match procstat::memory(process.pid) {
                    Ok(memory) => {
                        sample.ok = true;
                        sample
                            .values
                            .insert("rss_kib".into(), memory.rss_kib as f64);
                        if let Some(f) = memory.footprint_kib {
                            sample.values.insert("footprint_kib".into(), f as f64);
                        }
                    }
                    Err(e) => sample.error = Some(format!("read memory: {e}")),
                }
                record(sample);
            }
            let contact = profile
                .scenarios
                .iter()
                .find(|s| s.route == *route && matches!(s.workload, Workload::Contact));
            if let Some(scenario) = contact {
                let mut sample = blank(round, slot, scenario);
                sample
                    .values
                    .insert("first_ms".into(), process.ready_after.as_secs_f64() * 1e3);
                sample.ok = true;
                if route.protocol() == Some(Protocol::TailnetDirect) {
                    match until_direct(&process, target, false).await {
                        Ok(on_derp) => {
                            sample
                                .values
                                .insert("derp_ms".into(), on_derp.as_secs_f64() * 1e3);
                        }
                        Err(e) => {
                            sample.ok = false;
                            sample.error = Some(e);
                        }
                    }
                }
                record(sample);
            }
            processes.push(process);
        }
    }
    // Unrecorded warm-up of every fresh process.
    let hy2_bandwidth = upstreams.iter().find_map(|u| u.hy2_bandwidth);
    for (index, (slot, processes)) in slots.iter().zip(running.iter()).enumerate() {
        for process in processes {
            // A failed warm-up voids a sample of its own; the round goes on, so a
            // client that corrupts data shows up as voided samples, not as a crash.
            let limit = Duration::from_secs(profile.sample_timeout_s) * 3;
            let warmed =
                tokio::time::timeout(limit, warm_up(profile, target, &process.via, round, index))
                    .await
                    .unwrap_or_else(|_| {
                        Err(format!("timed out after {} s", limit.as_secs()).into())
                    });
            if let Err(error) = warmed {
                record(Sample {
                    error: Some(format!("warm-up: {error}")),
                    integrity_failure: error.integrity,
                    ..blank_named(round, &slot.id, WARMUP)
                });
            }
        }
        let first = &processes[0];
        let tun_settings = (slot.shape && profile.suite.link() == Link::Tun)
            .then(|| crate::shape::tun_settings(first.pid))
            .transpose()
            .inspect_err(|error| {
                record(Sample {
                    error: Some(error.clone()),
                    ..blank_named(round, &slot.id, "tun/settings")
                })
            })?;

        infos.entry(slot.id.clone()).or_insert_with(|| ClientInfo {
            slot: slot.id.clone(),
            kind: slot.adapter.kind().into(),
            aa_of: slot.aa_of.clone(),
            program: slot.adapter.program().clone(),
            params: {
                let mut params = slot.adapter.params(&routes);
                if let Some(actual) = &tun_settings {
                    params.retain(|p| p.name != "tun_mtu");
                    params.extend(actual.iter().cloned());
                }
                if let Some(mbps) = hy2_bandwidth {
                    params.retain(|p| p.name != "quic_congestion");
                    let setting = format!("Brutal ({mbps} Mbit/s up and down)");
                    params.push(crate::adapter::param(
                        "quic_congestion",
                        &setting,
                        &setting,
                        "configured",
                    ));
                }
                params
            },
            cpus: pin::allowed(first.pid),
            threads: procstat::threads(first.pid),
        });
    }
    // Interleave: each scenario runs A B C ... before the next one starts,
    // in reverse order every other round, so no client always goes first.
    let order: Vec<usize> = if round.is_multiple_of(2) {
        (0..slots.len()).rev().collect()
    } else {
        (0..slots.len()).collect()
    };
    for (si, scenario) in profile.scenarios.iter().enumerate() {
        if matches!(
            scenario.workload,
            Workload::IdleMemory
                | Workload::Contact
                | Workload::BurstIdle { .. }
                | Workload::Rebind
        ) {
            continue;
        }
        let route = routes
            .iter()
            .position(|r| *r == scenario.route)
            .expect("scenario routes come from the suite");
        let server = servers
            .iter()
            .find(|server| Some(server.upstream.protocol) == scenario.route.protocol());
        // One baseline for the whole comparison. Sampling again between
        // clients could subtract a previous client's delayed work from its successor.
        let idle = if scenario.measures_host_cpu() {
            Some(idle_cpu(server.map(FixedServer::pid)).await?)
        } else {
            None
        };
        let mut first = true;
        for &index in &order {
            let slot = &slots[index];
            if scenario.workload.is_udp()
                && slot.adapter.udp_path(&scenario.route) == UdpPath::Unsupported
            {
                continue;
            }
            if !first && idle.is_some() {
                // Give the previous slot the same time to settle as before.
                tokio::time::sleep(Scenario::SETTLE + Scenario::IDLE_WINDOW).await;
            }
            first = false;
            let process = &mut running[index][route];
            let seed = u64::from(round) << 32 | (si as u64) << 16 | index as u64;
            let mut sample = blank(round, slot, scenario);
            let connections = match scenario.workload {
                Workload::Setup { connections, .. } | Workload::HeldMemory { connections } => {
                    connections
                }
                Workload::Transfer { connections, .. }
                | Workload::SmallMessages { connections, .. } => connections,
                Workload::UdpRate { flows, .. } => flows,
                _ => 1,
            };
            ports.wait(connections).await?;
            let limit = Duration::from_secs(profile.sample_timeout_s);
            match tokio::time::timeout(
                limit,
                measure(scenario, process, target, seed, profile, server, idle),
            )
            .await
            {
                Ok(Ok(filled)) => {
                    sample = Sample {
                        ok: true,
                        ..filled.into_sample(sample)
                    }
                }
                Ok(Err(error)) => {
                    sample.integrity_failure = error.integrity;
                    sample.error = Some(error.into());
                }
                Err(_) => sample.error = Some(format!("timed out after {} s", limit.as_secs())),
            }
            if let Some(scope) = &process.scope {
                scope.record(&mut sample);
            }
            if !process.alive() {
                sample.ok = false;
                let message = format!(
                    "{} exited during {} (log: {})",
                    slot.id,
                    scenario.id,
                    slot.log.display()
                );
                sample.error.get_or_insert(message.clone());
                record(sample);
                return Err(message);
            }
            record(sample);
        }
    }
    for (si, scenario) in profile.scenarios.iter().enumerate() {
        if let Workload::BurstIdle { .. } = scenario.workload {
            let route = routes
                .iter()
                .position(|r| *r == scenario.route)
                .expect("scenario routes come from the suite");
            burst_idle(
                round, si, scenario, slots, running, route, target, profile, ports, record,
            )
            .await?;
        }
    }
    // Last: the network change leaves the process's network disturbed.
    for scenario in &profile.scenarios {
        if scenario.workload != Workload::Rebind {
            continue;
        }
        let route = routes
            .iter()
            .position(|r| *r == scenario.route)
            .expect("scenario routes come from the suite");
        for &index in &order {
            let process = &running[index][route];
            let mut sample = blank(round, &slots[index], scenario);
            match rebind(process, target).await {
                Ok(filled) => {
                    sample = Sample {
                        ok: true,
                        ..filled.into_sample(sample)
                    }
                }
                Err(error) => sample.error = Some(error),
            }
            record(sample);
        }
    }
    Ok(())
}

/// Memory sampling period during a burst, for its peak.
const PEAK_EVERY: Duration = Duration::from_millis(20);

/// [`Workload::BurstIdle`] for every client: the bursts one after another,
/// then a single idle spell that every client sits through, then memory.
#[allow(clippy::too_many_arguments)]
async fn burst_idle(
    round: u32,
    si: usize,
    scenario: &Scenario,
    slots: &[Slot],
    running: &mut [Vec<Running>],
    route: usize,
    target: &Target,
    profile: &Profile,
    ports: &mut PortBudget,
    record: &mut impl FnMut(Sample),
) -> Result<(), String> {
    let Workload::BurstIdle {
        connections,
        bytes_per_connection,
        idle_ms,
    } = scenario.workload
    else {
        unreachable!("called for burst-idle scenarios")
    };
    let limit = Duration::from_secs(profile.sample_timeout_s);
    ports
        .wait(connections.saturating_mul(slots.len() as u32))
        .await?;
    let mut bursts = Vec::with_capacity(slots.len());
    for (index, slot) in slots.iter().enumerate() {
        let process = &running[index][route];
        let seed = u64::from(round) << 32 | (si as u64) << 16 | index as u64;
        let mut socket_peak = 0;
        let burst = burst(
            process,
            target,
            connections,
            bytes_per_connection,
            seed,
            &mut socket_peak,
        );
        let mut sample = blank(round, slot, scenario);
        let peak = match tokio::time::timeout(limit, burst).await {
            Ok(Ok((before, peak, seconds, bytes))) => {
                sample.elapsed_s = Some(seconds);
                sample.bytes = Some(bytes);
                if process.scope.is_some() {
                    sample
                        .values
                        .insert("socket_queue_peak_bytes".into(), socket_peak as f64);
                }
                // For reference only: not a compared metric.
                sample
                    .values
                    .insert("before_rss_kib".into(), before.rss_kib as f64);
                if let Some(f) = before.footprint_kib {
                    sample
                        .values
                        .insert("before_footprint_kib".into(), f as f64);
                }
                Some(peak)
            }
            Ok(Err(error)) => {
                sample.integrity_failure = error.integrity;
                sample.error = Some(error.into());
                None
            }
            Err(_) => {
                sample.error = Some(format!("timed out after {} s", limit.as_secs()));
                None
            }
        };
        bursts.push((sample, peak));
    }
    tokio::time::sleep(Duration::from_millis(idle_ms)).await;
    for (index, (slot, (mut sample, peak))) in slots.iter().zip(bursts).enumerate() {
        let process = &mut running[index][route];
        if let Some(peak) = peak {
            match procstat::memory(process.pid) {
                Ok(after) => {
                    sample.ok = true;
                    let values = &mut sample.values;
                    values.insert("peak_rss_kib".into(), peak.rss_kib as f64);
                    values.insert("after_rss_kib".into(), after.rss_kib as f64);
                    if let (Some(p), Some(a)) = (peak.footprint_kib, after.footprint_kib) {
                        values.insert("peak_footprint_kib".into(), p as f64);
                        values.insert("after_footprint_kib".into(), a as f64);
                    }
                }
                Err(e) => sample.error = Some(format!("read memory: {e}")),
            }
        }
        if !process.alive() {
            sample.ok = false;
            let message = format!(
                "{} exited during {} (log: {})",
                slot.id,
                scenario.id,
                slot.log.display()
            );
            sample.error.get_or_insert(message.clone());
            record(sample);
            return Err(message);
        }
        record(sample);
    }
    Ok(())
}

/// Runs the burst of [`Workload::BurstIdle`] on one client, sampling its
/// memory meanwhile. Returns the memory before, the largest memory seen,
/// the burst's seconds and the bytes moved.
async fn burst(
    process: &Running,
    target: &Target,
    connections: u32,
    bytes: u64,
    seed: u64,
    socket_peak: &mut u64,
) -> Result<(procstat::Memory, procstat::Memory, f64, u64), driver::Failure> {
    let memory = || procstat::memory(process.pid).map_err(|e| format!("read memory: {e}"));
    let before = memory()?;
    let mut peak = before;
    let up = (connections / 2).max(1) as usize;
    let down = (connections as usize).saturating_sub(up).max(1);
    let began = Instant::now();
    let moving = driver::burst_transfer(&process.via, target, up, down, bytes, seed);
    let mut moving = std::pin::pin!(moving);
    let mut sockets = std::pin::pin!(async {
        if process.scope.is_some() {
            crate::shape::sample_socket_peak(process.pid, PEAK_EVERY, socket_peak).await
        } else {
            std::future::pending().await
        }
    });
    let mut tick = tokio::time::interval(PEAK_EVERY);
    let bytes = loop {
        tokio::select! {
            done = &mut moving => break done?,
            Err(error) = &mut sockets => return Err(error.into()),
            _ = tick.tick() => {
                let now = memory()?;
                peak.rss_kib = peak.rss_kib.max(now.rss_kib);
                peak.footprint_kib = peak.footprint_kib.max(now.footprint_kib);
            }
        }
    };
    Ok((before, peak, began.elapsed().as_secs_f64(), bytes))
}

/// Scenario name of voided warm-up samples.
const WARMUP: &str = "warm-up";

fn blank(round: u32, slot: &Slot, scenario: &Scenario) -> Sample {
    blank_named(round, &slot.id, &scenario.id)
}

fn blank_named(round: u32, slot: &str, scenario: &str) -> Sample {
    Sample {
        round,
        slot: slot.into(),
        scenario: scenario.into(),
        ok: false,
        error: None,
        integrity_failure: false,
        values: BTreeMap::new(),
        cpu: None,
        host_cpu: None,
        elapsed_s: None,
        bytes: None,
        udp_trial: None,
    }
}

async fn launch(
    slot: &Slot,
    route: &Route,
    upstream: Option<&Upstream>,
    pinning: &Pinning,
    target: &Target,
    placement: Option<&Placement>,
    failed: &mut Sample,
) -> Result<Running, String> {
    let upstream = placement.and_then(|p| p.upstream.as_ref()).or(upstream);
    let mut last_error = String::new();
    // The port is picked by binding and releasing; retry if something took it.
    for _ in 0..3 {
        let work = short_tempdir()?;
        let (inbound, via) = match placement {
            // A tailnet node with a SOCKS5 inbound inside its namespace.
            Some(p) if p.socks_inside && !slot.adapter.tun_on_tailnet() => {
                let listen = SocketAddr::from(([127, 0, 0, 1], 1080));
                (
                    Inbound::Socks(listen),
                    Via::SocksIn(p.socket.clone(), listen, target.tls.clone()),
                )
            }
            Some(p) => (
                Inbound::Tun(
                    p.tun_index,
                    if slot.shape {
                        rivulet_core::ios_shape::MTU
                    } else {
                        crate::adapter::TUN_MTU
                    },
                ),
                Via::Direct(p.socket.clone(), p.dest),
            ),
            None => {
                let listen = free_port()?;
                (
                    Inbound::Socks(listen),
                    Via::Socks(listen, target.tls.clone()),
                )
            }
        };
        let mut inner = slot
            .adapter
            .command(route, upstream, inbound, work.path())?;
        if slot.shape && ["rivulet", BASELINE].contains(&slot.adapter.kind()) {
            inner.args(["--shape", "ios"]);
        }
        let program = inner.get_program().to_owned();
        let mut command = match placement {
            Some(p) => (p.wrap)(&inner),
            None => inner,
        };
        let scope = if slot.shape {
            use std::sync::atomic::{AtomicU64, Ordering};
            static NEXT_SCOPE: AtomicU64 = AtomicU64::new(0);
            let (scope, wrapped) = crate::shape::Scope::wrap(
                &command,
                std::process::id(),
                NEXT_SCOPE.fetch_add(1, Ordering::Relaxed),
            );
            command = wrapped;
            Some(scope)
        } else {
            None
        };
        let log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&slot.log)
            .map_err(|e| format!("open {}: {e}", slot.log.display()))?;
        command.stderr(Stdio::from(log));
        let started = Instant::now();
        let child = pin::spawn(&mut command, &pinning.client)
            .map_err(|e| format!("start {}: {e}", slot.id))?;
        let pid = child.id();
        if placement.is_some() {
            // `ip netns exec` became the program: record it by its own name.
            guard::cleanup::register(pid, &program);
        }
        let mut process = Running {
            child,
            scope,
            pid,
            via,
            work,
            ready_after: Duration::ZERO,
            udp_bind: placement.and_then(|p| p.udp_bind.clone()),
            tailnet: placement.and_then(|p| p.tailnet.clone()),
        };
        let routed = placement.map(|p| p.routed.clone());
        match wait_ready(slot, &mut process, target, routed, started).await {
            Ok(()) => return Ok(process),
            Err(error) => {
                last_error = error;
                if let Some(scope) = &process.scope {
                    scope.record(failed);
                }
                let oom = failed
                    .values
                    .get("memory_events_oom_kill")
                    .is_some_and(|&n| n > 0.0);
                process.stop();
                if oom {
                    return Err(format!(
                        "{} cgroup OOM kill at start-up ({last_error})",
                        slot.id
                    ));
                }
            }
        }
    }
    Err(format!(
        "{} did not start: {last_error} (log: {})",
        slot.id,
        slot.log.display()
    ))
}

/// Waits until a round trip through the client works. With a TUN, the
/// route to the target must lead into it first: the target is reachable
/// without the client too, so a round trip alone could bypass it.
async fn wait_ready(
    slot: &Slot,
    process: &mut Running,
    target: &Target,
    routed: Option<Arc<dyn Fn() -> Result<(), String> + Send + Sync>>,
    started: Instant,
) -> Result<(), String> {
    // A tailnet node registers and learns the peer first.
    let limit = if process.tailnet.is_some() {
        READY_TIMEOUT * 4
    } else {
        READY_TIMEOUT
    };
    let deadline = Instant::now() + limit;
    let mut last = String::from("not ready");
    while Instant::now() < deadline {
        if !process.alive() {
            return Err(format!("exited during start-up ({last})"));
        }
        if let Some(routed) = &routed
            && let Err(e) = routed()
        {
            last = e;
            tokio::time::sleep(Duration::from_millis(20)).await;
            continue;
        }
        let attempt = tokio::time::timeout_at(deadline.into(), async {
            if process.tailnet.is_some() {
                first_round_trip(&process.via, target).await
            } else {
                driver::round_trips(&process.via, target.addr(0), 0, 1, 1)
                    .await
                    .map_err(String::from)
            }
        })
        .await
        .unwrap_or_else(|_| Err("the first round trip did not complete".into()));
        if attempt.is_ok() && process.ready_after.is_zero() {
            // The first round trip through it, before program-specific checks.
            process.ready_after = started.elapsed();
        }
        match attempt {
            Ok(_) => match slot.adapter.ready(process.work.path()) {
                Ok(()) => return Ok(()),
                Err(e) => last = e,
            },
            Err(e) => last = e,
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Err(format!("not ready after {} s: {last}", limit.as_secs()))
}

async fn warm_up(
    profile: &Profile,
    target: &Target,
    via: &Via,
    round: u32,
    index: usize,
) -> Result<(), driver::Failure> {
    let seed = u64::from(round) << 32 | 0xffff << 16 | index as u64;
    let none = || Ok::<(), driver::Failure>(());
    for op in [Op::Upload, Op::Download] {
        driver::transfer(via, target, op, 1, profile.warmup_bytes, seed, none).await?;
    }
    driver::round_trips(via, target.addr(0), profile.warmup_requests, 1, seed).await?;
    Ok(())
}

/// Measured values of one sample, before they become a [`Sample`].
#[derive(Default)]
struct Filled {
    values: BTreeMap<String, f64>,
    cpu: Option<procstat::CpuDelta>,
    host_cpu: Option<procstat::HostCpuDelta>,
    elapsed_s: Option<f64>,
    bytes: Option<u64>,
    udp_trial: Option<udp::RateTrial>,
}

impl Filled {
    fn into_sample(self, sample: Sample) -> Sample {
        Sample {
            values: self.values,
            cpu: self.cpu,
            host_cpu: self.host_cpu,
            elapsed_s: self.elapsed_s,
            bytes: self.bytes,
            udp_trial: self.udp_trial,
            ..sample
        }
    }
}

fn percentiles(values: &[f64]) -> BTreeMap<String, f64> {
    BTreeMap::from([
        ("p50_us".to_owned(), crate::stats::percentile(values, 0.50)),
        ("p99_us".to_owned(), crate::stats::percentile(values, 0.99)),
    ])
}

async fn idle_cpu(server: Option<u32>) -> Result<HostCpuWindow, String> {
    let read = || HostCpuSample::read(server).map_err(|e| format!("read idle host CPU: {e}"));
    tokio::time::sleep(Scenario::SETTLE).await;
    let next = || async {
        tokio::time::sleep(Scenario::IDLE_WINDOW).await;
        read()
    };
    let a = read()?;
    let b = next().await?;
    let c = next().await?;
    let d = next().await?;
    Ok(HostCpuWindow::median_idle([
        a.until(&b),
        b.until(&c),
        c.until(&d),
    ]))
}

async fn measure(
    scenario: &Scenario,
    process: &Running,
    target: &Target,
    seed: u64,
    profile: &Profile,
    server: Option<&FixedServer>,
    idle: Option<HostCpuWindow>,
) -> Result<Filled, driver::Failure> {
    let (pid, via) = (process.pid, &process.via);
    let host = || {
        HostCpuSample::read(server.map(FixedServer::pid))
            .map_err(|e| driver::Failure::from(format!("read host CPU: {e}")))
    };
    let probe = || {
        let cpu =
            procstat::cpu(pid).map_err(|e| driver::Failure::from(format!("read CPU time: {e}")))?;
        Ok::<_, driver::Failure>((cpu, idle.map(|_| host()).transpose()?))
    };
    let finish = |before: (procstat::CpuSample, Option<HostCpuSample>),
                  after: (procstat::CpuSample, Option<HostCpuSample>)| {
        let cpu = before.0.until(&after.0);
        let host = before
            .1
            .zip(after.1)
            .zip(idle)
            .map(|((before, after), idle)| before.until(&after).subtract_idle(idle));
        (cpu, host)
    };
    match &scenario.workload {
        Workload::IdleMemory => Err("idle memory is measured at start-up".into()),
        Workload::Contact => Err("contact is measured at start-up".into()),
        Workload::Rebind => rebind(process, target).await.map_err(Into::into),
        Workload::BurstIdle { .. } => Err("bursts are measured after the other scenarios".into()),
        Workload::Transfer {
            direction,
            connections,
            bytes_per_connection,
        } => {
            let op = match direction {
                Direction::Upload => Op::Upload,
                // Earlier flows on a shared tunnel can otherwise buffer entire
                // downloads while the last connection is still opening.
                Direction::Download if profile.suite.is_tsubasa() => Op::BurstDownload,
                Direction::Download => Op::Download,
            };
            let t = driver::transfer(
                via,
                target,
                op,
                *connections as usize,
                *bytes_per_connection,
                seed,
                probe,
            )
            .await?;
            let (delta, host_cpu) = finish(t.before, t.after);
            let seconds = t.elapsed.as_secs_f64();
            let gib = t.bytes as f64 / GIB;
            let mut values = BTreeMap::from([
                ("cpu_ms_per_gib".to_owned(), delta.ns as f64 / 1e6 / gib),
                (
                    "gbit_per_s".to_owned(),
                    t.bytes as f64 * 8.0 / seconds / 1e9,
                ),
            ]);
            if let Some(host) = &host_cpu {
                values.insert(
                    report::HOST_CPU_METRIC.into(),
                    host.attributable_ns() / 1e6 / gib,
                );
            }
            Ok(Filled {
                values,
                host_cpu,
                cpu: Some(delta),
                elapsed_s: Some(seconds),
                bytes: Some(t.bytes),
                ..Filled::default()
            })
        }
        Workload::RoundTrip { requests } => {
            let began = Instant::now();
            let times = driver::round_trips(
                via,
                target.addr(seed as usize),
                profile.warmup_requests,
                *requests,
                seed,
            )
            .await?;
            Ok(Filled {
                values: percentiles(&times),
                elapsed_s: Some(began.elapsed().as_secs_f64()),
                ..Filled::default()
            })
        }
        Workload::SmallMessages {
            connections,
            requests_per_connection,
        } => {
            let (latencies, elapsed, before, after) = driver::small_messages(
                via,
                target,
                *connections,
                *requests_per_connection,
                seed,
                probe,
            )
            .await?;
            let (cpu, host_cpu) = finish(before, after);
            let seconds = elapsed.as_secs_f64();
            let messages = latencies.len() as f64;
            let mut values = percentiles(&latencies);
            values.insert("messages_per_s".into(), messages / seconds);
            values.insert(
                "cpu_ms_per_million_messages".into(),
                cpu.ns as f64 / messages,
            );
            if let Some(host) = &host_cpu {
                values.insert(
                    "host_cpu_ms_per_million_messages".into(),
                    host.attributable_ns() / messages,
                );
            }
            Ok(Filled {
                values,
                host_cpu,
                elapsed_s: Some(seconds),
                cpu: Some(cpu),
                ..Filled::default()
            })
        }
        Workload::UdpRoundTrip { requests } => {
            let began = Instant::now();
            let times = udp::round_trips(
                via,
                target.udp_socket()?,
                process.udp_bind.as_ref(),
                profile.warmup_requests,
                *requests,
                seed,
            )
            .await?;
            Ok(Filled {
                values: percentiles(&times),
                elapsed_s: Some(began.elapsed().as_secs_f64()),
                ..Filled::default()
            })
        }
        Workload::UdpRate {
            payload_bytes,
            flows,
            probe_ms,
            confirm_ms,
        } => {
            let receiver = target.udp_rate_runtime.as_ref().expect("UDP rate runtime");
            let sockets = {
                let _entered = receiver.enter();
                (0..*flows)
                    .map(|_| target.udp_socket())
                    .collect::<Result<_, _>>()?
            };
            let (trial, (before, after)) = udp::rate(
                via,
                (sockets, receiver),
                process.udp_bind.as_ref(),
                *payload_bytes,
                (*probe_ms, *confirm_ms),
                seed,
                &probe,
            )
            .await?;
            let (cpu, host_cpu) = finish(before, after);
            let mut values = BTreeMap::from([
                ("packets_per_s".into(), trial.packets_per_s()),
                (
                    "cpu_ms_per_million_packets".into(),
                    trial.cpu_ms_per_million_packets(&cpu),
                ),
            ]);
            if let Some(host) = &host_cpu {
                values.insert(
                    "host_cpu_ms_per_million_packets".into(),
                    host.attributable_ns() / f64::from(trial.received),
                );
            }
            Ok(Filled {
                values,
                host_cpu,
                elapsed_s: Some(trial.duration_ms as f64 / 1000.0),
                bytes: Some(u64::from(trial.received) * *payload_bytes as u64),
                cpu: Some(cpu),
                udp_trial: Some(trial),
            })
        }
        Workload::Setup { connections, .. } => {
            let before = probe()?;
            let began = Instant::now();
            let times = driver::setups(via, target, *connections, seed).await?;
            let elapsed = began.elapsed().as_secs_f64();
            let (cpu, host_cpu) = finish(before, probe()?);
            let mut values = percentiles(&times);
            if let Some(host) = &host_cpu {
                let per_connection = 1e6 * f64::from(*connections);
                values.insert(
                    "host_cpu_ms_per_connection".into(),
                    host.attributable_ns() / per_connection,
                );
                values.insert(
                    "cpu_ms_per_connection".into(),
                    cpu.ns as f64 / per_connection,
                );
            }
            Ok(Filled {
                values,
                cpu: Some(cpu),
                host_cpu,
                elapsed_s: Some(elapsed),
                ..Filled::default()
            })
        }
        Workload::HeldMemory { connections } => {
            let memory = || procstat::memory(pid).map_err(|e| format!("read memory: {e}"));
            let before = memory()?;
            let streams = driver::hold(via, target, *connections, seed).await?;
            tokio::time::sleep(HOLD_SETTLE).await;
            let held = memory()?;
            driver::release(streams).await?;
            Ok(Filled {
                values: BTreeMap::from([
                    ("rss_kib".to_owned(), held.rss_kib as f64),
                    (
                        "kib_per_connection".to_owned(),
                        (held.rss_kib as f64 - before.rss_kib as f64) / f64::from(*connections),
                    ),
                ]),
                ..Filled::default()
            })
        }
    }
}

/// A round trip through a tailnet client as soon as one works: a fresh
/// attempt every 100 ms, each given 3 s, the first to succeed wins (for at
/// most a second). A connection opened before the client's routes or
/// WireGuard session were in place may wait for TCP's retransmission (or
/// keep a source address the tailnet drops); the next attempt does not.
async fn first_round_trip(via: &Via, target: &Target) -> Result<Vec<f64>, String> {
    let mut attempts = tokio::task::JoinSet::new();
    let mut last = String::from("no answer");
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        let (via, addr) = (via.clone(), target.addr(0));
        attempts.spawn(async move {
            tokio::time::timeout(
                Duration::from_secs(3),
                driver::round_trips(&via, addr, 0, 1, 1),
            )
            .await
            .unwrap_or_else(|_| Err("no answer within 3 s".into()))
        });
        let tick = tokio::time::sleep(Duration::from_millis(100));
        tokio::pin!(tick);
        loop {
            tokio::select! {
                () = &mut tick => break,
                done = attempts.join_next(), if !attempts.is_empty() => match done {
                    Some(Ok(Ok(times))) => return Ok(times),
                    Some(Ok(Err(e))) => last = e.into(),
                    Some(Err(e)) => last = e.to_string(),
                    None => {}
                },
            }
        }
        if Instant::now() > deadline {
            return Err(last);
        }
    }
}

/// Round trips per window of [`until_direct`].
#[cfg(target_os = "linux")]
const WINDOW_REQUESTS: u32 = 20;
/// Bytes of control and DERP traffic a window may see and still count as
/// direct (map keep-alives, endpoint updates).
#[cfg(target_os = "linux")]
const WINDOW_RELAY_SLACK: u64 = 1500;
/// How long [`until_direct`] waits for the direct path.
#[cfg(target_os = "linux")]
const DIRECT_LIMIT: Duration = Duration::from_secs(30);

/// How long, from now, until a window of round trips through the client
/// goes over the direct path: UDP with the peer moves (from the second
/// interface only, with `second`) while TCP with Headscale (DERP) hardly
/// does. The windows run back to back; the time is the start of the
/// first direct one.
#[cfg(target_os = "linux")]
async fn until_direct(
    process: &Running,
    target: &Target,
    second: bool,
) -> Result<Duration, String> {
    let tailnet = process.tailnet.as_ref().ok_or("not a tailnet client")?;
    let (net, index) = (tailnet.net.clone(), tailnet.index);
    let read = move || -> Result<(u64, u64), String> {
        let (udp, tcp) = net.bytes(index)?;
        if second {
            Ok((net.second_udp(index)?, tcp))
        } else {
            Ok((udp, tcp))
        }
    };
    let began = Instant::now();
    loop {
        let window = began.elapsed();
        let (udp0, tcp0) = tokio::task::block_in_place(&read)?;
        // A failed exchange (the path in flux) is a window on DERP.
        let exchanged =
            driver::round_trips(&process.via, target.addr(0), 0, WINDOW_REQUESTS, 0).await;
        let (udp1, tcp1) = tokio::task::block_in_place(&read)?;
        if exchanged.is_ok() && udp1 > udp0 && tcp1 - tcp0 <= WINDOW_RELAY_SLACK {
            return Ok(window);
        }
        if began.elapsed() > DIRECT_LIMIT {
            return Err(format!(
                "not direct within {} s (last window: {} UDP bytes, {} to Headscale)",
                DIRECT_LIMIT.as_secs(),
                udp1 - udp0,
                tcp1 - tcp0
            ));
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[cfg(not(target_os = "linux"))]
async fn until_direct(_: &Running, _: &Target, _: bool) -> Result<Duration, String> {
    Err("the Tailscale suite runs on Linux only".into())
}

/// [`Workload::Rebind`]: the client moves to its second interface while
/// exchanging messages; how long until the direct path carries them
/// again. The network is put back afterwards.
#[cfg(target_os = "linux")]
async fn rebind(process: &Running, target: &Target) -> Result<Filled, String> {
    let tailnet = process.tailnet.as_ref().ok_or("not a tailnet client")?;
    // Direct before the change, or the result means nothing.
    until_direct(process, target, false).await?;
    tailnet.net.change(tailnet.index)?;
    let again = until_direct(process, target, true).await;
    let restored = tailnet.net.restore(tailnet.index);
    let again = again?;
    restored?;
    Ok(Filled {
        values: BTreeMap::from([("direct_again_ms".to_owned(), again.as_secs_f64() * 1e3)]),
        ..Filled::default()
    })
}

#[cfg(not(target_os = "linux"))]
async fn rebind(_: &Running, _: &Target) -> Result<Filled, String> {
    Err("the Tailscale suite runs on Linux only".into())
}
