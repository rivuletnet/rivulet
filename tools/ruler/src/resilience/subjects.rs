//! The programs of a trial: the client under test (Rivulet or sing-box, with
//! a SOCKS5 or a TUN inbound) and the Naive node (sing-box's naive inbound,
//! the same for every client).

use super::{
    netns::{Topology, addr, sh},
    services::{NODE_NAME, SITE_NAME, SITE_TOKEN},
};
use crate::adapter::LOG_LEVEL;
use serde::{Deserialize, Serialize};

pub use super::scenario::Access;
use std::{
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

/// Naive credentials: placeholders.
pub const USER: &str = "ruler";
/// Naive password: a placeholder.
pub const PASSWORD: &str = "rivulet-ruler-placeholder";
/// The client's SOCKS5 inbound, inside the client namespace.
pub const SOCKS: &str = "127.0.0.1:1080";
/// Name of the TUN interface of both clients.
pub const TUN: &str = "rlrtun0";

/// The program under test.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// `rivulet run`.
    Rivulet,
    /// `sing-box run`.
    SingBox,
}

/// Test PKI: a CA and a leaf for the node's name.
#[derive(Debug)]
pub struct Pki {
    /// The CA certificate, PEM.
    pub ca_pem: String,
    /// The leaf certificate file.
    pub leaf: PathBuf,
    /// The leaf key file.
    pub key: PathBuf,
}

/// Creates the PKI in `dir` with the `openssl` command.
pub fn pki(dir: &Path) -> Result<Pki, String> {
    let p = |name: &str| dir.join(name).display().to_string();
    let ec = ["-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1"];
    let mut args = vec!["req", "-x509"];
    args.extend_from_slice(&ec);
    let (ca_key, ca, leaf_key, csr, leaf, ext) = (
        p("ca.key"),
        p("ca.pem"),
        p("leaf.key"),
        p("leaf.csr"),
        p("leaf.pem"),
        p("leaf.ext"),
    );
    args.extend_from_slice(&[
        "-nodes",
        "-keyout",
        &ca_key,
        "-out",
        &ca,
        "-days",
        "30",
        "-subj",
        "/CN=rivulet-ruler test CA",
        "-addext",
        "basicConstraints=critical,CA:TRUE",
        "-addext",
        "keyUsage=critical,keyCertSign,cRLSign",
    ]);
    sh("openssl", &args)?;
    let mut args = vec!["req"];
    args.extend_from_slice(&ec);
    args.extend_from_slice(&[
        "-nodes",
        "-keyout",
        &leaf_key,
        "-out",
        &csr,
        "-subj",
        "/CN=node.test",
    ]);
    sh("openssl", &args)?;
    fs::write(
        &ext,
        format!(
            "subjectAltName=DNS:{NODE_NAME}\nextendedKeyUsage=serverAuth\nkeyUsage=critical,digitalSignature\n"
        ),
    )
    .map_err(|e| format!("write {ext}: {e}"))?;
    sh(
        "openssl",
        &[
            "x509",
            "-req",
            "-in",
            &csr,
            "-CA",
            &ca,
            "-CAkey",
            &ca_key,
            "-CAcreateserial",
            "-out",
            &leaf,
            "-days",
            "30",
            "-sha256",
            "-extfile",
            &ext,
        ],
    )?;
    Ok(Pki {
        ca_pem: fs::read_to_string(&ca).map_err(|e| format!("read {ca}: {e}"))?,
        leaf: dir.join("leaf.pem"),
        key: dir.join("leaf.key"),
    })
}

/// A process started in a namespace; killed when dropped.
#[derive(Debug)]
pub struct Process {
    child: Child,
    /// Its process id (`ip netns exec` replaces itself with the program).
    pub pid: u32,
}

impl Process {
    /// Whether it is still running.
    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
    /// Sends a signal.
    pub fn signal(&self, signal: rustix::process::Signal) {
        if let Some(pid) = rustix::process::Pid::from_raw(self.pid as i32) {
            let _ = rustix::process::kill_process(pid, signal);
        }
    }
    /// `SIGTERM`, then `SIGKILL` after `grace`.
    pub fn stop(&mut self, grace: Duration) {
        self.signal(rustix::process::Signal::CONT);
        self.signal(rustix::process::Signal::TERM);
        let deadline = Instant::now() + grace;
        while Instant::now() < deadline {
            if !self.alive() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl From<Child> for Process {
    fn from(child: Child) -> Self {
        Self {
            pid: child.id(),
            child,
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if self.alive() {
            self.signal(rustix::process::Signal::CONT);
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn spawn(mut command: Command, log: &Path) -> Result<Process, String> {
    let file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .map_err(|e| format!("open {}: {e}", log.display()))?;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(file));
    let child = command.spawn().map_err(|e| format!("spawn: {e}"))?;
    Ok(Process {
        pid: child.id(),
        child,
    })
}

/// Clean environment: only `PATH`.
fn clean(command: &mut Command) {
    command.env_clear();
    crate::guard::mark(command);
    if let Some(path) = std::env::var_os("PATH") {
        command.env("PATH", path);
    }
}

fn write_json(dir: &Path, name: &str, value: &serde_json::Value) -> Result<PathBuf, String> {
    let path = dir.join(name);
    fs::write(&path, serde_json::to_vec_pretty(value).expect("JSON"))
        .map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok(path)
}

/// Starts the node: sing-box's naive inbound on `NODE:443`, resolving the
/// site from a fixed hosts table (it never uses the router's DNS).
pub fn start_node(
    topology: &Topology,
    sing_box: &Path,
    pki: &Pki,
    work: &Path,
    log: &Path,
) -> Result<Process, String> {
    let config = serde_json::json!({
        "log": { "level": LOG_LEVEL, "timestamp": true },
        "dns": {
            "servers": [{ "type": "hosts", "tag": "hosts",
                          "predefined": { SITE_NAME: [addr::SITE] } }],
            "final": "hosts"
        },
        "inbounds": [{
            "type": "naive", "tag": "naive-in",
            "listen": addr::NODE, "listen_port": 443,
            "users": [{ "username": USER, "password": PASSWORD }],
            "tls": { "enabled": true, "server_name": NODE_NAME,
                     "certificate_path": pki.leaf, "key_path": pki.key }
        }],
        "outbounds": [{ "type": "direct", "tag": "direct" }],
        "route": { "final": "direct", "default_domain_resolver": "hosts" }
    });
    let file = write_json(work, "node.json", &config)?;
    let mut command = topology.exec_in(&topology.node, &sing_box.display().to_string());
    clean(&mut command);
    command
        .args(["run", "-c"])
        .arg(file)
        .arg("-D")
        .arg(work)
        .arg("--disable-color");
    spawn(command, log)
}

/// The client configuration of `kind` for `access`.
pub fn client_config(kind: Kind, access: Access, ca_pem: &str) -> serde_json::Value {
    let socks: SocketAddr = SOCKS.parse().expect("address");
    match kind {
        Kind::Rivulet => {
            serde_json::json!({
                "nodes":[{"type":"naive","name":"node","server":NODE_NAME,
                    "username":USER,"password":PASSWORD,"tls":{"server_name":NODE_NAME,"certificate":ca_pem}}],
                "final":"node","dns":{"servers":[{"type":"system","name":"system"}],"final":"system"}
            })
        }
        Kind::SingBox => {
            let (inbound, rules) = match access {
                Access::Socks => (
                    serde_json::json!({
                        "type": "socks", "tag": "probe-in",
                        "listen": socks.ip().to_string(), "listen_port": socks.port()
                    }),
                    serde_json::json!([]),
                ),
                Access::Tun => (
                    serde_json::json!({
                        "type": "tun", "tag": "probe-in", "interface_name": TUN,
                        "address": ["172.19.0.1/30"], "auto_route": true
                    }),
                    serde_json::json!([
                        { "action": "sniff" },
                        { "protocol": "dns", "action": "hijack-dns" }
                    ]),
                ),
            };
            serde_json::json!({
                "log": { "level": LOG_LEVEL, "timestamp": true },
                "dns": { "servers": [{ "type": "local", "tag": "system" }], "final": "system" },
                "inbounds": [inbound],
                "outbounds": [{
                    "type": "naive", "tag": "node",
                    "server": NODE_NAME, "server_port": 443,
                    "username": USER, "password": PASSWORD,
                    "tls": { "enabled": true, "server_name": NODE_NAME, "certificate": ca_pem }
                }],
                "route": {
                    "rules": rules, "final": "node",
                    "auto_detect_interface": access == Access::Tun,
                    "default_domain_resolver": "system"
                }
            })
        }
    }
}

/// Configuration differences between the clients that cannot be aligned,
/// for the report.
pub fn differences() -> Vec<String> {
    vec![
        "Naive: Rivulet uses its own implementation; sing-box loads Chromium's network stack (cronet, libcronet.so from the same release), as the official client does".into(),
        "DNS: Rivulet `system` (reads /etc/resolv.conf) and sing-box `local`; both with their default caches (Rivulet serves stale answers while refreshing; sing-box does not)".into(),
        "TUN: Rivulet's own TCP/IP stack with `dns_hijack` (system DNS left alone); sing-box's default stack (`mixed`) with a `hijack-dns` rule and `auto_detect_interface`".into(),
        "health checks of the Naive connection, retries and timeouts: each program's defaults (neither exposes them)".into(),
        "upgrade: Rivulet replaces itself with `rivulet upgrade` (the new process takes over, the old one finishes its connections); sing-box cannot, so it is stopped and started again".into(),
    ]
}

/// Starts the client in the client namespace with its state in `work`.
pub fn start_client(
    topology: &Topology,
    kind: Kind,
    access: Access,
    program: &Path,
    ca_pem: &str,
    work: &Path,
    log: &Path,
) -> Result<Process, String> {
    let config = client_config(kind, access, ca_pem);
    let mut command = topology.exec_in(&topology.client, &program.display().to_string());
    clean(&mut command);
    match kind {
        Kind::Rivulet => {
            let device = match access {
                Access::Socks => {
                    let socks: SocketAddr = SOCKS.parse().expect("address");
                    serde_json::json!({"inbounds":[{"type":"socks","name":"probe-in","listen":socks.ip(),"listen_port":socks.port()}]})
                }
                Access::Tun => {
                    serde_json::json!({"capture":{"system_proxy":false,"tun":true},"tun":{
                    "name":"probe-in","interface_name":TUN,"address":["172.19.0.1/30"],
                    "auto_route":true,"system_dns":false}})
                }
            };
            crate::adapter::write_device(work, &device)?;
            let file = write_json(work, "rivulet.json", &config)?;
            rivulet_dirs(&mut command, work);
            command.arg("run").arg("--config").arg(file).args([
                "--log-level",
                LOG_LEVEL,
                "--shutdown-timeout",
                "1",
            ]);
        }
        Kind::SingBox => {
            let file = write_json(work, "sing-box.json", &config)?;
            command
                .args(["run", "-c"])
                .arg(file)
                .arg("-D")
                .arg(work)
                .arg("--disable-color");
        }
    }
    spawn(command, log)
}

/// Rivulet's directories inside `work`.
pub fn rivulet_dirs(command: &mut Command, work: &Path) {
    for (flag, dir) in [
        ("--config-dir", "config"),
        ("--state-dir", "state"),
        ("--cache-dir", "cache"),
        ("--runtime-dir", "run"),
    ] {
        command.arg(flag).arg(work.join(dir));
    }
}

/// One HTTP round trip to the site through the client, from a thread in the
/// client namespace: by name through SOCKS, or by address through the TUN.
/// For the TUN, the route to the site must lead into it first: the router
/// forwards to the site directly as well, so a request alone would pass
/// before the client took over (and the probe's first connections would
/// then bypass it until the routes appear, and be reset by it after).
pub fn check_path(topology: &Topology, access: Access) -> Result<(), String> {
    if access == Access::Tun {
        let route = sh("ip", &["-n", &topology.client, "route", "get", addr::SITE])?;
        if !route.contains(&format!("dev {TUN}")) {
            return Err(format!("the route to the site does not use {TUN} yet"));
        }
    }
    let ns = topology.client.clone();
    std::thread::spawn(move || {
        super::netns::enter(&ns)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("runtime: {e}"))?;
        runtime.block_on(async move {
            tokio::time::timeout(Duration::from_secs(3), async move {
                let mut stream = match access {
                    Access::Socks => {
                        let mut s = tokio::net::TcpStream::connect(SOCKS)
                            .await
                            .map_err(|e| format!("socks connect: {e}"))?;
                        crate::socks::connect_host(&mut s, SITE_NAME, 80)
                            .await
                            .map_err(|e| format!("socks: {e}"))?;
                        s
                    }
                    Access::Tun => tokio::net::TcpStream::connect((addr::SITE, 80))
                        .await
                        .map_err(|e| format!("connect: {e}"))?,
                };
                crate::probe::exchange(&mut stream, SITE_NAME, "/", false, Some(SITE_TOKEN))
                    .await
                    .map(drop)
            })
            .await
            .unwrap_or_else(|_| Err("timeout".into()))
        })
    })
    .join()
    .map_err(|_| "check thread panicked".to_owned())?
}

/// Whether something accepts TCP connections at `target` from namespace `ns`.
pub fn listening(ns: &str, target: SocketAddr) -> bool {
    let ns = ns.to_owned();
    std::thread::spawn(move || {
        super::netns::enter(&ns).is_ok()
            && std::net::TcpStream::connect_timeout(&target, Duration::from_millis(300)).is_ok()
    })
    .join()
    .unwrap_or(false)
}

/// Waits until `check` passes, the process is still alive, or `limit` ends.
pub fn wait_for(
    process: &mut Process,
    limit: Duration,
    mut check: impl FnMut() -> Result<(), String>,
) -> Result<Duration, String> {
    let began = Instant::now();
    let mut last = String::from("not ready");
    while began.elapsed() < limit {
        if !process.alive() {
            return Err(format!("exited during start-up ({last})"));
        }
        match check() {
            Ok(()) => return Ok(began.elapsed()),
            Err(e) => last = e,
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(format!("not ready after {} s: {last}", limit.as_secs()))
}
