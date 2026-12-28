//! The exit node: the peer that carries traffic for destinations outside
//! the tailnet (`exit_node`), named by its MagicDNS name, its first label,
//! its device name or one of its tailnet addresses.
use crate::{
    key::NodePublic,
    netmap::Netmap,
    node::{is_default_route, usable_peer},
    tailcfg::Node,
};
use std::{fmt, net::IpAddr};

/// Why the configured exit node cannot be used now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExitProblem {
    /// No peer has that name or address.
    NotFound,
    /// The peer does not offer itself as an exit node, or the control
    /// server has not approved its exit routes.
    NotExitNode,
    /// The control server says the peer is offline.
    Offline,
    /// The peer cannot be reached at all (its key expired, for example).
    Unreachable,
}

impl fmt::Display for ExitProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotFound => "no peer has this name or address",
            Self::NotExitNode => "the peer does not offer an approved exit route",
            Self::Offline => "the peer is offline",
            Self::Unreachable => "the peer cannot be reached (its key expired)",
        })
    }
}

/// Whether the peer offers the default route (an approved exit node).
pub(crate) fn offers_exit(peer: &Node) -> bool {
    peer.routes().iter().any(is_default_route)
}

pub(crate) fn name_matches(peer: &Node, wanted: &str) -> bool {
    let full = peer.name.trim_end_matches('.');
    let first = full.split('.').next().unwrap_or_default();
    [full, first, peer.hostinfo.hostname.as_str()]
        .into_iter()
        .any(|n| !n.is_empty() && n.eq_ignore_ascii_case(wanted))
}

/// The peer `selector` names.
pub(crate) fn find<'a>(map: &'a Netmap, selector: &str) -> Option<&'a Node> {
    let selector = selector.trim().trim_end_matches('.');
    match selector.parse::<IpAddr>() {
        Ok(ip) => map
            .peers
            .values()
            .find(|p| p.addresses.iter().any(|a| a.addr() == ip)),
        Err(_) => map.peers.values().find(|p| name_matches(p, selector)),
    }
}

/// The exit node `selector` names, if it can carry traffic now.
pub(crate) fn choose<'a>(
    map: &'a Netmap,
    selector: &str,
    me: &NodePublic,
    now: i64,
) -> Result<&'a Node, ExitProblem> {
    let peer = find(map, selector).ok_or(ExitProblem::NotFound)?;
    if !usable_peer(peer, me, now) {
        return Err(ExitProblem::Unreachable);
    }
    if !offers_exit(peer) {
        return Err(ExitProblem::NotExitNode);
    }
    if peer.online == Some(false) {
        return Err(ExitProblem::Offline);
    }
    Ok(peer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(id: i64, name: &str, exit: bool) -> Node {
        let address = format!("100.64.0.{id}/32").parse().unwrap();
        let mut routes = vec![address];
        if exit {
            routes.push("0.0.0.0/0".parse().unwrap());
            routes.push("::/0".parse().unwrap());
        }
        let mut node = Node {
            id,
            name: format!("{name}.tailnet.example."),
            key: NodePublic([id as u8; 32]),
            addresses: vec![address],
            allowed_ips: Some(routes),
            ..Node::default()
        };
        node.hostinfo.hostname = format!("{name}-device");
        node
    }

    #[test]
    fn exit_nodes_by_name_or_address() {
        let mut map = Netmap::default();
        map.peers.insert(2, peer(2, "gateway", true));
        map.peers.insert(3, peer(3, "laptop", false));
        let mut offline = peer(4, "away", true);
        offline.online = Some(false);
        map.peers.insert(4, offline);
        let me = NodePublic([1; 32]);
        for name in [
            "gateway",
            "GATEWAY",
            "gateway.tailnet.example",
            "gateway.tailnet.example.",
            "gateway-device",
            "100.64.0.2",
        ] {
            assert_eq!(choose(&map, name, &me, 0).map(|p| p.id), Ok(2), "{name}");
        }
        assert_eq!(
            choose(&map, "laptop", &me, 0).unwrap_err(),
            ExitProblem::NotExitNode
        );
        assert_eq!(
            choose(&map, "away", &me, 0).unwrap_err(),
            ExitProblem::Offline
        );
        assert_eq!(
            choose(&map, "nowhere", &me, 0).unwrap_err(),
            ExitProblem::NotFound
        );
        assert_eq!(
            choose(&map, "100.64.0.9", &me, 0).unwrap_err(),
            ExitProblem::NotFound
        );
        map.peers.get_mut(&2).unwrap().expired = true;
        assert_eq!(
            choose(&map, "gateway", &me, 0).unwrap_err(),
            ExitProblem::Unreachable
        );
    }
}
