//! VMess client interoperability on loopback with the pinned upstream servers.
use crate::{
    Result,
    fetch::{v2ray_binary, xray_binary},
    h2::trust,
    interop::{
        close, echo,
        fixture::{client, spawn},
        greeter, pattern, recv_exact, round_trip, send_all,
    },
    transport::{client_tls, sing_box_binary},
    vless::{flow, udp_round_trip},
};
use boring::sha::Sha256;
use rivulet_core::{addr::Target, buf::BufPool, flow::Network};
use rivulet_proto_vmess::VmessFactory;
use serde_json::{Value, json};
use std::{future::poll_fn, path::Path, time::Duration};
use tokio::{net::TcpListener, process::Child, time::timeout};

const UUID: &str = "2812ab37-f389-4e57-9560-0714ae0ba5c9";
const LOOPBACK: &str = "127.0.0.1:0";

#[derive(Clone, Copy, PartialEq)]
enum Server {
    V2Ray,
    Xray,
    SingBox,
}

async fn start(dir: &Path, server: Server) -> Result<(Child, Value)> {
    let port = TcpListener::bind(LOOPBACK).await?.local_addr()?.port();
    let mut options = json!({"server":"127.0.0.1","server_port":port,"uuid":UUID});
    let (binary, config) = if server == Server::V2Ray {
        (
            v2ray_binary(),
            json!({
                "log": {"loglevel":"info"},
                "inbounds":[{"protocol":"vmess","listen":"127.0.0.1","port":port,
                    "settings":{"clients":[{"id":UUID}]}}],
                "outbounds":[{"protocol":"freedom"}]
            }),
        )
    } else if server == Server::Xray {
        (
            xray_binary(),
            json!({
                "log": {"loglevel":"info"},
                "inbounds":[{"protocol":"vmess","listen":"127.0.0.1","port":port,
                    "settings":{"clients":[{"id":UUID}]}}],
                "outbounds":[{"protocol":"freedom","settings":{"finalRules":[
                    {"action":"allow","ip":["127.0.0.0/8","::1/128"]},
                    {"action":"block","blockDelay":"0"}
                ]}}]
            }),
        )
    } else {
        trust::server(dir)?;
        options["tls"] = json!(client_tls(dir));
        options["transport"] = json!({"type":"ws","path":"/vmess"});
        (
            sing_box_binary(),
            json!({
                "log":{"level":"info"},
                "inbounds":[{"type":"vmess","listen":"127.0.0.1","listen_port":port,
                    "users":[{"uuid":UUID}],"multiplex":{"enabled":true},
                    "transport":options["transport"],
                    "tls":{"enabled":true,"certificate_path":dir.join("leaf.pem"),"key_path":dir.join("leaf.key")}
                }],
                "outbounds":[{"type":"direct"}]
            }),
        )
    };
    let child = spawn(&binary, dir, "run", "started", config).await?;
    Ok((child, options))
}

async fn check(options: &Value, datagram: usize) -> Result<()> {
    let pool = BufPool::new(8 << 20);
    let dialer = client(&VmessFactory, options, &pool)?;
    let (echo, _ended) = echo().await?;
    let target = Target::Socket(echo);
    let tcp = flow(Network::Tcp, LOOPBACK.parse()?, target.clone());
    let transfer = async |seed| {
        let stream = dialer.connect(&tcp, &target).await?;
        let mut stream = round_trip(stream, &pool, &pattern(seed, (256 << 10) + 1)).await?;
        close(&mut stream).await
    };
    tokio::try_join!(
        transfer(11),
        transfer(29),
        udp_round_trip(dialer.as_ref(), &pool, datagram)
    )?;
    let greet = Target::Socket(greeter().await?);
    let read_first = flow(Network::Tcp, LOOPBACK.parse()?, greet.clone());
    let mut stream = dialer.connect(&read_first, &greet).await?;
    if recv_exact(&mut stream.recv, 3).await? != b"bye" {
        return Err("VMess server-first payload differed".into());
    }
    Ok(())
}

pub(crate) async fn run() -> Result<()> {
    for (name, server) in [
        ("v2ray", Server::V2Ray),
        ("xray", Server::Xray),
        ("sing-box", Server::SingBox),
    ] {
        let dir = tempfile::tempdir()?;
        let (_child, base) = start(dir.path(), server).await?;
        let mut cases = vec![
            ("aes", json!({"security":"aes-128-gcm"})),
            (
                "chacha-padding",
                json!({"security":"chacha20-poly1305","global_padding":true}),
            ),
        ];
        if server != Server::V2Ray {
            cases.push(("xudp", json!({"packet_encoding":"xudp"})));
        }
        if server == Server::SingBox {
            // Xray no longer accepts plaintext VMess payloads.
            cases.extend([
                ("none", json!({"security":"none"})),
                ("zero", json!({"security":"zero"})),
            ]);
            for protocol in ["h2mux", "smux", "yamux"] {
                cases.push((
                    protocol,
                    json!({"multiplex":{"enabled":true,"protocol":protocol,"max_connections":1}}),
                ));
            }
        }
        // V2Ray's buffers hold 2 KiB, and a datagram has to fit in one.
        let datagram = if server == Server::V2Ray { 1400 } else { 4095 };
        for (case, mut options) in cases {
            options
                .as_object_mut()
                .unwrap()
                .extend(base.as_object().unwrap().clone());
            timeout(Duration::from_secs(12), check(&options, datagram))
                .await
                .map_err(|_| format!("{name} VMess {case} timed out"))?
                .map_err(|e| format!("{name} VMess {case}: {e}"))?;
            println!("{name} VMess {case}: concurrent TCP, UDP and server-first data passed");
        }
    }
    Ok(())
}

/// Sends more on one connection, and gets it back, than the 16-bit record
/// counter of the protocol counts.
pub(crate) async fn long() -> Result<()> {
    const BYTES: usize = 1536 << 20;
    for (name, server) in [
        ("v2ray", Server::V2Ray),
        ("xray", Server::Xray),
        ("sing-box", Server::SingBox),
    ] {
        let dir = tempfile::tempdir()?;
        let (_child, base) = start(dir.path(), server).await?;
        for security in ["aes-128-gcm", "chacha20-poly1305"] {
            let mut options = base.clone();
            options["security"] = json!(security);
            options["global_padding"] = json!(true);
            let started = std::time::Instant::now();
            let (records, digest) =
                timeout(Duration::from_secs(300), there_and_back(&options, BYTES))
                    .await
                    .map_err(|_| format!("{name} {security} timed out"))?
                    .map_err(|e| format!("{name} {security}: {e}"))?;
            println!(
                "{name} {security}: {} MiB each way in {:?}, {records} pieces received, SHA-256 {digest}",
                BYTES >> 20,
                started.elapsed(),
            );
        }
    }
    Ok(())
}

/// How many pieces came back, and the hash of all, the same both ways.
async fn there_and_back(options: &Value, bytes: usize) -> Result<(usize, String)> {
    let pool = BufPool::new(8 << 20);
    let dialer = client(&VmessFactory, options, &pool)?;
    let (echo, _ended) = echo().await?;
    let target = Target::Socket(echo);
    let flow = flow(Network::Tcp, LOOPBACK.parse()?, target.clone());
    let mut stream = dialer.connect(&flow, &target).await?;
    let (send, recv) = (&mut stream.send, &mut stream.recv);
    let sending = async {
        let mut hash = Sha256::new();
        let mut block = pattern(7, 1 << 20);
        for n in 0..bytes >> 20 {
            // No two blocks are the same.
            block[..8].copy_from_slice(&(n as u64).to_le_bytes());
            hash.update(&block);
            send_all(send, &pool, &block).await?;
        }
        Result::Ok(hash.finish())
    };
    let receiving = async {
        let mut hash = Sha256::new();
        let (mut got, mut pieces) = (0, 0);
        while got < bytes {
            let Some(buf) = poll_fn(|cx| recv.as_mut().poll_recv(cx)).await? else {
                return Err(format!("the connection ended after {got} bytes").into());
            };
            hash.update(buf.as_slice());
            got += buf.as_slice().len();
            pieces += 1;
        }
        Result::Ok((pieces, hash.finish()))
    };
    let (sent, (pieces, received)) = tokio::try_join!(sending, receiving)?;
    if sent != received {
        return Err("what came back differs".into());
    }
    Ok((pieces, hex::encode(received)))
}
