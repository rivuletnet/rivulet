//! Linux device tests. They create real interfaces and need root, so they are
//! ignored by default; run them inside the Linux test VM (see the tun device
//! brief):
//!
//! ```sh
//! cargo test -p rivulet-tun --test linux \
//!     --config 'target."cfg(all())".runner="sudo -E"' -- --ignored --skip non_root
//! ```
#![cfg(target_os = "linux")]

mod common;

use common::*;
use rivulet_core::packet::{ChecksumOffload, Gso, GsoKind, Offload, PacketQueue};
use rivulet_tun::{Error, Tun, TunConfig};
use rustix::event::PollFlags;
use std::{
    collections::HashSet,
    io::{self, Read, Write},
    net::{SocketAddr, TcpStream, UdpSocket},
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

#[test]
#[ignore = "needs root; run in the Linux test VM"]
fn create_configure_and_remove() {
    let name = format!("rvt{}", std::process::id() % 100_000);
    let mut config = config(&["10.201.0.1/24", "fd00:201::1/64"]);
    config.name = Some(name.clone());
    config.mtu = 1400;
    let tun = Tun::open(&config).unwrap();
    assert_eq!(tun.name(), name);
    assert!(interface_exists(&name));
    let sys =
        |file: &str| std::fs::read_to_string(format!("/sys/class/net/{name}/{file}")).unwrap();
    assert_eq!(sys("mtu").trim(), "1400");
    let flags = u32::from_str_radix(sys("flags").trim().trim_start_matches("0x"), 16).unwrap();
    assert_ne!(flags & libc::IFF_UP as u32, 0, "interface is up");
    let addrs = String::from_utf8(
        Command::new("ip")
            .args(["addr", "show", "dev", &name])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert!(addrs.contains("10.201.0.1/24"), "{addrs}");
    assert!(addrs.contains("fd00:201::1/64"), "{addrs}");
    assert!(!addrs.contains("tentative"), "{addrs}");

    // The same name again is refused instead of attaching.
    assert!(matches!(Tun::open(&config), Err(Error::AlreadyExists(_))));

    drop(tun);
    assert!(gone(&name), "interface removed on close");
}

#[test]
#[ignore = "needs root; run in the Linux test VM"]
fn udp_to_the_peer_arrives_as_an_ip_packet() {
    for vnet_hdr in [false, true] {
        let mut config = config(&["10.202.0.1/24", "fd00:202::1/64"]);
        config.vnet_hdr = vnet_hdr;
        let tun = Tun::open(&config).unwrap();
        let mut queue = tun.queue(0, &pool()).unwrap();
        for (local, peer) in [
            ("10.202.0.1:0", "10.202.0.2:9999"),
            ("[fd00:202::1]:0", "[fd00:202::2]:9999"),
        ] {
            let socket = UdpSocket::bind(addr(local)).unwrap();
            let from = socket.local_addr().unwrap();
            socket.send_to(b"hello tun", addr(peer)).unwrap();
            let got = recv_until(&mut queue, SECOND, |p| {
                parse(p.buf.as_slice()).is_some_and(|ip| ip.proto == 17 && ip.dst_port() == 9999)
            })
            .unwrap_or_else(|| panic!("no packet for {peer} (vnet_hdr {vnet_hdr})"));
            let ip = parse(got.buf.as_slice()).unwrap();
            assert_eq!(ip.src, from.ip());
            assert_eq!(ip.dst, addr(peer).ip());
            assert_eq!(ip.src_port(), from.port());
            assert_eq!(ip.udp_payload(), b"hello tun");
            assert!(got.buf.headroom() >= config.headroom);
            assert!(got.offload.gso.is_none());
            if !vnet_hdr {
                assert_eq!(got.offload, Offload::none());
            }
        }
    }
}

#[test]
#[ignore = "needs root; run in the Linux test VM"]
fn written_packet_reaches_a_kernel_socket() {
    for vnet_hdr in [false, true] {
        let mut config = config(&["10.203.0.1/24", "fd00:203::1/64"]);
        config.vnet_hdr = vnet_hdr;
        let tun = Tun::open(&config).unwrap();
        let mut queue = tun.queue(0, &pool()).unwrap();
        for (local, peer) in [
            ("10.203.0.1:0", "10.203.0.2:4000"),
            ("[fd00:203::1]:0", "[fd00:203::2]:4000"),
        ] {
            let socket = UdpSocket::bind(addr(local)).unwrap();
            socket.set_read_timeout(Some(SECOND)).unwrap();
            let to = socket.local_addr().unwrap();
            let bytes = udp(addr(peer), to, b"from the stack");
            send_all(&mut queue, vec![packet(&pool(), &bytes, Offload::none())]);
            let mut buf = [0u8; 64];
            let (n, from) = socket
                .recv_from(&mut buf)
                .unwrap_or_else(|e| panic!("no datagram from {peer} (vnet_hdr {vnet_hdr}): {e}"));
            assert_eq!(&buf[..n], b"from the stack");
            assert_eq!(from, addr(peer));
        }
    }
}

#[test]
#[ignore = "needs root; run in the Linux test VM"]
fn packet_with_a_tail_reaches_a_kernel_socket() {
    for vnet_hdr in [false, true] {
        let mut config = config(&["10.219.0.1/24", "fd00:219::1/64"]);
        config.vnet_hdr = vnet_hdr;
        let tun = Tun::open(&config).unwrap();
        let mut queue = tun.queue(0, &pool()).unwrap();
        for (local, peer, header) in [
            ("10.219.0.1:0", "10.219.0.2:4000", 28),
            ("[fd00:219::1]:0", "[fd00:219::2]:4000", 48),
        ] {
            let socket = UdpSocket::bind(addr(local)).unwrap();
            socket.set_read_timeout(Some(SECOND)).unwrap();
            let to = socket.local_addr().unwrap();
            let mut bytes = udp(addr(peer), to, b"headers here, payload in the tail");
            let mut packets = vec![split_packet(&pool(), &bytes, header, Offload::none())];
            if vnet_hdr {
                // The device finishes a checksum that covers the tail.
                let offload = Offload::none().with_checksum(leave_checksum_partial(&mut bytes, 6));
                packets.push(split_packet(&pool(), &bytes, header, offload));
            }
            let sent = packets.len();
            send_all(&mut queue, packets);
            for _ in 0..sent {
                let mut buf = [0u8; 64];
                let n = socket.recv(&mut buf).unwrap_or_else(|e| {
                    panic!("no datagram from {peer} (vnet_hdr {vnet_hdr}): {e}")
                });
                assert_eq!(&buf[..n], b"headers here, payload in the tail");
            }
        }
    }
}

#[test]
#[ignore = "needs root; run in the Linux test VM"]
fn checksum_offload_on_send() {
    let tun = Tun::open(&config(&["10.204.0.1/24"])).unwrap();
    assert!(tun.offload().checksum);
    let mut queue = tun.queue(0, &pool()).unwrap();
    let socket = UdpSocket::bind(addr("10.204.0.1:0")).unwrap();
    socket.set_read_timeout(Some(SECOND)).unwrap();
    let mut bytes = udp(
        addr("10.204.0.2:4000"),
        socket.local_addr().unwrap(),
        b"partial",
    );
    let offload = Offload::none().with_checksum(leave_checksum_partial(&mut bytes, 6));
    send_all(&mut queue, vec![packet(&pool(), &bytes, offload)]);
    let mut buf = [0u8; 64];
    let n = socket
        .recv(&mut buf)
        .expect("kernel completed the checksum");
    assert_eq!(&buf[..n], b"partial");
}

#[test]
#[ignore = "needs root; run in the Linux test VM"]
fn vnet_hdr_delivers_tcp_super_packets() {
    let tun = Tun::open(&config(&["10.205.0.1/24"])).unwrap();
    let caps = tun.offload();
    assert!(caps.tcp_gso && caps.checksum, "{caps:?}");
    assert_eq!(caps.max_packet, 65535);
    let mut queue = tun.queue(0, &pool()).unwrap();
    let peer = addr("10.205.0.2:80");
    let connect = std::thread::spawn(move || TcpStream::connect_timeout(&peer, 5 * SECOND));

    let syn = recv_until(&mut queue, 2 * SECOND, |p| {
        parse(p.buf.as_slice()).is_some_and(|ip| ip.proto == 6 && ip.tcp_flags() & TCP_SYN != 0)
    })
    .expect("SYN");
    let ip = parse(syn.buf.as_slice()).unwrap();
    let client = SocketAddr::new(ip.src, ip.src_port());
    let client_isn = ip.tcp_seq();
    // MSS 1460, NOP, window scale 7.
    let options = [2, 4, 0x05, 0xb4, 1, 3, 3, 7];
    let syn_ack = tcp(
        peer,
        client,
        1000,
        client_isn.wrapping_add(1),
        TCP_SYN | TCP_ACK,
        65535,
        &options,
        &[],
    );
    send_all(&mut queue, vec![packet(&pool(), &syn_ack, Offload::none())]);
    let mut stream = connect.join().unwrap().expect("handshake completed");
    // Nothing is acknowledged, so write only what the send buffer takes.
    stream.set_nonblocking(true).unwrap();
    let written = stream.write(&vec![7u8; 100_000]).unwrap();
    assert!(written > 1460 * 2, "wrote {written}");

    let data = recv_until(&mut queue, 2 * SECOND, |p| p.offload.gso.is_some())
        .expect("a segmentation offload packet");
    let gso = data.offload.gso.unwrap();
    assert_eq!(gso.kind, GsoKind::TcpV4);
    assert_eq!(gso.segment_size, 1460);
    assert_eq!(gso.header_len, 40);
    assert_eq!(
        data.offload.checksum,
        Some(ChecksumOffload {
            start: 20,
            offset: 16
        })
    );
    let len = data.buf.as_slice().len();
    assert!(len > 1500, "super-packet of {len} bytes");
    let ip = parse(data.buf.as_slice()).unwrap();
    assert_eq!(ip.transport.len(), len - 20);
    assert!(ip.transport[ip.tcp_header_len()..].iter().all(|&b| b == 7));

    // The other direction: a super-packet with a partial checksum, which the
    // kernel takes as one segment or splits by segment size.
    let mut segment = tcp(
        peer,
        client,
        1001,
        client_isn.wrapping_add(1),
        TCP_ACK,
        65535,
        &[],
        &[9u8; 4000],
    );
    let checksum = leave_checksum_partial(&mut segment, 16);
    let offload = Offload::none().with_checksum(checksum).with_gso(Gso {
        kind: GsoKind::TcpV4,
        header_len: 40,
        segment_size: 1000,
    });
    send_all(&mut queue, vec![packet(&pool(), &segment, offload)]);
    assert_eq!(queue.dropped(), 0);
    stream.set_nonblocking(false).unwrap();
    stream.set_read_timeout(Some(SECOND)).unwrap();
    let mut received = Vec::new();
    let mut buf = [0u8; 8192];
    while received.len() < 4000 {
        let n = stream.read(&mut buf).expect("data from the super-packet");
        assert!(n > 0, "connection closed");
        received.extend_from_slice(&buf[..n]);
    }
    assert_eq!(received, vec![9u8; 4000]);
}

#[test]
#[ignore = "needs root; run in the Linux test VM"]
fn multi_queue_spreads_flows_across_descriptors() {
    let mut config = config(&["10.206.0.1/24"]);
    config.queues = 4;
    let tun = Tun::open(&config).unwrap();
    let mut queues = tun.queues(&pool());
    assert_eq!(queues.len(), 4);
    let flows = 64;
    for i in 0..flows {
        let socket = UdpSocket::bind(addr("10.206.0.1:0")).unwrap();
        socket.send_to(&[i as u8], addr("10.206.0.2:7000")).unwrap();
    }
    let mut seen = HashSet::new();
    let mut busy = HashSet::new();
    let deadline = Instant::now() + 2 * SECOND;
    while seen.len() < flows && Instant::now() < deadline {
        for (index, queue) in queues.iter_mut().enumerate() {
            let mut out = Vec::new();
            if queue.try_recv(&mut out, 64).is_ok() {
                for p in &out {
                    if let Some(ip) = parse(p.buf.as_slice())
                        && ip.proto == 17
                        && ip.dst_port() == 7000
                    {
                        seen.insert(ip.udp_payload()[0]);
                        busy.insert(index);
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(seen.len(), flows, "every flow arrived once");
    assert!(busy.len() >= 2, "flows landed on queues {busy:?}");
}

#[test]
#[ignore = "needs root; run in the Linux test VM"]
fn full_device_reports_would_block_then_writable() {
    let mut config = config(&["10.207.0.1/24"]);
    // Room for about one packet in flight.
    config.send_buffer = Some(4096);
    let tun = Tun::open(&config).unwrap();
    // Write from CPU 0 and steer received packets to the other CPUs with RPS,
    // so a written packet waits in a remote backlog while still charged to
    // the descriptor's send buffer.
    let cpus = std::thread::available_parallelism().unwrap().get();
    assert!(cpus >= 2, "needs two CPUs");
    let mut only_first = rustix::thread::CpuSet::new();
    only_first.set(0);
    rustix::thread::sched_setaffinity(None, &only_first).unwrap();
    let mask = ((1u64 << cpus.min(63)) - 1) & !1;
    std::fs::write(
        format!("/sys/class/net/{}/queues/rx-0/rps_cpus", tun.name()),
        format!("{mask:x}"),
    )
    .unwrap();
    let mut queue = tun.queue(0, &pool()).unwrap();
    let socket = UdpSocket::bind(addr("10.207.0.1:0")).unwrap();
    let bytes = udp(
        addr("10.207.0.2:4000"),
        socket.local_addr().unwrap(),
        &[0u8; 1400],
    );
    let p = pool();
    let mut blocked = false;
    for _ in 0..100_000 {
        let mut batch: Vec<_> = (0..8)
            .map(|_| packet(&p, &bytes, Offload::none()))
            .collect();
        match queue.try_send(&mut batch) {
            Ok(n) if n < 8 => {
                // Stopped early on a full device; the next call reports it.
                let err = queue.try_send(&mut batch);
                if matches!(&err, Err(e) if e.kind() == io::ErrorKind::WouldBlock) {
                    blocked = true;
                    break;
                }
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                blocked = true;
                break;
            }
            Err(e) => panic!("{e}"),
        }
    }
    assert!(blocked, "the device never filled up");
    assert!(
        wait(&queue, PollFlags::OUT, SECOND),
        "writable again after draining"
    );
    let mut one = vec![packet(&p, &bytes, Offload::none())];
    assert_eq!(queue.try_send(&mut one).unwrap(), 1);
}

#[test]
#[ignore = "needs root; run in the Linux test VM"]
fn malformed_offload_is_dropped_and_counted() {
    let mut config = config(&["10.208.0.1/24"]);
    config.vnet_hdr = false;
    let tun = Tun::open(&config).unwrap();
    let mut queue = tun.queue(0, &pool()).unwrap();
    let bytes = udp(addr("10.208.0.2:1"), addr("10.208.0.1:2"), b"x");
    let offload = Offload::none().with_checksum(ChecksumOffload {
        start: 20,
        offset: 6,
    });
    let mut batch = vec![
        packet(&pool(), &bytes, offload),
        packet(&pool(), &bytes, Offload::none()),
    ];
    assert_eq!(queue.try_send(&mut batch).unwrap(), 2);
    assert!(batch.is_empty());
    assert_eq!(queue.dropped(), 1);
}

#[test]
#[ignore = "needs root; run in the Linux test VM"]
fn handoff_keeps_the_interface() {
    let tun = Tun::open(&config(&["10.209.0.1/24"])).unwrap();
    let name = tun.name().to_owned();
    let old = tun.queue(0, &pool()).unwrap();
    let shared = tun.clone();
    drop(tun);
    drop(old);
    assert!(interface_exists(&name), "a clone keeps the interface");
    let mut new = shared.queue(0, &pool()).unwrap();
    drop(shared);
    assert!(interface_exists(&name), "a queue keeps the interface");
    let socket = UdpSocket::bind(addr("10.209.0.1:0")).unwrap();
    socket.send_to(b"after", addr("10.209.0.2:9")).unwrap();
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
    let mut config = config(&["10.210.0.1/24"]);
    config.queues = 2;
    let tun = Tun::open(&config).unwrap();
    println!("NAME={}", tun.name());
    io::stdout().flush().unwrap();
    std::thread::sleep(Duration::from_secs(30));
}

#[test]
#[ignore = "needs root; run in the Linux test VM"]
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
#[ignore = "run as a non-root user in the test VM"]
fn non_root_gets_a_clear_error() {
    assert!(
        !rustix::process::geteuid().is_root(),
        "run this one without root"
    );
    let err = Tun::open(&TunConfig::default()).unwrap_err();
    assert!(matches!(err, Error::PermissionDenied { .. }), "{err:?}");
    assert!(err.to_string().contains("requires root"), "{err}");
}
