//! `transport`: the shared transport layer's carriers against Xray-core on
//! loopback, with no proxy protocol in between. Xray's `tunnel` inbound
//! takes any `streamSettings` and relays what it receives to a fixed
//! target, so each scenario's carrier reaches a local echo (or greeting)
//! server through Xray's implementation of the transport alone.
//!
//! A scenario names Xray's `streamSettings` and the client's `tls` and
//! `transport` settings (the outbound fields, parsed by
//! `rivulet_transport::settings`). Every scenario runs the same checks.
//! The transports add their scenarios as they land.
//!
//! Some behaviour only sing-box has (WebSocket early data in the path,
//! HTTPUpgrade without a key): those scenarios run against sing-box's
//! `vless` inbound with the same `transport`, the carrier carrying a bare
//! VLESS request header (no flow, no encryption) to the echo or greeting
//! server.
use crate::{
    Result,
    fetch::{FIXTURES, xray_binary},
    h2::trust,
    interop::{Report, close, echo, greeter, pattern, recv_exact, round_trip},
};
use rivulet_core::{
    addr::DomainName,
    buf::{AllocHint, Buf, BufPool},
    cancel::CancellationToken,
    component::{BoxFuture, BuildContext, ResolveStrategy, Resolver},
    error::{FlowError, FlowErrorKind},
    flow::FlowContext,
    stream::{Duplex, RecvStream},
    tag::Tag,
};
use rivulet_transport::{
    DialOptions, SystemDialer,
    carrier::{self, Assembly, CarrierConnector, Server},
    settings::{Tls, Transport, tls::Requirement},
};
use serde_json::{Value, json};
use std::{
    fs,
    future::poll_fn,
    io,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    pin::Pin,
    process::Stdio,
    sync::Arc,
    task::{Context, Poll, ready},
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    process::{Child, Command},
    task::{JoinSet, LocalSet},
    time::{Instant, sleep, timeout},
};

const CONCURRENT: usize = 16;
const CONCURRENT_BYTES: usize = 256 << 10;
const BULK_BYTES: usize = 64 << 20;
/// The TLS server name of the test certificate (`h2::trust`).
pub(crate) const SERVER_NAME: &str = "naive.test";

/// The server side of a scenario.
enum Peer {
    /// Xray's `tunnel` inbound with these `streamSettings`, given the
    /// directory with `leaf.pem` and `leaf.key`.
    Xray(fn(&Path) -> Value),
    /// sing-box's `vless` inbound with this `transport`.
    SingBox(fn() -> Value),
}

/// What a scenario expects of the client.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Expect {
    /// Every check passes.
    Pass,
    /// The server refuses the handshake with this status.
    Refused(u16),
}

/// One transport configuration on both sides.
struct Scenario {
    name: &'static str,
    server: Peer,
    /// The client's `tls` field, given the directory with `ca.pem`.
    tls: fn(&Path) -> Option<Value>,
    /// The client's `transport` field.
    transport: fn() -> Option<Value>,
    /// The ALPN the client offers without a transport.
    alpn: &'static [&'static [u8]],
    expect: Expect,
}

pub(crate) fn xray_tls(dir: &Path, alpn: &[&str]) -> Value {
    json!({
        "certificates": [{
            "certificateFile": dir.join("leaf.pem"),
            "keyFile": dir.join("leaf.key"),
        }],
        "alpn": alpn,
    })
}

pub(crate) fn client_tls(dir: &Path) -> Option<Value> {
    Some(json!({
        "enabled": true,
        "server_name": SERVER_NAME,
        "certificate_path": dir.join("ca.pem"),
    }))
}

const SCENARIOS: &[Scenario] = &[
    Scenario {
        name: "xhttp-one",
        server: Peer::Xray(
            |dir| json!({"network":"xhttp","xhttpSettings":{"path":"/edge","mode":"stream-one"},"security":"tls","tlsSettings":xray_tls(dir, &["h2"])}),
        ),
        tls: client_tls,
        transport: || Some(json!({"type":"xhttp","path":"/edge","mode":"stream-one"})),
        alpn: &[],
        expect: Expect::Pass,
    },
    Scenario {
        name: "xhttp-up",
        server: Peer::Xray(
            |dir| json!({"network":"xhttp","xhttpSettings":{"path":"/edge","mode":"stream-up"},"security":"tls","tlsSettings":xray_tls(dir, &["h2"])}),
        ),
        tls: client_tls,
        transport: || Some(json!({"type":"xhttp","path":"edge"})),
        alpn: &[],
        expect: Expect::Pass,
    },
    Scenario {
        name: "xhttp-packet",
        server: Peer::Xray(
            |_| json!({"network":"xhttp","xhttpSettings":{"path":"/edge","mode":"packet-up"}}),
        ),
        tls: |_| None,
        transport: || Some(json!({"type":"xhttp","path":"/edge/?tag=1","mode":"packet-up"})),
        alpn: &[],
        expect: Expect::Pass,
    },
    Scenario {
        name: "grpc",
        server: Peer::Xray(
            |dir| json!({"network":"grpc","grpcSettings":{"serviceName":"Test"},"security":"tls","tlsSettings":xray_tls(dir, &["h2"])}),
        ),
        tls: client_tls,
        transport: || Some(json!({"type":"grpc","service_name":"Test"})),
        alpn: &[],
        expect: Expect::Pass,
    },
    Scenario {
        name: "grpc-multi",
        server: Peer::Xray(
            |_| json!({"network":"grpc","grpcSettings":{"serviceName":"Test","multiMode":true}}),
        ),
        tls: |_| None,
        transport: || Some(json!({"type":"grpc","service_name":"Test","multi_mode":true})),
        alpn: &[],
        expect: Expect::Pass,
    },
    Scenario {
        name: "grpc-path",
        server: Peer::Xray(|_| json!({"network":"grpc","grpcSettings":{"serviceName":"Test"}})),
        tls: |_| None,
        transport: || Some(json!({"type":"grpc","service_name":"/Test/Tun"})),
        alpn: &[],
        expect: Expect::Pass,
    },
    Scenario {
        name: "sing-box-http",
        server: Peer::SingBox(|| json!({"type":"http","path":"/probe","method":"PUT"})),
        tls: client_tls,
        transport: || Some(json!({"type":"http","path":"/probe"})),
        alpn: &[],
        expect: Expect::Pass,
    },
    Scenario {
        name: "sing-box-grpc",
        server: Peer::SingBox(|| json!({"type":"grpc","service_name":"Test"})),
        tls: client_tls,
        transport: || Some(json!({"type":"grpc","service_name":"Test"})),
        alpn: &[],
        expect: Expect::Pass,
    },
    Scenario {
        name: "raw",
        server: Peer::Xray(|_| json!({"network": "raw"})),
        tls: |_| None,
        transport: || None,
        alpn: &[],
        expect: Expect::Pass,
    },
    Scenario {
        name: "tls",
        server: Peer::Xray(
            |dir| json!({"network": "raw", "security": "tls", "tlsSettings": xray_tls(dir, &["http/1.1"])}),
        ),
        tls: client_tls,
        transport: || None,
        alpn: &[b"http/1.1"],
        expect: Expect::Pass,
    },
    Scenario {
        name: "ws",
        server: Peer::Xray(|_| json!({"network": "ws", "wsSettings": {"path": "/ray"}})),
        tls: |_| None,
        transport: || Some(json!({"type": "ws", "path": "/ray"})),
        alpn: &[],
        expect: Expect::Pass,
    },
    Scenario {
        name: "ws+tls",
        server: Peer::Xray(|dir| {
            json!({"network": "ws", "wsSettings": {"path": "/ray"}, "security": "tls",
                   "tlsSettings": xray_tls(dir, &["http/1.1"])})
        }),
        tls: client_tls,
        transport: || Some(json!({"type": "ws", "path": "/ray"})),
        alpn: &[],
        expect: Expect::Pass,
    },
    Scenario {
        // Xray reads early data from `Sec-WebSocket-Protocol`.
        name: "ws-early",
        server: Peer::Xray(|_| json!({"network": "ws", "wsSettings": {"path": "/ray"}})),
        tls: |_| None,
        transport: || {
            Some(json!({"type": "ws", "path": "/ray", "max_early_data": 2048,
                        "early_data_header_name": "Sec-WebSocket-Protocol"}))
        },
        alpn: &[],
        expect: Expect::Pass,
    },
    Scenario {
        name: "httpupgrade",
        server: Peer::Xray(
            |_| json!({"network": "httpupgrade", "httpupgradeSettings": {"path": "/up"}}),
        ),
        tls: |_| None,
        transport: || Some(json!({"type": "httpupgrade", "path": "/up"})),
        alpn: &[],
        expect: Expect::Pass,
    },
    Scenario {
        name: "httpupgrade+tls",
        server: Peer::Xray(|dir| {
            json!({"network": "httpupgrade", "httpupgradeSettings": {"path": "/up"}, "security": "tls",
                   "tlsSettings": xray_tls(dir, &["http/1.1"])})
        }),
        tls: client_tls,
        transport: || Some(json!({"type": "httpupgrade", "path": "/up", "websocket_key": true})),
        alpn: &[],
        expect: Expect::Pass,
    },
    Scenario {
        name: "sing-box-ws",
        server: Peer::SingBox(|| json!({"type": "ws", "path": "/ray"})),
        tls: |_| None,
        transport: || Some(json!({"type": "ws", "path": "/ray"})),
        alpn: &[],
        expect: Expect::Pass,
    },
    Scenario {
        name: "sing-box-ws-early-path",
        server: Peer::SingBox(|| json!({"type": "ws", "path": "/ray", "max_early_data": 2048})),
        tls: |_| None,
        transport: || Some(json!({"type": "ws", "path": "/ray", "max_early_data": 2048})),
        alpn: &[],
        expect: Expect::Pass,
    },
    Scenario {
        name: "sing-box-ws-early-header",
        server: Peer::SingBox(|| {
            json!({"type": "ws", "path": "/ray", "max_early_data": 2048,
                   "early_data_header_name": "Sec-WebSocket-Protocol"})
        }),
        tls: |_| None,
        transport: || {
            Some(json!({"type": "ws", "path": "/ray", "max_early_data": 2048,
                        "early_data_header_name": "Sec-WebSocket-Protocol"}))
        },
        alpn: &[],
        expect: Expect::Pass,
    },
    Scenario {
        name: "sing-box-httpupgrade",
        server: Peer::SingBox(|| json!({"type": "httpupgrade", "path": "/up"})),
        tls: |_| None,
        transport: || Some(json!({"type": "httpupgrade", "path": "/up"})),
        alpn: &[],
        expect: Expect::Pass,
    },
    Scenario {
        // sing-box refuses an HTTPUpgrade request that carries a key.
        name: "sing-box-httpupgrade-key",
        server: Peer::SingBox(|| json!({"type": "httpupgrade", "path": "/up"})),
        tls: |_| None,
        transport: || Some(json!({"type": "httpupgrade", "path": "/up", "websocket_key": true})),
        alpn: &[],
        expect: Expect::Refused(404),
    },
];

/// The placeholder user of the sing-box scenarios (loopback only).
pub(crate) const VLESS_UUID: &str = "00000000-0000-4000-8000-000000000001";

pub(crate) fn sing_box_binary() -> PathBuf {
    Path::new(FIXTURES).join("sing-box")
}

/// sing-box with one `vless` inbound on loopback.
async fn start_sing_box(dir: &Path, transport: &Value, secure: bool) -> Result<(Child, u16)> {
    let port = TcpListener::bind("127.0.0.1:0").await?.local_addr()?.port();
    let config = dir.join("sing-box.json");
    fs::write(
        &config,
        serde_json::to_vec_pretty(&json!({
            "log": {"level": "warn"},
            "inbounds": [{
                "type": "vless", "listen": "127.0.0.1", "listen_port": port,
                "users": [{"uuid": VLESS_UUID}], "transport": transport,
                "tls": if secure {json!({"enabled":true,"certificate_path":dir.join("leaf.pem"),"key_path":dir.join("leaf.key"),"alpn":["h2"]})} else {Value::Null},
            }],
            "outbounds": [{"type": "direct"}],
        }))?,
    )?;
    let log = fs::File::create(dir.join("sing-box.log"))?;
    let mut child = Command::new(fs::canonicalize(sing_box_binary())?)
        .arg("run")
        .arg("-c")
        .arg(&config)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .kill_on_drop(true)
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(30);
    while TcpStream::connect(("127.0.0.1", port)).await.is_err() {
        if let Some(status) = child.try_wait()? {
            return Err(format!("sing-box exited: {status}; see {}", dir.display()).into());
        }
        if Instant::now() > deadline {
            return Err("sing-box did not start listening".into());
        }
        sleep(Duration::from_millis(50)).await;
    }
    Ok((child, port))
}

/// A carrier with a bare VLESS request to `target` sent at once, and the
/// server's two-byte response taken off what it receives.
struct Vless {
    inner: Arc<dyn CarrierConnector>,
    target: SocketAddr,
    pool: BufPool,
}

impl Vless {
    fn header(&self) -> Vec<u8> {
        let uuid: Vec<u8> = (0..16)
            .map(|i| {
                let hex = VLESS_UUID.replace('-', "");
                u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).expect("hex")
            })
            .collect();
        // Version 0, the user, no addons, TCP, port, then the address.
        let mut out = vec![0];
        out.extend_from_slice(&uuid);
        out.extend_from_slice(&[0, 1]);
        out.extend_from_slice(&self.target.port().to_be_bytes());
        match self.target.ip() {
            IpAddr::V4(ip) => {
                out.push(1);
                out.extend_from_slice(&ip.octets());
            }
            IpAddr::V6(ip) => {
                out.push(3);
                out.extend_from_slice(&ip.octets());
            }
        }
        out
    }
}

impl CarrierConnector for Vless {
    fn info(&self) -> carrier::CarrierInfo {
        self.inner.info()
    }
    fn connect<'a>(
        &'a self,
        flow: &'a FlowContext,
    ) -> BoxFuture<'a, std::result::Result<carrier::Carrier, FlowError>> {
        Box::pin(async move {
            let mut carrier = self.inner.connect(flow).await?;
            let header = self.header();
            let send = &mut carrier.stream.send;
            let io = |e: io::Error| FlowError::new(FlowErrorKind::Io, e);
            poll_fn(|cx| send.as_mut().poll_ready(cx))
                .await
                .map_err(io)?;
            let mut buf = self
                .pool
                .allocate(send.headroom(), header.len(), send.tailroom());
            buf.append(&header);
            send.as_mut().start_send(buf).map_err(io)?;
            poll_fn(|cx| send.as_mut().poll_flush(cx))
                .await
                .map_err(io)?;
            let recv = std::mem::replace(&mut carrier.stream.recv, Box::pin(Ended));
            carrier.stream.recv = Box::pin(VlessRecv {
                inner: recv,
                skip: 2,
            });
            Ok(carrier)
        })
    }
}

struct Ended;
impl RecvStream for Ended {
    fn poll_recv(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        Poll::Ready(Ok(None))
    }
}

/// Drops the VLESS response (version and an empty addons length).
struct VlessRecv {
    inner: Pin<Box<dyn RecvStream>>,
    skip: usize,
}

impl RecvStream for VlessRecv {
    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        loop {
            let Some(mut buf) = ready!(self.inner.as_mut().poll_recv(cx))? else {
                return Poll::Ready(Ok(None));
            };
            let n = self.skip.min(buf.as_slice().len());
            buf.advance(n);
            self.skip -= n;
            if !buf.as_slice().is_empty() {
                return Poll::Ready(Ok(Some(buf)));
            }
        }
    }
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.inner.as_mut().set_alloc_hint(hint);
    }
}

/// Never asked: every scenario dials a literal address.
pub(crate) struct NoResolver;
impl Resolver for NoResolver {
    fn resolve<'a>(
        &'a self,
        _: &'a DomainName,
        _: ResolveStrategy,
    ) -> BoxFuture<'a, std::result::Result<Vec<IpAddr>, FlowError>> {
        Box::pin(async { Err(FlowError::new(FlowErrorKind::Dns, "no resolver")) })
    }
}

/// Xray with one `tunnel` inbound per target, on loopback.
struct Xray {
    child: Child,
    ports: Vec<u16>,
}

impl Xray {
    async fn start(dir: &Path, stream_settings: &Value, targets: &[SocketAddr]) -> Result<Self> {
        let mut ports = Vec::new();
        for _ in targets {
            ports.push(TcpListener::bind("127.0.0.1:0").await?.local_addr()?.port());
        }
        let inbounds: Vec<Value> = targets
            .iter()
            .zip(&ports)
            .map(|(target, port)| {
                json!({
                    "listen": "127.0.0.1", "port": port, "protocol": "tunnel",
                    "settings": {"address": target.ip().to_string(), "port": target.port(), "network": "tcp"},
                    "streamSettings": stream_settings,
                })
            })
            .collect();
        let config = dir.join("xray.json");
        fs::write(
            &config,
            serde_json::to_vec_pretty(&json!({
                "log": {"loglevel": "warning"},
                "inbounds": inbounds,
                "outbounds": [{"protocol": "freedom"}],
            }))?,
        )?;
        // Xray logs to standard output.
        let log = fs::File::options()
            .create(true)
            .append(true)
            .open(dir.join("xray.log"))?;
        let mut child = Command::new(fs::canonicalize(xray_binary())?)
            .arg("run")
            .arg("-c")
            .arg(&config)
            .env("XRAY_LOCATION_ASSET", dir)
            // On Linux the tunnel inbound and freedom splice between the raw
            // sockets, unwrapping the inbound's TLS, so the TLS scenarios
            // would see their own ClientHello echoed back.
            .env("XRAY_BUF_SPLICE", "disable")
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .kill_on_drop(true)
            .spawn()?;
        let deadline = Instant::now() + Duration::from_secs(30);
        for port in &ports {
            while TcpStream::connect(("127.0.0.1", *port)).await.is_err() {
                if let Some(status) = child.try_wait()? {
                    return Err(format!("xray exited: {status}; see {}", dir.display()).into());
                }
                if Instant::now() > deadline {
                    return Err("xray did not start listening".into());
                }
                sleep(Duration::from_millis(50)).await;
            }
        }
        Ok(Self { child, ports })
    }
}

/// The scenario's carrier connectors, one per Xray inbound.
fn connectors(
    scenario: &Scenario,
    dir: &Path,
    ports: &[u16],
    ctx: &BuildContext,
) -> Result<Vec<Arc<dyn CarrierConnector>>> {
    let mut errors = Vec::new();
    let tls_value = (scenario.tls)(dir);
    let tls = Tls::parse(
        tls_value.as_ref(),
        "/tls",
        Requirement::Optional,
        &mut errors,
    );
    let transport_value = (scenario.transport)();
    let transport = transport_value
        .as_ref()
        .and_then(|v| Transport::parse(v, "/transport", &mut errors));
    errors.extend(carrier::check(
        tls.as_ref(),
        transport.as_ref(),
        "/transport",
    ));
    if !errors.is_empty() {
        return Err(format!("invalid client settings: {errors:?}").into());
    }
    let extra_ca = match &tls {
        Some(tls) => tls.certificates(None, "tls.certificate_path")?,
        None => None,
    };
    ports
        .iter()
        .map(|port| {
            Ok(carrier::assemble(
                Assembly {
                    server: Server::parse("127.0.0.1", *port)?,
                    tls: tls.as_ref(),
                    extra_ca: extra_ca.as_deref(),
                    alpn: scenario.alpn,
                    transport: transport.as_ref(),
                },
                ctx,
            )
            .map_err(|e| e.to_string())?)
        })
        .collect()
}

async fn open(connector: &Arc<dyn CarrierConnector>) -> Result<Duplex> {
    let flow = Server::parse("127.0.0.1", 1)?.flow(Tag::new("transport")?);
    Ok(connector.connect(&flow).await?.stream)
}

async fn exercise(scenario: &Scenario, report: &mut Report) -> Result<()> {
    let dir = tempfile::Builder::new().prefix("transport-").tempdir()?;
    trust::server(dir.path())?;
    let (echo, mut ended) = echo().await?;
    let greeter = greeter().await?;
    let (child, ports) = match &scenario.server {
        Peer::Xray(settings) => {
            let xray = Xray::start(dir.path(), &settings(dir.path()), &[echo, greeter]).await?;
            (xray.child, xray.ports)
        }
        Peer::SingBox(transport) => {
            let (child, port) = start_sing_box(
                dir.path(),
                &transport(),
                (scenario.tls)(dir.path()).is_some(),
            )
            .await?;
            (child, vec![port, port])
        }
    };
    let pool = BufPool::new(64 << 20);
    let resolver: Arc<dyn Resolver> = Arc::new(NoResolver);
    let cancel = CancellationToken::new();
    let dialer = Arc::new(SystemDialer::new(
        resolver.clone(),
        pool.clone(),
        cancel.clone(),
        DialOptions::default(),
    ));
    let ctx = BuildContext::new(dialer, resolver, pool.clone(), cancel.clone());
    let [to_echo, to_greeter] = <[_; 2]>::try_from(connectors(scenario, dir.path(), &ports, &ctx)?)
        .map_err(|_| "two connectors")?;
    let (to_echo, to_greeter): (Arc<dyn CarrierConnector>, Arc<dyn CarrierConnector>) =
        match scenario.server {
            Peer::Xray(_) => (to_echo, to_greeter),
            Peer::SingBox(_) => (
                Arc::new(Vless {
                    inner: to_echo,
                    target: echo,
                    pool: pool.clone(),
                }),
                Arc::new(Vless {
                    inner: to_greeter,
                    target: greeter,
                    pool: pool.clone(),
                }),
            ),
        };
    let limit = Duration::from_secs(60);

    if let Expect::Refused(status) = scenario.expect {
        report.check(
            "refused",
            timeout(limit, async {
                match open(&to_echo).await {
                    Ok(_) => Err("the handshake was accepted".into()),
                    Err(e) if e.to_string().contains(&status.to_string()) => {
                        Ok(format!("refused: {e}"))
                    }
                    Err(e) => Err(format!("refused differently: {e}").into()),
                }
            })
            .await
            .unwrap_or_else(|_| Err("timed out".into())),
        );
        cancel.cancel();
        drop(child);
        return Ok(());
    }

    report.check(
        "echo",
        timeout(limit, async {
            let t = open(&to_echo).await?;
            let mut t = round_trip(t, &pool, &pattern(0, 1024)).await?;
            close(&mut t).await?;
            Ok("1 KiB echoed".to_owned())
        })
        .await
        .unwrap_or_else(|_| Err("timed out".into())),
    );

    report.check(
        "concurrent",
        timeout(limit, async {
            let mut tasks = JoinSet::new();
            for i in 0..CONCURRENT {
                let (connector, pool) = (to_echo.clone(), pool.clone());
                tasks.spawn_local(async move {
                    let t = open(&connector).await?;
                    let mut t = round_trip(t, &pool, &pattern(i + 1, CONCURRENT_BYTES)).await?;
                    close(&mut t).await
                });
            }
            while let Some(r) = tasks.join_next().await {
                r??;
            }
            Ok(format!(
                "{CONCURRENT} × {} KiB echoed",
                CONCURRENT_BYTES >> 10
            ))
        })
        .await
        .unwrap_or_else(|_| Err("timed out".into())),
    );

    report.check(
        "bulk integrity",
        timeout(limit, async {
            let start = Instant::now();
            let t = open(&to_echo).await?;
            let mut t = round_trip(t, &pool, &pattern(99, BULK_BYTES)).await?;
            close(&mut t).await?;
            let secs = start.elapsed().as_secs_f64();
            Ok(format!("{} MiB each way in {secs:.2} s", BULK_BYTES >> 20))
        })
        .await
        .unwrap_or_else(|_| Err("timed out".into())),
    );

    report.check(
        "close",
        timeout(limit, async {
            while ended.try_recv().is_ok() {}
            let t = open(&to_echo).await?;
            let mut t = round_trip(t, &pool, b"close me").await?;
            close(&mut t).await?;
            timeout(Duration::from_secs(5), ended.recv())
                .await
                .map_err(|_| "the target did not see the carrier close")?
                .ok_or("target event channel closed")?;
            match timeout(
                Duration::from_secs(5),
                poll_fn(|cx| t.recv.as_mut().poll_recv(cx)),
            )
            .await
            {
                Ok(Ok(None)) => {}
                Ok(Ok(Some(_))) => return Err("data after the echo ended".into()),
                Ok(Err(e)) => return Err(format!("read failed instead of EOF: {e}").into()),
                Err(_) => return Err("no EOF after the echo ended".into()),
            }
            let mut t = open(&to_greeter).await?;
            let got = recv_exact(&mut t.recv, 3).await?;
            if got != b"bye" {
                return Err("wrong greeting".into());
            }
            match timeout(
                Duration::from_secs(5),
                poll_fn(|cx| t.recv.as_mut().poll_recv(cx)),
            )
            .await
            {
                Ok(Ok(None)) => {}
                Ok(Ok(Some(_))) => return Err("data after the target closed".into()),
                Ok(Err(e)) => return Err(format!("read failed instead of EOF: {e}").into()),
                Err(_) => return Err("no EOF after the target closed".into()),
            }
            Ok("client close reaches the target; target close ends the carrier".to_owned())
        })
        .await
        .unwrap_or_else(|_| Err("timed out".into())),
    );

    cancel.cancel();
    drop(child);
    if report.failed {
        let kept = dir.keep();
        println!(
            "{}: the server's configuration and log kept in {}",
            scenario.name,
            kept.display()
        );
    }
    Ok(())
}

/// `transport [SCENARIO ...]`: runs the checks for each scenario (all by
/// default).
pub async fn run(names: &[String]) -> Result<()> {
    for binary in [xray_binary(), sing_box_binary()] {
        if !binary.is_file() {
            return Err(format!("missing {}; run fetch first", binary.display()).into());
        }
    }
    let scenarios: Vec<&Scenario> = if names.is_empty() {
        SCENARIOS.iter().collect()
    } else {
        names
            .iter()
            .map(|n| {
                SCENARIOS.iter().find(|s| s.name == n).ok_or_else(|| {
                    let all: Vec<_> = SCENARIOS.iter().map(|s| s.name).collect();
                    format!("unknown scenario {n}; choose from {}", all.join(", "))
                })
            })
            .collect::<std::result::Result<_, _>>()?
    };
    let mut failed = false;
    for scenario in scenarios {
        let mut report = Report {
            rows: vec![],
            failed: false,
        };
        LocalSet::new()
            .run_until(exercise(scenario, &mut report))
            .await?;
        println!("{}:", scenario.name);
        for (name, line) in &report.rows {
            println!("  {name:<16} {line}");
        }
        failed |= report.failed;
    }
    if failed {
        return Err("transport checks failed".into());
    }
    Ok(())
}
