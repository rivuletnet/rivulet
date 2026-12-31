//! Adapters: one per program under test.
//!
//! An adapter turns the common scenario description into the program's own
//! configuration, starts the process, says when it is ready, and reports the
//! key parameters it actually runs with, including those it cannot align.

use crate::{
    fetch,
    profile::{Link, Protocol, Route},
    protocols,
    server::Upstream,
    util::{display_path, output, sha256_file},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fmt::Debug,
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// Log level every client is asked to use: silent unless something fails.
pub const LOG_LEVEL: &str = "error";

/// The client name of the older Rivulet given with `--baseline`.
pub const BASELINE: &str = "baseline";

/// The TUN interface of every client in the TUN suite.
pub const TUN_NAME: &str = "rlrtun0";
/// The TUN interface's address.
pub const TUN_ADDRESS: &str = "172.19.0.1/30";
/// The TUN interface's MTU, the same for both clients (both default to it).
pub const TUN_MTU: u16 = 9000;
/// Naive credentials of the TUN suite: placeholders.
pub const NAIVE_USER: &str = "ruler";
/// Naive password: a placeholder.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub const NAIVE_PASSWORD: &str = "rivulet-ruler-placeholder";

/// Where the client takes flows from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Inbound {
    /// A SOCKS5 inbound on this address.
    Socks(SocketAddr),
    /// A TUN inbound with `auto_route`: on Linux in the client's own
    /// namespace; on macOS, where every client shares the machine, the
    /// `n`-th TUN client routes its own target address (see
    /// [`tun_target`]).
    Tun(u8, u16),
}

/// The address the driver connects to through the `n`-th client's TUN on
/// macOS: one per client, so each TUN routes only its own.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn tun_target(n: u8) -> std::net::Ipv4Addr {
    std::net::Ipv4Addr::new(198, 51, 100, 10 + n)
}

/// Identity of an executable under test.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Program {
    /// Path, relative to the workspace root when inside it.
    pub path: String,
    /// Version as the program reports it.
    pub version: String,
    /// SHA-256 of the executable.
    pub sha256: String,
    /// How it was built, where known.
    pub build: BTreeMap<String, String>,
}

/// One key parameter as requested and as in effect.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Param {
    /// Parameter name.
    pub name: String,
    /// What the ruler asks every client for.
    pub requested: String,
    /// What this client actually uses.
    pub effective: String,
    /// `configured` (set by the ruler), `default` (the program's documented
    /// default) or `built-in` (fixed in the program).
    pub source: String,
    /// Whether `effective` matches `requested`.
    pub aligned: bool,
}

pub(crate) fn param(name: &str, requested: &str, effective: &str, source: &str) -> Param {
    Param {
        name: name.into(),
        requested: requested.into(),
        effective: effective.into(),
        source: source.into(),
        aligned: requested == effective,
    }
}

/// Parameters shared by every adapter, with the given effective values.
pub(crate) fn common(
    log: (&str, &str),
    nodelay_in: (&str, &str),
    nodelay_out: (&str, &str),
    threads: (&str, &str),
) -> Vec<Param> {
    vec![
        param("log_level", LOG_LEVEL, log.0, log.1),
        param("tcp_nodelay_inbound", "true", nodelay_in.0, nodelay_in.1),
        param("tcp_nodelay_outbound", "true", nodelay_out.0, nodelay_out.1),
        param("worker_threads", "allowed CPUs", threads.0, threads.1),
        param(
            "environment",
            "cleared (PATH only)",
            "cleared (PATH only)",
            "configured",
        ),
    ]
}

/// A program the ruler can drive.
pub trait Adapter: Debug + Send + Sync {
    /// Short name, as given to `--clients`.
    fn kind(&self) -> &'static str;
    /// The executable's identity.
    fn program(&self) -> &Program;
    /// Whether this program can run the given path.
    fn supports(&self, route: &Route, link: &Link) -> bool;
    /// Carrier for the UDP workloads on this route.
    fn udp_path(&self, route: &Route) -> crate::profile::UdpPath {
        use crate::profile::UdpPath;
        match route.protocol() {
            Some(
                Protocol::SnellV5 | Protocol::SnellV6Default | Protocol::AnyTls | Protocol::Naive,
            ) => UdpPath::OverTcp,
            Some(p) if p.is_vless() => UdpPath::Xudp,
            Some(p) if p.is_hysteria2() => UdpPath::QuicDatagrams,
            _ => UdpPath::Native,
        }
    }

    /// Key parameters in effect on `routes`.
    fn params(&self, routes: &[Route]) -> Vec<Param>;
    /// Writes the configuration into `work` and returns the command that runs
    /// the program with `inbound`, sending flows along `route` (through
    /// `upstream` for proxy routes).
    fn command(
        &self,
        route: &Route,
        upstream: Option<&Upstream>,
        inbound: Inbound,
        work: &Path,
    ) -> Result<Command, String>;
    /// Program-specific readiness, checked after the SOCKS5 probe succeeds.
    fn ready(&self, _work: &Path) -> Result<(), String> {
        Ok(())
    }
    /// Whether, on the tailnet and WireGuard links, the driver connects
    /// straight to the target through the program's TUN interface instead
    /// of its SOCKS5 inbound.
    fn tun_on_tailnet(&self) -> bool {
        false
    }
    /// Whether the work happens in the process the ruler starts, so its CPU
    /// time and memory are the program's: not for kernel WireGuard.
    fn has_process(&self) -> bool {
        true
    }
}

/// A command with a cleared environment, as every client gets.
pub(crate) fn clean_command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.env_clear();
    if let Some(path) = std::env::var_os("PATH") {
        command.env("PATH", path);
    }
    command.stdin(Stdio::null()).stdout(Stdio::null());
    command
}

pub(crate) fn write_config(
    work: &Path,
    name: &str,
    config: &serde_json::Value,
) -> Result<PathBuf, String> {
    let path = work.join(name);
    fs::write(&path, serde_json::to_vec_pretty(config).expect("JSON"))
        .map_err(|e| format!("write {}: {e}", path.display()))?;
    Ok(path)
}

pub(crate) fn write_device(work: &Path, device: &serde_json::Value) -> Result<(), String> {
    use std::io::Write;
    let state = work.join("state");
    fs::create_dir_all(&state).map_err(|e| e.to_string())?;
    let mut temp = tempfile::NamedTempFile::new_in(&state).map_err(|e| e.to_string())?;
    temp.write_all(&serde_json::to_vec_pretty(device).expect("JSON"))
        .map_err(|e| e.to_string())?;
    temp.persist(state.join("device.jsonc"))
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// The upstream of a proxy route, or an error for a misconfigured run.
pub(crate) fn upstream_of<'a>(
    route: &Route,
    upstream: Option<&'a Upstream>,
) -> Result<Option<&'a Upstream>, String> {
    match (route.protocol(), upstream) {
        (None, _) => Ok(None),
        (Some(p), Some(u)) if u.protocol == p => Ok(Some(u)),
        (Some(p), _) => Err(format!("no fixed server for {}", p.name())),
    }
}

/// Whether `route` is one of the paths the protocol clients support.
fn proxy_or_direct(route: &Route, link: &Link) -> bool {
    match link {
        Link::Loopback => matches!(
            route.protocol(),
            None | Some(
                Protocol::Socks5
                    | Protocol::SnellV5
                    | Protocol::SnellV6Default
                    | Protocol::Ss2022Aes128Gcm
                    | Protocol::SsAes128Gcm
                    | Protocol::AnyTls
                    | Protocol::VlessTls
                    | Protocol::VlessReality
                    | Protocol::VlessVision
                    | Protocol::Hy2
                    | Protocol::Hy2Salamander
            )
        ),
        Link::Tun => matches!(
            route.protocol(),
            None | Some(Protocol::Naive | Protocol::Socks5)
        ),
        Link::Tailnet => route.protocol().is_some_and(Protocol::is_tailnet),
        Link::WireGuard => route.protocol() == Some(Protocol::WireGuard),
    }
}

fn is_wireguard(route: &Route) -> bool {
    route.protocol() == Some(Protocol::WireGuard)
}

/// The WireGuard parameters, the same for the clients.
pub fn wireguard_params(stack: (&str, &str)) -> Vec<Param> {
    let mut stack = param("wireguard_stack", "each program's own", stack.0, stack.1);
    stack.aligned = true;
    let mtu = crate::adapter::WG_MTU.to_string();
    vec![
        param("wireguard_mtu", &mtu, &mtu, "configured"),
        param(
            "wireguard_peer",
            "kernel WireGuard",
            "kernel WireGuard",
            "configured",
        ),
        stack,
    ]
}

/// The WireGuard suite's tunnel, as `wgnet` sets it up (here so the
/// adapters build on every platform).
pub const WG_MTU: u32 = 1420;
const WG_TUNNEL: &str = "10.80.0.0/24";

/// The `wireguard` endpoint both Rivulet and sing-box configure the same
/// way (their fields agree).
fn wireguard_endpoint(u: &Upstream) -> serde_json::Value {
    serde_json::json!([{
        "type": "wireguard", "tag": "out",
        "address": [u.client_address.clone().unwrap_or_default()],
        "private_key": u.secret,
        "mtu": WG_MTU,
        "peers": [{
            "address": u.addr.ip().to_string(), "port": u.addr.port(),
            "public_key": u.public_key.clone().unwrap_or_default(),
            "allowed_ips": [WG_TUNNEL]
        }]
    }])
}

fn is_tailnet(route: &Route) -> bool {
    route.protocol().is_some_and(Protocol::is_tailnet)
}

/// A name for the tailnet node of the process working in `work`: unique
/// per process, so every start registers a node of its own.
pub fn node_name(kind: &str, work: &Path) -> String {
    let tail = work
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>();
    format!("{kind}-{tail}")
}

/// The Tailscale parameters, the same for the clients: a fresh ephemeral
/// node each start, the peer and Headscale as the suite sets them up.
fn tailnet_params(stack: (&str, &str)) -> Vec<Param> {
    let mut stack = param("tailnet_stack", "each program's own", stack.0, stack.1);
    stack.aligned = true;
    vec![
        param(
            "tailnet_node",
            "fresh, ephemeral",
            "fresh, ephemeral",
            "configured",
        ),
        param("tailnet_direct", "on", "on", "default"),
        stack,
    ]
}

fn is_naive(route: &Route) -> bool {
    route.protocol() == Some(Protocol::Naive)
}

/// The Naive outbound to the fixed server, in the field names both clients
/// share; `extra_tls` adds client-specific TLS fields. UDP goes over sing-box's
/// UDP over TCP (version 2), which both clients and the server know.
fn naive_outbound(u: &Upstream, extra_tls: serde_json::Value) -> serde_json::Value {
    let mut tls = serde_json::json!({
        "server_name": crate::server::ANYTLS_NAME,
        "certificate": u.ca.clone().unwrap_or_default(),
    });
    if let (Some(tls), serde_json::Value::Object(extra)) = (tls.as_object_mut(), extra_tls) {
        tls.extend(extra);
    }
    serde_json::json!({
        "type": "naive", "tag": "out",
        "server": u.addr.ip().to_string(), "server_port": u.addr.port(),
        "username": NAIVE_USER, "password": u.secret,
        "tls": tls,
        "udp_over_tcp": true,
    })
}

/// Shared MTU and the stack selected by configuration or by the binary.
fn tun_params(stack: &str, stack_source: &str) -> Vec<Param> {
    let mut stack = param("tun_stack", "each program's default", stack, stack_source);
    stack.aligned = true;
    vec![
        param(
            "tun_mtu",
            &TUN_MTU.to_string(),
            &TUN_MTU.to_string(),
            "configured",
        ),
        param("tun_auto_route", "true", "true", "configured"),
        stack,
    ]
}

/// The inbound of `inbound` in the field names both clients share.
fn inbound_config(inbound: Inbound) -> serde_json::Value {
    match inbound {
        Inbound::Socks(listen) => serde_json::json!({
            "type": "socks", "tag": "ruler-in",
            "listen": listen.ip().to_string(), "listen_port": listen.port()
        }),
        Inbound::Tun(_, mtu) if cfg!(target_os = "linux") => serde_json::json!({
            "type": "tun", "tag": "ruler-in", "interface_name": TUN_NAME,
            "address": [TUN_ADDRESS], "mtu": mtu, "auto_route": true
        }),
        // utun names are the system's to pick; the routes cover the
        // client's own target alone, so nothing else on the machine moves.
        Inbound::Tun(n, mtu) => serde_json::json!({
            "type": "tun", "tag": "ruler-in",
            "address": [format!("172.19.{n}.1/30")], "mtu": mtu, "auto_route": true,
            "route_address": [format!("{}/32", tun_target(n))]
        }),
    }
}

fn is_shadowsocks(route: &Route) -> bool {
    route
        .protocol()
        .is_some_and(|p| p.shadowsocks_method().is_some())
}

/// The Shadowsocks parameters, the same for both clients: the method is
/// configured, and neither multiplexes connections (sing-box's `multiplex`
/// is off unless configured).
fn shadowsocks_params(multiplex_source: &str) -> Vec<Param> {
    vec![
        param(
            "ss_method",
            "2022-blake3-aes-128-gcm / aes-128-gcm",
            "2022-blake3-aes-128-gcm / aes-128-gcm",
            "configured",
        ),
        param("ss_multiplex", "off", "off", multiplex_source),
    ]
}

/// The outbound to a Shadowsocks fixed server, in the field names both
/// clients share.
fn shadowsocks_outbound(u: &Upstream) -> serde_json::Value {
    serde_json::json!({
        "type": "shadowsocks", "tag": "out",
        "server": u.addr.ip().to_string(), "server_port": u.addr.port(),
        "method": u.protocol.shadowsocks_method().expect("a Shadowsocks route"),
        "password": u.secret,
    })
}

fn is_snell(route: &Route) -> bool {
    matches!(
        route.protocol(),
        Some(Protocol::SnellV5 | Protocol::SnellV6Default)
    )
}

fn is_anytls(route: &Route) -> bool {
    route.protocol() == Some(Protocol::AnyTls)
}

/// The AnyTLS outbound to the fixed server, in the field names both clients
/// share; `extra_tls` adds client-specific TLS fields.
fn anytls_outbound(u: &Upstream, extra_tls: serde_json::Value) -> serde_json::Value {
    let mut tls = serde_json::json!({
        "enabled": true,
        "server_name": crate::server::ANYTLS_NAME,
        "certificate": u.ca.clone().unwrap_or_default(),
    });
    if let (Some(tls), serde_json::Value::Object(extra)) = (tls.as_object_mut(), extra_tls) {
        tls.extend(extra);
    }
    serde_json::json!({
        "type": "anytls", "tag": "out",
        "server": u.addr.ip().to_string(), "server_port": u.addr.port(),
        "password": u.secret,
        "tls": tls,
    })
}

/// Session reuse settings: both clients default to a check every 30 s
/// closing sessions idle for 30 s and keeping none.
fn anytls_params(fingerprint: (&str, &str)) -> Vec<Param> {
    vec![
        param(
            "anytls_idle",
            "30 s / 30 s / 0",
            "30 s / 30 s / 0",
            "default",
        ),
        param("anytls_fingerprint", "chrome", fingerprint.0, fingerprint.1),
    ]
}

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let root = root.to_str()?;
    let mut all = vec!["-C", root];
    all.extend_from_slice(args);
    output("git", &all)
}

/// Rivulet, started with `rivulet run` and checked through its control socket.
#[derive(Debug)]
pub struct Rivulet {
    kind: &'static str,
    path: PathBuf,
    program: Program,
}

impl Rivulet {
    /// Uses `path`, or builds the workspace's release `rivulet` when `None`
    /// (unless `build` is false, in which case the existing release build is used).
    pub fn new(root: &Path, path: Option<PathBuf>, build: bool) -> Result<Self, String> {
        let built = path.is_none();
        let path = match path {
            Some(path) => path,
            None => {
                if build {
                    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
                    let status = Command::new(cargo)
                        .current_dir(root)
                        .args([
                            "build",
                            "--release",
                            "--locked",
                            "-p",
                            "rivulet-cli",
                            "--bin",
                            "rivulet",
                        ])
                        .stdout(Stdio::null())
                        .status()
                        .map_err(|e| format!("cannot run cargo: {e}"))?;
                    if !status.success() {
                        return Err("building rivulet failed".into());
                    }
                }
                let target = std::env::var_os("CARGO_TARGET_DIR")
                    .map_or_else(|| root.join("target"), |d| root.join(d));
                target.join("release").join("rivulet")
            }
        };
        if !path.is_file() {
            return Err(format!(
                "{} not found; build it or pass --rivulet",
                path.display()
            ));
        }
        let version = output(path.to_str().unwrap_or_default(), &["--version"])
            .ok_or_else(|| format!("{} --version failed", path.display()))?;
        let mut build_info = BTreeMap::new();
        if built {
            build_info.insert(
                "profile".into(),
                "release (workspace [profile.release])".into(),
            );
            if let Some(rustc) = output("rustc", &["--version"]) {
                build_info.insert("rustc".into(), rustc);
            }
            build_info.insert(
                "rustflags".into(),
                std::env::var("RUSTFLAGS").unwrap_or_default(),
            );
            if let Some(commit) = git(root, &["rev-parse", "--short=12", "HEAD"]) {
                let dirty = git(root, &["status", "--porcelain", "--untracked-files=no"]).is_some();
                build_info.insert(
                    "git".into(),
                    if dirty {
                        format!("{commit}-dirty")
                    } else {
                        commit
                    },
                );
            }
        } else {
            build_info.insert("profile".into(), "external binary (--rivulet)".into());
        }
        let program = Program {
            path: display_path(&path, root),
            version,
            sha256: sha256_file(&path).map_err(|e| format!("hash rivulet: {e}"))?,
            build: build_info,
        };
        Ok(Self {
            kind: "rivulet",
            path,
            program,
        })
    }

    /// An older build at `path`, measured beside the current one.
    pub fn baseline(root: &Path, path: PathBuf) -> Result<Self, String> {
        Ok(Self {
            kind: BASELINE,
            ..Self::new(root, Some(path), false)?
        })
    }

    /// The executable.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn dirs(&self, command: &mut Command, work: &Path) {
        for (flag, dir) in [
            ("--config-dir", "config"),
            ("--state-dir", "state"),
            ("--cache-dir", "cache"),
            ("--runtime-dir", "run"),
        ] {
            command.arg(flag).arg(work.join(dir));
        }
    }
}

impl Adapter for Rivulet {
    fn kind(&self) -> &'static str {
        self.kind
    }
    fn program(&self) -> &Program {
        &self.program
    }
    fn supports(&self, route: &Route, link: &Link) -> bool {
        proxy_or_direct(route, link) || crate::tsubasa::supports(route, link)
    }
    fn params(&self, routes: &[Route]) -> Vec<Param> {
        let mut params = common(
            (LOG_LEVEL, "configured"),
            // crates/transport: accepted sockets get TCP_NODELAY; direct egress defaults to it.
            ("true", "built-in"),
            ("true", "default"),
            ("allowed CPUs", "default"),
        );
        if routes
            .iter()
            .any(|r| r.protocol().is_some_and(Protocol::is_vless))
        {
            params.extend(protocols::vless_params("built-in"));
        }
        if routes
            .iter()
            .any(|r| r.protocol().is_some_and(Protocol::is_hysteria2))
        {
            params.push(protocols::hysteria_params("BBR"));
        }
        if routes.iter().any(is_anytls) {
            params.extend(anytls_params(("chrome", "built-in")));
        }
        if routes.iter().any(is_shadowsocks) {
            params.extend(shadowsocks_params("built-in"));
        }
        if routes.iter().any(is_naive) {
            params.extend(tun_params(
                if cfg!(target_os = "linux") {
                    "its own TCP/IP stack, offloads (virtio-net header)"
                } else {
                    "its own TCP/IP stack (utun)"
                },
                "built-in",
            ));
            let mut naive = param(
                "naive_client",
                "each program's own",
                "Rivulet's own (BoringSSL, Chrome's TLS fingerprint, HTTP/2)",
                "built-in",
            );
            naive.aligned = true;
            params.push(naive);
        }
        if routes.iter().any(is_tailnet) {
            params.extend(tailnet_params((
                "SOCKS5 inbound; its own TCP/IP stack and WireGuard",
                "built-in",
            )));
        }
        if routes.iter().any(is_wireguard) {
            params.extend(wireguard_params((
                "SOCKS5 inbound; its own TCP/IP stack and WireGuard",
                "built-in",
            )));
        }
        if routes.iter().any(is_snell) {
            params.push(param("snell_version", "5 / 6", "5 / 6", "configured"));
            // specs/snell.md: serial reuse, at most 8 idle connections for 60 s.
            let mut reuse = param("snell_reuse", "on", "on (8 idle, 60 s)", "default");
            reuse.aligned = true;
            params.push(reuse);
        }
        params
    }
    fn command(
        &self,
        route: &Route,
        upstream: Option<&Upstream>,
        inbound: Inbound,
        work: &Path,
    ) -> Result<Command, String> {
        let outbound = match upstream_of(route, upstream)? {
            None => serde_json::json!({ "type": "direct", "tag": "out" }),
            // An endpoint instead, below.
            Some(u) if u.protocol.is_tailnet() || u.protocol == Protocol::WireGuard => {
                serde_json::Value::Null
            }
            Some(u) if matches!(u.protocol, Protocol::Tsubasa | Protocol::TsubasaStreams) => {
                serde_json::json!({
                    "type":"tsubasa", "tag":"out", "password":u.secret, "address":u.client_address,
                    "streams":u.protocol == Protocol::TsubasaStreams, "fec":true, "pq":true, "obfs":false, "paths":1,
                })
            }
            Some(u) if u.protocol.is_vless() || u.protocol.is_hysteria2() => {
                protocols::outbound(u, false)
            }
            Some(u) if u.protocol == Protocol::AnyTls => anytls_outbound(u, serde_json::json!({})),
            Some(u) if u.protocol == Protocol::Naive => naive_outbound(u, serde_json::json!({})),
            Some(u) if u.protocol.shadowsocks_method().is_some() => shadowsocks_outbound(u),
            Some(u) => {
                let mut snell = serde_json::json!({
                    "type": "snell", "tag": "out",
                    "server": u.addr.ip().to_string(), "server_port": u.addr.port(),
                    "psk": u.secret,
                });
                match u.protocol {
                    Protocol::SnellV5 => snell["version"] = 5.into(),
                    Protocol::SnellV6Default | Protocol::AnyTls | Protocol::Naive => {
                        snell["version"] = 6.into();
                        snell["mode"] = "default".into();
                    }
                    _ => {
                        snell = serde_json::json!({
                            "type": "socks", "tag": "out",
                            "server": u.addr.ip().to_string(), "server_port": u.addr.port(),
                        });
                    }
                }
                snell
            }
        };
        let mut listener = inbound_config(inbound);
        listener["name"] = listener
            .as_object_mut()
            .unwrap()
            .remove("tag")
            .expect("inbound name");
        let mut device = serde_json::json!({});
        if listener["type"] == "tun" {
            listener.as_object_mut().unwrap().remove("type");
            listener["system_dns"] = false.into();
            device["tun"] = listener;
            device["capture"] = serde_json::json!({"system_proxy": false, "tun": true});
        } else {
            device["inbounds"] = serde_json::json!([listener]);
        }
        let mut config = serde_json::json!({"final":"out"});
        if upstream.is_some() {
            // The targets in network namespaces have private addresses, which
            // go direct unless a rule names them.
            config["rules"] = serde_json::json!([{"ip_cidr": ["10.0.0.0/8"], "to": "out"}]);
        }
        match upstream {
            Some(u) if u.protocol.is_tailnet() => {
                config["endpoints"] = serde_json::json!([{
                    "type":"tailscale","name":"out","control_url":format!("https://{}",u.addr.ip()),
                    "tls":{"certificate":u.ca.clone().unwrap_or_default()}
                }]);
                device["endpoints"] = serde_json::json!({"out":{
                    "state_directory":work.join("tailscale"),"auth_key":u.secret,
                    "ephemeral":true,"hostname":node_name("rivulet",work)
                }});
            }
            Some(u) if u.protocol == Protocol::WireGuard => {
                config["endpoints"] = serde_json::json!([{
                    "type":"wireguard","name":"out","mtu":WG_MTU,
                    "peers":[{"address":u.addr.ip().to_string(),"port":u.addr.port(),
                        "public_key":u.public_key.clone().unwrap_or_default(),"allowed_ips":[WG_TUNNEL]}]
                }]);
                device["endpoints"] = serde_json::json!({"out":{
                    "address":[u.client_address.clone().unwrap_or_default()],"private_key":u.secret
                }});
            }
            _ => {
                let mut node = outbound;
                let fields = node.as_object_mut().expect("protocol node");
                fields.remove("tag");
                fields.insert("name".into(), "out".into());
                if let Some(u) = upstream {
                    fields.remove("server_port");
                    fields.insert("server".into(), u.addr.to_string().into());
                }
                config["nodes"] = serde_json::json!([node]);
            }
        }
        write_device(work, &device)?;
        let file = write_config(work, "rivulet.json", &config)?;
        let mut command = clean_command(&self.path);
        self.dirs(&mut command, work);
        command.arg("run").arg("--config").arg(file).args([
            "--log-level",
            LOG_LEVEL,
            "--shutdown-timeout",
            "1",
        ]);
        Ok(command)
    }
    fn ready(&self, work: &Path) -> Result<(), String> {
        let mut command = clean_command(&self.path);
        self.dirs(&mut command, work);
        let out = command
            .args(["--json", "status"])
            .stdout(Stdio::piped())
            .output()
            .map_err(|e| format!("rivulet status: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err("rivulet status failed".into())
        }
    }
}

/// sing-box, the pinned release installed by `rivulet-ruler fetch`.
#[derive(Debug)]
pub struct SingBox {
    pinned: bool,
    tun_stack: Option<String>,
    path: PathBuf,
    program: Program,
}

impl SingBox {
    /// Uses the verified fixture, or `path` if given (then only hashed, not verified).
    pub fn new(root: &Path, path: Option<PathBuf>) -> Result<Self, String> {
        let pinned = path.is_none();
        let path = path.unwrap_or_else(|| fetch::sing_box_path(root));
        let sha256 = if pinned {
            fetch::verify_installed(&path)?
        } else {
            sha256_file(&path).map_err(|e| format!("hash {}: {e}", path.display()))?
        };
        let full = output(path.to_str().unwrap_or_default(), &["version"])
            .ok_or_else(|| format!("{} version failed", path.display()))?;
        let mut lines = full.lines();
        let version = lines
            .next()
            .and_then(|l| l.strip_prefix("sing-box version "))
            .unwrap_or("unknown")
            .to_owned();
        if pinned && version != fetch::SING_BOX_VERSION {
            return Err(format!(
                "installed sing-box reports {version}, pinned is {}; run `rivulet-ruler fetch`",
                fetch::SING_BOX_VERSION
            ));
        }
        let mut build = BTreeMap::new();
        build.insert(
            "source".into(),
            if pinned {
                "official release, SHA-256 verified"
            } else {
                "external binary (--sing-box)"
            }
            .into(),
        );
        for line in lines {
            if let Some((key, value)) = line.trim().split_once(':') {
                build.insert(key.trim().to_lowercase(), value.trim().to_owned());
            }
        }
        let program = Program {
            path: display_path(&path, root),
            version,
            sha256,
            build,
        };
        Ok(Self {
            path,
            program,
            pinned,
            tun_stack: None,
        })
    }

    /// Override only TUN inbounds, never the server or other suites.
    pub fn with_tun_stack(mut self, stack: Option<String>) -> Self {
        self.tun_stack = stack;
        self
    }

    fn stack(&self) -> (&str, &str) {
        if let Some(stack) = &self.tun_stack {
            return (stack, "configured");
        }
        // This revision passes an omitted stack through to sing-tun 1a13df1ac21f,
        // whose NewStack selects Go on both Linux and Darwin. A new release
        // or a custom build must not silently inherit this attribution.
        if self.program.version == "1.15.0-alpha.14"
            && self
                .program
                .build
                .get("revision")
                .is_some_and(|r| r == "126ce6c21ddf10769fe793458d34ae3add575872")
            && self.pinned
        {
            ("go (sing-tun TCP/IP)", "default")
        } else {
            ("binary default (unverified)", "default")
        }
    }

    /// The executable.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Adapter for SingBox {
    fn kind(&self) -> &'static str {
        "sing-box"
    }
    fn program(&self) -> &Program {
        &self.program
    }
    fn supports(&self, route: &Route, link: &Link) -> bool {
        proxy_or_direct(route, link)
    }
    fn params(&self, routes: &[Route]) -> Vec<Param> {
        let mut params = common(
            (LOG_LEVEL, "configured"),
            // Go's net package enables TCP_NODELAY on every TCP connection.
            ("true", "default"),
            ("true", "default"),
            // GOMAXPROCS defaults to the CPUs in the affinity mask.
            ("allowed CPUs", "default"),
        );
        if routes
            .iter()
            .any(|r| r.protocol().is_some_and(Protocol::is_vless))
        {
            params.extend(protocols::vless_params("configured"));
        }
        if routes
            .iter()
            .any(|r| r.protocol().is_some_and(Protocol::is_hysteria2))
        {
            params.push(protocols::hysteria_params("BBR"));
        }
        if routes.iter().any(is_anytls) {
            // uTLS's Chrome fingerprint; plain crypto/tls is the default.
            params.extend(anytls_params(("chrome", "configured")));
        }
        if routes.iter().any(is_shadowsocks) {
            params.extend(shadowsocks_params("default"));
        }
        if routes.iter().any(is_naive) {
            let (stack, source) = self.stack();
            params.extend(tun_params(stack, source));
            let mut naive = param(
                "naive_client",
                "each program's own",
                "cronet (Chromium's network stack, libcronet.so of the same release)",
                "built-in",
            );
            naive.aligned = true;
            params.push(naive);
        }
        if routes.iter().any(is_tailnet) {
            params.extend(tailnet_params((
                "SOCKS5 inbound; tsnet (Tailscale's Go library) and gVisor",
                "built-in",
            )));
        }
        if routes.iter().any(is_wireguard) {
            params.extend(wireguard_params((
                "SOCKS5 inbound; wireguard-go and gVisor",
                "built-in",
            )));
        }
        if routes.iter().any(is_snell) {
            // This sing-box rejects version 5; v4 is the same wire format,
            // which the v5 server accepts.
            let mut version = param("snell_version", "5 / 6", "4 (v5 wire) / 6", "configured");
            version.aligned = true;
            params.push(version);
            // Observed: one server connection per tunnel; there is no option.
            params.push(param("snell_reuse", "on", "off", "built-in"));
        }
        params
    }
    fn command(
        &self,
        route: &Route,
        upstream: Option<&Upstream>,
        inbound: Inbound,
        work: &Path,
    ) -> Result<Command, String> {
        let outbound = match upstream_of(route, upstream)? {
            None => serde_json::json!({ "type": "direct", "tag": "out" }),
            Some(u) if u.protocol.is_tailnet() || u.protocol == Protocol::WireGuard => {
                serde_json::Value::Null
            }
            Some(u) if u.protocol.is_vless() || u.protocol.is_hysteria2() => {
                protocols::outbound(u, true)
            }
            Some(u) if u.protocol == Protocol::AnyTls => anytls_outbound(
                u,
                serde_json::json!({"utls": {"enabled": true, "fingerprint": "chrome"}}),
            ),
            Some(u) if u.protocol == Protocol::Naive => {
                naive_outbound(u, serde_json::json!({"enabled": true}))
            }
            Some(u) if u.protocol.shadowsocks_method().is_some() => shadowsocks_outbound(u),
            Some(u) => {
                let mut snell = serde_json::json!({
                    "type": "snell", "tag": "out",
                    "server": u.addr.ip().to_string(), "server_port": u.addr.port(),
                    "psk": u.secret,
                });
                match u.protocol {
                    Protocol::SnellV5 => snell["version"] = 4.into(),
                    Protocol::SnellV6Default | Protocol::AnyTls | Protocol::Naive => {
                        snell["version"] = 6.into();
                        snell["mode"] = "default".into();
                    }
                    _ => {
                        snell = serde_json::json!({
                            "type": "socks", "tag": "out", "version": "5",
                            "server": u.addr.ip().to_string(), "server_port": u.addr.port(),
                        });
                    }
                }
                snell
            }
        };
        // Only the target's address is routed into the TUN on macOS, and
        // the relay or server is on loopback, which no interface binding
        // may reach.
        let tun = matches!(inbound, Inbound::Tun(..)) && cfg!(target_os = "linux");
        let mut config = serde_json::json!({
            "log": { "level": LOG_LEVEL, "timestamp": false },
            "inbounds": [inbound_config(inbound)],
            "outbounds": [outbound],
            // With a TUN, its own connections must leave through the real
            // interface.
            "route": { "final": "out", "auto_detect_interface": tun }
        });
        if let (Inbound::Tun(..), Some(stack)) = (inbound, &self.tun_stack) {
            config["inbounds"][0]["stack"] = stack.as_str().into();
        }
        let tailnet = upstream.filter(|u| u.protocol.is_tailnet());
        if let Some(u) = tailnet {
            config["outbounds"] = serde_json::json!([]);
            config["endpoints"] = serde_json::json!([{
                "type": "tailscale", "tag": "out",
                "state_directory": work.join("tailscale").to_str().unwrap_or_default(),
                "control_url": format!("https://{}", u.addr.ip()),
                "auth_key": u.secret, "ephemeral": true,
                "hostname": node_name("sing-box", work),
            }]);
            fs::write(work.join("ca.pem"), u.ca.clone().unwrap_or_default())
                .map_err(|e| format!("write the CA: {e}"))?;
        }
        if let Some(u) = upstream.filter(|u| u.protocol == Protocol::WireGuard) {
            config["outbounds"] = serde_json::json!([]);
            config["endpoints"] = wireguard_endpoint(u);
        }
        let file = write_config(work, "sing-box.json", &config)?;
        let mut command = clean_command(&self.path);
        if tailnet.is_some() {
            // Go reads extra trust anchors from here.
            command.env("SSL_CERT_FILE", work.join("ca.pem"));
        }
        command
            .arg("run")
            .arg("-c")
            .arg(file)
            .arg("-D")
            .arg(work)
            .arg("--disable-color");
        Ok(command)
    }
}

/// The ruler's own minimal forwarder, run as a separate process: copying
/// through user space (`minimal`) or, on Linux, splicing in the kernel
/// (`min-splice`).
#[derive(Debug)]
pub struct Minimal {
    path: PathBuf,
    program: Program,
    corrupt_at: Option<u64>,
    splice: bool,
    allow_macos_host: bool,
}

impl Minimal {
    /// The current executable; `corrupt_at` is the test-only corruption hook
    /// (user-space variant only).
    pub fn new(
        root: &Path,
        corrupt_at: Option<u64>,
        splice: bool,
        allow_macos_host: bool,
    ) -> Result<Self, String> {
        if splice && !cfg!(target_os = "linux") {
            return Err("min-splice needs Linux (splice)".into());
        }
        if splice && corrupt_at.is_some() {
            return Err("the corruption hook applies to the user-space minimal only".into());
        }
        let path = std::env::current_exe().map_err(|e| format!("current executable: {e}"))?;
        let mut build = BTreeMap::new();
        build.insert(
            "profile".into(),
            if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            }
            .into(),
        );
        if let Some(offset) = corrupt_at {
            build.insert("test_corruption_at".into(), offset.to_string());
        }
        let program = Program {
            path: display_path(&path, root),
            version: format!("rivulet-ruler {}", env!("CARGO_PKG_VERSION")),
            sha256: sha256_file(&path).map_err(|e| format!("hash ruler: {e}"))?,
            build,
        };
        Ok(Self {
            path,
            program,
            corrupt_at,
            splice,
            allow_macos_host,
        })
    }
}

impl Adapter for Minimal {
    fn kind(&self) -> &'static str {
        if self.splice { "min-splice" } else { "minimal" }
    }
    fn program(&self) -> &Program {
        &self.program
    }
    fn supports(&self, route: &Route, link: &Link) -> bool {
        matches!((route, link), (Route::Direct, Link::Loopback))
    }
    fn params(&self, _routes: &[Route]) -> Vec<Param> {
        let mut params = common(
            // No logger at all; at "error" the others are silent too when nothing fails.
            (LOG_LEVEL, "built-in (no logger)"),
            ("true", "configured"),
            ("true", "configured"),
            ("allowed CPUs", "default"),
        );
        params.push(param(
            "relay_buffer",
            "-",
            if self.splice {
                "splice, 256 KiB pipe per direction"
            } else {
                "64 KiB per direction"
            },
            "built-in",
        ));
        params.last_mut().expect("pushed").aligned = true;
        params
    }
    fn command(
        &self,
        route: &Route,
        _upstream: Option<&Upstream>,
        inbound: Inbound,
        _work: &Path,
    ) -> Result<Command, String> {
        if *route != Route::Direct {
            return Err("the minimal forwarder only forwards directly".into());
        }
        let Inbound::Socks(listen) = inbound else {
            return Err("the minimal forwarder has no TUN inbound".into());
        };
        let mut command = clean_command(&self.path);
        command
            .arg("minimal")
            .arg("--listen")
            .arg(listen.to_string());
        if self.allow_macos_host {
            command.arg("--allow-macos-host");
        }
        if let Some(offset) = self.corrupt_at {
            command.arg("--corrupt-at").arg(offset.to_string());
        }
        if self.splice {
            command.arg("--splice");
        }
        Ok(command)
    }
}

#[test]
fn tun_stack_follows_the_verified_release_or_an_explicit_setting() {
    let mut client = SingBox {
        path: PathBuf::new(),
        program: Program {
            path: String::new(),
            version: fetch::SING_BOX_VERSION.into(),
            sha256: String::new(),
            build: BTreeMap::from([(
                "revision".into(),
                "126ce6c21ddf10769fe793458d34ae3add575872".into(),
            )]),
        },
        pinned: true,
        tun_stack: None,
    };
    assert_eq!(client.stack(), ("go (sing-tun TCP/IP)", "default"));
    client.pinned = false;
    assert_eq!(client.stack().0, "binary default (unverified)");
    let client = client.with_tun_stack(Some("system".into()));
    assert_eq!(client.stack(), ("system", "configured"));
}
