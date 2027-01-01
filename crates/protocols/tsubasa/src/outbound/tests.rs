use super::*;
use rivulet_core::{component::DirectSocket, datagram::Datagram, flow::Network, tag::Tag};

use std::{
    future::{pending, poll_fn},
    io,
    task::{Context, Waker},
};

struct Offline;

impl Dialer for Offline {
    fn capabilities(&self) -> &Capabilities {
        &CAPABILITIES
    }

    fn connect<'a>(
        &'a self,
        _: &'a FlowContext,
        _: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        panic!("direct TCP connection")
    }

    fn open_datagrams<'a>(
        &'a self,
        _: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        panic!("direct UDP session")
    }
}

impl DirectUdp for Offline {
    fn bind(&self, _: bool, _: u16) -> io::Result<Option<DirectSocket>> {
        panic!("unexpected tunnel socket")
    }
}

impl Resolver for Offline {
    fn resolve<'a>(
        &'a self,
        name: &'a DomainName,
        _: ResolveStrategy,
    ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
        match name.as_str() {
            "v6.example" => Box::pin(async { Ok(vec!["2001:db8::1".parse().unwrap()]) }),
            "pending.example" => Box::pin(pending()),
            _ => panic!("unexpected name"),
        }
    }
}

fn settings() -> ValidatedSettings {
    TsubasaFactory.validate(&serde_json::json!({"server":"tunnel.example","server_port":1234,"password":"secret","address":"10.1.2.3/24","fec":false})).unwrap()
}

fn context() -> BuildContext {
    BuildContext::new(
        Arc::new(Offline),
        Arc::new(Offline),
        BufPool::new(1 << 20),
        CancellationToken::new(),
    )
}

fn flow(name: &str) -> FlowContext {
    FlowContext::new(
        Network::Tcp,
        Tag::new("test").unwrap(),
        "127.0.0.1:3000".parse().unwrap(),
        Target::Domain(DomainName::new(name).unwrap(), 99),
        Default::default(),
    )
}

#[test]
fn requires_direct_udp_and_refuses_detour() {
    assert!(TsubasaFactory.build(&settings(), context()).is_err());
    let mut ctx = context().with_direct_udp(Arc::new(Offline));
    ctx.detoured = true;
    assert!(TsubasaFactory.build(&settings(), ctx).is_err());
}

#[tokio::test]
async fn unusable_targets_do_not_start_a_tunnel_or_bypass_it() {
    let udp = Arc::new(Offline);
    let ctx = context().with_direct_udp(udp.clone());
    let cancel = ctx.cancel.clone();
    let owners = Arc::strong_count(&udp);
    let outbound = TsubasaFactory.build(&settings(), ctx).unwrap();
    let mut v6 = flow("v6.example");
    v6.to_self = true;
    let err = outbound
        .connect(&v6, v6.original_target())
        .await
        .unwrap_err();
    assert_eq!(err.kind, FlowErrorKind::Unsupported);

    let lookup = flow("pending.example");
    let mut dial = outbound.connect(&lookup, lookup.original_target());
    assert!(
        dial.as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    cancel.cancel();
    assert_eq!(dial.await.unwrap_err().kind, FlowErrorKind::Cancelled);
    assert_eq!(
        Arc::strong_count(&udp),
        owners,
        "only the connector holds egress"
    );
}

#[tokio::test]
async fn session_key_lifetime_matches_the_outbound() {
    let connector = Connector {
        network: Arc::default(),
        #[cfg(target_os = "ios")]
        base_dir: None,
        #[cfg(not(target_os = "ios"))]
        key: Arc::default(),
        settings: settings().downcast_ref::<Arc<Settings>>().unwrap().clone(),
        egress: Arc::new(Offline),
        direct: None,
        node_resolver: Arc::new(Offline),
        strategy: context().strategy,
        pool: context().pool,
        compact: true,
        cancel: CancellationToken::new(),
    };
    #[cfg(target_os = "ios")]
    assert_eq!(connector.psk().await.unwrap_err().kind, FlowErrorKind::Auth);
    #[cfg(not(target_os = "ios"))]
    {
        let (first, other) = tokio::try_join!(connector.psk(), connector.psk()).unwrap();
        assert!(Arc::ptr_eq(&first, &other));
        let key = Arc::downgrade(&first);
        drop((first, other));
        assert!(key.upgrade().is_some());
        drop(connector);
        assert!(key.upgrade().is_none());
    }
}

fn tunnel(streams: bool) -> (Tunnel, mpsc::Sender<Vec<u8>>, mpsc::Receiver<Vec<u8>>) {
    let (to_tunnel, outgoing) = mpsc::channel(8);
    let (incoming, from_tunnel) = mpsc::channel(8);
    let pool = context().pool;
    let (handle, driver) = streams
        .then(|| crate::streams::channel(pool.clone()))
        .unzip();
    let packets = Packets {
        local: Addresses::parse("10.1.2.3/24,fd09::2/64").unwrap(),
        pool,
        compact: true,
        to_tunnel,
        from_tunnel,
    };
    let session = Tunnel::start(handle, packets, CancellationToken::new(), async move {
        if let Some(mut driver) = driver {
            while driver.next().await.is_some() {}
        } else {
            pending().await
        }
    });
    (session, incoming, outgoing)
}

fn peer() -> Target {
    Target::Socket("192.0.2.1:443".parse().unwrap())
}

#[tokio::test]
async fn streams_only_tcp_never_starts_the_stack() {
    let (session, incoming, mut outgoing) = tunnel(true);
    let mut state = session.state();
    let _tcp = session.open_stream(&peer()).await.unwrap();
    assert!(LazyLock::get(&session.handle).is_none());
    drop(session);
    state.changed().await.unwrap();
    assert_eq!(*state.borrow(), SessionState::Closed);
    assert!(outgoing.recv().await.is_none());
    assert!(incoming.is_closed());
}

#[tokio::test]
async fn concurrent_first_udp_binds_share_the_tunnel_and_receive_their_own_replies() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (session, incoming, mut outgoing) = tunnel(true);
        let target = peer();
        let _tcp = session.open_stream(&target).await.unwrap();
        let bind = || session.open_datagrams(&target, UdpAddressing::PerPacket);
        let (mut a, mut b) = tokio::try_join!(bind(), bind()).unwrap();
        let pool = context().pool;
        for (udp, byte) in [(&mut a, 1), (&mut b, 2)] {
            let mut payload = pool.allocate(0, 1, 0);
            payload.append(&[byte]);
            poll_fn(|cx| udp.send.as_mut().poll_ready(cx))
                .await
                .unwrap();
            udp.send
                .as_mut()
                .start_send(Datagram {
                    peer: peer(),
                    payload,
                })
                .unwrap();
        }
        let first = outgoing.recv().await.unwrap();
        let second = outgoing.recv().await.unwrap();
        assert_ne!(first[20..22], second[20..22], "distinct source ports");
        // Swapping both IPv4 endpoints and UDP ports preserves the checksums.
        for mut packet in [second, first] {
            packet[12..20].rotate_left(4);
            packet[20..24].rotate_left(2);
            incoming.send(packet).await.unwrap();
        }
        for (udp, byte) in [(&mut a, 1), (&mut b, 2)] {
            let reply = poll_fn(|cx| udp.recv.as_mut().poll_recv(cx))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(reply.peer, target);
            assert_eq!(reply.payload.as_slice(), &[byte]);
        }
        let _another = session.open_stream(&target).await.unwrap();
        session.cancel.cancel();
        assert!(
            poll_fn(|cx| a.recv.as_mut().poll_recv(cx))
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(*session.state.borrow(), SessionState::Closed);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn abandoning_the_first_udp_bind_does_not_strand_the_next() {
    let (session, _incoming, _outgoing) = tunnel(true);
    let target = peer();
    let bind = || session.open_datagrams(&target, UdpAddressing::PerPacket);
    let mut first = bind();
    assert!(
        first
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    drop(first);
    let _udp = tokio::time::timeout(Duration::from_secs(5), bind())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(*session.state.borrow(), SessionState::Ready);
}

#[tokio::test]
async fn shutdown_during_the_first_bind_wakes_the_waiter() {
    let (session, _incoming, _outgoing) = tunnel(true);
    let target = peer();
    let mut bind = session.open_datagrams(&target, UdpAddressing::PerPacket);
    assert!(
        bind.as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    session.cancel.cancel();
    assert!(
        tokio::time::timeout(Duration::from_secs(5), bind)
            .await
            .unwrap()
            .is_err()
    );
    assert_eq!(*session.state.borrow(), SessionState::Closed);
}

#[tokio::test]
async fn packet_mode_starts_with_a_stack_and_sends_tcp_over_ip() {
    let (session, _incoming, mut outgoing) = tunnel(false);
    assert!(LazyLock::get(&session.handle).is_some());
    let target = peer();
    let mut dial = session.open_stream(&target);
    assert!(
        dial.as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    let syn = tokio::time::timeout(Duration::from_secs(5), outgoing.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(syn[9], 6);
    assert_eq!(syn[33] & 2, 2);
}

mod negotiation;
#[tokio::test]
async fn dual_stack_uses_the_matching_source_for_tcp_and_a_single_udp_port() {
    tokio::time::timeout(Duration::from_secs(5), async {
        let (session, incoming, mut outgoing) = tunnel(false);
        let v6 = Target::Socket("[2001:db8::1]:443".parse().unwrap());
        let mut dial = session.open_stream(&v6);
        assert!(
            dial.as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending()
        );
        let syn = outgoing.recv().await.unwrap();
        assert_eq!(syn[0] >> 4, 6);
        assert_eq!(syn[6], 6);
        assert_eq!(syn[53] & 2, 2);
        assert_eq!(syn[8..24], session.local.v6.unwrap().octets());
        assert_eq!(
            syn[24..40],
            "2001:db8::1"
                .parse::<std::net::Ipv6Addr>()
                .unwrap()
                .octets()
        );
        drop(dial);

        let mut udp = session
            .open_datagrams(&v6, UdpAddressing::PerPacket)
            .await
            .unwrap();
        let mut ports = vec![];
        for (target, header, offset) in [(peer(), 20, 12), (v6, 40, 8)] {
            let mut payload = context().pool.allocate(0, 1, 0);
            payload.append(&[42]);
            poll_fn(|cx| udp.send.as_mut().poll_ready(cx))
                .await
                .unwrap();
            udp.send
                .as_mut()
                .start_send(Datagram {
                    peer: target.clone(),
                    payload,
                })
                .unwrap();
            let mut packet = outgoing.recv().await.unwrap();
            assert_eq!(packet.len(), header + 9);
            ports.push([packet[header], packet[header + 1]]);
            assert!(!session.local.accepts(&packet));
            packet[offset..header].rotate_left((header - offset) / 2);
            packet[header..header + 4].rotate_left(2);
            assert!(session.local.accepts(&packet));
            assert!(!session.local.accepts(&packet[..header - 1]));
            if header == 40 {
                assert!(!Addresses::parse("10.1.2.3/24").unwrap().accepts(&packet));
            }
            incoming.send(packet).await.unwrap();
            let reply = poll_fn(|cx| udp.recv.as_mut().poll_recv(cx))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(reply.peer, target);
            assert_eq!(reply.payload.as_slice(), &[42]);
        }
        assert_eq!(ports[0], ports[1]);
    })
    .await
    .unwrap();
}
