//! Interop with sing-box's WireGuard endpoint: TCP and UDP from the
//! endpoint through sing-box to services on this machine, and a connection
//! sing-box opens (from its SOCKS5 inbound, routed to its WireGuard
//! endpoint) to the endpoint's address.
//!
//! Uses the sing-box that `cargo run -p rivulet-conformance -- fetch`
//! downloads (pinned, checked); only loopback and this machine's own LAN
//! address, no root. Only in the test VM:
//!
//! ```sh
//! cargo test -p rivulet-proto-wireguard --test sing_box -- --ignored
//! ```

mod common;

use common::{Offer, Sink, build, ctx, key_text, next};
use rivulet_core::{
    addr::Target,
    buf::BufPool,
    component::{Endpoint, FlowSink},
    datagram::Datagram,
    flow::Network,
    offer::AcceptReply,
    stream::Duplex,
};
use rivulet_wireguard::PrivateKey;
use serde_json::json;
use std::{
    future::poll_fn,
    io::{Read, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

fn fixtures() -> PathBuf {
    std::env::var_os("RIVULET_FIXTURES").map_or_else(
        || {
            Path::new(&std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo"))
                .join("../../../target/conformance/fixtures")
        },
        PathBuf::from,
    )
}

/// A child process killed when the test ends.
struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_tcp_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn free_udp_port() -> u16 {
    UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// This machine's address towards the outside (no packet is sent): sing-box
/// connects there for the endpoint, as loopback inside the tunnel would be
/// its own.
fn lan_address() -> Ipv4Addr {
    let socket = UdpSocket::bind("0.0.0.0:0").unwrap();
    socket.connect("192.0.2.1:9").unwrap();
    match socket.local_addr().unwrap().ip() {
        IpAddr::V4(ip) if !ip.is_loopback() => ip,
        other => panic!("no LAN address ({other})"),
    }
}

/// A SOCKS5 CONNECT through sing-box's mixed inbound.
fn socks_connect(proxy: SocketAddr, target: SocketAddr) -> std::io::Result<TcpStream> {
    let mut stream = TcpStream::connect(proxy)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.write_all(&[5, 1, 0])?;
    let mut reply = [0; 2];
    stream.read_exact(&mut reply)?;
    let IpAddr::V4(ip) = target.ip() else {
        unreachable!("IPv4 targets only")
    };
    let mut request = vec![5, 1, 0, 1];
    request.extend_from_slice(&ip.octets());
    request.extend_from_slice(&target.port().to_be_bytes());
    stream.write_all(&request)?;
    let mut answer = [0; 10];
    stream.read_exact(&mut answer)?;
    if answer[1] != 0 {
        return Err(std::io::Error::other(format!("SOCKS reply {}", answer[1])));
    }
    Ok(stream)
}

#[test]
#[ignore = "needs sing-box from rivulet-conformance fetch; run in the sandbox-linux VM"]
fn sing_box_wireguard() {
    let singbox = fixtures().join("sing-box");
    assert!(
        singbox.is_file(),
        "{} missing: run rivulet-conformance fetch",
        singbox.display()
    );
    let (theirs, ours) = (PrivateKey::generate(), PrivateKey::generate());
    let (wg_port, socks_port) = (free_udp_port(), free_tcp_port());
    let dir = tempfile::tempdir().unwrap();
    let config = json!({
        "log": {"level": "warn"},
        "endpoints": [{
            "type": "wireguard", "tag": "wg",
            "address": ["10.78.0.1/32"],
            "private_key": key_text(theirs.as_bytes()),
            "listen_port": wg_port,
            "peers": [{
                "public_key": key_text(&ours.public()),
                "allowed_ips": ["10.78.0.2/32"]
            }]
        }],
        "inbounds": [{"type": "mixed", "tag": "in", "listen": "127.0.0.1", "listen_port": socks_port}],
        "outbounds": [{"type": "direct", "tag": "direct"}],
        "route": {"rules": [{"inbound": ["in"], "outbound": "wg"}], "final": "direct"}
    });
    let path = dir.path().join("sing-box.json");
    std::fs::write(&path, serde_json::to_vec_pretty(&config).unwrap()).unwrap();
    let log = std::fs::File::create(dir.path().join("sing-box.log")).unwrap();
    let _singbox = Process(
        Command::new(&singbox)
            .args(["run", "-c"])
            .arg(&path)
            .arg("-D")
            .arg(dir.path())
            .stdin(Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .expect("sing-box starts"),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while TcpStream::connect(("127.0.0.1", socks_port)).is_err() {
        assert!(Instant::now() < deadline, "sing-box did not start");
        std::thread::sleep(Duration::from_millis(50));
    }

    // Services on this machine's LAN address, for sing-box's direct outbound.
    let lan = lan_address();
    let tcp = TcpListener::bind((lan, 0)).unwrap();
    let tcp_addr = tcp.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in tcp.incoming() {
            let mut stream = stream.unwrap();
            std::thread::spawn(move || {
                let mut buf = vec![0; 65536];
                loop {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => stream.write_all(&buf[..n]).unwrap(),
                    }
                }
            });
        }
    });
    let udp = UdpSocket::bind((lan, 0)).unwrap();
    let udp_addr = udp.local_addr().unwrap();
    std::thread::spawn(move || {
        let mut buf = [0; 2048];
        loop {
            let (n, from) = udp.recv_from(&mut buf).unwrap();
            udp.send_to(&buf[..n], from).unwrap();
        }
    });

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async move {
        let endpoint = build(
            "wg",
            json!({
                "address": ["10.78.0.2/32"],
                "private_key": key_text(ours.as_bytes()),
                "peers": [{
                    "address": "127.0.0.1", "port": wg_port,
                    "public_key": key_text(&theirs.public()),
                    "allowed_ips": ["0.0.0.0/0"],
                    "persistent_keepalive_interval": 25
                }]
            }),
        );
        exercise(
            endpoint,
            tcp_addr,
            udp_addr,
            SocketAddr::new(Ipv4Addr::LOCALHOST.into(), socks_port),
        )
        .await;
    });
}

async fn exercise(
    endpoint: Arc<dyn Endpoint>,
    tcp_addr: SocketAddr,
    udp_addr: SocketAddr,
    socks: SocketAddr,
) {
    let (tx, mut offers) = mpsc::unbounded_channel();
    let sink: Arc<dyn FlowSink> = Arc::new(Sink(tx));
    tokio::spawn({
        let endpoint = endpoint.clone();
        async move { endpoint.run(sink).await }
    });

    // TCP through sing-box to the service.
    let Duplex { mut recv, mut send } = tokio::time::timeout(
        Duration::from_secs(10),
        endpoint.connect(&ctx(Network::Tcp, tcp_addr), &Target::Socket(tcp_addr)),
    )
    .await
    .expect("connects in time")
    .expect("connects");
    let data: Vec<u8> = (0..4_000_000u32).map(|i| (i % 249) as u8).collect();
    let writer = {
        let data = data.clone();
        tokio::spawn(async move {
            let pool = BufPool::new(4 << 20);
            for chunk in data.chunks(16_384) {
                let mut buf = pool.allocate(0, chunk.len(), 0);
                buf.append(chunk);
                poll_fn(|cx| send.as_mut().poll_ready(cx)).await.unwrap();
                send.as_mut().start_send(buf).unwrap();
            }
            send
        })
    };
    let mut echoed = Vec::new();
    let read = async {
        while echoed.len() < data.len() {
            match poll_fn(|cx| recv.as_mut().poll_recv(cx)).await.unwrap() {
                Some(buf) => echoed.extend_from_slice(buf.as_slice()),
                None => break,
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(30), read)
        .await
        .expect("the echo completes");
    drop(writer.await.unwrap());
    assert!(
        echoed == data,
        "echoed {} of {} bytes",
        echoed.len(),
        data.len()
    );
    eprintln!("TCP: 4 MB echoed through sing-box");

    // UDP through sing-box.
    let pool = BufPool::new(1 << 20);
    let mut session = endpoint
        .open_datagrams(&ctx(Network::Udp, udp_addr))
        .await
        .unwrap();
    let mut answered = false;
    // The first datagram may race the handshake's completion on sing-box's
    // side; try a few times.
    for _ in 0..5 {
        let mut buf = pool.allocate(session.send.headroom(), 5, 0);
        buf.append(b"hello");
        poll_fn(|cx| session.send.as_mut().poll_ready(cx))
            .await
            .unwrap();
        session
            .send
            .as_mut()
            .start_send(Datagram {
                peer: Target::Socket(udp_addr),
                payload: buf,
            })
            .unwrap();
        if let Ok(echo) = tokio::time::timeout(
            Duration::from_secs(2),
            poll_fn(|cx| session.recv.as_mut().poll_recv(cx)),
        )
        .await
        {
            assert_eq!(echo.unwrap().unwrap().payload.as_slice(), b"hello");
            answered = true;
            break;
        }
    }
    assert!(answered, "no UDP answer through sing-box");
    eprintln!("UDP: echoed through sing-box");

    // sing-box connects to the endpoint's address (from its SOCKS5 inbound).
    let client = tokio::task::spawn_blocking(move || {
        let mut stream = socks_connect(socks, SocketAddr::new([10, 78, 0, 2].into(), 8000))
            .expect("SOCKS5 CONNECT through sing-box's WireGuard");
        let mut answer = [0; 5];
        stream.read_exact(&mut answer).unwrap();
        answer
    });
    let Offer::Stream(flow, offer) = next(&mut offers).await else {
        panic!("expected a stream");
    };
    assert!(flow.to_self);
    assert_eq!(flow.source.ip(), IpAddr::from([10, 78, 0, 1]));
    let Duplex { mut send, .. } = offer.accept(AcceptReply::new()).await.unwrap();
    let mut hello = pool.allocate(0, 5, 0);
    hello.append(b"hello");
    poll_fn(|cx| send.as_mut().poll_ready(cx)).await.unwrap();
    send.as_mut().start_send(hello).unwrap();
    poll_fn(|cx| send.as_mut().poll_flush(cx)).await.unwrap();
    assert_eq!(&client.await.unwrap(), b"hello");
    eprintln!("inbound: sing-box reached the endpoint");
}
