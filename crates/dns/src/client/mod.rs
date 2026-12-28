//! Upstream clients for the remote server types and the system server.
mod doh;
pub(crate) mod stream;
mod udp;

use crate::{
    cache::Cache,
    message::{self, Question},
    settings::{Bootstrap, Host, Kind, Settings, Tls},
    system::{SystemSource, SystemUpstream},
    upstream::{Exchange, ServerContext, ServerInfo, Upstream},
};
use hickory_proto::rr::RecordType;
use ipnet::IpNet;
use rivulet_core::{
    addr::Target,
    buf::BufPool,
    component::{BuildError, Dialer, UdpSupport},
    error::{FlowError, FlowErrorKind},
    flow::{FlowContext, Network},
    generation::Generation,
    stream::Duplex,
    tag::Tag,
};
use rivulet_tls::{ChromeProfile, ClientConfig, ServerName};
use std::{
    hash::{BuildHasher, RandomState},
    net::{IpAddr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::time::timeout;

pub(crate) use udp::{UNANSWERED, exchange as udp_exchange};

/// Idle time after which pooled connections are closed.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// A fresh, unpredictable message id.
pub(crate) fn random_id() -> u16 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    RandomState::new().hash_one(n) as u16
}

/// Synthesized flow facts for a query sent through a dialer: the server tag
/// stands in for the inbound, as DNS queries do not belong to a client flow.
pub(crate) fn flow(network: Network, tag: &Tag, target: Target) -> FlowContext {
    let mut flow = FlowContext::new(
        network,
        tag.clone(),
        SocketAddr::from(([0, 0, 0, 0], 0)),
        target,
        Generation(0),
    );
    flow.latency_probe = crate::router::diagnosing();
    flow
}

pub(crate) fn timed_out() -> FlowError {
    FlowError::new(FlowErrorKind::Timeout, "DNS query timed out")
}

enum Source {
    Fixed(Vec<IpAddr>),
    Server {
        upstream: Arc<dyn Upstream>,
        cache: Cache,
        node_lookup: bool,
    },
    /// The host name goes to the detour, which resolves it (remotely for a proxy).
    Detour,
}
/// The destinations of a server: its numeric address, the addresses of its
/// host name from the bootstrap, or the host name itself when the server is
/// reached through a detour.
pub(crate) struct Endpoints {
    host: Host,
    port: u16,
    source: Option<Source>,
    next: AtomicUsize,
}
impl Endpoints {
    fn new(
        host: &Host,
        port: u16,
        bootstrap: Option<&Bootstrap>,
        node_lookup: bool,
        ctx: &ServerContext,
    ) -> Result<Self, BuildError> {
        let source = match (host, bootstrap, &ctx.detour) {
            (Host::Ip(_), _, _) => None,
            (Host::Domain(name), Some(_), Some(detour)) => {
                return Err(format!(
                    "server address '{}' goes through detour '{detour}', which receives the host name; bootstrap is only used by servers without a detour",
                    name.as_str()
                )
                .into());
            }
            (Host::Domain(_), None, _) => Some(Source::Detour),
            (Host::Domain(_), Some(Bootstrap::Addresses(ips)), None) => {
                Some(Source::Fixed(ips.clone()))
            }
            (Host::Domain(_), Some(Bootstrap::Server(tag)), None) => Some(Source::Server {
                upstream: ctx.server(tag)?,
                cache: ctx.cache.clone(),
                node_lookup,
            }),
        };
        Ok(Self {
            host: host.clone(),
            port,
            source,
            next: AtomicUsize::new(0),
        })
    }
    /// Destinations in preference order: fixed or numeric first, else IPv4
    /// then IPv6; a single host-name target for servers behind a detour.
    async fn resolve(&self) -> Result<Vec<Target>, FlowError> {
        let ips = match (&self.host, &self.source) {
            (Host::Ip(ip), _) => vec![*ip],
            (Host::Domain(name), Some(Source::Detour)) => {
                return Ok(vec![Target::Domain(name.clone(), self.port)]);
            }
            (Host::Domain(_), Some(Source::Fixed(ips))) => ips.clone(),
            (
                Host::Domain(name),
                Some(Source::Server {
                    upstream: server,
                    cache,
                    node_lookup,
                }),
            ) => {
                let lookup = |t| {
                    let mut question = Question::for_domain(name, t);
                    question.node_lookup = *node_lookup;
                    async move {
                        cache
                            .query(server, &question)
                            .await
                            .map(|c| message::addresses(&c.message))
                    }
                };
                let (v4, v6) = tokio::join!(lookup(RecordType::A), lookup(RecordType::AAAA));
                let ips: Vec<_> = v4
                    .as_deref()
                    .unwrap_or_default()
                    .iter()
                    .chain(v6.as_deref().unwrap_or_default())
                    .copied()
                    .collect();
                if ips.is_empty() {
                    return Err(match (v4, v6) {
                        (Err(e), _) | (_, Err(e)) => FlowError::new(FlowErrorKind::Dns, e),
                        _ => FlowError::new(FlowErrorKind::Dns, "bootstrap returned no addresses"),
                    });
                }
                ips
            }
            (Host::Domain(_), None) => unreachable!("rejected at build"),
        };
        Ok(ips
            .into_iter()
            .map(|ip| Target::Socket(SocketAddr::new(ip, self.port)))
            .collect())
    }
    /// The destination to use now; rotates after [`Endpoints::failed`].
    async fn pick(&self) -> Result<Target, FlowError> {
        let mut targets = self.resolve().await?;
        let i = self.next.load(Ordering::Relaxed) % targets.len();
        Ok(targets.swap_remove(i))
    }
    fn failed(&self) {
        self.next.fetch_add(1, Ordering::Relaxed);
    }
}

/// Opens streams to a server, optionally with TLS.
pub(crate) struct Transport {
    tag: Tag,
    dialer: Arc<dyn Dialer>,
    endpoints: Endpoints,
    tls: Option<(ClientConfig, ServerName)>,
    alpn: Option<&'static [u8]>,
    pool: BufPool,
}
impl Transport {
    async fn connect(&self) -> Result<Duplex, FlowError> {
        let target = self.endpoints.pick().await?;
        let result = self.connect_to(target).await;
        if result.is_err() {
            self.endpoints.failed();
        }
        result
    }
    async fn connect_to(&self, target: Target) -> Result<Duplex, FlowError> {
        let stream = self
            .dialer
            .connect(&flow(Network::Tcp, &self.tag, target.clone()), &target)
            .await?;
        let Some((config, name)) = &self.tls else {
            return Ok(stream);
        };
        let (stream, handshake) =
            rivulet_transport::tls::connect(stream, config, name, self.pool.clone()).await?;
        if let Some(wanted) = self.alpn
            && handshake.alpn.as_deref() != Some(wanted)
        {
            return Err(FlowError::new(
                FlowErrorKind::Protocol,
                "server did not negotiate HTTP/2",
            ));
        }
        Ok(stream)
    }
}

fn tls_config(
    tls: &Tls,
    host: &Host,
    alpn: &[&[u8]],
) -> Result<(ClientConfig, ServerName), BuildError> {
    let mut builder = ClientConfig::builder(ChromeProfile::v154()).alpn(alpn);
    if let Some(pem) = &tls.certificate {
        builder = builder.add_ca_pem(pem.as_bytes())?;
    }
    let name = match tls.server_name.as_deref() {
        Some(name) => match name.parse::<IpAddr>() {
            Ok(ip) => ServerName::Ip(ip),
            Err(_) => ServerName::Dns(name.to_owned()),
        },
        None => match host {
            Host::Ip(ip) => ServerName::Ip(*ip),
            Host::Domain(d) => ServerName::Dns(d.as_str().to_owned()),
        },
    };
    Ok((builder.build()?, name))
}

/// Builds a udp, tcp, dot or doh server.
pub(crate) fn remote(
    info: ServerInfo,
    settings: &Settings,
    ctx: &ServerContext,
) -> Result<Arc<dyn Upstream>, BuildError> {
    let primary = transport_server(info.clone(), settings, ctx, false)?;
    let node = ctx
        .node_dialer
        .as_ref()
        .map(|dialer| {
            let mut node_ctx = ctx.clone();
            node_ctx.build.dialer = dialer.clone();
            transport_server(info.clone(), settings, &node_ctx, true)
        })
        .transpose()?;
    if node.is_none() && !ctx.build.dialer.routes_by_policy() {
        return Ok(primary);
    }
    Ok(Arc::new(RemoteServer {
        primary,
        node,
        info,
        settings: settings.clone(),
        ctx: ctx.clone(),
    }))
}

// A bootstrap query gets its own scope. Pooled connections retain the outbound
// selected when they opened and report it to each exchange that uses them.
tokio::task_local! {
    static EGRESS: std::cell::RefCell<Option<String>>;
}

/// Records the selected transport outbound for the current remote DNS exchange.
pub fn observe_egress(outbound: &str) {
    let _ = EGRESS.try_with(|slot| slot.replace(Some(outbound.to_owned())));
}
fn observed_egress() -> Option<String> {
    EGRESS.try_with(|slot| slot.borrow().clone()).ok().flatten()
}

struct RemoteServer {
    node: Option<Arc<dyn Upstream>>,
    primary: Arc<dyn Upstream>,
    info: ServerInfo,
    settings: Settings,
    ctx: ServerContext,
}
impl Upstream for RemoteServer {
    fn routes_by_policy(&self) -> bool {
        self.ctx.build.dialer.routes_by_policy()
    }
    fn info(&self) -> &ServerInfo {
        &self.info
    }
    fn reset(&self) {
        self.primary.reset();
        if let Some(node) = &self.node {
            node.reset();
        }
    }
    fn exchange<'a>(
        &'a self,
        question: &'a crate::Question,
    ) -> rivulet_core::component::BoxFuture<'a, crate::Exchange> {
        if question.node_lookup
            && let Some(node) = &self.node
        {
            return node.exchange(question);
        }
        if !self.routes_by_policy() {
            return self.primary.exchange(question);
        }
        Box::pin(async move {
            let first = EGRESS
                .scope(Default::default(), async {
                    let mut exchange = self.primary.exchange(question).await;
                    if let Some(egress) = observed_egress() {
                        exchange.path = Some(Arc::new(crate::AnswerPath {
                            egress,
                            address: self.info.address.clone(),
                            encrypted: self.info.encrypted(),
                        }));
                    }
                    exchange
                })
                .await;
            let Err(error) = &first.result else {
                return first;
            };
            if error.policy_denied() {
                return first;
            }
            let cause = match error.kind {
                FlowErrorKind::Certificate => "dns.tls",
                FlowErrorKind::Timeout => "dns.timeout",
                FlowErrorKind::Protocol => "dns.protocol",
                FlowErrorKind::Cancelled => return first,
                _ => "dns.exchange",
            };
            let Some(dialer) = self.ctx.build.dialer.direct_retry(cause) else {
                return first;
            };
            let mut ctx = self.ctx.clone();
            ctx.build.dialer = dialer;
            match transport_server(self.info.clone(), &self.settings, &ctx, false) {
                Ok(server) => {
                    let mut answer = server.exchange(question).await;
                    answer.path = Some(Arc::new(crate::AnswerPath {
                        egress: "direct".into(),
                        address: self.info.address.clone(),
                        encrypted: self.info.encrypted(),
                    }));
                    answer
                }
                Err(error) => {
                    crate::Exchange::single(Err(FlowError::new(FlowErrorKind::Protocol, error)))
                }
            }
        })
    }
}

fn transport_server(
    info: ServerInfo,
    settings: &Settings,
    ctx: &ServerContext,
    node_lookup: bool,
) -> Result<Arc<dyn Upstream>, BuildError> {
    let remote = settings.remote().expect("remote server type");
    let endpoints = Endpoints::new(
        &remote.host,
        remote.port,
        remote.bootstrap.as_ref(),
        node_lookup,
        ctx,
    )?;
    let dialer = ctx.build.dialer.clone();
    let caps = *dialer.capabilities();
    let mut transport = Transport {
        tag: ctx.tag.clone(),
        dialer,
        endpoints,
        tls: None,
        alpn: None,
        pool: ctx.build.pool.clone(),
    };
    let common = Common {
        info,
        timeout: settings.timeout,
        subnet: settings.client_subnet,
    };
    Ok(match &settings.kind {
        Kind::Udp(_) => {
            if caps.udp == UdpSupport::None && !ctx.detour_is_group {
                return Err("the detour cannot carry UDP; use a tcp, dot or doh server".into());
            }
            Arc::new(udp::UdpUpstream::new(common, transport))
        }
        Kind::Tcp(_) => Arc::new(stream::StreamUpstream::new(common, transport, ctx)),
        Kind::Dot(_, tls) => {
            transport.tls = Some(tls_config(tls, &remote.host, &[b"dot"])?);
            Arc::new(stream::StreamUpstream::new(common, transport, ctx))
        }
        Kind::Doh(_, tls, path) => {
            transport.tls = Some(tls_config(tls, &remote.host, &[b"h2"])?);
            transport.alpn = Some(b"h2");
            let authority = match (tls.server_name.as_deref(), &remote.host) {
                (Some(name), _) => name.to_owned(),
                (None, host) => host.to_string(),
            };
            Arc::new(doh::DohUpstream::new(
                common, transport, authority, path, ctx,
            )?)
        }
        Kind::System | Kind::Group(_) | Kind::FakeIp(_) | Kind::Tailscale(_) => {
            unreachable!("not a remote server")
        }
    })
}

/// Builds a DNS-over-plain-HTTP client (a Tailscale exit node's peerAPI)
/// for the server `settings` name (a `tcp` server's fields), posting to
/// `path`.
pub(crate) fn plain_doh(
    info: ServerInfo,
    settings: &Settings,
    path: &str,
    ctx: &ServerContext,
) -> Result<Arc<dyn Upstream>, BuildError> {
    let remote = settings.remote().expect("remote server type");
    let endpoints = Endpoints::new(
        &remote.host,
        remote.port,
        remote.bootstrap.as_ref(),
        false,
        ctx,
    )?;
    let host = match &remote.host {
        Host::Ip(std::net::IpAddr::V6(ip)) => format!("[{ip}]:{}", remote.port),
        host => format!("{host}:{}", remote.port),
    };
    let transport = Transport {
        tag: ctx.tag.clone(),
        dialer: ctx.build.dialer.clone(),
        endpoints,
        tls: None,
        alpn: None,
        pool: ctx.build.pool.clone(),
    };
    let common = Common {
        info,
        timeout: settings.timeout,
        subnet: settings.client_subnet,
    };
    Ok(Arc::new(doh::PlainDohUpstream::new(
        common,
        transport,
        host,
        path.to_owned(),
    )))
}

/// Builds the system server.
pub(crate) fn system(
    info: ServerInfo,
    settings: &Settings,
    ctx: &ServerContext,
    source: Arc<dyn SystemSource>,
) -> Result<Arc<dyn Upstream>, BuildError> {
    Ok(Arc::new(SystemUpstream::new(
        Common {
            info,
            timeout: settings.timeout,
            subnet: settings.client_subnet,
        },
        source,
        ctx,
    )))
}

/// Fields every client needs.
pub(crate) struct Common {
    pub info: ServerInfo,
    pub timeout: Duration,
    pub subnet: Option<IpNet>,
}
impl Common {
    /// Bounds a whole exchange by the server timeout.
    pub(crate) async fn bounded(
        &self,
        f: impl Future<Output = Result<hickory_proto::op::Message, FlowError>>,
    ) -> Exchange {
        Exchange::single(
            timeout(self.timeout, f)
                .await
                .unwrap_or_else(|_| Err(timed_out())),
        )
    }
}
