//! Hysteria2 interop with pinned servers and loopback-only echo targets.
mod fixture;

use crate::interop::fixture::{free_udp_address, spawn};
use crate::{
    Result, fetch,
    h2::trust,
    interop::{echo, pattern, round_trip},
    transport::sing_box_binary,
    vless::{flow, udp_exchange},
};
use fixture::{PASSWORD, official_config};
use rivulet_core::{
    addr::Target, buf::BufPool, compat, component::Dialer, error::FlowErrorKind, flow::Network,
};
use rivulet_proto_hysteria2::Hysteria2Factory;
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UdpSocket,
    task::JoinHandle,
    time::{sleep, timeout},
};

const LOOPBACK: &str = "127.0.0.1:0";
const SALAMANDER: &str = "loopback-salamander";
const WAIT: Duration = Duration::from_secs(15);

fn client(address: SocketAddr, options: &Value, buffers: &BufPool) -> Result<Arc<dyn Dialer>> {
    let mut options = options.clone();
    options["server"] = json!(address.ip());
    options["server_port"] = json!(address.port());
    crate::interop::fixture::client(&Hysteria2Factory, &options, buffers)
}

async fn check_udp(dialer: &dyn Dialer, pool: &BufPool, local: SocketAddr) -> Result<()> {
    let echo = UdpSocket::bind(LOOPBACK).await?;
    let target = Target::Socket(echo.local_addr()?);
    let flow = flow(Network::Udp, local, target);
    let mut first = dialer.open_datagrams(&flow).await?;
    let mut second = dialer.open_datagrams(&flow).await?;
    let a = udp_exchange(&mut first, &echo, pool, 5).await?;
    let b = udp_exchange(&mut second, &echo, pool, 4000).await?;
    if a == b {
        return Err("Hysteria2 UDP sessions share the same relay port".into());
    }
    if udp_exchange(&mut first, &echo, pool, 4000).await? != a {
        return Err("Hysteria2 relay port changed within a UDP session".into());
    }
    // One session can alternate destinations, including after fragmentation.
    let other_echo = UdpSocket::bind(LOOPBACK).await?;
    udp_exchange(&mut first, &other_echo, pool, 5).await?;
    udp_exchange(&mut first, &echo, pool, 5).await?;
    Ok(())
}

/// Model a redirect from multiple remote ports to one listening server.
/// A single upstream socket preserves the client address seen by the server.
struct Redirect {
    ports: [u16; 2],
    seen: Arc<AtomicU8>,
    task: JoinHandle<std::io::Result<()>>,
}

impl Drop for Redirect {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn redirect(server: SocketAddr) -> Result<Redirect> {
    let first = UdpSocket::bind(LOOPBACK).await?;
    let second = UdpSocket::bind(LOOPBACK).await?;
    let ports = [first.local_addr()?.port(), second.local_addr()?.port()];
    let upstream = UdpSocket::bind(LOOPBACK).await?;
    upstream.connect(server).await?;
    let seen = Arc::new(AtomicU8::new(0));
    let observed = seen.clone();
    let task = tokio::spawn(async move {
        let mut a = [0; 65_536];
        let mut b = [0; 65_536];
        let mut response = [0; 65_536];
        let mut client = None;
        loop {
            tokio::select! {
                packet = first.recv_from(&mut a) => {
                    let (len, addr) = packet?;
                    observed.fetch_or(1, Ordering::Relaxed);
                    client = Some((&first, addr));
                    upstream.send(&a[..len]).await?;
                }
                packet = second.recv_from(&mut b) => {
                    let (len, addr) = packet?;
                    observed.fetch_or(2, Ordering::Relaxed);
                    client = Some((&second, addr));
                    upstream.send(&b[..len]).await?;
                }
                packet = upstream.recv(&mut response) => {
                    let len = packet?;
                    if let Some((socket, address)) = client {
                        socket.send_to(&response[..len], address).await?;
                    }
                }
            }
        }
    });
    Ok(Redirect { ports, seen, task })
}

async fn check_hops(dialer: &dyn Dialer, buffers: &BufPool, echo: SocketAddr) -> Result<()> {
    let target = Target::Socket(echo);
    let flow = flow(Network::Tcp, LOOPBACK.parse()?, target.clone());
    let stream = dialer.connect(&flow, &target).await?;
    let mut stream = compat::into_tokio(stream, buffers.clone());
    for byte in 0..5 {
        stream.write_all(&[byte]).await?;
        stream.flush().await?;
        if stream.read_u8().await? != byte {
            return Err("Hysteria2 hopped stream corrupted its payload".into());
        }
        sleep(Duration::from_millis(150)).await;
    }
    stream.shutdown().await?;
    Ok(())
}

async fn exercise(dir: &Path, case: &str) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let dir = std::fs::canonicalize(dir)?;
    trust::server(&dir)?;
    let address = free_udp_address().await?;
    let (echo, _ended) = echo().await?;
    let pool = BufPool::new(4 << 20);
    let tls = json!({"server_name": "naive.test", "certificate_path": dir.join("ca.pem")});
    let mut options = json!({"password": PASSWORD, "tls": tls});
    let config = official_config(address, &dir);
    let (binary, subcommand, ready, mut config) = if case == "sing-box" {
        (
            sing_box_binary(),
            "run",
            "udp server started",
            json!({
                "log": {"level": "info"},
                "inbounds": [{
                    "type": "hysteria2", "tag": "fixture", "listen": address.ip(),
                    "listen_port": address.port(), "users": [{"password": PASSWORD}],
                    "tls": {"enabled": true, "alpn": ["h3"], "certificate_path": dir.join("leaf.pem"),
                            "key_path": dir.join("leaf.key")}
                }],
                "outbounds": [{"type": "direct"}]
            }),
        )
    } else {
        (
            fetch::hysteria_binary(),
            "server",
            "server up and running",
            config,
        )
    };
    match case {
        "brutal" => {
            config["bandwidth"] = json!({"up": "50 mbps", "down": "20 mbps"});
            options["up_mbps"] = json!(30);
            options["down_mbps"] = json!(20);
        }
        "auto" => {
            config["ignoreClientBandwidth"] = json!(true);
            options["up_mbps"] = json!(30);
        }
        "salamander" => {
            config["obfs"] = json!({"type": "salamander", "salamander": {"password": SALAMANDER}});
            options["obfs"] = json!({"type": "salamander", "password": SALAMANDER});
        }
        "bad-auth" => options["password"] = json!("wrong"),
        "no-udp" => config["disableUDP"] = json!(true),
        "insecure" => options["tls"] = json!({"server_name": "naive.test", "insecure": true}),
        "untrusted" => options["tls"] = json!({"server_name": "naive.test"}),
        _ => {}
    }
    let _server = spawn(&binary, &dir, subcommand, ready, config).await?;
    if case == "hop" {
        let proxy = redirect(address).await?;
        options["server_ports"] = json!(proxy.ports.map(|port| port.to_string()));
        options["hop_interval"] = json!("100ms");
        let dialer = client(address, &options, &pool)?;
        timeout(WAIT, check_hops(dialer.as_ref(), &pool, echo)).await??;
        if proxy.seen.load(Ordering::Relaxed) != 3 {
            return Err("Hysteria2 used only one of the two configured ports".into());
        }
        return Ok(());
    }
    let dialer = client(address, &options, &pool)?;
    let target = Target::Socket(echo);
    let tcp = flow(Network::Tcp, LOOPBACK.parse()?, target.clone());
    let connected = timeout(WAIT, dialer.connect(&tcp, &target))
        .await
        .map_err(|e| format!("TCP open: {e}"))?;
    if case == "bad-auth" {
        if !matches!(connected, Err(error) if error.kind == FlowErrorKind::Auth) {
            return Err("expected Hysteria2 authentication rejection".into());
        }
        return Ok(());
    }
    if case == "untrusted" {
        if !matches!(connected, Err(error) if error.kind == FlowErrorKind::Certificate) {
            return Err("expected certificate verification to fail without the fixture CA".into());
        }
        return Ok(());
    }
    let stream = connected?;
    let local = stream
        .send
        .local_addr()
        .ok_or("missing QUIC local address")?;
    let other = timeout(WAIT, dialer.connect(&tcp, &target)).await??;
    if other.send.local_addr() != Some(local) {
        return Err("TCP streams did not share the QUIC connection".into());
    }
    let payload = pattern(1, 256 << 10);
    timeout(WAIT, round_trip(stream, &pool, &payload))
        .await
        .map_err(|e| format!("TCP echo: {e}"))??;
    if case == "no-udp" {
        let udp = flow(Network::Udp, LOOPBACK.parse()?, target.clone());
        let result = timeout(WAIT, dialer.open_datagrams(&udp)).await?;
        if !matches!(result, Err(error) if error.kind == FlowErrorKind::Unsupported) {
            return Err("expected Hysteria2 UDP to be unavailable".into());
        }
    } else {
        timeout(WAIT, check_udp(dialer.as_ref(), &pool, local))
            .await
            .map_err(|e| format!("UDP echo: {e}"))??;
    }
    dialer.network_changed();
    let new = timeout(WAIT, dialer.connect(&tcp, &target)).await??;
    if new.send.local_addr() == Some(local) {
        return Err("Hysteria2 reused an invalidated QUIC connection".into());
    }
    timeout(WAIT, round_trip(other, &pool, b"previous generation")).await??;
    Ok(())
}

pub(crate) async fn run(names: &[String]) -> Result<()> {
    let cases = [
        "ordinary",
        "brutal",
        "auto",
        "salamander",
        "bad-auth",
        "no-udp",
        "insecure",
        "untrusted",
        "hop",
        "sing-box",
    ];
    if names.iter().any(|name| !cases.contains(&name.as_str())) {
        return Err(format!(
            "unknown Hysteria2 case; available cases: {}",
            cases.join(", ")
        )
        .into());
    }
    if names.is_empty() || names.iter().any(|name| name != "sing-box") {
        fetch::hysteria()?;
    }
    if names.is_empty() || names.iter().any(|name| name == "sing-box") {
        fetch::sing_box()?;
    }
    let root = Path::new("target/agent/hysteria2-interop");
    std::fs::create_dir_all(root)?;
    let dir = tempfile::Builder::new()
        .prefix("run-")
        .disable_cleanup(true)
        .tempdir_in(root)?;
    println!("Hysteria2 interop logs: {}", dir.path().display());
    for case in cases {
        if names.is_empty() || names.iter().any(|name| name == case) {
            exercise(&dir.path().join(case), case)
                .await
                .map_err(|error| format!("{case}: {error}"))?;
            println!("Hysteria2 {case}: passed");
        }
    }
    Ok(())
}
