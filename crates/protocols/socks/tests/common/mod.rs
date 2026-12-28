//! Test doubles: a sink that queues offers for the test to answer, and the
//! unused dependencies a `BuildContext` needs.
#![allow(dead_code)]
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    cancel::CancellationToken,
    component::{
        BoxFuture, BuildContext, Capabilities, Dialer, FlowSink, ResolveStrategy, Resolver,
        UdpSupport,
    },
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::FlowContext,
    offer::{DatagramOffer, StreamOffer},
    stream::Duplex,
};
use std::{net::IpAddr, sync::Arc, time::Duration};
use tokio::sync::mpsc;

/// One offer handed to the sink.
pub enum Offer {
    Stream(FlowContext, Box<dyn StreamOffer>),
    Datagram(FlowContext, Box<dyn DatagramOffer>),
}

impl Offer {
    pub fn stream(self) -> (FlowContext, Box<dyn StreamOffer>) {
        match self {
            Self::Stream(ctx, offer) => (ctx, offer),
            Self::Datagram(..) => panic!("expected a stream offer"),
        }
    }
    pub fn datagram(self) -> (FlowContext, Box<dyn DatagramOffer>) {
        match self {
            Self::Datagram(ctx, offer) => (ctx, offer),
            Self::Stream(..) => panic!("expected a datagram offer"),
        }
    }
}

pub struct Sink(mpsc::UnboundedSender<Offer>);

impl FlowSink for Sink {
    fn accept_stream(&self, ctx: FlowContext, offer: Box<dyn StreamOffer>) {
        let _ = self.0.send(Offer::Stream(ctx, offer));
    }
    fn accept_datagrams(&self, ctx: FlowContext, offer: Box<dyn DatagramOffer>) {
        let _ = self.0.send(Offer::Datagram(ctx, offer));
    }
}

pub struct Offers(pub mpsc::UnboundedReceiver<Offer>);

impl Offers {
    pub async fn next(&mut self) -> Offer {
        tokio::time::timeout(Duration::from_secs(5), self.0.recv())
            .await
            .expect("timed out waiting for an offer")
            .expect("sink closed")
    }
    pub fn none_pending(&mut self) -> bool {
        self.0.try_recv().is_err()
    }
}

pub fn sink() -> (Arc<dyn FlowSink>, Offers) {
    let (tx, rx) = mpsc::unbounded_channel();
    (Arc::new(Sink(tx)), Offers(rx))
}

struct NoDialer(Capabilities);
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

struct NoResolver;
impl Resolver for NoResolver {
    fn resolve<'a>(
        &'a self,
        _: &'a DomainName,
        _: ResolveStrategy,
    ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
        Box::pin(async { Err(FlowError::new(FlowErrorKind::Dns, "test")) })
    }
}

pub fn build_context() -> BuildContext {
    build_context_with(Arc::new(NoDialer(Capabilities {
        tcp: false,
        udp: UdpSupport::None,
        multiplexed: false,
        requires_privilege: false,
    })))
}

/// A context whose lower dialer is `dialer`.
pub fn build_context_with(dialer: Arc<dyn Dialer>) -> BuildContext {
    BuildContext::new(
        dialer,
        Arc::new(NoResolver),
        BufPool::new(16 << 20),
        CancellationToken::new(),
    )
}

pub fn pool() -> BufPool {
    BufPool::new(16 << 20)
}
