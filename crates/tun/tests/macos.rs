//! macOS device tests. They create real `utun` interfaces and need root, so
//! they are ignored by default. **Never run them on a machine in daily use**:
//! run them inside the macOS test VM (see the tun device brief):
//!
//! ```sh
//! cargo test -p rivulet-tun --test macos \
//!     --config 'target."cfg(all())".runner="sudo -E"' -- --ignored --skip non_root
//! ```
#![cfg(target_os = "macos")]

mod common;

use common::*;
use rivulet_core::packet::{ChecksumOffload, Offload, PacketQueue};
use rivulet_tun::{Error, Tun, TunConfig};
use std::{
    io::{self, Write},
    net::{SocketAddr, UdpSocket},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const SECOND: Duration = Duration::from_secs(1);

fn config(addresses: &[&str]) -> TunConfig {
    let mut config = TunConfig::default();
    config.addresses = addresses.iter().map(|a| a.parse().unwrap()).collect();
    config
}

fn addr(s: &str) -> SocketAddr {
    s.parse().unwrap()
}

fn ifconfig(name: &str) -> String {
    let out = Command::new("ifconfig").arg(name).output().unwrap();
    String::from_utf8(out.stdout).unwrap()
}

#[test]
#[ignore = "needs root; run in the macOS test VM"]
fn create_configure_and_remove() {
    let mut config = config(&["10.211.0.1/24", "fd00:211::1/64"]);
    config.mtu = 1400;
    let tun = Tun::open(&config).unwrap();
    let name = tun.name().to_owned();
    assert!(name.starts_with("utun"), "{name}");
    let info = ifconfig(&name);
    assert!(info.contains("mtu 1400"), "{info}");
    assert!(info.contains("<UP,"), "{info}");
    assert!(info.contains("inet 10.211.0.1"), "{info}");
    assert!(info.contains("netmask 0xffffff00"), "{info}");
    assert!(info.contains("inet6 fd00:211::1 prefixlen 64"), "{info}");
    assert!(!info.contains("tentative"), "{info}");
    // The IPv4 subnet is routed to the interface, as on Linux.
    let routes = Command::new("netstat")
        .args(["-rn", "-f", "inet"])
        .output()
        .unwrap();
    let routes = String::from_utf8(routes.stdout).unwrap();
    assert!(
        routes
            .lines()
            .any(|l| l.starts_with("10.211/24 ") && l.trim_end().ends_with(&name)),
        "{routes}"
    );

    // Asking for the same unit again is refused.
    let mut again = TunConfig::default();
    again.name = Some(name.clone());
    assert!(matches!(Tun::open(&again), Err(Error::AlreadyExists(_))));

    drop(tun);
    assert!(gone(&name), "interface removed on close");

    // A specific unit can be requested once it is free.
    let tun = Tun::open(&again).unwrap();
    assert_eq!(tun.name(), name);
}

#[test]
#[ignore = "needs root; run in the macOS test VM"]
fn udp_to_the_peer_arrives_as_an_ip_packet() {
    let tun = Tun::open(&config(&["10.212.0.1/24", "fd00:212::1/64"])).unwrap();
    assert_eq!(tun.offload().max_packet, 1500);
    assert!(!tun.offload().tcp_gso && !tun.offload().checksum);
    let mut queue = tun.queue(0, &pool()).unwrap();
    for (local, peer) in [
        ("10.212.0.1:0", "10.212.0.2:9999"),
        ("[fd00:212::1]:0", "[fd00:212::2]:9999"),
    ] {
        let socket = UdpSocket::bind(addr(local)).unwrap();
        let from = socket.local_addr().unwrap();
        socket.send_to(b"hello utun", addr(peer)).unwrap();
        let got = recv_until(&mut queue, SECOND, |p| {
            parse(p.buf.as_slice()).is_some_and(|ip| ip.proto == 17 && ip.dst_port() == 9999)
        })
        .unwrap_or_else(|| panic!("no packet for {peer}"));
        let ip = parse(got.buf.as_slice()).unwrap();
        assert_eq!(ip.src, from.ip());
        assert_eq!(ip.dst, addr(peer).ip());
        assert_eq!(ip.udp_payload(), b"hello utun");
        assert_eq!(got.offload, Offload::none());
        assert!(got.buf.headroom() >= TunConfig::default().headroom);
    }
}

#[test]
#[ignore = "needs root; run in the macOS test VM"]
fn written_packet_reaches_a_kernel_socket() {
    let tun = Tun::open(&config(&["10.213.0.1/24", "fd00:213::1/64"])).unwrap();
    let mut queue = tun.queue(0, &pool()).unwrap();
    for (local, peer) in [
        ("10.213.0.1:0", "10.213.0.2:4000"),
        ("[fd00:213::1]:0", "[fd00:213::2]:4000"),
    ] {
        let socket = UdpSocket::bind(addr(local)).unwrap();
        socket.set_read_timeout(Some(SECOND)).unwrap();
        let to = socket.local_addr().unwrap();
        let bytes = udp(addr(peer), to, b"from the stack");
        send_all(&mut queue, vec![packet(&pool(), &bytes, Offload::none())]);
        let mut buf = [0u8; 64];
        let (n, from) = socket.recv_from(&mut buf).expect("datagram delivered");
        assert_eq!(&buf[..n], b"from the stack");
        assert_eq!(from, addr(peer));
    }
}

#[test]
#[ignore = "needs root; run in the macOS test VM"]
fn platform_descriptor_exchanges_packets_and_keeps_the_original_open() {
    let tun = Tun::open(&config(&["10.218.0.1/24"])).unwrap();
    let (_, mut fds) = tun.hand_over().unwrap();
    let platform = Tun::from_utun_fd(fds.pop().unwrap(), 1500).unwrap();
    assert!(platform.is_platform());
    assert_eq!(platform.name(), tun.name());
    assert_eq!(platform.index(), tun.index());
    assert!(platform.hand_over().is_err());
    let mut queue = platform.queue(0, &pool()).unwrap();
    let socket = UdpSocket::bind(addr("10.218.0.1:0")).unwrap();
    socket.set_read_timeout(Some(SECOND)).unwrap();
    let local = socket.local_addr().unwrap();
    let peer = addr("10.218.0.2:7000");
    socket.send_to(b"to the peer", peer).unwrap();
    let got = recv_until(&mut queue, SECOND, |p| {
        parse(p.buf.as_slice()).is_some_and(|ip| ip.proto == 17 && ip.dst_port() == peer.port())
    })
    .expect("packet received on the duplicate");
    let packet_in = parse(got.buf.as_slice()).unwrap();
    assert_eq!(packet_in.udp_payload(), b"to the peer");
    let packet_out = udp(peer, local, b"from the peer");
    send_all(
        &mut queue,
        vec![packet(&pool(), &packet_out, Offload::none())],
    );
    let mut received = [0u8; 64];
    let (n, from) = socket.recv_from(&mut received).unwrap();
    assert_eq!(from, peer);
    assert_eq!(&received[..n], b"from the peer");
    drop(queue);
    drop(platform);
    assert!(interface_exists(tun.name()));
}

#[test]
#[ignore = "needs root; run in the macOS test VM"]
fn packets_with_tails_mix_with_plain_ones_in_a_batch() {
    let tun = Tun::open(&config(&["10.218.0.1/24", "fd00:218::1/64"])).unwrap();
    let mut queue = tun.queue(0, &pool()).unwrap();
    for (local, peer, header) in [
        ("10.218.0.1:0", "10.218.0.2:4000", 28),
        ("[fd00:218::1]:0", "[fd00:218::2]:4000", 48),
    ] {
        let socket = UdpSocket::bind(addr(local)).unwrap();
        socket.set_read_timeout(Some(SECOND)).unwrap();
        let to = socket.local_addr().unwrap();
        let mut packets = Vec::new();
        for i in 0..8u8 {
            let payload = [i; 100];
            let bytes = udp(addr(peer), to, &payload);
            packets.push(if i % 2 == 0 {
                split_packet(&pool(), &bytes, header, Offload::none())
            } else {
                packet(&pool(), &bytes, Offload::none())
            });
        }
        send_all(&mut queue, packets);
        let mut seen = Vec::new();
        for _ in 0..8 {
            let mut buf = [0u8; 128];
            let n = socket.recv(&mut buf).expect("datagram delivered");
            assert_eq!(n, 100);
            seen.push(buf[0]);
        }
        seen.sort_unstable();
        assert_eq!(seen, (0..8).collect::<Vec<u8>>());
    }
}

#[test]
#[ignore = "needs root; run in the macOS test VM"]
fn batches_move_many_packets_per_call() {
    let mut config = config(&["10.214.0.1/24"]);
    config.mtu = 9000;
    let tun = Tun::open(&config).unwrap();
    let mut queue = tun.queue(0, &pool()).unwrap();

    // Receive: a burst of datagrams comes back in fewer calls than packets.
    let socket = UdpSocket::bind(addr("10.214.0.1:0")).unwrap();
    let burst = 200;
    for i in 0..burst {
        socket
            .send_to(&[i as u8; 100], addr("10.214.0.2:7000"))
            .unwrap();
    }
    let mut got = 0;
    let mut calls = 0;
    let deadline = Instant::now() + 2 * SECOND;
    while got < burst && Instant::now() < deadline {
        let mut out = Vec::new();
        match queue.try_recv(&mut out, 64) {
            Ok(_) => {
                calls += 1;
                got += out
                    .iter()
                    .filter(|p| {
                        parse(p.buf.as_slice())
                            .is_some_and(|ip| ip.proto == 17 && ip.dst_port() == 7000)
                    })
                    .count();
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                wait(
                    &queue,
                    rustix::event::PollFlags::IN,
                    Duration::from_millis(50),
                );
            }
            Err(e) => panic!("{e}"),
        }
    }
    assert_eq!(got, burst);
    assert!(calls < burst, "{calls} calls for {burst} packets");

    // Send: small and large frames (above 4 KiB) in one batch.
    let sink = UdpSocket::bind(addr("10.214.0.1:0")).unwrap();
    sink.set_read_timeout(Some(SECOND)).unwrap();
    let to = sink.local_addr().unwrap();
    let p = pool();
    let batch: Vec<_> = (0..64u8)
        .map(|i| {
            let size = if i.is_multiple_of(2) { 200 } else { 8000 };
            packet(
                &p,
                &udp(addr("10.214.0.2:4000"), to, &vec![i; size]),
                Offload::none(),
            )
        })
        .collect();
    send_all(&mut queue, batch);
    let mut buf = vec![0u8; 9000];
    for _ in 0..64 {
        let n = sink.recv(&mut buf).expect("all 64 datagrams delivered");
        let i = buf[0];
        assert_eq!(n, if i.is_multiple_of(2) { 200 } else { 8000 });
    }
    assert_eq!(queue.dropped(), 0);
}

#[test]
#[ignore = "needs root; run in the macOS test VM"]
fn sustained_writes_are_paced_without_overflow() {
    let tun = Tun::open(&config(&["10.215.0.1/24"])).unwrap();
    let mut queue = tun.queue(0, &pool()).unwrap();
    let sink = UdpSocket::bind(addr("10.215.0.1:0")).unwrap();
    let bytes = udp(
        addr("10.215.0.2:4000"),
        sink.local_addr().unwrap(),
        &[0u8; 1400],
    );
    let p = pool();
    let total = 50_000;
    let mut sent = 0;
    let mut held_back = 0;
    let deadline = Instant::now() + 30 * SECOND;
    while sent < total {
        assert!(Instant::now() < deadline, "only {sent} sent");
        let mut batch: Vec<_> = (0..64)
            .map(|_| packet(&p, &bytes, Offload::none()))
            .collect();
        match queue.try_send(&mut batch) {
            Ok(n) => sent += n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                held_back += 1;
                match queue.send_retry_after() {
                    Some(delay) => std::thread::sleep(delay),
                    None => {
                        wait(
                            &queue,
                            rustix::event::PollFlags::OUT,
                            Duration::from_millis(10),
                        );
                    }
                }
            }
            Err(e) => panic!("{e}"),
        }
    }
    // An overflow would show up as dropped (and leak kernel memory).
    assert_eq!(queue.dropped(), 0, "held back {held_back} times");
}

#[test]
#[ignore = "needs root; run in the macOS test VM"]
fn offload_requests_are_dropped() {
    let tun = Tun::open(&config(&["10.216.0.1/24"])).unwrap();
    let mut queue = tun.queue(0, &pool()).unwrap();
    let bytes = udp(addr("10.216.0.2:1"), addr("10.216.0.1:2"), b"x");
    let offload = Offload::none().with_checksum(ChecksumOffload {
        start: 20,
        offset: 6,
    });
    let mut batch = vec![
        packet(&pool(), &bytes, Offload::none()),
        packet(&pool(), &bytes, offload),
        packet(&pool(), &[0x10, 0, 0, 0], Offload::none()),
        packet(&pool(), &bytes, Offload::none()),
    ];
    assert_eq!(queue.try_send(&mut batch).unwrap(), 4);
    assert_eq!(queue.dropped(), 2);
}

#[test]
#[ignore = "needs root; run in the macOS test VM"]
fn handoff_keeps_the_interface() {
    let tun = Tun::open(&config(&["10.217.0.1/24"])).unwrap();
    let name = tun.name().to_owned();
    let old = tun.queue(0, &pool()).unwrap();
    let shared = tun.clone();
    drop(tun);
    drop(old);
    assert!(interface_exists(&name), "a clone keeps the interface");
    let mut new = shared.queue(0, &pool()).unwrap();
    drop(shared);
    assert!(interface_exists(&name), "a queue keeps the interface");
    let socket = UdpSocket::bind(addr("10.217.0.1:0")).unwrap();
    socket.send_to(b"after", addr("10.217.0.2:9")).unwrap();
    assert!(
        recv_until(&mut new, SECOND, |p| {
            parse(p.buf.as_slice()).is_some_and(|ip| ip.proto == 17 && ip.dst_port() == 9)
        })
        .is_some()
    );
    drop(new);
    assert!(gone(&name));
}

const CHILD_ENV: &str = "RIVULET_TUN_TEST_CHILD";

/// Runs in a child process: opens a device, prints its name, then waits to be
/// killed.
#[test]
#[ignore = "helper for abnormal_exit_leaves_no_interface"]
fn child_holds_a_device() {
    if std::env::var_os(CHILD_ENV).is_none() {
        return;
    }
    let tun = Tun::open(&config(&["10.218.0.1/24"])).unwrap();
    println!("NAME={}", tun.name());
    io::stdout().flush().unwrap();
    std::thread::sleep(Duration::from_secs(30));
}

#[test]
#[ignore = "needs root; run in the macOS test VM"]
fn abnormal_exit_leaves_no_interface() {
    use std::io::{BufRead, BufReader};
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "child_holds_a_device",
            "--nocapture",
        ])
        .env(CHILD_ENV, "1")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut name = None;
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        if let Some(n) = line.unwrap().strip_prefix("NAME=") {
            name = Some(n.to_owned());
            break;
        }
    }
    let name = name.expect("child opened a device");
    assert!(interface_exists(&name));
    child.kill().unwrap(); // SIGKILL: no destructors run.
    child.wait().unwrap();
    assert!(gone(&name), "{name} left behind");
}

#[test]
#[ignore = "run as a non-root user in the macOS test VM"]
fn non_root_gets_a_clear_error() {
    assert!(
        !rustix::process::geteuid().is_root(),
        "run this one without root"
    );
    let err = Tun::open(&TunConfig::default()).unwrap_err();
    assert!(matches!(err, Error::PermissionDenied { .. }), "{err:?}");
    assert!(err.to_string().contains("requires root"), "{err}");
}
