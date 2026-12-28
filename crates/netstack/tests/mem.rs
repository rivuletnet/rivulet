//! The in-memory device: readiness through a real poller, capacity and
//! writability, and impairments.
#[cfg(unix)]
use mio::{Events, Interest, Poll, Token, unix::SourceFd};
use rivulet_core::{
    buf::BufPool,
    packet::{Offload, OffloadCaps, Packet, PacketQueue},
};
use rivulet_netstack::mem::{self, Impairment, MemConfig};
use std::time::{Duration, Instant};

fn packet(tag: u32, len: usize) -> Packet {
    let mut buf = BufPool::new(1 << 20).allocate(0, len.max(4), 0);
    buf.append(&tag.to_be_bytes());
    buf.append(&vec![0; len.saturating_sub(4)]);
    Packet::new(buf, Offload::none())
}
fn tag(p: &Packet) -> u32 {
    u32::from_be_bytes(p.buf.as_slice()[..4].try_into().unwrap())
}
#[cfg(unix)]
fn events_for(poll: &mut Poll, wait: Duration) -> (bool, bool) {
    let mut events = Events::with_capacity(8);
    poll.poll(&mut events, Some(wait)).unwrap();
    let readable = events.iter().any(|e| e.is_readable());
    let writable = events.iter().any(|e| e.is_writable());
    (readable, writable)
}

/// Waits for the device to say that it can be read.
#[cfg(unix)]
fn wait_readable(device: &mem::MemQueue, wait: Duration) {
    let mut poll = Poll::new().unwrap();
    let fd = device.readiness().raw_fd();
    poll.registry()
        .register(&mut SourceFd(&fd), Token(0), Interest::READABLE)
        .unwrap();
    assert!(events_for(&mut poll, wait).0);
}
#[cfg(windows)]
fn wait_readable(device: &mem::MemQueue, wait: Duration) {
    let rivulet_core::packet::Readiness::Event(event) = device.readiness();
    let waiter = rivulet_windows::event::Waiter::new().unwrap();
    assert_eq!(waiter.wait(&[event], Some(wait)).unwrap(), Some(0));
}

#[cfg(unix)]
#[test]
fn readiness_follows_packets_and_capacity() {
    let (mut a, mut b) =
        mem::pair(MemConfig::default().with_capacity(4).with_headroom(32)).unwrap();
    let mut poll = Poll::new().unwrap();
    let fd = a.readiness().raw_fd();
    poll.registry()
        .register(
            &mut SourceFd(&fd),
            Token(0),
            Interest::READABLE | Interest::WRITABLE,
        )
        .unwrap();
    // Initially writable, not readable.
    assert_eq!(
        events_for(&mut poll, Duration::from_millis(50)),
        (false, true)
    );
    assert_eq!(
        events_for(&mut poll, Duration::from_millis(20)),
        (false, false),
        "edge-triggered"
    );
    b.send(packet(1, 60)).unwrap();
    assert!(events_for(&mut poll, Duration::from_secs(1)).0);
    let mut out = Vec::new();
    assert_eq!(a.try_recv(&mut out, 16).unwrap(), 1);
    assert_eq!(tag(&out[0]), 1);
    assert_eq!(
        out[0].buf.headroom(),
        32,
        "received buffers carry the configured headroom"
    );
    assert_eq!(
        a.try_recv(&mut out, 16).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );

    // Fill a -> b: the fifth packet does not fit and a stops being writable.
    let mut batch: Vec<_> = (0..6).map(|i| packet(i, 100)).collect();
    assert_eq!(a.try_send(&mut batch).unwrap(), 4);
    assert_eq!(batch.len(), 2);
    assert_eq!(
        a.try_send(&mut batch).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    let _ = events_for(&mut poll, Duration::from_millis(20));
    assert_eq!(
        events_for(&mut poll, Duration::from_millis(50)),
        (false, false)
    );
    // Draining at b makes a writable again.
    let got = b.recv_timeout(Duration::from_secs(1)).unwrap();
    assert_eq!(tag(&got), 0);
    assert!(events_for(&mut poll, Duration::from_secs(1)).1);
    assert_eq!(a.try_send(&mut batch).unwrap(), 1);
}

#[test]
fn oversized_and_unsupported_offload_is_rejected() {
    let mut caps = OffloadCaps::default();
    caps.max_packet = 1500;
    let (mut a, mut b) = mem::pair(MemConfig::default().with_mtu(1500).with_offload(caps)).unwrap();
    let mut batch = vec![packet(1, 1501), packet(2, 1500)];
    let mut csum = packet(3, 100);
    csum.offload = Offload::none().with_checksum(rivulet_core::packet::ChecksumOffload {
        start: 20,
        offset: 6,
    });
    batch.push(csum);
    assert_eq!(a.try_send(&mut batch).unwrap(), 3);
    assert_eq!(a.stats().rejected, 2);
    assert_eq!(tag(&b.recv_timeout(Duration::from_secs(1)).unwrap()), 2);
    assert!(b.recv_timeout(Duration::from_millis(20)).is_none());
}

#[test]
fn impairments_are_deterministic_and_counted() {
    let run = || {
        let imp = Impairment::none()
            .with_loss(0.2)
            .with_duplicate(0.1)
            .with_seed(42);
        let (mut a, mut b) = mem::pair(
            MemConfig::default()
                .with_capacity(10_000)
                .with_impairments(imp, Impairment::none()),
        )
        .unwrap();
        let mut batch: Vec<_> = (0..2000).map(|i| packet(i, 40)).collect();
        assert_eq!(a.try_send(&mut batch).unwrap(), 2000);
        let mut got = Vec::new();
        while b.try_recv(&mut got, 512).is_ok() {}
        (a.stats(), got.iter().map(tag).collect::<Vec<_>>())
    };
    let (stats, tags) = run();
    assert_eq!(run().1, tags, "same seed, same outcome");
    assert_eq!(stats.sent, 2000);
    assert!((300..500).contains(&stats.lost), "{stats:?}");
    assert!((100..250).contains(&stats.duplicated), "{stats:?}");
    assert_eq!(stats.delivered, 2000 - stats.lost + stats.duplicated);
    assert_eq!(tags.len() as u64, stats.delivered);
    assert!(
        tags.windows(2).all(|w| w[0] <= w[1]),
        "loss and duplication keep order"
    );
}

#[test]
fn delay_and_reorder_use_real_time() {
    let imp = Impairment::none()
        .with_delay(Duration::from_millis(30))
        .with_reorder(0.3, Duration::from_millis(20))
        .with_seed(7);
    let (mut a, mut b) =
        mem::pair(MemConfig::default().with_impairments(imp, Impairment::none())).unwrap();
    let start = Instant::now();
    let mut batch: Vec<_> = (0..50).map(|i| packet(i, 40)).collect();
    a.try_send(&mut batch).unwrap();
    assert!(
        b.try_recv(&mut Vec::new(), 64).is_err(),
        "nothing before the delay"
    );
    // The timer thread releases packets and the poller sees it.
    wait_readable(&b, Duration::from_secs(2));
    assert!(start.elapsed() >= Duration::from_millis(30));
    let mut got = Vec::new();
    while got.len() < 50 {
        if let Some(p) = b.recv_timeout(Duration::from_secs(2)) {
            got.push(tag(&p));
        } else {
            panic!("only {} packets arrived", got.len());
        }
    }
    let reordered = a.stats().reordered;
    assert!(reordered > 0);
    assert!(
        got.windows(2).any(|w| w[0] > w[1]),
        "some packets overtook others"
    );
    got.sort_unstable();
    assert_eq!(got, (0..50).collect::<Vec<_>>());
}
