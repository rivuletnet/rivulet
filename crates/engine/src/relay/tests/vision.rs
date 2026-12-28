//! An actual Vision outbound and relay talking to a scripted loopback TLS peer.
use super::*;
use boring::ssl::{SslAcceptor, SslMethod};
use rivulet_core::{
    addr::{DomainName, Target},
    component::{
        BoxFuture, BuildContext, OutboundFactory, ResolveStrategy, Resolver, SettingsFactory,
    },
    flow::{FlowContext, Network},
    generation::Generation,
    tag::Tag,
};
use rivulet_proto_vless::VlessFactory;
use rivulet_transport::{DialOptions, SystemDialer};
use serde_json::json;
use std::{
    io,
    net::IpAddr,
    sync::Arc,
    task::{Context, Poll},
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

const UUID: [u8; 16] = [0x35; 16];
const CLIENT_HELLO: &[u8] = b"\x16\x03\x03\x00\x05\x01\x00\x00\x01x";
const TRIGGER: &[u8] = b"\x17\x03\x03\x00\x01t";
const PLAIN: &[u8] = b"outer plaintext tail";
const PREFETCHED: &[u8] = b"raw read-ahead";
const DOWN: &[u8] = b"downlink only after the handoff";
const UP: &[u8] = b"upload after the handoff";

struct NoResolver;

impl Resolver for NoResolver {
    fn resolve<'a>(
        &'a self,
        _: &'a DomainName,
        _: ResolveStrategy,
    ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
        panic!("numeric fixture address")
    }
}

#[derive(Debug)]
struct Coalesced {
    socket: TcpStream,
    output: Option<Vec<u8>>,
}

impl AsyncRead for Coalesced {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_read(cx, buf)
    }
}

impl AsyncWrite for Coalesced {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        if let Some(output) = &mut self.output {
            output.extend_from_slice(data);
            Poll::Ready(Ok(data.len()))
        } else {
            Pin::new(&mut self.socket).poll_write(cx, data)
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_shutdown(cx)
    }
}

async fn expect(reader: &mut (impl AsyncRead + Unpin), bytes: &[u8]) {
    let mut actual = vec![0; bytes.len()];
    reader.read_exact(&mut actual).await.unwrap();
    assert_eq!(actual, bytes);
}

async fn frame(reader: &mut (impl AsyncRead + Unpin), command: u8, content: &[u8]) {
    assert_eq!(reader.read_u8().await.unwrap(), command);
    assert_eq!(reader.read_u16().await.unwrap() as usize, content.len());
    let padding = reader.read_u16().await.unwrap() as usize;
    expect(reader, content).await;
    let mut discard = vec![0; padding];
    reader.read_exact(&mut discard).await.unwrap();
}

fn hello(both: bool) -> Vec<u8> {
    let mut record = b"\x16\x03\x03\x00\x32\x02\x00\x00\x2e\x03\x03".to_vec();
    record.extend([0x71; 32]);
    record.extend([
        0,
        0x13,
        if both { 1 } else { 5 },
        0,
        0,
        6,
        0,
        43,
        0,
        2,
        3,
        4,
    ]);
    record
}

async fn splice_vision(both: bool) {
    SPLICED_STARTED.with(|started| started.set(0));
    SPLICED_BYTES.with(|bytes| bytes.set(0));
    let ca_key = crate::latency::tests::key();
    let key = crate::latency::tests::key();
    let ca = crate::latency::tests::cert(&ca_key, None);
    let cert = crate::latency::tests::cert(&key, Some((&ca, &ca_key)));
    let mut acceptor = SslAcceptor::mozilla_intermediate_v5(SslMethod::tls()).unwrap();
    acceptor.set_certificate(&cert).unwrap();
    acceptor.set_private_key(&key).unwrap();
    let acceptor = acceptor.build();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let listener_port = listener.local_addr().unwrap().port();
    let target = Target::Socket("127.0.0.1:443".parse().unwrap());
    let (mut app, ingress) = pair().await;
    let pool = BufPool::new(2 << 20);
    let resolver = Arc::new(NoResolver);
    let cancel = CancellationToken::new();
    let direct = Arc::new(SystemDialer::new(
        resolver.clone(),
        pool.clone(),
        cancel.clone(),
        DialOptions::default(),
    ));
    let settings = VlessFactory.validate(&json!({
        "server": "127.0.0.1", "server_port": listener_port,
        "uuid": "35353535-3535-3535-3535-353535353535", "flow": "xtls-rprx-vision",
        "tls": {"enabled": true, "certificate": String::from_utf8(ca.to_pem().unwrap()).unwrap()},
    })).unwrap();
    let dialer = VlessFactory
        .build(
            &settings,
            BuildContext::new(direct, resolver, pool.clone(), cancel.clone()),
        )
        .unwrap();
    let flow = FlowContext::new(
        Network::Tcp,
        Tag::new("fixture").unwrap(),
        app.local_addr().unwrap(),
        target.clone(),
        Generation::default(),
    );
    let relayed = async {
        let vision = dialer.connect(&flow, &target).await.unwrap();
        let ingress = handshake::duplex(ingress, Vec::new(), pool, AllocHint::default());
        run((ingress, vision), LONG, &cancel, true).await
    };
    let server_hello = hello(both);
    let (trigger_prefix_read, prefix_read) = tokio::sync::oneshot::channel();
    let peer = async {
        let (socket, _) = listener.accept().await.unwrap();
        socket.set_nodelay(true).unwrap();
        let mut tls = tokio_boring::accept(
            &acceptor,
            Coalesced {
                socket,
                output: None,
            },
        )
        .await
        .unwrap();
        let addon = b"xtls-rprx-vision";
        let mut request = vec![0];
        request.extend(UUID);
        request.extend([2 + addon.len() as u8, 10, addon.len() as u8]);
        request.extend(addon);
        request.extend([1, 1, 187, 1, 127, 0, 0, 1]);
        expect(&mut tls, &request).await;
        expect(&mut tls, &UUID).await;
        frame(&mut tls, 0, CLIENT_HELLO).await;

        let mut response = vec![0, 0];
        response.extend(UUID);
        response.push(0);
        response.extend((server_hello.len() as u16).to_be_bytes());
        response.extend([0, 0]);
        response.extend(&server_hello);
        tls.write_all(&response).await.unwrap();
        if both {
            frame(&mut tls, 0, &TRIGGER[..3]).await;
            trigger_prefix_read.send(()).unwrap();
            frame(&mut tls, 2, &TRIGGER[3..]).await;
        } else {
            frame(&mut tls, 1, TRIGGER).await;
        }

        tls.get_mut().output = Some(Vec::new());
        let mut last = b"\x02\0\0\0\0".to_vec();
        if both {
            last.extend(PLAIN);
        }
        tls.write_all(&last).await.unwrap();
        let mut combined = tls.get_mut().output.take().unwrap();
        if both {
            combined.extend(PREFETCHED);
        }
        tls.get_mut().socket.write_all(&combined).await.unwrap();

        if both {
            expect(&mut tls.get_mut().socket, UP).await;
            assert_eq!(tls.get_mut().socket.read(&mut [0; 1]).await.unwrap(), 0);
        }
        let expected = if both { 2 } else { 1 };
        while SPLICED_STARTED.with(std::cell::Cell::get) < expected {
            tokio::task::yield_now().await;
        }
        tls.get_mut().socket.write_all(DOWN).await.unwrap();
        tls.get_mut().socket.shutdown().await.unwrap();
        if !both {
            // The download has closed, but the reverse TLS half is intact.
            expect(&mut tls, UP).await;
            assert_eq!(tls.get_mut().socket.read(&mut [0; 1]).await.unwrap(), 0);
        }
    };
    let client = async {
        app.write_all(CLIENT_HELLO).await.unwrap();
        expect(&mut app, &server_hello).await;
        if both {
            app.write_all(&TRIGGER[..3]).await.unwrap();
            prefix_read.await.unwrap();
            app.write_all(&TRIGGER[3..]).await.unwrap();
            expect(&mut app, PLAIN).await;
            expect(&mut app, PREFETCHED).await;
            assert_eq!(SPLICED_BYTES.with(std::cell::Cell::get), 0);
            app.write_all(UP).await.unwrap();
            app.shutdown().await.unwrap();
        } else {
            app.write_all(TRIGGER).await.unwrap();
        }
        expect(&mut app, DOWN).await;
        assert_eq!(app.read(&mut [0; 1]).await.unwrap(), 0);
        if !both {
            app.write_all(UP).await.unwrap();
            app.shutdown().await.unwrap();
        }
    };
    let ((end, uploaded, downloaded), (), ()) =
        tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(relayed, peer, client)
        })
        .await
        .unwrap();
    assert_eq!(end, End::Completed);
    assert_eq!(
        uploaded as usize,
        CLIENT_HELLO.len() + TRIGGER.len() + UP.len()
    );
    let prefix = if both {
        PLAIN.len() + PREFETCHED.len()
    } else {
        0
    };
    assert_eq!(
        downloaded as usize,
        server_hello.len() + prefix + DOWN.len()
    );
    let spliced = DOWN.len() + if both { UP.len() } else { 0 };
    assert_eq!(SPLICED_BYTES.with(std::cell::Cell::get), spliced as u64);
}

#[tokio::test]
async fn vision_splices_both_directions_with_a_split_upload_trigger() {
    splice_vision(true).await;
}

#[tokio::test]
async fn vision_splices_an_empty_switch_without_touching_the_tls_upload() {
    splice_vision(false).await;
}
