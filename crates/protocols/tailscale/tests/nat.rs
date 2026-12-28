//! Direct paths through NATs, end to end: Headscale (with its DERP and STUN
//! server) on a "public" network, an official `tailscaled` behind one NAT
//! and Rivulet's Tailscale endpoint behind another, each in a network
//! namespace, the NATs made with nftables.
//!
//! ```text
//!  tsn-ha 10.0.1.2 ── 10.0.1.1 tsn-na 198.18.1.2 ── 198.18.1.1
//!   tailscaled "peer",     10.0.4.1   NAT           tsn-pub  198.18.0.1: Headscale, DERP, STUN
//!   a TCP server              │
//!  tsn-hc 10.0.4.3 ───────────┘
//!   tailscaled "lanpeer"  10.0.5.3 ── 10.0.5.2 (second LAN, nothing else on it)
//!  tsn-hb 10.0.2.2 ── 10.0.2.1 tsn-nb 198.18.2.2 ── 198.18.2.1
//!   Rivulet (the test) 10.0.3.2 ── 10.0.3.1 tsn-nc 198.18.3.2 ── 198.18.3.1 (second uplink)
//! ```
//!
//! In order: with endpoint-independent NATs the peers go direct and TCP
//! runs over the direct path (counted in `tsn-pub`); the fixed
//! `listen_port` is the port the peer sees; Rivulet reports the second
//! LAN's address too, and `lanpeer` and Rivulet go direct across it;
//! dropping UDP between the NATs falls back to DERP without breaking the
//! connection and lifting the drop goes direct again; switching Rivulet's
//! default route to the second uplink while idle makes it rebind and report
//! new endpoints within seconds, and traffic goes direct again through the
//! new NAT; after half a minute without a network the control connection
//! is back within seconds of its return; `direct: false` stays on DERP and opens no UDP socket; with
//! address-and-port-dependent ("symmetric") NATs the peers stay on DERP;
//! with those NATs still, but `miniupnpd` on Rivulet's NAT, Rivulet maps
//! its port (with NAT-PMP, then with UPnP alone), reports the mapped
//! address, the peers go direct through it, and stopping the endpoint
//! releases the mapping.
//! With `TSN_THROUGHPUT=1`, throughput over both paths, and between two
//! `tailscaled` as a reference, is printed (not by default: other tasks
//! measure in the same VM).
//!
//! `peer_restart` holds Rivulet's WireGuard session and direct path to the
//! peer, then changes the peer four ways: it restarts on the same port
//! (sessions lost), restarts on another port (sessions and endpoint), its
//! NAT rebinds it to another public port (endpoint only), and it restarts
//! while Headscale holds every change back (its new disco key comes only
//! over TSMP). Each time,
//! the application's next accesses (a new connection and an echo, one
//! second each, 200 ms apart) must work again within `recovery_limit`.
//! With `TSN_REFERENCE=1` an official `tailscaled` in Rivulet's place goes
//! through the same changes, for comparison.
//!
//! The endpoint is built outside the engine, so the test plays the
//! engine's part for network changes: a default route monitor in Rivulet's
//! namespace bumps the socket policy's network changes and sets its
//! gateway.
//!
//! Linux only, needs root and `miniupnpd` (the nftables build). Ignored by
//! default; run it in the `sandbox-linux` VM after
//! `cargo run -p rivulet-conformance -- fetch`:
//!
//! ```sh
//! cargo test --release -p rivulet-proto-tailscale --test nat \
//!     --config 'target."cfg(all())".runner="sudo -E"' -- --ignored --nocapture
//! ```
//!
//! The two tests share the namespaces and take turns.
//!
//! Every run logs Rivulet at debug to `rivulet.log` and the test's own
//! steps (each access, change and restart) to `timeline.log` in its work
//! directory, all in UTC. When a test fails, those and the logs of
//! Headscale and each `tailscaled` are copied to
//! `target/tmp/nat/<test>-<unix time>` (owned by root) and the path is
//! printed. `TSN_KEEP=1` keeps the whole work directory and the namespaces.
#![cfg(target_os = "linux")]

use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    cancel::CancellationToken,
    component::{
        BoxFuture, BuildContext, Endpoint, EndpointFactory, FlowSink, ResolveStrategy, Resolver,
        SettingsFactory,
    },
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, Network},
    generation::Generation,
    offer::{DatagramOffer, StreamOffer},
    tag::Tag,
};
use rivulet_proto_tailscale::TailscaleFactory;
use rivulet_transport::{DialOptions, EgressPolicy, RuntimeEgress, SystemDialer};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::{IpAddr, SocketAddr, TcpListener, TcpStream},
    os::fd::AsFd,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, Once, PoisonError},
    time::{Duration, Instant, SystemTime},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::{sleep, timeout},
};
use tracing::Level;
use tracing_subscriber::{
    Layer, filter::LevelFilter, filter::Targets, fmt, layer::SubscriberExt, util::SubscriberInitExt,
};

const PUB: &str = "tsn-pub";
const NAT_A: &str = "tsn-na";
const HOST_A: &str = "tsn-ha";
const NAT_B: &str = "tsn-nb";
const HOST_B: &str = "tsn-hb";
const NAT_C: &str = "tsn-nc";
const HOST_C: &str = "tsn-hc";
const NAMESPACES: [&str; 7] = [PUB, NAT_A, HOST_A, NAT_B, HOST_B, NAT_C, HOST_C];
const SERVER: &str = "198.18.0.1";
const WAN_A: &str = "198.18.1.2";
const WAN_B: &str = "198.18.2.2";
const WAN_C: &str = "198.18.3.2";
/// Rivulet's fixed `listen_port`.
const LISTEN_PORT: u16 = 41641;
/// The TCP service on tailscaled's side, served on its loopback.
const SERVICE_PORT: u16 = 8000;
const WAIT: Duration = Duration::from_secs(90);
/// Bytes per throughput sample.
const THROUGHPUT_BYTES: u64 = 256 << 20;
const THROUGHPUT_ROUNDS: usize = 3;

struct NoResolver;
impl Resolver for NoResolver {
    fn resolve<'a>(
        &'a self,
        _: &'a DomainName,
        _: ResolveStrategy,
    ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
        Box::pin(async {
            Err(FlowError::new(
                FlowErrorKind::Dns,
                "test uses addresses only",
            ))
        })
    }
}

/// The target of the test's own steps (`timeline.log`).
const TIMELINE: &str = "timeline";

/// The running test's log files in its work directory: `rivulet.log`
/// (Rivulet at debug, with the steps) and `timeline.log` (the steps).
static LOGS: Mutex<Option<(std::fs::File, std::fs::File)>> = Mutex::new(None);

#[derive(Clone, Copy)]
enum LogFile {
    Rivulet,
    Timeline,
}

impl Write for LogFile {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut logs = LOGS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((rivulet, timeline)) = logs.as_mut() {
            match self {
                Self::Rivulet => rivulet.write_all(buf)?,
                Self::Timeline => timeline.write_all(buf)?,
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Logs Rivulet at debug and the test's steps into `dir`, every run (with
/// `RUST_LOG` set, also everything at debug to stderr), and returns what
/// keeps the logs when the test fails. All logs are in UTC: the external
/// processes run with `TZ=UTC`.
fn evidence(dir: &Path, test: &'static str) -> Evidence {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        let rivulet = Targets::new()
            .with_target("rivulet_proto_tailscale", Level::DEBUG)
            .with_target("rivulet_wireguard", Level::DEBUG)
            .with_target(TIMELINE, Level::INFO);
        let steps = Targets::new().with_target(TIMELINE, Level::INFO);
        let stderr = std::env::var_os("RUST_LOG").map(|_| {
            fmt::layer()
                .with_writer(std::io::stderr)
                .with_filter(LevelFilter::DEBUG)
        });
        let _ = tracing_subscriber::registry()
            .with(
                fmt::layer()
                    .with_ansi(false)
                    .with_writer(|| LogFile::Rivulet)
                    .with_filter(rivulet),
            )
            .with(
                fmt::layer()
                    .with_ansi(false)
                    .with_writer(|| LogFile::Timeline)
                    .with_filter(steps),
            )
            .with(stderr)
            .try_init();
    });
    let create = |name| std::fs::File::create(dir.join(name)).unwrap();
    *LOGS.lock().unwrap_or_else(PoisonError::into_inner) =
        Some((create("rivulet.log"), create("timeline.log")));
    Evidence {
        dir: dir.to_owned(),
        test,
    }
}

/// When the test fails (an assertion, a limit, a step that never
/// happens), copies the logs of its work directory (Rivulet's, the steps,
/// Headscale's and every tailscaled's) to
/// `CARGO_TARGET_TMPDIR/nat/<test>-<unix time>`.
struct Evidence {
    dir: PathBuf,
    test: &'static str,
}

impl Drop for Evidence {
    fn drop(&mut self) {
        drop(LOGS.lock().unwrap_or_else(PoisonError::into_inner).take());
        if !std::thread::panicking() {
            return;
        }
        let secs = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let keep = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join("nat")
            .join(format!("{}-{secs}", self.test));
        copy_logs(&self.dir, &keep);
        eprintln!("logs of the failed run: {}", keep.display());
    }
}

fn copy_logs(from: &Path, to: &Path) {
    let Ok(entries) = std::fs::read_dir(from) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            copy_logs(&path, &to.join(entry.file_name()));
        } else if path.extension().is_some_and(|e| e == "log") {
            let _ = std::fs::create_dir_all(to);
            let _ = std::fs::copy(&path, to.join(entry.file_name()));
        }
    }
}

/// A child process killed when the test ends.
struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The namespaces, deleted when the test ends.
struct Topology;
impl Drop for Topology {
    fn drop(&mut self) {
        if std::env::var_os("TSN_KEEP").is_some() {
            return;
        }
        for ns in NAMESPACES {
            let _ = Command::new("ip").args(["netns", "del", ns]).status();
        }
    }
}

fn fixtures() -> PathBuf {
    std::env::var_os("RIVULET_TS_FIXTURES").map_or_else(
        || {
            Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo"))
                .join("../../../target/conformance/fixtures")
        },
        PathBuf::from,
    )
}

fn run(command: &mut Command) -> String {
    let output = command.output().expect("command runs");
    assert!(
        output.status.success(),
        "{command:?} failed: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

/// Runs a command in a namespace.
fn ns(namespace: &str, args: &[&str]) -> String {
    run(Command::new("ip")
        .args(["netns", "exec", namespace])
        .args(args))
}

/// Enters a namespace with the calling thread (and threads it starts).
fn enter(namespace: &str) {
    let file = std::fs::File::open(format!("/run/netns/{namespace}")).unwrap();
    rustix::thread::move_into_link_name_space(
        file.as_fd(),
        Some(rustix::thread::LinkNameSpaceType::Network),
    )
    .unwrap();
}

/// Runs `f` on a thread of its own in `namespace`.
fn in_namespace<T: Send + 'static>(
    namespace: &'static str,
    f: impl FnOnce() -> T + Send + 'static,
) -> std::thread::JoinHandle<T> {
    std::thread::spawn(move || {
        enter(namespace);
        f()
    })
}

fn veth(a: (&str, &str, &str), b: (&str, &str, &str)) {
    run(Command::new("ip").args([
        "link", "add", a.1, "netns", a.0, "type", "veth", "peer", "name", b.1, "netns", b.0,
    ]));
    for (namespace, name, address) in [a, b] {
        ns(namespace, &["ip", "addr", "add", address, "dev", name]);
        ns(namespace, &["ip", "link", "set", name, "up"]);
    }
}

/// How a NAT maps a host's UDP port.
#[derive(Clone, Copy, Debug)]
enum Nat {
    /// The same public port for every destination (Linux keeps the source
    /// port when it can): "easy", hole punching works.
    EndpointIndependent,
    /// Endpoint-independent, but UDP leaves from this public port: the NAT
    /// rebound the host's port while the host kept its socket.
    Rebound(u16),
    /// A random public port per destination: "hard".
    Symmetric,
}

fn set_nat(namespace: &str, nat: Nat) {
    tracing::info!(target: TIMELINE, namespace, ?nat, "NAT");
    let masquerade = match nat {
        Nat::EndpointIndependent => "oifname \"wan\" masquerade".to_owned(),
        Nat::Rebound(port) => format!(
            "oifname \"wan\" meta l4proto udp masquerade to :{port}\n  oifname \"wan\" masquerade"
        ),
        Nat::Symmetric => "oifname \"wan\" masquerade random".to_owned(),
    };
    // Like a home router, the NAT drops new connections from the WAN to
    // itself. Without that, a peer's probe arriving before this side sent
    // anything leaves a conntrack entry for the NAT's own address, and the
    // NAT then maps this side's packets to that peer to another port.
    let rules = format!(
        "flush ruleset\ntable ip nat {{\n chain post {{\n  type nat hook postrouting priority srcnat;\n  {masquerade}\n }}\n}}\ntable inet filter {{\n chain input {{\n  type filter hook input priority 0;\n  iifname \"wan\" ct state new drop\n }}\n}}\n"
    );
    let file = std::env::temp_dir().join(format!("{namespace}.nft"));
    std::fs::write(&file, rules).unwrap();
    ns(namespace, &["nft", "-f", file.to_str().unwrap()]);
    // Forget the mappings made under the old rules.
    let _ = Command::new("ip")
        .args(["netns", "exec", namespace, "conntrack", "-F"])
        .output();
}

/// Builds the namespaces and links of the diagram above.
fn topology() -> Topology {
    for namespace in NAMESPACES {
        let _ = Command::new("ip")
            .args(["netns", "del", namespace])
            .status();
    }
    for namespace in NAMESPACES {
        run(Command::new("ip").args(["netns", "add", namespace]));
        ns(namespace, &["ip", "link", "set", "lo", "up"]);
    }
    let topology = Topology;
    ns(
        PUB,
        &["ip", "addr", "add", &format!("{SERVER}/32"), "dev", "lo"],
    );
    veth(
        (PUB, "to-a", "198.18.1.1/24"),
        (NAT_A, "wan", &format!("{WAN_A}/24")),
    );
    veth(
        (PUB, "to-b", "198.18.2.1/24"),
        (NAT_B, "wan", &format!("{WAN_B}/24")),
    );
    veth(
        (NAT_A, "lan", "10.0.1.1/24"),
        (HOST_A, "eth0", "10.0.1.2/24"),
    );
    veth(
        (NAT_B, "lan", "10.0.2.1/24"),
        (HOST_B, "eth0", "10.0.2.2/24"),
    );
    veth(
        (PUB, "to-c", "198.18.3.1/24"),
        (NAT_C, "wan", &format!("{WAN_C}/24")),
    );
    veth(
        (NAT_C, "lan", "10.0.3.1/24"),
        (HOST_B, "eth2", "10.0.3.2/24"),
    );
    veth(
        (NAT_A, "lan2", "10.0.4.1/24"),
        (HOST_C, "eth0", "10.0.4.3/24"),
    );
    veth(
        (HOST_B, "eth1", "10.0.5.2/24"),
        (HOST_C, "eth1", "10.0.5.3/24"),
    );
    for (namespace, gateway) in [
        (NAT_A, "198.18.1.1"),
        (NAT_B, "198.18.2.1"),
        (NAT_C, "198.18.3.1"),
        (HOST_A, "10.0.1.1"),
        (HOST_B, "10.0.2.1"),
        (HOST_C, "10.0.4.1"),
    ] {
        ns(
            namespace,
            &["ip", "route", "add", "default", "via", gateway],
        );
    }
    for namespace in [PUB, NAT_A, NAT_B, NAT_C] {
        ns(namespace, &["sysctl", "-qw", "net.ipv4.ip_forward=1"]);
    }
    // Through the NATs `lanpeer` is a millisecond further than across the
    // second LAN, as a real LAN is closer than the internet. Without it
    // both paths take about 0.1 ms, jitter exceeds the 20% that Go's
    // `betterAddr` grants a private address, and the last pong decides.
    ns(
        NAT_A,
        &[
            "tc", "qdisc", "add", "dev", "lan2", "root", "netem", "delay", "1ms",
        ],
    );
    // Count UDP between the two NATs (the direct path) and TCP to the
    // server (control and DERP) where they cross.
    let counters = format!(
        "table inet count {{\n counter direct_bytes {{ }}\n counter relay_bytes {{ }}\n chain forward_count {{\n  type filter hook forward priority 0;\n  ip saddr {{ {WAN_A}, {WAN_B} }} ip daddr {{ {WAN_A}, {WAN_B} }} meta l4proto udp counter name direct_bytes\n }}\n chain input_count {{\n  type filter hook input priority 0;\n  ip daddr {SERVER} tcp dport 443 counter name relay_bytes\n }}\n chain output_count {{\n  type filter hook output priority 0;\n  ip saddr {SERVER} tcp sport 443 counter name relay_bytes\n }}\n}}\n"
    );
    let file = std::env::temp_dir().join("tsn-count.nft");
    std::fs::write(&file, counters).unwrap();
    ns(PUB, &["nft", "-f", file.to_str().unwrap()]);
    set_nat(NAT_A, Nat::EndpointIndependent);
    set_nat(NAT_B, Nat::EndpointIndependent);
    set_nat(NAT_C, Nat::EndpointIndependent);
    topology
}

/// Points Rivulet's default route at an uplink: `10.0.2.1` (NAT B) or
/// `10.0.3.1` (NAT C).
fn uplink(gateway: &str) {
    ns(
        HOST_B,
        &["ip", "route", "replace", "default", "via", gateway],
    );
}

/// The endpoints Headscale stored for the node `hostname`, read from its
/// database (its CLI does not show them).
fn stored_endpoints(dir: &Path, hostname: &str) -> Vec<String> {
    let script = "import sqlite3, sys\n\
        c = sqlite3.connect(sys.argv[1])\n\
        row = c.execute('select endpoints from nodes where hostname = ?', (sys.argv[2],)).fetchone()\n\
        print(row[0] if row else '[]')";
    let out = run(Command::new("python3")
        .args(["-c", script])
        .arg(dir.join("db.sqlite"))
        .arg(hostname));
    serde_json::from_str(out.trim()).unwrap_or_default()
}

/// Whether to measure throughput (`TSN_THROUGHPUT`).
fn measuring() -> bool {
    std::env::var_os("TSN_THROUGHPUT").is_some()
}

/// Bytes counted by a named counter in `tsn-pub`.
fn counter(name: &str) -> u64 {
    let out = ns(
        PUB,
        &["nft", "-j", "list", "counter", "inet", "count", name],
    );
    let value: Value = serde_json::from_str(&out).unwrap();
    value["nftables"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|item| item["counter"]["bytes"].as_u64())
        .unwrap()
}

/// Drops (or stops dropping) UDP between the NATs, in `tsn-pub`.
fn block_direct(block: bool) {
    if block {
        let rules = format!(
            "table inet block {{\n chain forward_block {{\n  type filter hook forward priority -10;\n  ip saddr {{ {WAN_A}, {WAN_B} }} ip daddr {{ {WAN_A}, {WAN_B} }} meta l4proto udp drop\n }}\n}}\n"
        );
        let file = std::env::temp_dir().join("tsn-block.nft");
        std::fs::write(&file, rules).unwrap();
        ns(PUB, &["nft", "-f", file.to_str().unwrap()]);
    } else {
        ns(PUB, &["nft", "delete", "table", "inet", "block"]);
    }
}

/// A CA and a certificate for the server address signed by it.
fn certificates(dir: &Path) {
    let openssl = |args: &[&str]| run(Command::new("openssl").args(args).current_dir(dir));
    let key = [
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:P-256",
        "-nodes",
    ];
    openssl(
        &[
            &["req", "-x509"],
            &key[..],
            &[
                "-keyout",
                "ca.key",
                "-out",
                "ca.pem",
                "-days",
                "2",
                "-subj",
                "/CN=rivulet test CA",
            ],
        ]
        .concat(),
    );
    openssl(
        &[
            &["req"],
            &key[..],
            &[
                "-keyout",
                "server.key",
                "-out",
                "server.csr",
                "-subj",
                &format!("/CN={SERVER}"),
            ],
        ]
        .concat(),
    );
    std::fs::write(
        dir.join("ext.cnf"),
        format!(
            "subjectAltName=IP:{SERVER}\nextendedKeyUsage=serverAuth\nbasicConstraints=CA:FALSE\n"
        ),
    )
    .unwrap();
    openssl(&[
        "x509",
        "-req",
        "-in",
        "server.csr",
        "-CA",
        "ca.pem",
        "-CAkey",
        "ca.key",
        "-CAcreateserial",
        "-out",
        "server.pem",
        "-days",
        "2",
        "-extfile",
        "ext.cnf",
    ]);
}

struct Headscale {
    process: Option<Process>,
    config: PathBuf,
}

impl Headscale {
    fn start(dir: &Path) -> Self {
        Self::start_with(dir, None)
    }

    /// Stops the server and starts it again on the same database, sending
    /// changes to clients only every `batch_change_delay` (Headscale's
    /// default is 800 ms); a node's own map on connecting is not delayed.
    fn restart(&mut self, dir: &Path, batch_change_delay: Option<&str>) {
        drop(self.process.take());
        *self = Self::start_with(dir, batch_change_delay);
    }

    fn start_with(dir: &Path, batch_change_delay: Option<&str>) -> Self {
        let config = dir.join("headscale.yaml");
        let d = dir.display();
        let tuning = batch_change_delay
            .map(|delay| format!("tuning:\n  batch_change_delay: {delay}\n"))
            .unwrap_or_default();
        std::fs::write(
            &config,
            format!(
                r#"server_url: https://{SERVER}
listen_addr: {SERVER}:443
metrics_listen_addr: 127.0.0.1:9090
grpc_listen_addr: 127.0.0.1:50443
tls_cert_path: {d}/server.pem
tls_key_path: {d}/server.key
noise:
  private_key_path: {d}/noise_private.key
prefixes:
  v4: 100.64.0.0/10
  v6: fd7a:115c:a1e0::/48
derp:
  server:
    enabled: true
    region_id: 999
    region_code: headscale
    region_name: Headscale Embedded DERP
    stun_listen_addr: {SERVER}:3478
    private_key_path: {d}/derp_server_private.key
    automatically_add_embedded_derp_region: true
    ipv4: {SERVER}
  urls: []
  paths: []
  auto_update_enabled: false
disable_check_updates: true
database:
  type: sqlite
  sqlite:
    path: {d}/db.sqlite
log:
  level: info
policy:
  mode: file
  path: ""
dns:
  magic_dns: true
  base_domain: tailnet.test
  override_local_dns: false
  nameservers:
    global: []
unix_socket: {d}/headscale.sock
unix_socket_permission: "0770"
logtail:
  enabled: false
{tuning}"#
            ),
        )
        .unwrap();
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("headscale.log"))
            .unwrap();
        let process = Process(
            Command::new("ip")
                .args(["netns", "exec", PUB])
                .arg(fixtures().join("headscale"))
                .args(["serve", "-c"])
                .arg(&config)
                .env("TZ", "UTC")
                .stdout(log.try_clone().unwrap())
                .stderr(log)
                .spawn()
                .expect("headscale starts"),
        );
        let up = in_namespace(PUB, || {
            let deadline = Instant::now() + Duration::from_secs(30);
            while TcpStream::connect((SERVER, 443)).is_err() {
                assert!(Instant::now() < deadline, "headscale did not start");
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        up.join().unwrap();
        Self {
            process: Some(process),
            config,
        }
    }

    /// Waits until the nodes named `hostnames` are connected.
    fn wait_online(&self, hostnames: &[&str]) {
        let deadline = Instant::now() + WAIT;
        loop {
            let nodes = self.cli(&["nodes", "list"]);
            let online = |name: &str| {
                nodes.as_array().is_some_and(|nodes| {
                    nodes
                        .iter()
                        .any(|n| n["name"] == name && n["online"] == true)
                })
            };
            if hostnames.iter().all(|name| online(name)) {
                return;
            }
            assert!(Instant::now() < deadline, "not online: {nodes}");
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    fn cli(&self, args: &[&str]) -> Value {
        let out = run(Command::new(fixtures().join("headscale"))
            .arg("-c")
            .arg(&self.config)
            .args(args)
            .args(["-o", "json"]));
        serde_json::from_str(&out).unwrap_or(Value::String(out))
    }
}

/// A userspace tailscaled in `namespace`, logged in as `hostname`.
struct Tailscaled {
    _process: Process,
    socket: PathBuf,
}

impl Tailscaled {
    fn start(dir: &Path, namespace: &str, hostname: &str, auth_key: &str, extra: &[&str]) -> Self {
        let state = dir.join(hostname);
        std::fs::create_dir_all(&state).unwrap();
        let socket = state.join("tailscaled.sock");
        // Appended to, so a restarted node keeps the earlier log.
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(state.join("tailscaled.log"))
            .unwrap();
        let port = if extra.iter().any(|a| a.starts_with("--port=")) {
            None
        } else {
            Some("--port=0")
        };
        let process = Process(
            Command::new("ip")
                .args(["netns", "exec", namespace])
                .arg(fixtures().join("tailscaled"))
                .arg("--tun=userspace-networking")
                .arg(format!("--statedir={}", state.join("state").display()))
                .arg(format!("--socket={}", socket.display()))
                .args(port)
                .args(["--no-logs-no-support", "--verbose=1"])
                .args(extra)
                .env("SSL_CERT_FILE", dir.join("ca.pem"))
                .env("TS_DEBUG_DISCO", "1")
                .env("TZ", "UTC")
                .stdout(log.try_clone().unwrap())
                .stderr(log)
                .stdin(Stdio::null())
                .spawn()
                .expect("tailscaled starts"),
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        while !socket.exists() {
            assert!(Instant::now() < deadline, "tailscaled did not start");
            std::thread::sleep(Duration::from_millis(100));
        }
        let this = Self {
            _process: process,
            socket,
        };
        this.cli(&[
            "up",
            &format!("--login-server=https://{SERVER}"),
            &format!("--auth-key={auth_key}"),
            &format!("--hostname={hostname}"),
            "--timeout=60s",
        ]);
        this
    }

    fn cli(&self, args: &[&str]) -> String {
        run(Command::new(fixtures().join("tailscale"))
            .arg(format!("--socket={}", self.socket.display()))
            .args(args))
    }

    /// The node's IPv4 tailnet address.
    fn ipv4(&self) -> IpAddr {
        self.cli(&["ip", "-4"]).trim().parse().unwrap()
    }

    /// How tailscaled reaches the peer with this address: `direct` with
    /// the address, or the relay.
    fn path_to(&self, peer: &str) -> String {
        let status: Value = serde_json::from_str(&self.cli(&["status", "--json"])).unwrap();
        status["Peer"]
            .as_object()
            .into_iter()
            .flat_map(|peers| peers.values())
            .find(|p| {
                p["TailscaleIPs"]
                    .as_array()
                    .is_some_and(|ips| ips.iter().any(|ip| ip == peer))
            })
            .map(|p| {
                let addr = p["CurAddr"].as_str().unwrap_or("");
                if addr.is_empty() {
                    format!("relay {}", p["Relay"].as_str().unwrap_or(""))
                } else {
                    format!("direct {addr}")
                }
            })
            .unwrap_or_default()
    }

    /// The endpoints the network map gives tailscaled for the peer with
    /// this address (what that peer reported to the control server).
    fn addrs_of(&self, peer: &str) -> Vec<String> {
        let Ok(out) = std::panic::catch_unwind(|| self.cli(&["debug", "netmap"])) else {
            return Vec::new();
        };
        let netmap: Value = serde_json::from_str(&out).unwrap_or(Value::Null);
        let address = format!("{peer}/32");
        netmap["Peers"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|p| {
                p["Addresses"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|x| *x == address))
            })
            .and_then(|p| p["Endpoints"].as_array().cloned())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|a| a.as_str().map(str::to_owned))
            .collect()
    }
}

/// The TCP service on tailscaled's loopback: the first 8 bytes ask for
/// that many bytes back (big-endian); zero means echo everything.
fn serve() {
    let listener = TcpListener::bind(("127.0.0.1", SERVICE_PORT)).unwrap();
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        std::thread::spawn(move || {
            let mut header = [0; 8];
            if stream.read_exact(&mut header).is_err() {
                return;
            }
            let n = u64::from_be_bytes(header);
            if n == 0 {
                let mut buf = [0; 4096];
                while let Ok(got) = stream.read(&mut buf) {
                    if got == 0 || stream.write_all(&buf[..got]).is_err() {
                        return;
                    }
                }
            } else {
                let chunk = vec![0x5a; 64 << 10];
                let mut left = n;
                while left > 0 {
                    let take = left.min(chunk.len() as u64) as usize;
                    if stream.write_all(&chunk[..take]).is_err() {
                        return;
                    }
                    left -= take as u64;
                }
            }
        });
    }
}

type Stream = rivulet_core::compat::TokioStream;

/// Refuses the flows the tailnet opens to the endpoint: the tests only
/// dial out.
struct NoFlows;
impl FlowSink for NoFlows {
    fn accept_stream(&self, _: FlowContext, _: Box<dyn StreamOffer>) {}
    fn accept_datagrams(&self, _: FlowContext, _: Box<dyn DatagramOffer>) {}
}

/// The endpoint under test, built and run as the engine does (running it
/// opens the control session); stopped when dropped.
struct Rivulet {
    endpoint: Arc<dyn Endpoint>,
    pool: BufPool,
    run: tokio::task::JoinHandle<()>,
}

impl Drop for Rivulet {
    fn drop(&mut self) {
        self.run.abort();
        self.endpoint.stop_listening();
    }
}

impl Rivulet {
    fn build(dir: &Path, auth_key: &str, direct: bool, egress: &Arc<RuntimeEgress>) -> Self {
        let pool = BufPool::new(1 << 26);
        let dialer = SystemDialer::new(
            Arc::new(NoResolver),
            pool.clone(),
            CancellationToken::new(),
            DialOptions::default(),
        );
        let factory = TailscaleFactory::new("test");
        let ca = std::fs::read_to_string(dir.join("ca.pem")).unwrap();
        let settings = factory
            .validate(&json!({
                "state_directory": dir.join("rivulet").to_str().unwrap(),
                "auth_key": auth_key,
                "control_url": format!("https://{SERVER}"),
                "hostname": "rivulet",
                "tls": {"certificate": ca},
                "direct": direct,
                "listen_port": LISTEN_PORT,
            }))
            .unwrap();
        let ctx = BuildContext::new(
            Arc::new(dialer),
            Arc::new(NoResolver),
            pool.clone(),
            CancellationToken::new(),
        )
        .with_tag(Tag::new("ts").unwrap())
        .with_direct_udp(Arc::new(EgressPolicy {
            runtime: Some(egress.clone()),
            ..EgressPolicy::default()
        }));
        let endpoint = factory.build(&settings, ctx).unwrap();
        let running = endpoint.clone();
        let run = tokio::spawn(async move {
            let _ = running.run(Arc::new(NoFlows)).await;
        });
        Self {
            endpoint,
            pool,
            run,
        }
    }

    fn status(&self) -> Value {
        self.endpoint.status().unwrap()
    }

    /// The status of the peer with `address`.
    fn peer(&self, address: IpAddr) -> Value {
        let status = self.status();
        status["peers"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|p| {
                p["addresses"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|x| *x == address.to_string()))
            })
            .cloned()
            .unwrap_or(Value::Null)
    }

    async fn connect(&self, to: IpAddr) -> Stream {
        let target = Target::Socket(SocketAddr::new(to, SERVICE_PORT));
        let ctx = FlowContext::new(
            Network::Tcp,
            Tag::new("test").unwrap(),
            "127.0.0.1:1".parse().unwrap(),
            target.clone(),
            Generation(1),
        );
        let duplex = timeout(
            Duration::from_secs(20),
            self.endpoint.connect(&ctx, &target),
        )
        .await
        .expect("connect timed out")
        .expect("connect");
        rivulet_core::compat::into_tokio(duplex, self.pool.clone())
    }

    /// Waits until the peer's path is `path`.
    async fn wait_path(&self, peer: IpAddr, path: &str, within: Duration) -> Value {
        let deadline = Instant::now() + within;
        loop {
            let status = self.peer(peer);
            if status["path"] == path {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "path to {peer} is not {path}: {status}"
            );
            sleep(Duration::from_millis(250)).await;
        }
    }
}

/// Logs in and waits for the network map with tailscaled in it.
async fn ready(rivulet: &Rivulet, peer: IpAddr) {
    let deadline = Instant::now() + WAIT;
    while rivulet.peer(peer).is_null() || rivulet.status()["state"] != "running" {
        assert!(
            Instant::now() < deadline,
            "not running: {}",
            rivulet.status()
        );
        sleep(Duration::from_millis(250)).await;
    }
}

/// One echo round trip of 64 bytes.
async fn echo(stream: &mut Stream, round: u8) {
    let message = [round; 64];
    stream.write_all(&message).await.unwrap();
    let mut back = [0; 64];
    stream.read_exact(&mut back).await.unwrap();
    assert_eq!(back, message);
}

/// Downloads `n` bytes; returns MB/s.
async fn download(stream: &mut Stream, n: u64) -> f64 {
    let start = Instant::now();
    stream.write_all(&n.to_be_bytes()).await.unwrap();
    let mut buf = vec![0; 256 << 10];
    let mut got = 0;
    while got < n {
        let read = stream.read(&mut buf).await.unwrap();
        assert!(read > 0, "connection closed after {got} bytes");
        got += read as u64;
    }
    n as f64 / 1e6 / start.elapsed().as_secs_f64()
}

fn median(mut samples: Vec<f64>) -> f64 {
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

async fn throughput(rivulet: &Rivulet, peer: IpAddr) -> f64 {
    let mut samples = Vec::new();
    for _ in 0..THROUGHPUT_ROUNDS {
        let mut stream = rivulet.connect(peer).await;
        samples.push(download(&mut stream, THROUGHPUT_BYTES).await);
    }
    median(samples)
}

/// Downloads `n` bytes from the service through a reference tailscaled's
/// SOCKS5 proxy on port 1080, from `tsn-hb`; returns MB/s, or `None` when
/// the proxy cannot connect yet.
fn socks_download(peer: IpAddr, n: u64) -> Option<f64> {
    in_namespace(HOST_B, move || {
        let mut s = TcpStream::connect("127.0.0.1:1080").unwrap();
        s.write_all(&[5, 1, 0]).unwrap();
        let mut reply = [0; 2];
        s.read_exact(&mut reply).unwrap();
        let IpAddr::V4(v4) = peer else { unreachable!() };
        let mut request = vec![5, 1, 0, 1];
        request.extend_from_slice(&v4.octets());
        request.extend_from_slice(&SERVICE_PORT.to_be_bytes());
        s.write_all(&request).unwrap();
        let mut reply = [0; 10];
        s.read_exact(&mut reply).unwrap();
        if reply[1] != 0 {
            return None;
        }
        let start = Instant::now();
        s.write_all(&n.to_be_bytes()).unwrap();
        let mut buf = vec![0; 256 << 10];
        let mut got = 0;
        while got < n {
            let read = s.read(&mut buf).unwrap();
            assert!(read > 0);
            got += read as u64;
        }
        Some(n as f64 / 1e6 / start.elapsed().as_secs_f64())
    })
    .join()
    .unwrap()
}

/// Throughput through the reference tailscaled, MB/s.
fn reference_throughput(peer: IpAddr) -> f64 {
    median(
        (0..THROUGHPUT_ROUNDS)
            .map(|_| socks_download(peer, THROUGHPUT_BYTES).expect("SOCKS5 connect"))
            .collect(),
    )
}

/// UDP sockets open in the calling thread's namespace.
fn udp_sockets() -> usize {
    ["/proc/thread-self/net/udp", "/proc/thread-self/net/udp6"]
        .iter()
        .map(|p| std::fs::read_to_string(p).map_or(0, |t| t.lines().count().saturating_sub(1)))
        .sum()
}

/// The tests share the namespaces: one at a time.
static NAMESPACES_IN_USE: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
#[ignore = "needs root, Headscale and tailscaled; run in the sandbox-bench VM"]
fn direct_paths_through_nats() {
    let _one_at_a_time = NAMESPACES_IN_USE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let work = tempfile::tempdir().unwrap();
    let dir = work.path().to_owned();
    let _evidence = evidence(&dir, "direct_paths_through_nats");
    if std::env::var_os("TSN_KEEP").is_some() {
        // Keep the logs of Headscale and tailscaled for a look afterwards.
        eprintln!("work directory: {}", work.keep().display());
    }
    let _topology = topology();
    certificates(&dir);
    let headscale = Headscale::start(&dir);
    let user = headscale.cli(&["users", "create", "test"]);
    let user_id = user["id"].as_u64().unwrap().to_string();
    let key = headscale.cli(&[
        "preauthkeys",
        "create",
        "-u",
        &user_id,
        "--reusable",
        "--expiration",
        "1h",
    ]);
    let auth_key = key["key"].as_str().unwrap().to_owned();
    in_namespace(HOST_A, serve);
    in_namespace(HOST_C, serve);
    let peer = Tailscaled::start(&dir, HOST_A, "peer", &auth_key, &[]);
    let peer_ip = peer.ipv4();
    let lanpeer = Tailscaled::start(&dir, HOST_C, "lanpeer", &auth_key, &[]);

    let dir2 = dir.clone();
    let key2 = auth_key.clone();
    let rivulet_thread = in_namespace(HOST_B, move || {
        // The engine's part: count default route changes in this namespace.
        let egress = Arc::new(RuntimeEgress::default());
        let noted = egress.clone();
        let _monitor = rivulet_tun::DefaultRouteMonitor::spawn(Vec::new(), move |routes| {
            noted.set_gateway(ipv4_gateway(routes));
            noted.note_network_change();
        })
        .expect("route monitor");
        egress.set_gateway(ipv4_gateway(&_monitor.current()));
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(scenarios(dir2, key2, peer, peer_ip, lanpeer, egress))
    });
    let (peer, results) = rivulet_thread.join().unwrap();
    if !measuring() {
        drop(peer);
        return;
    }

    // Reference: two official tailscaled through the same NATs.
    set_nat(NAT_A, Nat::EndpointIndependent);
    set_nat(NAT_B, Nat::EndpointIndependent);
    let reference = Tailscaled::start(
        &dir,
        HOST_B,
        "reference",
        &auth_key,
        &["--socks5-server=127.0.0.1:1080"],
    );
    let deadline = Instant::now() + WAIT;
    loop {
        // WireGuard traffic starts discovery (disco pings from the CLI do
        // not).
        if socks_download(peer_ip, 1 << 20).is_none() {
            std::thread::sleep(Duration::from_millis(500));
        }
        let path = reference.path_to(&peer_ip.to_string());
        if path.starts_with("direct") {
            eprintln!("reference path: {path}");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "reference tailscaled not direct: {path}"
        );
    }
    let reference_direct = reference_throughput(peer_ip);
    eprintln!(
        "throughput (MB/s, median of {THROUGHPUT_ROUNDS} x {} MiB downloads):",
        THROUGHPUT_BYTES >> 20
    );
    eprintln!("  rivulet -> tailscaled, direct: {:.1}", results.direct);
    eprintln!("  rivulet -> tailscaled, DERP:   {:.1}", results.relay);
    eprintln!("  tailscaled (SOCKS5) -> tailscaled, direct: {reference_direct:.1}");
    drop(peer);
}

struct Results {
    direct: f64,
    relay: f64,
}

async fn scenarios(
    dir: PathBuf,
    auth_key: String,
    peer: Tailscaled,
    peer_ip: IpAddr,
    lanpeer: Tailscaled,
    egress: Arc<RuntimeEgress>,
) -> (Tailscaled, Results) {
    // 1. Endpoint-independent NATs on both sides: direct.
    let rivulet = Rivulet::build(&dir, &auth_key, true, &egress);
    ready(&rivulet, peer_ip).await;
    let mut stream = rivulet.connect(peer_ip).await;
    stream.write_all(&0u64.to_be_bytes()).await.unwrap();
    echo(&mut stream, 1).await;
    let status = rivulet
        .wait_path(peer_ip, "direct", Duration::from_secs(60))
        .await;
    let address: SocketAddr = status["direct_address"].as_str().unwrap().parse().unwrap();
    eprintln!(
        "direct to {address}; tailscaled: {}",
        peer.path_to(&rivulet_ip(&rivulet))
    );
    assert_eq!(address.ip().to_string(), WAN_A, "the NAT's public address");
    // The fixed port, kept by the endpoint-independent NAT, is what the
    // peer sees.
    let seen = peer.path_to(&rivulet_ip(&rivulet));
    assert_eq!(seen, format!("direct {WAN_B}:{LISTEN_PORT}"), "listen_port");
    let (direct_before, relay_before) = (counter("direct_bytes"), counter("relay_bytes"));
    let mut bulk = rivulet.connect(peer_ip).await;
    download(&mut bulk, 16 << 20).await;
    let (direct_after, relay_after) = (counter("direct_bytes"), counter("relay_bytes"));
    eprintln!(
        "16 MiB: {} bytes direct, {} bytes to the server",
        direct_after - direct_before,
        relay_after - relay_before
    );
    assert!(
        direct_after - direct_before > 16 << 20,
        "the download went direct"
    );
    assert!(relay_after - relay_before < 1 << 20, "not through DERP");
    let direct = if measuring() {
        throughput(&rivulet, peer_ip).await
    } else {
        0.0
    };

    // 1b. The second LAN: Rivulet lists its address there, and the two
    // nodes on it go direct across it.
    let lan_ip = lanpeer.ipv4();
    ready(&rivulet, lan_ip).await;
    let mut lan = rivulet.connect(lan_ip).await;
    lan.write_all(&0u64.to_be_bytes()).await.unwrap();
    echo(&mut lan, 1).await;
    let status = rivulet
        .wait_path(lan_ip, "direct", Duration::from_secs(60))
        .await;
    assert_eq!(
        status["direct_address"].as_str().unwrap().split(':').next(),
        Some("10.0.5.3"),
        "across the second LAN: {status}"
    );
    let me = rivulet_ip(&rivulet);
    let listed = lanpeer.addrs_of(&me);
    assert!(
        listed.contains(&format!("10.0.5.2:{LISTEN_PORT}")),
        "Rivulet reports its second interface: {listed:?}"
    );
    eprintln!("second LAN: {status}; lanpeer sees {listed:?}");
    drop(lan);

    // 2. The direct path breaks: DERP takes over, the connection lives on;
    // then it comes back.
    block_direct(true);
    let broken = Instant::now();
    let mut relayed = None;
    let mut slowest = Duration::ZERO;
    for round in 0..60u8 {
        let start = Instant::now();
        // The path is trusted for 6.5 s after its last pong, as in Go's
        // client, so data sent right after the break is lost for up to that
        // long; TCP resends it with exponential backoff (200 ms, 400 ms,
        // ...), whose next try after 6.5 s can be 12.6 s after the first
        // send. 20 s leaves room for that and for a slow VM.
        timeout(Duration::from_secs(20), echo(&mut stream, round))
            .await
            .expect("the connection survives the fallback");
        slowest = slowest.max(start.elapsed());
        if relayed.is_none() && rivulet.peer(peer_ip)["path"] == "relay" {
            relayed = Some(broken.elapsed());
        }
        sleep(Duration::from_millis(250)).await;
    }
    let relayed = relayed.expect("fell back to DERP");
    eprintln!("on DERP {relayed:?} after the break; slowest echo {slowest:?}");
    block_direct(false);
    let healed = Instant::now();
    let mut back = false;
    while healed.elapsed() < Duration::from_secs(60) {
        echo(&mut stream, 7).await;
        if rivulet.peer(peer_ip)["path"] == "direct" {
            back = true;
            break;
        }
        sleep(Duration::from_millis(250)).await;
    }
    assert!(back, "direct again after the break");
    eprintln!(
        "direct again {:?} after the drop was lifted",
        healed.elapsed()
    );
    drop(stream);
    drop(bulk);

    // 2b. The network changes while idle: the default route moves to the
    // second uplink. The route monitor's change makes the node rebind and
    // probe at once, so the peer learns the new endpoint without traffic.
    let quiet = Instant::now();
    sleep(Duration::from_secs(50)).await;
    uplink("10.0.3.1");
    let switched = Instant::now();
    let new_endpoint = format!("{WAN_C}:{LISTEN_PORT}");
    loop {
        let stored = stored_endpoints(&dir, "rivulet");
        if stored.contains(&new_endpoint) {
            eprintln!(
                "control server has {new_endpoint} {:?} after the switch",
                switched.elapsed()
            );
            break;
        }
        assert!(
            switched.elapsed() < Duration::from_secs(15),
            "the new endpoint did not reach the control server: {stored:?}"
        );
        sleep(Duration::from_millis(250)).await;
    }
    assert!(quiet.elapsed() > Duration::from_secs(45), "idle all along");
    let mut stream = rivulet.connect(peer_ip).await;
    stream.write_all(&0u64.to_be_bytes()).await.unwrap();
    echo(&mut stream, 1).await;
    let traffic = Instant::now();
    loop {
        echo(&mut stream, 2).await;
        let seen = peer.path_to(&me);
        if rivulet.peer(peer_ip)["path"] == "direct" && seen == format!("direct {new_endpoint}") {
            break;
        }
        assert!(
            traffic.elapsed() < Duration::from_secs(30),
            "not direct through the new uplink: {seen}"
        );
        sleep(Duration::from_millis(250)).await;
    }
    eprintln!(
        "direct through the new uplink {:?} after traffic started",
        traffic.elapsed()
    );
    drop(stream);

    // 2c. No network for long enough that the next try is half a minute
    // away: once there is one again, the node does not wait for it.
    ns(HOST_B, &["ip", "route", "del", "default"]);
    sleep(Duration::from_secs(35)).await;
    let gone = rivulet.peer(peer_ip);
    assert_eq!(gone["online"], Value::Null, "no control connection");
    uplink("10.0.3.1");
    let returned = Instant::now();
    while rivulet.peer(peer_ip)["online"] != true {
        assert!(
            returned.elapsed() < Duration::from_secs(8),
            "no control connection {:?} after the network returned",
            returned.elapsed()
        );
        sleep(Duration::from_millis(100)).await;
    }
    eprintln!(
        "control connection {:?} after the network returned",
        returned.elapsed()
    );
    // The search for a router's port mapping, started over with the
    // network, listens this long for a late answer.
    sleep(Duration::from_secs(3)).await;
    drop(rivulet);
    uplink("10.0.2.1");
    sleep(Duration::from_secs(1)).await;

    // 3. `direct: false`: DERP only, no UDP socket. The stopped node closed
    // its sockets.
    assert_eq!(udp_sockets(), 0, "the stopped endpoint left UDP sockets");
    let rivulet = Rivulet::build(&dir, &auth_key, false, &egress);
    ready(&rivulet, peer_ip).await;
    let mut stream = rivulet.connect(peer_ip).await;
    stream.write_all(&0u64.to_be_bytes()).await.unwrap();
    for round in 0..40 {
        echo(&mut stream, round).await;
        let status = rivulet.peer(peer_ip);
        assert_ne!(status["path"], "direct", "{status}");
        sleep(Duration::from_millis(250)).await;
    }
    assert_eq!(rivulet.peer(peer_ip)["path"], "relay");
    assert_eq!(udp_sockets(), 0, "no UDP socket with direct: false");
    let relay = if measuring() {
        throughput(&rivulet, peer_ip).await
    } else {
        0.0
    };
    drop(stream);
    drop(rivulet);
    sleep(Duration::from_secs(1)).await;

    // 4. Symmetric NATs on both sides: no direct path, DERP carries on.
    set_nat(NAT_A, Nat::Symmetric);
    set_nat(NAT_B, Nat::Symmetric);
    drop(peer);
    let mut peer = Tailscaled::start(&dir, HOST_A, "peer", &auth_key, &[]);
    let rivulet = Rivulet::build(&dir, &auth_key, true, &egress);
    ready(&rivulet, peer_ip).await;
    let mut stream = rivulet.connect(peer_ip).await;
    stream.write_all(&0u64.to_be_bytes()).await.unwrap();
    for round in 0..120 {
        echo(&mut stream, round).await;
        let status = rivulet.peer(peer_ip);
        assert_ne!(status["path"], "direct", "symmetric NATs: {status}");
        sleep(Duration::from_millis(250)).await;
    }
    assert_eq!(rivulet.peer(peer_ip)["path"], "relay");
    drop(stream);
    drop(rivulet);
    sleep(Duration::from_secs(1)).await;

    // 5. The same NATs, but Rivulet's router maps ports: the mapped address
    // reaches the control server, the peers go direct through it, and the
    // stopped endpoint releases it. NAT-PMP first (miniupnpd answers PCP
    // too; with both, NAT-PMP is used, as in Go's client), then UPnP alone.
    for pmp in [true, false] {
        let name = if pmp { "NAT-PMP" } else { "UPnP" };
        // On a new port: what the NATs still hold of the last round's path
        // would keep it going, and a direct path that works is kept.
        drop(peer);
        peer = Tailscaled::start(&dir, HOST_A, "peer", &auth_key, &[]);
        let router = Router::start(&dir, pmp);
        let rivulet = Rivulet::build(&dir, &auth_key, true, &egress);
        ready(&rivulet, peer_ip).await;
        let started = Instant::now();
        let port = loop {
            if let Some(port) = router.mapped_port() {
                break port;
            }
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "{name}: no mapping on the router"
            );
            sleep(Duration::from_millis(250)).await;
        };
        let mapped = format!("{WAN_B}:{port}");
        loop {
            let stored = stored_endpoints(&dir, "rivulet");
            if stored.first() == Some(&mapped) {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "{name}: {mapped} is not the first endpoint: {stored:?}"
            );
            sleep(Duration::from_millis(250)).await;
        }
        eprintln!(
            "{name}: mapped {mapped} {:?} after the start",
            started.elapsed()
        );
        let status = rivulet.status();
        let protocol = if pmp { "nat-pmp" } else { "upnp" };
        assert_eq!(
            status["port_mapping"],
            json!({"upnp": !pmp, "nat_pmp": pmp, "pcp": pmp, "protocol": protocol,
                   "external_address": mapped}),
            "{name}: tailscale.status"
        );
        let me = rivulet_ip(&rivulet);
        let mut stream = rivulet.connect(peer_ip).await;
        stream.write_all(&0u64.to_be_bytes()).await.unwrap();
        let traffic = Instant::now();
        loop {
            echo(&mut stream, 3).await;
            let seen = peer.path_to(&me);
            if rivulet.peer(peer_ip)["path"] == "direct" && seen == format!("direct {mapped}") {
                break;
            }
            assert!(
                traffic.elapsed() < Duration::from_secs(60),
                "{name}: not direct through the mapping: {seen}; {}",
                rivulet.peer(peer_ip)
            );
            sleep(Duration::from_millis(250)).await;
        }
        eprintln!(
            "{name}: direct through the mapping {:?} after traffic started",
            traffic.elapsed()
        );
        drop(stream);
        drop(rivulet);
        let stopped = Instant::now();
        while router.mapped_port().is_some() {
            assert!(
                stopped.elapsed() < Duration::from_secs(10),
                "{name}: the mapping was not released"
            );
            sleep(Duration::from_millis(250)).await;
        }
        sleep(Duration::from_secs(1)).await;
    }
    (peer, Results { direct, relay })
}

/// The IPv4 default route's gateway, as the engine gives it to the socket
/// policy.
fn ipv4_gateway(routes: &rivulet_tun::DefaultRoutes) -> Option<std::net::Ipv4Addr> {
    match routes.ipv4.as_ref()?.gateway? {
        IpAddr::V4(gateway) => Some(gateway),
        IpAddr::V6(_) => None,
    }
}

/// `miniupnpd` on Rivulet's NAT: a home router that maps ports with NAT-PMP
/// and PCP (`pmp`) or with UPnP alone, in an nftables table of its own.
/// Stopped, and the table removed, when dropped.
struct Router {
    process: Option<Process>,
    leases: PathBuf,
}

impl Router {
    fn start(dir: &Path, pmp: bool) -> Self {
        let _ = Command::new("ip")
            .args([
                "netns", "exec", NAT_B, "nft", "delete", "table", "inet", "upnp",
            ])
            .output();
        let tables = "table inet upnp {\n chain forward {\n  type filter hook forward priority 0; policy accept;\n  jump miniupnpd\n }\n chain miniupnpd {\n }\n chain prerouting {\n  type nat hook prerouting priority -100; policy accept;\n  jump prerouting_miniupnpd\n }\n chain postrouting {\n  type nat hook postrouting priority 100; policy accept;\n  jump postrouting_miniupnpd\n }\n chain prerouting_miniupnpd {\n }\n chain postrouting_miniupnpd {\n }\n}\n";
        let file = dir.join("upnp.nft");
        std::fs::write(&file, tables).unwrap();
        ns(NAT_B, &["nft", "-f", file.to_str().unwrap()]);
        let leases = dir.join("upnp.leases");
        std::fs::write(&leases, "").unwrap();
        let yes = |on: bool| if on { "yes" } else { "no" };
        // The WAN address is a reserved one: miniupnpd maps for it with
        // `ext_allow_private_ipv4`, but tells UPnP clients it only when it
        // is given as `ext_ip` (0.0.0.0 otherwise).
        let config = format!(
            "ext_ifname=wan\next_ip={WAN_B}\nlistening_ip=lan\next_allow_private_ipv4=yes\nhttp_port=5000\n\
             enable_pcp_pmp={}\nenable_upnp={}\nsecure_mode=yes\nsystem_uptime=yes\n\
             lease_file={}\nupnp_table_name=upnp\nupnp_nat_table_name=upnp\n\
             upnp_forward_chain=miniupnpd\nupnp_nat_chain=prerouting_miniupnpd\n\
             upnp_nat_postrouting_chain=postrouting_miniupnpd\n\
             uuid=5f2a1c3e-8d4b-4e6f-9a7c-1b2d3e4f5a6b\n\
             allow 1024-65535 10.0.2.0/24 1024-65535\ndeny 0-65535 0.0.0.0/0 0-65535\n",
            yes(pmp),
            yes(!pmp),
            leases.display()
        );
        let conf = dir.join("miniupnpd.conf");
        std::fs::write(&conf, config).unwrap();
        let log = std::fs::File::create(dir.join(format!("miniupnpd-{}.log", yes(pmp)))).unwrap();
        let child = Command::new("ip")
            .args(["netns", "exec", NAT_B, "/usr/sbin/miniupnpd", "-d", "-f"])
            .arg(&conf)
            .arg("-P")
            .arg(dir.join("miniupnpd.pid"))
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .expect("miniupnpd runs");
        let router = Self {
            process: Some(Process(child)),
            leases,
        };
        // Listening once its UDP port shows up: NAT-PMP's 5351 or SSDP's
        // 1900 (HTTP comes up before SSDP).
        let port = if pmp { ":14E7 " } else { ":076C " };
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ns(NAT_B, &["cat", "/proc/net/udp"]).contains(port) {
            assert!(Instant::now() < deadline, "miniupnpd did not start");
            std::thread::sleep(Duration::from_millis(100));
        }
        router
    }

    /// The external port mapped for Rivulet's socket, from the lease file
    /// (`UDP:<external>:<client>:<internal>:...`).
    fn mapped_port(&self) -> Option<u16> {
        let leases = std::fs::read_to_string(&self.leases).unwrap_or_default();
        leases.lines().find_map(|line| {
            let fields: Vec<&str> = line.split(':').collect();
            (fields.len() >= 4 && fields[0] == "UDP" && fields[3] == LISTEN_PORT.to_string())
                .then(|| fields[1].parse().ok())
                .flatten()
        })
    }
}

impl Drop for Router {
    fn drop(&mut self) {
        drop(self.process.take());
        let _ = Command::new("ip")
            .args([
                "netns", "exec", NAT_B, "nft", "delete", "table", "inet", "upnp",
            ])
            .output();
    }
}

fn rivulet_ip(rivulet: &Rivulet) -> String {
    rivulet.status()["node"]["addresses"][0]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

/// The peer's port before and after a restart on a new one, and the public
/// port its NAT rebinds it to.
const PEER_PORT: u16 = 41642;
const PEER_NEW_PORT: u16 = 41643;
const REBOUND_PORT: u16 = 50000;
/// How long one access may take: a new connection and one echo.
const ACCESS: Duration = Duration::from_secs(1);
/// The pause between two accesses that failed.
const RETRY: Duration = Duration::from_millis(200);
/// How long recovery is watched before it counts as failed: past
/// WireGuard's 120 s rekey, which hid the slow case.
const WATCH: Duration = Duration::from_secs(150);

/// What changes at the peer while the subject holds a WireGuard session and
/// a direct path to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Change {
    /// The peer restarts on the same port: its sessions are gone, its
    /// endpoints stay.
    Session,
    /// The peer restarts on another port: sessions and endpoint change.
    Both,
    /// The peer's NAT gives it another public port; the peer keeps running.
    /// Headscale does not pass the new port on, so the peer's call-me-maybe
    /// has to.
    Port,
    /// The peer restarts on the port the map already has, and the control
    /// server tells nobody for minutes: its new disco key comes only over
    /// TSMP, at the start of the next WireGuard session. The endpoint stays,
    /// because without a map only the peer's own pings could tell of a new
    /// one, and the subject's NAT lets them in only where the subject sent
    /// to it recently.
    Unannounced,
}

/// How long after a change the application's accesses worked again, and
/// the path was direct again; `None` when not within [`WATCH`].
#[derive(Clone, Copy, Debug)]
struct Outcome {
    access: Option<Duration>,
    direct: Option<Duration>,
}

/// The node that accesses the peer: Rivulet's endpoint or, for reference,
/// an official `tailscaled` with its SOCKS5 server, both in `tsn-hb`.
enum Subject {
    Rivulet(Rivulet),
    Official(Tailscaled),
}

impl Subject {
    fn name(&self) -> &'static str {
        match self {
            Self::Rivulet(_) => "rivulet",
            Self::Official(_) => "tailscaled",
        }
    }

    fn hostname(&self) -> &'static str {
        match self {
            Self::Rivulet(_) => "rivulet",
            Self::Official(_) => "reference",
        }
    }

    /// What the application does: a new connection to the peer's service
    /// and one echo round, within [`ACCESS`].
    async fn access(&self, peer: IpAddr) -> bool {
        let attempt = async {
            let mut stream = match self {
                Self::Rivulet(rivulet) => rivulet.try_connect(peer).await?,
                Self::Official(_) => socks_connect(peer).await?,
            };
            stream.write_all(&0u64.to_be_bytes()).await.ok()?;
            let message = [0x42; 64];
            stream.write_all(&message).await.ok()?;
            let mut back = [0; 64];
            stream.read_exact(&mut back).await.ok()?;
            (back == message).then_some(())
        };
        timeout(ACCESS, attempt).await.ok().flatten().is_some()
    }

    fn direct(&self, peer: IpAddr) -> bool {
        match self {
            Self::Rivulet(rivulet) => rivulet.peer(peer)["path"] == "direct",
            Self::Official(official) => official.path_to(&peer.to_string()).starts_with("direct"),
        }
    }
}

type BoxStream = std::pin::Pin<Box<dyn AsyncStream>>;
trait AsyncStream: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send> AsyncStream for T {}

impl Rivulet {
    /// A connection to the peer's service, or `None` when the dial fails.
    async fn try_connect(&self, to: IpAddr) -> Option<BoxStream> {
        let target = Target::Socket(SocketAddr::new(to, SERVICE_PORT));
        let ctx = FlowContext::new(
            Network::Tcp,
            Tag::new("test").unwrap(),
            "127.0.0.1:1".parse().unwrap(),
            target.clone(),
            Generation(1),
        );
        let duplex = self.endpoint.connect(&ctx, &target).await.ok()?;
        Some(Box::pin(rivulet_core::compat::into_tokio(
            duplex,
            self.pool.clone(),
        )))
    }
}

/// A connection to the peer's service through the reference tailscaled's
/// SOCKS5 server (on the calling thread's namespace's loopback).
async fn socks_connect(peer: IpAddr) -> Option<BoxStream> {
    let mut s = tokio::net::TcpStream::connect("127.0.0.1:1080")
        .await
        .ok()?;
    s.write_all(&[5, 1, 0]).await.ok()?;
    let mut reply = [0; 2];
    s.read_exact(&mut reply).await.ok()?;
    let IpAddr::V4(v4) = peer else { return None };
    let mut request = vec![5, 1, 0, 1];
    request.extend_from_slice(&v4.octets());
    request.extend_from_slice(&SERVICE_PORT.to_be_bytes());
    s.write_all(&request).await.ok()?;
    let mut reply = [0; 10];
    s.read_exact(&mut reply).await.ok()?;
    (reply[1] == 0).then(|| Box::pin(s) as BoxStream)
}

/// Restarts the peer on `port` with its identity on disk: a new disco key
/// and no WireGuard sessions, as after a reboot.
fn restart_peer(peer: &mut Option<Tailscaled>, dir: &Path, auth_key: &str, port: u16) {
    tracing::info!(target: TIMELINE, port, "the peer restarts");
    drop(peer.take());
    let port = format!("--port={port}");
    *peer = Some(Tailscaled::start(dir, HOST_A, "peer", auth_key, &[&port]));
}

/// Accesses the peer until that works over a direct path.
async fn settle(subject: &Subject, peer: IpAddr) {
    let deadline = Instant::now() + WAIT;
    while !step(subject, peer, "settle").await {
        assert!(
            Instant::now() < deadline,
            "{}: no direct path to the peer",
            subject.name()
        );
        sleep(Duration::from_millis(250)).await;
    }
}

/// One access, and whether it worked over a direct path; noted in the
/// timeline.
async fn step(subject: &Subject, peer: IpAddr, why: &str) -> bool {
    let ok = subject.access(peer).await;
    let direct = subject.direct(peer);
    tracing::info!(target: TIMELINE, subject = subject.name(), why, ok, direct, "access");
    ok && direct
}

/// How long the application's accesses fail after the change, from the
/// first one, and how long until they go direct again.
async fn recovery(subject: &Subject, peer: IpAddr) -> Outcome {
    let start = Instant::now();
    let mut access = None;
    while start.elapsed() < WATCH {
        let ok = subject.access(peer).await;
        tracing::info!(target: TIMELINE, subject = subject.name(), ok, "access");
        if ok {
            access = Some(start.elapsed());
            break;
        }
        sleep(RETRY).await;
    }
    let mut direct = None;
    while access.is_some() && start.elapsed() < WATCH {
        if subject.direct(peer) {
            direct = Some(start.elapsed());
            break;
        }
        step(subject, peer, "until direct").await;
        sleep(RETRY).await;
    }
    Outcome { access, direct }
}

/// Each change in turn, starting from the peer on [`PEER_PORT`] behind an
/// endpoint-independent NAT, and back there at the end.
async fn changes(
    subject: &Subject,
    peer: &mut Option<Tailscaled>,
    headscale: &Mutex<Headscale>,
    dir: &Path,
    auth_key: &str,
    peer_ip: IpAddr,
) -> Vec<(Change, Outcome)> {
    let mut results = Vec::new();
    for change in [
        Change::Session,
        Change::Both,
        Change::Port,
        Change::Unannounced,
    ] {
        if change == Change::Unannounced {
            // Both nodes hold the server's current map, then it goes quiet.
            set_nat(NAT_A, Nat::EndpointIndependent);
            restart_headscale(headscale, dir, Some(QUIET), subject);
        }
        settle(subject, peer_ip).await;
        tracing::info!(target: TIMELINE, subject = subject.name(), ?change, "change");
        let event = Instant::now();
        match change {
            Change::Session => restart_peer(peer, dir, auth_key, PEER_PORT),
            Change::Both => restart_peer(peer, dir, auth_key, PEER_NEW_PORT),
            Change::Port => set_nat(NAT_A, Nat::Rebound(REBOUND_PORT)),
            Change::Unannounced => restart_peer(peer, dir, auth_key, PEER_NEW_PORT),
        }
        let since_event = event.elapsed();
        let outcome = recovery(subject, peer_ip).await;
        tracing::info!(
            target: TIMELINE,
            subject = subject.name(),
            ?change,
            access = ?outcome.access,
            direct = ?outcome.direct,
            "recovered",
        );
        eprintln!(
            "{}: {change:?}: accesses work after {:?}, direct after {:?} (the change took {since_event:?})",
            subject.name(),
            outcome.access,
            outcome.direct,
        );
        results.push((change, outcome));
    }
    set_nat(NAT_A, Nat::EndpointIndependent);
    restart_headscale(headscale, dir, None, subject);
    restart_peer(peer, dir, auth_key, PEER_PORT);
    results
}

/// How long the quiet control server holds changes back: longer than
/// anything is watched.
const QUIET: &str = "10m";

/// Restarts Headscale and waits until the peer and `subject` are back on
/// it, so they hold its current map.
fn restart_headscale(
    headscale: &Mutex<Headscale>,
    dir: &Path,
    batch_change_delay: Option<&str>,
    subject: &Subject,
) {
    let mut headscale = headscale.lock().unwrap_or_else(|e| e.into_inner());
    tracing::info!(target: TIMELINE, ?batch_change_delay, "Headscale restarts");
    headscale.restart(dir, batch_change_delay);
    headscale.wait_online(&["peer", subject.hostname()]);
}

#[test]
#[ignore = "needs root, Headscale and tailscaled; run in the sandbox-linux VM"]
fn peer_restart() {
    let _one_at_a_time = NAMESPACES_IN_USE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let work = tempfile::tempdir().unwrap();
    let dir = work.path().to_owned();
    let _evidence = evidence(&dir, "peer_restart");
    if std::env::var_os("TSN_KEEP").is_some() {
        eprintln!("work directory: {}", work.keep().display());
    }
    let _topology = topology();
    certificates(&dir);
    let headscale = Headscale::start(&dir);
    let user = headscale.cli(&["users", "create", "test"]);
    let user_id = user["id"].as_u64().unwrap().to_string();
    let key = headscale.cli(&[
        "preauthkeys",
        "create",
        "-u",
        &user_id,
        "--reusable",
        "--expiration",
        "1h",
    ]);
    let auth_key = key["key"].as_str().unwrap().to_owned();
    let headscale = Arc::new(Mutex::new(headscale));
    in_namespace(HOST_A, serve);
    let mut peer = None;
    restart_peer(&mut peer, &dir, &auth_key, PEER_PORT);
    let peer_ip = peer.as_ref().unwrap().ipv4();
    let reference = std::env::var_os("TSN_REFERENCE").is_some();
    let control = headscale.clone();
    let thread = in_namespace(HOST_B, move || {
        let egress = Arc::new(RuntimeEgress::default());
        let noted = egress.clone();
        let _monitor = rivulet_tun::DefaultRouteMonitor::spawn(Vec::new(), move |routes| {
            noted.set_gateway(ipv4_gateway(routes));
            noted.note_network_change();
        })
        .expect("route monitor");
        egress.set_gateway(ipv4_gateway(&_monitor.current()));
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let rivulet = Subject::Rivulet(Rivulet::build(&dir, &auth_key, true, &egress));
            if let Subject::Rivulet(r) = &rivulet {
                ready(r, peer_ip).await;
            }
            let ours = changes(&rivulet, &mut peer, &control, &dir, &auth_key, peer_ip).await;
            drop(rivulet);
            let official = if reference {
                let official = Subject::Official(Tailscaled::start(
                    &dir,
                    HOST_B,
                    "reference",
                    &auth_key,
                    &["--socks5-server=127.0.0.1:1080"],
                ));
                changes(&official, &mut peer, &control, &dir, &auth_key, peer_ip).await
            } else {
                Vec::new()
            };
            (ours, official)
        })
    });
    let (ours, official) = thread.join().unwrap();
    drop(headscale);
    for (change, outcome) in &official {
        eprintln!("reference tailscaled: {change:?}: {outcome:?}");
    }
    for (change, outcome) in &ours {
        eprintln!("rivulet: {change:?}: {outcome:?}");
    }
    for (change, outcome) in ours {
        let took = outcome
            .access
            .unwrap_or_else(|| panic!("{change:?}: no access within {WATCH:?}"));
        let limit = recovery_limit(change);
        assert!(
            took <= limit,
            "{change:?}: accesses failed for {took:?}, more than {limit:?}"
        );
        if let Some(limit) = direct_limit(change) {
            let direct = outcome
                .direct
                .unwrap_or_else(|| panic!("{change:?}: not direct within {WATCH:?}"));
            assert!(
                direct <= limit,
                "{change:?}: direct after {direct:?}, more than {limit:?}"
            );
        }
    }
}

/// The longest until the path is direct again, where that is checked.
/// After the unannounced restart only the disco key over TSMP brings it
/// back: the reference went direct with its first working access, at
/// 14.48 s, and the limit leaves one more access. After the rebinding
/// Headscale does not pass the peer's new port on, so only the peer's
/// call-me-maybe does, once its periodic STUN (every 20–26 s) found the
/// port, in the gap between ours (8 s) and on its next heartbeat (3 s):
/// 40 s, with room for the pings. Rivulet took 22–34.4 s;
/// the reference, which asks back every 5 s, 18.7–94.2 s or not within
/// `WATCH`.
fn direct_limit(change: Change) -> Option<Duration> {
    match change {
        Change::Port => Some(Duration::from_secs(40)),
        Change::Unannounced => Some(Duration::from_secs(16)),
        _ => None,
    }
}

/// The longest the application's accesses may fail after a change. The
/// official tailscaled 1.104.7 in Rivulet's place (`TSN_REFERENCE=1`) took
/// 3.65 s after either restart and 8.46 s after the rebinding, the same in
/// four runs. A restart may cost no more than there. After the rebinding
/// both sides first wait out the 6.5 s trust in the old direct path, as
/// tailscaled does; the limit leaves one more access for where the
/// heartbeats happened to fall. Unannounced, nothing tells either side
/// before WireGuard's 15 s without a reply, armed by the last access before
/// the change; the reference took 14.47 s, and the limit leaves one more
/// access.
fn recovery_limit(change: Change) -> Duration {
    match change {
        Change::Session | Change::Both => Duration::from_millis(3650),
        Change::Port => Duration::from_secs(10),
        Change::Unannounced => Duration::from_secs(16),
    }
}
