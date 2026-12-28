//! Exercise both HTTP versions against Xray CONNECT-IP and TrustTunnel Endpoint.
mod fixture;

use crate::{
    Result,
    h2::trust,
    interop::{
        close, echo,
        fixture::{client, free_udp_address},
        pattern, recv_exact, round_trip, send_all,
    },
    vless::{flow, udp_exchange_target},
};
use fixture::{PASSWORD, Peer, USER};
use rivulet_core::{
    addr::Target,
    buf::BufPool,
    component::{Dialer, OutboundFactory},
    error::FlowErrorKind,
    flow::{Milestone, Network, TimingObserver},
};
use rivulet_proto_masque::MasqueFactory;
use rivulet_proto_trusttunnel::TrustTunnelFactory;
use serde_json::json;
use std::{
    fs,
    net::{IpAddr, SocketAddr},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, UdpSocket},
    time::timeout,
};

const CASES: [(&str, Peer, bool); 4] = [
    ("masque-h2", Peer::Xray, false),
    ("masque-h3", Peer::Xray, true),
    ("trusttunnel-h2", Peer::TrustTunnel, false),
    ("trusttunnel-h3", Peer::TrustTunnel, true),
];
const LOOPBACK: &str = "127.0.0.1:0";

// HTTP/2 streams do not expose the pooled socket's local address. Check
// the new dial through the same flow observation used by the engine.
#[derive(Default)]
struct Connected(AtomicBool);

impl TimingObserver for Connected {
    fn reached(&self, point: Milestone) {
        if point == Milestone::Connected {
            self.0.store(true, Ordering::Relaxed);
        }
    }
    fn reused(&self, _: Option<Duration>) {}
    fn node_rtt(&self, _: Duration) {}
}

async fn tcp6(peer: Peer, dialer: &dyn Dialer, pool: &BufPool, response: &[u8]) -> Result<()> {
    let listener = TcpListener::bind("[::1]:0").await?;
    let target = peer.target(listener.local_addr()?);
    let tcp = flow(Network::Tcp, LOOPBACK.parse()?, target.clone());
    tokio::try_join!(
        async {
            let (mut stream, _) = listener.accept().await?;
            let mut data = [0; 4];
            stream.read_exact(&mut data).await?;
            stream.write_all(response).await?;
            stream.shutdown().await?;
            let mut last = [0u8];
            timeout(Duration::from_secs(4), stream.read(&mut last))
                .await
                .map_err(|_| "target still waiting for FIN after download")??;
            Result::Ok(())
        },
        async {
            let mut stream = dialer.connect(&tcp, &target).await?;
            send_all(&mut stream.send, pool, b"IPv6").await?;
            let reply = timeout(
                Duration::from_secs(8),
                recv_exact(&mut stream.recv, response.len()),
            )
            .await
            .map_err(|_| "client stalled while receiving download")??;
            if reply != response {
                return Err("incorrect download".into());
            }
            close(&mut stream).await?;
            Result::Ok(())
        },
    )?;
    Ok(())
}

async fn relays(peer: Peer, dialer: &dyn Dialer, pool: &BufPool, target: &Target) -> Result<()> {
    // Build payloads before sending the first packet. Pattern generation
    // must not stall polling of the other flows in the same task.
    let download = pattern(
        3,
        if matches!(peer, Peer::TrustTunnel) {
            24 << 20
        } else {
            256 << 10
        },
    );
    let bytes = pattern(1, 256 << 10);
    let mut tcp = flow(Network::Tcp, LOOPBACK.parse()?, target.clone());
    let v4 = UdpSocket::bind(LOOPBACK).await?;
    let v6 = UdpSocket::bind(match peer {
        Peer::Xray => "[::1]:0",
        Peer::TrustTunnel => LOOPBACK,
    })
    .await?;
    let mut v6_addr = v6.local_addr()?;
    if let IpAddr::V4(ip) = v6_addr.ip() {
        // TrustTunnel decodes ::/96 as IPv4, including ::1. Use a nonzero
        // prefix to exercise the 16-byte path without leaving loopback.
        v6_addr.set_ip(ip.to_ipv6_mapped().into());
    }
    let dest = peer.target(v4.local_addr()?);
    let udp = flow(Network::Udp, LOOPBACK.parse()?, dest.clone());
    let (stream, mut first, mut second) = tokio::try_join!(
        dialer.connect(&tcp, target),
        dialer.open_datagrams(&udp),
        dialer.open_datagrams(&udp),
    )?;
    // 1252 and 1232 bytes plus UDP and IP headers fill the 1280-byte tunnel.
    let (stream, a, ()) = tokio::try_join!(
        round_trip(stream, pool, &bytes),
        async {
            timeout(
                Duration::from_secs(5),
                udp_exchange_target(&mut first, &v4, dest.clone(), pool, 1252),
            )
            .await
            .map_err(|_| "missing concurrent UDP echo")?
        },
        tcp6(peer, dialer, pool, &download),
    )?;
    let b = udp_exchange_target(&mut second, &v4, dest.clone(), pool, 5).await?;
    if a == b {
        return Err("two UDP associations used the same source port".into());
    }
    udp_exchange_target(&mut first, &v6, peer.target(v6_addr), pool, 1232).await?;

    // A new connection must work after retirement, without breaking live relays.
    dialer.network_changed();
    let connected = Arc::new(Connected::default());
    let observer: Arc<dyn TimingObserver> = connected.clone();
    tcp.timing = Some(Arc::downgrade(&observer));
    let fresh = dialer.connect(&tcp, target).await?;
    if !connected.0.load(Ordering::Relaxed) {
        return Err("expected a fresh tunnel after a network change".into());
    }
    let (mut old, _, c) = tokio::try_join!(
        round_trip(stream, pool, b"previous session"),
        round_trip(fresh, pool, b"fresh session"),
        udp_exchange_target(&mut first, &v4, dest, pool, 500),
    )?;
    // An echo alone misses a tunnel that forwards bytes but hangs after FIN.
    close(&mut old).await?;
    if timeout(
        Duration::from_secs(3),
        std::future::poll_fn(|cx| old.recv.as_mut().poll_recv(cx)),
    )
    .await
    .map_err(|_| "TCP tunnel did not finish after client shutdown")??
    .is_some()
    {
        return Err("unexpected data after final echo".into());
    }
    if a != c {
        return Err("source port changed within a live UDP association".into());
    }
    Ok(())
}

async fn exercise(peer: Peer, quic: bool, dir: &Path, echo: SocketAddr) -> Result<()> {
    let address = if quic {
        free_udp_address().await?
    } else {
        TcpListener::bind(LOOPBACK).await?.local_addr()?
    };
    let _server = peer.start(dir, address, quic).await?;
    let factory: &dyn OutboundFactory = match peer {
        Peer::Xray => &MasqueFactory,
        Peer::TrustTunnel => &TrustTunnelFactory,
    };
    let mut options = json!({
        "server": address.ip(), "server_port": address.port(), "quic": quic,
        "username": USER, "password": PASSWORD,
        "tls": {"server_name": "naive.test", "certificate_path": dir.join("ca.pem")}
    });
    let pool = BufPool::new(4 << 20);
    let target = peer.target(echo);
    let dialer = client(factory, &options, &pool)?;
    relays(peer, dialer.as_ref(), &pool, &target).await?;

    let tcp = flow(Network::Tcp, LOOPBACK.parse()?, target.clone());
    let mut wrong = options.clone();
    wrong["password"] = json!("incorrect");
    options["tls"] = json!({"server_name": "naive.test"});
    for (kind, bad) in [
        (FlowErrorKind::Auth, wrong),
        (FlowErrorKind::Certificate, options),
    ] {
        let invalid = client(factory, &bad, &pool)?;
        match invalid.connect(&tcp, &target).await {
            Err(error) if error.kind == kind => (),
            Err(error) => return Err(format!("expected {kind:?}, got {error}").into()),
            Ok(_) => return Err(format!("tunnel opened despite expected {kind:?} failure").into()),
        }
    }
    Ok(())
}

pub(crate) async fn run(names: &[String]) -> Result<()> {
    for name in names {
        if !CASES.iter().any(|(case, _, _)| name == case) {
            return Err(format!("unknown HTTP tunnel case {name}").into());
        }
    }
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    trust::server(dir)?;
    let (echo, _closed) = echo().await?;
    let mut failed = false;
    for (name, peer, quic) in CASES {
        if !names.is_empty() && !names.iter().any(|n| n == name) {
            continue;
        }
        let result = timeout(Duration::from_secs(25), exercise(peer, quic, dir, echo))
            .await
            .unwrap_or_else(|_| Err("timed out".into()));
        match result {
            Ok(()) => println!(
                "{name}: dual-stack TCP, download, shutdown, independent UDP associations, network change, authentication and TLS checks passed"
            ),
            Err(e) => {
                let log = fs::read_to_string(dir.join("server.log")).unwrap_or_default();
                eprintln!("{name}: {e}\n{log}");
                failed = true;
            }
        }
    }
    if failed {
        return Err("HTTP tunnel interop failed".into());
    }
    Ok(())
}
