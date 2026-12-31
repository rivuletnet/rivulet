//! Routing for requests made by the kernel itself.
use crate::{
    dispatch::{Refusal, blocked_reason, target_string},
    engine::{Env, Inner},
    flows::{FlowEntry, RouteInfo, TrafficRole},
};
use rivulet_control::{
    FlowEndReason, Reason,
    types::{FlowState, KernelRoute, Network, RouteSummary},
};
use rivulet_core::{
    addr::{DomainName, Target},
    component::{BoxFuture, Capabilities, Dialer, UdpSupport},
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::FlowContext,
    stream::Duplex,
    tag::Tag,
};
use std::sync::{Arc, OnceLock, Weak};

#[derive(Clone)]
enum RequestPath {
    Policy,
    NodeDns,
    ProxyDns(Weak<crate::snapshot::Instance>),
    DirectRetry(Reason),
}

#[derive(Clone)]
pub(crate) struct RequestDialer {
    path: RequestPath,
    engine: Arc<OnceLock<Weak<Inner>>>,
    key: String,
    tag: Tag,
    // Bootstrap addresses are transport destinations; rules still see the DNS name.
    hostname: Option<DomainName>,
    fixed: Option<(Tag, Arc<dyn Dialer>)>,
    dns: bool,
    endpoint: bool,
}
impl Env {
    pub fn kernel_decision(&self, key: &str) -> Option<Reason> {
        self.kernel_decisions.lock().unwrap().get(key).cloned()
    }
    fn observe_kernel(&self, key: &str, decision: Option<Reason>) {
        let mut states = self.kernel_decisions.lock().unwrap();
        if let Some(reason) = decision {
            states.insert(key.into(), reason);
        } else {
            states.remove(key);
        }
    }
    pub(crate) fn proxy_dns_dialer(
        &self,
        leaf: &Arc<crate::snapshot::Instance>,
        tag: Tag,
        hostname: DomainName,
    ) -> Arc<dyn Dialer> {
        Arc::new(RequestDialer {
            path: RequestPath::ProxyDns(Arc::downgrade(leaf)),
            engine: self.engine.clone(),
            key: rivulet_dns::Destination::Proxy.key().into(),
            tag,
            hostname: Some(hostname),
            fixed: None,
            dns: true,
            endpoint: false,
        })
    }
    pub(crate) fn confirmation_dialer(
        &self,
        tag: &Tag,
        dialer: Arc<dyn Dialer>,
    ) -> Arc<dyn Dialer> {
        Arc::new(RequestDialer {
            path: RequestPath::Policy,
            engine: self.engine.clone(),
            key: rivulet_dns::CONFIRMATION_KEY.into(),
            tag: Tag::new("dns-confirmation").unwrap(),
            hostname: None,
            fixed: Some((tag.clone(), dialer)),
            dns: false,
            endpoint: false,
        })
    }
    pub(crate) fn request_dialer(
        &self,
        section: &str,
        tag: &Tag,
        field: &str,
        hostname: Option<DomainName>,
        fixed: Option<(Tag, Arc<dyn Dialer>)>,
    ) -> Arc<RequestDialer> {
        Arc::new(RequestDialer {
            path: RequestPath::Policy,
            engine: self.engine.clone(),
            key: if matches!(section, "managed" | "service_icon") {
                format!("{section}.{field}")
            } else {
                format!("{section}.{}.{field}", crate::facts::segment(tag.as_str()))
            },
            tag: tag.clone(),
            hostname,
            fixed,
            dns: section == "dns.servers",
            endpoint: section == "endpoints",
        })
    }
}

#[derive(Clone)]
pub(crate) struct PhysicalPath {
    engine: Arc<OnceLock<Weak<Inner>>>,
    tag: Tag,
    key: String,
    class: &'static str,
    outbound: Tag,
}
impl PhysicalPath {
    pub fn new(env: &Env, tag: &Tag, endpoint: bool, via: Option<&Tag>) -> Self {
        let prefix = if endpoint { "endpoints" } else { "nodes" };
        let field = if endpoint {
            "peer_route"
        } else {
            "transport_route"
        };
        Self {
            engine: env.engine.clone(),
            tag: tag.clone(),
            key: format!("{prefix}.{}.{field}", crate::facts::segment(tag.as_str())),
            class: if endpoint { "peer_udp" } else { "node" },
            outbound: via.cloned().unwrap_or_else(|| Tag::new("direct").unwrap()),
        }
    }
    /// Tracks a connection of the component to `target` for `purpose`;
    /// `probe` for one a latency test or a diagnosis made.
    pub fn begin(
        &self,
        target: &Target,
        network: Network,
        purpose: &str,
        probe: bool,
    ) -> Option<Guard> {
        let engine = self.engine.get()?.upgrade()?;
        let info = RouteInfo {
            summary: RouteSummary {
                adaptations: Vec::new(),
                kernel: Some(Box::new(KernelRoute {
                    key: self.key.clone(),
                    class: self.class.into(),
                    decision: None,
                })),
                fact_keys: vec![self.key.clone()],
                outbound: self.outbound.to_string(),
                reason: purpose.into(),
                selectors: vec![],
            },
            chain: vec![self.outbound.clone()],
            selectors: vec![],
            explain: None,
            resolution: None,
        };
        let entry = Arc::new(
            FlowEntry::new(
                rivulet_core::flow::FlowId::allocate().get(),
                engine.snapshot.load().generation.0,
                self.tag.clone(),
                ([0, 0, 0, 0], 0).into(),
                target_string(target),
                network,
                engine.env.root.child_token(),
                info,
                FlowState::Established,
            )
            .probing(probe),
        );
        engine.flows.insert(entry.clone());
        engine.flow_opened(&entry);
        Some(Guard::new(&engine, entry, None))
    }
}

/// Ends a kernel request's flow when the request lets go of it, with the
/// failure it met, if any, recorded the way an app's flow records it.
pub(crate) struct Guard {
    engine: Weak<Inner>,
    entry: Arc<FlowEntry>,
    decision: Option<Reason>,
    failure: std::sync::Mutex<Option<(String, Reason)>>,
}
impl Guard {
    fn new(engine: &Arc<Inner>, entry: Arc<FlowEntry>, decision: Option<Reason>) -> Self {
        Self {
            engine: Arc::downgrade(engine),
            entry,
            decision,
            failure: Default::default(),
        }
    }
    /// The request could not be routed or connected: `error` failed the
    /// stage the flow had reached.
    fn connect_failed(&self, error: &FlowError) {
        if error.kind == FlowErrorKind::Cancelled {
            return;
        }
        let mut failure = self.failure.lock().unwrap();
        if failure.is_none() {
            self.entry.timing.connect_failed(error);
            *failure = Some((
                error.to_string(),
                error
                    .reason()
                    .cloned()
                    .unwrap_or_else(|| crate::control::outbound_failure(error.kind)),
            ));
        }
    }
    /// The connection failed while the request was using it.
    fn relay_failed(&self, side: Side, error: &io::Error) {
        let failure = Failure::new(side, Peer::Remote, error);
        let mut first = self.failure.lock().unwrap();
        if first.is_none() && !self.entry.cancel.is_cancelled() {
            let received = self.entry.received();
            if failure.hung_up(received) {
                self.entry.hung_up(failure);
                return;
            }
            self.entry
                .timing
                .relay_failed(received && !failure.unreached());
            *first = Some((failure.describe(), failure.reason()));
        }
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(engine) = self.engine.upgrade() {
            let (reason, error, details) = if self.entry.cancel.is_cancelled() {
                let reason = self.entry.cancel_reason();
                (reason, None, crate::dispatch::end_reason(reason))
            } else if let Some((error, details)) = self.failure.get_mut().unwrap().take() {
                (FlowEndReason::Error, Some(error), details)
            } else {
                let reason = FlowEndReason::Completed;
                (reason, None, crate::dispatch::end_reason(reason))
            };
            // The route's decision explains a completed request better than
            // the generic end; a failure's own reason comes first.
            let details = match (&error, self.decision.take()) {
                (None, Some(decision)) => decision,
                _ => details,
            };
            engine.finish_flow(&self.entry, reason, error, Some(details));
        }
    }
}
impl RequestDialer {
    pub(crate) fn for_node_dns(&self) -> Arc<dyn Dialer> {
        Arc::new(Self {
            path: RequestPath::NodeDns,
            key: format!(
                "dns.servers.{}.node_route",
                crate::facts::segment(self.tag.as_str())
            ),
            ..self.clone()
        })
    }
    /// The dialer for a request, with the role of the outbound it reaches.
    /// A fixed dialer counts as the system's network: the kernel resolves
    /// for it (see [`crate::icons::request_target`]).
    async fn select(
        &self,
        ctx: &FlowContext,
        physical: &Target,
    ) -> Result<(Arc<dyn Dialer>, FlowContext, Guard, TrafficRole), FlowError> {
        let engine =
            self.engine.get().and_then(Weak::upgrade).ok_or_else(|| {
                FlowError::new(FlowErrorKind::Io, "engine has no active snapshot")
            })?;
        let snapshot = engine.snapshot.load_full();
        let target = self.hostname.as_ref().map_or_else(
            || ctx.original_target().clone(),
            |name| {
                Target::Domain(
                    name.clone(),
                    match physical {
                        Target::Domain(_, port) => *port,
                        Target::Socket(addr) => addr.port(),
                    },
                )
            },
        );
        let network = if ctx.network == rivulet_core::flow::Network::Udp {
            Network::Udp
        } else {
            Network::Tcp
        };
        let mut facts = engine
            .destination_facts(&snapshot, target.clone(), network, None, None)
            .map_err(|e| FlowError::new(FlowErrorKind::Io, e))?;
        facts.config_fact_keys.push(self.key.clone());
        if self.dns && matches!(target, Target::Domain(..)) {
            facts.resolved = Some(match physical {
                Target::Socket(addr) => rivulet_route::Resolution::Addresses(vec![addr.ip()]),
                _ => rivulet_route::Resolution::NoRecords,
            });
        }
        let mut context = ctx.clone();
        context.generation = snapshot.generation;
        let (class, decision) = match &self.path {
            RequestPath::NodeDns => ("node", Some(Reason::config_kernel_node_route())),
            RequestPath::DirectRetry(reason) => ("request", Some(reason.clone())),
            RequestPath::Policy | RequestPath::ProxyDns(_) => ("request", None),
        };
        let mut origin = KernelRoute {
            key: self.key.clone(),
            class: class.into(),
            decision,
        };
        let mut info = RouteInfo {
            summary: RouteSummary {
                adaptations: Vec::new(),
                kernel: None,
                fact_keys: vec![self.key.clone()],
                outbound: "direct".into(),
                reason: "direct retry".into(),
                selectors: Vec::new(),
            },
            chain: vec![Tag::new("direct").unwrap()],
            selectors: Vec::new(),
            explain: Some((engine.env.decided_by(&snapshot.route_table), facts.clone())),
            resolution: None,
        };
        let direct = || {
            if self.dns {
                engine.env.bootstrap_dialer(snapshot.strategy)
            } else {
                snapshot.base_dialer.clone()
            }
        };
        let mut instances = Vec::new();
        let mut role = TrafficRole::Direct;
        let selected = if let Some((tag, fixed)) = &self.fixed {
            info.chain = vec![tag.clone()];
            info.summary.outbound = tag.to_string();
            info.summary.reason = if self.key == rivulet_dns::CONFIRMATION_KEY {
                "outbound of the failed connection".into()
            } else {
                "explicit detour".into()
            };
            info.explain = None;
            Ok(fixed.clone())
        } else if let RequestPath::ProxyDns(leaf) = &self.path {
            // Never feed a name back to the resolver we're serving, or
            // re-select the outbound after the application flow was routed.
            if !matches!(physical, Target::Socket(_)) {
                return Err(FlowError::new(
                    FlowErrorKind::Dns,
                    "proxy DNS requires a bootstrap address",
                ));
            }
            let leaf = leaf.upgrade().ok_or_else(|| {
                FlowError::new(FlowErrorKind::Dns, "DNS outbound no longer available")
            })?;
            let tag = &leaf.component.tag;
            info.chain = vec![tag.clone()];
            info.summary.outbound = tag.to_string();
            info.summary.reason = "outbound of the destination".into();
            info.explain = None;
            role = leaf.traffic_role();
            rivulet_dns::observe_egress(tag.as_str());
            let dialer = leaf.dialer().expect("outbound or endpoint");
            instances.push(leaf);
            Ok(dialer)
        } else if matches!(self.path, RequestPath::NodeDns) {
            info.explain = None;
            info.summary.reason = "resolving a node address".into();
            Ok(direct())
        } else if matches!(self.path, RequestPath::DirectRetry(_)) {
            Ok(direct())
        } else if snapshot.config.awaits_source() {
            Err(FlowError::new(
                FlowErrorKind::Refused,
                "waiting for the managed routing policy",
            ))
        } else {
            match engine
                .route(&snapshot, &mut context, facts, None, false, None)
                .await
            {
                Ok(route) => {
                    info = route.info;
                    instances = route.instances;
                    role = route.leaf.traffic_role();
                    if route.leaf.is_block() {
                        Err(FlowError::new(
                            FlowErrorKind::Rejected,
                            blocked_reason(&route.leaf, &info),
                        )
                        .with_policy_decision())
                    } else if self.endpoint && instances.iter().any(|i| i.component.tag == self.tag)
                    {
                        Err(FlowError::new(
                            FlowErrorKind::Refused,
                            "endpoint depends on its own control connection",
                        ))
                    } else if route.leaf.protocol == "direct" && self.dns {
                        rivulet_dns::observe_egress("direct");
                        Ok(direct())
                    } else {
                        if self.dns {
                            rivulet_dns::observe_egress(route.leaf.component.tag.as_str());
                        }
                        route.leaf.dialer().ok_or_else(|| {
                            FlowError::new(
                                FlowErrorKind::Unsupported,
                                "selected outbound cannot dial",
                            )
                        })
                    }
                }
                Err(Refusal::Policy(r)) => {
                    info.explain = Some(r.explain.clone());
                    info.resolution = r.resolution.clone();
                    info.summary.reason = r.reason.clone();
                    info.summary.outbound.clear();
                    Err(Refusal::Policy(r).into_error().with_policy_decision())
                }
                Err(Refusal::Failed(e)) => Err(e),
            }
        };
        let selected = match selected {
            Err(error) if error.policy_denied() => {
                let rule = error.to_string();
                let details = Reason::kernel_policy_denied(rule.clone());
                origin.decision = Some(details.clone());
                engine
                    .env
                    .observe_kernel(&self.key, origin.decision.clone());
                info.summary.kernel = Some(Box::new(origin));
                engine.record_routed_rejection(
                    &context,
                    engine.flows.network_arc().as_ref(),
                    network,
                    &target,
                    engine.domain_of(&context, &target),
                    if info.summary.outbound.is_empty() {
                        rivulet_control::RejectCause::Rule
                    } else {
                        rivulet_control::RejectCause::Block
                    },
                    (&rule, details),
                    error.kind == FlowErrorKind::Dropped,
                    info.explain.as_ref().map(|(_, facts)| facts),
                    Some(info.summary),
                );
                return Err(error);
            }
            result => result,
        };
        if let Err(error) = &selected {
            info.summary.reason = error.to_string();
        }
        let decision = origin.decision.clone();
        engine.env.observe_kernel(&self.key, decision.clone());
        info.summary.kernel = Some(Box::new(origin));
        let entry = Arc::new(
            FlowEntry::new(
                ctx.id.get(),
                snapshot.generation.0,
                self.tag.clone(),
                ctx.source,
                target_string(&target),
                network,
                engine.env.root.child_token(),
                info,
                FlowState::Connecting,
            )
            .admitted(ctx, engine.now_ms())
            .with_domain(engine.domain_of(&context, &target)),
        );
        entry.retain_instances(&instances);
        engine.flows.insert(entry.clone());
        engine.flow_opened(&entry);
        let guard = Guard::new(&engine, entry, decision);
        if let Err(error) = &selected {
            guard.connect_failed(error);
        }
        guard.entry.observe_dials(&mut context, &engine.timeline);
        Ok((selected?, context, guard, role))
    }
}

impl Dialer for RequestDialer {
    fn capabilities(&self) -> &Capabilities {
        if let Some((_, fixed)) = &self.fixed {
            return fixed.capabilities();
        }
        &Capabilities {
            tcp: true,
            udp: UdpSupport::Native,
            multiplexed: false,
            requires_privilege: false,
        }
    }
    fn routes_by_policy(&self) -> bool {
        self.fixed.is_none() && matches!(self.path, RequestPath::Policy)
    }
    fn direct_retry(&self, cause: &str) -> Option<Arc<dyn Dialer>> {
        if !self.routes_by_policy() || self.key == "service_icon.download_route" {
            return None;
        }
        let reason = Reason::kernel_direct_retry(cause.to_owned());
        if let Some(engine) = self.engine.get().and_then(Weak::upgrade) {
            engine.publish(rivulet_control::Event::RoutingProblem(
                rivulet_control::RoutingProblem::DirectRetry {
                    request: self.key.clone(),
                    cause: cause.to_owned(),
                },
            ));
        }
        Some(Arc::new(Self {
            path: RequestPath::DirectRetry(reason),
            ..self.clone()
        }))
    }
    fn connect<'a>(
        &'a self,
        ctx: &'a FlowContext,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(async move {
            let (dialer, context, guard, role) = self.select(ctx, target).await?;
            let checked;
            let target = if self.key == "service_icon.download_route" {
                let engine = guard
                    .engine
                    .upgrade()
                    .ok_or_else(|| FlowError::new(FlowErrorKind::Cancelled, "engine stopped"))?;
                checked = crate::icons::request_target(&engine, target, role)
                    .await
                    .inspect_err(|e| guard.connect_failed(e))?;
                &checked
            } else {
                target
            };
            let stream = dialer
                .connect(&context, target)
                .await
                .inspect_err(|e| guard.connect_failed(e))?;
            guard.entry.set_state(FlowState::Established);
            Ok(observe_stream(stream, guard))
        })
    }
    fn open_datagrams<'a>(
        &'a self,
        ctx: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async move {
            let (dialer, context, guard, _) = self.select(ctx, ctx.original_target()).await?;
            let session = dialer
                .open_datagrams(&context)
                .await
                .inspect_err(|e| guard.connect_failed(e))?;
            guard.entry.set_state(FlowState::Established);
            Ok(observe_datagrams(session, guard))
        })
    }
}

use crate::relay::{Failure, Peer, Side};
use rivulet_core::{
    buf::Buf,
    datagram::{Datagram, RecvDatagrams, SendDatagrams},
    stream::{RecvStream, SendStream},
};
use std::{
    io,
    pin::Pin,
    sync::atomic::Ordering,
    task::{Context, Poll},
};
struct Counted<T: ?Sized> {
    inner: Pin<Box<T>>,
    guard: Arc<Guard>,
    cancelled: Pin<Box<dyn std::future::Future<Output = ()> + Send>>,
}
impl<T: ?Sized> Counted<T> {
    fn new(inner: Pin<Box<T>>, guard: Arc<Guard>) -> Self {
        let cancelled = Box::pin(guard.entry.cancel.clone().cancelled_owned());
        Self {
            inner,
            guard,
            cancelled,
        }
    }
    /// Notes the failure of a send toward the remote end.
    fn upload<R>(&self, result: io::Result<R>) -> io::Result<R> {
        if let Err(error) = &result {
            self.guard.relay_failed(Side::Upload, error);
        }
        result
    }
    fn upload_poll(&self, result: Poll<io::Result<()>>) -> Poll<io::Result<()>> {
        match result {
            Poll::Ready(result) => Poll::Ready(self.upload(result)),
            Poll::Pending => Poll::Pending,
        }
    }
    fn check(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        if self.cancelled.as_mut().poll(cx).is_ready() {
            Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "kernel connection closed",
            ))
        } else {
            Ok(())
        }
    }
}
pub(crate) fn observe_stream(stream: Duplex, guard: Guard) -> Duplex {
    let guard = Arc::new(guard);
    Duplex {
        recv: Box::pin(Counted::new(stream.recv, guard.clone())),
        send: Box::pin(Counted::new(stream.send, guard)),
    }
}
pub(crate) fn observe_datagrams(session: DatagramSession, guard: Guard) -> DatagramSession {
    let guard = Arc::new(guard);
    DatagramSession {
        recv: Box::pin(Counted::new(session.recv, guard.clone())),
        send: Box::pin(Counted::new(session.send, guard)),
    }
}
impl RecvStream for Counted<dyn RecvStream> {
    fn poll_recv(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<Option<Buf>>> {
        self.check(cx)?;
        let result = self.inner.as_mut().poll_recv(cx);
        if let Poll::Ready(Err(error)) = &result {
            self.guard.relay_failed(Side::Download, error);
        }
        if let Poll::Ready(Ok(Some(item))) = &result {
            self.guard
                .entry
                .traffic
                .down
                .fetch_add(item.as_slice().len() as u64, Ordering::Relaxed);
        }
        result
    }
}
impl SendStream for Counted<dyn SendStream> {
    fn headroom(&self) -> usize {
        self.inner.headroom()
    }
    fn tailroom(&self) -> usize {
        self.inner.tailroom()
    }
    fn start_send(mut self: Pin<&mut Self>, item: Buf) -> io::Result<()> {
        let size = item.as_slice().len() as u64;
        let sent = self.inner.as_mut().start_send(item);
        self.upload(sent)?;
        self.guard
            .entry
            .traffic
            .up
            .fetch_add(size, Ordering::Relaxed);
        Ok(())
    }
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check(cx)?;
        let result = self.inner.as_mut().poll_ready(cx);
        self.upload_poll(result)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check(cx)?;
        let result = self.inner.as_mut().poll_flush(cx);
        self.upload_poll(result)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let result = self.inner.as_mut().poll_close(cx);
        self.upload_poll(result)
    }
}
impl RecvDatagrams for Counted<dyn RecvDatagrams> {
    fn poll_recv(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Option<Datagram>>> {
        self.check(cx)?;
        let result = self.inner.as_mut().poll_recv(cx);
        if let Poll::Ready(Err(error)) = &result {
            self.guard.relay_failed(Side::Download, error);
        }
        if let Poll::Ready(Ok(Some(item))) = &result {
            self.guard
                .entry
                .traffic
                .down
                .fetch_add(item.payload.as_slice().len() as u64, Ordering::Relaxed);
        }
        result
    }
}
impl SendDatagrams for Counted<dyn SendDatagrams> {
    fn headroom(&self) -> usize {
        self.inner.headroom()
    }
    fn tailroom(&self) -> usize {
        self.inner.tailroom()
    }
    fn start_send(mut self: Pin<&mut Self>, item: Datagram) -> io::Result<()> {
        let size = item.payload.as_slice().len() as u64;
        let sent = self.inner.as_mut().start_send(item);
        self.upload(sent)?;
        self.guard
            .entry
            .traffic
            .up
            .fetch_add(size, Ordering::Relaxed);
        Ok(())
    }
    fn poll_ready(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check(cx)?;
        let result = self.inner.as_mut().poll_ready(cx);
        self.upload_poll(result)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.check(cx)?;
        let result = self.inner.as_mut().poll_flush(cx);
        self.upload_poll(result)
    }
    fn poll_close(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let result = self.inner.as_mut().poll_close(cx);
        self.upload_poll(result)
    }
}
