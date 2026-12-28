//! The active direction between two of our own stacks: one connects and
//! binds, the other accepts offers, over the memory device and over channels.
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    component::Dialer,
    datagram::{Datagram, DatagramSession},
    error::FlowErrorKind,
    flow::{FlowContext, Network},
    generation::Generation,
    offer::{AcceptReply, DatagramOffer, StreamOffer},
    packet::{Packet, PacketQueue},
    stream::Duplex,
    tag::Tag,
};
use rivulet_netstack::{
    channel::{self, ChannelConfig, ChannelPort, FeedError},
    mem::{self, Impairment, MemConfig},
    stack::{ChannelStack, Offer, Stack, StackConfig, StackHandle},
    tcp::TcpConfig,
};
use std::{
    future::poll_fn,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

const WAIT: Duration = Duration::from_secs(20);

fn addr(s: &str) -> SocketAddr {
    s.parse().unwrap()
}

fn pattern(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

/// Serves offers on `handle`'s runtime: echoes TCP, answers UDP datagrams
/// with their payload reversed.
fn serve(rt: &tokio::runtime::Handle) -> impl FnMut(Offer) + Send + 'static {
    let rt = rt.clone();
    move |offer| match offer {
        Offer::Tcp(offer) => {
            rt.spawn(async move {
                let Ok(d) = Box::new(offer).accept(AcceptReply::new()).await else {
                    return;
                };
                echo(d).await;
            });
        }
        Offer::Udp(offer) => {
            rt.spawn(async move {
                let Ok(DatagramSession { mut recv, mut send }) =
                    Box::new(offer).accept(AcceptReply::new()).await
                else {
                    return;
                };
                let pool = BufPool::new(1 << 20);
                while let Ok(Some(d)) = poll_fn(|cx| recv.as_mut().poll_recv(cx)).await {
                    let mut reply: Vec<u8> = d.payload.as_slice().to_vec();
                    reply.reverse();
                    let mut buf = pool.allocate(send.headroom(), reply.len(), 0);
                    buf.append(&reply);
                    poll_fn(|cx| send.as_mut().poll_ready(cx)).await.unwrap();
                    send.as_mut()
                        .start_send(Datagram {
                            peer: d.peer,
                            payload: buf,
                        })
                        .unwrap();
                }
            });
        }
        Offer::Echo(offer) => drop(offer),
        Offer::Ip(offer) => drop(offer),
    }
}

async fn echo(mut d: Duplex) {
    loop {
        match poll_fn(|cx| d.recv.as_mut().poll_recv(cx)).await {
            Ok(Some(buf)) => {
                if poll_fn(|cx| d.send.as_mut().poll_ready(cx)).await.is_err() {
                    return;
                }
                let _ = d.send.as_mut().start_send(buf);
            }
            Ok(None) => {
                let _ = poll_fn(|cx| d.send.as_mut().poll_close(cx)).await;
                return;
            }
            Err(_) => return,
        }
    }
}

/// Sends `data` on a stream, closes, and reads everything back.
async fn round_trip(d: Duplex, data: Vec<u8>) -> Vec<u8> {
    let Duplex { mut recv, mut send } = d;
    let pool = BufPool::new(16 << 20);
    let writer = tokio::spawn(async move {
        for chunk in data.chunks(16_384) {
            let mut buf = pool.allocate(0, chunk.len(), 0);
            buf.append(chunk);
            poll_fn(|cx| send.as_mut().poll_ready(cx)).await.unwrap();
            send.as_mut().start_send(buf).unwrap();
        }
        poll_fn(|cx| send.as_mut().poll_close(cx)).await.unwrap();
        send
    });
    let mut got = Vec::new();
    while let Some(buf) = poll_fn(|cx| recv.as_mut().poll_recv(cx)).await.unwrap() {
        got.extend_from_slice(buf.as_slice());
    }
    drop(writer.await.unwrap());
    got
}

/// Two stacks on a memory device; both serve offers.
struct Pair<Q: PacketQueue> {
    a: Stack<Q>,
    b: Stack<Q>,
    rt: tokio::runtime::Runtime,
}
impl<Q: PacketQueue> Pair<Q> {
    fn handles(&self) -> (StackHandle, StackHandle) {
        (self.a.handle(), self.b.handle())
    }
}

/// Short timers, so loss recovery in tests takes milliseconds.
fn config() -> StackConfig {
    StackConfig::default().with_tcp(
        TcpConfig::default()
            .with_rto(
                Duration::from_millis(50),
                Duration::from_millis(20),
                Duration::from_secs(2),
            )
            .with_delayed_ack(Duration::from_millis(1)),
    )
}

fn mem_pair(device: MemConfig) -> Pair<mem::MemQueue> {
    let rt = runtime();
    let (qa, qb) = mem::pair(device).unwrap();
    let a = Stack::spawn(qa, serve(rt.handle()), config()).unwrap();
    let b = Stack::spawn(qb, serve(rt.handle()), config()).unwrap();
    Pair { a, b, rt }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn connections_both_ways_between_two_stacks() {
    let pair = mem_pair(MemConfig::default());
    let (a, b) = pair.handles();
    let rt = &pair.rt;
    let mut tasks = Vec::new();
    // Each stack connects to the other while accepting the other's
    // connections, over both families.
    for i in 0..8u64 {
        for (from, local, remote) in [
            (&a, "10.0.0.1:0", "10.0.0.2:80"),
            (&b, "10.0.0.2:0", "10.0.0.1:443"),
            (&a, "[fd00::1]:0", "[fd00::2]:80"),
        ] {
            let connect = from.connect_tcp(addr(local), addr(remote));
            let data = pattern(50_000 + 1000 * i as usize, i);
            tasks.push(rt.spawn(async move {
                let d = tokio::time::timeout(WAIT, connect).await.unwrap().unwrap();
                let got = round_trip(d, data.clone()).await;
                assert!(got == data, "bytes differ");
            }));
        }
    }
    rt.block_on(async {
        for t in tasks {
            tokio::time::timeout(WAIT, t).await.unwrap().unwrap();
        }
    });
    for stack in [&pair.a, &pair.b] {
        let stats = stack.stats();
        assert!(stats.tcp_active_opens >= 8, "{stats:?}");
        assert_eq!(stats.tcp_rst_sent, 0, "{stats:?}");
    }
}

#[test]
fn connections_survive_loss_and_reordering() {
    let imp = |seed| {
        Impairment::none()
            .with_loss(0.03)
            .with_duplicate(0.02)
            .with_reorder(0.05, Duration::from_millis(2))
            .with_seed(seed)
    };
    let device = MemConfig::default().with_impairments(imp(7), imp(8));
    let pair = mem_pair(device);
    let (a, _) = pair.handles();
    let rt = &pair.rt;
    let tasks: Vec<_> = (0..4u64)
        .map(|i| {
            let connect = a.connect_tcp(addr("10.0.0.1:0"), addr("10.0.0.2:80"));
            let data = pattern(200_000, 50 + i);
            rt.spawn(async move {
                let d = tokio::time::timeout(WAIT, connect).await.unwrap().unwrap();
                let got = round_trip(d, data.clone()).await;
                assert!(got == data, "bytes differ");
            })
        })
        .collect();
    rt.block_on(async {
        for t in tasks {
            tokio::time::timeout(WAIT * 2, t).await.unwrap().unwrap();
        }
    });
    assert!(pair.a.stats().tcp_retransmits > 0);
}

#[test]
fn bound_udp_ports_send_and_receive() {
    let pair = mem_pair(MemConfig::default());
    let (a, _) = pair.handles();
    let rt = &pair.rt;
    let locals: [IpAddr; 2] = ["10.0.0.1".parse().unwrap(), "fd00::1".parse().unwrap()];
    rt.block_on(async {
        let DatagramSession { mut recv, mut send } = a.bind_udp(&locals, 0).await.unwrap();
        let pool = BufPool::new(1 << 20);
        for (peer, payload) in [
            (addr("10.0.0.2:53"), &b"query four"[..]),
            (addr("[fd00::2]:53"), &b"query six"[..]),
        ] {
            let mut buf = pool.allocate(send.headroom(), payload.len(), 0);
            buf.append(payload);
            poll_fn(|cx| send.as_mut().poll_ready(cx)).await.unwrap();
            send.as_mut()
                .start_send(Datagram {
                    peer: Target::Socket(peer),
                    payload: buf,
                })
                .unwrap();
            let reply = tokio::time::timeout(WAIT, poll_fn(|cx| recv.as_mut().poll_recv(cx)))
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(reply.peer, Target::Socket(peer));
            let mut want = payload.to_vec();
            want.reverse();
            assert_eq!(reply.payload.as_slice(), want);
        }
        // Names are not resolved.
        let mut buf = pool.allocate(0, 1, 0);
        buf.append(b"x");
        let named = Datagram {
            peer: Target::Domain(DomainName::new("example.com").unwrap(), 53),
            payload: buf,
        };
        assert!(send.as_mut().start_send(named).is_err());
    });
    assert_eq!(pair.a.stats().udp_bindings, 1);
}

#[test]
fn udp_ports_are_exclusive_and_released() {
    let rt = runtime();
    let (qa, _qb) = mem::pair(MemConfig::default()).unwrap();
    let config = StackConfig::default()
        .with_udp(rivulet_netstack::udp::UdpConfig::default().with_local_ports(40000, 40001));
    let stack = Stack::spawn(qa, |_: Offer| {}, config).unwrap();
    let h = stack.handle();
    let local: [IpAddr; 1] = ["10.0.0.1".parse().unwrap()];
    rt.block_on(async {
        let first = h.bind_udp(&local, 0).await.unwrap();
        let second = h.bind_udp(&local, 0).await.unwrap();
        // The range is used up.
        let err = h.bind_udp(&local, 0).await.unwrap_err();
        assert!(err.to_string().contains("no free local port"), "{err}");
        // A port in use cannot be bound again.
        let err = h.bind_udp(&local, 40000).await.unwrap_err();
        assert!(err.to_string().contains("in use"), "{err}");
        // Dropping both halves releases it.
        drop(first);
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            match h.bind_udp(&local, 40000).await {
                Ok(again) => {
                    drop(again);
                    break;
                }
                Err(_) => {
                    assert!(tokio::time::Instant::now() < deadline, "never released");
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
        }
        drop(second);
    });
}

fn flow_context() -> FlowContext {
    FlowContext::new(
        Network::Tcp,
        Tag::new("test").unwrap(),
        addr("127.0.0.1:1"),
        Target::Socket(addr("10.0.0.2:80")),
        Generation::default(),
    )
}

#[test]
fn the_stack_is_a_dialer() {
    let pair = mem_pair(MemConfig::default());
    let (a, _) = pair.handles();
    let dialer = a.dialer(&["10.0.0.1".parse().unwrap(), "fd00::1".parse().unwrap()]);
    let caps = *dialer.capabilities();
    assert!(caps.tcp && !caps.multiplexed);
    let ctx = flow_context();
    pair.rt.block_on(async {
        for target in ["10.0.0.2:80", "[fd00::2]:80"] {
            let d = dialer
                .connect(&ctx, &Target::Socket(addr(target)))
                .await
                .unwrap();
            assert_eq!(round_trip(d, b"hello".to_vec()).await, b"hello");
        }
        let named = Target::Domain(DomainName::new("example.com").unwrap(), 80);
        let err = dialer.connect(&ctx, &named).await.unwrap_err();
        assert_eq!(err.kind, FlowErrorKind::Unsupported);
        // A family with no local address.
        let only_v4 = a.dialer(&["10.0.0.1".parse().unwrap()]);
        let err = only_v4
            .connect(&ctx, &Target::Socket(addr("[fd00::2]:80")))
            .await
            .unwrap_err();
        assert_eq!(err.kind, FlowErrorKind::Unsupported);
        // Datagrams through the dialer.
        let DatagramSession { mut recv, mut send } = dialer.open_datagrams(&ctx).await.unwrap();
        let mut buf = BufPool::new(1 << 16).allocate(send.headroom(), 2, 0);
        buf.append(b"ab");
        poll_fn(|cx| send.as_mut().poll_ready(cx)).await.unwrap();
        send.as_mut()
            .start_send(Datagram {
                peer: Target::Socket(addr("10.0.0.2:7")),
                payload: buf,
            })
            .unwrap();
        let reply = tokio::time::timeout(WAIT, poll_fn(|cx| recv.as_mut().poll_recv(cx)))
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(reply.payload.as_slice(), b"ba");
    });
}

#[test]
fn a_stopped_stack_fails_new_connects() {
    let pair = mem_pair(MemConfig::default());
    let (a, _) = pair.handles();
    let Pair { a: stack_a, b, rt } = pair;
    stack_a.stop().unwrap();
    rt.block_on(async {
        let err = a
            .connect_tcp(addr("10.0.0.1:0"), addr("10.0.0.2:80"))
            .await
            .unwrap_err();
        assert_eq!(err.kind, FlowErrorKind::Io);
        assert!(a.bind_udp(&["10.0.0.1".parse().unwrap()], 0).await.is_err());
    });
    drop(b);
}

// ----- Channels -----

/// Moves packets from one channel port to the other, as a tunnel would
/// (packets may carry tails; the receiving stack gets them whole).
async fn bridge(from: Arc<ChannelPort>, to: Arc<ChannelPort>) {
    let mut batch = Vec::new();
    loop {
        batch.clear();
        let n = poll_fn(|cx| from.poll_recv(cx, &mut batch, 64)).await;
        if n == 0 {
            return;
        }
        for packet in batch.drain(..) {
            let mut buf = BufPool::new(1 << 20).allocate(64, packet.len(), 0);
            for part in packet.parts() {
                buf.append(part);
            }
            let mut whole = Packet::new(buf, packet.offload);
            loop {
                match to.try_send(whole) {
                    Ok(()) => break,
                    Err(FeedError::Full(p)) => {
                        whole = p;
                        poll_fn(|cx| to.poll_send_ready(cx)).await;
                    }
                    Err(FeedError::Closed(_)) => return,
                }
            }
        }
    }
}

#[test]
fn two_stacks_over_channels() {
    let rt = runtime();
    let config = ChannelConfig::default().with_mtu(1280).with_capacity(256);
    let (qa, pa) = channel::pair(config).unwrap();
    let (qb, pb) = channel::pair(config).unwrap();
    let (pa, pb) = (Arc::new(pa), Arc::new(pb));
    rt.spawn(bridge(pa.clone(), pb.clone()));
    rt.spawn(bridge(pb, pa));
    let a = Stack::spawn(qa, serve(rt.handle()), StackConfig::default()).unwrap();
    let _b = Stack::spawn(qb, serve(rt.handle()), StackConfig::default()).unwrap();
    let h = a.handle();
    rt.block_on(async {
        let d = h
            .connect_tcp(addr("100.64.0.1:0"), addr("100.64.0.2:22"))
            .await
            .unwrap();
        let data = pattern(500_000, 9);
        assert!(round_trip(d, data.clone()).await == data);
    });
}

// One task rather than a device thread drives the dialing side. Lose
// the first SYN, then force the one-packet queue through backpressure.
#[tokio::test]
async fn task_stack_retries_and_wakes_a_blocked_sender() {
    let channel = ChannelConfig::default().with_mtu(1280).with_capacity(1);
    let (a, pa) = ChannelStack::new(channel, config());
    let h = a.handle();
    let (qb, pb) = channel::pair(channel).unwrap();
    let _b = Stack::spawn(qb, serve(&tokio::runtime::Handle::current()), config()).unwrap();
    let (pa, pb) = (Arc::new(pa), Arc::new(pb));
    let driver = tokio::spawn(a.run(|at| tokio::time::sleep_until(at.into())));
    tokio::time::timeout(WAIT, async {
        let connect = tokio::spawn(h.connect_tcp(addr("100.64.0.1:0"), addr("100.64.0.2:22")));
        let mut lost = Vec::new();
        assert_eq!(poll_fn(|cx| pa.poll_recv(cx, &mut lost, 1)).await, 1);
        tokio::spawn(bridge(pa.clone(), pb.clone()));
        tokio::spawn(bridge(pb, pa));
        let d = connect.await.unwrap().unwrap();
        let data = pattern(128 * 1024, 43);
        assert!(round_trip(d, data.clone()).await == data);
        driver.abort();
        assert!(driver.await.unwrap_err().is_cancelled());
        assert!(
            h.connect_tcp(addr("100.64.0.1:0"), addr("100.64.0.2:22"))
                .await
                .is_err()
        );
    })
    .await
    .unwrap();
}

/// Moves packets like [`bridge`], but at most `per_ms` each millisecond: a
/// tunnel slower than the stacks, so the sending stack's device fills.
async fn slow_bridge(from: Arc<ChannelPort>, to: Arc<ChannelPort>, per_ms: usize) {
    let mut batch = Vec::new();
    let mut tick = tokio::time::interval(Duration::from_millis(1));
    loop {
        tick.tick().await;
        batch.clear();
        let n = poll_fn(|cx| from.poll_recv(cx, &mut batch, per_ms)).await;
        if n == 0 {
            return;
        }
        for packet in batch.drain(..) {
            let mut buf = BufPool::new(1 << 20).allocate(64, packet.len(), 0);
            for part in packet.parts() {
                buf.append(part);
            }
            let mut whole = Packet::new(buf, packet.offload);
            loop {
                match to.try_send(whole) {
                    Ok(()) => break,
                    Err(FeedError::Full(p)) => {
                        whole = p;
                        poll_fn(|cx| to.poll_send_ready(cx)).await;
                    }
                    Err(FeedError::Closed(_)) => return,
                }
            }
        }
    }
}

/// Many connections sending at once overflow a device that drains slowly.
/// Connections passed over while it was full must send again once it takes
/// packets, not wait for a timer they never armed.
#[test]
fn connections_resume_after_the_device_was_full() {
    let rt = runtime();
    let config = ChannelConfig::default().with_mtu(1280).with_capacity(256);
    let (qa, pa) = channel::pair(config).unwrap();
    let (qb, pb) = channel::pair(config).unwrap();
    let (pa, pb) = (Arc::new(pa), Arc::new(pb));
    rt.spawn(slow_bridge(pa.clone(), pb.clone(), 10));
    rt.spawn(bridge(pb, pa));
    let a = Stack::spawn(qa, serve(rt.handle()), StackConfig::default()).unwrap();
    let _b = Stack::spawn(qb, serve(rt.handle()), StackConfig::default()).unwrap();
    let h = a.handle();
    rt.block_on(async {
        let sends: Vec<_> = (0..64)
            .map(|i| {
                let connect = h.connect_tcp(addr("100.64.0.1:0"), addr("100.64.0.2:22"));
                tokio::spawn(async move {
                    let data = pattern(64 * 1024, i);
                    round_trip(connect.await.unwrap(), data.clone()).await == data
                })
            })
            .collect();
        for (i, send) in sends.into_iter().enumerate() {
            // Without the retry, a stuck connection waits for its
            // keepalive, minutes away.
            let same = tokio::time::timeout(WAIT, send)
                .await
                .unwrap_or_else(|_| panic!("connection {i} stalled: {:?}", a.stats()))
                .unwrap();
            assert!(same, "connection {i} carried other data");
        }
    });
    assert!(a.stats().tcp_local_losses > 0, "the device never filled");
}
