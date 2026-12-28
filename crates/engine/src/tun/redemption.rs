//! Desktop TUN admission while only cached synthetic addresses remain routed.
use super::*;
use rivulet_core::cancel::CancellationToken;
use rivulet_core::{addr::DomainName, component::Dialer};
use std::collections::HashMap;

pub(crate) struct Redemption {
    pub cancel: CancellationToken,
    pub deadline: tokio::time::Instant,
    pub ranges: Vec<ipnet::IpNet>,
    engine: std::sync::Weak<crate::engine::Inner>,
    names: HashMap<IpAddr, DomainName>,
    direct: Arc<dyn Dialer>,
    pool: BufPool,
    tag: Tag,
}

impl Redemption {
    pub(crate) fn new(
        inner: &Arc<crate::engine::Inner>,
        snapshot: &crate::Snapshot,
        tag: Tag,
    ) -> Option<Arc<Self>> {
        let network = &inner.env.network;
        let (ranges, mut names) = network.destination_pool.issued_addresses()?;
        // The restored resolver can now hand out an address of its own in
        // the same range. Leave that family to the network immediately.
        let upstream = network.upstream_ranges.lock().unwrap();
        let ranges: Vec<_> = ranges
            .prefixes()
            .filter(|n| !upstream.contains(n))
            .collect();
        if !upstream.is_empty() {
            names.retain(|ip, _| ranges.iter().any(|n| n.contains(ip)));
            if names.is_empty() {
                return None;
            }
        }
        Some(Arc::new(Self {
            engine: Arc::downgrade(inner),
            names,
            ranges,
            cancel: inner.env.root.child_token(),
            deadline: tokio::time::Instant::now() + Duration::from_secs(60),
            direct: snapshot.base_dialer.clone(),
            pool: inner.env.pool.clone(),
            tag,
        }))
    }

    pub(super) async fn admit(self: Arc<Self>, offer: Offer) {
        let Some(engine) = self.engine.upgrade() else {
            return;
        };
        let Some(_permit) = engine.admit().await else {
            return;
        };
        tokio::select! {
            biased;
            () = self.cancel.cancelled() => {},
            () = tokio::time::sleep_until(self.deadline) => {},
            () = self.serve(offer) => {},
        }
    }

    async fn addresses(&self, destination: SocketAddr) -> Vec<SocketAddr> {
        let Some(name) = self.names.get(&destination.ip()) else {
            return Vec::new();
        };
        // Capture suspension has restored the operating system's DNS, including its split DNS.
        match crate::os::addresses(name.as_str(), destination.port()).await {
            Ok(addrs) => addrs
                .into_iter()
                .filter(|a| !self.ranges.iter().any(|n| n.contains(&a.ip())))
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    async fn serve(&self, offer: Offer) {
        match offer {
            Offer::Tcp(offer) => {
                let dst = offer.destination();
                let ctx = FlowContext::new(
                    FlowNetwork::Tcp,
                    self.tag.clone(),
                    offer.source(),
                    Target::Socket(dst),
                    Generation::default(),
                );
                for addr in self.addresses(dst).await {
                    let Ok(remote) = self.direct.connect(&ctx, &Target::Socket(addr)).await else {
                        continue;
                    };
                    let Ok(local) = Box::new(offer).accept(AcceptReply::new()).await else {
                        return;
                    };
                    let mut local = rivulet_core::compat::into_tokio(local, self.pool.clone());
                    let mut remote = rivulet_core::compat::into_tokio(remote, self.pool.clone());
                    let _ = tokio::io::copy_bidirectional(&mut local, &mut remote).await;
                    return;
                }
            }
            Offer::Udp(offer) => {
                self.datagrams(
                    FlowNetwork::Udp,
                    offer.source(),
                    offer.destination(),
                    Box::new(offer),
                )
                .await
            }
            Offer::Echo(offer) => {
                self.datagrams(
                    FlowNetwork::Icmp,
                    SocketAddr::new(offer.source(), offer.ident()),
                    SocketAddr::new(offer.destination(), 0),
                    Box::new(offer),
                )
                .await
            }
            Offer::Ip(offer) => {
                self.datagrams(
                    FlowNetwork::Ip(offer.protocol()),
                    SocketAddr::new(offer.source(), 0),
                    SocketAddr::new(offer.destination(), 0),
                    Box::new(offer),
                )
                .await
            }
        }
    }

    async fn datagrams(
        &self,
        network: FlowNetwork,
        source: SocketAddr,
        destination: SocketAddr,
        offer: Box<dyn DatagramOffer>,
    ) {
        let Some(real) = self
            .addresses(destination)
            .await
            .into_iter()
            .find(|a| network == FlowNetwork::Udp || a.is_ipv4() == destination.is_ipv4())
        else {
            return;
        };
        let target = Target::Socket(real);
        let ctx = FlowContext::new(
            network,
            self.tag.clone(),
            source,
            target.clone(),
            Generation::default(),
        );
        let Ok(mut remote) = self.direct.open_datagrams(&ctx).await else {
            return;
        };
        let Ok(mut local) = offer.accept(AcceptReply::new()).await else {
            return;
        };
        loop {
            let (packet, send, dest) = tokio::select! {
                packet = poll_fn(|cx| local.recv.as_mut().poll_recv(cx)) => {
                    (packet, remote.send.as_mut(), target.clone())
                }
                packet = poll_fn(|cx| remote.recv.as_mut().poll_recv(cx)) => {
                    if let Ok(Some(reply)) = &packet && reply.peer != target {
                        continue;
                    }
                    (packet, local.send.as_mut(), Target::Socket(destination))
                }
            };
            let Ok(Some(mut datagram)) = packet else {
                return;
            };
            datagram.peer = dest;
            if send_datagram(send, datagram).await.is_err() {
                return;
            }
        }
    }
}
