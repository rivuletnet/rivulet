//! Two `wireguard` endpoints talking over loopback: TCP, UDP and pings from
//! one to the other's address, arriving as flows of the other's inbound.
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
use rivulet_wireguard::{PrivateKey, PublicKey};
use serde_json::json;
use std::{
    future::poll_fn,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::sync::mpsc;

fn free_port() -> u16 {
    std::net::UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// A dials B; B listens on a fixed port and learns where A is from A's
/// first handshake.
fn pair() -> (Arc<dyn Endpoint>, Arc<dyn Endpoint>) {
    let (a, b) = (PrivateKey::generate(), PrivateKey::generate());
    let port = free_port();
    let psk = key_text(&[9; 32]);
    let a_end = build(
        "wg-a",
        json!({
            "address": ["10.9.0.1/32"],
            "private_key": key_text(a.as_bytes()),
            "peers": [{
                "address": "127.0.0.1", "port": port,
                "public_key": PublicKey::of(&b).to_string(),
                "pre_shared_key": psk,
                "allowed_ips": ["10.9.0.2/32"]
            }]
        }),
    );
    let b_end = build(
        "wg-b",
        json!({
            "address": ["10.9.0.2/32"],
            "private_key": key_text(b.as_bytes()),
            "listen_port": port,
            "peers": [{
                "public_key": PublicKey::of(&a).to_string(),
                "pre_shared_key": psk,
                "allowed_ips": ["10.9.0.1/32"]
            }]
        }),
    );
    (a_end, b_end)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tcp_udp_and_pings_between_two_endpoints() {
    let (a, b) = pair();
    let (tx, mut offers) = mpsc::unbounded_channel();
    let sink: Arc<dyn FlowSink> = Arc::new(Sink(tx));
    tokio::spawn({
        let b = b.clone();
        async move { b.run(sink).await }
    });

    // TCP to B's own address: B hands it to the engine as to itself.
    let target = SocketAddr::new([10, 9, 0, 2].into(), 7);
    let connect = {
        let a = a.clone();
        tokio::spawn(async move {
            let ctx = ctx(Network::Tcp, target);
            a.connect(&ctx, &Target::Socket(target)).await
        })
    };
    let Offer::Stream(flow, offer) = next(&mut offers).await else {
        panic!("expected a stream");
    };
    assert_eq!(flow.source.ip(), IpAddr::from([10, 9, 0, 1]));
    assert!(flow.to_self, "to B's own address");
    assert_eq!(
        *flow.original_target(),
        Target::Socket(SocketAddr::new([127, 0, 0, 1].into(), 7))
    );
    let Duplex { mut recv, mut send } = offer.accept(AcceptReply::new()).await.unwrap();
    let Duplex {
        recv: mut a_recv,
        send: mut a_send,
    } = tokio::time::timeout(Duration::from_secs(10), connect)
        .await
        .unwrap()
        .unwrap()
        .expect("connected");
    // Enough to need many segments each way.
    let data: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    let writer = {
        let data = data.clone();
        tokio::spawn(async move {
            let pool = BufPool::new(4 << 20);
            for chunk in data.chunks(16_384) {
                let mut buf = pool.allocate(0, chunk.len(), 0);
                buf.append(chunk);
                poll_fn(|cx| a_send.as_mut().poll_ready(cx)).await.unwrap();
                a_send.as_mut().start_send(buf).unwrap();
            }
            poll_fn(|cx| a_send.as_mut().poll_close(cx)).await.unwrap();
            a_send
        })
    };
    // B echoes.
    tokio::spawn(async move {
        while let Ok(Some(buf)) = poll_fn(|cx| recv.as_mut().poll_recv(cx)).await {
            poll_fn(|cx| send.as_mut().poll_ready(cx)).await.unwrap();
            send.as_mut().start_send(buf).unwrap();
        }
        let _ = poll_fn(|cx| send.as_mut().poll_close(cx)).await;
    });
    let mut echoed = Vec::new();
    let read = async {
        while let Some(buf) = poll_fn(|cx| a_recv.as_mut().poll_recv(cx)).await.unwrap() {
            echoed.extend_from_slice(buf.as_slice());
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

    // UDP to elsewhere behind B: a flow of B's inbound with its destination.
    let elsewhere = SocketAddr::new([10, 9, 0, 2].into(), 53);
    let mut session = a
        .open_datagrams(&ctx(Network::Udp, elsewhere))
        .await
        .unwrap();
    let pool = BufPool::new(1 << 20);
    let mut buf = pool.allocate(session.send.headroom(), 5, 0);
    buf.append(b"query");
    poll_fn(|cx| session.send.as_mut().poll_ready(cx))
        .await
        .unwrap();
    session
        .send
        .as_mut()
        .start_send(Datagram {
            peer: Target::Socket(elsewhere),
            payload: buf,
        })
        .unwrap();
    let Offer::Datagram(flow, offer) = next(&mut offers).await else {
        panic!("expected datagrams");
    };
    assert_eq!(flow.network, Network::Udp);
    let mut b_session = offer.accept(AcceptReply::new()).await.unwrap();
    let got = poll_fn(|cx| b_session.recv.as_mut().poll_recv(cx))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got.payload.as_slice(), b"query");
    let mut reply = pool.allocate(b_session.send.headroom(), 6, 0);
    reply.append(b"answer");
    poll_fn(|cx| b_session.send.as_mut().poll_ready(cx))
        .await
        .unwrap();
    b_session
        .send
        .as_mut()
        .start_send(Datagram {
            peer: got.peer,
            payload: reply,
        })
        .unwrap();
    let answer = tokio::time::timeout(
        Duration::from_secs(5),
        poll_fn(|cx| session.recv.as_mut().poll_recv(cx)),
    )
    .await
    .unwrap()
    .unwrap()
    .unwrap();
    assert_eq!(answer.payload.as_slice(), b"answer");
    assert_eq!(answer.peer, Target::Socket(elsewhere));

    // A ping to B's address is answered by B itself.
    assert!(a.carries_icmp());
    let b_addr = SocketAddr::new([10, 9, 0, 2].into(), 0);
    let mut ping = a.open_datagrams(&ctx(Network::Icmp, b_addr)).await.unwrap();
    let mut request = pool.allocate(ping.send.headroom(), 4, 0);
    request.append(b"ping");
    poll_fn(|cx| ping.send.as_mut().poll_ready(cx))
        .await
        .unwrap();
    ping.send
        .as_mut()
        .start_send(Datagram {
            peer: Target::Socket(b_addr),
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
    assert_eq!(pong.payload.as_slice(), b"ping");

    // A's status: the port the system chose for it, and B shook hands
    // and carried the traffic. It is published at most once a second.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let status = a.status().expect("a status");
    assert_ne!(status["listen_port"].as_u64().unwrap_or(0), 0, "{status}");
    let peer = &status["peers"][0];
    assert_eq!(peer["online"], true, "{status}");
    assert!(peer["rx_bytes"].as_u64().unwrap() > 3_000_000, "{status}");
    assert!(peer["tx_bytes"].as_u64().unwrap() > 3_000_000, "{status}");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn failed_udp_rebinds_and_sends_a_new_handshake() {
    let remote = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let peer = remote.local_addr().unwrap();
    let (opened, mut sockets) = mpsc::unbounded_channel();
    let (report, mut failures) = mpsc::unbounded_channel();
    let policy = rivulet_transport::EgressPolicy {
        protect: Some(Arc::new(move |fd| {
            opened.send(fd.try_clone_to_owned()?).unwrap();
            Ok(())
        })),
        failure: Some(Arc::new(move |role| {
            report.send(role).unwrap();
        })),
        ..Default::default()
    };
    let port = free_port();
    let endpoint = common::build_with(
        "wg",
        json!({
            "address": ["10.9.0.1/32"],
            "listen_port": port,
            "private_key": key_text(PrivateKey::generate().as_bytes()),
            "peers": [{"address": "127.0.0.1", "port": peer.port(),
                "public_key": PublicKey::of(&PrivateKey::generate()).to_string(),
                "allowed_ips": ["10.9.0.2/32"]}]
        }),
        Arc::new(policy),
    );
    // The binder opens v4 first. Hold no descriptor from the original pair
    // when the endpoint needs its fixed port back.
    let udp = std::net::UdpSocket::from(sockets.try_recv().unwrap());
    udp.connect(peer).unwrap();
    rustix::net::shutdown(udp, rustix::net::Shutdown::Write).unwrap();
    while sockets.try_recv().is_ok() {}
    let target = SocketAddr::new([10, 9, 0, 2].into(), 7);
    let attempt = tokio::spawn(async move {
        endpoint
            .connect(&ctx(Network::Tcp, target), &Target::Socket(target))
            .await
    });
    tokio::time::timeout(Duration::from_secs(12), async {
        assert_eq!(failures.recv().await, Some("wireguard.udp"));
        let mut packet = [0; 256];
        let (length, from) = remote.recv_from(&mut packet).await.unwrap();
        assert_eq!(from.port(), port);
        assert_eq!(length, 148);
        assert_eq!(packet[..4], [1, 0, 0, 0]);
    })
    .await
    .expect("a fresh socket should transmit a handshake");
    attempt.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wrong_preshared_key_never_connects() {
    let (a, b) = (PrivateKey::generate(), PrivateKey::generate());
    let port = free_port();
    let a_end = build(
        "wg-a",
        json!({
            "address": ["10.9.0.1/32"],
            "private_key": key_text(a.as_bytes()),
            "peers": [{"address": "127.0.0.1", "port": port,
                "public_key": PublicKey::of(&b).to_string(),
                "pre_shared_key": key_text(&[1; 32]),
                "allowed_ips": ["10.9.0.2/32"]}]
        }),
    );
    let _b_end = build(
        "wg-b",
        json!({
            "address": ["10.9.0.2/32"],
            "private_key": key_text(b.as_bytes()),
            "listen_port": port,
            "peers": [{"public_key": PublicKey::of(&a).to_string(),
                "pre_shared_key": key_text(&[2; 32]),
                "allowed_ips": ["10.9.0.1/32"]}]
        }),
    );
    let target = SocketAddr::new([10, 9, 0, 2].into(), 7);
    let attempt = tokio::time::timeout(
        Duration::from_secs(3),
        a_end.connect(&ctx(Network::Tcp, target), &Target::Socket(target)),
    )
    .await;
    assert!(attempt.is_err() || attempt.unwrap().is_err());
}
