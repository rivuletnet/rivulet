//! ICMP flows: echo conversations routed like any flow (`network: icmp` in
//! rules). An outbound that carries ICMP (the direct outbound, a Tailscale
//! endpoint) really sends the requests, so the delay the application sees is
//! real; any other outbound cannot, and the flow is refused, which the TUN
//! inbound answers with ICMP unreachable.
//!
//! Flows of other IP protocols (GRE, ESP, ...) go the same way: routed by
//! the conditions other than `network`, forwarded as they are by an
//! outbound that carries them (the direct outbound, with raw sockets) and
//! dropped by any other.
use crate::{
    dispatch::{
        FLOW_LIMIT, Refusal, Rejection, Routed, blocked_reason, reverse_name, target_string,
    },
    engine::Inner,
    flows::FlowEntry,
    relay::{End, Failure, Peer, Side},
    snapshot::Instance,
};
use rivulet_config::rules::Network as RouteNetwork;
use rivulet_control::{
    RejectCause,
    types::{FlowState, Network},
};
use rivulet_core::reason::Reason;
use rivulet_core::{
    addr::Target,
    datagram::{Datagram, DatagramSession},
    error::{FlowError, FlowErrorKind},
    flow::FlowContext,
    offer::{AcceptReply, DatagramOffer},
};
use std::{
    future::poll_fn,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use tokio::time::{Instant, sleep_until, timeout};

/// An echo conversation with nothing sent for this long ends.
const IDLE: Duration = Duration::from_secs(60);

/// What a packet flow is, for the parts of its dispatch that differ.
#[derive(Clone, Copy)]
enum Kind {
    Echo,
    Ip(u8),
}
impl Kind {
    fn network(self) -> Network {
        match self {
            Kind::Echo => Network::Icmp,
            Kind::Ip(_) => Network::Ip,
        }
    }
    fn name(self) -> String {
        match self {
            Kind::Echo => "ICMP".into(),
            Kind::Ip(protocol) => format!("IP protocol {protocol}"),
        }
    }
    fn carried_by(self, dialer: &dyn rivulet_core::component::Dialer) -> bool {
        match self {
            Kind::Echo => dialer.carries_icmp(),
            Kind::Ip(_) => dialer.carries_ip(),
        }
    }
}

impl Inner {
    /// Dispatches an ICMP echo conversation or one of another IP protocol.
    pub(crate) async fn dispatch_packets(
        self: Arc<Self>,
        inbound: Option<Arc<Instance>>,
        mut ctx: FlowContext,
        offer: Box<dyn DatagramOffer>,
    ) {
        let kind = match ctx.network {
            rivulet_core::flow::Network::Ip(protocol) => Kind::Ip(protocol),
            _ => Kind::Echo,
        };
        let network = kind.network();
        let original = ctx.original_target().clone();
        let network_id = self.flows.network_arc();
        let Some(_admission) = self.admit().await else {
            self.record_rejection(
                &ctx,
                network_id.as_ref(),
                network,
                &original,
                None,
                RejectCause::FlowLimit,
                (
                    FLOW_LIMIT,
                    Reason::route_flow_limit(self.env.options.max_flows),
                ),
                false,
                None,
            );
            return offer
                .reject(FlowError::new(FlowErrorKind::Rejected, FLOW_LIMIT))
                .await;
        };
        let snapshot = self.snapshot.load_full();
        ctx.generation = snapshot.generation;
        let target = match self.unfake(&snapshot, &mut ctx, &original) {
            Ok(target) => target,
            Err(reason) => {
                self.record_rejection(
                    &ctx,
                    network_id.as_ref(),
                    network,
                    &original,
                    None,
                    RejectCause::Rule,
                    (
                        &reason,
                        crate::dispatch::unmapped_fakeip_reason(inbound.as_deref()),
                    ),
                    false,
                    None,
                );
                return offer
                    .reject(FlowError::new(FlowErrorKind::Rejected, reason))
                    .await;
            }
        };
        let mut facts = self.facts(&ctx, RouteNetwork::Icmp, target.clone());
        if let Kind::Ip(_) = kind {
            // Other IP protocols match no `network` condition.
            facts.network = None;
        }
        let reversed = reverse_name(&facts.domain);
        let routed = self
            .route(&snapshot, &mut ctx, facts, None, true, None)
            .await;
        drop(snapshot);
        let domain = Self::known_domain(&original, &target, None, |_| reversed);
        let Routed {
            leaf,
            mut instances,
            info,
        } = match routed {
            Ok(routed) => routed,
            Err(Refusal::Policy(r)) => {
                let Rejection {
                    reason,
                    details,
                    drop,
                    explain,
                    ..
                } = *r;
                self.record_rejection(
                    &ctx,
                    network_id.as_ref(),
                    network,
                    &target,
                    domain,
                    RejectCause::Rule,
                    (&reason, details),
                    drop,
                    Some(&explain.1),
                );
                let kind = if drop {
                    FlowErrorKind::Dropped
                } else {
                    FlowErrorKind::Rejected
                };
                return offer
                    .reject(FlowError::new(kind, format!("rejected by {reason}")))
                    .await;
            }
            Err(refusal) => return offer.reject(refusal.into_error()).await,
        };
        if leaf.is_block() {
            let reason = blocked_reason(&leaf, &info);
            self.record_rejection(
                &ctx,
                network_id.as_ref(),
                network,
                &target,
                domain,
                RejectCause::Block,
                (
                    &reason,
                    Reason::route_blocked(leaf.component.tag.to_string()),
                ),
                false,
                info.explain.as_ref().map(|(_, facts)| facts),
            );
            return offer
                .reject(FlowError::new(FlowErrorKind::Rejected, reason))
                .await;
        }
        let Some(dialer) = leaf.dialer().filter(|d| kind.carried_by(d.as_ref())) else {
            let reason = format!(
                "outbound '{}' cannot carry {}",
                leaf.component.tag,
                kind.name()
            );
            self.unsupported.fetch_add(1, Ordering::Relaxed);
            self.record_rejection(
                &ctx,
                network_id.as_ref(),
                network,
                &target,
                domain,
                RejectCause::Unsupported,
                (&reason, Reason::route_unsupported(kind.name())),
                false,
                info.explain.as_ref().map(|(_, facts)| facts),
            );
            // ICMP gets an unreachable answer; other protocols nothing.
            let error = match kind {
                Kind::Echo => FlowErrorKind::Unsupported,
                Kind::Ip(_) => FlowErrorKind::Dropped,
            };
            return offer.reject(FlowError::new(error, reason)).await;
        };
        instances.extend(inbound);
        let entry = Arc::new(
            FlowEntry::new(
                ctx.id.get(),
                ctx.generation.0,
                ctx.inbound.clone(),
                ctx.source,
                target_string(&target),
                network,
                self.env.root.child_token(),
                info,
                FlowState::Connecting,
            )
            .admitted(&ctx, self.now_ms())
            .with_ends(self.ends(&ctx, &target, domain.is_some()))
            .with_domain(domain),
        );
        entry.retain_instances(&instances);
        entry.set_egress(self.env.network.binding());
        entry.attribute(&leaf.component.tag, leaf.traffic_role());
        drop(instances);
        entry.observe_dials(&mut ctx, &self.timeline);
        self.flows.insert_on(entry.clone(), network_id);
        let opened = timeout(
            self.env.options.connect_timeout,
            dialer.open_datagrams(&ctx),
        )
        .await
        .unwrap_or_else(|_| {
            Err(FlowError::new(
                FlowErrorKind::Timeout,
                format!("opening {} timed out", kind.name()),
            ))
        });
        let server = match opened {
            Ok(server) => server,
            Err(e) => {
                self.flows.remove(entry.id);
                self.component_error(&leaf.component.tag, Some(target_string(&target)), &e);
                return offer.reject(e).await;
            }
        };
        let Ok(client) = offer.accept(AcceptReply::new()).await else {
            self.flows.remove(entry.id);
            return;
        };
        entry.set_egress(self.env.network.binding());
        entry.set_state(FlowState::Established);
        self.flow_opened(&entry);
        let end = self.relay_packets(&entry, client, server, target).await;
        self.close_flow(&entry, end);
    }

    /// Moves packets to `server` (addressed to `target`) and its replies
    /// back to the client, until either side ends, nothing is sent
    /// for [`IDLE`] or the flow is cancelled.
    async fn relay_packets(
        &self,
        entry: &FlowEntry,
        client: DatagramSession,
        server: DatagramSession,
        target: Target,
    ) -> End {
        let DatagramSession {
            recv: mut client_recv,
            send: mut client_send,
        } = client;
        let DatagramSession {
            recv: mut server_recv,
            send: mut server_send,
        } = server;
        let mut idle = Instant::now() + IDLE;
        loop {
            tokio::select! {
                () = entry.cancel.cancelled() => return End::Cancelled,
                () = sleep_until(idle) => return End::Idle,
                request = poll_fn(|cx| client_recv.as_mut().poll_recv(cx)) => {
                    let Ok(Some(request)) = request else { return End::Completed };
                    idle = Instant::now() + IDLE;
                    let n = request.payload.as_slice().len() as u64;
                    let request = Datagram { peer: target.clone(), payload: request.payload };
                    if let Err(e) = send(server_send.as_mut(), request).await {
                        return End::Failed(Failure::new(Side::Upload, Peer::Remote, &e));
                    }
                    entry.traffic.up.fetch_add(n, Ordering::Relaxed);
                    self.ledger.pulse.beat();
                }
                reply = poll_fn(|cx| server_recv.as_mut().poll_recv(cx)) => {
                    let reply = match reply {
                        Ok(Some(reply)) => reply,
                        Ok(None) => return End::Completed,
                        Err(e) => return End::Failed(Failure::new(Side::Download, Peer::Remote, &e)),
                    };
                    let n = reply.payload.as_slice().len() as u64;
                    if let Err(e) = send(client_send.as_mut(), reply).await {
                        return End::Failed(Failure::new(Side::Client, Peer::App, &e));
                    }
                    entry.traffic.down.fetch_add(n, Ordering::Relaxed);
                    self.ledger.pulse.beat();
                }
            }
        }
    }
}

async fn send(
    mut send: std::pin::Pin<&mut (dyn rivulet_core::datagram::SendDatagrams + 'static)>,
    datagram: Datagram,
) -> std::io::Result<()> {
    poll_fn(|cx| send.as_mut().poll_ready(cx)).await?;
    send.as_mut().start_send(datagram)?;
    poll_fn(|cx| send.as_mut().poll_flush(cx)).await
}
