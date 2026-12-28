//! The immutable state used to route a flow.
use crate::{auto_group::AutoGroup, selector::Selector};
use rivulet_config::{ComponentId, Config};
use rivulet_core::{
    cancel::CancellationToken,
    component::{ComponentKind, Dialer, Endpoint, Inbound, ResolveStrategy, TailnetMap},
    generation::Generation,
    tag::Tag,
};
use rivulet_dns::{Dns, Upstream};
use rivulet_route::Table;
use std::{
    collections::BTreeMap,
    fmt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

/// Everything in effect for one configuration generation.
///
/// The engine keeps the current snapshot behind an atomic pointer; a flow
/// loads it at admission and keeps it while it may still need to route
/// a destination. Updating rule sets produces a snapshot with new tables
/// and the same generation.
#[derive(Clone)]
pub struct Snapshot {
    pub(crate) generation: Generation,
    /// The first generation with the device settings as they are now.
    pub(crate) device_since: Generation,
    pub(crate) config: Arc<Config>,
    /// Source configuration with the current subscription nodes resolved.
    pub(crate) effective: Arc<Config>,
    /// Device address selection pinned to this configuration generation.
    pub(crate) tun: Option<crate::tun::address::Selected>,
    /// The compiled sets shared by components and the policy tables.
    pub(crate) sets: Arc<BTreeMap<Tag, rivulet_route::RuleSet>>,
    pub(crate) components: BTreeMap<ComponentId, Arc<Instance>>,
    pub(crate) route_table: Table,
    pub(crate) dns_table: Table,
    pub(crate) rule_sets_revision: u64,
    /// Item counts of each rule set behind the tables.
    pub(crate) rule_set_entries: Arc<BTreeMap<rivulet_core::tag::Tag, rivulet_route::RuleSetItems>>,
    /// How often each route rule matched; shared with the previous
    /// snapshot for the rules that did not change.
    pub(crate) rule_hits: Arc<crate::hits::RuleHits>,
    /// The DNS query path over this snapshot's servers and rules.
    pub(crate) dns: Dns,
    /// Effective `dns.strategy`.
    pub(crate) strategy: ResolveStrategy,
    /// Dialer for components without a detour; it resolves with
    /// [`Snapshot::strategy`].
    pub(crate) base_dialer: Arc<dyn Dialer>,
    /// Directory relative paths (rule sets and files components read) are
    /// resolved against; the process working directory when `None`.
    pub(crate) base_dir: Option<PathBuf>,
    /// The configuration file layer and the overlays [`Snapshot::config`]
    /// was stacked from.
    pub(crate) layers: Arc<crate::layers::LayerView>,
}
impl fmt::Debug for Snapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Snapshot")
            .field("generation", &self.generation)
            .field("components", &self.components.keys().collect::<Vec<_>>())
            .field("rule_sets_revision", &self.rule_sets_revision)
            .finish_non_exhaustive()
    }
}
impl Snapshot {
    /// Reads endpoint maps from this generation. A candidate with a different
    /// endpoint configuration cannot assume the current endpoint's identity.
    pub(crate) fn tailnet_maps(
        &self,
        table: &Table,
        candidate: Option<&Config>,
    ) -> BTreeMap<Tag, Arc<TailnetMap>> {
        table
            .tailnets()
            .iter()
            .filter_map(|rule| {
                let id = ComponentId {
                    kind: ComponentKind::Endpoint,
                    tag: rule.endpoint.clone(),
                };
                if let Some(candidate) = candidate
                    && candidate.components().get(&id)?.raw()
                        != self.effective.components().get(&id)?.raw()
                {
                    return None;
                }
                let Role::Endpoint(endpoint) = &self.components.get(&id)?.role else {
                    return None;
                };
                Some((rule.endpoint.clone(), endpoint.claims()?.tailnet_map()?))
            })
            .collect()
    }
    /// Configuration generation.
    pub fn generation(&self) -> Generation {
        self.generation
    }
    /// Validated configuration in effect.
    pub fn config(&self) -> &Config {
        &self.config
    }
    /// Compiled routing policy.
    pub fn route_table(&self) -> &Table {
        &self.route_table
    }
    /// Compiled DNS server-selection policy.
    pub fn dns_table(&self) -> &Table {
        &self.dns_table
    }
    /// The DNS query path: servers, rules and the shared cache.
    pub fn dns(&self) -> &Dns {
        &self.dns
    }
    pub(crate) fn reset_routed_dns(&self) {
        for server in self.dns.servers().values() {
            if server.routes_by_policy() {
                server.reset();
            }
        }
    }
    /// The next packet of everything the TUN stacks refused is routed again;
    /// see [`crate::tun::reroutes`].
    pub(crate) fn forget_refused(&self) {
        for instance in self.components.values() {
            if let Some(tun) = instance
                .inbound()
                .and_then(|inbound| inbound.handoff())
                .and_then(|resource| resource.downcast::<crate::tun::TunResource>().ok())
            {
                tun.forget_refused();
            }
        }
    }
    /// Address-family strategy in effect: `dns.strategy`, or `prefer_ipv4`
    /// when unset.
    pub fn strategy(&self) -> ResolveStrategy {
        self.strategy
    }
    /// Directory relative paths of this generation (rule sets and files
    /// components read) are resolved against; `None` means the process
    /// working directory.
    pub fn base_dir(&self) -> Option<&Path> {
        self.base_dir.as_deref()
    }
    /// Increments whenever reloading local files (rule sets, or files
    /// components use) changes the snapshot without a new generation.
    pub fn rule_sets_revision(&self) -> u64 {
        self.rule_sets_revision
    }
    /// Process-unique identity of the instance serving a component. It changes
    /// exactly when a reload rebuilds the component.
    pub fn instance_id(&self, id: &ComponentId) -> Option<u64> {
        self.components.get(id).map(|i| i.id)
    }
    /// Outbound or endpoint named by a routing tag.
    pub(crate) fn routable(&self, tag: &Tag) -> Option<&Arc<Instance>> {
        [ComponentKind::Outbound, ComponentKind::Endpoint]
            .into_iter()
            .find_map(|kind| {
                self.components.get(&ComponentId {
                    kind,
                    tag: tag.clone(),
                })
            })
    }
}

/// What a built component does.
pub(crate) enum Role {
    Inbound(Arc<dyn Inbound>),
    Outbound(Arc<dyn Dialer>),
    Unavailable(Arc<dyn Dialer>),
    Selector(Arc<Selector>),
    AutoGroup(Arc<AutoGroup>),
    Endpoint(Arc<dyn Endpoint>),
    DnsServer(Arc<dyn Upstream>),
}

/// One built component. Flows, dependents and snapshots share it; when the
/// last holder lets go, its lifetime token is cancelled so the protocol can
/// release background resources.
pub(crate) struct Instance {
    pub observations: std::sync::OnceLock<Arc<crate::adaptation::PathState>>,
    pub id: u64,
    pub component: ComponentId,
    pub protocol: String,
    /// The host of a node's `server`: distinct servers that fail tell of a
    /// captive portal ([`crate::adaptation`]).
    pub server: Option<String>,
    /// Non-explicit settings used when dialing this node, including its configured detour.
    pub dial_facts: Vec<String>,
    /// Hash of the component's canonical configuration.
    pub hash: u64,
    pub cancel: CancellationToken,
    pub draining: AtomicBool,
    pub role: Role,
    /// Instances this one was built on, kept alive as long as it is.
    pub _deps: Vec<Arc<Instance>>,
}
impl fmt::Debug for Instance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Instance")
            .field("id", &self.id)
            .field("component", &self.component)
            .field("protocol", &self.protocol)
            .finish_non_exhaustive()
    }
}
impl Instance {
    pub fn dialer(&self) -> Option<Arc<dyn Dialer>> {
        match &self.role {
            Role::Outbound(d) | Role::Unavailable(d) => Some(d.clone()),
            Role::Selector(s) => Some(s.clone()),
            Role::AutoGroup(g) => Some(g.clone()),
            Role::Endpoint(e) => Some(e.clone()),
            Role::Inbound(_) | Role::DnsServer(_) => None,
        }
    }
    pub fn inbound(&self) -> Option<Arc<dyn Inbound>> {
        match &self.role {
            Role::Inbound(i) => Some(i.clone()),
            Role::Endpoint(e) => Some(e.clone()),
            _ => None,
        }
    }
    pub fn upstream(&self) -> Option<&Arc<dyn Upstream>> {
        match &self.role {
            Role::DnsServer(u) => Some(u),
            _ => None,
        }
    }
    /// Whether this is a built-in `block` outbound, which refuses every flow.
    pub fn is_block(&self) -> bool {
        self.component.kind == ComponentKind::Outbound
            && self.protocol == crate::registry::BLOCK_TYPE
    }
    pub fn is_draining(&self) -> bool {
        self.draining.load(Ordering::Relaxed)
    }
}
impl Drop for Instance {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
