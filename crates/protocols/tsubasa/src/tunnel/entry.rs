//! The winning handshake owns path zero (§4.1). Every other socket starts
//! with a probe under that same session, even when another address answered.
use super::*;
use futures_util::{StreamExt, stream::FuturesUnordered};
use rivulet_transport::carrier::ATTEMPT_DELAY;

impl Link {
    async fn resolve_entry(&self, target: &Target, attempt: usize) -> io::Result<SocketAddr> {
        let (name, port) = match target {
            Target::Domain(name, port) => (name, port),
            Target::Socket(addr) => return Ok(*addr),
        };
        let addrs = self
            .resolver
            .resolve(name, self.strategy)
            .await
            .map_err(|_| io::Error::other("Tsubasa server lookup failed"))?;
        if addrs.is_empty() {
            return Err(io::Error::other("no Tsubasa server address"));
        }
        let start = attempt % addrs.len();
        if self.settings.also.is_empty() {
            return Ok(SocketAddr::new(addrs[start], *port));
        }
        addrs[start..]
            .iter()
            .chain(&addrs[..start])
            .find_map(|&ip| crate::settings::unicast_server(ip, *port))
            .ok_or_else(|| io::Error::other("no unicast Tsubasa server address"))
    }

    pub(super) async fn open_paths(
        &self,
        key: &Psk,
        caps: Caps,
        attempt: usize,
    ) -> io::Result<(Session, Vec<Path>)> {
        let primary = self.settings.server.target();
        let mut entries = vec![None; self.settings.also.len() + 1];
        let (winner, session, wire) = if self.settings.also.is_empty() {
            let addr = self.resolve_entry(&primary, attempt).await?;
            entries[0] = Some(addr);
            let (session, wire) = Wire::connect(self, addr, key, caps).await?;
            (0, session, wire)
        } else {
            // DNS and the handshakes race within one overall timeout. Dropping
            // the remaining futures also drops their sockets and route guards.
            let mut lookups = std::iter::once(&primary)
                .chain(&self.settings.also)
                .enumerate()
                .map(|(i, target)| async move { (i, self.resolve_entry(target, attempt).await) })
                .collect::<FuturesUnordered<_>>();
            let mut dials = FuturesUnordered::new();
            let mut error = io::Error::from(io::ErrorKind::AddrNotAvailable);
            let start = Instant::now();
            let connected = loop {
                tokio::select! {
                    biased;
                    Some((i, result)) = lookups.next(), if !lookups.is_empty() => {
                        let Ok(addr) = result else { continue };
                        entries[i] = Some(addr);
                        let delay = (i + entries.len() - attempt % entries.len()) % entries.len();
                        dials.push(async move {
                            time::sleep_until(start + ATTEMPT_DELAY * delay as u32).await;
                            Wire::connect(self, addr, key, caps).await.map(|(session, wire)| (i, session, wire))
                        });
                    }
                    Some(result) = dials.next(), if !dials.is_empty() => match result {
                        Ok(connected) => break connected,
                        Err(e) if error.kind() != io::ErrorKind::Unsupported => error = e,
                        Err(_) => {}
                    },
                    else => return Err(error),
                }
            };
            drop(dials);
            // Allow a slower DNS response to join, without letting a missing
            // DNS answer hold a working numeric address indefinitely.
            let _ = time::timeout(ATTEMPT_DELAY, async {
                while let Some((i, result)) = lookups.next().await {
                    entries[i] = result.ok();
                }
            })
            .await;
            connected
        };
        let mut paths = vec![Path::new(wire)];
        for (index, addr) in entries.into_iter().enumerate() {
            let Some(addr) = addr else { continue };
            let count = if index == 0 { self.settings.paths } else { 1 };
            for _ in u8::from(index == winner)..count {
                if let Ok(socket) = Datagram::bind(&*self.egress, addr).await {
                    paths.push(Path::unconfirmed(socket));
                }
            }
        }
        Ok((session, paths))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use rivulet_core::{
        addr::DomainName,
        component::{BoxFuture, DirectSocket},
        error::FlowError,
    };
    use std::net::IpAddr;
    use tokio::net::UdpSocket;

    pub(in crate::tunnel) struct Local;
    impl DirectUdp for Local {
        fn bind(&self, ipv6: bool, port: u16) -> io::Result<Option<DirectSocket>> {
            assert!(!ipv6);
            let socket = std::net::UdpSocket::bind(("127.0.0.1", port))?;
            socket.set_nonblocking(true)?;
            Ok(Some(DirectSocket {
                socket,
                guard: None,
            }))
        }
    }
    impl Resolver for Local {
        fn resolve<'a>(
            &'a self,
            _: &'a DomainName,
            _: ResolveStrategy,
        ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
            Box::pin(std::future::pending())
        }
    }

    #[tokio::test]
    async fn silent_primary_can_rejoin_the_session_established_by_another_entry() {
        time::timeout(Duration::from_secs(4), async {
            let primary = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let other = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let settings = Settings::from_json(&serde_json::json!({
                "server":"127.0.0.1", "server_port":primary.local_addr().unwrap().port(),
                "also":[other.local_addr().unwrap().to_string(),"pending.example"],
                "paths":2, "password":"test", "pq":false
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
            let keys = Keys {
                exit: Psk(zeroize::Zeroizing::new([5; 32])),
                relay: None,
            };
            let answer = async {
                let mut init = [0; 512];
                let (n, source) = other.recv_from(&mut init).await.unwrap();
                let (reply, server) = keys.exit.test_peer(&init[..n]);
                other.send_to(&reply, source).await.unwrap();
                server
            };
            let (peer, mut server) = tokio::join!(link.establish(&keys, 0), answer);
            let mut peer = peer.unwrap();
            assert_eq!(peer.paths.len(), 3);
            assert!(peer.paths[0].live());
            assert!(!peer.paths[1].live() && !peer.paths[2].live());
            let mut buf = [0; 512];
            let announcement = peer.control.announce(Instant::now());
            peer.write(0, &announcement).await.unwrap();
            let n = other.recv(&mut buf).await.unwrap();
            let (path, _, body) = server.open(&buf[..n]).unwrap();
            assert_eq!(path, 0);
            assert!(body.windows(5).any(|w| w == [0x12, 3, 0, 1, 0x43]));
            peer.write(1, &[0x43]).await.unwrap();
            let source = loop {
                let (n, source) = primary.recv_from(&mut buf).await.unwrap();
                if buf[..4] != [0; 4] {
                    assert_eq!(server.open(&buf[..n]).unwrap(), (1, 0, vec![0x43]));
                    break source;
                }
            };
            // Neither an unauthenticated response nor an expired route gets data.
            peer.input(&mut link, 1, &[0; 32], None).await.unwrap();
            assert!(!peer.paths[1].live());
            primary
                .send_to(&server.seal(1, &[3]).unwrap(), source)
                .await
                .unwrap();
            let (index, n) = receive(&mut peer.paths, 0, &mut buf).await.unwrap();
            peer.input(&mut link, index, &buf[..n], None).await.unwrap();
            assert!(peer.paths[1].live());
            peer.paths[0].last -= DEAD;
            peer.send(vec![vec![3, 42]]).await.unwrap();
            let n = primary.recv(&mut buf).await.unwrap();
            assert_eq!(server.open(&buf[..n]).unwrap(), (1, 1, vec![3, 42]));
            peer.paths[0].fail();
            peer.write(0, &[0x43]).await.unwrap();
            assert!(!peer.paths[0].live());
            peer.input(&mut link, 0, &server.seal(0, &[3]).unwrap(), None)
                .await
                .unwrap();
            assert!(peer.paths[0].live());
        })
        .await
        .unwrap();
    }
}
