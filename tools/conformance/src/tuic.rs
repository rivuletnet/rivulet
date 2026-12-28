//! TUIC v5 interop against a sing-box fixture and loopback echo targets.
use crate::{
    Result,
    h2::trust,
    interop::fixture::{client, free_udp_address, spawn},
    interop::{echo, pattern, round_trip},
    transport::sing_box_binary,
    vless::{flow, udp_exchange},
};
use rivulet_core::{
    addr::Target, buf::BufPool, component::Dialer, error::FlowErrorKind, flow::Network,
};
use rivulet_proto_tuic::TuicFactory;
use serde_json::json;
use std::{net::SocketAddr, time::Duration};
use tokio::{net::UdpSocket, time::timeout};

const UUID: &str = "234eb2d9-58b1-44b6-b481-b43527f31bcc";
const PASSWORD: &str = "tuic-loopback";
const LOOPBACK: &str = "127.0.0.1:0";

async fn check_relays(dialer: &dyn Dialer, pool: &BufPool, echo: SocketAddr) -> Result<()> {
    let target = Target::Socket(echo);
    let tcp = flow(Network::Tcp, LOOPBACK.parse()?, target.clone());
    let a = UdpSocket::bind(LOOPBACK).await?;
    let b = UdpSocket::bind(LOOPBACK).await?;
    let udp = flow(
        Network::Udp,
        LOOPBACK.parse()?,
        Target::Socket(a.local_addr()?),
    );
    let (tcp_stream, mut first, mut second) = tokio::try_join!(
        dialer.connect(&tcp, &target),
        dialer.open_datagrams(&udp),
        dialer.open_datagrams(&udp),
    )?;
    let payload = pattern(42, 256 << 10);
    let (tcp_stream, lhs, rhs) = tokio::try_join!(
        round_trip(tcp_stream, pool, &payload),
        udp_exchange(&mut first, &a, pool, 5),
        udp_exchange(&mut second, &b, pool, 4000),
    )?;
    if lhs == rhs || udp_exchange(&mut first, &a, pool, 4000).await? != lhs {
        return Err("TUIC associations were not independent and stable".into());
    }
    // Give the fixture a full heartbeat interval to process that command.
    tokio::time::sleep(Duration::from_millis(75)).await;
    udp_exchange(&mut first, &b, pool, 17).await?;
    // Network changes route new flows to a fresh session without tearing down live relays.
    dialer.network_changed();
    let fresh = dialer.connect(&tcp, &target).await?;
    if fresh.send.local_addr() == tcp_stream.send.local_addr() {
        return Err("TUIC reused the retired connection after a network change".into());
    }
    tokio::try_join!(
        round_trip(fresh, pool, b"new"),
        round_trip(tcp_stream, pool, b"old"),
        udp_exchange(&mut second, &b, pool, 300),
    )?;
    Ok(())
}

pub(crate) async fn run() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    trust::server(dir)?;
    let address = free_udp_address().await?;
    let config = json!({
        "log":{"level":"info"},
        "inbounds":[{
            "type":"tuic", "listen":address.ip(), "listen_port":address.port(),
            "users":[{"uuid":UUID, "password":PASSWORD}],
            "tls":{"enabled":true,"alpn":["h3"],"certificate_path":dir.join("leaf.pem"),
                   "key_path":dir.join("leaf.key")}
        }],
        "outbounds":[{"type":"direct"}]
    });
    let _server = spawn(&sing_box_binary(), dir, "run", "udp server started", config).await?;
    let (echo, _closed) = echo().await?;
    let pool = BufPool::new(4 << 20);
    let mut options = json!({
        "server": address.ip(), "server_port":address.port(),
        "uuid":UUID, "password":PASSWORD, "heartbeat":"50ms",
        "tls":{"server_name":"naive.test","certificate_path":dir.join("ca.pem")}
    });
    for mode in ["native", "quic"] {
        options["udp_relay_mode"] = json!(mode);
        let dialer = client(&TuicFactory, &options, &pool)?;
        timeout(
            Duration::from_secs(12),
            check_relays(dialer.as_ref(), &pool, echo),
        )
        .await
        .map_err(|_| format!("TUIC {mode} relay timed out"))??;
        println!("TUIC {mode} — TCP, UDP, concurrent associations and session retirement passed");
    }
    let target = Target::Socket(echo);
    let tcp = flow(Network::Tcp, LOOPBACK.parse()?, target.clone());
    options["password"] = json!("wrong");
    let wrong = client(&TuicFactory, &options, &pool)?;
    // The peer does not acknowledge Authenticate, so refusal can happen on first I/O.
    if let Ok(stream) = wrong.connect(&tcp, &target).await
        && timeout(
            Duration::from_secs(5),
            round_trip(stream, &pool, b"must fail"),
        )
        .await?
        .is_ok()
    {
        return Err("TUIC accepted invalid credentials".into());
    }
    options["password"] = json!(PASSWORD);
    options["tls"] = json!({"server_name":"naive.test"});
    let untrusted = client(&TuicFactory, &options, &pool)?;
    if !matches!(untrusted.connect(&tcp,&target).await, Err(e) if e.kind == FlowErrorKind::Certificate)
    {
        return Err("TUIC did not reject the untrusted fixture certificate".into());
    }
    println!("TUIC — invalid credentials and untrusted certificate rejected");
    Ok(())
}
