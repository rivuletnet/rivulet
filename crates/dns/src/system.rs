//! DNS on the current network. Query available server addresses over UDP
//! under the configured egress policy, or ask the platform for records on
//! the physical interface. Neither path calls an unscoped address resolver.
use crate::{
    client::{Common, UNANSWERED, udp_exchange},
    message::Question,
    upstream::{Exchange, ServerContext, ServerInfo, Upstream},
};
use futures_util::{StreamExt, stream::FuturesUnordered};
use hickory_proto::{
    op::{Message, ResponseCode},
    rr::Name,
};
use rivulet_core::{
    addr::{DomainName, Target},
    buf::BufPool,
    cancel::CancellationToken,
    component::{BoxFuture, Dialer, ResolveStrategy, Resolver},
    error::{FlowError, FlowErrorKind},
};
use rivulet_transport::{DialOptions, EgressPolicy, SystemDialer};
use std::{
    io,
    net::{IpAddr, SocketAddr, SocketAddrV6},
    path::PathBuf,
    sync::{Arc, RwLock},
};
use tokio::time::{Instant, sleep_until};

/// A name server the OS reaches over one interface.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinkServer {
    /// Its address.
    pub address: SocketAddr,
    /// The interface to query it over; `None` for one that is not tied to any.
    pub interface: Option<String>,
}

/// The name servers the OS keeps for the names under one suffix, such as those a VPN
/// brings for a company's internal names.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DomainServers {
    suffix: Name,
    servers: Vec<LinkServer>,
}

impl DomainServers {
    /// `None` when there is nothing to split: the root, a name that is not valid, or no
    /// servers.
    pub fn new(suffix: &str, servers: Vec<LinkServer>) -> Option<Self> {
        let mut suffix = Name::from_ascii(suffix).ok()?.to_lowercase();
        suffix.set_fqdn(true);
        (!suffix.is_root() && !servers.is_empty()).then_some(Self { suffix, servers })
    }
}

/// Where the system server learns the name server addresses.
pub trait SystemSource: Send + Sync + 'static {
    /// Reads the current name servers, in the order the OS would try them.
    fn nameservers(&self) -> io::Result<Vec<SocketAddr>>;
    /// The suffixes with name servers of their own. Names under one are never sent to
    /// [`SystemSource::nameservers`].
    fn domain_servers(&self) -> Vec<DomainServers> {
        Vec::new()
    }
    /// Optional lookup on the current physical network when no addresses are supplied.
    fn lookup<'a>(
        &'a self,
        _question: &'a Question,
    ) -> Option<BoxFuture<'a, Result<crate::PlatformAnswer, FlowError>>> {
        None
    }
    /// Why neither address-based nor platform resolution can be used.
    fn unavailable(&self) -> Option<crate::ResolverUnavailable> {
        match self.nameservers() {
            Ok(servers) if !servers.is_empty() => None,
            Err(e) if e.kind() == io::ErrorKind::Unsupported => {
                Some(crate::ResolverUnavailable::Unsupported)
            }
            _ => Some(crate::ResolverUnavailable::NoPhysicalPath),
        }
    }
    /// Something that changes whenever the configuration may have changed
    /// (for files: their size, modification time and inode), cheap enough
    /// to check before every query. `None` when unknown: the servers are
    /// then only reread on a network change.
    fn version(&self) -> Option<u64> {
        None
    }
}

/// Hash of the metadata of `paths` that changes when a file is rewritten
/// or replaced (a missing file counts too).
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn file_version(paths: &[&std::path::Path]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for path in paths {
        match std::fs::metadata(path) {
            Ok(m) => {
                m.len().hash(&mut hasher);
                m.modified().ok().hash(&mut hasher);
                #[cfg(unix)]
                std::os::unix::fs::MetadataExt::ino(&m).hash(&mut hasher);
            }
            Err(e) => e.kind().hash(&mut hasher),
        }
    }
    hasher.finish()
}

/// Reads `/etc/resolv.conf`, on Linux and macOS, or the interfaces'
/// settings on Windows.
///
/// On macOS `configd` keeps that file in sync with the primary resolver of
/// the dynamic store (`State:/Network/Global/DNS`). On Linux, when it lists
/// only the systemd-resolved stub (`127.0.0.53`), the upstream servers are
/// read from `/run/systemd/resolve/resolv.conf` instead.
#[derive(Clone, Debug)]
pub struct OsSource {
    /// Primary configuration file.
    pub path: PathBuf,
    /// systemd-resolved's list of upstream servers.
    pub resolved_path: PathBuf,
}
impl Default for OsSource {
    fn default() -> Self {
        Self {
            path: "/etc/resolv.conf".into(),
            resolved_path: "/run/systemd/resolve/resolv.conf".into(),
        }
    }
}
impl SystemSource for OsSource {
    fn nameservers(&self) -> io::Result<Vec<SocketAddr>> {
        #[cfg(windows)]
        return rivulet_windows::dns::servers();
        #[cfg(not(windows))]
        self.read_files()
    }
    fn version(&self) -> Option<u64> {
        #[cfg(windows)]
        return rivulet_windows::dns::version();
        #[cfg(not(windows))]
        Some(file_version(&[&self.path, &self.resolved_path]))
    }
}

#[cfg_attr(windows, allow(dead_code))]
impl OsSource {
    fn read_files(&self) -> io::Result<Vec<SocketAddr>> {
        if !cfg!(any(target_os = "linux", target_os = "macos")) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let servers = parse_resolv_conf(&std::fs::read_to_string(&self.path)?);
        let stub = SocketAddr::from(([127, 0, 0, 53], 53));
        if !servers.is_empty()
            && servers.iter().all(|s| *s == stub)
            && let Ok(text) = std::fs::read_to_string(&self.resolved_path)
        {
            let upstream = parse_resolv_conf(&text);
            if !upstream.is_empty() {
                return Ok(upstream);
            }
        }
        Ok(servers)
    }
}

/// Extracts `nameserver` entries from resolv.conf text, on port 53.
///
/// IPv6 link-local addresses keep a numeric zone (`fe80::1%4`); a named zone
/// (`fe80::1%en0`) is skipped, as resolving it needs the interface table.
pub fn parse_resolv_conf(text: &str) -> Vec<SocketAddr> {
    text.lines()
        .filter_map(|line| {
            let line = line.split(['#', ';']).next()?;
            let mut words = line.split_whitespace();
            if words.next()? != "nameserver" {
                return None;
            }
            let value = words.next()?;
            match value.split_once('%') {
                None => value
                    .parse::<IpAddr>()
                    .ok()
                    .map(|ip| SocketAddr::new(ip, 53)),
                Some((ip, zone)) => {
                    let ip = ip.parse().ok()?;
                    let scope = zone.parse().ok()?;
                    Some(SocketAddrV6::new(ip, 53, 0, scope).into())
                }
            }
        })
        .collect()
}

// The system server dials numeric addresses only.
struct NoResolver;
impl Resolver for NoResolver {
    fn resolve<'a>(
        &'a self,
        _: &'a DomainName,
        _: ResolveStrategy,
    ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
        Box::pin(async { Err(FlowError::new(FlowErrorKind::Dns, "no resolver")) })
    }
}

pub(crate) struct SystemUpstream {
    common: Common,
    source: Arc<dyn SystemSource>,
    servers: RwLock<Arc<Servers>>,
    // Bound to the egress interface; loopback servers use the unbound dialer.
    bound: SystemDialer,
    loopback: SystemDialer,
    egress: EgressPolicy,
    pool: BufPool,
    cancel: CancellationToken,
    blocked: Option<crate::upstream::AddressGuard>,
    answers: Option<crate::upstream::AnswerObserver>,
}

#[derive(Default)]
struct Servers {
    addresses: Vec<SocketAddr>,
    domains: Vec<DomainServers>,
    /// [`SystemSource::version`] when the servers were last read.
    version: Option<u64>,
}

impl Servers {
    /// The servers of the longest suffix `name` is under.
    fn domain(&self, name: &Name) -> Option<&DomainServers> {
        self.domains
            .iter()
            .filter(|d| d.suffix.zone_of(name))
            .max_by_key(|d| d.suffix.num_labels())
    }
}

fn dialer(egress: EgressPolicy, pool: BufPool, cancel: CancellationToken) -> SystemDialer {
    let options = DialOptions {
        egress,
        ..Default::default()
    };
    SystemDialer::new(Arc::new(NoResolver), pool, cancel, options)
}

impl SystemUpstream {
    pub(crate) fn new(common: Common, source: Arc<dyn SystemSource>, ctx: &ServerContext) -> Self {
        let (pool, cancel) = (&ctx.build.pool, &ctx.build.cancel);
        let upstream = Self {
            common,
            source,
            servers: RwLock::default(),
            bound: dialer(ctx.egress.clone(), pool.clone(), cancel.clone()),
            // Inside a platform's VPN service every socket is protected.
            loopback: dialer(
                EgressPolicy {
                    protect: ctx.egress.protect.clone(),
                    ..EgressPolicy::default()
                },
                pool.clone(),
                cancel.clone(),
            ),
            egress: ctx.egress.clone(),
            pool: pool.clone(),
            cancel: cancel.clone(),
            blocked: ctx.platform_dns_guard.clone(),
            answers: ctx.network_answers.clone(),
        };
        upstream.reload();
        upstream
    }
    /// Rereads the OS configuration; a failure leaves no servers until the next reload.
    fn reload(&self) -> Arc<Servers> {
        let version = self.source.version();
        let servers = Arc::new(Servers {
            addresses: self.source.nameservers().unwrap_or_default(),
            domains: self.source.domain_servers(),
            version,
        });
        *self.servers.write().unwrap() = servers.clone();
        servers
    }
    async fn send(&self, question: &Question) -> Result<Message, FlowError> {
        // The system's servers changed (a new network, a DHCP renewal): the
        // old ones may not answer any more.
        let version = self.source.version();
        let mut servers = self.servers.read().unwrap().clone();
        if servers.addresses.is_empty() || version.is_some() && version != servers.version {
            servers = self.reload();
        }
        if let Some(domain) = servers.domain(question.name()) {
            let links = domain.servers.iter().map(|server| {
                let dialer = server
                    .interface
                    .as_ref()
                    .filter(|_| !server.address.ip().is_loopback())
                    .map(|interface| {
                        dialer(
                            EgressPolicy {
                                interface: Some(interface.clone()),
                                ..self.egress.clone()
                            },
                            self.pool.clone(),
                            self.cancel.clone(),
                        )
                    });
                (server.address, dialer)
            });
            return self.ask(question, links.collect()).await;
        }
        if servers.addresses.is_empty() {
            if let Some(query) = self.source.lookup(question) {
                return crate::platform::response(question, query.await?, |ip| {
                    self.blocked.as_ref().is_some_and(|guard| guard(ip))
                });
            }
            return Err(self
                .source
                .unavailable()
                .unwrap_or(crate::ResolverUnavailable::NoPhysicalPath)
                .error());
        }
        let servers = servers.addresses.iter().map(|addr| (*addr, None));
        self.ask(question, servers.collect()).await
    }
    /// Asks the servers in order, each over its dialer or the usual one, and takes the first
    /// usable answer. One that says nothing for a while, or has no answer, brings in the next.
    async fn ask(
        &self,
        question: &Question,
        servers: Vec<(SocketAddr, Option<SystemDialer>)>,
    ) -> Result<Message, FlowError> {
        let n = u32::try_from(servers.len()).unwrap_or(u32::MAX);
        let patience = UNANSWERED.min(self.common.timeout / n);
        let mut servers = servers.into_iter();
        let mut asked = FuturesUnordered::new();
        let mut next = Instant::now();
        // What there is to say when no server has a usable answer.
        let mut last: Result<Message, FlowError> = Err(crate::client::timed_out());
        loop {
            tokio::select! {
                biased;
                Some(answer) = asked.next() => {
                    let answer: Result<Message, FlowError> = answer;
                    if let Ok(m) = &answer
                        && matches!(m.metadata.response_code, ResponseCode::NoError | ResponseCode::NXDomain)
                    {
                        if let Some(observe) = &self.answers
                            && let Some(name) = question.domain()
                        {
                            observe(&name, &crate::message::addresses(m));
                        }
                        return answer;
                    }
                    last = answer;
                    next = Instant::now();
                }
                () = sleep_until(next), if servers.len() > 0 => {
                    // The ones asked before it may still answer.
                    if let Some((addr, link)) = servers.next() {
                        asked.push(self.ask_one(question, addr, link));
                    }
                    next = Instant::now() + patience;
                }
                else => return last,
            }
        }
    }
    async fn ask_one(
        &self,
        question: &Question,
        addr: SocketAddr,
        link: Option<SystemDialer>,
    ) -> Result<Message, FlowError> {
        // Loopback servers go over loopback; binding the default interface
        // would make them unreachable.
        let dialer: &dyn Dialer = match &link {
            Some(link) => link,
            None if addr.ip().is_loopback() => &self.loopback,
            None => &self.bound,
        };
        udp_exchange(
            dialer,
            &self.common.info.tag,
            &Target::Socket(addr),
            question,
            self.common.subnet,
            self.common.timeout,
            &self.pool,
        )
        .await
    }
}
impl Upstream for SystemUpstream {
    fn info(&self) -> &ServerInfo {
        &self.common.info
    }
    fn exchange<'a>(&'a self, question: &'a Question) -> BoxFuture<'a, Exchange> {
        Box::pin(self.common.bounded(self.send(question)))
    }
    fn reset(&self) {
        self.reload();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nameservers() {
        let text = "# generated\nsearch lan\nnameserver 192.168.1.1\nnameserver  fd00::1 # v6\n\
                    nameserver fe80::1%4\nnameserver fe80::2%en0\nnameserver bogus\n; nameserver 9.9.9.9\noptions edns0\n";
        let servers = parse_resolv_conf(text);
        assert_eq!(
            servers,
            vec![
                "192.168.1.1:53".parse().unwrap(),
                "[fd00::1]:53".parse().unwrap(),
                SocketAddrV6::new("fe80::1".parse().unwrap(), 53, 0, 4).into(),
            ]
        );
    }

    #[test]
    fn follows_the_systemd_resolved_stub() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("resolv.conf");
        let resolved_path = dir.path().join("resolved.conf");
        std::fs::write(&path, "nameserver 127.0.0.53\noptions edns0 trust-ad\n").unwrap();
        let source = OsSource {
            path: path.clone(),
            resolved_path: resolved_path.clone(),
        };
        if !cfg!(any(target_os = "linux", target_os = "macos")) {
            return;
        }
        // Without the upstream list, the stub itself is used.
        assert_eq!(
            source.nameservers().unwrap(),
            vec!["127.0.0.53:53".parse().unwrap()]
        );
        std::fs::write(&resolved_path, "nameserver 10.0.0.1\n").unwrap();
        assert_eq!(
            source.nameservers().unwrap(),
            vec!["10.0.0.1:53".parse().unwrap()]
        );
        let before = source.version();
        std::fs::write(&path, "nameserver 10.0.0.2\n").unwrap();
        assert_eq!(
            source.nameservers().unwrap(),
            vec!["10.0.0.2:53".parse().unwrap()]
        );
        // Rewriting the file in place (the size changed) is a new version.
        assert_ne!(source.version(), before);
        assert_eq!(source.version(), source.version());
    }
}
