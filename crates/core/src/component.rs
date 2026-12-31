//! Object-safe contracts used by protocol crates and the engine registry.
use crate::{
    addr::{DomainName, Target},
    buf::BufPool,
    cancel::CancellationToken,
    datagram::DatagramSession,
    error::FlowError,
    flow::FlowContext,
    offer::{DatagramOffer, StreamOffer},
    stream::Duplex,
    tag::Tag,
};
use futures_core::Stream;
use serde::{Deserialize, Serialize};
use std::{
    any::Any,
    error::Error,
    fmt,
    future::Future,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};

/// A sendable future borrowing its operation's inputs.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
/// How a component transports UDP.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UdpSupport {
    /// No datagram support.
    None,
    /// Native datagram transport.
    Native,
    /// Datagram framing on an ordered byte stream.
    OverStream,
}
/// Capabilities of a configured instance.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Capabilities {
    /// Can establish byte streams.
    pub tcp: bool,
    /// Available datagram transport.
    pub udp: UdpSupport,
    /// Shares a transport session across flows.
    pub multiplexed: bool,
    /// Needs elevated privileges.
    pub requires_privilege: bool,
}
/// Establishes flows, possibly over another dialer.
pub trait Dialer: Send + Sync + 'static {
    /// Returns capabilities after settings were applied.
    fn capabilities(&self) -> &Capabilities;
    /// Connects to a destination on behalf of this flow.
    fn connect<'a>(
        &'a self,
        ctx: &'a FlowContext,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>>;
    /// Opens a session with per-message destinations.
    fn open_datagrams<'a>(
        &'a self,
        ctx: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>>;
    /// Whether this dialer selects an outbound using the active routing policy.
    fn routes_by_policy(&self) -> bool {
        false
    }
    /// Supplies the direct transport for a single retry of an inferred request.
    /// Explicit chains and already retried requests have no fallback.
    fn direct_retry(&self, _reason: &str) -> Option<Arc<dyn Dialer>> {
        None
    }
    /// The network changed (another default interface or address) or the
    /// system woke from sleep: connections kept for reuse may be dead
    /// without either end knowing. A dialer that pools or reuses them
    /// stops handing them out, so every later [`Dialer::connect`] uses a new
    /// connection; transfers already running on the old ones go on until
    /// they end or fail. The engine calls it on every outbound and
    /// endpoint; the default does nothing.
    fn network_changed(&self) {}
    /// Why nothing answered a connection to `target`, when this dialer
    /// knows: a Tailscale endpoint names the peer its control server says is
    /// offline. The engine asks after the connection timed out, which gives
    /// up the call that could have told; the default knows nothing.
    fn unanswered(&self, _target: &Target) -> Option<crate::reason::Reason> {
        None
    }
    /// Whether [`Dialer::open_datagrams`] for an ICMP flow
    /// ([`Network::Icmp`](crate::flow::Network::Icmp)) really sends echo
    /// requests and returns the replies: the system's network does, a
    /// Tailscale endpoint does. Proxy protocols cannot carry ICMP; the engine
    /// answers such flows with ICMP unreachable instead of calling them. The
    /// default is `false`.
    fn carries_icmp(&self) -> bool {
        false
    }
    /// Whether [`Dialer::open_datagrams`] for a flow of another IP protocol
    /// ([`Network::Ip`](crate::flow::Network::Ip)) sends its packets as
    /// they are (the system's network, with raw sockets); the default is
    /// `false`, and the engine drops such flows.
    fn carries_ip(&self) -> bool {
        false
    }
}
/// Receives admitted flows for routing.
///
/// Flows arrive as offers the client is still waiting on; the sink answers each
/// one by accepting or rejecting it, and dropping one counts as rejection (see
/// [`offer`](crate::offer)).
pub trait FlowSink: Send + Sync + 'static {
    /// Reports a permanently failed local socket and the role being recovered.
    fn socket_failed(&self, _role: &'static str) {}

    /// Takes ownership of a pending stream and its ingress facts.
    fn accept_stream(&self, ctx: FlowContext, offer: Box<dyn StreamOffer>);
    /// Takes ownership of a pending datagram session and its ingress facts.
    fn accept_datagrams(&self, ctx: FlowContext, offer: Box<dyn DatagramOffer>);
}
/// Address families and ordering requested from the resolver.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResolveStrategy {
    /// Return IPv4 addresses first.
    PreferIpv4,
    /// Return IPv6 addresses first.
    PreferIpv6,
    /// Return only IPv4 addresses.
    Ipv4Only,
    /// Return only IPv6 addresses.
    Ipv6Only,
}
/// Address batches of one resolution in arrival order; see [`Resolver::resolve_batches`].
pub type ResolveBatches<'a> =
    Pin<Box<dyn Stream<Item = Result<Vec<IpAddr>, FlowError>> + Send + 'a>>;
/// Resolves normalized host names under the active DNS policy.
pub trait Resolver: Send + Sync + 'static {
    /// Returns addresses in strategy order.
    fn resolve<'a>(
        &'a self,
        name: &'a DomainName,
        strategy: ResolveStrategy,
    ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>>;
    /// Delivers addresses in batches as they become available, so a caller can
    /// start connecting with whichever address family answers first (Happy
    /// Eyeballs, RFC 8305).
    ///
    /// Each item is the outcome of one independent lookup, typically one per
    /// address family; a failed item does not end the stream, and the stream
    /// ends once every lookup has finished. Items contain only families the
    /// strategy permits. The resolution failed only if no item carried an
    /// address. The default delivers the result of [`Resolver::resolve`] as a
    /// single item.
    fn resolve_batches<'a>(
        &'a self,
        name: &'a DomainName,
        strategy: ResolveStrategy,
    ) -> ResolveBatches<'a> {
        Box::pin(Once(Some(self.resolve(name, strategy))))
    }
    /// [`Resolver::resolve`], telling `trace` about each lookup that
    /// answered. The default tells it nothing.
    fn resolve_traced<'a>(
        &'a self,
        name: &'a DomainName,
        strategy: ResolveStrategy,
        trace: Option<crate::flow::LookupTrace>,
    ) -> BoxFuture<'a, Result<Vec<IpAddr>, FlowError>> {
        let _ = trace;
        self.resolve(name, strategy)
    }
    /// [`Resolver::resolve_batches`], telling `trace` about each lookup
    /// that answered. The default tells it nothing.
    fn resolve_batches_traced<'a>(
        &'a self,
        name: &'a DomainName,
        strategy: ResolveStrategy,
        trace: Option<crate::flow::LookupTrace>,
    ) -> ResolveBatches<'a> {
        let _ = trace;
        self.resolve_batches(name, strategy)
    }
}
// A one-item stream over a future, so the default needs no stream utilities.
struct Once<F>(Option<F>);
impl<F: Future + Unpin> Stream for Once<F> {
    type Item = F::Output;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<F::Output>> {
        let Some(future) = &mut self.0 else {
            return Poll::Ready(None);
        };
        let output = std::task::ready!(Pin::new(future).poll(cx));
        self.0 = None;
        Poll::Ready(Some(output))
    }
}
/// Configuration namespace for component identities.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComponentKind {
    /// Admits flows.
    Inbound,
    /// Establishes flows.
    Outbound,
    /// Admits and establishes flows; shares routing names with outbounds.
    Endpoint,
    /// Resolves DNS requests.
    DnsServer,
    /// A rule set declared under `route.rule_sets`. Rule sets are not built
    /// as components; the kind lets factories report, through
    /// [`SettingsFactory::references`], the rule sets their settings use, so
    /// configuration validation can check that they exist.
    RuleSet,
}
/// A reference reported by a factory, with the field that introduced it.
#[derive(Clone, Debug)]
pub struct ComponentRef {
    /// Referenced component category.
    pub kind: ComponentKind,
    /// Referenced name.
    pub tag: Tag,
    /// Settings-relative JSON Pointer, including the leading slash for fields.
    pub path: String,
}
/// A file a component's settings use, reported by [`SettingsFactory::files`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileRef {
    /// The path as configured. A relative path is reported unchanged; the
    /// engine resolves it against the configuration's base directory, as
    /// [`BuildContext::resolve_path`] does.
    pub file: PathBuf,
    /// Settings-relative JSON Pointer of the field that names the file.
    pub path: String,
}
/// A component of the same kind and type in the configuration being built, the
/// one being built among them (see [`BuildContext::with_siblings`]).
#[derive(Clone, Debug)]
pub struct Sibling {
    /// Its tag.
    pub tag: Tag,
    /// Its tag in the configuration being replaced: another one after a rename.
    pub previous: Tag,
    /// Its settings as configured.
    pub settings: serde_json::Value,
}
/// Opaque settings owned and downcast by the validating factory.
pub type ValidatedSettings = Box<dyn Any + Send + Sync>;
/// A protocol validation error.
#[derive(Clone, Debug)]
pub struct SettingsError {
    /// Settings-relative JSON Pointer.
    pub path: String,
    /// Diagnostic safe to display to the operator.
    pub message: String,
}
/// Failure preparing a component, retaining the underlying source.
pub type BuildError = Box<dyn Error + Send + Sync>;
/// A resource an inbound instance lets its replacement reuse, such as a
/// listening socket or a TUN device, type-erased so each protocol downcasts
/// its own type (for example with [`Arc::downcast`]).
///
/// It is shared, not moved; see [`Inbound::handoff`] for the timing contract.
pub type Handoff = Arc<dyn Any + Send + Sync>;
/// Listening sockets inherited from another process, offered as a [`Handoff`]
/// to the first instance of an inbound after an upgrade (the old process
/// passed them on).
///
/// A protocol that takes over its predecessor's sockets also takes these:
/// it takes the socket whose address matches its own, and binds a new one
/// otherwise. Each socket can be taken once.
#[derive(Debug, Default)]
pub struct InheritedSockets {
    /// A TCP listening socket and the address it was configured with.
    pub tcp: std::sync::Mutex<Option<(SocketAddr, std::net::TcpListener)>>,
    /// A UDP socket and the address it was configured with.
    pub udp: std::sync::Mutex<Option<(SocketAddr, std::net::UdpSocket)>>,
}
impl InheritedSockets {
    /// Takes the TCP socket if it serves `addr`: the address it was
    /// configured with, or the one it is bound to.
    pub fn take_tcp(&self, addr: SocketAddr) -> Option<std::net::TcpListener> {
        let mut slot = self
            .tcp
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fits = slot.as_ref().is_some_and(|(configured, socket)| {
            *configured == addr || socket.local_addr().is_ok_and(|local| local == addr)
        });
        fits.then(|| slot.take().map(|(_, socket)| socket))
            .flatten()
    }
    /// Takes the UDP socket if it serves `addr`, as for
    /// [`InheritedSockets::take_tcp`].
    pub fn take_udp(&self, addr: SocketAddr) -> Option<std::net::UdpSocket> {
        let mut slot = self
            .udp
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fits = slot.as_ref().is_some_and(|(configured, socket)| {
            *configured == addr || socket.local_addr().is_ok_and(|local| local == addr)
        });
        fits.then(|| slot.take().map(|(_, socket)| socket))
            .flatten()
    }
}
/// A UDP socket from [`DirectUdp::bind`].
pub struct DirectSocket {
    /// A non-blocking socket bound to the wildcard address of its family,
    /// on the port asked for (an ephemeral one for 0).
    pub socket: std::net::UdpSocket,
    /// Keeps whatever the socket was registered with (such as loop
    /// detection, or the watch on the system's network that
    /// [`DirectUdp::generation`] follows) for as long as it lives; drop it
    /// with the socket.
    pub guard: Option<Box<dyn Any + Send + Sync>>,
}
impl fmt::Debug for DirectSocket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DirectSocket")
            .field("socket", &self.socket)
            .finish_non_exhaustive()
    }
}
/// A live observation of an endpoint transport path. Dropping it closes the record.
pub type PeerObservation = Box<dyn Send + Sync>;
/// Reports a peer path without taking ownership of the socket.
pub type ObservePeer = Arc<dyn Fn(&Target, &'static str) -> Option<PeerObservation> + Send + Sync>;

/// Opens UDP sockets that leave through the system's network directly,
/// never through a component's detour: under the engine's socket policy
/// (bound to the real default interface while a TUN inbound routes
/// traffic, and registered so the TUN inbound recognises them coming back).
/// For traffic a proxy cannot carry, such as Tailscale's direct paths.
pub trait DirectUdp: Send + Sync + 'static {
    /// Records the lifetime of a peer path or a STUN transaction.
    fn observe_peer(&self, _target: &Target, _purpose: &'static str) -> Option<PeerObservation> {
        None
    }
    /// Reports a permanently failed local socket and the role being recovered.
    fn socket_failed(&self, _role: &'static str) {}

    /// A socket of the IPv6 family when `ipv6` is set, else IPv4, bound to
    /// `port` (0 for an ephemeral one); `None` when the system has no such
    /// family.
    fn bind(&self, ipv6: bool, port: u16) -> std::io::Result<Option<DirectSocket>>;
    /// Binds a dedicated ephemeral socket for traffic to a known peer.
    /// Policies can use the peer to skip physical interface binding on loopback.
    fn bind_for_peer(&self, peer: SocketAddr) -> std::io::Result<Option<DirectSocket>> {
        self.bind(peer.is_ipv6(), 0)
    }
    /// Reports that a transport using this socket provider gave up batched
    /// I/O.
    fn batch_disabled(&self, _fallback: BatchFallback) {}
    /// Changes whenever a socket bound now would leave differently from one
    /// bound before: a TUN inbound started and sockets must now be bound to
    /// the real interface, or the system's network changed (another default
    /// route or interface). Long-lived sockets bind again and rediscover
    /// what they knew about the network. Followed while a socket from
    /// [`DirectUdp::bind`] lives. The default never changes.
    fn generation(&self) -> u64 {
        0
    }
    /// The addresses of the interfaces such sockets can use (up, not
    /// loopback, not link-local), for telling peers on the same network
    /// where to reach this machine. The default lists none.
    fn local_addresses(&self) -> Vec<IpAddr> {
        Vec::new()
    }
    /// The IPv4 gateway of the default route such sockets leave through,
    /// when known: the home router a protocol may ask for a port mapping
    /// (NAT-PMP, PCP, UPnP). The default knows none.
    fn gateway(&self) -> Option<std::net::Ipv4Addr> {
        None
    }
    /// Makes `socket`, which a component opened itself, leave through the
    /// system's network rather than the embedding platform's VPN interface:
    /// for example the relay a SOCKS inbound answers its local clients'
    /// UDP on, whose replies would otherwise be routed into the VPN. Inside
    /// an Android app the VPN service protects it; elsewhere nothing is
    /// done (the default). Called before the socket sends anything.
    fn protect(&self, socket: crate::fd::BorrowedFd<'_>) -> std::io::Result<()> {
        let _ = socket;
        Ok(())
    }
}
/// Dependencies injected into each protocol at construction.
#[derive(Clone)]
#[non_exhaustive]
pub struct BuildContext {
    /// Selected lower-layer dialer.
    pub dialer: Arc<dyn Dialer>,
    /// Resolver for the component's own node or peer address.
    pub node_resolver: Arc<dyn Resolver>,
    /// The lower dialer was selected by a configured detour.
    pub detoured: bool,
    /// Application destinations that this dialer must convert to IP addresses.
    /// Do not use for the node itself, service discovery or control traffic.
    pub destination_resolver: Arc<dyn Resolver>,
    /// Snapshot's resolver.
    pub resolver: Arc<dyn Resolver>,
    /// Shared buffer allocator.
    pub pool: BufPool,
    /// Component lifetime signal.
    pub cancel: CancellationToken,
    /// Resource handed off by the instance being replaced, if any. The engine
    /// passes the resource of the instance with the same kind and tag,
    /// whatever its protocol type, so changing the type of an inbound on the
    /// same address keeps the socket; the new instance decides whether it
    /// fits, typically by downcasting it (see [`Inbound::handoff`]).
    pub inherited: Option<Handoff>,
    /// Configured tag of the component being built, when the builder knows
    /// it. Inbounds use it as [`FlowContext::inbound`]; the engine always
    /// sets it (see [`BuildContext::with_tag`]).
    pub tag: Option<Tag>,
    /// Address-family strategy in effect (`dns.strategy`, or
    /// [`ResolveStrategy::PreferIpv4`] when unset), for components that
    /// resolve host names themselves, such as a proxy node's domain. The
    /// engine sets it for every component and rebuilds the outbounds and
    /// endpoints when it changes (see [`BuildContext::with_strategy`]).
    pub strategy: ResolveStrategy,
    /// Directory that relative file paths in the component's settings are
    /// resolved against: the directory of the configuration file, the same
    /// base as local rule sets. `None` means the process working directory
    /// (see [`BuildContext::resolve_path`]).
    pub base_dir: Option<PathBuf>,
    /// Sockets that bypass the detour, when the builder offers them (the
    /// engine does; see [`BuildContext::with_direct_udp`]).
    pub direct_udp: Option<Arc<dyn DirectUdp>>,
    /// The engine's direct outbound (system sockets under its socket
    /// policy), whatever the component's detour, for connections that must
    /// not go through it, such as a Tailscale endpoint's local network
    /// (see [`BuildContext::with_direct_dialer`]).
    pub direct_dialer: Option<Arc<dyn Dialer>>,
    /// The process runs under a hard memory limit (an iOS network
    /// extension, `EngineOptions::memory_limit`): components keep what they
    /// buffer small, such as a protocol's receive windows (see
    /// [`BuildContext::with_compact`]).
    pub compact: bool,
    /// The endpoints of the same type, in the order of the configuration, for
    /// one that shares something with them, such as where it keeps its state.
    pub siblings: Vec<Sibling>,
}
impl BuildContext {
    /// Supplies the dependencies shared by all component kinds.
    pub fn new(
        dialer: Arc<dyn Dialer>,
        resolver: Arc<dyn Resolver>,
        pool: BufPool,
        cancel: CancellationToken,
    ) -> Self {
        Self {
            dialer,
            node_resolver: resolver.clone(),
            destination_resolver: resolver.clone(),
            detoured: false,
            resolver,
            pool,
            cancel,
            inherited: None,
            tag: None,
            strategy: ResolveStrategy::PreferIpv4,
            base_dir: None,
            direct_udp: None,
            direct_dialer: None,
            compact: false,
            siblings: Vec::new(),
        }
    }
    /// Asks components to keep their buffers small, under a memory limit.
    pub fn with_compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }
    /// Offers the engine's direct outbound.
    pub fn with_direct_dialer(mut self, dialer: Arc<dyn Dialer>) -> Self {
        self.direct_dialer = Some(dialer);
        self
    }
    /// Offers sockets that bypass the detour.
    pub fn with_direct_udp(mut self, direct: Arc<dyn DirectUdp>) -> Self {
        self.direct_udp = Some(direct);
        self
    }
    /// Sets the address-family strategy in effect; the default is
    /// [`ResolveStrategy::PreferIpv4`].
    pub fn with_strategy(mut self, strategy: ResolveStrategy) -> Self {
        self.strategy = strategy;
        self
    }
    /// Sets the directory relative paths in the settings are resolved against.
    pub fn with_base_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.base_dir = Some(dir.into());
        self
    }
    /// Resolves a path from the component's settings: a relative path is
    /// joined to [`BuildContext::base_dir`] when one is set, and left
    /// relative to the process working directory otherwise.
    pub fn resolve_path(&self, path: impl AsRef<Path>) -> PathBuf {
        let path = path.as_ref();
        match &self.base_dir {
            Some(base) if path.is_relative() => base.join(path),
            _ => path.to_path_buf(),
        }
    }
    /// Names the component being built with its configured tag.
    pub fn with_tag(mut self, tag: Tag) -> Self {
        self.tag = Some(tag);
        self
    }
    /// Tells an endpoint of the others of its type.
    pub fn with_siblings(mut self, siblings: Vec<Sibling>) -> Self {
        self.siblings = siblings;
        self
    }
    /// Offers the replaced instance's resource to the instance being built.
    pub fn with_inherited(mut self, resource: Handoff) -> Self {
        self.inherited = Some(resource);
        self
    }
}
impl fmt::Debug for BuildContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BuildContext").finish_non_exhaustive()
    }
}
/// A public setting value. Sensitive settings report presence only.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FactValue {
    /// A name, address, policy or other textual setting.
    Text(String),
    /// Nonnegative count, port, size or duration in the key's units.
    Number(u64),
    /// A switch.
    Flag(bool),
    /// Ordered addresses, prefixes, or names.
    List(Vec<String>),
}

/// Side-effect-free part of a factory; also used by DNS server validation.
pub trait SettingsFactory: Send + Sync + 'static {
    /// Name used in the configuration type field.
    fn type_name(&self) -> &'static str;
    /// Validates opaque protocol settings for both preview and construction.
    fn validate(
        &self,
        settings: &serde_json::Value,
    ) -> Result<ValidatedSettings, Vec<SettingsError>>;
    /// Describes configured transport features.
    fn capabilities(&self, settings: &ValidatedSettings) -> Capabilities;
    /// Public effective settings known to this factory. Field paths are relative
    /// to the component. Secrets must never be included.
    fn effective_fields(&self, _: &ValidatedSettings) -> Vec<(&'static str, FactValue)> {
        Vec::new()
    }
    /// Reports all dependencies with settings-relative locations.
    fn references(&self, settings: &ValidatedSettings) -> Vec<ComponentRef>;
    /// Host name of the remote server the component connects to, when it is
    /// not a numeric address, such as a proxy node's domain.
    ///
    /// The engine uses it for static checks: a name that is resolved locally
    /// goes through DNS rules with origin `outbound`, which can form a cycle
    /// with DNS servers queried through this component. The default reports
    /// none.
    fn server_name(&self, settings: &ValidatedSettings) -> Option<DomainName> {
        let _ = settings;
        None
    }
    /// Destination of the kernel requests the component sends through the
    /// routing policy when it has no `detour`, such as an endpoint's control
    /// server. The engine routes it offline to report a policy that would
    /// refuse those requests. The default reports none.
    fn request_target(&self, settings: &ValidatedSettings) -> Option<Target> {
        let _ = settings;
        None
    }
    /// Domain addresses of proxy servers and their relative settings pointers.
    fn server_domains(&self, settings: &ValidatedSettings) -> Vec<(String, DomainName)> {
        self.server_name(settings)
            .map(|name| ("server".into(), name))
            .into_iter()
            .collect()
    }
    /// Files the component reads when it is built, such as a CA certificate,
    /// with the fields that name them. Relative paths are reported as
    /// configured.
    ///
    /// The engine uses the list without building anything: configuration
    /// checks (`rivulet config check`, `config.plan`, `config.apply` and startup)
    /// fail when a file cannot be read from the configuration's base
    /// directory, reporting the field; and a component is rebuilt when one
    /// of its files changes (size, modification time and content are
    /// compared), or when the base directory changes and one of its paths is
    /// relative. The default reports none.
    fn files(&self, settings: &ValidatedSettings) -> Vec<FileRef> {
        let _ = settings;
        Vec::new()
    }
    /// Non-fatal remarks about valid settings, at settings-relative JSON
    /// Pointers, such as fields that are accepted for compatibility but
    /// have no effect. `rivulet config check` shows them as hints; nothing else
    /// changes. The default reports none.
    fn notes(&self, settings: &ValidatedSettings) -> Vec<SettingsError> {
        let _ = settings;
        Vec::new()
    }
    /// Checks the content of one of the files [`SettingsFactory::files`]
    /// reports, such as that a CA file holds PEM certificates. The engine
    /// reads the file (relative paths from the configuration's base
    /// directory) and calls this wherever it checks a configuration: startup,
    /// `rivulet config check`, `config.plan`, `config.apply` and reloads of changed
    /// files. An error is reported at the file's field, prefixed with the
    /// path that was read, and the configuration is refused. `validate`
    /// therefore never needs to read files itself. The default accepts any
    /// content.
    fn check_file(
        &self,
        settings: &ValidatedSettings,
        file: &FileRef,
        content: &[u8],
    ) -> Result<(), String> {
        let _ = (settings, file, content);
        Ok(())
    }
}
/// Factory for an outbound dialer.
pub trait OutboundFactory: SettingsFactory {
    /// Prepares an outbound using the injected dependencies.
    fn build(
        &self,
        settings: &ValidatedSettings,
        ctx: BuildContext,
    ) -> Result<Arc<dyn Dialer>, BuildError>;
}
/// Prepared flow source; the engine controls when admission begins.
pub trait Inbound: Send + Sync + 'static {
    /// Drives admission into the sink until cancellation or failure.
    ///
    /// # Stopping
    ///
    /// When a reload replaces this instance, the engine stops admission by
    /// dropping the returned future; it does **not** fire the instance's
    /// cancellation token at that point. Dropping the future must stop
    /// accepting new clients but must leave already admitted connections and
    /// offers alone: they belong to their flows, and the reload policy (keep,
    /// interrupt or drain) decides their fate. Shared resources handed off with
    /// [`Inbound::handoff`] must stay open. The cancellation token from
    /// [`BuildContext`] fires only when the last holder of the instance is
    /// gone, so it means "the component's lifetime is over", not "stop
    /// accepting".
    fn run(&self, sink: Arc<dyn FlowSink>) -> BoxFuture<'_, Result<(), FlowError>>;
    /// Returns a resource the instance replacing this one may reuse, such as
    /// its listening socket, so a reload does not rebind the port. The default
    /// offers nothing.
    ///
    /// # Timing contract
    ///
    /// - The engine calls this while preparing a new configuration, when this
    ///   instance is **still running**, and passes the result to the
    ///   replacement through [`BuildContext::inherited`]. The resource is
    ///   therefore shared (an [`Arc`]), never moved: both instances may hold
    ///   it at once, and the preparation may still be abandoned, in which case
    ///   this instance keeps running with it unchanged.
    /// - After the switch, this instance stops admitting new flows but must
    ///   not close the shared resource. It is released only when its last
    ///   holder drops it.
    /// - The replacement decides whether the resource fits (for example, a
    ///   listener is reused only when the listen address is unchanged). If it
    ///   does not, the replacement ignores it and creates its own. The
    ///   replacement may be of another protocol type, so it must check the
    ///   resource's type rather than assume it (for example with
    ///   [`Arc::downcast`]); protocols listening on one TCP socket share
    ///   `rivulet_transport::Listener` for this reason.
    /// - A replacement that reuses the resource must offer that same
    ///   allocation from its own `handoff` (so [`Arc::ptr_eq`] holds). The
    ///   engine compares the two after the switch: when they differ, or the
    ///   instance was removed, it calls [`Inbound::stop_listening`] on this
    ///   instance so its port stops accepting at once.
    fn handoff(&self) -> Option<Handoff> {
        None
    }
    /// Addresses the instance accepts clients on, with any configured port 0
    /// resolved to the port the system chose. Empty for an inbound without a
    /// listening socket (the default).
    fn local_addrs(&self) -> Vec<SocketAddr> {
        Vec::new()
    }
    /// Stops admission for good and releases the listening resources right
    /// away, so the port refuses new clients, while connections already
    /// admitted continue. Unlike dropping the [`Inbound::run`] future, this
    /// also closes resources shared through [`Inbound::handoff`]. The default
    /// does nothing.
    ///
    /// The engine calls it at most once per instance and never runs the
    /// instance again afterwards: when the daemon shuts down gracefully, and
    /// when a reload removes the instance or replaces it with one that did
    /// not take over its resource (for example because the listen address
    /// changed). A replacement that took the resource over keeps it open.
    fn stop_listening(&self) {}
}
/// Routing and DNS ownership from one Tailscale network map.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TailnetMap {
    /// Whether the control session is receiving this map; it is the last
    /// known one otherwise.
    pub live: bool,
    /// Whether the node may use the tailnet with this map, live or last
    /// known: it is logged in and its key has not expired. Destinations of
    /// an unusable map are refused.
    pub usable: bool,
    /// Peer addresses and accepted subnet routes, excluding default routes.
    pub networks: Vec<ipnet::IpNet>,
    /// Exact peer names claimed for routing.
    pub peers: std::collections::BTreeSet<String>,
    /// MagicDNS and split DNS suffixes.
    pub zones: Vec<String>,
    /// Names and reverse records answered by MagicDNS.
    pub dns_names: std::collections::BTreeSet<String>,
    /// The peers by their tailnet addresses.
    pub nodes: std::collections::BTreeMap<IpAddr, TailnetNode>,
}

/// A peer of a tailnet, as the endpoint's status lists it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TailnetNode {
    /// Stable node identifier.
    pub id: String,
    /// Name in the network map: the MagicDNS name without its final dot,
    /// or the host name.
    pub name: String,
}

/// Destinations a component prefers to carry: what the `preferred_by` rule
/// condition matches. A Tailscale endpoint claims its peers' addresses, the
/// subnets it accepts and the MagicDNS names of its peers. The answers may
/// change at any time (with the network map), without a new configuration.
pub trait Claims: Send + Sync + 'static {
    /// The live or last known tailnet map, absent until a first map arrives.
    fn tailnet_map(&self) -> Option<Arc<TailnetMap>> {
        None
    }

    /// Whether the component claims the address.
    fn claims_ip(&self, ip: IpAddr) -> bool;
    /// Whether the component claims the name.
    fn claims_domain(&self, name: &DomainName) -> bool;
}
/// The result of [`NameService::lookup`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NameLookup {
    /// The name is outside the service's zones.
    NotOwned,
    /// The name is in one of the service's zones but does not exist.
    NotFound,
    /// The name exists.
    Found {
        /// The name that matched, with a search domain appended when one
        /// was tried.
        name: DomainName,
        /// Its addresses, of both families.
        addresses: Vec<IpAddr>,
    },
}
/// Names a component answers for itself, such as Tailscale's MagicDNS. A
/// DNS server type can answer queries from it.
pub trait NameService: Send + Sync + 'static {
    /// The live or last known tailnet map, absent until a first map arrives.
    fn tailnet_map(&self) -> Option<Arc<TailnetMap>> {
        None
    }

    /// Looks `name` up. With `search`, a single-label name is also tried
    /// under each of the service's search domains.
    fn lookup(&self, name: &DomainName, search: bool) -> NameLookup;
    /// The name of an address, for reverse (PTR) queries.
    fn reverse(&self, ip: IpAddr) -> Option<DomainName>;
    /// Whether `name` lies in one of the service's zones: what it answers
    /// for, existing or not.
    fn owns(&self, name: &DomainName) -> bool;
    /// The upstream servers to ask for a name the service does not answer
    /// itself ([`NameLookup::NotOwned`]), in order of preference: the
    /// servers the service routes the name's suffix to (Tailscale's split
    /// DNS), else, with `defaults`, its default servers. Empty when there
    /// are none. Reverse names (`in-addr.arpa`, `ip6.arpa`) are asked the
    /// same way. The default forwards nothing.
    fn forward(&self, name: &DomainName, defaults: bool) -> Vec<ForwardServer> {
        let _ = (name, defaults);
        Vec::new()
    }
}
/// An upstream DNS server a [`NameService`] forwards names to.
#[derive(Clone)]
pub struct ForwardServer {
    /// `ip`, `ip:port` (`[ip]:port` for IPv6), or a DNS-over-HTTPS URL
    /// (`https://host[:port]/path`).
    pub address: String,
    /// Addresses of the URL's host when it is a name.
    pub bootstrap: Vec<IpAddr>,
    /// The dialer that reaches the server when the component must carry the
    /// queries itself (a server inside the tailnet); `None` means the DNS
    /// server's own dialer.
    pub dialer: Option<Arc<dyn Dialer>>,
}
impl fmt::Debug for ForwardServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ForwardServer")
            .field("address", &self.address)
            .field("bootstrap", &self.bootstrap)
            .field("through_component", &self.dialer.is_some())
            .finish()
    }
}
/// Wakes each time an endpoint's [`Endpoint::status`] may have changed.
pub type StatusChanges = Pin<Box<dyn Stream<Item = ()> + Send>>;
/// Flow source that also establishes outbound connections.
///
/// Every method beyond [`Inbound`] and [`Dialer`] is optional; the defaults
/// report nothing.
pub trait Endpoint: Inbound + Dialer {
    /// Approximate heap held by the endpoint's current state, excluding
    /// buffers accounted for by the shared pool. Only for explicit diagnostics.
    fn estimated_bytes(&self) -> usize {
        0
    }

    /// Settings pointer of the server address used to reach this target,
    /// when the endpoint can identify its peer before dialing.
    fn server_field(&self, _target: &Target) -> Option<String> {
        None
    }
    /// Refresh transports after system sleep, including when the interface stayed the same.
    fn system_resumed(&self) {
        self.network_changed();
    }
    /// Refresh cached transport addresses after a DNS policy change.
    fn dns_changed(&self) {}
    /// Destinations the endpoint claims, for `preferred_by` in routing rules.
    fn claims(&self) -> Option<Arc<dyn Claims>> {
        None
    }
    /// Names the endpoint answers for, for a DNS server type built on it.
    fn names(&self) -> Option<Arc<dyn NameService>> {
        None
    }
    /// The endpoint's state as JSON, in the shape its protocol's control
    /// method documents (for Tailscale, an item of `tailscale.status`
    /// without the tag; for WireGuard, the `listen_port` and `peers` of
    /// its item in `state.get`'s components).
    fn status(&self) -> Option<serde_json::Value> {
        None
    }
    /// A stream that yields when [`Endpoint::status`] may have changed.
    fn status_changes(&self) -> Option<StatusChanges> {
        None
    }
    /// Runs a protocol-specific operation requested through the control
    /// interface, such as Tailscale's `login`, with its arguments (`null`
    /// for none); answers with its result (`null` for none). The default
    /// supports none.
    fn command<'a>(
        &'a self,
        name: &'a str,
        args: &'a serde_json::Value,
    ) -> BoxFuture<'a, Result<serde_json::Value, String>> {
        let _ = args;
        Box::pin(std::future::ready(Err(format!(
            "unsupported endpoint command '{name}'"
        ))))
    }
    /// Sending and receiving files (Tailscale's Taildrop), when the
    /// endpoint does that.
    fn files(&self) -> Option<Arc<dyn crate::share::FileShare>> {
        None
    }
}
/// Factory for a flow source.
pub trait InboundFactory: SettingsFactory {
    /// Prepares a flow source for later activation.
    fn build(
        &self,
        settings: &ValidatedSettings,
        ctx: BuildContext,
    ) -> Result<Arc<dyn Inbound>, BuildError>;
}
/// Factory for a bidirectional endpoint.
pub trait EndpointFactory: SettingsFactory {
    /// Prepares a dual-role endpoint for later activation.
    fn build(
        &self,
        settings: &ValidatedSettings,
        ctx: BuildContext,
    ) -> Result<Arc<dyn Endpoint>, BuildError>;
}

/// A socket that can give up batched I/O.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum BatchSocket {
    /// A TUN interface.
    Tun,
    /// QUIC's UDP socket.
    Quic,
}

/// A socket gave up batched I/O after a permanent error and now moves one
/// packet per call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchFallback {
    /// Which socket.
    pub socket: BatchSocket,
    /// The TUN interface, for [`BatchSocket::Tun`].
    pub interface: Option<String>,
    /// The call that failed, such as `sendmsg_x`.
    pub operation: String,
    /// The error.
    pub error: String,
}
