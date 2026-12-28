//! UDP through the whole stack: application -> memory device -> stack ->
//! `DatagramOffer` -> session, and back.
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    datagram::{Datagram, DatagramSession},
    error::{FlowError, FlowErrorKind},
    offer::{AcceptReply, DatagramOffer},
    packet::{Gso, GsoKind, Offload, OffloadCaps, Packet},
};
use rivulet_netstack::{
    checksum,
    mem::{self, MemConfig, MemQueue},
    stack::{Offer, Stack, StackConfig},
    udp::{UdpConfig, UdpOffer},
    wire::{
        ChecksumMode, IcmpPacket, IpPacket, IpProtocol, IpRepr, TcpFlags, TcpOptions, TcpRepr,
        UdpDatagram, UdpRepr, icmpv4, icmpv6,
    },
};
use std::{future::poll_fn, net::SocketAddr, sync::mpsc, time::Duration};

const WAIT: Duration = Duration::from_secs(2);

struct Harness {
    app: MemQueue,
    offers: mpsc::Receiver<UdpOffer>,
    stack: Option<Stack<MemQueue>>,
    rt: tokio::runtime::Runtime,
    pool: BufPool,
}
impl Harness {
    fn new(device: MemConfig, config: StackConfig) -> Self {
        let (stack_end, app) = mem::pair(device).unwrap();
        let (tx, offers) = mpsc::channel();
        let stack = Stack::spawn(
            stack_end,
            move |offer| {
                if let Offer::Udp(offer) = offer {
                    tx.send(offer).unwrap()
                }
            },
            config,
        )
        .unwrap();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        Self {
            app,
            offers,
            stack: Some(stack),
            rt,
            pool: BufPool::new(16 << 20),
        }
    }
    fn simple() -> Self {
        Self::new(MemConfig::default(), StackConfig::default())
    }
    fn stack(&self) -> &Stack<MemQueue> {
        self.stack.as_ref().unwrap()
    }
    /// The application sends a UDP datagram.
    fn send(&mut self, from: SocketAddr, to: SocketAddr, payload: &[u8]) {
        let packet = self.udp_packet(from, to, payload, Offload::none());
        self.app.send(packet).unwrap();
    }
    fn udp_packet(
        &self,
        from: SocketAddr,
        to: SocketAddr,
        payload: &[u8],
        offload: Offload,
    ) -> Packet {
        let mut buf = self.pool.allocate(64, payload.len(), 0);
        buf.append(payload);
        UdpRepr {
            src_port: from.port(),
            dst_port: to.port(),
        }
        .emit(
            &IpRepr::new(from.ip(), to.ip()),
            &mut buf,
            ChecksumMode::Compute,
        )
        .unwrap();
        Packet::new(buf, offload)
    }
    fn offer(&self) -> UdpOffer {
        self.offers.recv_timeout(WAIT).expect("an offer")
    }
    fn no_offer(&self) {
        assert!(
            self.offers.recv_timeout(Duration::from_millis(50)).is_err(),
            "unexpected offer"
        );
    }
    fn accept(&self, offer: UdpOffer) -> DatagramSession {
        self.rt
            .block_on(Box::new(offer).accept(AcceptReply::new()))
            .unwrap()
    }
    fn recv(&self, session: &mut DatagramSession) -> Option<Datagram> {
        self.rt.block_on(async {
            tokio::time::timeout(WAIT, poll_fn(|cx| session.recv.as_mut().poll_recv(cx)))
                .await
                .expect("recv timed out")
                .unwrap()
        })
    }
    fn reply(&self, session: &mut DatagramSession, peer: Target, payload: &[u8]) {
        let headroom = session.send.headroom();
        let mut buf = self.pool.allocate(headroom, payload.len(), 0);
        buf.append(payload);
        let send = &mut session.send;
        self.rt.block_on(async {
            poll_fn(|cx| send.as_mut().poll_ready(cx)).await.unwrap();
            send.as_mut()
                .start_send(Datagram { peer, payload: buf })
                .unwrap();
            poll_fn(|cx| send.as_mut().poll_flush(cx)).await.unwrap();
        });
    }
    /// The next packet the application receives.
    fn app_recv(&mut self) -> Packet {
        self.app
            .recv_timeout(WAIT)
            .expect("a packet for the application")
    }
}
impl Drop for Harness {
    fn drop(&mut self) {
        if let Some(stack) = self.stack.take() {
            stack.stop().unwrap();
        }
    }
}

fn addr(s: &str) -> SocketAddr {
    s.parse().unwrap()
}
/// Parses a UDP packet the stack built and checks its checksums.
fn parse_udp(packet: &Packet) -> (SocketAddr, SocketAddr, Vec<u8>) {
    let ip = IpPacket::parse(packet.buf.as_slice()).unwrap();
    assert_eq!(ip.protocol(), IpProtocol::UDP);
    let mut sum = checksum::pseudo_header(ip.src(), ip.dst(), 17, ip.payload().len() as u32);
    sum.add(ip.payload());
    assert_eq!(sum.fold(), 0xffff, "transport checksum");
    let udp = UdpDatagram::parse(ip.payload()).unwrap();
    (
        SocketAddr::new(ip.src(), udp.src_port()),
        SocketAddr::new(ip.dst(), udp.dst_port()),
        udp.payload().to_vec(),
    )
}

#[test]
fn datagram_round_trip_ipv4_and_ipv6() {
    let mut h = Harness::simple();
    for (client, server) in [
        (addr("10.0.0.2:40000"), addr("1.1.1.1:53")),
        (addr("[fd00::2]:40000"), addr("[2001:db8::1]:443")),
    ] {
        h.send(client, server, b"ping");
        let offer = h.offer();
        assert_eq!((offer.source(), offer.destination()), (client, server));
        // Datagrams sent before the answer are queued in the session.
        h.send(client, server, b"again");
        h.no_offer();
        let mut session = h.accept(offer);
        let first = h.recv(&mut session).unwrap();
        assert_eq!(first.peer, Target::Socket(server));
        assert_eq!(first.payload.as_slice(), b"ping");
        assert_eq!(h.recv(&mut session).unwrap().payload.as_slice(), b"again");

        h.reply(&mut session, Target::Socket(server), b"pong");
        assert_eq!(parse_udp(&h.app_recv()), (server, client, b"pong".to_vec()));
        // Endpoint-independent: a reply from another peer keeps its address.
        let other = SocketAddr::new(
            if client.is_ipv4() {
                "9.9.9.9".parse().unwrap()
            } else {
                "2001:db8::9".parse().unwrap()
            },
            5353,
        );
        h.reply(&mut session, Target::Socket(other), b"from elsewhere");
        assert_eq!(parse_udp(&h.app_recv()).0, other);
        // A domain peer appears as the address the application used.
        h.reply(
            &mut session,
            Target::Domain(DomainName::new("example.com").unwrap(), 8443),
            b"named",
        );
        assert_eq!(
            parse_udp(&h.app_recv()).0,
            SocketAddr::new(server.ip(), 8443)
        );
    }
    let stats = h.stack().stats();
    assert_eq!(stats.udp_sessions, 2);
    assert_eq!(stats.tx_packets, 6);
    assert_eq!(stats.rx_packets, 4);
}

#[test]
fn families_are_mapped_for_ipv6_clients() {
    let mut h = Harness::simple();
    let (client, server) = (addr("[fd00::2]:1000"), addr("[64:ff9b::101:101]:53"));
    h.send(client, server, b"q");
    let mut session = h.accept(h.offer());
    h.reply(&mut session, Target::Socket(addr("1.1.1.1:53")), b"a");
    assert_eq!(parse_udp(&h.app_recv()).0, addr("[::ffff:1.1.1.1]:53"));
    // A native IPv6 peer cannot reach an IPv4 client: counted and dropped.
    let (client4, server4) = (addr("10.0.0.2:1000"), addr("1.1.1.1:53"));
    h.send(client4, server4, b"q");
    let mut session4 = h.accept(h.offer());
    h.reply(
        &mut session4,
        Target::Socket(addr("[2001:db8::1]:53")),
        b"a",
    );
    h.reply(
        &mut session4,
        Target::Socket(addr("[::ffff:8.8.8.8]:53")),
        b"b",
    );
    assert_eq!(parse_udp(&h.app_recv()).0, addr("8.8.8.8:53"));
    assert_eq!(h.stack().stats().tx_unroutable, 1);
}

fn expect_port_unreachable(h: &mut Harness, client: SocketAddr, server: SocketAddr, sent: &[u8]) {
    let packet = h.app_recv();
    let ip = IpPacket::parse(packet.buf.as_slice()).unwrap();
    assert_eq!((ip.src(), ip.dst()), (server.ip(), client.ip()));
    let icmp = IcmpPacket::parse(ip.payload()).unwrap();
    if client.is_ipv4() {
        assert_eq!(
            (icmp.kind(), icmp.code()),
            (icmpv4::DEST_UNREACHABLE, icmpv4::CODE_PORT_UNREACHABLE)
        );
        assert!(checksum::verify(ip.payload()));
    } else {
        assert_eq!(
            (icmp.kind(), icmp.code()),
            (icmpv6::DEST_UNREACHABLE, icmpv6::CODE_PORT_UNREACHABLE)
        );
        let mut sum = checksum::pseudo_header(ip.src(), ip.dst(), 58, ip.payload().len() as u32);
        sum.add(ip.payload());
        assert_eq!(sum.fold(), 0xffff);
    }
    // The body quotes the invoking packet.
    assert_eq!(icmp.body(), sent);
}

#[test]
fn rejected_and_dropped_offers_answer_with_icmp() {
    let mut h = Harness::simple();
    for (client, server) in [
        (addr("10.0.0.2:4000"), addr("192.0.2.1:9")),
        (addr("[fd00::2]:4000"), addr("[2001:db8::1]:9")),
    ] {
        let sent = h
            .udp_packet(client, server, b"knock", Offload::none())
            .buf
            .as_slice()
            .to_vec();
        h.send(client, server, b"knock");
        let offer = h.offer();
        h.rt.block_on(Box::new(offer).reject(FlowError::new(FlowErrorKind::Rejected, "policy")));
        expect_port_unreachable(&mut h, client, server, &sent);
        // Dropping an offer counts as a rejection.
        h.send(client, server, b"knock");
        drop(h.offer());
        expect_port_unreachable(&mut h, client, server, &sent);
    }
    assert_eq!(h.stack().stats().udp_rejected, 4);
    assert_eq!(h.stack().stats().icmp_sent, 4);
    // Accepted sessions do not answer with ICMP when they end.
    let (client, server) = (addr("10.0.0.3:1"), addr("192.0.2.1:9"));
    h.send(client, server, b"x");
    let session = h.accept(h.offer());
    drop(session);
    assert!(h.app.recv_timeout(Duration::from_millis(50)).is_none());
}

/// Waits until the stack has done what `done` looks for.
fn wait_for(done: impl Fn() -> bool) {
    let deadline = std::time::Instant::now() + WAIT;
    while !done() {
        assert!(std::time::Instant::now() < deadline, "nothing happened");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// What a route refuses is answered packet by packet, but offered once: an
/// application that sends on from the same port is not a new refusal each
/// time. Changed rules end that.
#[test]
fn a_refused_route_is_answered_without_another_offer() {
    let mut h = Harness::simple();
    for (client, server) in [
        (addr("10.0.0.2:4000"), addr("192.0.2.1:443")),
        (addr("[fd00::2]:4000"), addr("[2001:db8::1]:443")),
    ] {
        let sent = h
            .udp_packet(client, server, b"knock", Offload::none())
            .buf
            .as_slice()
            .to_vec();
        for kind in [FlowErrorKind::Rejected, FlowErrorKind::Dropped] {
            let answered = kind == FlowErrorKind::Rejected;
            h.send(client, server, b"knock");
            let reply = AcceptReply::new().with_pending_datagram_route(true);
            let offer = Box::new(h.offer());
            let mut session = h.rt.block_on(offer.accept(reply)).unwrap();
            session.recv.as_mut().finish_route(Some(kind));
            drop(session);
            if answered {
                expect_port_unreachable(&mut h, client, server, &sent);
            }
            let offered = h.stack().stats().udp_sessions;
            let quiet = h.stack().stats().refused_quiet;
            wait_for(|| h.stack().stats().udp_rejected == offered);
            for again in 1..=3 {
                h.send(client, server, b"knock");
                if answered {
                    expect_port_unreachable(&mut h, client, server, &sent);
                }
                wait_for(|| h.stack().stats().refused_quiet == quiet + again);
            }
            assert!(h.app.recv_timeout(Duration::from_millis(50)).is_none());
            assert_eq!(h.stack().stats().udp_sessions, offered);
            h.stack().forget_refused();
        }
    }
    h.send(addr("10.0.0.2:4000"), addr("192.0.2.1:443"), b"knock");
    drop(h.offer());
}

#[test]
fn a_dropped_session_gets_no_answer() {
    let mut h = Harness::simple();
    for (client, server) in [
        (addr("10.0.0.2:4000"), addr("192.0.2.1:9")),
        (addr("[fd00::2]:4000"), addr("[2001:db8::1]:9")),
    ] {
        h.send(client, server, b"knock");
        let offer = h.offer();
        let before = h.stack().stats().udp_dropped;
        h.rt.block_on(Box::new(offer).reject(FlowError::new(FlowErrorKind::Dropped, "policy")));
        // Wait until the stack processed the answer, then expect silence.
        let deadline = std::time::Instant::now() + WAIT;
        while h.stack().stats().udp_dropped == before {
            assert!(std::time::Instant::now() < deadline, "answer not processed");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            h.app.recv_timeout(Duration::from_millis(100)).is_none(),
            "no ICMP for a dropped session"
        );
    }
    let stats = h.stack().stats();
    assert_eq!((stats.udp_rejected, stats.udp_dropped), (2, 2));
    assert_eq!(stats.icmp_sent, 0);
    // The next datagram is a new session, offered again.
    let (client, server) = (addr("10.0.0.2:4000"), addr("192.0.2.1:9"));
    h.send(client, server, b"again");
    drop(h.offer());
}

#[test]
fn icmp_on_reject_can_be_disabled() {
    let config = StackConfig::default().with_udp(UdpConfig::default().with_reject_with_icmp(false));
    let mut h = Harness::new(MemConfig::default(), config);
    h.send(addr("10.0.0.2:1"), addr("192.0.2.1:9"), b"x");
    drop(h.offer());
    assert!(h.app.recv_timeout(Duration::from_millis(100)).is_none());
}

#[test]
fn multicast_and_broadcast_are_never_offered() {
    let config = StackConfig::default().with_broadcasts(vec!["172.19.0.3".parse().unwrap()]);
    let mut h = Harness::new(MemConfig::default(), config);
    let local = [
        ("172.19.0.1:137", "172.19.0.3:137"),
        ("172.19.0.1:50000", "239.255.255.250:1900"),
        ("172.19.0.1:5353", "224.0.0.251:5353"),
        ("172.19.0.1:68", "255.255.255.255:67"),
        ("[fd00::1]:50000", "[ff02::c]:1900"),
        ("[fd00::1]:5353", "[ff02::fb]:5353"),
    ];
    for (from, to) in local {
        h.send(addr(from), addr(to), b"M-SEARCH");
    }
    // A host of the local network answers from an address of its own; that
    // and everything else sent to one host still goes through.
    let host = addr("192.168.1.20:1900");
    h.send(addr("172.19.0.1:50000"), host, b"x");
    assert_eq!(h.offer().destination(), host);
    h.no_offer();
    let stats = h.stack().stats();
    assert_eq!(
        (stats.rx_not_unicast, stats.udp_sessions),
        (local.len() as u64, 1),
        "{stats:?}"
    );
    // The offer dropped above is answered; the multicast ones are not.
    assert_eq!(stats.icmp_suppressed, 0);
}

#[test]
fn idle_sessions_expire() {
    let config = StackConfig::default()
        .with_udp(UdpConfig::default().with_idle_timeout(Duration::from_millis(150)));
    let mut h = Harness::new(MemConfig::default(), config);
    let (client, server) = (addr("10.0.0.2:1"), addr("192.0.2.1:9"));
    h.send(client, server, b"x");
    let mut session = h.accept(h.offer());
    assert!(h.recv(&mut session).is_some());
    let start = std::time::Instant::now();
    assert!(h.recv(&mut session).is_none(), "the session ends");
    assert!(start.elapsed() >= Duration::from_millis(100));
    assert_eq!(h.stack().stats().udp_expired, 1);
    // Sending on an ended session fails.
    let send = &mut session.send;
    let ready = h.rt.block_on(poll_fn(|cx| send.as_mut().poll_ready(cx)));
    assert_eq!(ready.unwrap_err().kind(), std::io::ErrorKind::NotConnected);
    // The flow starts over with a new offer.
    h.send(client, server, b"y");
    h.offer();
}

#[test]
fn activity_keeps_sessions_alive() {
    let config = StackConfig::default()
        .with_udp(UdpConfig::default().with_idle_timeout(Duration::from_millis(200)));
    let mut h = Harness::new(MemConfig::default(), config);
    let (client, server) = (addr("10.0.0.2:1"), addr("192.0.2.1:9"));
    h.send(client, server, b"x");
    let mut session = h.accept(h.offer());
    for _ in 0..6 {
        std::thread::sleep(Duration::from_millis(60));
        // Only the engine side talks: replies count as activity too.
        h.reply(&mut session, Target::Socket(server), b"tick");
        h.app_recv();
    }
    assert_eq!(h.stack().stats().udp_expired, 0);
}

#[test]
fn full_table_evicts_least_recently_used() {
    let config = StackConfig::default().with_udp(UdpConfig::default().with_max_sessions(2));
    let mut h = Harness::new(MemConfig::default(), config);
    let server = addr("192.0.2.1:9");
    let mut sessions = Vec::new();
    for port in [1, 2] {
        h.send(addr(&format!("10.0.0.2:{port}")), server, b"x");
        let mut s = h.accept(h.offer());
        h.recv(&mut s).unwrap();
        sessions.push(s);
    }
    // Touch the first so the second is the least recently used.
    h.send(addr("10.0.0.2:1"), server, b"y");
    h.recv(&mut sessions[0]).unwrap();
    h.send(addr("10.0.0.2:3"), server, b"z");
    let _third = h.offer();
    assert!(h.recv(&mut sessions[1]).is_none(), "evicted");
    assert_eq!(h.stack().stats().udp_evicted, 1);
    h.send(addr("10.0.0.2:1"), server, b"still here");
    assert_eq!(
        h.recv(&mut sessions[0]).unwrap().payload.as_slice(),
        b"still here"
    );
}

/// A session does not wait for its idle timeout once the engine is done
/// with it, and what the engine sent last still arrives.
#[test]
fn finished_sessions_make_room() {
    let config = StackConfig::default().with_udp(UdpConfig::default().with_max_sessions(16));
    let mut h = Harness::new(MemConfig::default(), config);
    let server = addr("192.0.2.1:53");
    for port in 1..=200 {
        h.send(addr(&format!("10.0.0.2:{port}")), server, b"question");
        let mut session = h.accept(h.offer());
        h.recv(&mut session).unwrap();
        h.reply(&mut session, Target::Socket(server), b"answer");
        drop(session);
        h.app_recv();
    }
    assert_eq!(h.stack().stats().udp_evicted, 0);
}

#[test]
fn invalid_and_unsupported_packets_are_counted() {
    let mut h = Harness::simple();
    let (client, server) = (addr("10.0.0.2:1"), addr("192.0.2.1:9"));
    let mut bad = h
        .udp_packet(client, server, b"corrupt me", Offload::none())
        .buf
        .as_slice()
        .to_vec();
    *bad.last_mut().unwrap() ^= 0xff;
    let mut buf = h.pool.allocate(0, bad.len(), 0);
    buf.append(&bad);
    h.app.send(Packet::new(buf, Offload::none())).unwrap();
    // The same corruption passes when the device marks the checksum partial.
    let mut buf = h.pool.allocate(0, bad.len(), 0);
    buf.append(&bad);
    let partial = Offload::none().with_checksum(rivulet_core::packet::ChecksumOffload {
        start: 20,
        offset: 6,
    });
    let mut caps = OffloadCaps::default();
    caps.checksum = true;
    caps.max_packet = 1500;
    let mut h2 = Harness::new(
        MemConfig::default().with_offload(caps),
        StackConfig::default(),
    );
    h2.app.send(Packet::new(buf, partial)).unwrap();
    h2.offer();
    // A fragment, a TCP segment and garbage.
    let mut frag = h
        .udp_packet(client, server, b"frag", Offload::none())
        .buf
        .as_slice()
        .to_vec();
    frag[6] |= 0x20;
    frag[10..12].fill(0);
    let c = checksum::checksum(&frag[..20]);
    frag[10..12].copy_from_slice(&c.to_be_bytes());
    let mut tcp = h.pool.allocate(64, 0, 0);
    TcpRepr {
        src_port: 1,
        dst_port: 80,
        seq: 1,
        ack: 0,
        flags: TcpFlags::SYN,
        window: 1000,
        urgent: 0,
        options: TcpOptions::default(),
    }
    .emit(
        &IpRepr::new(client.ip(), server.ip()),
        &mut tcp,
        ChecksumMode::Compute,
    )
    .unwrap();
    for bytes in [frag, tcp.as_slice().to_vec(), vec![0x45, 0, 0]] {
        let mut buf = h.pool.allocate(0, bytes.len(), 0);
        buf.append(&bytes);
        h.app.send(Packet::new(buf, Offload::none())).unwrap();
    }
    // Admission of the next packet proves the stack classified every earlier packet.
    let marker = addr("10.0.0.2:40001");
    h.send(marker, server, b"processed");
    assert_eq!(h.offer().source(), marker);
    let stats = h.stack().stats();
    assert_eq!(
        (
            stats.rx_bad_checksum,
            stats.rx_fragments,
            stats.rx_tcp,
            stats.rx_invalid
        ),
        (1, 1, 1, 1),
        "{stats:?}"
    );
    h.no_offer();
}

#[test]
fn udp_gso_super_datagrams_are_split() {
    let mut caps = OffloadCaps::default();
    caps.udp_gso = true;
    caps.checksum = true;
    caps.max_packet = 65_535;
    let mut h = Harness::new(
        MemConfig::default().with_offload(caps),
        StackConfig::default(),
    );
    let (client, server) = (addr("10.0.0.2:1"), addr("192.0.2.1:9"));
    let payload: Vec<u8> = (0..25).collect();
    let gso = Gso {
        kind: GsoKind::Udp,
        header_len: 28,
        segment_size: 10,
    };
    let partial = rivulet_core::packet::ChecksumOffload {
        start: 20,
        offset: 6,
    };
    let packet = h.udp_packet(
        client,
        server,
        &payload,
        Offload::none().with_gso(gso).with_checksum(partial),
    );
    h.app.send(packet).unwrap();
    let mut session = h.accept(h.offer());
    for chunk in payload.chunks(10) {
        assert_eq!(h.recv(&mut session).unwrap().payload.as_slice(), chunk);
    }
    // With checksum offload the reply leaves the checksum to the device.
    h.reply(&mut session, Target::Socket(server), b"pong");
    let reply = h.app_recv();
    let csum = reply.offload.checksum.expect("offloaded checksum");
    assert_eq!((csum.start, csum.offset), (20, 6));
}

#[test]
fn stopping_returns_the_queue_and_ends_sessions() {
    let mut h = Harness::simple();
    let (client, server) = (addr("10.0.0.2:1"), addr("192.0.2.1:9"));
    h.send(client, server, b"x");
    let mut session = h.accept(h.offer());
    h.recv(&mut session).unwrap();
    let queue = h.stack.take().unwrap().stop().unwrap();
    assert!(h.recv(&mut session).is_none());
    // The same device serves a new stack.
    let (tx, offers) = mpsc::channel();
    let stack = Stack::spawn(
        queue,
        move |o| {
            if let Offer::Udp(o) = o {
                tx.send(o).unwrap()
            }
        },
        StackConfig::default(),
    )
    .unwrap();
    h.send(client, server, b"again");
    assert_eq!(offers.recv_timeout(WAIT).unwrap().source(), client);
    stack.stop().unwrap();
}

#[test]
fn many_datagrams_flow_both_ways() {
    let mut h = Harness::simple();
    let (client, server) = (addr("10.0.0.2:1"), addr("192.0.2.1:9"));
    h.send(client, server, b"0");
    let mut session = h.accept(h.offer());
    h.recv(&mut session).unwrap();
    let DatagramSession { mut recv, mut send } = session;
    let echo = h.rt.spawn(async move {
        let mut n = 0;
        while let Some(d) = poll_fn(|cx| recv.as_mut().poll_recv(cx)).await.unwrap() {
            poll_fn(|cx| send.as_mut().poll_ready(cx)).await.unwrap();
            send.as_mut()
                .start_send(Datagram {
                    peer: d.peer,
                    payload: d.payload,
                })
                .unwrap();
            n += 1;
            if n == 1000 {
                break;
            }
        }
        poll_fn(|cx| send.as_mut().poll_flush(cx)).await.unwrap();
        n
    });
    let mut received = 0;
    for i in 0..1000u32 {
        h.send(client, server, &i.to_be_bytes());
        // Keep a window so the inbox never overflows.
        while i - received >= 64 {
            let p = h.app_recv();
            assert_eq!(parse_udp(&p).2, received.to_be_bytes());
            received += 1;
        }
    }
    while received < 1000 {
        assert_eq!(parse_udp(&h.app_recv()).2, received.to_be_bytes());
        received += 1;
    }
    assert_eq!(h.rt.block_on(echo).unwrap(), 1000);
}

#[test]
fn a_dropped_receive_half_restarts_the_flow() {
    let mut h = Harness::simple();
    let (client, server) = (addr("10.0.0.2:1"), addr("192.0.2.1:9"));
    h.send(client, server, b"first");
    let DatagramSession { recv, mut send } = h.accept(h.offer());
    drop(recv);
    h.send(client, server, b"second");
    let offer = h.offer();
    let mut session = h.accept(offer);
    assert_eq!(h.recv(&mut session).unwrap().payload.as_slice(), b"second");
    let ready = h.rt.block_on(poll_fn(|cx| send.as_mut().poll_ready(cx)));
    assert_eq!(
        ready.unwrap_err().kind(),
        std::io::ErrorKind::NotConnected,
        "the old session ended"
    );
}

#[test]
fn a_sink_that_drops_offers_synchronously_still_gets_icmp() {
    let (stack_end, mut app) = mem::pair(MemConfig::default()).unwrap();
    let stack = Stack::spawn(stack_end, drop::<Offer>, StackConfig::default()).unwrap();
    let pool = BufPool::new(1 << 20);
    for _ in 0..3 {
        let mut buf = pool.allocate(64, 1, 0);
        buf.append(b"x");
        UdpRepr {
            src_port: 1,
            dst_port: 9,
        }
        .emit(
            &IpRepr::new("10.0.0.2".parse().unwrap(), "192.0.2.1".parse().unwrap()),
            &mut buf,
            ChecksumMode::Compute,
        )
        .unwrap();
        app.send(Packet::new(buf, Offload::none())).unwrap();
        let reply = app.recv_timeout(WAIT).expect("ICMP");
        let ip = IpPacket::parse(reply.buf.as_slice()).unwrap();
        assert_eq!(ip.protocol(), IpProtocol::ICMP);
    }
    assert_eq!(stack.stats().udp_rejected, 3);
    stack.stop().unwrap();
}

/// A device that paces writes the way macOS utun does: it refuses sends for a
/// while without its descriptor ever becoming unwritable, and reports when to
/// retry.
struct Paced {
    inner: MemQueue,
    refusals: usize,
    retry: Duration,
    refused_last: bool,
}

impl rivulet_core::packet::PacketQueue for Paced {
    fn offload(&self) -> OffloadCaps {
        self.inner.offload()
    }
    fn mtu(&self) -> usize {
        self.inner.mtu()
    }
    fn try_recv(&mut self, out: &mut Vec<Packet>, max: usize) -> std::io::Result<usize> {
        self.inner.try_recv(out, max)
    }
    fn try_send(&mut self, packets: &mut Vec<Packet>) -> std::io::Result<usize> {
        self.refused_last = self.refusals > 0;
        if self.refused_last {
            self.refusals -= 1;
            return Err(std::io::ErrorKind::WouldBlock.into());
        }
        self.inner.try_send(packets)
    }
    fn readiness(&self) -> rivulet_core::packet::Readiness<'_> {
        self.inner.readiness()
    }
    fn send_retry_after(&self) -> Option<Duration> {
        self.refused_last.then_some(self.retry)
    }
}

#[test]
fn a_pacing_device_is_retried_on_its_timer() {
    let (stack_end, mut app) = mem::pair(MemConfig::default()).unwrap();
    let paced = Paced {
        inner: stack_end,
        refusals: 3,
        retry: Duration::from_millis(5),
        refused_last: false,
    };
    // Rejected offers produce ICMP replies; with no UDP sessions and no new
    // input the loop has no other reason to wake after a refused send.
    let stack = Stack::spawn(paced, drop::<Offer>, StackConfig::default()).unwrap();
    let pool = BufPool::new(1 << 20);
    let mut buf = pool.allocate(64, 1, 0);
    buf.append(b"x");
    UdpRepr {
        src_port: 1,
        dst_port: 9,
    }
    .emit(
        &IpRepr::new("10.0.0.2".parse().unwrap(), "192.0.2.1".parse().unwrap()),
        &mut buf,
        ChecksumMode::Compute,
    )
    .unwrap();
    app.send(Packet::new(buf, Offload::none())).unwrap();
    let reply = app.recv_timeout(WAIT).expect("ICMP after pacing ends");
    let ip = IpPacket::parse(reply.buf.as_slice()).unwrap();
    assert_eq!(ip.protocol(), IpProtocol::ICMP);
    stack.stop().unwrap();
}

#[test]
fn a_running_stack_moves_to_another_queue_and_lists_its_flows() {
    let mut h = Harness::simple();
    let (app, dst): (SocketAddr, SocketAddr) = (
        "10.0.0.2:5000".parse().unwrap(),
        "1.1.1.1:53".parse().unwrap(),
    );
    h.send(app, dst, b"one");
    let mut session = h.accept(h.offer());
    assert_eq!(h.recv(&mut session).unwrap().payload.as_slice(), b"one");
    let flows = h.stack().flows().unwrap();
    assert_eq!(
        flows,
        [rivulet_netstack::stack::FlowTuple {
            protocol: rivulet_netstack::stack::FlowProtocol::Udp,
            source: app,
            destination: dst,
        }]
    );
    // Another device end: the session goes on there.
    let (stack_end, app_end) = mem::pair(MemConfig::default()).unwrap();
    let old = h.stack().replace_queue(stack_end).unwrap();
    drop(old);
    h.app = app_end;
    h.send(app, dst, b"two");
    assert_eq!(h.recv(&mut session).unwrap().payload.as_slice(), b"two");
    h.no_offer();
    h.reply(&mut session, Target::Socket(dst), b"back");
    let packet = h.app_recv();
    let ip = IpPacket::parse(packet.buf.as_slice()).unwrap();
    let udp = UdpDatagram::parse(ip.payload()).unwrap();
    assert_eq!(udp.payload(), b"back");
}

/// Cuts an IPv4 packet into fragments of at most `mtu` bytes.
fn fragment_v4(packet: &[u8], mtu: usize) -> Vec<Vec<u8>> {
    let ihl = usize::from(packet[0] & 0x0f) * 4;
    let room = (mtu - ihl) / 8 * 8;
    let payload = &packet[ihl..];
    let mut out = Vec::new();
    let mut at = 0;
    while at < payload.len() {
        let end = (at + room).min(payload.len());
        let mut p = packet[..ihl].to_vec();
        p.extend_from_slice(&payload[at..end]);
        let total = p.len() as u16;
        p[2..4].copy_from_slice(&total.to_be_bytes());
        let flags = (at / 8) as u16 | if end < payload.len() { 0x2000 } else { 0 };
        p[6..8].copy_from_slice(&flags.to_be_bytes());
        p[10..12].fill(0);
        let sum = checksum::checksum(&p[..ihl]);
        p[10..12].copy_from_slice(&sum.to_be_bytes());
        out.push(p);
        at = end;
    }
    out
}

#[test]
fn fragmented_datagrams_are_reassembled_and_large_replies_fragmented() {
    let mut h = Harness::simple();
    let (app, dst): (SocketAddr, SocketAddr) = (
        "10.0.0.2:5000".parse().unwrap(),
        "1.1.1.1:9000".parse().unwrap(),
    );
    let payload: Vec<u8> = (0..4000u32).map(|i| (i % 251) as u8).collect();
    let whole = h.udp_packet(app, dst, &payload, Offload::none());
    let parts = fragment_v4(whole.buf.as_slice(), 1500);
    assert_eq!(parts.len(), 3);
    // Out of order, as networks deliver them.
    for i in [2, 0, 1] {
        let mut buf = h.pool.allocate(64, parts[i].len(), 0);
        buf.append(&parts[i]);
        h.app.send(Packet::new(buf, Offload::none())).unwrap();
    }
    let mut session = h.accept(h.offer());
    assert_eq!(
        h.recv(&mut session).unwrap().payload.as_slice(),
        &payload[..]
    );
    let stats = h.stack().stats();
    assert_eq!((stats.rx_fragments, stats.rx_reassembled), (3, 1));
    // A reply too large for the MTU leaves in fragments.
    h.reply(&mut session, Target::Socket(dst), &payload);
    let mut got = Vec::new();
    for _ in 0..3 {
        let p = h.app_recv();
        assert!(p.buf.as_slice().len() <= 1500);
        got.push(p.buf.as_slice().to_vec());
    }
    let offsets: Vec<u16> = got
        .iter()
        .map(|p| u16::from_be_bytes([p[6], p[7]]) & 0x1fff)
        .collect();
    assert_eq!(offsets[0], 0);
    let bytes: usize = got.iter().map(|p| p.len() - 20).sum();
    assert_eq!(bytes, 8 + payload.len());
    assert_eq!(h.stack().stats().tx_fragmented, 1);
}

/// Fragments whose datagram is again a fragment, and so on inside: each
/// layer takes eight bytes, so one datagram has room for thousands.
#[test]
fn a_fragment_within_a_fragment_is_dropped() {
    let mut h = Harness::simple();
    let fragment = |next: u8, offset: usize, more: bool, ident: u8, payload: &[u8]| {
        let mut p = vec![0x60, 0, 0, 0, 0, 0, 44, 64];
        p[4..6].copy_from_slice(&(8 + payload.len() as u16).to_be_bytes());
        p.extend("fd00::2".parse::<std::net::Ipv6Addr>().unwrap().octets());
        p.extend("fd00::1".parse::<std::net::Ipv6Addr>().unwrap().octets());
        p.extend([next, 0]);
        p.extend((offset as u16 | u16::from(more)).to_be_bytes());
        p.extend([0, 0, 0, ident]);
        p.extend(payload);
        p
    };
    // Whole datagrams that name themselves fragments.
    let inner = [44, 0, 0, 0, 0, 0, 0, 1].repeat(8_000);
    let parts: Vec<&[u8]> = inner.chunks(1400).collect();
    for (i, part) in parts.iter().enumerate() {
        let packet = fragment(44, i * 1400, i + 1 < parts.len(), 9, part);
        let mut buf = h.pool.allocate(64, packet.len(), 0);
        buf.append(&packet);
        h.app.send(Packet::new(buf, Offload::none())).unwrap();
    }
    // The stack still serves.
    let (app, dst): (SocketAddr, SocketAddr) = (
        "10.0.0.2:5000".parse().unwrap(),
        "1.1.1.1:9000".parse().unwrap(),
    );
    h.send(app, dst, b"on");
    let mut session = h.accept(h.offer());
    assert_eq!(h.recv(&mut session).unwrap().payload.as_slice(), b"on");
    let stats = h.stack().stats();
    assert_eq!((stats.rx_reassembled, stats.rx_fragments_dropped), (1, 1));
}

fn echo_request(
    h: &Harness,
    from: std::net::IpAddr,
    to: std::net::IpAddr,
    ident: u16,
    seq: u16,
) -> Packet {
    let body = b"ping data";
    let mut buf = h.pool.allocate(64, body.len(), 0);
    buf.append(body);
    let kind = if from.is_ipv4() {
        icmpv4::ECHO_REQUEST
    } else {
        icmpv6::ECHO_REQUEST
    };
    rivulet_netstack::wire::IcmpRepr::echo(kind, ident, seq)
        .emit(&IpRepr::new(from, to), &mut buf)
        .unwrap();
    Packet::new(buf, Offload::none())
}

struct EchoHarness {
    app: MemQueue,
    offers: mpsc::Receiver<rivulet_netstack::udp::EchoOffer>,
    _stack: Stack<MemQueue>,
    rt: tokio::runtime::Runtime,
    pool: BufPool,
}

#[test]
fn echo_requests_become_conversations_answered_with_the_apps_identifier() {
    let (stack_end, app) = mem::pair(MemConfig::default()).unwrap();
    let (tx, offers) = mpsc::channel();
    let stack = Stack::spawn(
        stack_end,
        move |offer| {
            if let Offer::Echo(offer) = offer {
                tx.send(offer).unwrap()
            }
        },
        StackConfig::default(),
    )
    .unwrap();
    let mut h = EchoHarness {
        app,
        offers,
        _stack: stack,
        rt: tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap(),
        pool: BufPool::new(1 << 20),
    };
    for (from, to) in [("10.0.0.2", "1.1.1.1"), ("fd00::2", "2001:db8::1")] {
        let (from, to): (std::net::IpAddr, std::net::IpAddr) =
            (from.parse().unwrap(), to.parse().unwrap());
        let probe = Harness::simple();
        h.app
            .send(echo_request(&probe, from, to, 0x1234, 7))
            .unwrap();
        let offer = h.offers.recv_timeout(WAIT).unwrap();
        assert_eq!(
            (offer.source(), offer.destination(), offer.ident()),
            (from, to, 0x1234)
        );
        let mut session =
            h.rt.block_on(Box::new(offer).accept(AcceptReply::new()))
                .unwrap();
        let d =
            h.rt.block_on(poll_fn(|cx| session.recv.as_mut().poll_recv(cx)))
                .unwrap()
                .unwrap();
        assert_eq!(d.peer, Target::Socket(SocketAddr::new(to, 0)));
        assert_eq!(d.payload.as_slice(), b"\x00\x07ping data");
        // The reply goes back with the application's identifier.
        let mut buf = h.pool.allocate(session.send.headroom(), 11, 0);
        buf.append(b"\x00\x07ping data");
        h.rt.block_on(async {
            poll_fn(|cx| session.send.as_mut().poll_ready(cx))
                .await
                .unwrap();
            session
                .send
                .as_mut()
                .start_send(Datagram {
                    peer: d.peer.clone(),
                    payload: buf,
                })
                .unwrap();
            poll_fn(|cx| session.send.as_mut().poll_flush(cx))
                .await
                .unwrap();
        });
        let reply = h.app.recv_timeout(WAIT).unwrap();
        let ip = IpPacket::parse(reply.buf.as_slice()).unwrap();
        assert_eq!((ip.src(), ip.dst()), (to, from));
        let icmp = IcmpPacket::parse(ip.payload()).unwrap();
        let echo_reply = if from.is_ipv4() {
            icmpv4::ECHO_REPLY
        } else {
            icmpv6::ECHO_REPLY
        };
        assert_eq!(
            (icmp.kind(), icmp.echo_ident(), icmp.echo_seq()),
            (echo_reply, 0x1234, 7)
        );
        assert_eq!(icmp.body(), b"ping data");
        let mut sum = if from.is_ipv6() {
            checksum::pseudo_header(ip.src(), ip.dst(), 58, ip.payload().len() as u32)
        } else {
            checksum::Checksum::new()
        };
        sum.add(ip.payload());
        assert_eq!(sum.fold(), 0xffff, "ICMP checksum");
        // A refused conversation is answered "administratively prohibited".
        h.app
            .send(echo_request(&probe, from, to, 0x9999, 1))
            .unwrap();
        let offer = h.offers.recv_timeout(WAIT).unwrap();
        h.rt.block_on(Box::new(offer).reject(FlowError::new(FlowErrorKind::Rejected, "no")));
        let error = h.app.recv_timeout(WAIT).unwrap();
        let ip = IpPacket::parse(error.buf.as_slice()).unwrap();
        let icmp = IcmpPacket::parse(ip.payload()).unwrap();
        if from.is_ipv4() {
            assert_eq!(
                (icmp.kind(), icmp.code()),
                (icmpv4::DEST_UNREACHABLE, icmpv4::CODE_ADMIN_PROHIBITED)
            );
        } else {
            assert_eq!(
                (icmp.kind(), icmp.code()),
                (icmpv6::DEST_UNREACHABLE, icmpv6::CODE_ADMIN_PROHIBITED)
            );
        }
        // While the refusal is remembered, the conversation's next request
        // is answered the same way without a new offer.
        h.app
            .send(echo_request(&probe, from, to, 0x9999, 2))
            .unwrap();
        let again = h.app.recv_timeout(WAIT).unwrap();
        let ip = IpPacket::parse(again.buf.as_slice()).unwrap();
        let icmp = IcmpPacket::parse(ip.payload()).unwrap();
        assert_eq!(
            icmp.code(),
            if from.is_ipv4() {
                icmpv4::CODE_ADMIN_PROHIBITED
            } else {
                icmpv6::CODE_ADMIN_PROHIBITED
            }
        );
        assert!(h.offers.recv_timeout(Duration::from_millis(100)).is_err());
    }
}

#[test]
fn the_stack_pings_from_a_bound_identifier() {
    let h = Harness::simple();
    let mut h = h;
    let local: std::net::IpAddr = "10.0.0.1".parse().unwrap();
    let remote: std::net::IpAddr = "10.0.0.9".parse().unwrap();
    let mut session =
        h.rt.block_on(h.stack().handle().bind_echo(&[local]))
            .unwrap();
    let mut buf = h.pool.allocate(session.send.headroom(), 6, 0);
    buf.append(b"\x00\x2aping");
    h.rt.block_on(async {
        poll_fn(|cx| session.send.as_mut().poll_ready(cx))
            .await
            .unwrap();
        session
            .send
            .as_mut()
            .start_send(Datagram {
                peer: Target::Socket(SocketAddr::new(remote, 0)),
                payload: buf,
            })
            .unwrap();
        poll_fn(|cx| session.send.as_mut().poll_flush(cx))
            .await
            .unwrap();
    });
    let request = h.app_recv();
    let ip = IpPacket::parse(request.buf.as_slice()).unwrap();
    assert_eq!((ip.src(), ip.dst()), (local, remote));
    let icmp = IcmpPacket::parse(ip.payload()).unwrap();
    assert_eq!((icmp.kind(), icmp.echo_seq()), (icmpv4::ECHO_REQUEST, 42));
    let ident = icmp.echo_ident();
    // The peer answers.
    let mut body = h.pool.allocate(64, 4, 0);
    body.append(b"ping");
    rivulet_netstack::wire::IcmpRepr::echo(icmpv4::ECHO_REPLY, ident, 42)
        .emit(&IpRepr::new(remote, local), &mut body)
        .unwrap();
    h.app.send(Packet::new(body, Offload::none())).unwrap();
    let reply = h.recv(&mut session).unwrap();
    assert_eq!(reply.peer, Target::Socket(SocketAddr::new(remote, 0)));
    assert_eq!(reply.payload.as_slice(), b"\x00\x2aping");
}

#[test]
fn other_ip_protocols_become_conversations_of_their_payloads() {
    let (stack_end, mut app) = mem::pair(MemConfig::default()).unwrap();
    let (tx, offers) = mpsc::channel();
    let _stack = Stack::spawn(
        stack_end,
        move |offer| {
            if let Offer::Ip(offer) = offer {
                tx.send(offer).unwrap()
            }
        },
        StackConfig::default(),
    )
    .unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let pool = BufPool::new(1 << 20);
    const GRE: IpProtocol = IpProtocol(47);
    let gre = |from: std::net::IpAddr, to: std::net::IpAddr, body: &[u8]| {
        let mut buf = pool.allocate(64, body.len(), 0);
        buf.append(body);
        IpRepr::new(from, to).emit_raw(GRE, &mut buf).unwrap();
        Packet::new(buf, Offload::none())
    };
    for (from, to) in [("10.0.0.2", "192.0.2.7"), ("fd00::2", "2001:db8::7")] {
        let (from, to): (std::net::IpAddr, std::net::IpAddr) =
            (from.parse().unwrap(), to.parse().unwrap());
        app.send(gre(from, to, b"first")).unwrap();
        app.send(gre(from, to, b"second")).unwrap();
        let offer = offers.recv_timeout(WAIT).unwrap();
        assert_eq!(
            (offer.source(), offer.destination(), offer.protocol()),
            (from, to, 47)
        );
        let mut session = rt
            .block_on(Box::new(offer).accept(AcceptReply::new()))
            .unwrap();
        for expected in [&b"first"[..], b"second"] {
            let d = rt
                .block_on(poll_fn(|cx| session.recv.as_mut().poll_recv(cx)))
                .unwrap()
                .unwrap();
            assert_eq!(d.peer, Target::Socket(SocketAddr::new(to, 0)));
            assert_eq!(d.payload.as_slice(), expected);
        }
        // One conversation per source, destination and protocol.
        assert!(offers.try_recv().is_err());
        let mut buf = pool.allocate(session.send.headroom(), 5, 0);
        buf.append(b"reply");
        rt.block_on(async {
            poll_fn(|cx| session.send.as_mut().poll_ready(cx))
                .await
                .unwrap();
            session
                .send
                .as_mut()
                .start_send(Datagram {
                    peer: Target::Socket(SocketAddr::new(to, 0)),
                    payload: buf,
                })
                .unwrap();
            poll_fn(|cx| session.send.as_mut().poll_flush(cx))
                .await
                .unwrap();
        });
        let reply = app.recv_timeout(WAIT).unwrap();
        let ip = IpPacket::parse(reply.buf.as_slice()).unwrap();
        assert_eq!((ip.src(), ip.dst(), ip.protocol()), (to, from, GRE));
        assert_eq!(ip.payload(), b"reply");
        // A refused conversation's packets are dropped without an answer.
        let other: std::net::IpAddr = if from.is_ipv4() {
            "192.0.2.8".parse().unwrap()
        } else {
            "2001:db8::8".parse().unwrap()
        };
        app.send(gre(from, other, b"no")).unwrap();
        let offer = offers.recv_timeout(WAIT).unwrap();
        rt.block_on(Box::new(offer).reject(FlowError::new(FlowErrorKind::Dropped, "no")));
        assert!(app.recv_timeout(Duration::from_millis(200)).is_none());
        // Its next packets are dropped quietly, without a new offer.
        app.send(gre(from, other, b"again")).unwrap();
        assert!(offers.recv_timeout(Duration::from_millis(200)).is_err());
        assert!(app.recv_timeout(Duration::from_millis(50)).is_none());
    }
}
