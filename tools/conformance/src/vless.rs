//! Exercise the VLESS outbound against the pinned Xray and sing-box
//! VLESS inbounds. All proxy and echo sockets are on loopback.
use crate::{
    Result, capture,
    fetch::xray_binary,
    h2::trust,
    interop::{echo, round_trip},
    transport::{NoResolver, VLESS_UUID, client_tls, sing_box_binary, xray_tls},
};
use rivulet_core::{
    addr::Target,
    buf::BufPool,
    cancel::CancellationToken,
    component::{BuildContext, Dialer, OutboundFactory, SettingsFactory},
    datagram::{Datagram, DatagramSession},
    flow::{FlowContext, Network},
    generation::Generation,
    tag::Tag,
};
use rivulet_proto_vless::VlessFactory;
use rivulet_transport::{DialOptions, SystemDialer};
use serde_json::{Value, json};
use std::{
    fs, future::poll_fn, net::SocketAddr, path::Path, process::Stdio, sync::Arc, time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream, UdpSocket},
    process::{Child, Command},
    time::{Instant, sleep, timeout},
};

const LOOPBACK: &str = "127.0.0.1:0";

pub(crate) fn build(port: u16, mut options: Value, pool: &BufPool) -> Result<Arc<dyn Dialer>> {
    options["server"] = json!("127.0.0.1");
    options["server_port"] = json!(port);
    options["uuid"] = json!(VLESS_UUID);
    let settings = VlessFactory
        .validate(&options)
        .map_err(|errors| format!("{errors:?}"))?;
    let resolver = Arc::new(NoResolver);
    let cancel = CancellationToken::new();
    let dialer = Arc::new(SystemDialer::new(
        resolver.clone(),
        pool.clone(),
        cancel.clone(),
        DialOptions::default(),
    ));
    let ctx = BuildContext::new(dialer, resolver, pool.clone(), cancel);
    Ok(VlessFactory
        .build(&settings, ctx)
        .map_err(|e| e.to_string())?)
}

pub(crate) fn flow(network: Network, source: SocketAddr, target: Target) -> FlowContext {
    FlowContext::new(
        network,
        Tag::new("test").unwrap(),
        source,
        target,
        Generation::default(),
    )
}

pub(crate) async fn client_hello(options: Value) -> Result<Vec<u8>> {
    let listener = TcpListener::bind(LOOPBACK).await?;
    let addr = listener.local_addr()?;
    let dialer = build(addr.port(), options, &BufPool::new(1 << 20))?;
    let target = Target::Socket(addr);
    let flow = flow(Network::Tcp, "127.0.0.1:0".parse()?, target.clone());
    tokio::select! {
        biased;
        wire = capture::receive(&listener) => wire,
        result = dialer.connect(&flow, &target) => {
            Err(format!("VLESS ended before ClientHello capture: {result:?}").into())
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Peer {
    Xray,
    SingBox,
}

impl Peer {
    fn name(self) -> &'static str {
        match self {
            Self::Xray => "xray",
            Self::SingBox => "sing-box",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Profile {
    Ordinary,
    Vision,
    VisionTls12,
    VisionRedirect(SocketAddr),
}

pub(crate) async fn start(
    dir: &Path,
    peer: Peer,
    network: &str,
    multiplex: bool,
    profile: Profile,
) -> Result<(Child, u16)> {
    start_with_decryption(dir, peer, network, multiplex, profile, "none").await
}

async fn start_with_decryption(
    dir: &Path,
    peer: Peer,
    network: &str,
    multiplex: bool,
    profile: Profile,
    decryption: &str,
) -> Result<(Child, u16)> {
    fs::create_dir_all(dir)?;
    let dir = fs::canonicalize(dir)?;
    trust::server(&dir)?;
    let port = TcpListener::bind(LOOPBACK).await?.local_addr()?.port();
    let mut config = match peer {
        Peer::Xray => {
            let mut stream = json!({
                "network": network, "security": "tls",
                "tlsSettings": xray_tls(&dir, if network == "xhttp" { &["h2"] } else { &["http/1.1"] }),
            });
            match network {
                "xhttp" => stream["xhttpSettings"] = json!({"path": "/vless"}),
                "ws" => stream["wsSettings"] = json!({"path": "/vless"}),
                "httpupgrade" => stream["httpupgradeSettings"] = json!({"path": "/vless"}),
                _ => {}
            }
            json!({
                "log": {"loglevel": "debug"},
                "inbounds": [{
                    "protocol": "vless", "listen": "127.0.0.1", "port": port,
                    "settings": {"clients": [{"id": VLESS_UUID}], "decryption": decryption},
                    "streamSettings": stream,
                }],
                "outbounds": [{
                    "protocol": "freedom",
                    "settings": {"finalRules": [
                        {"action": "allow", "ip": ["127.0.0.0/8", "::1/128"]},
                        {"action": "block", "blockDelay": "0"},
                    ]},
                }],
            })
        }
        Peer::SingBox => {
            let mut inbound = json!({
                "type": "vless", "listen": "127.0.0.1", "listen_port": port,
                "users": [{"uuid": VLESS_UUID}],
                "tls": {
                    "enabled": true, "alpn": ["http/1.1"],
                    "certificate_path": dir.join("leaf.pem"), "key_path": dir.join("leaf.key"),
                },
                "multiplex": {"enabled": multiplex},
            });
            if network != "raw" {
                inbound["transport"] = json!({"type": network, "path": "/vless"});
            }
            json!({
                "log": {"level": "debug"},
                "inbounds": [inbound],
                "outbounds": [{"type": "direct"}],
            })
        }
    };
    if profile != Profile::Ordinary {
        match peer {
            Peer::Xray => {
                config["inbounds"][0]["settings"]["clients"][0]["flow"] = json!("xtls-rprx-vision");
                let tls = &mut config["inbounds"][0]["streamSettings"]["tlsSettings"];
                let version = if profile == Profile::VisionTls12 {
                    "1.2"
                } else {
                    "1.3"
                };
                tls["minVersion"] = json!(version);
                tls["maxVersion"] = json!(version);
                if let Profile::VisionRedirect(target) = profile {
                    config["outbounds"][0]["settings"]["redirect"] = json!(target.to_string());
                }
            }
            Peer::SingBox => {
                config["inbounds"][0]["users"][0]["flow"] = json!("xtls-rprx-vision");
            }
        }
    }
    let path = dir.join("config.json");
    fs::write(&path, serde_json::to_vec_pretty(&config)?)?;
    let binary = match peer {
        Peer::Xray => xray_binary(),
        Peer::SingBox => sing_box_binary(),
    };
    let log = fs::File::create(dir.join("server.log"))?;
    let mut child = Command::new(fs::canonicalize(binary)?)
        .arg("run")
        .arg("-c")
        .arg(path)
        .env("XRAY_BUF_SPLICE", "disable")
        .env("XRAY_LOCATION_ASSET", &dir)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .kill_on_drop(true)
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while TcpStream::connect(("127.0.0.1", port)).await.is_err() {
        if let Some(status) = child.try_wait()? {
            return Err(format!(
                "{} exited with {status}; see {}",
                peer.name(),
                dir.display()
            )
            .into());
        }
        if Instant::now() >= deadline {
            return Err(format!("{} did not start listening", peer.name()).into());
        }
        sleep(Duration::from_millis(50)).await;
    }
    Ok((child, port))
}

pub(crate) async fn udp_exchange(
    session: &mut DatagramSession,
    echo: &UdpSocket,
    pool: &BufPool,
    size: usize,
) -> Result<SocketAddr> {
    let target = Target::Socket(echo.local_addr()?);
    udp_exchange_target(session, echo, target, pool, size).await
}

pub(crate) async fn udp_exchange_target(
    session: &mut DatagramSession,
    echo: &UdpSocket,
    target: Target,
    pool: &BufPool,
    size: usize,
) -> Result<SocketAddr> {
    let bytes = crate::interop::pattern(size, size);
    let mut payload = pool.allocate(session.send.headroom(), size, session.send.tailroom());
    payload.append(&bytes);
    poll_fn(|cx| session.send.as_mut().poll_ready(cx)).await?;
    session.send.as_mut().start_send(Datagram {
        peer: target.clone(),
        payload,
    })?;
    poll_fn(|cx| session.send.as_mut().poll_flush(cx)).await?;

    let mut buf = [0; 8192];
    let (n, from) = echo.recv_from(&mut buf).await?;
    echo.send_to(&buf[..n], from).await?;
    let answer = poll_fn(|cx| session.recv.as_mut().poll_recv(cx))
        .await?
        .ok_or("UDP session closed before echo")?;
    if answer.peer != target || answer.payload.as_slice() != bytes {
        return Err("UDP echo differed".into());
    }
    Ok(from)
}

pub(crate) async fn udp_round_trip(
    dialer: &dyn Dialer,
    pool: &BufPool,
    largest: usize,
) -> Result<()> {
    let echoes = [
        UdpSocket::bind(LOOPBACK).await?,
        UdpSocket::bind(LOOPBACK).await?,
    ];
    let source = UdpSocket::bind(LOOPBACK).await?;
    // SOCKS UDP starts with an unspecified destination. Its engine opens
    // separate sessions for each peer using the same ingress flow.
    let flow = flow(
        Network::Udp,
        source.local_addr()?,
        Target::Socket("0.0.0.0:0".parse()?),
    );
    let mut sessions = [
        dialer.open_datagrams(&flow).await?,
        dialer.open_datagrams(&flow).await?,
    ];
    for size in [1, 1200, largest] {
        for (session, echo) in sessions.iter_mut().zip(&echoes) {
            udp_exchange(session, echo, pool, size).await?;
        }
    }
    Ok(())
}

// Ask the pinned server to generate fresh fixture keys. Only the loopback
// server gets the private half. Exercise ticket reuse on the UDP connections
// after the first TCP connection has completed the hybrid handshake.
async fn options(kind: &str, mode: &str, rtt: &str) -> Result<(String, String)> {
    let base = format!("mlkem768x25519plus.{mode}");
    let mut server = format!("{base}.600s");
    let mut client = format!("{base}.{rtt}.100-111-112.100-1-2.100-18-19");
    for kind in kind.split('+') {
        let output = Command::new(fs::canonicalize(xray_binary())?)
            .arg(kind)
            .output()
            .await?;
        if !output.status.success() {
            return Err(format!("Xray {kind} key generation failed").into());
        }
        let text = std::str::from_utf8(&output.stdout)?;
        let mut values = text
            .lines()
            .filter_map(|s| s.split_once(':').map(|(_, v)| v.trim()));
        let private = values.next().ok_or("missing server key")?;
        let public = values.next().ok_or("missing client key")?;
        server.push('.');
        server.push_str(private);
        client.push('.');
        client.push_str(public);
    }
    Ok((server, client))
}

async fn exercise(
    dir: &Path,
    peer: Peer,
    network: &str,
    mux: Option<&str>,
    encryption: Option<(&str, &str, &str)>,
) -> Result<()> {
    let (server, client) = match encryption {
        Some((kind, mode, rtt)) => options(kind, mode, rtt).await?,
        None => ("none".to_string(), "none".to_string()),
    };
    let (_child, port) = start_with_decryption(
        dir,
        peer,
        network,
        mux.is_some(),
        Profile::Ordinary,
        &server,
    )
    .await?;
    let pool = BufPool::new(8 << 20);
    let mut options = json!({"tls": client_tls(dir), "encryption": client});
    if network != "raw" {
        options["transport"] = json!({"type": network, "path": "/vless"});
        if network == "httpupgrade" && peer == Peer::Xray {
            options["transport"]["websocket_key"] = json!(true);
        }
    }
    if let Some(protocol) = mux {
        options["multiplex"] = json!({"enabled": true, "protocol": protocol, "max_connections": 1});
    }
    let dialer = build(port, options.clone(), &pool)?;
    let (echo, _ended) = echo().await?;
    let target = Target::Socket(echo);
    let flow = flow(Network::Tcp, "127.0.0.1:0".parse()?, target.clone());
    let tcp = async {
        let stream = dialer.connect(&flow, &target).await?;
        let bytes = crate::interop::pattern(1, 256 << 10);
        round_trip(stream, &pool, &bytes).await?;
        Ok::<(), Box<dyn std::error::Error>>(())
    };
    timeout(Duration::from_secs(10), tcp).await??;
    let udp = |dialer| timeout(Duration::from_secs(10), udp_round_trip(dialer, &pool, 4095));
    udp(dialer.as_ref()).await??;
    if mux.is_none() {
        options["packet_encoding"] = json!("");
        let fixed = build(port, options, &pool)?;
        udp(fixed.as_ref()).await??;
    }
    Ok(())
}

pub(crate) async fn run(names: &[String]) -> Result<()> {
    let peers = if names.is_empty() {
        vec![Peer::Xray, Peer::SingBox]
    } else {
        names
            .iter()
            .map(|name| match name.as_str() {
                "xray" => Ok(Peer::Xray),
                "sing-box" => Ok(Peer::SingBox),
                _ => Err(format!("unknown VLESS server {name}; use xray or sing-box")),
            })
            .collect::<std::result::Result<_, _>>()?
    };
    let mut failed = false;
    for peer in peers {
        let mut scenarios = vec![("raw", None), ("ws", None), ("httpupgrade", None)];
        if peer == Peer::SingBox {
            scenarios.extend(["smux", "yamux", "h2mux"].map(|p| ("raw", Some(p))));
        }
        let mut scenarios: Vec<_> = scenarios.into_iter().map(|(n, m)| (n, m, None)).collect();
        if peer == Peer::Xray {
            scenarios.extend([
                ("raw", None, Some(("x25519", "native", "1rtt"))),
                ("ws", None, Some(("mlkem768", "xorpub", "0rtt"))),
                ("xhttp", None, Some(("x25519", "random", "0rtt"))),
                (
                    "raw",
                    None,
                    Some(("x25519+mlkem768+x25519", "random", "0rtt")),
                ),
            ]);
        }
        for (network, mux, encryption) in scenarios {
            let name = match encryption {
                Some((key, mode, rtt)) => format!("{network}+{key}+{mode}+{rtt}"),
                None => mux.unwrap_or(network).to_owned(),
            };
            let dir = Path::new("target/agent/conformance/vless")
                .join(peer.name())
                .join(&name);
            match exercise(&dir, peer, network, mux, encryption).await {
                Ok(()) => println!(
                    "{} {name}+tls: TCP and {} passed",
                    peer.name(),
                    if mux.is_some() {
                        "multiplexed UDP"
                    } else {
                        "XUDP and command-2 UDP"
                    }
                ),
                Err(e) => {
                    eprintln!("{} {name}+tls: {e}; logs in {}", peer.name(), dir.display());
                    failed = true;
                }
            }
        }
    }
    if failed {
        return Err("VLESS interop checks failed".into());
    }
    Ok(())
}
