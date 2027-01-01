//! Loopback tests keep a real authenticated peer and the same Duplex through
//! a simulated suspend. The server never accepts another handshake.
use super::*;
use crate::crypto::Session;
use tokio::time::{advance, pause};

const SLEEP: u64 = 1 << 18;

struct Pair {
    server: UdpSocket,
    session: Session,
    source: SocketAddr,
    token: [u8; 4],
    routes: Arc<Routes>,
    network: Arc<Notify>,
    stream: Duplex,
    _handle: crate::streams::Handle,
    _send: mpsc::Sender<Vec<u8>>,
    task: tokio::task::JoinHandle<()>,
}

async fn settle() {
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
}

impl Pair {
    async fn start(caps: u64, offline: bool) -> Self {
        let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let settings = Arc::new(
            Settings::from_json(&serde_json::json!({
                "server":"127.0.0.1", "server_port":server.local_addr().unwrap().port(),
                "password":"test", "pq":false, "streams":true
            }))
            .unwrap(),
        );
        let keys = Arc::new(tunnel::Keys::new(&settings, |_| Ok(psk())).unwrap());
        let routes = Arc::new(Routes {
            guards: Arc::default(),
            generation: AtomicU64::new(0),
            timeout_on_rebind: offline,
        });
        let (send, outgoing) = mpsc::channel(1);
        let link = tunnel::Link {
            settings,
            egress: routes.clone(),
            direct: None,
            resolver: Arc::new(Offline),
            strategy: context().strategy,
            streams: None,
            outgoing: tunnel::Source::Stack(outgoing),
            incoming: mpsc::channel(1).0,
        };
        let answer = async {
            let mut init = [0; 512];
            let (n, addr) = server.recv_from(&mut init).await.unwrap();
            let (reply, session) = psk().test_peer_with_caps(&init[..n], caps);
            server.send_to(&reply, addr).await.unwrap();
            (session, addr)
        };
        let network = Arc::new(Notify::new());
        let (prepared, (session, source)) =
            tokio::join!(link.prepare(keys, context().pool, network.clone()), answer);
        let (handle, run) = prepared.unwrap();
        let handle = handle.unwrap();
        pause();
        let task = tokio::spawn(run);
        let stream = handle
            .connect("192.0.2.1:80".parse().unwrap())
            .await
            .unwrap();
        let mut pair = Self {
            server,
            session,
            source,
            token: [0; 4],
            routes,
            network,
            stream,
            _handle: handle,
            _send: send,
            task,
        };
        assert_eq!(pair.packet().await[0], 0xc3);
        let open = pair.packet().await;
        assert_eq!(open[0], 15);
        assert_eq!(&open[7..10], &[1, 0, 14]);
        pair.token.copy_from_slice(&open[3..7]);
        pair
    }

    async fn packet(&mut self) -> Vec<u8> {
        // Keep the runtime busy while waiting for loopback I/O. Paused
        // Tokio time would otherwise advance directly to the next retry.
        let mut buf = [0; 2048];
        for _ in 0..1000 {
            tokio::select! {
                result = self.server.recv_from(&mut buf) => {
                    let (n, addr) = result.unwrap();
                    self.source = addr;
                    let (path, _, frame) = self.session.open(&buf[..n]).unwrap();
                    assert_eq!(path,0);
                    return frame;
                }
                _ = tokio::task::yield_now()=>{}
            }
        }
        panic!("missing authenticated packet")
    }

    fn frame(&self, bytes: &[u8]) -> Vec<u8> {
        let mut frame = vec![15, 0, bytes.len() as u8];
        frame.extend(self.token);
        frame.extend(bytes);
        frame
    }

    async fn reply(&mut self, frame: &[u8]) -> Vec<u8> {
        let bytes = self.session.seal(0, frame).unwrap();
        self.server.send_to(&bytes, self.source).await.unwrap();
        settle().await;
        bytes
    }

    async fn read(&mut self) -> io::Result<Vec<u8>> {
        let result = poll_fn(|cx| self.stream.recv.as_mut().poll_recv(cx)).await?;
        Ok(result.unwrap().as_slice().to_vec())
    }

    async fn wake(&self, seconds: u64) {
        self.routes.generation.fetch_add(1, Ordering::Relaxed);
        advance(Duration::from_secs(seconds)).await;
        settle().await;
    }

    async fn closed(mut self) {
        settle().await;
        assert!(self.task.is_finished());
        assert_eq!(
            self.read().await.unwrap_err().kind(),
            io::ErrorKind::ConnectionReset
        );
        assert_eq!(Arc::strong_count(&self.routes.guards), 1);
        assert!(self._send.is_closed());
        self.task.await.unwrap();
        tokio::time::resume();
    }
}

#[tokio::test]
async fn wake_keeps_stream_offsets_and_retries_only_unacknowledged_packets() {
    let mut p = Pair::start(CAP | SLEEP, false).await;
    let old = p.frame(&[0, 5, 13, 1, 0, 0, 0, 1, 0, 1, 0, 1, 0, 1, b'a', 11, 0, 0]);
    let replay = p.reply(&old).await;
    assert_eq!(p.read().await.unwrap(), b"a");
    assert_eq!(p.packet().await[0] & 0x3f, 15);
    let mut buf = context().pool.allocate(0, 3, 0);
    buf.append(b"xyz");
    p.stream.send.as_mut().start_send(buf).unwrap();
    let upload = p.packet().await;
    assert_eq!(&upload[3..7], &p.token);
    assert_eq!(upload[7], 2);
    p.wake(180).await;
    assert_eq!(p.packet().await, [0x43]);
    assert_eq!(Arc::strong_count(&p.routes.guards), 2);
    p.server.send_to(&replay, p.source).await.unwrap();
    let mut forged = p.session.seal(0, &[3]).unwrap();
    forged[13] ^= 1;
    p.server.send_to(&forged, p.source).await.unwrap();
    settle().await;
    assert_eq!(
        p.server.try_recv(&mut [0; 512]).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );

    p.reply(&[3]).await;
    assert_eq!(p.packet().await[0], 0x80); // A path report after the gap.
    assert_eq!(p.packet().await[0] & 0x3f, 3);
    assert_eq!(p.packet().await[7], 0);
    assert_eq!(p.packet().await, upload);
    p.reply(&old).await; // Fresh outer counter, duplicate stream data.
    p.reply(&p.frame(&[0, 5, 13, 2, 0, 0, 0, 2, 1, 1, 0, 1, 1, 1, b'b', 11, 0, 0]))
        .await;
    assert_eq!(p.read().await.unwrap(), b"b");
    p.reply(&p.frame(&[0, 2, 15, 15])).await;
    p.closed().await;
}

#[tokio::test]
async fn silent_rebind_and_unauthenticated_input_cannot_extend_the_deadline() {
    for (caps, limit) in [(CAP, 120), (CAP | SLEEP, 86_400)] {
        let mut p = Pair::start(caps, false).await;
        p.wake(limit - 1).await;
        assert_eq!(p.packet().await, [0x43]);
        p.server.send_to(&[0; 48], p.source).await.unwrap();
        settle().await;
        assert!(!p.task.is_finished());
        p.wake(1).await;
        p.closed().await;
    }

    let p = Pair::start(CAP, true).await;
    p.wake(60).await;
    assert!(!p.task.is_finished());
    assert_eq!(Arc::strong_count(&p.routes.guards), 1);
    p.wake(60).await;
    p.closed().await;
}

#[tokio::test]
async fn peer_release_during_recovery_terminates_without_sending_an_open() {
    let mut p = Pair::start(CAP, false).await;
    p.wake(55).await;
    assert_eq!(p.packet().await, [0x43]);
    p.reply(&[3, 2, 0]).await;
    assert!(p.server.try_recv(&mut [0; 512]).is_err());
    p.closed().await;
}

#[tokio::test]
async fn wake_keeps_the_short_stream_alias_and_acknowledges_on_the_new_path() {
    let mut p = Pair::start(CAP | SLEEP | crate::crypto::SHORT, false).await;
    let alias = p.token[3];
    p.reply(&p.frame(&[0, 5, 13, 1, 0, 0, 0])).await;
    p.packet().await;
    p.wake(180).await;
    assert_eq!(p.packet().await, [0x43]);
    p.reply(&[0x13, alias, 1, 0, 0x18, 1, 0, b'c', 0, 0, 0])
        .await;
    assert_eq!(p.read().await.unwrap(), b"c");
    let receipt = p.packet().await;
    assert_eq!(receipt[0] & 0x3f, 0x13);
    assert_eq!(receipt[1], alias);
    p.task.abort();
    assert!(p.task.await.unwrap_err().is_cancelled());
}

#[tokio::test]
async fn wake_notification_starts_a_probe_without_outgoing_data_or_a_timer() {
    let mut p = Pair::start(CAP, false).await;
    p.reply(&p.frame(&[0, 5, 13, 1, 0, 0, 0])).await;
    p.packet().await; // Receipt.
    p.routes.generation.fetch_add(1, Ordering::Relaxed);
    p.network.notify_waiters();
    assert_eq!(p.packet().await, [0x43]);
    p.reply(&p.frame(&[1, 0, 1, 0, 1, 0, 1, b'c', 11, 0, 0]))
        .await;
    assert_eq!(p.read().await.unwrap(), b"c");
    p.routes.generation.fetch_add(1, Ordering::Relaxed);
    p.network.notify_waiters();
    settle().await;
    p.task.abort();
    assert!((&mut p.task).await.unwrap_err().is_cancelled());
    assert_eq!(Arc::strong_count(&p.routes.guards), 1);
    assert_eq!(
        p.read().await.unwrap_err().kind(),
        io::ErrorKind::ConnectionReset
    );
}

#[tokio::test]
async fn a_silent_path_preserves_the_unacknowledged_open_after_eight_retries() {
    let mut p = Pair::start(CAP, false).await;
    for _ in 0..8 {
        advance(Duration::from_secs(3)).await;
        loop {
            let packet = p.packet().await;
            if packet[0] == 15 {
                assert_eq!(&packet[3..7], &p.token);
                assert_eq!(packet[7], 1);
                break;
            }
        }
    }
    advance(Duration::from_secs(3)).await;
    // Ignore declarations due on the old path.
    while p.packet().await != [0x43] {}
    p.reply(&[3]).await;
    assert_eq!(p.packet().await[0] & 0x3f, 3);
    let retried = p.packet().await;
    assert_eq!(&retried[3..7], &p.token);
    assert_eq!(retried[7], 1);
    p.reply(&[3, 2, 0]).await;
    p.closed().await;
}
