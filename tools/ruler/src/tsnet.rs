//! The network of the Tailscale suite (Linux, root).
//!
//! ```text
//!  client ns c<i> (one per client process)           hub ns
//! ┌─────────────────────────────┐ eth0 10.249.<i>.2 ┌──────────────────────────┐
//! │ client under test (a tailnet │──────────────────│ Headscale 10.248.0.4:443 │
//! │ node; SOCKS5 inbound, or TUN │ eth1 10.251.<i>.2 │ (DERP, STUN :3478)       │
//! │ for tailscaled)              │──────────────────│ routes, counters, drops  │
//! └─────────────────────────────┘  (rebind)         └────────────┬─────────────┘
//!                                                     eth0 10.250.0.2 │
//!                                                   ┌────────────────┴─────────┐
//!                                                   │ peer ns: official        │
//!                                                   │ tailscaled (TUN), target │
//!                                                   └──────────────────────────┘
//! ```
//!
//! Every client process (each slot and route) is a fresh tailnet node in a
//! namespace of its own. The peer is one official `tailscaled` in TUN mode
//! for the whole run; the target (in the ruler's process) listens on the
//! peer's tailnet address, so every byte crosses WireGuard between the
//! client and the peer. The hub forwards between the namespaces (no NAT):
//! for clients of the DERP route it drops UDP to and from the peer, so they
//! only reach it through Headscale's DERP. Counters in the hub tell, for
//! every client, the UDP bytes it exchanged with the peer (the direct path,
//! per interface) and the TCP bytes with Headscale (control and DERP):
//! [`Net::path`] reads them, which works the same for every program.
//!
//! Headscale, `tailscaled` and `tailscale` come from the conformance
//! fixtures (`cargo run -p rivulet-conformance -- fetch`), which pin and
//! verify them.

pub use crate::tailscaled::Programs;
use crate::{
    resilience::netns::{PREFIX, sh},
    tunnet::Space,
};
use std::{
    fs,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};

/// Headscale's address in the hub namespace.
pub const HEADSCALE: Ipv4Addr = Ipv4Addr::new(10, 248, 0, 4);
/// The peer's address on its link to the hub.
const PEER_WAN: Ipv4Addr = Ipv4Addr::new(10, 250, 0, 2);
/// The nftables table of the hub.
const TABLE: &str = "rlrts";

/// How a client reaches the peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// UDP between the two goes through.
    Direct,
    /// UDP between the two is dropped: DERP only.
    Derp,
}

/// The namespaces, Headscale and the peer of one run; all removed when
/// dropped.
pub struct Net {
    pub hub: Arc<Space>,
    pub peer: Arc<Space>,
    /// One per client process, in the order asked for.
    pub clients: Vec<Arc<Space>>,
    /// The peer's tailnet address, where the target listens.
    pub peer_ip: Ipv4Addr,
    /// Headscale's control URL.
    pub control_url: String,
    /// A reusable, ephemeral pre-authorized key.
    pub auth_key: String,
    /// The test CA (PEM) Headscale's certificate chains to.
    pub ca: String,
    /// Its file, for programs that read the trust store from a file.
    pub ca_file: PathBuf,
    processes: Vec<Child>,
    created: Vec<String>,
    _work: tempfile::TempDir,
}

impl Drop for Net {
    fn drop(&mut self) {
        for child in &mut self.processes {
            let _ = child.kill();
            let _ = child.wait();
        }
        for ns in self.created.iter().rev() {
            let _ = crate::resilience::netns::delete(ns);
        }
    }
}

fn ip(ns: &str, args: &[&str]) -> Result<(), String> {
    let mut all = vec!["-n", ns];
    all.extend_from_slice(args);
    sh("ip", &all).map(drop)
}

impl Net {
    /// Builds the hub, the peer and one namespace per client (`paths`
    /// says, per client, whether it may go direct), and starts Headscale
    /// and the peer on `cpus` (the driver's). Logs go into `logs`.
    pub fn build(
        programs: &Programs,
        paths: &[Reach],
        cpus: &[usize],
        logs: &Path,
    ) -> Result<Self, String> {
        if !rustix::process::geteuid().is_root() {
            return Err("the Tailscale suite needs root (sudo -E)".into());
        }
        let id = std::process::id();
        let hub = format!("{PREFIX}-{id}-ts-h");
        let peer = format!("{PREFIX}-{id}-ts-p");
        let client = |i: usize| format!("{PREFIX}-{id}-ts-c{i}");
        let mut created = Vec::new();
        let names: Vec<String> = [hub.clone(), peer.clone()]
            .into_iter()
            .chain((0..paths.len()).map(client))
            .collect();
        let cleanup = |created: &[String]| {
            for ns in created.iter().rev() {
                let _ = crate::resilience::netns::delete(ns);
            }
        };
        let setup = (|| -> Result<(), String> {
            for ns in &names {
                sh("ip", &["netns", "add", ns])?;
                created.push(ns.clone());
                ip(ns, &["link", "set", "lo", "up"])?;
            }
            ip(&hub, &["link", "add", "svc0", "type", "dummy"])?;
            ip(
                &hub,
                &["addr", "add", &format!("{HEADSCALE}/32"), "dev", "svc0"],
            )?;
            ip(&hub, &["link", "set", "svc0", "up"])?;
            sh(
                "ip",
                &[
                    "netns",
                    "exec",
                    &hub,
                    "sysctl",
                    "-qw",
                    "net.ipv4.ip_forward=1",
                ],
            )?;
            let link = |ns: &str, own: &str, other: &str, ours: &str, theirs: &str| {
                sh(
                    "ip",
                    &[
                        "-n", ns, "link", "add", own, "type", "veth", "peer", "name", other,
                        "netns", &hub,
                    ],
                )?;
                ip(ns, &["addr", "add", ours, "dev", own])?;
                ip(ns, &["link", "set", own, "up"])?;
                ip(&hub, &["addr", "add", theirs, "dev", other])?;
                ip(&hub, &["link", "set", other, "up"])
            };
            link(
                &peer,
                "eth0",
                "p0",
                &format!("{PEER_WAN}/24"),
                "10.250.0.1/24",
            )?;
            ip(&peer, &["route", "add", "default", "via", "10.250.0.1"])?;
            for i in 0..paths.len() {
                let c = client(i);
                link(
                    &c,
                    "eth0",
                    &format!("c{i}"),
                    &format!("10.249.{i}.2/24"),
                    &format!("10.249.{i}.1/24"),
                )?;
                link(
                    &c,
                    "eth1",
                    &format!("d{i}"),
                    &format!("10.251.{i}.2/24"),
                    &format!("10.251.{i}.1/24"),
                )?;
                ip(
                    &c,
                    &["route", "add", "default", "via", &format!("10.249.{i}.1")],
                )?;
            }
            Ok(())
        })();
        if let Err(e) = setup {
            cleanup(&created);
            return Err(e);
        }
        let mut net = Self {
            hub: Arc::new(Space::open(hub.clone())?),
            peer: Arc::new(Space::open(peer.clone())?),
            clients: (0..paths.len())
                .map(|i| Space::open(client(i)).map(Arc::new))
                .collect::<Result<_, _>>()?,
            peer_ip: Ipv4Addr::UNSPECIFIED,
            control_url: format!("https://{HEADSCALE}"),
            auth_key: String::new(),
            ca: String::new(),
            ca_file: PathBuf::new(),
            processes: Vec::new(),
            created,
            _work: tempfile::Builder::new()
                .prefix(&crate::guard::temp_prefix())
                .tempdir()
                .map_err(|e| format!("temporary directory: {e}"))?,
        };
        net.firewall(paths)?;
        net.start_headscale(programs, cpus, logs)?;
        net.start_peer(programs, cpus, logs)?;
        Ok(net)
    }

    fn work(&self) -> &Path {
        self._work.path()
    }

    /// Drops UDP between DERP-route clients and the peer; counts, per
    /// client, UDP with the peer (per interface) and TCP with Headscale.
    fn firewall(&self, paths: &[Reach]) -> Result<(), String> {
        let mut rules = format!("table inet {TABLE} {{\n");
        for i in 0..paths.len() {
            for name in [format!("udp0_{i}"), format!("udp1_{i}"), format!("tcp_{i}")] {
                rules.push_str(&format!(" counter {name} {{ }}\n"));
            }
        }
        rules.push_str(" chain forward {\n  type filter hook forward priority 0; policy accept;\n");
        for (i, path) in paths.iter().enumerate() {
            for (n, subnet) in [
                (0, format!("10.249.{i}.0/24")),
                (1, format!("10.251.{i}.0/24")),
            ] {
                if *path == Reach::Derp {
                    rules.push_str(&format!(
                        "  ip saddr {subnet} ip daddr 10.250.0.0/24 meta l4proto udp drop\n  ip saddr 10.250.0.0/24 ip daddr {subnet} meta l4proto udp drop\n"
                    ));
                }
                rules.push_str(&format!(
                    "  ip saddr {subnet} ip daddr 10.250.0.0/24 meta l4proto udp counter name udp{n}_{i}\n  ip saddr 10.250.0.0/24 ip daddr {subnet} meta l4proto udp counter name udp{n}_{i}\n"
                ));
            }
        }
        rules.push_str(" }\n chain input {\n  type filter hook input priority 0; policy accept;\n");
        for i in 0..paths.len() {
            for subnet in [format!("10.249.{i}.0/24"), format!("10.251.{i}.0/24")] {
                rules.push_str(&format!(
                    "  ip saddr {subnet} ip daddr {HEADSCALE} tcp dport 443 counter name tcp_{i}\n"
                ));
            }
        }
        rules.push_str(
            " }\n chain output {\n  type filter hook output priority 0; policy accept;\n",
        );
        for i in 0..paths.len() {
            for subnet in [format!("10.249.{i}.0/24"), format!("10.251.{i}.0/24")] {
                rules.push_str(&format!(
                    "  ip saddr {HEADSCALE} ip daddr {subnet} tcp sport 443 counter name tcp_{i}\n"
                ));
            }
        }
        rules.push_str(" }\n}\n");
        let file = self.work().join("hub.nft");
        fs::write(&file, rules).map_err(|e| format!("write {}: {e}", file.display()))?;
        sh(
            "ip",
            &[
                "netns",
                "exec",
                &self.hub.name,
                "nft",
                "-f",
                file.to_str().unwrap_or_default(),
            ],
        )
        .map(drop)
    }

    fn start_headscale(
        &mut self,
        programs: &Programs,
        cpus: &[usize],
        logs: &Path,
    ) -> Result<(), String> {
        let work = self.work().to_owned();
        let d = work.display();
        self.ca = crate::server::test_certificate_for(&work, &format!("IP:{HEADSCALE}"))?;
        self.ca_file = work.join("ca.pem");
        let config = work.join("headscale.yaml");
        fs::write(
            &config,
            format!(
                r#"server_url: https://{HEADSCALE}
listen_addr: {HEADSCALE}:443
metrics_listen_addr: 127.0.0.1:9090
grpc_listen_addr: 127.0.0.1:50443
tls_cert_path: {d}/leaf.pem
tls_key_path: {d}/leaf.key
noise:
  private_key_path: {d}/noise_private.key
prefixes:
  v4: 100.64.0.0/10
  v6: fd7a:115c:a1e0::/48
derp:
  server:
    enabled: true
    region_id: 999
    region_code: hub
    region_name: Ruler hub
    stun_listen_addr: {HEADSCALE}:3478
    private_key_path: {d}/derp_server_private.key
    automatically_add_embedded_derp_region: true
    ipv4: {HEADSCALE}
  urls: []
  paths: []
  auto_update_enabled: false
disable_check_updates: true
ephemeral_node_inactivity_timeout: 30s
database:
  type: sqlite
  sqlite:
    path: {d}/db.sqlite
log:
  level: warn
policy:
  mode: file
  path: ""
dns:
  magic_dns: false
  override_local_dns: false
  nameservers:
    global: []
unix_socket: {d}/headscale.sock
unix_socket_permission: "0770"
logtail:
  enabled: false
"#
            ),
        )
        .map_err(|e| format!("write {}: {e}", config.display()))?;
        let log = open_log(&logs.join("headscale.log"))?;
        let mut inner = Command::new(&programs.headscale);
        inner.args(["serve", "-c"]).arg(&config);
        let mut command = self.hub.command(&inner);
        command.stderr(Stdio::from(log));
        let child =
            crate::pin::spawn(&mut command, cpus).map_err(|e| format!("start Headscale: {e}"))?;
        self.processes.push(child);
        let addr = SocketAddr::from((HEADSCALE, 443));
        wait(Duration::from_secs(30), "Headscale to listen", || {
            self.hub
                .run(|| {
                    std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok()
                })
                .unwrap_or(false)
        })?;
        let cli = |args: &[&str]| -> Result<serde_json::Value, String> {
            let mut all = vec!["-c", config.to_str().unwrap_or_default()];
            all.extend_from_slice(args);
            all.extend_from_slice(&["-o", "json"]);
            let out = sh(programs.headscale.to_str().unwrap_or_default(), &all)?;
            serde_json::from_str(&out)
                .map_err(|e| format!("headscale {}: {e}: {out}", args.join(" ")))
        };
        let user = cli(&["users", "create", "ruler"])?;
        let user_id = user["id"]
            .as_u64()
            .ok_or("headscale: no user id")?
            .to_string();
        let key = cli(&[
            "preauthkeys",
            "create",
            "-u",
            &user_id,
            "--reusable",
            "--ephemeral",
            "--expiration",
            "24h",
        ])?;
        self.auth_key = key["key"].as_str().ok_or("headscale: no key")?.to_owned();
        Ok(())
    }

    fn start_peer(
        &mut self,
        programs: &Programs,
        cpus: &[usize],
        logs: &Path,
    ) -> Result<(), String> {
        let work = self.work().join("peer");
        fs::create_dir_all(&work).map_err(|e| format!("create {}: {e}", work.display()))?;
        let socket = work.join("tailscaled.sock");
        let log = open_log(&logs.join("peer-tailscaled.log"))?;
        let mut inner = Command::new(&programs.tailscaled);
        inner
            .arg("--tun=tailscale0")
            .arg(format!("--statedir={}", work.display()))
            .arg(format!("--socket={}", socket.display()))
            .args(["--port=41641", "--no-logs-no-support"])
            .env("SSL_CERT_FILE", &self.ca_file);
        let mut command = self.peer.command(&inner);
        command.stderr(Stdio::from(log));
        let child =
            crate::pin::spawn(&mut command, cpus).map_err(|e| format!("start the peer: {e}"))?;
        self.processes.push(child);
        wait(Duration::from_secs(30), "the peer's socket", || {
            socket.exists()
        })?;
        let tailscale = |args: &[&str]| -> Result<String, String> {
            let mut all = vec![
                "netns".to_owned(),
                "exec".to_owned(),
                self.peer.name.clone(),
                programs.tailscale.display().to_string(),
                format!("--socket={}", socket.display()),
            ];
            all.extend(args.iter().map(|a| (*a).to_owned()));
            let all: Vec<&str> = all.iter().map(String::as_str).collect();
            sh("ip", &all)
        };
        tailscale(&[
            "up",
            &format!("--login-server={}", self.control_url),
            &format!("--auth-key={}", self.auth_key),
            "--hostname=peer",
            "--accept-dns=false",
            "--timeout=60s",
        ])?;
        self.peer_ip = tailscale(&["ip", "-4"])?
            .trim()
            .parse()
            .map_err(|e| format!("the peer's tailnet address: {e}"))?;
        Ok(())
    }

    /// Bytes client `index` exchanged with the peer over UDP (both
    /// interfaces together) and with Headscale over TCP so far.
    pub fn bytes(&self, index: usize) -> Result<(u64, u64), String> {
        let out = sh(
            "ip",
            &[
                "netns",
                "exec",
                &self.hub.name,
                "nft",
                "-j",
                "list",
                "counters",
                "table",
                "inet",
                TABLE,
            ],
        )?;
        let json: serde_json::Value =
            serde_json::from_str(&out).map_err(|e| format!("nft counters: {e}"))?;
        let mut udp = 0;
        let mut tcp = 0;
        for item in json["nftables"].as_array().into_iter().flatten() {
            let counter = &item["counter"];
            let Some(name) = counter["name"].as_str() else {
                continue;
            };
            let bytes = counter["bytes"].as_u64().unwrap_or(0);
            if name == format!("udp0_{index}") || name == format!("udp1_{index}") {
                udp += bytes;
            } else if name == format!("tcp_{index}") {
                tcp += bytes;
            }
        }
        Ok((udp, tcp))
    }

    /// UDP bytes client `index` exchanged with the peer from its second
    /// interface (after [`Net::change`]).
    pub fn second_udp(&self, index: usize) -> Result<u64, String> {
        let out = sh(
            "ip",
            &[
                "netns",
                "exec",
                &self.hub.name,
                "nft",
                "-j",
                "list",
                "counter",
                "inet",
                TABLE,
                &format!("udp1_{index}"),
            ],
        )?;
        let json: serde_json::Value =
            serde_json::from_str(&out).map_err(|e| format!("nft counter: {e}"))?;
        Ok(json["nftables"]
            .as_array()
            .into_iter()
            .flatten()
            .find_map(|i| i["counter"]["bytes"].as_u64())
            .unwrap_or(0))
    }

    /// Moves client `index` to its second interface: the default route
    /// goes there and the first interface goes down.
    pub fn change(&self, index: usize) -> Result<(), String> {
        let ns = &self.clients[index].name;
        ip(
            ns,
            &[
                "route",
                "replace",
                "default",
                "via",
                &format!("10.251.{index}.1"),
                "dev",
                "eth1",
            ],
        )?;
        ip(ns, &["link", "set", "eth0", "down"])
    }

    /// Undoes [`Net::change`].
    pub fn restore(&self, index: usize) -> Result<(), String> {
        let ns = &self.clients[index].name;
        ip(ns, &["link", "set", "eth0", "up"])?;
        ip(
            ns,
            &[
                "route",
                "replace",
                "default",
                "via",
                &format!("10.249.{index}.1"),
                "dev",
                "eth0",
            ],
        )
    }

    /// The target's address, on the peer.
    pub fn target_ip(&self) -> IpAddr {
        self.peer_ip.into()
    }
}

fn open_log(path: &Path) -> Result<fs::File, String> {
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("open {}: {e}", path.display()))
}

fn wait(limit: Duration, what: &str, mut done: impl FnMut() -> bool) -> Result<(), String> {
    let deadline = Instant::now() + limit;
    while !done() {
        if Instant::now() > deadline {
            return Err(format!("timed out waiting for {what}"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}
