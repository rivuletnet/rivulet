//! Interop with the Linux kernel's WireGuard (`wireguard-tools`): TCP, UDP
//! and pings through the endpoint to services behind a kernel `wg0`, with a
//! pre-shared key, and a connection the kernel side opens to the endpoint.
//!
//! Needs root, the `wireguard` kernel module and `wg`; everything runs in a
//! network namespace of its own (`rwg-kernel`, deleted afterwards), on its
//! loopback. Only in the test VM:
//!
//! ```sh
//! cargo test -p rivulet-proto-wireguard --test kernel \
//!   --config 'target."cfg(all())".runner="sudo -E"' -- --ignored
//! ```
#![cfg(target_os = "linux")]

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
    net::{SocketAddr, TcpListener, TcpStream, UdpSocket},
    process::Command,
    sync::Arc,
    time::Duration,
};
use tokio::sync::mpsc;

const NS: &str = "rwg-kernel";
const KERNEL: [u8; 4] = [10, 77, 0, 1];
const OURS: [u8; 4] = [10, 77, 0, 2];

fn run(program: &str, args: &[&str]) {
    let status = Command::new(program).args(args).status().expect("runs");
    assert!(status.success(), "{program} {args:?}");
}

fn in_ns(args: &[&str]) {
    let mut all = vec!["netns", "exec", NS];
    all.extend_from_slice(args);
    run("ip", &all);
}

struct Namespace;
impl Drop for Namespace {
    fn drop(&mut self) {
        let _ = Command::new("ip").args(["netns", "del", NS]).status();
    }
}

#[test]
#[ignore = "needs root and kernel WireGuard (wireguard-tools); run in the sandbox-linux VM"]
fn kernel_wireguard() {
    let _ = Command::new("ip").args(["netns", "del", NS]).output();
    run("ip", &["netns", "add", NS]);
    let _namespace = Namespace;
    let kernel = PrivateKey::generate();
    let ours = PrivateKey::generate();
    let psk = [42u8; 32];
    let dir = tempfile::tempdir().unwrap();
    let key_file = dir.path().join("wg.key");
    let psk_file = dir.path().join("wg.psk");
    std::fs::write(&key_file, key_text(kernel.as_bytes())).unwrap();
    std::fs::write(&psk_file, key_text(&psk)).unwrap();
    in_ns(&["ip", "link", "set", "lo", "up"]);
    in_ns(&["ip", "link", "add", "wg0", "type", "wireguard"]);
    in_ns(&[
        "wg",
        "set",
        "wg0",
        "listen-port",
        "51820",
        "private-key",
        key_file.to_str().unwrap(),
        "peer",
        &key_text(&ours.public()),
        "preshared-key",
        psk_file.to_str().unwrap(),
        "allowed-ips",
        "10.77.0.2/32",
    ]);
    in_ns(&["ip", "addr", "add", "10.77.0.1/24", "dev", "wg0"]);
    in_ns(&["ip", "link", "set", "wg0", "up"]);

    let kernel_public = key_text(&kernel.public());
    let ours_private = key_text(ours.as_bytes());
    let psk_text = key_text(&psk);
    std::thread::spawn(move || {
        let netns = std::fs::File::open(format!("/run/netns/{NS}")).unwrap();
        rustix::thread::move_into_link_name_space(
            std::os::fd::AsFd::as_fd(&netns),
            Some(rustix::thread::LinkNameSpaceType::Network),
        )
        .unwrap();
        // Services behind the kernel's wg0.
        let tcp = TcpListener::bind(SocketAddr::new(KERNEL.into(), 7000)).unwrap();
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
        let udp = UdpSocket::bind(SocketAddr::new(KERNEL.into(), 7001)).unwrap();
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
                    "address": ["10.77.0.2/32"],
                    "private_key": ours_private,
                    "peers": [{
                        "address": "127.0.0.1", "port": 51820,
                        "public_key": kernel_public,
                        "pre_shared_key": psk_text,
                        "allowed_ips": ["10.77.0.0/24"]
                    }]
                }),
            );
            exercise(endpoint).await;
        });
    })
    .join()
    .expect("the test passes in the namespace");
}

async fn exercise(endpoint: Arc<dyn Endpoint>) {
    let (tx, mut offers) = mpsc::unbounded_channel();
    let sink: Arc<dyn FlowSink> = Arc::new(Sink(tx));
    tokio::spawn({
        let endpoint = endpoint.clone();
        async move { endpoint.run(sink).await }
    });

    // TCP to a service behind the kernel's interface.
    let target = SocketAddr::new(KERNEL.into(), 7000);
    let Duplex { mut recv, mut send } = tokio::time::timeout(
        Duration::from_secs(10),
        endpoint.connect(&ctx(Network::Tcp, target), &Target::Socket(target)),
    )
    .await
    .expect("connects in time")
    .expect("connects");
    let data: Vec<u8> = (0..4_000_000u32).map(|i| (i % 253) as u8).collect();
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
            poll_fn(|cx| send.as_mut().poll_close(cx)).await.unwrap();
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
    eprintln!("TCP: 4 MB echoed through kernel WireGuard");

    // UDP.
    let pool = BufPool::new(1 << 20);
    let target = SocketAddr::new(KERNEL.into(), 7001);
    let mut session = endpoint
        .open_datagrams(&ctx(Network::Udp, target))
        .await
        .unwrap();
    let mut buf = pool.allocate(session.send.headroom(), 5, 0);
    buf.append(b"hello");
    poll_fn(|cx| session.send.as_mut().poll_ready(cx))
        .await
        .unwrap();
    session
        .send
        .as_mut()
        .start_send(Datagram {
            peer: Target::Socket(target),
            payload: buf,
        })
        .unwrap();
    let echo = tokio::time::timeout(
        Duration::from_secs(5),
        poll_fn(|cx| session.recv.as_mut().poll_recv(cx)),
    )
    .await
    .expect("a UDP answer")
    .unwrap()
    .unwrap();
    assert_eq!(echo.payload.as_slice(), b"hello");
    eprintln!("UDP: echoed");

    // A ping to the kernel's address.
    let target = SocketAddr::new(KERNEL.into(), 0);
    let mut ping = endpoint
        .open_datagrams(&ctx(Network::Icmp, target))
        .await
        .unwrap();
    let mut request = pool.allocate(ping.send.headroom(), 8, 0);
    request.append(b"rivulet!");
    poll_fn(|cx| ping.send.as_mut().poll_ready(cx))
        .await
        .unwrap();
    ping.send
        .as_mut()
        .start_send(Datagram {
            peer: Target::Socket(target),
            payload: request,
        })
        .unwrap();
    let pong = tokio::time::timeout(
        Duration::from_secs(5),
        poll_fn(|cx| ping.recv.as_mut().poll_recv(cx)),
    )
    .await
    .expect("a pong")
    .unwrap()
    .unwrap();
    assert_eq!(pong.payload.as_slice(), b"rivulet!");
    eprintln!("ICMP: answered by the kernel");

    // The kernel side connects to the endpoint's address: a flow to itself.
    let client = tokio::task::spawn_blocking(|| {
        let mut stream = TcpStream::connect_timeout(
            &SocketAddr::new(OURS.into(), 8000),
            Duration::from_secs(10),
        )
        .expect("connects through wg0");
        let mut answer = [0; 5];
        stream.read_exact(&mut answer).unwrap();
        answer
    });
    let Offer::Stream(flow, offer) = next(&mut offers).await else {
        panic!("expected a stream");
    };
    assert!(flow.to_self);
    assert_eq!(flow.source.ip(), std::net::IpAddr::from(KERNEL));
    let Duplex { mut send, .. } = offer.accept(AcceptReply::new()).await.unwrap();
    let mut hello = pool.allocate(0, 5, 0);
    hello.append(b"hello");
    poll_fn(|cx| send.as_mut().poll_ready(cx)).await.unwrap();
    send.as_mut().start_send(hello).unwrap();
    poll_fn(|cx| send.as_mut().poll_flush(cx)).await.unwrap();
    assert_eq!(&client.await.unwrap(), b"hello");
    eprintln!("inbound: the kernel side reached the endpoint");
}
