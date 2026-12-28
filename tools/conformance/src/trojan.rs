//! Trojan client against real TLS servers on loopback.
use crate::{
    Result,
    fetch::xray_binary,
    h2::trust,
    interop::{
        echo,
        fixture::{client, spawn},
        greeter, pattern, recv_exact, round_trip,
    },
    transport::{client_tls, sing_box_binary, xray_tls},
    vless::{flow, udp_exchange},
};
use rivulet_core::{addr::Target, buf::BufPool, component::Dialer, flow::Network};
use rivulet_proto_trojan::TrojanFactory;
use serde_json::json;
use std::time::Duration;
use tokio::{
    net::{TcpListener, UdpSocket},
    time::timeout,
};

const LOOPBACK: &str = "127.0.0.1:0";
const PASSWORD: &str = "trojan-loopback";

async fn check(dialer: &dyn Dialer, pool: &BufPool) -> Result<()> {
    let (address, _closed) = echo().await?;
    let target = Target::Socket(address);
    let tcp = flow(Network::Tcp, LOOPBACK.parse()?, target.clone());
    let udp = flow(
        Network::Udp,
        LOOPBACK.parse()?,
        Target::Socket("0.0.0.0:0".parse()?),
    );
    let (tcp_stream, mut packets) =
        tokio::try_join!(dialer.connect(&tcp, &target), dialer.open_datagrams(&udp))?;
    let a = UdpSocket::bind(LOOPBACK).await?;
    let b = UdpSocket::bind(LOOPBACK).await?;
    let data = pattern(37, 256 << 10);
    let (stream, _) = tokio::try_join!(
        round_trip(tcp_stream, pool, &data),
        udp_exchange(&mut packets, &a, pool, 5)
    )?;
    udp_exchange(&mut packets, &b, pool, 4095).await?;
    udp_exchange(&mut packets, &a, pool, 37).await?;
    round_trip(stream, pool, b"after udp").await?;
    let target = Target::Socket(greeter().await?);
    let flow = flow(Network::Tcp, LOOPBACK.parse()?, target.clone());
    let mut greeting = dialer.connect(&flow, &target).await?;
    if recv_exact(&mut greeting.recv, 3).await? != b"bye" {
        return Err("Trojan did not preserve server-first data".into());
    }
    Ok(())
}

pub(crate) async fn run() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    trust::server(dir)?;
    let pool = BufPool::new(4 << 20);
    for server in ["xray", "xray-grpc", "xray-xhttp", "sing-box", "sing-box-ws"] {
        let addr = TcpListener::bind(LOOPBACK).await?.local_addr()?;
        let mut options = json!({
            "server":addr.ip(), "server_port":addr.port(),
            "password":PASSWORD,"tls":client_tls(dir)
        });
        let (binary, config) = if server.starts_with("xray") {
            let mut stream =
                json!({"network":"raw","security":"tls","tlsSettings":xray_tls(dir,&["http/1.1"])});
            match server {
                "xray-grpc" => {
                    stream["network"] = json!("grpc");
                    stream["tlsSettings"] = xray_tls(dir, &["h2"]);
                    stream["grpcSettings"] = json!({"serviceName":"Test"});
                    options["transport"] = json!({"type":"grpc","service_name":"Test"});
                }
                "xray-xhttp" => {
                    stream["network"] = json!("xhttp");
                    stream["tlsSettings"] = xray_tls(dir, &["h2"]);
                    stream["xhttpSettings"] = json!({"path":"/edge","mode":"stream-one"});
                    options["transport"] =
                        json!({"type":"xhttp","path":"/edge","mode":"stream-one"});
                }
                _ => {}
            }
            (
                xray_binary(),
                json!({
                    "log":{"loglevel":"info"},
                    "inbounds":[{
                        "protocol":"trojan","listen":addr.ip(),"port":addr.port(),
                        "settings":{"users":[{"password":PASSWORD}]},
                        "streamSettings":stream
                    }],
                    "outbounds":[{"protocol":"freedom","settings":{"finalRules":[
                        {"action":"allow","ip":["127.0.0.0/8","::1/128"]},
                        {"action":"block","blockDelay":"0"}
                    ]}}]
                }),
            )
        } else {
            let mut inbound = json!({
                "type":"trojan","listen":addr.ip(), "listen_port":addr.port(),
                "users":[{"password":PASSWORD}],
                "tls":{"enabled":true,"alpn":["http/1.1"],"certificate_path":dir.join("leaf.pem"),
                       "key_path":dir.join("leaf.key")},
                "multiplex":{"enabled":true}
            });
            if server == "sing-box-ws" {
                let transport = json!({"type":"ws","path":"/test"});
                inbound["transport"] = transport.clone();
                options["transport"] = transport;
            }
            (
                sing_box_binary(),
                json!({
                    "log":{"level":"info"}, "inbounds":[inbound], "outbounds":[{"type":"direct"}]
                }),
            )
        };
        let _server = spawn(&binary, dir, "run", "started", config).await?;
        let modes: &[&str] = if server == "sing-box" {
            &["plain", "h2mux", "smux", "yamux"]
        } else {
            &["plain"]
        };
        for mode in modes {
            if *mode != "plain" {
                options["multiplex"] = json!({"enabled":true,"protocol":mode,"max_connections":1});
            }
            let dialer = client(&TrojanFactory, &options, &pool)?;
            timeout(Duration::from_secs(12), check(dialer.as_ref(), &pool))
                .await
                .map_err(|_| format!("{server} Trojan {mode} timed out"))?
                .map_err(|e| format!("{server} Trojan {mode}: {e}"))?;
            println!("{server} Trojan {mode} — TCP, multi-target UDP and server-first data passed");
        }
    }
    Ok(())
}
