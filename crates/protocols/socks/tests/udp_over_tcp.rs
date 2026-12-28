//! The SOCKS5 outbound with `udp_over_tcp`: datagrams go over a `CONNECT`
//! to the UDP over TCP destination, checked byte for byte against a server
//! played by the test. The real server (sing-box) is in
//! `e2e/tests/outbounds.rs`.
mod common;

use common::build_context_with;
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    compat,
    component::{BoxFuture, Capabilities, Dialer, OutboundFactory, SettingsFactory, UdpSupport},
    datagram::{Datagram, DatagramSession},
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, Network},
    generation::Generation,
    stream::Duplex,
    tag::Tag,
};
use rivulet_proto_socks::SocksOutboundFactory;
use serde_json::json;
use std::{future::poll_fn, sync::Arc};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, DuplexStream},
    sync::mpsc,
};

/// Connects every stream to an in-memory pipe whose other end goes to the
/// test, with the requested target.
struct Pipes {
    capabilities: Capabilities,
    pool: BufPool,
    ends: mpsc::UnboundedSender<(Target, DuplexStream)>,
}

impl Dialer for Pipes {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }
    fn connect<'a>(
        &'a self,
        _: &'a FlowContext,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(async move {
            let (client, server) = tokio::io::duplex(1 << 20);
            let _ = self.ends.send((target.clone(), server));
            Ok(compat::from_tokio(client, self.pool.clone()))
        })
    }
    fn open_datagrams<'a>(
        &'a self,
        _: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async { Err(FlowError::new(FlowErrorKind::Unsupported, "test")) })
    }
}

fn outbound(
    settings: serde_json::Value,
) -> (
    Arc<dyn Dialer>,
    BufPool,
    mpsc::UnboundedReceiver<(Target, DuplexStream)>,
) {
    let pool = BufPool::new(16 << 20);
    let (ends, rx) = mpsc::unbounded_channel();
    let pipes = Pipes {
        capabilities: Capabilities {
            tcp: true,
            udp: UdpSupport::None,
            multiplexed: false,
            requires_privilege: false,
        },
        pool: pool.clone(),
        ends,
    };
    let factory = SocksOutboundFactory;
    let settings = factory.validate(&settings).unwrap();
    assert_eq!(factory.capabilities(&settings).udp, UdpSupport::OverStream);
    let dialer = factory
        .build(&settings, build_context_with(Arc::new(pipes)))
        .unwrap();
    assert_eq!(dialer.capabilities().udp, UdpSupport::OverStream);
    (dialer, pool, rx)
}

fn context() -> FlowContext {
    FlowContext::new(
        Network::Udp,
        Tag::new("test").unwrap(),
        "127.0.0.1:5000".parse().unwrap(),
        Target::Socket("192.0.2.1:53".parse().unwrap()),
        Generation(0),
    )
}

async fn expect(server: &mut DuplexStream, want: &[u8]) {
    let mut got = vec![0; want.len()];
    server.read_exact(&mut got).await.unwrap();
    assert_eq!(got, want);
}

/// Plays the SOCKS5 server up to a successful `CONNECT` to `magic`.
async fn accept_connect(server: &mut DuplexStream, magic: &str) {
    expect(server, &[5, 1, 0]).await;
    server.write_all(&[5, 0]).await.unwrap();
    let mut request = vec![5, 1, 0, 3, magic.len() as u8];
    request.extend_from_slice(magic.as_bytes());
    request.extend_from_slice(&[0, 0]);
    expect(server, &request).await;
    server
        .write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])
        .await
        .unwrap();
}

async fn send(session: &mut DatagramSession, pool: &BufPool, peer: Target, payload: &[u8]) {
    let mut buf = pool.allocate(session.send.headroom(), payload.len(), 0);
    buf.append(payload);
    poll_fn(|cx| session.send.as_mut().poll_ready(cx))
        .await
        .unwrap();
    session
        .send
        .as_mut()
        .start_send(Datagram { peer, payload: buf })
        .unwrap();
    poll_fn(|cx| session.send.as_mut().poll_flush(cx))
        .await
        .unwrap();
}

#[tokio::test]
async fn version_2_through_connect() {
    let (dialer, pool, mut ends) = outbound(json!({"server": "127.0.0.1", "udp_over_tcp": true}));
    let ctx = context();
    let (session, server) = tokio::join!(dialer.open_datagrams(&ctx), async {
        let (target, mut server) = ends.recv().await.unwrap();
        assert_eq!(target, Target::Socket("127.0.0.1:1080".parse().unwrap()));
        accept_connect(&mut server, "sp.v2.udp-over-tcp.arpa").await;
        server
    });
    let (mut session, mut server) = (session.unwrap(), server);
    let dns = Target::Socket("192.0.2.1:53".parse().unwrap());
    let other = Target::Domain(DomainName::new("example.org").unwrap(), 443);
    send(&mut session, &pool, dns.clone(), b"q1").await;
    send(&mut session, &pool, other.clone(), b"q2").await;
    // The request names the first datagram's destination.
    let mut want = vec![0, 1, 192, 0, 2, 1, 0, 53];
    want.extend_from_slice(&[0, 192, 0, 2, 1, 0, 53, 0, 2, b'q', b'1']);
    want.extend_from_slice(&[2, 11]);
    want.extend_from_slice(b"example.org");
    want.extend_from_slice(&[1, 187, 0, 2, b'q', b'2']);
    expect(&mut server, &want).await;

    server
        .write_all(&[0, 192, 0, 2, 1, 0, 53, 0, 2, b'a', b'1'])
        .await
        .unwrap();
    let d = poll_fn(|cx| session.recv.as_mut().poll_recv(cx))
        .await
        .unwrap()
        .unwrap();
    assert_eq!((d.peer, d.payload.as_slice()), (dns, &b"a1"[..]));
    drop(server);
    assert!(
        poll_fn(|cx| session.recv.as_mut().poll_recv(cx))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn version_1_through_connect() {
    let (dialer, pool, mut ends) = outbound(json!({
        "server": "127.0.0.1", "udp_over_tcp": {"enabled": true, "version": 1}
    }));
    let ctx = context();
    let (session, server) = tokio::join!(dialer.open_datagrams(&ctx), async {
        let (_, mut server) = ends.recv().await.unwrap();
        accept_connect(&mut server, "sp.udp-over-tcp.arpa").await;
        server
    });
    let (mut session, mut server) = (session.unwrap(), server);
    send(
        &mut session,
        &pool,
        Target::Socket("192.0.2.1:53".parse().unwrap()),
        b"q",
    )
    .await;
    expect(&mut server, &[0, 192, 0, 2, 1, 0, 53, 0, 1, b'q']).await;
}

#[tokio::test]
async fn refused_connect_is_the_error() {
    let (dialer, _, mut ends) = outbound(json!({"server": "127.0.0.1", "udp_over_tcp": true}));
    let ctx = context();
    let (session, _server) = tokio::join!(dialer.open_datagrams(&ctx), async {
        let (_, mut server) = ends.recv().await.unwrap();
        expect(&mut server, &[5, 1, 0]).await;
        server.write_all(&[5, 0]).await.unwrap();
        let mut request = [0; 4 + 1 + 23 + 2];
        server.read_exact(&mut request).await.unwrap();
        // "Command not supported", as a server without UDP over TCP may say.
        server
            .write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0])
            .await
            .unwrap();
        server
    });
    assert_eq!(session.unwrap_err().kind, FlowErrorKind::Unsupported);
}
