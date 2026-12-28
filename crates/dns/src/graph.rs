//! Static checks run at preview: the DNS dependency graph, its cycles, the
//! leak report and hints about groups that reject LAN answers.
//!
//! Everything here is pure: it works on configuration descriptions, before
//! any server is built.
use crate::upstream::{ServerKind, ServerSpec};
use hickory_proto::rr::RecordType;
use rivulet_config::rules::{Action, Origin, Policy};
use rivulet_core::{
    addr::{DomainName, Target},
    tag::Tag,
};
use rivulet_route::{Answer, DomainSource, Facts, Resolution, Step, Table};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// A configured DNS server as the graph sees it.
#[derive(Clone, Debug)]
pub struct ServerNode {
    /// Description from [`describe`](crate::describe).
    pub spec: ServerSpec,
    /// Configured detour outbound, when the server has one.
    pub detour: Option<Tag>,
}

/// An outbound or endpoint as the graph sees it.
#[derive(Clone, Debug, Default)]
pub struct OutboundNode {
    /// Host name of the server it connects to, when not numeric. It is
    /// resolved locally, through DNS rules with origin `outbound`, when the
    /// outbound has no detour or its detour resolves locally; a proxy detour
    /// receives the name instead.
    pub server: Option<rivulet_core::addr::DomainName>,
    /// Proxy or WireGuard server addresses with a distinct query purpose.
    pub node_domains: Vec<DomainName>,
    /// Lower-layer outbound.
    pub detour: Option<Tag>,
    /// Members, for selectors.
    pub members: Vec<Tag>,
    /// Resolves destination host names itself, through DNS rules with origin
    /// `outbound`, as the built-in `direct` outbound does. A selector resolves
    /// locally when any member does.
    pub resolves_locally: bool,
}

/// A vertex of the dependency graph.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(tag = "kind", content = "tag", rename_all = "snake_case")]
pub enum Node {
    /// A DNS server.
    DnsServer(Tag),
    /// An outbound or endpoint.
    Outbound(Tag),
}

/// Why one node depends on another.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(tag = "via", rename_all = "snake_case")]
pub enum Via {
    /// The server's host name is resolved by this server.
    Bootstrap,
    /// Queries or connections go through this outbound.
    Detour,
    /// Group member or selector member.
    Member,
    /// Group fallback.
    Otherwise,
    /// The host name of the outbound's server, or of the DNS server reached
    /// through a locally resolving detour, is resolved by this DNS server,
    /// chosen by DNS rules with origin `outbound`.
    Resolve {
        /// Record type evaluated.
        query_type: String,
        /// Zero-based DNS rule; none means `dns.final`.
        rule: Option<usize>,
    },
}

/// A dependency edge.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Edge {
    /// Dependent.
    pub from: Node,
    /// Dependency.
    pub to: Node,
    /// Reason.
    #[serde(flatten)]
    pub via: Via,
}

/// A problem found while building the graph.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "error", rename_all = "snake_case")]
pub enum GraphError {
    /// The server address is a host name, the server has no detour, and no
    /// bootstrap is configured.
    MissingBootstrap {
        /// Server tag.
        server: Tag,
    },
    /// The server has both a detour and a bootstrap. A server behind a
    /// detour hands its host name to the detour, so the bootstrap would never
    /// be used.
    BootstrapWithDetour {
        /// Server tag.
        server: Tag,
    },
    /// A reference names no known node.
    Unknown {
        /// Referencing node.
        from: Node,
        /// Missing node.
        to: Node,
    },
    /// Following dependencies leads back to the start.
    Cycle {
        /// Edges of the cycle in order; the last edge returns to the first node.
        path: Vec<Edge>,
    },
}

/// Dependency graph with every problem found.
#[derive(Clone, Debug, Default, Serialize)]
pub struct DependencyReport {
    /// All edges, sorted.
    pub edges: Vec<Edge>,
    /// Invalid combinations, unknown references and cycles.
    pub errors: Vec<GraphError>,
}

/// Upper bound on reported cycles; a pathological graph has exponentially many.
const MAX_CYCLES: usize = 64;

/// Builds the DNS dependency graph and finds every elementary cycle.
///
/// Edges: server → bootstrap server, server → detour outbound, group →
/// members and fallback, outbound → detour and members, and → the DNS
/// server(s) that resolve a host name locally, by evaluating `dns_table` with
/// origin `outbound` for A and AAAA. A host name is resolved locally for an
/// outbound without a detour, and for an outbound or DNS server whose detour
/// resolves locally (see [`OutboundNode::resolves_locally`]); a proxy detour
/// receives the name and resolves it remotely. A DNS server without a detour
/// can use its bootstrap or leave the name to the selected dialer. Facts a static evaluation
/// cannot know (inbound, source, user) are absent.
pub fn dependencies(
    servers: &BTreeMap<Tag, ServerNode>,
    outbounds: &BTreeMap<Tag, OutboundNode>,
    dns_table: &Table,
) -> DependencyReport {
    let mut edges = BTreeSet::new();
    let mut errors = Vec::new();
    let mut edge = |from: Node, to: Node, via: Via, errors: &mut Vec<GraphError>| {
        let known = match &to {
            Node::DnsServer(t) => servers.contains_key(t),
            Node::Outbound(t) => outbounds.contains_key(t),
        };
        if known {
            edges.insert(Edge { from, to, via });
        } else {
            let e = GraphError::Unknown { from, to };
            if !errors.contains(&e) {
                errors.push(e);
            }
        }
    };
    let local = |tag: &Tag| resolves_locally(outbounds, tag);
    // Servers resolving a host name locally, with the rule choosing each.
    let resolvers = |table: &Table, name: &DomainName| -> Vec<(Node, Via)> {
        [RecordType::A, RecordType::AAAA]
            .into_iter()
            .filter_map(|query_type| {
                let (server, rule) = route(table, name, query_type, Origin::Outbound)?;
                let via = Via::Resolve {
                    query_type: query_type.to_string(),
                    rule,
                };
                Some((Node::DnsServer(server), via))
            })
            .collect()
    };
    for (tag, node) in servers {
        let from = || Node::DnsServer(tag.clone());
        match (&node.spec.domain, &node.detour) {
            (Some(_), Some(_)) if node.spec.has_bootstrap => {
                errors.push(GraphError::BootstrapWithDetour {
                    server: tag.clone(),
                });
            }
            (Some(name), Some(detour)) if local(detour) => {
                for (to, via) in resolvers(dns_table, name) {
                    edge(from(), to, via, &mut errors);
                }
            }
            _ => {}
        }
        if let Some(b) = &node.spec.bootstrap_server
            && node.detour.is_none()
        {
            edge(
                from(),
                Node::DnsServer(b.clone()),
                Via::Bootstrap,
                &mut errors,
            );
        }
        if let Some(d) = &node.detour {
            edge(from(), Node::Outbound(d.clone()), Via::Detour, &mut errors);
        }
        for m in &node.spec.members {
            edge(from(), Node::DnsServer(m.clone()), Via::Member, &mut errors);
        }
        if let Some(o) = &node.spec.otherwise {
            edge(
                from(),
                Node::DnsServer(o.clone()),
                Via::Otherwise,
                &mut errors,
            );
        }
    }
    for (tag, node) in outbounds {
        let from = || Node::Outbound(tag.clone());
        if let Some(d) = &node.detour {
            edge(from(), Node::Outbound(d.clone()), Via::Detour, &mut errors);
        }
        for m in &node.members {
            edge(from(), Node::Outbound(m.clone()), Via::Member, &mut errors);
        }
        if node.detour.as_ref().is_none_or(&local) {
            for name in &node.node_domains {
                for (to, via) in resolvers(dns_table.node_rules(), name) {
                    edge(from(), to, via, &mut errors);
                }
            }
        }
        if let Some(name) = &node.server
            && node.detour.as_ref().is_none_or(&local)
        {
            for (to, via) in resolvers(dns_table, name) {
                edge(from(), to, via, &mut errors);
            }
        }
    }
    let edges: Vec<Edge> = edges.into_iter().collect();
    for path in cycles(&edges) {
        errors.push(GraphError::Cycle { path });
    }
    DependencyReport { edges, errors }
}

// Whether host names dialed through `tag` are resolved locally.
fn resolves_locally(outbounds: &BTreeMap<Tag, OutboundNode>, tag: &Tag) -> bool {
    let mut stack = vec![tag];
    let mut seen = BTreeSet::new();
    while let Some(tag) = stack.pop() {
        if !seen.insert(tag) {
            continue;
        }
        let Some(node) = outbounds.get(tag) else {
            continue;
        };
        if node.resolves_locally {
            return true;
        }
        stack.extend(&node.members);
    }
    false
}

// Server chosen for a static query, with the rule that chose it.
fn route(
    table: &Table,
    name: &DomainName,
    query_type: RecordType,
    origin: Origin,
) -> Option<(Tag, Option<usize>)> {
    let mut facts = Facts::new(Target::Domain(name.clone(), 0));
    facts.query_type = Some(query_type.into());
    facts.origin = Some(origin);
    decide(table, &facts)
}

/// Explicit DNS decision for a local node transport address and record family.
pub fn node_rule(table: &Table, name: &DomainName, ty: RecordType) -> Option<(usize, Action)> {
    let mut facts = Facts::new(Target::Domain(name.clone(), 0));
    facts.query_type = Some(ty.into());
    facts.origin = Some(Origin::Outbound);
    let decision = evaluate(table.node_rules(), &facts)?;
    Some((decision.rule?, decision.action?))
}

// Elementary cycles, each reported once starting from its smallest node.
fn cycles(edges: &[Edge]) -> Vec<Vec<Edge>> {
    let mut adjacency: BTreeMap<&Node, Vec<&Edge>> = BTreeMap::new();
    for e in edges {
        adjacency.entry(&e.from).or_default().push(e);
    }
    let mut found: Vec<Vec<Edge>> = Vec::new();
    // Parallel edges (A and AAAA resolving through the same server) form one cycle.
    let mut seen: BTreeSet<Vec<Node>> = BTreeSet::new();
    for start in adjacency.keys().copied().collect::<Vec<_>>() {
        // Iterative DFS over nodes greater than `start`; each frame keeps its next edge index.
        let mut path: Vec<&Edge> = Vec::new();
        let mut on_path: BTreeSet<&Node> = BTreeSet::from([start]);
        let mut stack: Vec<(&Node, usize)> = vec![(start, 0)];
        while let Some((node, next)) = stack.last_mut() {
            let out = adjacency.get(*node).map_or(&[][..], Vec::as_slice);
            let Some(&e) = out.get(*next) else {
                let (done, _) = stack.pop().unwrap();
                on_path.remove(done);
                path.pop();
                continue;
            };
            *next += 1;
            if &e.to == start {
                let mut cycle: Vec<Edge> = path.iter().map(|&e| e.clone()).collect();
                cycle.push(e.clone());
                if !seen.insert(cycle.iter().map(|e| e.from.clone()).collect()) {
                    continue;
                }
                found.push(cycle);
                if found.len() >= MAX_CYCLES {
                    return found;
                }
            } else if &e.to > start && !on_path.contains(&e.to) {
                on_path.insert(&e.to);
                path.push(e);
                stack.push((&e.to, 0));
            }
        }
    }
    found
}

/// How queries reach a plaintext direct server.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct LeakRoute {
    /// Zero-based DNS rule; none means `dns.final`.
    pub rule: Option<usize>,
    /// Configured rule name.
    pub name: Option<String>,
    /// The rule's target and the groups between it and the server, in order.
    pub via: Vec<Tag>,
}

/// A server whose queries are visible to the local network.
#[derive(Clone, Debug, Serialize)]
pub struct LeakServer {
    /// Server tag.
    pub server: Tag,
    /// Server type.
    pub kind: ServerKind,
    /// Configured address.
    pub address: Option<String>,
    /// Rules (and `dns.final`) whose queries can reach it.
    pub routes: Vec<LeakRoute>,
    /// Servers whose host names it resolves as a bootstrap.
    pub bootstrap_for: Vec<Tag>,
}

/// Every plaintext direct server and what reaches it.
#[derive(Clone, Debug, Default, Serialize)]
pub struct LeakReport {
    /// Servers in tag order.
    pub servers: Vec<LeakServer>,
}

/// Lists the servers that query in plaintext without a proxy, and the rules
/// that send queries to them, directly or through groups.
///
/// Rule-level rejections never reach a server and are not listed. A route
/// through a group means the server may see the query: members are queried
/// concurrently, and a speculative fallback is queried as well.
pub fn leak_report(servers: &BTreeMap<Tag, ServerNode>, policy: &Policy) -> LeakReport {
    let leaky = |n: &ServerNode| {
        !matches!(n.spec.kind, ServerKind::Group | ServerKind::FakeIp)
            && !n.spec.encrypted()
            && n.detour.is_none()
    };
    // Paths from a server to each plaintext direct server it may send queries to.
    fn reach(
        servers: &BTreeMap<Tag, ServerNode>,
        tag: &Tag,
        via: &mut Vec<Tag>,
        out: &mut Vec<(Tag, Vec<Tag>)>,
        leaky: &dyn Fn(&ServerNode) -> bool,
    ) {
        if via.contains(tag) {
            return;
        }
        let Some(node) = servers.get(tag) else { return };
        if leaky(node) {
            out.push((tag.clone(), via.clone()));
            return;
        }
        via.push(tag.clone());
        for child in node.spec.members.iter().chain(&node.spec.otherwise) {
            reach(servers, child, via, out, leaky);
        }
        via.pop();
    }
    let mut report: BTreeMap<Tag, LeakServer> = servers
        .iter()
        .filter(|(_, n)| leaky(n))
        .map(|(tag, n)| {
            (
                tag.clone(),
                LeakServer {
                    server: tag.clone(),
                    kind: n.spec.kind,
                    address: n.spec.address.clone(),
                    routes: Vec::new(),
                    bootstrap_for: Vec::new(),
                },
            )
        })
        .collect();
    let targets = policy
        .rules
        .iter()
        .enumerate()
        .filter(|(_, r)| !r.disabled)
        .filter_map(|(i, r)| match &r.action {
            Action::Server(tag) => Some((Some(i), r.name.clone(), tag)),
            _ => None,
        })
        .chain(policy.fallback.iter().map(|t| (None, None, t)));
    for (rule, name, tag) in targets {
        let mut out = Vec::new();
        reach(servers, tag, &mut Vec::new(), &mut out, &leaky);
        for (server, via) in out {
            if let Some(entry) = report.get_mut(&server) {
                let route = LeakRoute {
                    rule,
                    name: name.clone(),
                    via,
                };
                if !entry.routes.contains(&route) {
                    entry.routes.push(route);
                }
            }
        }
    }
    for (tag, node) in servers {
        if let Some(b) = &node.spec.bootstrap_server
            && node.detour.is_none()
            && let Some(entry) = report.get_mut(b)
        {
            entry.bootstrap_for.push(tag.clone());
        }
    }
    LeakReport {
        servers: report.into_values().collect(),
    }
}

/// Names standing in for LAN host names when looking for a rule that sends
/// them to a LAN server: one per special-use or customary local suffix.
pub const LAN_PROBES: [&str; 5] = [
    "router.lan",
    "printer.local",
    "nas.home.arpa",
    "host.internal",
    "localhost",
];

/// A server group that rejects private addresses can be reached before any
/// rule sends LAN names elsewhere.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct PrivateHint {
    /// Group whose `accept` condition rejects private addresses.
    pub group: Tag,
    /// Zero-based DNS rule whose queries reach the group; none means `dns.final`.
    pub rule: Option<usize>,
    /// Configured rule name.
    pub name: Option<String>,
    /// The rule's target and the groups between it and `group`, in order.
    pub via: Vec<Tag>,
    /// Human-readable explanation.
    pub message: String,
}

/// Finds the routes where LAN names may reach a group that rejects private
/// addresses.
///
/// Answers for LAN names (a router's management page, a NAS) normally hold
/// private addresses, so such a group would replace them with its fallback's
/// answer. The configuration is fine when an earlier rule sends LAN names to
/// a server that keeps private addresses. Rules are judged by evaluating
/// `dns_table` for each of [`LAN_PROBES`] (origin `hijack`, type A): a probe
/// is sent away when the first rule it matches targets a server from which no
/// rejecting group is reachable. A route gets a hint when no probe is sent
/// away by a rule before it; `dns.final` comes after every rule.
pub fn private_hints(
    servers: &BTreeMap<Tag, ServerNode>,
    policy: &Policy,
    dns_table: &Table,
    rule_sets: &BTreeMap<Tag, rivulet_route::RuleSet>,
) -> Vec<PrivateHint> {
    let rejecting: BTreeSet<&Tag> = servers
        .iter()
        .filter(|(_, n)| n.spec.rejects_private(rule_sets))
        .map(|(t, _)| t)
        .collect();
    if rejecting.is_empty() {
        return Vec::new();
    }
    // Paths from a server to each rejecting group reachable from it.
    fn reach(
        servers: &BTreeMap<Tag, ServerNode>,
        rejecting: &BTreeSet<&Tag>,
        tag: &Tag,
        via: &mut Vec<Tag>,
        out: &mut Vec<(Tag, Vec<Tag>)>,
    ) {
        if via.contains(tag) {
            return;
        }
        let Some(node) = servers.get(tag) else { return };
        via.push(tag.clone());
        if rejecting.contains(tag) {
            out.push((tag.clone(), via.clone()));
        }
        for child in node.spec.members.iter().chain(&node.spec.otherwise) {
            reach(servers, rejecting, child, via, out);
        }
        via.pop();
    }
    let reaches = |tag: &Tag| {
        let mut out = Vec::new();
        reach(servers, &rejecting, tag, &mut Vec::new(), &mut out);
        out
    };
    // Earliest rule sending a probe to a server that keeps private addresses.
    let probes: Vec<_> = LAN_PROBES
        .iter()
        .filter_map(|probe| {
            let name = DomainName::new(probe).ok()?;
            let mut facts = Facts::new(Target::Domain(name, 0));
            facts.query_type = Some(RecordType::A.into());
            facts.origin = Some(Origin::Hijack);
            let (server, rule) = decide(dns_table, &facts)?;
            Some((*probe, server, rule))
        })
        .collect();
    let diverting = probes
        .iter()
        .filter_map(|(_, server, rule)| reaches(server).is_empty().then_some((*rule)?))
        .min();
    let routes = policy
        .rules
        .iter()
        .enumerate()
        .filter(|(_, r)| !r.disabled)
        .filter_map(|(i, r)| match &r.action {
            Action::Server(tag) => Some((Some(i), r.name.clone(), tag)),
            _ => None,
        })
        .chain(policy.fallback.iter().map(|t| (None, None, t)));
    let mut hints = Vec::new();
    for (rule, name, tag) in routes {
        let covered = match (diverting, rule) {
            (Some(d), Some(i)) => d < i,
            (Some(_), None) => true,
            (None, _) => false,
        };
        if covered {
            continue;
        }
        for (group, via) in reaches(tag) {
            let at = match (rule, &name) {
                (Some(i), Some(n)) => format!("DNS rule {i} ({n})"),
                (Some(i), None) => format!("DNS rule {i}"),
                (None, _) => "dns.final".to_owned(),
            };
            let example = probes
                .iter()
                .find(|(_, server, index)| server == tag && *index == rule)
                .map(|(probe, _, _)| format!(" for {probe}"))
                .unwrap_or_default();
            hints.push(PrivateHint {
                message: format!(
                    "{at} reaches server group '{group}'{example}; its accept condition may replace valid private addresses with the fallback's answer"
                ),
                group,
                rule,
                name: name.clone(),
                via,
            });
        }
    }
    hints
}

// Server and rule a static evaluation selects.
fn decide(table: &Table, facts: &Facts) -> Option<(Tag, Option<usize>)> {
    let d = evaluate(table, facts)?;
    match d.action {
        Some(Action::Server(tag)) => Some((tag, d.rule)),
        _ => None,
    }
}
fn evaluate(table: &Table, facts: &Facts) -> Option<rivulet_route::Decision> {
    let mut evaluation = table.evaluate(facts, false);
    loop {
        match evaluation.step() {
            Step::Done(d) => return Some(d),
            Step::Need(rivulet_route::Need::Resolve) => evaluation
                .supply(Answer::Resolved {
                    result: Resolution::Failed(rivulet_core::error::FlowErrorKind::Unsupported),
                    server: None,
                    elapsed_ms: 0,
                })
                .ok()?,
            Step::Need(rivulet_route::Need::Protocol | rivulet_route::Need::Process) => {
                unreachable!("DNS rules cannot sniff protocols")
            }
            Step::Need(rivulet_route::Need::Domain) => evaluation
                .supply(Answer::Domain {
                    name: None,
                    source: DomainSource::Sniff,
                    elapsed_ms: 0,
                })
                .ok()?,
        }
    }
}
