//! Connections peers open through a stack endpoint.
//!
//! The userspace stack offers every TCP connection and UDP session the
//! bridge let in. [`admit`] delivers connections to the endpoint's own
//! addresses to the same port on loopback, through the engine's direct
//! outbound and without the routing rules, as an operating system (and
//! `tailscaled` in userspace mode) delivers them, so local services are
//! reachable from peers whatever `route.final` says: they go to the engine
//! marked [`FlowContext::to_self`], which hands them back to the endpoint's
//! dialer without the rules, so they show among the flows and in the
//! traffic counts. Connections elsewhere (subnets the node routes, anywhere
//! for an exit node or a WireGuard server) go to the engine as flows of the
//! endpoint's inbound, with their destination, for the routing rules.
use rivulet_core::{
    addr::Target,
    buf::AllocHint,
    component::{BoxFuture, Dialer, FlowSink},
    datagram::{Datagram, DatagramSession, RecvDatagrams, SendDatagrams},
    error::FlowError,
    flow::{FlowContext, Network},
    generation::Generation,
    offer::{AcceptReply, DatagramOffer},
    tag::Tag,
};
use rivulet_netstack::{stack::Offer, tcp::TcpOffer, udp::UdpOffer};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, ready},
};
use tokio::sync::mpsc;

/// The sink of the instance admitting flows now, with the number its `run`
/// got so a replaced instance does not remove its successor's sink.
pub type SinkSlot = Mutex<Option<(u64, Arc<dyn FlowSink>)>>;

/// Where a connection to `destination` goes: the same port on loopback for
/// this node's own addresses, unchanged otherwise.
pub fn local_target(destination: SocketAddr, is_local: impl Fn(IpAddr) -> bool) -> SocketAddr {
    if !is_local(destination.ip()) {
        return destination;
    }
    let loopback: IpAddr = match destination.ip() {
        IpAddr::V4(_) => Ipv4Addr::LOCALHOST.into(),
        IpAddr::V6(_) => Ipv6Addr::LOCALHOST.into(),
    };
    SocketAddr::new(loopback, destination.port())
}

/// Takes a TCP connection before the rules (Tailscale's peerAPI), or gives
/// it back.
pub type InterceptTcp = Arc<dyn Fn(TcpOffer) -> Option<TcpOffer> + Send + Sync>;

/// Delivers the stack's offers until the stack stops: TCP connections
/// `intercept` takes to it, others to the endpoint's own addresses through
/// `direct`, the rest to the current sink. Without a sink (between
/// instances, or before the first one runs) the rest are refused.
pub async fn admit(
    mut offers: mpsc::Receiver<Offer>,
    tag: Tag,
    sink: Arc<SinkSlot>,
    is_local: Arc<dyn Fn(IpAddr) -> bool + Send + Sync>,
    direct: Arc<std::sync::RwLock<Arc<dyn Dialer>>>,
    intercept: Option<InterceptTcp>,
) {
    let direct = move || direct.read().unwrap_or_else(|e| e.into_inner()).clone();
    while let Some(offer) = offers.recv().await {
        let current = sink
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|(_, s)| s.clone());
        match offer {
            Offer::Tcp(offer) => {
                let offer = match &intercept {
                    Some(intercept) => match intercept(offer) {
                        Some(offer) => offer,
                        None => continue,
                    },
                    None => offer,
                };
                let destination = offer.destination();
                let target = local_target(destination, &*is_local);
                let mut ctx = FlowContext::new(
                    Network::Tcp,
                    tag.clone(),
                    offer.source(),
                    Target::Socket(target),
                    Generation::default(),
                );
                if target != destination {
                    ctx.to_self = true;
                    match &current {
                        Some(sink) => sink.accept_stream(ctx, Box::new(offer)),
                        // No engine to count it: deliver it all the same.
                        None => {
                            tokio::spawn(crate::local::deliver_stream(
                                Box::new(offer),
                                ctx,
                                direct(),
                            ));
                        }
                    }
                    continue;
                }
                // Without a sink (between instances, or before the first
                // one runs) dropping the offer refuses it (a reset).
                if let Some(sink) = current {
                    sink.accept_stream(ctx, Box::new(offer));
                }
            }
            // Pings to the endpoint's addresses are answered before the
            // stack (`echo`); these are for elsewhere: to the engine as ICMP, as a TUN inbound hands them,
            // the identifier standing in for the port.
            Offer::Echo(offer) => {
                let ctx = FlowContext::new(
                    Network::Icmp,
                    tag.clone(),
                    SocketAddr::new(offer.source(), offer.ident()),
                    Target::Socket(SocketAddr::new(offer.destination(), 0)),
                    Generation::default(),
                );
                if let Some(sink) = current {
                    sink.accept_datagrams(ctx, Box::new(offer));
                }
            }
            Offer::Ip(offer) => drop(offer),
            Offer::Udp(offer) => {
                let destination = offer.destination();
                let target = local_target(destination, &*is_local);
                let mut ctx = FlowContext::new(
                    Network::Udp,
                    tag.clone(),
                    offer.source(),
                    Target::Socket(target),
                    Generation::default(),
                );
                if target == destination {
                    if let Some(sink) = current {
                        sink.accept_datagrams(ctx, Box::new(offer));
                    }
                } else {
                    let translated = Box::new(Translated {
                        offer,
                        tailnet: destination,
                        loopback: target,
                    });
                    ctx.to_self = true;
                    match &current {
                        Some(sink) => sink.accept_datagrams(ctx, translated),
                        None => {
                            tokio::spawn(crate::local::deliver_datagrams(
                                translated,
                                ctx,
                                direct(),
                            ));
                        }
                    }
                }
            }
        }
    }
}

/// A UDP session to the endpoint's own address, seen by the engine as one
/// to loopback: datagrams from the client name the loopback address as
/// their destination, and answers from loopback leave from the endpoint's
/// address.
struct Translated {
    offer: UdpOffer,
    tailnet: SocketAddr,
    loopback: SocketAddr,
}

impl DatagramOffer for Translated {
    fn accept(
        self: Box<Self>,
        reply: AcceptReply,
    ) -> BoxFuture<'static, Result<DatagramSession, FlowError>> {
        let Self {
            offer,
            tailnet,
            loopback,
        } = *self;
        let accepted = Box::new(offer).accept(reply);
        Box::pin(async move {
            let session = accepted.await?;
            Ok(DatagramSession {
                recv: Box::pin(MapRecv {
                    inner: session.recv,
                    from: tailnet,
                    to: loopback,
                }),
                send: Box::pin(MapSend {
                    inner: session.send,
                    from: loopback,
                    to: tailnet,
                }),
            })
        })
    }
    fn reject(self: Box<Self>, reason: FlowError) -> BoxFuture<'static, ()> {
        Box::new(self.offer).reject(reason)
    }
}

fn map(peer: Target, from: SocketAddr, to: SocketAddr) -> Target {
    match peer {
        Target::Socket(addr) if addr == from => Target::Socket(to),
        other => other,
    }
}

struct MapRecv {
    inner: Pin<Box<dyn RecvDatagrams>>,
    from: SocketAddr,
    to: SocketAddr,
}

impl RecvDatagrams for MapRecv {
    fn poll_recv(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Option<Datagram>>> {
        let (from, to) = (self.from, self.to);
        let datagram = ready!(self.inner.as_mut().poll_recv(cx))?;
        Poll::Ready(Ok(datagram.map(|d| Datagram {
            peer: map(d.peer, from, to),
            payload: d.payload,
        })))
    }
    fn set_alloc_hint(mut self: Pin<&mut Self>, hint: AllocHint) {
        self.inner.as_mut().set_alloc_hint(hint);
    }
}

struct MapSend {
    inner: Pin<Box<dyn SendDatagrams>>,
    from: SocketAddr,
    to: SocketAddr,
}

impl SendDatagrams for MapSend {
    fn headroom(&self) -> usize {
        self.inner.headroom()
    }
    fn tailroom(&self) -> usize {
        self.inner.tailroom()
    }
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.inner.as_mut().poll_ready(cx)
    }
    fn start_send(mut self: Pin<&mut Self>, packet: Datagram) -> io::Result<()> {
        let (from, to) = (self.from, self.to);
        self.inner.as_mut().start_send(Datagram {
            peer: map(packet.peer, from, to),
            payload: packet.payload,
        })
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.inner.as_mut().poll_flush(cx)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.inner.as_mut().poll_close(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_addresses_become_loopback() {
        let me: IpAddr = "100.64.0.1".parse().unwrap();
        let me6: IpAddr = "fd7a:115c:a1e0::1".parse().unwrap();
        let is_local = |ip: IpAddr| ip == me || ip == me6;
        assert_eq!(
            local_target(SocketAddr::new(me, 8080), is_local),
            "127.0.0.1:8080".parse().unwrap()
        );
        assert_eq!(
            local_target(SocketAddr::new(me6, 22), is_local),
            "[::1]:22".parse().unwrap()
        );
        let routed: SocketAddr = "192.168.1.5:80".parse().unwrap();
        assert_eq!(local_target(routed, is_local), routed);
    }
}
