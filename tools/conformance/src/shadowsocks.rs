//! `shadowsocks`: our Shadowsocks outbound against shadowsocks-rust's
//! `ssserver` and sing-box's shadowsocks inbound on loopback, for every
//! method, single-user and (2022 AES) multi-user: tunnels, bulk transfer,
//! half-close, a target that speaks first, UDP and a wrong password. The
//! same checks run with sing-box's multiplexing (`multiplex`, smux, yamux
//! and h2mux, with and without padding) against its inbound.
use crate::{
    Result,
    fetch::{FIXTURES, ssserver, v2ray_plugin_binary},
    h2::trust,
    snell::{
        NoResolver, RecvHalf, Report, SendHalf, close, echo, expect_eof, flow, greeter, limited,
        pattern, recv_exact, refused, send_all, udp_echo,
    },
};
use rivulet_core::{
    addr::Target,
    buf::BufPool,
    cancel::CancellationToken,
    component::{BuildContext, Dialer, OutboundFactory, Resolver, SettingsFactory},
    datagram::Datagram,
    flow::Network,
    stream::Duplex,
    tag::Tag,
};
use rivulet_proto_shadowsocks::{Method, ShadowsocksFactory};
use rivulet_transport::{DialOptions, SystemDialer};
use serde_json::json;
use std::{
    fs,
    future::poll_fn,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    time::{Instant, sleep, timeout},
};

/// A server implementation under test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Implementation {
    /// shadowsocks-rust's `ssserver`.
    SsRust,
    /// sing-box's shadowsocks inbound.
    SingBox,
}

impl Implementation {
    fn name(self) -> &'static str {
        match self {
            Self::SsRust => "ssserver",
            Self::SingBox => "sing-box",
        }
    }
    fn executable(self) -> PathBuf {
        match self {
            Self::SsRust => ssserver(),
            Self::SingBox => Path::new(FIXTURES).join("sing-box"),
        }
    }
}

/// Placeholder keys (loopback only).
const KEYS_16: [&str; 2] = ["UmL2nYrA0bQwGAbNF0YPVg==", "5yJQWlZdI8i8u9hBhrbZ6w=="];
const KEYS_32: [&str; 2] = [
    "8yC1Un3Q2A1gYzVfm7f1pYxVJ2v8kR0n3tZbQ6eL4wI=",
    "Lq4nFhJx0c3W9a1T7yBvE5mZkP2dR8sU6gHjN0oXiQc=",
];

/// One server configuration.
#[derive(Debug, Clone, Copy)]
struct Case {
    server: Implementation,
    method: Method,
    multi_user: bool,
    /// sing-box's multiplexing: the protocol and whether to pad.
    multiplex: Option<(&'static str, bool)>,
    /// simple-obfs's mode (`http`, `tls`), with obfs-server in front of
    /// ssserver.
    obfs: Option<&'static str>,
    /// v2ray-plugin's server in front of the server: with TLS or not, and
    /// with its Mux.Cool (the default) or `mux=0`.
    v2ray: Option<(bool, bool)>,
}

/// The v2ray-plugin cases' WebSocket path and host (the test
/// certificate's name).
const V2RAY_PATH: &str = "/v2";
const V2RAY_HOST: &str = "naive.test";

/// simple-obfs's obfs-server, built by `scripts/build-obfs-server.sh`.
fn obfs_server() -> PathBuf {
    Path::new(FIXTURES).join("obfs-server")
}

impl Case {
    fn name(&self) -> String {
        let users = if self.multi_user { " (multi-user)" } else { "" };
        let mux = match self.multiplex {
            Some((protocol, true)) => format!(", {protocol} with padding"),
            Some((protocol, false)) => format!(", {protocol}"),
            None => String::new(),
        };
        let obfs = self
            .obfs
            .map(|m| format!(" + obfs-{m}"))
            .unwrap_or_default();
        let v2ray = match self.v2ray {
            Some((tls, mux)) => format!(
                " + v2ray-plugin{}{}",
                if tls { ", tls" } else { "" },
                if mux { "" } else { ", mux=0" }
            ),
            None => String::new(),
        };
        format!(
            "{} {}{users}{mux}{obfs}{v2ray}",
            self.server.name(),
            self.method
        )
    }

    /// Our outbound to `server` with `password`, with the case's
    /// multiplexing or plugin.
    fn outbound(&self, server: SocketAddr, password: &str, dir: &Path) -> Result<Ours> {
        self.outbound_with(server, password, dir, json!({}))
    }

    /// [`Case::outbound`] with `extra` settings merged in.
    fn outbound_with(
        &self,
        server: SocketAddr,
        password: &str,
        dir: &Path,
        mut extra: serde_json::Value,
    ) -> Result<Ours> {
        if let Some((protocol, padding)) = self.multiplex {
            extra["multiplex"] = json!({"enabled": true, "protocol": protocol, "padding": padding});
        }
        if let Some(mode) = self.obfs {
            extra["plugin"] = json!("obfs-local");
            extra["plugin_opts"] = json!(format!("obfs={mode};obfs-host=www.example.com"));
        }
        if let Some((tls, mux)) = self.v2ray {
            let mut opts = format!("path={V2RAY_PATH};host={V2RAY_HOST}");
            if !mux {
                opts.push_str(";mux=0");
            }
            if tls {
                opts.push_str(&format!(";tls;cert={}", dir.join("ca.pem").display()));
            }
            extra["plugin"] = json!("v2ray-plugin");
            extra["plugin_opts"] = json!(opts);
        }
        outbound_with(self.method, server, password, extra)
    }

    /// Whether UDP reaches the server: a v2ray-plugin server in front of
    /// sing-box listens on its own port, which takes TCP only.
    fn udp(&self) -> bool {
        !(self.server == Implementation::SingBox && self.v2ray.is_some())
    }

    /// v2ray-plugin's server options.
    fn v2ray_server_opts(&self, dir: &Path) -> Option<String> {
        let (tls, mux) = self.v2ray?;
        let mut opts = format!("server;path={V2RAY_PATH};host={V2RAY_HOST}");
        if !mux {
            opts.push_str(";mux=0");
        }
        if tls {
            opts.push_str(&format!(
                ";tls;cert={};key={}",
                dir.join("leaf.pem").display(),
                dir.join("leaf.key").display()
            ));
        }
        Some(opts)
    }

    /// The server's password, the user's password (multi-user) and what
    /// the client configures.
    fn passwords(&self) -> (String, Option<String>, String) {
        if !self.method.is_2022() {
            let p = "placeholder-password".to_owned();
            return (p.clone(), None, p);
        }
        let keys = if self.method.key_len() == 16 {
            KEYS_16
        } else {
            KEYS_32
        };
        if self.multi_user {
            let (server, user) = (keys[0].to_owned(), keys[1].to_owned());
            let client = format!("{server}:{user}");
            (server, Some(user), client)
        } else {
            (keys[0].to_owned(), None, keys[0].to_owned())
        }
    }

    fn wrong_password(&self) -> String {
        match (self.method.is_2022(), self.method.key_len()) {
            (false, _) => "placeholder-wrong".to_owned(),
            (true, 16) => KEYS_16[1].to_owned(),
            (true, _) => KEYS_32[1].to_owned(),
        }
    }
}

/// The filter that selects the multiplexed cases.
const MUX: &str = "sing-box-mux";

fn cases(filter: &[String]) -> Vec<Case> {
    let wanted = |name: &str| filter.is_empty() || filter.iter().any(|f| f == name);
    let mut out = Vec::new();
    for server in [Implementation::SsRust, Implementation::SingBox] {
        if !wanted(server.name()) {
            continue;
        }
        for method in Method::ALL {
            out.push(Case {
                server,
                method,
                multi_user: false,
                multiplex: None,
                obfs: None,
                v2ray: None,
            });
            if method.has_identities() {
                out.push(Case {
                    server,
                    method,
                    multi_user: true,
                    multiplex: None,
                    obfs: None,
                    v2ray: None,
                });
            }
        }
    }
    if wanted(MUX) {
        // Multiplexing sits above the method, so one 2022 and one AEAD
        // method cover it.
        for method in [Method::Blake3Aes128Gcm, Method::Aes128Gcm] {
            for protocol in ["smux", "yamux", "h2mux"] {
                for padding in [false, true] {
                    out.push(Case {
                        server: Implementation::SingBox,
                        method,
                        multi_user: false,
                        multiplex: Some((protocol, padding)),
                        obfs: None,
                        v2ray: None,
                    });
                }
            }
        }
    }
    let obfs = wanted("obfs");
    if obfs && obfs_server().is_file() {
        for mode in ["http", "tls"] {
            for method in [Method::Blake3Aes128Gcm, Method::Aes128Gcm] {
                out.push(Case {
                    server: Implementation::SsRust,
                    method,
                    multi_user: false,
                    multiplex: None,
                    obfs: Some(mode),
                    v2ray: None,
                });
            }
        }
    } else if obfs {
        println!(
            "Skipped simple-obfs: no {} (build it with tools/conformance/scripts/build-obfs-server.sh)",
            obfs_server().display()
        );
    }
    let v2ray = wanted("v2ray");
    if v2ray && v2ray_plugin_binary().is_file() {
        for server in [Implementation::SsRust, Implementation::SingBox] {
            for tls in [false, true] {
                for method in [Method::Blake3Aes128Gcm, Method::Aes128Gcm] {
                    out.push(Case {
                        server,
                        method,
                        multi_user: false,
                        multiplex: None,
                        obfs: None,
                        v2ray: Some((tls, true)),
                    });
                }
            }
        }
        // Both ends with `mux=0`: a plain stream in the WebSocket.
        for tls in [false, true] {
            out.push(Case {
                server: Implementation::SsRust,
                method: Method::Aes128Gcm,
                multi_user: false,
                multiplex: None,
                obfs: None,
                v2ray: Some((tls, false)),
            });
        }
    } else if v2ray {
        println!("Skipped v2ray-plugin: run fetch first");
    }
    out
}

/// A server process on a loopback port (TCP and UDP).
struct Server {
    addr: SocketAddr,
    log: PathBuf,
    _child: Child,
    /// A v2ray-plugin server run on its own in front of sing-box.
    _plugin: Option<Child>,
}

impl Server {
    async fn start(case: &Case, dir: &Path) -> Result<Self> {
        let port = TcpListener::bind("127.0.0.1:0").await?.local_addr()?.port();
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let (password, user, _) = case.passwords();
        if matches!(case.v2ray, Some((true, _))) {
            trust::server(dir)?;
        }
        let v2ray_opts = case.v2ray_server_opts(dir);
        // sing-box has no plugins: v2ray-plugin listens on `port` and
        // forwards to sing-box on another one.
        let inner = match (case.server, &v2ray_opts) {
            (Implementation::SingBox, Some(_)) => {
                TcpListener::bind("127.0.0.1:0").await?.local_addr()?.port()
            }
            _ => port,
        };
        let config = match case.server {
            Implementation::SsRust => {
                let mut server = json!({
                    "server": "127.0.0.1", "server_port": port,
                    "method": case.method.name(), "password": password,
                    "mode": "tcp_and_udp",
                });
                if let Some(user) = user {
                    server["users"] = json!([{"name": "user", "password": user}]);
                }
                if let Some(mode) = case.obfs {
                    server["plugin"] = json!(fs::canonicalize(obfs_server())?);
                    server["plugin_opts"] = json!(format!("obfs={mode}"));
                }
                if let Some(opts) = &v2ray_opts {
                    server["plugin"] = json!(fs::canonicalize(v2ray_plugin_binary())?);
                    server["plugin_opts"] = json!(opts);
                }
                json!({"servers": [server]})
            }
            Implementation::SingBox => {
                let mut inbound = json!({
                    "type": "shadowsocks", "tag": "ss-in",
                    "listen": "127.0.0.1", "listen_port": inner,
                    "method": case.method.name(), "password": password,
                });
                if let Some(user) = user {
                    inbound["users"] = json!([{"name": "user", "password": user}]);
                }
                if let Some((_, padding)) = case.multiplex {
                    inbound["multiplex"] = json!({"enabled": true, "padding": padding});
                }
                json!({
                    "log": {"level": "warn"},
                    "inbounds": [inbound],
                    "outbounds": [{"type": "direct", "tag": "direct"}],
                })
            }
        };
        let file = dir.join(format!("server-{port}.json"));
        fs::write(&file, serde_json::to_vec_pretty(&config)?)?;
        let log = dir.join(format!("server-{port}.log"));
        let mut command = Command::new(fs::canonicalize(case.server.executable())?);
        match case.server {
            Implementation::SsRust => command.arg("-c").arg(&file),
            Implementation::SingBox => command.arg("run").arg("-c").arg(&file),
        };
        let mut child = command
            .stdin(Stdio::null())
            .stdout(fs::File::create(&log)?)
            .stderr(fs::File::options().append(true).open(&log)?)
            .kill_on_drop(true)
            .spawn()?;
        let plugin = match (case.server, &v2ray_opts) {
            (Implementation::SingBox, Some(opts)) => Some(
                Command::new(fs::canonicalize(v2ray_plugin_binary())?)
                    .env("SS_REMOTE_HOST", "127.0.0.1")
                    .env("SS_REMOTE_PORT", port.to_string())
                    .env("SS_LOCAL_HOST", "127.0.0.1")
                    .env("SS_LOCAL_PORT", inner.to_string())
                    .env("SS_PLUGIN_OPTIONS", opts)
                    .stdin(Stdio::null())
                    .stdout(fs::File::options().append(true).open(&log)?)
                    .stderr(fs::File::options().append(true).open(&log)?)
                    .kill_on_drop(true)
                    .spawn()?,
            ),
            _ => None,
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        let inner_addr = SocketAddr::from(([127, 0, 0, 1], inner));
        while TcpStream::connect(addr).await.is_err()
            || TcpStream::connect(inner_addr).await.is_err()
        {
            if let Some(status) = child.try_wait()? {
                return Err(format!(
                    "{} exited: {status}; log: {}",
                    case.server.name(),
                    fs::read_to_string(&log).unwrap_or_default()
                )
                .into());
            }
            if Instant::now() > deadline {
                return Err(format!("{} did not start listening", case.server.name()).into());
            }
            sleep(Duration::from_millis(20)).await;
        }
        Ok(Self {
            addr,
            log,
            _child: child,
            _plugin: plugin,
        })
    }
}

struct Ours {
    dialer: Arc<dyn Dialer>,
    pool: BufPool,
    cancel: CancellationToken,
}

impl Drop for Ours {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// Our outbound with `extra` settings (UDP over TCP, a plugin) merged in.
fn outbound_with(
    method: Method,
    server: SocketAddr,
    password: &str,
    extra: serde_json::Value,
) -> Result<Ours> {
    let factory = ShadowsocksFactory;
    let mut settings = json!({
        "server": server.ip().to_string(), "server_port": server.port(),
        "method": method.name(), "password": password,
    });
    if let (Some(base), Some(extra)) = (settings.as_object_mut(), extra.as_object()) {
        base.extend(extra.clone());
    }
    let settings = factory
        .validate(&settings)
        .map_err(|e| format!("invalid settings: {e:?}"))?;
    let pool = BufPool::new(256 << 20);
    let cancel = CancellationToken::new();
    let resolver: Arc<dyn Resolver> = Arc::new(NoResolver);
    let lower = Arc::new(SystemDialer::new(
        resolver.clone(),
        pool.clone(),
        cancel.clone(),
        DialOptions::default(),
    ));
    let ctx = BuildContext::new(lower, resolver, pool.clone(), cancel.clone())
        .with_tag(Tag::new("shadowsocks")?);
    let dialer = factory.build(&settings, ctx).map_err(|e| e.to_string())?;
    Ok(Ours {
        dialer,
        pool,
        cancel,
    })
}

async fn open(ours: &Ours, target: SocketAddr) -> Result<(RecvHalf, SendHalf)> {
    let Duplex { recv, send } = ours
        .dialer
        .connect(&flow(Network::Tcp), &Target::Socket(target))
        .await?;
    Ok((recv, send))
}

async fn echo_once(ours: &Ours, target: SocketAddr, data: &[u8]) -> Result<()> {
    let (mut recv, mut send) = open(ours, target).await?;
    let (sent, got) = tokio::join!(
        send_all(&mut send, &ours.pool, data),
        recv_exact(&mut recv, data.len())
    );
    sent?;
    if got? != data {
        return Err("echoed bytes differ".into());
    }
    close(&mut send).await?;
    expect_eof(&mut recv).await
}

const BULK: usize = 64 << 20;

async fn exercise(case: &Case, report: &mut Report) -> Result<()> {
    let dir = tempfile::Builder::new().prefix("shadowsocks-").tempdir()?;
    let server = Server::start(case, dir.path()).await?;
    let echo = echo().await?;
    let (_, _, password) = case.passwords();
    let ours = case.outbound(server.addr, &password, dir.path())?;

    report.check(
        "tunnel",
        limited(async {
            echo_once(&ours, echo, &pattern(1, 1024)).await?;
            Ok("1 KiB echoed, clean end".into())
        })
        .await,
    );

    report.check(
        "bulk",
        limited(async {
            let start = Instant::now();
            echo_once(&ours, echo, &pattern(2, BULK)).await?;
            Ok(format!(
                "{} MiB each way in {:.2} s",
                BULK >> 20,
                start.elapsed().as_secs_f64()
            ))
        })
        .await,
    );

    // smux streams have no half-close: our end of one direction ends both at
    // the server.
    let half_close = limited(async {
        let (mut recv, mut send) = open(&ours, echo).await?;
        let data = pattern(3, 300_000);
        send_all(&mut send, &ours.pool, &data).await?;
        close(&mut send).await?;
        if recv_exact(&mut recv, data.len()).await? != data {
            return Err("echo after our end differs".into());
        }
        expect_eof(&mut recv).await?;
        let target = greeter(b"bye", Duration::ZERO).await?;
        let (mut recv, mut send) = open(&ours, target).await?;
        if recv_exact(&mut recv, 3).await? != b"bye" {
            return Err("wrong greeting".into());
        }
        send_all(&mut send, &ours.pool, b"still open").await?;
        if recv_exact(&mut recv, 10).await? != b"still open" {
            return Err("no echo after the greeting".into());
        }
        close(&mut send).await?;
        expect_eof(&mut recv).await?;
        Ok("both directions end independently".into())
    })
    .await;
    if matches!(case.multiplex, Some(("smux", _))) || case.obfs.is_some() || case.v2ray.is_some() {
        // smux streams and WebSocket have no half-close, and obfs-server
        // ends the whole connection on the client's FIN.
        report.note("half-close", half_close);
    } else {
        report.check("half-close", half_close);
    }

    report.check(
        "server speaks first",
        limited(async {
            let target = greeter(b"220 ready", Duration::ZERO).await?;
            let (mut recv, mut send) = open(&ours, target).await?;
            let start = Instant::now();
            if recv_exact(&mut recv, 9).await? != b"220 ready" {
                return Err("wrong greeting".into());
            }
            let waited = start.elapsed();
            close(&mut send).await?;
            expect_eof(&mut recv).await?;
            Ok(format!(
                "greeting after {} ms without writing",
                waited.as_millis()
            ))
        })
        .await,
    );

    report.note(
        "target refused",
        limited(async {
            let (mut recv, mut send) = open(&ours, refused().await?).await?;
            send_all(&mut send, &ours.pool, b"x").await?;
            let got = timeout(
                Duration::from_secs(10),
                poll_fn(|cx| recv.as_mut().poll_recv(cx)),
            )
            .await;
            Ok(match got {
                Ok(Ok(None)) => "EOF".to_owned(),
                Ok(Ok(Some(_))) => "data (unexpected)".to_owned(),
                Ok(Err(e)) => format!("error: {e}"),
                Err(_) => "no answer within 10 s".to_owned(),
            })
        })
        .await,
    );

    if case.udp() {
        report.check("udp", limited(udp_round_trip(&ours)).await);
    } else {
        report.note("udp", Ok("not reachable: the plugin takes TCP only".into()));
    }
    if case.server == Implementation::SingBox && case.multiplex.is_none() {
        for version in [2, 1] {
            report.check(
                &format!("udp over tcp v{version}"),
                limited(async {
                    let uot = case.outbound_with(
                        server.addr,
                        &password,
                        dir.path(),
                        json!({"udp_over_tcp": {"enabled": true, "version": version}}),
                    )?;
                    udp_round_trip(&uot).await
                })
                .await,
            );
        }
    }

    if case.udp() {
        report.note(
            "empty datagram",
            limited(async {
                let target = Target::Socket(udp_echo().await?);
                let mut session = ours.dialer.open_datagrams(&flow(Network::Udp)).await?;
                for len in [0, 3] {
                    poll_fn(|cx| session.send.as_mut().poll_ready(cx)).await?;
                    let mut payload = ours.pool.allocate(0, len, 0);
                    payload.append(&b"abc"[..len]);
                    session.send.as_mut().start_send(Datagram {
                        peer: target.clone(),
                        payload,
                    })?;
                    poll_fn(|cx| session.send.as_mut().poll_flush(cx)).await?;
                }
                let first = timeout(
                    Duration::from_secs(2),
                    poll_fn(|cx| session.recv.as_mut().poll_recv(cx)),
                )
                .await
                .map_err(|_| "no datagram came back")??
                .ok_or("session ended")?;
                Ok(match first.payload.as_slice().len() {
                    0 => "the empty datagram came back".to_owned(),
                    _ => "the empty datagram was not forwarded; the next one was".to_owned(),
                })
            })
            .await,
        );
    }

    if case.udp() {
        report.check(
            "udp sessions",
            limited(async {
                // Several sessions at once, interleaved: each gets only its own
                // replies.
                let target = Target::Socket(udp_echo().await?);
                let mut sessions = Vec::new();
                for _ in 0..4 {
                    sessions.push(ours.dialer.open_datagrams(&flow(Network::Udp)).await?);
                }
                for round in 0..20usize {
                    for (i, session) in sessions.iter_mut().enumerate() {
                        let data = pattern(round * 4 + i, 100 + i);
                        poll_fn(|cx| session.send.as_mut().poll_ready(cx)).await?;
                        let mut payload = ours.pool.allocate(0, data.len(), 0);
                        payload.append(&data);
                        session.send.as_mut().start_send(Datagram {
                            peer: target.clone(),
                            payload,
                        })?;
                        poll_fn(|cx| session.send.as_mut().poll_flush(cx)).await?;
                    }
                    for (i, session) in sessions.iter_mut().enumerate() {
                        let data = pattern(round * 4 + i, 100 + i);
                        let d = timeout(
                            Duration::from_secs(2),
                            poll_fn(|cx| session.recv.as_mut().poll_recv(cx)),
                        )
                        .await
                        .map_err(|_| format!("session {i} round {round}: no reply"))??
                        .ok_or("session ended")?;
                        if d.payload.as_slice() != data {
                            return Err(format!("session {i} round {round}: wrong reply").into());
                        }
                    }
                }
                Ok("4 sessions × 20 rounds".into())
            })
            .await,
        );
    }

    report.check(
        "wrong password",
        limited(async {
            let wrong = case.outbound(server.addr, &case.wrong_password(), dir.path())?;
            let (mut recv, mut send) = open(&wrong, echo).await?;
            let _ = send_all(&mut send, &wrong.pool, b"hello").await;
            match timeout(
                Duration::from_secs(5),
                poll_fn(|cx| recv.as_mut().poll_recv(cx)),
            )
            .await
            {
                Ok(Ok(Some(_))) => Err("data with a wrong password".into()),
                Ok(Ok(None)) => Ok("the server closed the connection".into()),
                Ok(Err(e)) => Ok(format!("tunnel failed: {e}")),
                Err(_) => Ok("no answer within 5 s (the server keeps reading)".into()),
            }
        })
        .await,
    );

    let log = fs::read_to_string(&server.log).unwrap_or_default();
    let errors: Vec<_> = log
        .lines()
        .filter(|l| l.contains("ERROR") || l.contains("error"))
        .take(3)
        .collect();
    if !errors.is_empty() {
        report.note("server log", Ok(errors.join(" | ")));
    }
    Ok(())
}

/// Runs every case, or those of the named servers (`ssserver`,
/// `sing-box`, or `sing-box-mux` for the multiplexed cases).
pub async fn run(args: &[String]) -> Result<()> {
    for a in args {
        if !["ssserver", "sing-box", MUX, "obfs", "v2ray"].contains(&a.as_str()) {
            return Err(format!(
                "unknown server {a}; choose ssserver, sing-box, {MUX}, obfs or v2ray"
            )
            .into());
        }
    }
    let cases = cases(args);
    for case in &cases {
        if !case.server.executable().is_file() {
            return Err(format!(
                "missing {}; run fetch first",
                case.server.executable().display()
            )
            .into());
        }
    }
    let mut failed = false;
    for case in &cases {
        let mut report = Report {
            rows: vec![],
            failed: false,
        };
        if let Err(e) = exercise(case, &mut report).await {
            report.check("start", Err(e));
        }
        println!("{}:", case.name());
        for (name, line) in &report.rows {
            println!("  {name:<20} {line}");
        }
        failed |= report.failed;
    }
    if failed {
        return Err("some checks failed".into());
    }
    Ok(())
}

/// Echoes datagrams of several sizes through a new session of `ours`.
async fn udp_round_trip(ours: &Ours) -> Result<String> {
    let target = Target::Socket(udp_echo().await?);
    let mut session = ours.dialer.open_datagrams(&flow(Network::Udp)).await?;
    let mut sizes = vec![];
    let mut retried = false;
    for len in [1usize, 512, 1200, 1400, 4000, 8000] {
        let data = pattern(len, len);
        // The server is ready once it listens on TCP; its UDP socket may
        // come a moment later, so the first datagram gets one resend.
        let attempts = if len == 1 { 2 } else { 1 };
        let mut got = None;
        for attempt in 0..attempts {
            poll_fn(|cx| session.send.as_mut().poll_ready(cx)).await?;
            let mut payload =
                ours.pool
                    .allocate(session.send.headroom(), len, session.send.tailroom());
            payload.append(&data);
            session.send.as_mut().start_send(Datagram {
                peer: target.clone(),
                payload,
            })?;
            poll_fn(|cx| session.send.as_mut().poll_flush(cx)).await?;
            let reply = timeout(
                Duration::from_secs(2),
                poll_fn(|cx| session.recv.as_mut().poll_recv(cx)),
            )
            .await;
            if reply.is_ok() || attempt + 1 == attempts {
                got = Some(reply);
                break;
            }
            retried = true;
        }
        let got = got.expect("at least one attempt");
        match got {
            Ok(Ok(Some(d))) if d.payload.as_slice() == data && d.peer == target => {
                sizes.push(len.to_string());
            }
            Ok(Ok(Some(d))) => {
                return Err(format!(
                    "{len}-byte datagram came back as {} bytes from {:?}",
                    d.payload.as_slice().len(),
                    d.peer
                )
                .into());
            }
            other => return Err(format!("{len}-byte datagram: {other:?}").into()),
        }
    }
    poll_fn(|cx| session.send.as_mut().poll_close(cx)).await?;
    let resent = if retried {
        " (the first datagram was resent once)"
    } else {
        ""
    };
    Ok(format!("echoed sizes {}{resent}", sizes.join(", ")))
}
