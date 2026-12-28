//! Protocol factories by configuration `type`, including the engine's built-in components.
use rivulet_config::FactoryLookup;
use rivulet_core::{
    addr::Target,
    component::{
        BoxFuture, BuildContext, BuildError, Capabilities, ComponentKind, ComponentRef, Dialer,
        EndpointFactory, InboundFactory, OutboundFactory, ResolveStrategy, SettingsError,
        SettingsFactory, UdpSupport, ValidatedSettings,
    },
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::FlowContext,
    stream::Duplex,
};
use rivulet_dns::{DnsInboundFactory, ServerFactory};
use rivulet_transport::{DialOptions, SystemDialer};
use std::{collections::BTreeMap, error::Error, fmt, sync::Arc};

/// Outbound types implemented by the engine itself. They cannot be registered.
pub const BUILTIN_OUTBOUNDS: [&str; 5] = ["direct", BLOCK_TYPE, "selector", "urltest", "fallback"];
/// Type name of the built-in outbound that refuses every flow.
pub(crate) const BLOCK_TYPE: &str = "block";
/// Inbound types implemented by the engine itself. They cannot be registered.
/// `dns` is the DNS inbound ([`rivulet_dns::DnsInboundFactory`]), which
/// answers with the engine's DNS query path; `tun` is the TUN inbound, which
/// needs the engine's DNS and its view of the system network.
pub const BUILTIN_INBOUNDS: [&str; 2] = [rivulet_dns::INBOUND_TYPE, crate::tun::TUN_TYPE];

/// A factory could not be registered.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RegistryError {
    /// Namespace of the rejected factory.
    pub kind: ComponentKind,
    /// Configuration type that was already taken or is reserved.
    pub type_name: &'static str,
}
impl fmt::Display for RegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:?} type '{}' is already registered or reserved",
            self.kind, self.type_name
        )
    }
}
impl Error for RegistryError {}

/// Factories indexed by component kind and configuration `type`.
///
/// A new registry already contains the built-in `direct`, `block`,
/// `selector`, `urltest` and `fallback` outbounds, the `dns` and `tun` inbounds and every DNS server type of
/// `rivulet-dns`. It implements [`FactoryLookup`], so the same registry
/// validates configurations and builds their components.
#[derive(Clone)]
pub struct Registry {
    pub(crate) platform_vpn: bool,
    pub(crate) system_source: Arc<dyn rivulet_dns::SystemSource>,
    inbounds: BTreeMap<&'static str, Arc<dyn InboundFactory>>,
    outbounds: BTreeMap<&'static str, Arc<dyn OutboundFactory>>,
    endpoints: BTreeMap<&'static str, Arc<dyn EndpointFactory>>,
    dns_servers: BTreeMap<&'static str, Arc<dyn ServerFactory>>,
    dns_inbound: DnsInboundFactory,
    tun_inbound: crate::tun::TunInboundFactory,
    groups: [GroupFactory; 3],
}
impl fmt::Debug for Registry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Registry")
            .field("inbounds", &self.inbounds.keys().collect::<Vec<_>>())
            .field("outbounds", &self.outbounds.keys().collect::<Vec<_>>())
            .field("endpoints", &self.endpoints.keys().collect::<Vec<_>>())
            .field("dns_servers", &self.dns_servers.keys().collect::<Vec<_>>())
            .finish()
    }
}
impl Default for Registry {
    fn default() -> Self {
        Self::new()
    }
}
impl Registry {
    /// Creates a registry holding only the built-in components and the DNS
    /// server types.
    pub fn new() -> Self {
        let mut outbounds: BTreeMap<&'static str, Arc<dyn OutboundFactory>> = BTreeMap::new();
        outbounds.insert("direct", Arc::new(DirectFactory));
        outbounds.insert(BLOCK_TYPE, Arc::new(BlockFactory));
        let mut dns_servers: BTreeMap<&'static str, Arc<dyn ServerFactory>> =
            rivulet_dns::factories()
                .into_iter()
                .map(|f| (f.type_name(), f))
                .collect();
        // The system server must not query the resolver a TUN inbound points
        // the system at.
        let source: Arc<dyn rivulet_dns::SystemSource> = crate::network::SYSTEM_SOURCE.clone();
        dns_servers.insert(
            "system",
            Arc::new(rivulet_dns::Factory::system(source.clone())),
        );
        Self {
            platform_vpn: false,
            system_source: source,
            inbounds: BTreeMap::new(),
            outbounds,
            endpoints: BTreeMap::new(),
            dns_servers,
            dns_inbound: DnsInboundFactory,
            tun_inbound: crate::tun::TunInboundFactory,
            groups: ["selector", "urltest", "fallback"].map(GroupFactory),
        }
    }
    /// The `system` DNS server reads its name servers from `source`.
    pub(crate) fn use_system_source(&mut self, source: Arc<dyn rivulet_dns::SystemSource>) {
        self.system_source = source.clone();
        self.dns_servers
            .insert("system", Arc::new(rivulet_dns::Factory::system(source)));
    }
    /// Adds an inbound protocol under its [`SettingsFactory::type_name`].
    /// Built-in names are reserved.
    pub fn register_inbound(
        &mut self,
        factory: impl InboundFactory,
    ) -> Result<&mut Self, RegistryError> {
        let name = factory.type_name();
        if BUILTIN_INBOUNDS.contains(&name) {
            return Err(RegistryError {
                kind: ComponentKind::Inbound,
                type_name: name,
            });
        }
        insert(
            &mut self.inbounds,
            ComponentKind::Inbound,
            Arc::new(factory),
        )?;
        Ok(self)
    }
    /// Adds an outbound protocol. Built-in names are reserved.
    pub fn register_outbound(
        &mut self,
        factory: impl OutboundFactory,
    ) -> Result<&mut Self, RegistryError> {
        let name = factory.type_name();
        if BUILTIN_OUTBOUNDS.contains(&name) {
            return Err(RegistryError {
                kind: ComponentKind::Outbound,
                type_name: name,
            });
        }
        insert(
            &mut self.outbounds,
            ComponentKind::Outbound,
            Arc::new(factory),
        )?;
        Ok(self)
    }
    /// Adds an endpoint protocol.
    pub fn register_endpoint(
        &mut self,
        factory: impl EndpointFactory,
    ) -> Result<&mut Self, RegistryError> {
        insert(
            &mut self.endpoints,
            ComponentKind::Endpoint,
            Arc::new(factory),
        )?;
        Ok(self)
    }
    /// Adds a DNS server type. The types of `rivulet-dns` are already
    /// registered, so their names are taken.
    pub fn register_dns_server(
        &mut self,
        factory: impl ServerFactory,
    ) -> Result<&mut Self, RegistryError> {
        insert(
            &mut self.dns_servers,
            ComponentKind::DnsServer,
            Arc::new(factory),
        )?;
        Ok(self)
    }
    /// Every configuration `type` this registry accepts for `kind`, built-in
    /// ones included, sorted. Rule sets are not registered, so that kind has
    /// none. Documentation checks use this to find types missing from the
    /// schema, the docs or the coverage table.
    pub fn type_names(&self, kind: ComponentKind) -> Vec<&'static str> {
        let mut names: Vec<&'static str> = match kind {
            ComponentKind::Inbound => BUILTIN_INBOUNDS
                .into_iter()
                .chain(self.inbounds.keys().copied())
                .collect(),
            ComponentKind::Outbound => BUILTIN_OUTBOUNDS
                .into_iter()
                .chain(self.outbounds.keys().copied())
                .collect(),
            ComponentKind::Endpoint => self.endpoints.keys().copied().collect(),
            ComponentKind::DnsServer => self.dns_servers.keys().copied().collect(),
            ComponentKind::RuleSet => Vec::new(),
        };
        names.sort_unstable();
        names.dedup();
        names
    }
    pub(crate) fn inbound(&self, protocol: &str) -> Option<&Arc<dyn InboundFactory>> {
        self.inbounds.get(protocol)
    }
    pub(crate) fn outbound(&self, protocol: &str) -> Option<&Arc<dyn OutboundFactory>> {
        self.outbounds.get(protocol)
    }
    pub(crate) fn endpoint(&self, protocol: &str) -> Option<&Arc<dyn EndpointFactory>> {
        self.endpoints.get(protocol)
    }
    pub(crate) fn dns_server(&self, protocol: &str) -> Option<&Arc<dyn ServerFactory>> {
        self.dns_servers.get(protocol)
    }
    pub(crate) fn dns_inbound(&self) -> &DnsInboundFactory {
        &self.dns_inbound
    }
}
fn insert<F: ?Sized + SettingsFactory>(
    map: &mut BTreeMap<&'static str, Arc<F>>,
    kind: ComponentKind,
    factory: Arc<F>,
) -> Result<(), RegistryError> {
    let name = factory.type_name();
    if map.contains_key(name) {
        return Err(RegistryError {
            kind,
            type_name: name,
        });
    }
    map.insert(name, factory);
    Ok(())
}
impl FactoryLookup for Registry {
    fn platform_vpn(&self) -> bool {
        self.platform_vpn
    }

    fn lookup(&self, kind: ComponentKind, protocol: &str) -> Option<&dyn SettingsFactory> {
        match kind {
            ComponentKind::Inbound if protocol == rivulet_dns::INBOUND_TYPE => {
                Some(&self.dns_inbound)
            }
            ComponentKind::Inbound if protocol == crate::tun::TUN_TYPE => Some(&self.tun_inbound),
            ComponentKind::Inbound => self.inbounds.get(protocol).map(|f| &**f as _),
            ComponentKind::Outbound => {
                self.outbounds.get(protocol).map(|f| &**f as _).or_else(|| {
                    self.groups
                        .iter()
                        .find(|g| g.type_name() == protocol)
                        .map(|g| g as _)
                })
            }
            ComponentKind::Endpoint => self.endpoints.get(protocol).map(|f| &**f as _),
            ComponentKind::DnsServer => self.dns_servers.get(protocol).map(|f| &**f as _),
            ComponentKind::RuleSet => None,
        }
    }
}

/// Built-ins take no protocol settings; `rivulet-config` validates their fields.
fn no_settings(settings: &serde_json::Value) -> Result<ValidatedSettings, Vec<SettingsError>> {
    match settings.as_object() {
        Some(map) if map.is_empty() => Ok(Box::new(())),
        Some(map) => Err(map
            .keys()
            .map(|k| SettingsError {
                path: format!("/{k}"),
                message: "unknown field".into(),
            })
            .collect()),
        None => Err(vec![SettingsError {
            path: String::new(),
            message: "expected object".into(),
        }]),
    }
}
const SYSTEM: Capabilities = Capabilities {
    tcp: true,
    udp: UdpSupport::Native,
    multiplexed: false,
    requires_privilege: false,
};

#[derive(Debug)]
struct DirectFactory;
impl SettingsFactory for DirectFactory {
    fn type_name(&self) -> &'static str {
        "direct"
    }
    fn validate(
        &self,
        settings: &serde_json::Value,
    ) -> Result<ValidatedSettings, Vec<SettingsError>> {
        no_settings(settings)
    }
    fn capabilities(&self, _: &ValidatedSettings) -> Capabilities {
        SYSTEM
    }
    fn references(&self, _: &ValidatedSettings) -> Vec<ComponentRef> {
        Vec::new()
    }
}
/// What the engine passes the built-in `direct` factory in place of
/// validated settings: values `direct` takes from the global configuration.
#[derive(Debug)]
pub(crate) struct DirectSettings {
    /// Effective `dns.strategy`.
    pub strategy: ResolveStrategy,
    /// The engine's socket policy (binding the real default interface while
    /// a TUN inbound routes traffic).
    pub egress: rivulet_transport::EgressPolicy,
}
impl OutboundFactory for DirectFactory {
    fn build(
        &self,
        settings: &ValidatedSettings,
        ctx: BuildContext,
    ) -> Result<Arc<dyn Dialer>, BuildError> {
        let mut options = DialOptions::default();
        if let Some(s) = settings.downcast_ref::<DirectSettings>() {
            options.strategy = s.strategy;
            options.egress = s.egress.clone();
        }
        Ok(Arc::new(SystemDialer::from_context(&ctx, options)))
    }
}

#[derive(Debug)]
struct BlockFactory;
impl SettingsFactory for BlockFactory {
    fn type_name(&self) -> &'static str {
        BLOCK_TYPE
    }
    fn validate(
        &self,
        settings: &serde_json::Value,
    ) -> Result<ValidatedSettings, Vec<SettingsError>> {
        no_settings(settings)
    }
    fn capabilities(&self, _: &ValidatedSettings) -> Capabilities {
        SYSTEM
    }
    fn references(&self, _: &ValidatedSettings) -> Vec<ComponentRef> {
        Vec::new()
    }
}
impl OutboundFactory for BlockFactory {
    fn build(&self, _: &ValidatedSettings, _: BuildContext) -> Result<Arc<dyn Dialer>, BuildError> {
        Ok(Arc::new(BlockDialer))
    }
}

/// Refuses every flow with [`FlowErrorKind::Rejected`].
#[derive(Debug)]
struct BlockDialer;
impl Dialer for BlockDialer {
    fn capabilities(&self) -> &Capabilities {
        &SYSTEM
    }
    fn connect<'a>(
        &'a self,
        _: &'a FlowContext,
        _: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(async { Err(blocked()) })
    }
    fn open_datagrams<'a>(
        &'a self,
        _: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async { Err(blocked()) })
    }
}
fn blocked() -> FlowError {
    FlowError::new(FlowErrorKind::Rejected, "blocked by outbound")
}

/// Groups are validated by `rivulet-config` and built by the engine,
/// which owns the runtime state it reads; this entry makes the type visible to
/// lookups like any other.
#[derive(Clone, Debug)]
struct GroupFactory(&'static str);
impl SettingsFactory for GroupFactory {
    fn type_name(&self) -> &'static str {
        self.0
    }
    fn validate(&self, _: &serde_json::Value) -> Result<ValidatedSettings, Vec<SettingsError>> {
        Err(vec![SettingsError {
            path: String::new(),
            message: "groups are validated by the configuration schema".into(),
        }])
    }
    fn capabilities(&self, _: &ValidatedSettings) -> Capabilities {
        SYSTEM
    }
    fn references(&self, _: &ValidatedSettings) -> Vec<ComponentRef> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_names_include_the_built_ins() {
        let registry = Registry::new();
        assert_eq!(registry.type_names(ComponentKind::Inbound), ["dns", "tun"]);
        assert_eq!(
            registry.type_names(ComponentKind::Outbound),
            ["block", "direct", "fallback", "selector", "urltest"]
        );
        assert!(registry.type_names(ComponentKind::Endpoint).is_empty());
        assert!(registry.type_names(ComponentKind::RuleSet).is_empty());
        let dns = registry.type_names(ComponentKind::DnsServer);
        assert!(dns.contains(&"system") && dns.contains(&"doh"), "{dns:?}");
        for name in dns {
            assert!(registry.lookup(ComponentKind::DnsServer, name).is_some());
        }
    }
}
