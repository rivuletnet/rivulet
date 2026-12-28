//! Route a hijacked name without assuming the port or transport of the
//! application connection that will follow.
use crate::{FakeIpStore, FlowFacts};
use rivulet_config::rules::Action;
use rivulet_core::{
    addr::{DomainName, Target},
    reason::Reason,
    tag::Tag,
};
use rivulet_route::{ClaimLookup, CurrentNetwork, Facts, Need, Step, Table};
use std::sync::Arc;

/// DNS policy selected by the destination of an application connection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Destination {
    /// A direct outbound.
    Direct,
    /// A remote outbound.
    Proxy,
    /// The first undecided rule requires a real address.
    IpRule,
    /// A rejection, block outbound or missing route.
    Block,
}

impl Destination {
    /// All destination inference facts.
    pub const ALL: [Self; 4] = [Self::Direct, Self::Proxy, Self::IpRule, Self::Block];

    /// Stable fact key explaining this answer.
    pub fn key(self) -> &'static str {
        match self {
            Self::Direct => "dns.answer.direct",
            Self::Proxy => "dns.answer.proxy",
            Self::IpRule => "dns.answer.ip_rule",
            Self::Block => "dns.answer.block",
        }
    }

    /// Effective answer strategy.
    pub fn answer(self) -> &'static str {
        match self {
            Self::Direct => "network_dns",
            Self::Proxy | Self::IpRule => "fake_ip",
            Self::Block => "empty",
        }
    }

    /// Dedicated configuration inference reason.
    pub fn reason(self) -> Reason {
        match self {
            Self::Direct => Reason::config_dns_direct(),
            Self::Proxy => Reason::config_dns_proxy(),
            Self::IpRule => Reason::config_dns_ip_rule(),
            Self::Block => Reason::config_dns_block(),
        }
    }
}

/// Routing evidence for the answer to a particular name.
#[derive(Debug)]
pub struct DestinationDecision {
    /// The answer class.
    pub kind: Destination,
    /// Zero-based user route index, if any.
    pub rule: Option<usize>,
    /// Key of a matching inferred route.
    pub inferred: Option<String>,
    /// Terminal action, if the domain suffices to select one.
    pub action: Option<Action>,
}

/// An immutable snapshot of the routes, with live group choices.
#[derive(Clone)]
pub struct DestinationPolicy {
    /// Routing table paired with this DNS snapshot.
    pub routes: Table,
    /// Classify the selected leaf of a configured route.
    pub outbound: Arc<dyn Fn(&Tag) -> Destination + Send + Sync>,
    /// Address mappings shared across route changes.
    pub pool: Arc<FakeIpStore>,
}

impl std::fmt::Debug for DestinationPolicy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DestinationPolicy")
            .field("pool", &self.pool)
            .finish_non_exhaustive()
    }
}

impl DestinationPolicy {
    pub(super) fn decide(
        &self,
        name: &DomainName,
        flow: &FlowFacts,
        claims: Arc<dyn ClaimLookup>,
        current_network: Option<Arc<CurrentNetwork>>,
        inferred_dns: bool,
    ) -> DestinationDecision {
        let mut facts = Facts::new(Target::Domain(name.clone(), 0));
        facts.mode = flow.mode.clone();
        facts.current_network = current_network;
        facts.source_ip = flow.source.map(|source| source.ip());
        facts.inbound = flow.inbound.clone();
        facts.claims = Some(claims);
        let mut eval = self.routes.evaluate(&facts, false);
        if inferred_dns {
            eval.keep_dns_default();
        }
        match eval.step() {
            Step::Done(d) => {
                let kind = match &d.action {
                    Some(Action::Route(tag)) => (self.outbound)(tag),
                    _ => Destination::Block,
                };
                DestinationDecision {
                    kind,
                    rule: d.rule,
                    inferred: d.inferred.map(|key| key.into_owned()),
                    action: d.action,
                }
            }
            Step::Need(Need::Resolve) => DestinationDecision {
                kind: Destination::IpRule,
                rule: eval.pending_rule(),
                inferred: None,
                action: None,
            },
            Step::Need(_) => unreachable!("a named target with no observation capabilities"),
        }
    }
}
