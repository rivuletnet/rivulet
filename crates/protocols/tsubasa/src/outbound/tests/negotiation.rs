use super::*;
use crate::{crypto::Psk, streams::CAP};
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::{net::UdpSocket, time::timeout};

mod resume;

struct Routes {
    guards: Arc<()>,
    generation: AtomicU64,
    timeout_on_rebind: bool,
}

impl DirectUdp for Routes {
    fn bind(&self, _: bool, port: u16) -> io::Result<Option<DirectSocket>> {
        if self.timeout_on_rebind && self.generation() != 0 {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let socket = std::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, port))?;
        socket.set_nonblocking(true)?;
        Ok(Some(DirectSocket {
            socket,
            guard: Some(Box::new(self.guards.clone())),
        }))
    }

    fn generation(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }
}

fn psk() -> Psk {
    Psk(zeroize::Zeroizing::new([18; 32]))
}

async fn answer(server: &UdpSocket, caps: u64) {
    let mut init = [0; 512];
    let (n, addr) = server.recv_from(&mut init).await.unwrap();
    // An unauthenticated refusal must never decide the TCP mode.
    let mut forged = psk().test_reply(&init[..n], 0);
    forged[80] ^= 1;
    server.send_to(&forged, addr).await.unwrap();
    server
        .send_to(&psk().test_reply(&init[..n], caps), addr)
        .await
        .unwrap();
}

#[tokio::test]
async fn only_the_authenticated_exit_selects_the_mode_and_rebind_cannot_change_it() {
    timeout(Duration::from_secs(3), async {
        for (mode, caps, timeout_on_rebind) in [
            (Some(true), 0, false),
            (Some(true), CAP, true),
            (None, CAP, false),
            (None, 0, false),
            (None, CAP, true),
        ] {
            let server = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let mut node = serde_json::json!({
                "server": "127.0.0.1", "server_port": server.local_addr().unwrap().port(),
                "password": "test", "pq": false, "paths": 3
            });
            if let Some(mode) = mode {
                node["streams"] = mode.into();
            }
            let settings = Arc::new(Settings::from_json(&node).unwrap());
            let keys = Arc::new(tunnel::Keys::new(&settings, |_| Ok(psk())).unwrap());
            let routes = Arc::new(Routes {
                guards: Arc::default(),
                generation: AtomicU64::new(0),
                timeout_on_rebind,
            });
            let (send, outgoing) = mpsc::channel(1);
            let (incoming, _recv) = mpsc::channel(1);
            let link = tunnel::Link {
                settings,
                egress: routes.clone(),
                direct: None,
                resolver: Arc::new(Offline),
                strategy: context().strategy,
                streams: None,
                outgoing: tunnel::Source::Stack(outgoing),
                incoming,
            };
            let (prepared, ()) = tokio::join!(
                link.prepare(keys, context().pool, Arc::default()),
                answer(&server, caps)
            );
            if mode == Some(true) && caps == 0 {
                assert_eq!(prepared.err().unwrap().kind(), io::ErrorKind::Unsupported);
                continue;
            }
            let (streams, run) = prepared.unwrap();
            assert_eq!(streams.is_some(), caps == CAP);

            // A queued datagram wakes the tunnel after a route change. The new
            // session times out or announces the other mode. No path may send it.
            routes.generation.store(1, Ordering::Relaxed);
            send.send(vec![0x45; 20]).await.unwrap();
            if timeout_on_rebind {
                run.await;
            } else {
                tokio::join!(run, answer(&server, caps ^ CAP));
            }
            assert!(send.is_closed());
            assert_eq!(
                server.try_recv(&mut [0; 512]).unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
        }
    })
    .await
    .unwrap();
}
