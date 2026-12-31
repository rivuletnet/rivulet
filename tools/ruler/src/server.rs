//! The fixed far end of proxy routes: each protocol's reference server.
//!
//! ```text
//! driver --SOCKS5--> [client under test] ==protocol==> [fixed server] --> target
//! ```
//!
//! One server per proxy route runs for the whole measurement, pinned with the
//! driver; its CPU time and memory are not counted. Its identity is part of
//! the environment fingerprint, so results against different servers are not
//! compared. The SOCKS5 server is the ruler's own minimal forwarder (its
//! `splice` variant on Linux), so the client's SOCKS5 outbound is what the
//! suite measures. A new protocol adds a [`Protocol`] variant, a way to start its
//! server here and its client configuration in each adapter.

use crate::{fetch, pin, profile::Protocol, util::display_path};
use std::{
    fs,
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

/// Pre-shared key of the Snell servers: a placeholder, at least the 12 bytes
/// the v6 server requires.
pub const SNELL_PSK: &str = "rivulet-ruler-placeholder-psk";

/// Password of the Shadowsocks servers: a placeholder 16-byte key in base64
/// for the 2022 method, used as text by the AEAD method.
pub const SHADOWSOCKS_PASSWORD: &str = "cml2dWxldC1ydWxlci1reQ==";

/// Password of the AnyTLS server: a placeholder.
pub const ANYTLS_PASSWORD: &str = "rivulet-ruler-placeholder-password";

/// The TLS server name of the AnyTLS server's test certificate.
pub const ANYTLS_NAME: &str = "ruler.test";

/// How a client reaches a fixed server.
#[derive(Clone, Debug)]
pub struct Upstream {
    /// The protocol and variant the server speaks.
    pub protocol: Protocol,
    /// Listening address on loopback.
    pub addr: SocketAddr,
    /// The credential clients configure (the Snell PSK, the Shadowsocks
    /// password, the AnyTLS password).
    pub secret: String,
    /// The CA that issued the server's certificate, in PEM, for TLS servers.
    pub ca: Option<String>,
    /// The server's public key, for WireGuard (where `secret` is the
    /// client's private key).
    pub public_key: Option<String>,
    /// The client's own address, for WireGuard (its tunnel address).
    pub client_address: Option<String>,
    /// Hysteria2 advertised upload and download bandwidth in Mbit/s.
    pub hy2_bandwidth: Option<u32>,
}

/// A running fixed server; stopped when dropped.
#[derive(Debug)]
pub struct FixedServer {
    /// Where clients connect.
    pub upstream: Upstream,
    _child: LoggedChild,
    _decoy: Option<LoggedChild>,
    _work: tempfile::TempDir,
}

impl FixedServer {
    pub fn pid(&self) -> u32 {
        self._child.0.id()
    }

    /// A server started elsewhere (the TUN suite's Naive server).
    pub fn adopt(upstream: Upstream, child: Child, work: tempfile::TempDir) -> Self {
        Self::with_child(upstream, work, LoggedChild(child), None)
    }

    pub fn with_child(
        upstream: Upstream,
        work: tempfile::TempDir,
        child: LoggedChild,
        decoy: Option<LoggedChild>,
    ) -> Self {
        Self {
            upstream,
            _child: child,
            _decoy: decoy,
            _work: work,
        }
    }
}

#[derive(Debug)]
pub struct LoggedChild(pub Child);

impl LoggedChild {
    pub fn spawn(mut command: Command, cpus: &[usize], log: &Path) -> Result<Self, String> {
        let file = fs::File::create(log).map_err(|e| format!("open {}: {e}", log.display()))?;
        command
            .stdout(file.try_clone().map_err(|e| format!("clone log: {e}"))?)
            .stderr(file);
        pin::spawn(&mut command, cpus)
            .map(Self)
            .map_err(|e| format!("start {}: {e}", command.get_program().display()))
    }
}

impl Drop for LoggedChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn snell_version(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::SnellV5 => "v5.0.1",
        Protocol::SnellV6Default => "v6.0.0",
        _ => unreachable!("not a Snell route"),
    }
}

/// Waits until `addr` accepts connections, failing if `child` exits first.
pub(crate) fn wait_listening(
    child: &mut Child,
    addr: SocketAddr,
    what: &str,
    log: &Path,
) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_err() {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!(
                "{what} exited during start-up: {status} (log: {})",
                log.display()
            ));
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            return Err(format!("{what} did not start listening"));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// The SOCKS5 route's server: this executable's minimal forwarder.
fn start_minimal(
    path: &Path,
    addr: SocketAddr,
    cpus: &[usize],
    log: &Path,
    work: tempfile::TempDir,
    redirect: Option<std::net::IpAddr>,
) -> Result<FixedServer, String> {
    let log_file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .map_err(|e| format!("open {}: {e}", log.display()))?;
    let mut command = Command::new(path);
    command
        .env_clear()
        .arg("minimal")
        .arg("--listen")
        .arg(addr.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(log_file));
    if cfg!(target_os = "linux") {
        command.arg("--splice");
    }
    if let Some(ip) = redirect {
        command.arg("--redirect").arg(ip.to_string());
    }
    let mut child = pin::spawn(&mut command, cpus).map_err(|e| format!("start minimal: {e}"))?;
    wait_listening(&mut child, addr, "the minimal forwarder", log)?;
    Ok(FixedServer {
        upstream: Upstream {
            protocol: Protocol::Socks5,
            addr,
            secret: String::new(),
            ca: None,
            public_key: None,
            client_address: None,
            hy2_bandwidth: None,
        },
        _child: LoggedChild(child),
        _decoy: None,
        _work: work,
    })
}

/// The server executable of `protocol` and its verified SHA-256.
pub fn program(root: &Path, protocol: Protocol) -> Result<(PathBuf, String), String> {
    if matches!(protocol, Protocol::Tsubasa | Protocol::TsubasaStreams) {
        let path = root.join(fetch::FIXTURES).join("tsubasa-tun");
        let sha256 = fetch::verify_installed(&path)?;
        return Ok((path, sha256));
    }
    if protocol.is_vless() || protocol.is_hysteria2() {
        let path = if protocol.is_vless() {
            fetch::xray_path(root)
        } else {
            fetch::hysteria_path(root)
        };
        let sha256 = fetch::verify_installed(&path)?;
        return Ok((path, sha256));
    }
    if matches!(protocol, Protocol::AnyTls | Protocol::Naive) {
        // sing-box's anytls or naive inbound; the same pinned release as
        // the client.
        let path = fetch::sing_box_path(root);
        let sha256 = fetch::verify_installed(&path)?;
        return Ok((path, sha256));
    }
    if protocol == Protocol::Socks5 {
        let path = std::env::current_exe().map_err(|e| format!("current executable: {e}"))?;
        let sha256 =
            crate::util::sha256_file(&path).map_err(|e| format!("hash {}: {e}", path.display()))?;
        return Ok((path, sha256));
    }
    if protocol.shadowsocks_method().is_some() {
        let path = fetch::ssserver_path(root);
        let sha256 = fetch::verify_installed(&path)?;
        return Ok((path, sha256));
    }
    if !cfg!(target_os = "linux") {
        return Err(format!(
            "the {} route needs the official snell-server, which runs on Linux only",
            protocol.name()
        ));
    }
    let path = fetch::snell_server_path(root, snell_version(protocol));
    let sha256 = fetch::verify_installed(&path)?;
    Ok((path, sha256))
}

pub(crate) fn free_port(ip: Ipv4Addr) -> Result<SocketAddr, String> {
    let listener = TcpListener::bind((ip, 0)).map_err(|e| format!("free port: {e}"))?;
    listener.local_addr().map_err(|e| format!("free port: {e}"))
}

/// Starts the server of `protocol` on `ip`, pinned to `cpus`, logging to
/// `log`. `redirect` makes the SOCKS5 server connect to that address instead
/// of the requested one (see [`crate::minimal::run`]).
pub fn start(
    root: &Path,
    protocol: Protocol,
    cpus: &[usize],
    log: &Path,
    redirect: Option<std::net::IpAddr>,
    ip: Ipv4Addr,
) -> Result<FixedServer, String> {
    let (path, _) = program(root, protocol)?;
    let work = tempfile::Builder::new()
        .prefix(&crate::guard::temp_prefix())
        .tempdir()
        .map_err(|e| format!("temporary directory: {e}"))?;
    if matches!(protocol, Protocol::Tsubasa | Protocol::TsubasaStreams) {
        return crate::tsubasa::start(&path, protocol, cpus, log, work, ip);
    }
    if protocol == Protocol::Naive {
        return Err("the Naive server runs in the TUN suite's namespace".into());
    }
    if protocol.is_vless() || protocol.is_hysteria2() {
        return crate::protocols::start(&path, protocol, cpus, log, work, ip);
    }
    let addr = free_port(ip)?;
    if protocol == Protocol::AnyTls {
        return start_anytls(root, &path, work, addr, cpus, log);
    }
    if protocol == Protocol::Socks5 {
        return start_minimal(&path, addr, cpus, log, work, redirect);
    }
    if let Some(method) = protocol.shadowsocks_method() {
        return start_ssserver(&path, protocol, method, addr, cpus, log, work, root);
    }
    let mut config = format!("[snell-server]\nlisten = {addr}\npsk = {SNELL_PSK}\n");
    match protocol {
        Protocol::SnellV5 => config.push_str("ipv6 = false\n"),
        Protocol::SnellV6Default => config.push_str("mode = default\n"),
        _ => unreachable!("started above"),
    }
    let file = work.path().join("snell-server.conf");
    fs::write(&file, config).map_err(|e| format!("write {}: {e}", file.display()))?;
    let log_file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .map_err(|e| format!("open {}: {e}", log.display()))?;
    let mut command = Command::new(&path);
    command
        .env_clear()
        .arg("-c")
        .arg(&file)
        .args(["-l", "error"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(log_file));
    let mut child = pin::spawn(&mut command, cpus)
        .map_err(|e| format!("start {}: {e}", display_path(&path, root)))?;
    let what = format!("snell-server {}", snell_version(protocol));
    wait_listening(&mut child, addr, &what, log)?;
    Ok(FixedServer {
        upstream: Upstream {
            protocol,
            addr,
            secret: SNELL_PSK.into(),
            ca: None,
            public_key: None,
            client_address: None,
            hy2_bandwidth: None,
        },
        _child: LoggedChild(child),
        _decoy: None,
        _work: work,
    })
}

fn openssl(dir: &Path, args: &[&str]) -> Result<(), String> {
    let output = Command::new("openssl")
        .current_dir(dir)
        .args(args)
        .output()
        .map_err(|e| format!("run openssl: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "openssl {}: {}",
            args[0],
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(())
}

/// A test CA (`ca.pem`) and a P-256 certificate for [`ANYTLS_NAME`] (the
/// AnyTLS and Naive servers' name)
/// (`leaf.pem`, `leaf.key`) in `dir`.
pub(crate) fn test_certificate(dir: &Path) -> Result<String, String> {
    test_certificate_for(dir, &format!("DNS:{ANYTLS_NAME}"))
}

/// [`test_certificate`] for another subject alternative name (`san`, such
/// as `IP:10.248.0.4`).
pub(crate) fn test_certificate_for(dir: &Path, san: &str) -> Result<String, String> {
    openssl(
        dir,
        &[
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:P-256",
            // LibreSSL (macOS's openssl) writes explicit parameters
            // otherwise, which Go rejects.
            "-pkeyopt",
            "ec_param_enc:named_curve",
            "-nodes",
            "-sha256",
            "-days",
            "2",
            "-subj",
            "/CN=Rivulet ruler CA",
            "-addext",
            "basicConstraints=critical,CA:TRUE",
            "-addext",
            "keyUsage=critical,keyCertSign",
            "-keyout",
            "ca.key",
            "-out",
            "ca.pem",
        ],
    )?;
    openssl(
        dir,
        &[
            "req",
            "-new",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:P-256",
            // LibreSSL (macOS's openssl) writes explicit parameters
            // otherwise, which Go rejects.
            "-pkeyopt",
            "ec_param_enc:named_curve",
            "-nodes",
            "-subj",
            "/CN=ruler.test",
            "-keyout",
            "leaf.key",
            "-out",
            "leaf.csr",
        ],
    )?;
    fs::write(
        dir.join("leaf.ext"),
        format!(
            "basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth\nsubjectAltName={san}\n"
        ),
    )
    .map_err(|e| format!("write leaf.ext: {e}"))?;
    openssl(
        dir,
        &[
            "x509",
            "-req",
            "-in",
            "leaf.csr",
            "-CA",
            "ca.pem",
            "-CAkey",
            "ca.key",
            "-CAcreateserial",
            "-days",
            "2",
            "-sha256",
            "-extfile",
            "leaf.ext",
            "-out",
            "leaf.pem",
        ],
    )?;
    fs::read_to_string(dir.join("ca.pem")).map_err(|e| format!("read ca.pem: {e}"))
}

/// sing-box's anytls inbound with a fresh test certificate and the default
/// padding scheme.
fn start_anytls(
    root: &Path,
    path: &Path,
    work: tempfile::TempDir,
    addr: SocketAddr,
    cpus: &[usize],
    log: &Path,
) -> Result<FixedServer, String> {
    let ca = test_certificate(work.path())?;
    let config = serde_json::json!({
        "log": { "level": "error", "timestamp": false },
        "inbounds": [{
            "type": "anytls", "tag": "anytls-in",
            "listen": addr.ip().to_string(), "listen_port": addr.port(),
            "users": [{ "name": "ruler", "password": ANYTLS_PASSWORD }],
            "tls": {
                "enabled": true, "server_name": ANYTLS_NAME,
                "certificate_path": work.path().join("leaf.pem"),
                "key_path": work.path().join("leaf.key"),
            }
        }],
        "outbounds": [{ "type": "direct", "tag": "direct" }]
    });
    let file = work.path().join("sing-box-server.json");
    fs::write(&file, serde_json::to_vec_pretty(&config).expect("JSON"))
        .map_err(|e| format!("write {}: {e}", file.display()))?;
    let log_file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .map_err(|e| format!("open {}: {e}", log.display()))?;
    let mut command = Command::new(path);
    command
        .env_clear()
        .arg("run")
        .arg("-c")
        .arg(&file)
        .arg("-D")
        .arg(work.path())
        .arg("--disable-color")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(log_file));
    let mut child = pin::spawn(&mut command, cpus)
        .map_err(|e| format!("start {}: {e}", display_path(path, root)))?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_err() {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!(
                "the sing-box anytls server exited during start-up: {status} (log: {})",
                log.display()
            ));
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            return Err("the sing-box anytls server did not start listening".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(FixedServer {
        upstream: Upstream {
            protocol: Protocol::AnyTls,
            addr,
            secret: ANYTLS_PASSWORD.into(),
            ca: Some(ca),
            public_key: None,
            client_address: None,
            hy2_bandwidth: None,
        },
        _child: LoggedChild(child),
        _decoy: None,
        _work: work,
    })
}

/// shadowsocks-rust's ssserver with `method`, with TCP and UDP enabled.
#[allow(clippy::too_many_arguments)]
fn start_ssserver(
    path: &Path,
    protocol: Protocol,
    method: &str,
    addr: SocketAddr,
    cpus: &[usize],
    log: &Path,
    work: tempfile::TempDir,
    root: &Path,
) -> Result<FixedServer, String> {
    let config = serde_json::json!({
        "server": addr.ip().to_string(), "server_port": addr.port(),
        "method": method, "password": SHADOWSOCKS_PASSWORD,
        "mode": "tcp_and_udp",
    });
    let file = work.path().join("ssserver.json");
    fs::write(&file, serde_json::to_vec_pretty(&config).expect("JSON"))
        .map_err(|e| format!("write {}: {e}", file.display()))?;
    let log_file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .map_err(|e| format!("open {}: {e}", log.display()))?;
    let mut command = Command::new(path);
    command
        .env_clear()
        .arg("-c")
        .arg(&file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(log_file));
    let mut child = pin::spawn(&mut command, cpus)
        .map_err(|e| format!("start {}: {e}", display_path(path, root)))?;
    wait_listening(&mut child, addr, &format!("ssserver ({method})"), log)?;
    Ok(FixedServer {
        upstream: Upstream {
            protocol,
            addr,
            secret: SHADOWSOCKS_PASSWORD.into(),
            ca: None,
            public_key: None,
            client_address: None,
            hy2_bandwidth: None,
        },
        _child: LoggedChild(child),
        _decoy: None,
        _work: work,
    })
}

/// The macOS TUN suite's Naive server: sing-box's naive inbound on a free
/// loopback port, with a test certificate (the CA in PEM is returned), that
/// sends every connection to the loopback target on the requested port
/// whatever address it names (the TUN suite's stand-in addresses).
#[cfg(target_os = "macos")]
pub fn start_naive_redirected(
    path: &Path,
    work: &Path,
    log: &Path,
) -> Result<(Child, String, SocketAddr), String> {
    use crate::adapter::{NAIVE_PASSWORD, NAIVE_USER};
    let ca = test_certificate(work)?;
    let addr = free_port(Ipv4Addr::LOCALHOST)?;
    let config = serde_json::json!({
        "log": { "level": "error", "timestamp": false },
        "inbounds": [{
            "type": "naive", "tag": "naive-in",
            "listen": addr.ip().to_string(), "listen_port": addr.port(),
            "users": [{ "username": NAIVE_USER, "password": NAIVE_PASSWORD }],
            "tls": {
                "enabled": true, "server_name": ANYTLS_NAME,
                "certificate_path": work.join("leaf.pem"),
                "key_path": work.join("leaf.key"),
            }
        }],
        "outbounds": [{ "type": "direct", "tag": "direct" }],
        "route": {
            "rules": [{
                "inbound": ["naive-in"], "action": "route", "outbound": "direct",
                "override_address": Ipv4Addr::LOCALHOST.to_string(),
            }],
            "final": "direct"
        }
    });
    let file = work.join("naive-server.json");
    fs::write(&file, serde_json::to_vec_pretty(&config).expect("JSON"))
        .map_err(|e| format!("write {}: {e}", file.display()))?;
    let log_file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .map_err(|e| format!("open {}: {e}", log.display()))?;
    let mut command = Command::new(path);
    command
        .env_clear()
        .arg("run")
        .arg("-c")
        .arg(&file)
        .arg("-D")
        .arg(work)
        .arg("--disable-color")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(log_file));
    let mut child = command
        .spawn()
        .map_err(|e| format!("start the Naive server: {e}"))?;
    wait_listening(&mut child, addr, "the sing-box naive server", log)?;
    Ok((child, ca, addr))
}
