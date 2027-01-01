use super::*;
use crate::tunnel::entry::tests::Local;
use tokio::net::UdpSocket;

// One window of 1 KiB datagrams, with gaps in the authenticated counters.
fn traffic(path: &mut Health, received: u64, lost: u64) {
    let first = path.highest.unwrap_or(0) + 1;
    for n in 0..received {
        path.record(first + n + lost, 1024);
    }
}

fn established(count: usize) -> Rotation {
    let mut r = Rotation::new(count);
    for _ in 0..3 {
        for path in &mut r.paths {
            traffic(path, 4096, 0);
        }
        assert!(r.tick(r.next.unwrap_or(r.retry), |_| true).is_none());
    }
    r
}

fn degrade(r: &mut Rotation) {
    for (i, path) in r.paths.iter_mut().enumerate() {
        traffic(path, 160, 80 + 40 * i as u64);
    }
}

#[test]
fn requires_volume_sustained_loss_and_a_rate_drop_on_all_active_routes() {
    let mut r = established(2);
    for _ in 0..4 {
        traffic(&mut r.paths[0], 160, 80);
        traffic(&mut r.paths[1], 4096, 0);
        assert_eq!(r.tick(r.next.unwrap(), |_| true), None);
    }
    degrade(&mut r);
    assert_eq!(r.tick(r.next.unwrap(), |_| true), None);
    for _ in 0..4 {
        traffic(&mut r.paths[0], 160, 80);
        traffic(&mut r.paths[1], 160, 0);
        assert_eq!(r.tick(r.next.unwrap(), |_| true), None);
    }
    let mut r = established(1);
    for _ in 0..3 {
        traffic(&mut r.paths[0], 4096, 2000);
        assert_eq!(r.tick(r.next.unwrap(), |_| true), None);
    }
    assert_eq!(r.tick(r.next.unwrap(), |_| true), None);
    assert!(r.next.is_none());
    for _ in 0..3 {
        degrade(&mut r);
        assert_eq!(r.tick(Instant::now(), |_| true), None);
    }
}

#[test]
fn worst_first_then_only_peers_still_degraded_after_a_clear_gain() {
    let mut r = established(4);
    degrade(&mut r);
    assert_eq!(r.tick(r.next.unwrap(), |_| true), None);
    degrade(&mut r);
    assert_eq!(r.tick(r.next.unwrap(), |_| true), Some(3));
    traffic(&mut r.paths[0], 160, 80);
    traffic(&mut r.paths[1], 160, 120);
    traffic(&mut r.paths[2], 4096, 0); // already recovered
    traffic(&mut r.paths[3], 8192, 0);
    assert_eq!(r.tick(r.next.unwrap(), |_| true), Some(1));
    for i in [1, 2, 3] {
        traffic(&mut r.paths[i], 4096, 0);
    }
    traffic(&mut r.paths[0], 160, 80);
    assert_eq!(r.tick(r.next.unwrap(), |_| true), Some(0));
    for path in &mut r.paths {
        traffic(path, 4096, 0);
    }
    assert_eq!(r.tick(r.next.unwrap(), |_| true), None);
    assert!(r.trial.is_none());
}

#[test]
fn a_shared_bottleneck_backs_off_instead_of_churning_sockets() {
    let mut r = established(2);
    for delay in [30, 60, 120, 240, 300, 300] {
        let until = r.retry.max(r.next.unwrap()) + WINDOW * 2;
        while r.trial.is_none() {
            degrade(&mut r);
            let now = r.next.unwrap();
            assert!(now <= until);
            if r.tick(now, |_| true).is_some() {
                assert!(now >= r.retry);
            }
        }
        degrade(&mut r);
        let now = r.next.unwrap();
        assert_eq!(r.tick(now, |_| true), None);
        assert_eq!(r.retry, now + Duration::from_secs(delay));
    }
}

#[test]
fn only_downloads_arm_the_timer_and_control_packets_fill_counter_gaps() {
    let mut r = Rotation::new(1);
    let now = Instant::now();
    for n in 0..512 {
        r.record(0, n, &[3; 1024], now);
    }
    assert!(r.next.is_none());
    for n in (512..1024).rev() {
        let mut frame = [0; 1024];
        frame[0] = [1, 2, 7, 15, 0, 3, 8, 0, 0x13, 0x14, 0x15, 0x16, 0, 3, 8, 15][n as usize % 16];
        r.record(0, n, &frame, now);
    }
    assert_eq!(r.next, Some(now + WINDOW));
    let sample = r.paths[0].sample();
    assert_eq!(sample.loss, 0);
    assert_eq!(sample.bytes, 256 * 1024);
}

#[test]
fn control_packets_reordering_and_late_timer_do_not_trigger_a_probe() {
    let mut r = established(1);
    let now = r.next.unwrap();
    for n in (12289..12489).rev() {
        r.record(0, n, &[3; 1024], now);
    }
    assert_eq!(r.tick(now, |_| true), None);
    assert!(r.next.is_none());
    let mut r = established(1);
    degrade(&mut r);
    assert_eq!(r.tick(r.next.unwrap(), |_| true), None);
    degrade(&mut r);
    assert_eq!(r.tick(r.next.unwrap() + WINDOW, |_| true), None);
    assert!(r.next.is_none());
}

async fn packet(socket: &UdpSocket, server: &mut Session, number: u64, body: &[u8]) -> SocketAddr {
    let mut buf = [0; 2048];
    let (n, source) = socket.recv_from(&mut buf).await.unwrap();
    assert_eq!(server.open(&buf[..n]).unwrap(), (0, number, body.to_vec()));
    source
}

enum Outcome {
    Silent,
    Forged,
    NoGain,
    Faster,
    Wake,
}

async fn exercise(outcome: Outcome) {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addr = socket.local_addr().unwrap();
    let settings = Settings::from_json(&serde_json::json!({
        "server":"127.0.0.1", "server_port":addr.port(), "password":"test", "pq":false
    }))
    .unwrap();
    let mut link = Link {
        settings: Arc::new(settings),
        egress: Arc::new(Local),
        resolver: Arc::new(Local),
        strategy: ResolveStrategy::PreferIpv4,
        direct: None,
        streams: None,
        outgoing: Source::Stack(mpsc::channel(1).1),
        incoming: mpsc::channel(1).0,
    };
    let key = Psk(zeroize::Zeroizing::new([5; 32]));
    let caps = if matches!(outcome, Outcome::Wake) {
        crate::streams::CAP | resume::SLEEP | crate::control::SHORT_REPORTS
    } else {
        0
    };
    let (handshake, init) = key.initiate(false, caps).unwrap();
    let (reply, mut server) = key.test_peer_with_caps(&init, caps);
    let path = Path::new(Wire::Datagram(Datagram::bind(&Local, addr).await.unwrap()));
    let mut peer = Peer::new(
        handshake.finish(&reply).unwrap(),
        vec![path],
        &link.settings,
        false,
        false,
        false,
    );
    peer.rotation = established(1);
    degrade(&mut peer.rotation);
    assert!(
        peer.rotate(&link, peer.rotation.next.unwrap())
            .await
            .is_none()
    );
    peer.write(0, &[1, 42]).await.unwrap();
    let original = packet(&socket, &mut server, 0, &[1, 42]).await;
    degrade(&mut peer.rotation);
    let mut probe = peer
        .rotate(&link, peer.rotation.next.unwrap())
        .await
        .unwrap();
    let new = packet(&socket, &mut server, 1, &[0x43]).await;
    assert_ne!(original, new);
    // The old socket still carries data until a reply authenticates.
    peer.write(0, &[1, 43]).await.unwrap();
    assert_eq!(packet(&socket, &mut server, 2, &[1, 43]).await, original);
    let reply = server.seal(0, &[3]).unwrap();
    match outcome {
        Outcome::Silent => probe.deadline = Instant::now(),
        Outcome::Forged => {
            socket.send_to(&[0; 32], new).await.unwrap();
        }
        _ => {
            socket.send_to(&reply, new).await.unwrap();
        }
    }
    let read = probe.read().await;
    peer.probed(&mut link, probe, read).await.unwrap();
    if matches!(outcome, Outcome::Wake) {
        assert_eq!(packet(&socket, &mut server, 3, &[0x43]).await, new);
        assert!(peer.rotation.backup.is_some());
        assert!(peer.retention.is_some());
        // A network change during the trial must discard its fallback socket.
        let generation = link.egress.generation();
        let mut buf = [0; 2048];
        let answer = async {
            let rebound = packet(&socket, &mut server, 4, &[0x43]).await;
            socket
                .send_to(&server.seal(0, &[3]).unwrap(), rebound)
                .await
                .unwrap();
            rebound
        };
        let (result, rebound) =
            tokio::join!(peer.probe_session(&mut link, generation, &mut buf), answer);
        result.unwrap();
        assert!(!peer.restore().await);
        assert!(peer.rotation.trial.is_none());
        peer.write(0, &[1, 44]).await.unwrap();
        assert_eq!(packet(&socket, &mut server, 5, &[1, 44]).await, rebound);
        return;
    }
    let mut number = 3;
    if matches!(outcome, Outcome::NoGain | Outcome::Faster) {
        assert_eq!(packet(&socket, &mut server, number, &[0x43]).await, new);
        number += 1;
        assert!(peer.session.open(&reply).is_err());
        if matches!(outcome, Outcome::Faster) {
            traffic(&mut peer.rotation.paths[0], 2048, 0);
        }
        assert!(
            peer.rotate(&link, peer.rotation.next.unwrap())
                .await
                .is_none()
        );
    }
    let selected = if matches!(outcome, Outcome::Faster) {
        new
    } else {
        assert_eq!(
            packet(&socket, &mut server, number, &[0x43]).await,
            original
        );
        number += 1;
        assert!(peer.rotation.retry > Instant::now());
        original
    };
    assert!(peer.rotation.backup.is_none());
    assert!(peer.rotation.trial.is_none());
    peer.write(0, &[1, 44]).await.unwrap();
    assert_eq!(
        packet(&socket, &mut server, number, &[1, 44]).await,
        selected
    );
}

#[tokio::test]
async fn same_session_changes_port_only_after_authentication_and_restores_without_replay() {
    for outcome in [
        Outcome::Silent,
        Outcome::Forged,
        Outcome::NoGain,
        Outcome::Faster,
        Outcome::Wake,
    ] {
        time::timeout(Duration::from_secs(2), exercise(outcome))
            .await
            .unwrap();
    }
}
