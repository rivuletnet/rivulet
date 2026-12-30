use crate::{EgressPolicy, cancelled, io_error, tcp, udp};
use futures_util::{
    Stream, StreamExt,
    stream::{self, FuturesUnordered},
};
use rivulet_core::{
    addr::Target,
    buf::BufPool,
    cancel::CancellationToken,
    component::{
        BoxFuture, BuildContext, Capabilities, Dialer, ResolveBatches, ResolveStrategy, Resolver,
        UdpSupport,
    },
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::FlowContext,
    path::PathSource,
    stream::Duplex,
};
use socket2::{Domain, Protocol};
use std::{collections::VecDeque, fmt, net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    net::TcpSocket,
    time::{Instant, sleep_until, timeout},
};

/// Resolver ordering, connection deadlines and socket settings.
#[derive(Clone, Debug)]
pub struct DialOptions {
    /// Address family policy passed to the resolver. Defaults to
    /// `prefer_ipv4`, the default of an unset `dns.strategy`.
    pub strategy: ResolveStrategy,
    /// Delay before launching another candidate while earlier attempts are pending.
    /// RFC 8305 requires a floor of 10 ms, including after early failures.
    pub attempt_delay: Duration,
    /// Time allowed for each TCP connection attempt.
    pub attempt_timeout: Duration,
    /// Deadline for resolution and all TCP connection attempts combined.
    pub overall_timeout: Duration,
    /// Egress settings shared by TCP and UDP.
    pub egress: EgressPolicy,
    /// Received datagrams get buffers of their own size, copied from a
    /// scratch buffer, instead of buffers that fit any datagram (64 KiB):
    /// for a process with a hard memory limit, where the 1.2 KB datagrams
    /// of QUIC would otherwise hold 128 KiB of the buffer pool each.
    pub compact: bool,
}
impl Default for DialOptions {
    fn default() -> Self {
        Self {
            strategy: ResolveStrategy::PreferIpv4,
            attempt_delay: Duration::from_millis(250),
            attempt_timeout: Duration::from_secs(10),
            overall_timeout: Duration::from_secs(30),
            egress: EgressPolicy::default(),
            compact: false,
        }
    }
}

/// A dialer using nonblocking OS sockets and the snapshot's resolver and buffers.
pub struct SystemDialer {
    node_resolver: Arc<dyn Resolver>,
    resolver: Arc<dyn Resolver>,
    pool: BufPool,
    cancel: CancellationToken,
    options: DialOptions,
    caps: Capabilities,
}
impl fmt::Debug for SystemDialer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SystemDialer")
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}
impl SystemDialer {
    /// Uses the injected resolver, allocator and component lifetime.
    pub fn from_context(ctx: &BuildContext, mut options: DialOptions) -> Self {
        options.compact |= ctx.compact;
        Self::new(
            ctx.resolver.clone(),
            ctx.pool.clone(),
            ctx.cancel.clone(),
            options,
        )
        .with_node_resolver(ctx.node_resolver.clone())
    }
    /// Constructs the bottom-most dialer before a lower-layer dialer exists.
    pub fn new(
        resolver: Arc<dyn Resolver>,
        pool: BufPool,
        cancel: CancellationToken,
        options: DialOptions,
    ) -> Self {
        #[cfg(target_os = "linux")]
        let requires_privilege =
            options.egress.mark.is_some() || options.egress.interface.is_some();
        #[cfg(not(target_os = "linux"))]
        let requires_privilege = false;
        Self {
            node_resolver: resolver.clone(),
            resolver,
            pool,
            cancel,
            options,
            caps: Capabilities {
                tcp: true,
                udp: UdpSupport::Native,
                multiplexed: false,
                requires_privilege,
            },
        }
    }
    /// Sets the resolver used when a lower transport dials a node server.
    pub fn with_node_resolver(mut self, resolver: Arc<dyn Resolver>) -> Self {
        self.node_resolver = resolver;
        self
    }
    fn resolver_for(&self, ctx: &FlowContext) -> &Arc<dyn Resolver> {
        match ctx.resolve_purpose {
            rivulet_core::flow::ResolvePurpose::NodeServer => &self.node_resolver,
            rivulet_core::flow::ResolvePurpose::Destination
            | rivulet_core::flow::ResolvePurpose::DnsBootstrap => &self.resolver,
        }
    }
    /// Fits the segments of the connection about to be made to a path MTU
    /// of 1280, or lets them use the full size (`on`; see [`crate::mtu`]):
    /// the socket's own MSS on Linux and Android, the runtime's clamp hook
    /// elsewhere.
    fn clamp(&self, socket: &socket2::Socket, ip: std::net::IpAddr, on: bool) {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            if on && let Err(error) = socket.set_tcp_mss(crate::mtu::clamped_mss(ip)) {
                tracing::debug!(%error, "could not clamp the segment size");
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        {
            let _ = socket;
            if let Some(runtime) = &self.options.egress.runtime {
                runtime.clamp(ip, on);
            }
        }
    }
    async fn dial(&self, ctx: &FlowContext, target: &Target) -> Result<Duplex, FlowError> {
        let destination = ctx.resolve_purpose == rivulet_core::flow::ResolvePurpose::Destination;
        let strategy = if destination && ctx.ipv4_only {
            ResolveStrategy::Ipv4Only
        } else {
            self.options.strategy
        };
        let batches: ResolveBatches<'_> = match target {
            Target::Socket(addr) => Box::pin(stream::iter([Ok(vec![addr.ip()])])),
            Target::Domain(name, _) => {
                Box::pin(ctx.resolving(self.resolver_for(ctx).resolve_batches_traced(
                    name,
                    strategy,
                    destination.then(|| ctx.lookup_trace()).flatten(),
                )))
            }
        };
        let port = match target {
            Target::Socket(addr) => addr.port(),
            Target::Domain(_, port) => *port,
        };
        let batches = batches.map(move |batch| {
            batch
                .map(|ips| {
                    ips.into_iter()
                        .map(|ip| SocketAddr::new(ip, port))
                        .collect()
                })
                .map_err(dns_error)
        });
        let stream = race_observed(
            batches,
            strategy,
            &self.options,
            |addr| async move {
                if let Some(reach) = &self.options.egress.reach {
                    reach(addr);
                }
                let (socket, _own) = self
                    .options
                    .egress
                    .socket(Domain::for_address(addr), Protocol::TCP, Some(addr.ip()))
                    .map_err(io_error)?
                    .ok_or_else(|| io_error(rustix::io::Errno::AFNOSUPPORT.into()))?;
                if let Some(on) = ctx.mtu_clamp {
                    self.clamp(&socket, addr.ip(), on);
                }
                // `_own` keeps the port registered while the SYN is in flight.
                TcpSocket::from_std_stream(socket.into())
                    .connect(addr)
                    .await
                    .map_err(|error| {
                        let unreachable = matches!(
                            error.kind(),
                            std::io::ErrorKind::ConnectionRefused
                                | std::io::ErrorKind::TimedOut
                                | std::io::ErrorKind::NetworkUnreachable
                                | std::io::ErrorKind::HostUnreachable
                        );
                        let e = io_error(error);
                        if unreachable {
                            e.with_destination_reply()
                        } else {
                            e
                        }
                    })
            },
            |addr, result| {
                if destination && result.is_ok() {
                    ctx.destination_address(addr.ip());
                }
                if destination && let Some(observer) = &ctx.address_observer {
                    let name = match target {
                        Target::Domain(name, _) => Some(name),
                        Target::Socket(_) => None,
                    };
                    match result {
                        Ok(_) => observer.completed(addr.ip(), name, true),
                        Err(e) if e.is_destination_reply() => {
                            observer.completed(addr.ip(), name, false)
                        }
                        _ => {}
                    }
                }
            },
        )
        .await
        .map_err(|error| {
            if destination && ctx.direct_destination {
                error
            } else {
                error.on_proxy_path()
            }
        })?;
        ctx.reached(rivulet_core::flow::Milestone::Connected);
        let (duplex, path) = tcp::duplex(stream, self.pool.clone(), self.options.compact);
        if let Some(runtime) = &self.options.egress.runtime
            && let Some(local) = duplex.send.local_addr()
            && let Some(remote) = path.remote()
        {
            runtime.connections.made(&path, local.ip(), remote.ip());
        }
        ctx.path(path, false);
        Ok(duplex)
    }
}

impl Dialer for SystemDialer {
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }
    fn connect<'a>(
        &'a self,
        ctx: &'a FlowContext,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(async move {
            tokio::select! {
                biased;
                _ = self.cancel.cancelled() => Err(cancelled()),
                result = timeout(self.options.overall_timeout, self.dial(ctx, target)) => result.map_err(timed_out)?,
            }
        })
    }
    fn open_datagrams<'a>(
        &'a self,
        ctx: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async move {
            if self.cancel.is_cancelled() {
                return Err(cancelled());
            }
            if let rivulet_core::flow::Network::Ip(protocol) = ctx.network {
                return crate::raw::session(&self.options, protocol, self.pool.clone())
                    .map_err(io_error);
            }
            if ctx.network == rivulet_core::flow::Network::Icmp {
                return crate::icmp::session(
                    &self.options,
                    self.pool.clone(),
                    self.resolver_for(ctx).clone(),
                )
                .map_err(io_error);
            }
            udp::session(
                &self.options,
                self.pool.clone(),
                self.resolver_for(ctx).clone(),
            )
            .map_err(io_error)
        })
    }
    fn carries_icmp(&self) -> bool {
        true
    }
    fn carries_ip(&self) -> bool {
        true
    }
}
fn timed_out(e: tokio::time::error::Elapsed) -> FlowError {
    FlowError::new(FlowErrorKind::Timeout, e)
}

pub(crate) async fn addresses(
    resolver: &dyn Resolver,
    target: &Target,
    strategy: ResolveStrategy,
) -> Result<Vec<SocketAddr>, FlowError> {
    let (name, port) = match target {
        Target::Socket(addr) => return Ok(vec![*addr]),
        Target::Domain(name, port) => (name, *port),
    };
    let ips = resolver.resolve(name, strategy).await.map_err(dns_error)?;
    let (v4, v6): (Vec<_>, Vec<_>) = ips
        .into_iter()
        .map(|ip| SocketAddr::new(ip, port))
        .partition(SocketAddr::is_ipv4);
    let ordered = match strategy {
        ResolveStrategy::Ipv4Only => v4,
        ResolveStrategy::Ipv6Only => v6,
        ResolveStrategy::PreferIpv4 => interleave(v4, v6),
        ResolveStrategy::PreferIpv6 => interleave(v6, v4),
    };
    if ordered.is_empty() {
        return Err(FlowError::new(
            FlowErrorKind::Dns,
            "no usable DNS addresses",
        ));
    }
    Ok(ordered)
}

fn interleave(first: Vec<SocketAddr>, second: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let mut result = Vec::with_capacity(first.len() + second.len());
    let mut second = second.into_iter();
    for addr in first {
        result.push(addr);
        result.extend(second.next());
    }
    result.extend(second);
    result
}

// Keeps resolver failure categories that callers act on; everything else is a DNS failure.
fn dns_error(e: FlowError) -> FlowError {
    match e.kind {
        FlowErrorKind::Cancelled
        | FlowErrorKind::Timeout
        | FlowErrorKind::Rejected
        | FlowErrorKind::Dns => e,
        _ => FlowError::new(FlowErrorKind::Dns, e),
    }
}

/// How long to wait for the preferred family once only the other family has
/// answered (RFC 8305 section 3, "Resolution Delay").
/// Maximum head start for the preferred address family.
pub const RESOLUTION_DELAY: Duration = Duration::from_millis(50);

// Candidates not yet attempted, alternating families starting with the preferred one.
struct Candidates {
    prefer_v6: bool,
    preferred: VecDeque<SocketAddr>,
    other: VecDeque<SocketAddr>,
    last_preferred: Option<bool>,
}
impl Candidates {
    fn new(strategy: ResolveStrategy) -> Self {
        Self {
            prefer_v6: matches!(
                strategy,
                ResolveStrategy::PreferIpv6 | ResolveStrategy::Ipv6Only
            ),
            preferred: VecDeque::new(),
            other: VecDeque::new(),
            last_preferred: None,
        }
    }
    fn extend(&mut self, addrs: Vec<SocketAddr>) {
        for addr in addrs {
            if addr.is_ipv6() == self.prefer_v6 {
                self.preferred.push_back(addr)
            } else {
                self.other.push_back(addr)
            }
        }
    }
    fn is_empty(&self) -> bool {
        self.preferred.is_empty() && self.other.is_empty()
    }
    fn next(&mut self) -> Option<SocketAddr> {
        let other_turn = self.last_preferred == Some(true) && !self.other.is_empty();
        if other_turn || self.preferred.is_empty() {
            self.last_preferred = Some(false);
            self.other.pop_front()
        } else {
            self.last_preferred = Some(true);
            self.preferred.pop_front()
        }
    }
}

fn permitted(strategy: ResolveStrategy, addr: &SocketAddr) -> bool {
    match strategy {
        ResolveStrategy::Ipv4Only => addr.is_ipv4(),
        ResolveStrategy::Ipv6Only => addr.is_ipv6(),
        ResolveStrategy::PreferIpv4 | ResolveStrategy::PreferIpv6 => true,
    }
}

/// Connects to a named server using both DNS batches as they arrive.
pub async fn connect_resolved(
    resolver: &dyn Resolver,
    name: &rivulet_core::addr::DomainName,
    port: u16,
    strategy: ResolveStrategy,
    dialer: &dyn Dialer,
    flow: &FlowContext,
) -> Result<Duplex, FlowError> {
    let batches = flow
        .resolving(resolver.resolve_batches(name, strategy))
        .map(|batch| {
            batch.map(|ips| {
                ips.into_iter()
                    .map(|ip| SocketAddr::new(ip, port))
                    .collect()
            })
        });
    race_batches(
        batches,
        strategy,
        &DialOptions::default(),
        |address| async move { dialer.connect(flow, &Target::Socket(address)).await },
    )
    .await
}

/// Races connection attempts over addresses that arrive in batches (RFC 8305).
///
/// Attempts start as soon as the preferred family arrives; if only the other
/// family has arrived, they wait up to [`RESOLUTION_DELAY`] for it. Later
/// batches join the queue of untried candidates while attempts are running.
async fn race_batches<T, F: Future<Output = Result<T, FlowError>>>(
    batches: impl Stream<Item = Result<Vec<SocketAddr>, FlowError>> + Unpin,
    strategy: ResolveStrategy,
    opts: &DialOptions,
    connect: impl Fn(SocketAddr) -> F,
) -> Result<T, FlowError> {
    race_observed(batches, strategy, opts, connect, |_, _| {}).await
}

async fn race_observed<T, F: Future<Output = Result<T, FlowError>>>(
    mut batches: impl Stream<Item = Result<Vec<SocketAddr>, FlowError>> + Unpin,
    strategy: ResolveStrategy,
    opts: &DialOptions,
    connect: impl Fn(SocketAddr) -> F,
    observe: impl Fn(SocketAddr, &Result<T, FlowError>),
) -> Result<T, FlowError> {
    let mut candidates = Candidates::new(strategy);
    let mut pending = FuturesUnordered::new();
    let attempt = |addr| {
        let future = connect(addr);
        let observe = &observe;
        async move {
            let result = timeout(opts.attempt_timeout, future)
                .await
                .map_err(|e| timed_out(e).with_destination_reply())
                .and_then(|r| r);
            observe(addr, &result);
            result
        }
    };
    let minimum = Duration::from_millis(10);
    let delay = opts.attempt_delay.max(minimum);
    let mut resolved = false;
    let mut first_batch: Option<Instant> = None;
    let mut last_start: Option<Instant> = None;
    let mut next: Option<Instant> = None;
    let mut dns_failure: Option<FlowError> = None;
    let mut connect_failure: Option<FlowError> = None;
    loop {
        if resolved && pending.is_empty() && candidates.is_empty() {
            return Err(connect_failure
                .or(dns_failure)
                .unwrap_or_else(|| FlowError::new(FlowErrorKind::Dns, "no usable DNS addresses")));
        }
        let start_at = if candidates.is_empty() {
            None
        } else if last_start.is_none() {
            // Before the first attempt, wait briefly for the preferred family.
            if resolved || !candidates.preferred.is_empty() {
                Some(Instant::now())
            } else {
                first_batch.map(|t| t + RESOLUTION_DELAY)
            }
        } else {
            next
        };
        // A due attempt starts now: tokio's timer rounds every deadline up to
        // the next millisecond tick, so even an elapsed sleep costs ~1 ms.
        if let Some(at) = start_at
            && at <= Instant::now()
        {
            let addr = candidates.next().expect("start_at implies a candidate");
            pending.push(attempt(addr));
            let now = Instant::now();
            last_start = Some(now);
            next = now.checked_add(delay);
            continue;
        }
        tokio::select! {
            biased;
            Some(result) = pending.next(), if !pending.is_empty() => match result {
                Ok(stream) => return Ok(stream),
                Err(e) => {
                    connect_failure = Some(e);
                    next = last_start.map(|t| t + minimum);
                }
            },
            batch = batches.next(), if !resolved => match batch {
                None => resolved = true,
                Some(Ok(addrs)) => {
                    first_batch.get_or_insert_with(Instant::now);
                    candidates.extend(addrs.into_iter().filter(|a| permitted(strategy, a)).collect());
                }
                Some(Err(e)) => dns_failure = Some(e),
            },
            _ = async { sleep_until(start_at.unwrap()).await }, if start_at.is_some() => {
                let addr = candidates.next().expect("start_at implies a candidate");
                pending.push(attempt(addr));
                let now = Instant::now();
                last_start = Some(now);
                next = now.checked_add(delay);
            }
        }
    }
}

#[cfg(test)]
async fn race<T, F: Future<Output = Result<T, FlowError>>>(
    addrs: Vec<SocketAddr>,
    opts: &DialOptions,
    connect: impl Fn(SocketAddr) -> F,
) -> Result<T, FlowError> {
    let strategy = match addrs.first() {
        Some(addr) if addr.is_ipv4() => ResolveStrategy::PreferIpv4,
        _ => ResolveStrategy::PreferIpv6,
    };
    race_batches(stream::iter([Ok(addrs)]), strategy, opts, connect).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::Cell,
        future::pending,
        net::{Ipv4Addr, Ipv6Addr},
    };
    #[tokio::test(start_paused = true)]
    async fn alternates_spaces_and_cancels_attempts() {
        let v4 = |port| SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port);
        let v6 = |port| SocketAddr::new(Ipv6Addr::LOCALHOST.into(), port);
        let candidates = interleave(vec![v6(1), v6(3), v6(5)], vec![v4(2), v4(4)]);
        assert_eq!(candidates, vec![v6(1), v4(2), v6(3), v4(4), v6(5)]);
        let start = Instant::now();
        let started = Cell::new(0);
        let cancelled = Cell::new(0);
        struct Attempt<'a>(&'a Cell<usize>);
        impl Drop for Attempt<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        let opts = DialOptions::default();
        let winner = race(candidates, &opts, |addr| {
            let number = started.get() + 1;
            started.set(number);
            assert_eq!(number, addr.port());
            assert_eq!(start.elapsed(), opts.attempt_delay * u32::from(number - 1));
            let cancelled = &cancelled;
            async move {
                if number == 3 {
                    return Ok(addr);
                }
                let _attempt = Attempt(cancelled);
                pending().await
            }
        })
        .await
        .unwrap();
        assert_eq!(winner, v6(3));
        assert_eq!(cancelled.get(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn fast_failures_observe_the_minimum_spacing() {
        let opts = DialOptions {
            attempt_delay: Duration::ZERO,
            ..Default::default()
        };
        let start = Instant::now();
        let candidates = (1..=3).map(|port| ([127, 0, 0, 1], port).into()).collect();
        let winner = race(candidates, &opts, |addr| async move {
            if addr.port() == 3 {
                Ok(addr)
            } else {
                Err(io_error(std::io::ErrorKind::ConnectionRefused.into()))
            }
        })
        .await
        .unwrap();
        assert_eq!(winner.port(), 3);
        assert_eq!(start.elapsed(), Duration::from_millis(20));
    }

    #[tokio::test(start_paused = true)]
    async fn timeout_releases_next_candidate_early() {
        let opts = DialOptions {
            attempt_delay: Duration::from_secs(10),
            attempt_timeout: Duration::from_secs(1),
            ..Default::default()
        };
        let start = Instant::now();
        let e = race(
            vec![([127, 0, 0, 1], 1).into(), ([127, 0, 0, 1], 2).into()],
            &opts,
            |_| pending::<Result<(), FlowError>>(),
        )
        .await
        .unwrap_err();
        assert_eq!(start.elapsed(), 2 * opts.attempt_timeout);
        assert_eq!(e.kind, FlowErrorKind::Timeout);
    }

    // Yields each batch after its delay from the start, in the given order.
    fn timed(
        batches: Vec<(u64, Result<Vec<SocketAddr>, FlowError>)>,
    ) -> impl Stream<Item = Result<Vec<SocketAddr>, FlowError>> + Unpin {
        let start = Instant::now();
        Box::pin(stream::iter(batches).then(move |(ms, batch)| async move {
            sleep_until(start + Duration::from_millis(ms)).await;
            batch
        }))
    }
    fn v4(port: u16) -> SocketAddr {
        SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port)
    }
    fn v6(port: u16) -> SocketAddr {
        SocketAddr::new(Ipv6Addr::LOCALHOST.into(), port)
    }

    #[tokio::test(start_paused = true)]
    async fn aaaa_first_starts_before_a_arrives() {
        let opts = DialOptions::default();
        let start = Instant::now();
        // AAAA answers immediately; A takes five seconds.
        let batches = timed(vec![(0, Ok(vec![v6(1)])), (5000, Ok(vec![v4(2)]))]);
        let winner = race_batches(
            batches,
            ResolveStrategy::PreferIpv6,
            &opts,
            |addr| async move {
                assert_eq!(start.elapsed(), Duration::ZERO);
                Ok(addr)
            },
        )
        .await
        .unwrap();
        assert_eq!(winner, v6(1));
        assert_eq!(start.elapsed(), Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn late_batches_join_running_attempts() {
        let opts = DialOptions::default();
        let start = Instant::now();
        let started = std::sync::Mutex::new(Vec::new());
        // AAAA first, A 100 ms later; the IPv6 attempt never completes.
        let batches = timed(vec![(0, Ok(vec![v6(1)])), (100, Ok(vec![v4(2)]))]);
        let winner = race_batches(batches, ResolveStrategy::PreferIpv6, &opts, |addr| {
            started.lock().unwrap().push((addr, start.elapsed()));
            async move {
                if addr.is_ipv6() {
                    pending().await
                } else {
                    Ok(addr)
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(winner, v4(2));
        assert_eq!(
            *started.lock().unwrap(),
            vec![(v6(1), Duration::ZERO), (v4(2), opts.attempt_delay)]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn other_family_waits_the_resolution_delay() {
        let opts = DialOptions::default();
        let start = Instant::now();
        // Only A has answered; AAAA arrives after the resolution delay.
        let batches = timed(vec![(0, Ok(vec![v4(1)])), (500, Ok(vec![v6(2)]))]);
        let winner = race_batches(
            batches,
            ResolveStrategy::PreferIpv6,
            &opts,
            |addr| async move {
                assert_eq!(start.elapsed(), RESOLUTION_DELAY);
                Ok(addr)
            },
        )
        .await
        .unwrap();
        assert_eq!(winner, v4(1));
        // The preferred family arriving within the delay goes first.
        let start = Instant::now();
        let batches = timed(vec![(0, Ok(vec![v4(1)])), (20, Ok(vec![v6(2)]))]);
        let winner = race_batches(
            batches,
            ResolveStrategy::PreferIpv6,
            &opts,
            |addr| async move { Ok((addr, start.elapsed())) },
        )
        .await
        .unwrap();
        assert_eq!(winner, (v6(2), Duration::from_millis(20)));
    }

    #[tokio::test(start_paused = true)]
    async fn failed_lookups_and_filtered_families() {
        let opts = DialOptions::default();
        let refused = || Err(FlowError::new(FlowErrorKind::Dns, "SERVFAIL"));
        // A failed AAAA lookup does not end resolution.
        let batches = timed(vec![(0, refused()), (30, Ok(vec![v4(1)]))]);
        let winner = race_batches(
            batches,
            ResolveStrategy::PreferIpv6,
            &opts,
            |addr| async move { Ok(addr) },
        )
        .await
        .unwrap();
        assert_eq!(winner, v4(1));
        // Only the lookup failure remains when no permitted address arrives.
        let batches = timed(vec![(0, refused()), (0, Ok(vec![v4(1)]))]);
        let e = race_batches(
            batches,
            ResolveStrategy::Ipv6Only,
            &opts,
            |addr| async move { Ok(addr) },
        )
        .await
        .unwrap_err();
        assert_eq!(e.kind, FlowErrorKind::Dns);
    }
}
