//! Test doubles for building endpoints outside the engine.
#![allow(dead_code)]
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    cancel::CancellationToken,
    component::{
        BoxFuture, BuildContext, Capabilities, Dialer, DirectSocket, DirectUdp, Endpoint,
        EndpointFactory, FlowSink, ResolveStrategy, Resolver, SettingsFactory, UdpSupport,
    },
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, Network},
    generation::Generation,
    offer::{DatagramOffer, StreamOffer},
    stream::Duplex,
    tag::Tag,
};
use rivulet_proto_wireguard::WireGuardFactory;
use std::{
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::sync::mpsc;

/// Plain IPv4 sockets on loopback, on the port asked for.
pub struct Loopback;
impl DirectUdp for Loopback {
    fn bind(&self, ipv6: bool, port: u16) -> io::Result<Option<DirectSocket>> {
        if ipv6 {
            return Ok(None);
        }
        Ok(Some(DirectSocket {
            socket: std::net::UdpSocket::bind(("127.0.0.1", port))?,
            guard: None,
        }))
    }
}

pub struct NoDialer(Capabilities);
impl Dialer for NoDialer {
    fn capabilities(&self) -> &Capabilities {
        &self.0
    }
    fn connect<'a>(
        &'a self,
        _: &'a FlowContext,
        _: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(async { Err(FlowError::new(FlowErrorKind::Unsupported, "test")) })
    }
    fn open_datagrams<'a>(
        &'a self,
        _: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async { Err(FlowError::new(FlowErrorKind::Unsupported, "test")) })
    }
}

pub struct NoResolver;
impl Resolver for NoResolver {
    fn resolve<'a>(
        &'a self,
        _: &'a DomainName,
        _: ResolveStrategy,
    ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
        Box::pin(async { Err(FlowError::new(FlowErrorKind::Dns, "test")) })
    }
}

pub enum Offer {
    Stream(FlowContext, Box<dyn StreamOffer>),
    Datagram(FlowContext, Box<dyn DatagramOffer>),
}

pub struct Sink(pub mpsc::UnboundedSender<Offer>);
impl FlowSink for Sink {
    fn accept_stream(&self, ctx: FlowContext, offer: Box<dyn StreamOffer>) {
        let _ = self.0.send(Offer::Stream(ctx, offer));
    }
    fn accept_datagrams(&self, ctx: FlowContext, offer: Box<dyn DatagramOffer>) {
        let _ = self.0.send(Offer::Datagram(ctx, offer));
    }
}

pub fn build(tag: &str, settings: serde_json::Value) -> Arc<dyn Endpoint> {
    build_with(tag, settings, Arc::new(Loopback))
}

/// An endpoint built with the given UDP sockets.
pub fn build_with(
    tag: &str,
    settings: serde_json::Value,
    udp: Arc<dyn DirectUdp>,
) -> Arc<dyn Endpoint> {
    let factory = WireGuardFactory;
    let validated = factory.validate(&settings).expect("valid settings");
    let dialer: Arc<dyn Dialer> = Arc::new(NoDialer(Capabilities {
        tcp: false,
        udp: UdpSupport::None,
        multiplexed: false,
        requires_privilege: false,
    }));
    let ctx = BuildContext::new(
        dialer.clone(),
        Arc::new(NoResolver),
        BufPool::new(16 << 20),
        CancellationToken::new(),
    )
    .with_tag(Tag::new(tag).unwrap())
    .with_direct_udp(udp)
    .with_direct_dialer(dialer);
    factory.build(&validated, ctx).expect("built")
}

pub fn key_text(bytes: &[u8; 32]) -> String {
    use base64ct::{Base64, Encoding};
    Base64::encode_string(bytes)
}

pub fn ctx(network: Network, target: SocketAddr) -> FlowContext {
    FlowContext::new(
        network,
        Tag::new("test").unwrap(),
        SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 1),
        Target::Socket(target),
        Generation::default(),
    )
}

pub async fn next(offers: &mut mpsc::UnboundedReceiver<Offer>) -> Offer {
    tokio::time::timeout(Duration::from_secs(10), offers.recv())
        .await
        .expect("an offer arrives")
        .expect("sink open")
}
