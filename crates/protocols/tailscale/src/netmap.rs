//! The network map: this node, its peers and the DERP map, kept up to date
//! from the full and incremental messages of a map session.
use crate::{
    key::NodePublic,
    tailcfg::{DerpMap, GoTime, MapResponse, Node, NodeId, UserProfile},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The name Go's client files `PacketFilter` under among the named filters.
const BASE_FILTER: &str = "base";

/// What one [`MapResponse`] changed, so consumers redo only what they must.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    /// This node's own entry changed.
    pub node: bool,
    /// Peers were added, removed or changed.
    pub peers: bool,
    /// The DERP map changed.
    pub derp_map: bool,
    /// DNS settings, the domain or the packet filter changed.
    pub other: bool,
}

impl Changes {
    /// Whether anything changed.
    pub fn any(&self) -> bool {
        self.node || self.peers || self.derp_map || self.other
    }
}

/// The current state of the tailnet as this node sees it.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Netmap {
    /// This node, once the server has sent it.
    pub node: Option<Node>,
    /// Peers by identifier.
    pub peers: BTreeMap<NodeId, Node>,
    /// DERP regions.
    pub derp_map: DerpMap,
    /// The tailnet's domain.
    pub domain: String,
    /// DNS settings as JSON (MagicDNS reads them).
    pub dns_config: Option<serde_json::Value>,
    /// The packet filter rules as JSON lists, by name (the ACL reads them).
    /// As in Go's client, `PacketFilter` is the entry named `base` and
    /// `PacketFilters` patches the entries.
    pub packet_filters: serde_json::Map<String, serde_json::Value>,
    /// User profiles by identifier.
    pub user_profiles: BTreeMap<i64, UserProfile>,
}

impl Netmap {
    /// Whether the map lets the node with key `me` use the tailnet: it is
    /// that node's, approved, and its key has not expired. Holds without a
    /// control connection too.
    pub(crate) fn admits(&self, me: &NodePublic, now: i64) -> bool {
        self.node.as_ref().is_some_and(|node| {
            node.key == *me
                && node.machine_authorized
                && !node.expired
                && !node.key_expiry.is_before(now)
        })
    }

    /// The part worth keeping on disk (see [`crate::state::MapStore`]):
    /// without what only holds while the control server says so (who is
    /// online) and what changes all the time (when a peer was last seen,
    /// its network conditions).
    pub(crate) fn lasting(&self) -> Self {
        let mut map = self.clone();
        for node in map.node.iter_mut().chain(map.peers.values_mut()) {
            node.online = None;
            node.last_seen = GoTime(None);
            node.hostinfo.net_info = None;
        }
        map
    }

    /// When the next key of the map expires after `now`.
    pub(crate) fn next_expiry(&self, now: i64) -> Option<i64> {
        self.node
            .iter()
            .chain(self.peers.values())
            .filter_map(|node| node.key_expiry.0)
            .filter(|at| *at >= now)
            .min()
    }

    /// Applies one message of the session. `now` (Unix seconds) stands in
    /// for "seen now" in last-seen changes.
    pub fn apply(&mut self, mut response: MapResponse, now: i64) -> Changes {
        let mut changes = Changes {
            peers: self.apply_peers(&response, now),
            ..Changes::default()
        };
        if let Some(node) = response.node.take() {
            changes.node = self.node.as_ref() != Some(&node);
            self.node = Some(node);
        }
        if let Some(update) = response.derp_map {
            let mut derp_map = self.derp_map.clone();
            derp_map.apply(update);
            changes.derp_map = self.derp_map != derp_map;
            self.derp_map = derp_map;
        }
        if !response.domain.is_empty() && response.domain != self.domain {
            self.domain = response.domain;
            changes.other = true;
        }
        if let Some(dns) = response.dns_config {
            self.dns_config = Some(dns);
            changes.other = true;
        }
        if let Some(filter) = response.packet_filter {
            self.packet_filters.insert(BASE_FILTER.to_owned(), filter);
            changes.other = true;
        }
        if let Some(serde_json::Value::Object(filters)) = response.packet_filters {
            // A patch: null deletes an entry and "*": null clears all first,
            // `base` included.
            if filters.get("*").is_some_and(serde_json::Value::is_null) {
                self.packet_filters.clear();
            }
            for (name, rules) in filters {
                if name == "*" && rules.is_null() {
                    continue;
                }
                if rules.is_null() {
                    self.packet_filters.remove(&name);
                } else {
                    self.packet_filters.insert(name, rules);
                }
            }
            changes.other = true;
        }
        for profile in response.user_profiles {
            self.user_profiles.insert(profile.id, profile);
        }
        changes
    }

    // Mirrors the order of Go's mapSession: a non-empty full list replaces
    // everything and precludes deltas; otherwise removals, then upserts, then
    // the seen, online and field patches.
    fn apply_peers(&mut self, response: &MapResponse, now: i64) -> bool {
        if let Some(peers) = response.peers.as_ref().filter(|p| !p.is_empty()) {
            let new: BTreeMap<NodeId, Node> = peers.iter().map(|n| (n.id, n.clone())).collect();
            let changed = new != self.peers;
            self.peers = new;
            return changed;
        }
        let mut changed = false;
        for id in response.peers_removed.iter().flatten() {
            changed |= self.peers.remove(id).is_some();
        }
        for node in response.peers_changed.iter().flatten() {
            self.peers.insert(node.id, node.clone());
            changed = true;
        }
        for (id, seen) in &response.peer_seen_change {
            if let Some(peer) = self.peers.get_mut(id) {
                peer.last_seen = GoTime(seen.then_some(now));
                changed = true;
            }
        }
        for (id, online) in &response.online_change {
            if let Some(peer) = self.peers.get_mut(id) {
                peer.online = Some(*online);
                changed = true;
            }
        }
        for patch in response.peers_changed_patch.iter().flatten() {
            let Some(peer) = self.peers.get_mut(&patch.node_id) else {
                continue;
            };
            changed = true;
            if patch.derp_region != 0 {
                peer.home_derp = patch.derp_region;
            }
            if patch.cap != 0 {
                peer.cap = patch.cap;
            }
            if let Some(endpoints) = &patch.endpoints {
                peer.endpoints.clone_from(endpoints);
            }
            if let Some(key) = patch.key {
                peer.key = key;
            }
            if let Some(key) = patch.disco_key {
                peer.disco_key = key;
            }
            if let Some(online) = patch.online {
                peer.online = Some(online);
            }
            if let Some(seen) = patch.last_seen {
                peer.last_seen = seen;
            }
            if let Some(expiry) = patch.key_expiry {
                peer.key_expiry = expiry;
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tailcfg::{DerpMapUpdate, PeerChange};

    fn peer(id: NodeId, key: u8) -> Node {
        Node {
            id,
            key: NodePublic([key; 32]),
            addresses: vec![format!("100.64.0.{id}/32").parse().unwrap()],
            home_derp: 1,
            ..Node::default()
        }
    }

    fn response(json: &str) -> MapResponse {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn full_then_incremental_updates() {
        let mut map = Netmap::default();
        let first = MapResponse {
            node: Some(peer(1, 1)),
            peers: Some(vec![peer(2, 2), peer(3, 3)]),
            derp_map: Some(DerpMapUpdate::default()),
            ..MapResponse::default()
        };
        let changes = map.apply(first, 100);
        assert!(changes.node && changes.peers && !changes.derp_map);
        assert_eq!(map.peers.len(), 2);

        // Keep-alives change nothing.
        assert!(!map.apply(response(r#"{"KeepAlive": true}"#), 101).any());

        // Removal, addition and replacement in one delta.
        let mut changed = peer(3, 30);
        changed.home_derp = 2;
        let delta = MapResponse {
            peers_removed: Some(vec![2]),
            peers_changed: Some(vec![peer(4, 4), changed]),
            ..MapResponse::default()
        };
        assert!(map.apply(delta, 102).peers);
        assert_eq!(map.peers.keys().copied().collect::<Vec<_>>(), [3, 4]);
        assert_eq!(map.peers[&3].key, NodePublic([30; 32]));

        // Field patches leave the other fields alone; zero means unchanged.
        let patch = MapResponse {
            peers_changed_patch: Some(vec![
                PeerChange {
                    node_id: 3,
                    derp_region: 7,
                    key: Some(NodePublic([31; 32])),
                    online: Some(true),
                    ..PeerChange::default()
                },
                PeerChange {
                    node_id: 4,
                    cap: 140,
                    ..PeerChange::default()
                },
                PeerChange {
                    node_id: 99,
                    derp_region: 9,
                    ..PeerChange::default()
                },
            ]),
            ..MapResponse::default()
        };
        assert!(map.apply(patch, 103).peers);
        let three = &map.peers[&3];
        assert_eq!(
            (three.derp_region(), three.key, three.online),
            (7, NodePublic([31; 32]), Some(true))
        );
        assert_eq!(three.addresses, peer(3, 0).addresses);
        assert_eq!((map.peers[&4].cap, map.peers[&4].derp_region()), (140, 1));
        assert!(!map.peers.contains_key(&99), "patches never create peers");

        let seen =
            response(r#"{"PeerSeenChange": {"3": true, "4": false}, "OnlineChange": {"4": true}}"#);
        assert!(map.apply(seen, 104).peers);
        assert_eq!(map.peers[&3].last_seen, GoTime(Some(104)));
        assert_eq!(map.peers[&4].last_seen, GoTime(None));
        assert_eq!(map.peers[&4].online, Some(true));

        // A non-empty full list replaces everything and ignores the deltas.
        let full = MapResponse {
            peers: Some(vec![peer(5, 5)]),
            peers_removed: Some(vec![5]),
            ..MapResponse::default()
        };
        assert!(map.apply(full, 105).peers);
        assert_eq!(map.peers.keys().copied().collect::<Vec<_>>(), [5]);
        // An empty full list is indistinguishable from "no change" in Go's
        // encoding, so it changes nothing.
        let empty = MapResponse {
            peers: Some(vec![]),
            ..MapResponse::default()
        };
        assert!(!map.apply(empty, 106).peers);
    }

    #[test]
    fn named_packet_filters_are_patched() {
        let mut map = Netmap::default();
        map.apply(response(r#"{"PacketFilters": {"a": [1], "b": [2]}}"#), 0);
        map.apply(response(r#"{"PacketFilters": {"a": null, "c": [3]}}"#), 0);
        assert_eq!(
            serde_json::Value::Object(map.packet_filters.clone()),
            serde_json::json!({"b": [2], "c": [3]})
        );
        map.apply(response(r#"{"PacketFilters": {"*": null, "d": [4]}}"#), 0);
        assert_eq!(
            serde_json::Value::Object(map.packet_filters.clone()),
            serde_json::json!({"d": [4]})
        );
        // `PacketFilter` is the `base` entry, which "*" clears too.
        map.apply(response(r#"{"PacketFilter": [5]}"#), 0);
        map.apply(response(r#"{"PacketFilter": null}"#), 0);
        assert_eq!(map.packet_filters["base"], serde_json::json!([5]));
        map.apply(response(r#"{"PacketFilters": {"*": null, "e": [6]}}"#), 0);
        assert_eq!(
            serde_json::Value::Object(map.packet_filters.clone()),
            serde_json::json!({"e": [6]})
        );
        let changes = map.apply(
            response(
                r#"{"Domain": "example.ts.net", "DNSConfig": {}, "DERPMap": {"Regions": {}}}"#,
            ),
            0,
        );
        assert!(changes.other && !changes.derp_map && map.domain == "example.ts.net");
    }

    #[test]
    fn derp_map_parts_keep_their_last_value() {
        let mut map = Netmap::default();
        let first = response(
            r#"{"DERPMap": {"HomeParams": {"RegionScore": {"1": 2.0}},
                "Regions": {"1": {"RegionID": 1, "Nodes": [null, {"Name": "1a"}]},
                            "2": {"RegionID": 2}, "3": null}}}"#,
        );
        assert!(map.apply(first, 0).derp_map);
        assert_eq!(
            map.derp_map.regions.keys().copied().collect::<Vec<_>>(),
            [1, 2]
        );
        assert_eq!(map.derp_map.regions[&1].nodes.len(), 1);

        // Only home parameters, without scores: regions and scores stay.
        let params = response(r#"{"DERPMap": {"HomeParams": {}}}"#);
        assert!(!map.apply(params, 0).derp_map);
        assert_eq!(map.derp_map.regions.len(), 2);
        assert_eq!(
            map.derp_map.home_params.as_ref().unwrap().region_score[&1],
            2.0
        );

        // Regions replace the old set; `null` regions keep it.
        let regions = response(r#"{"DERPMap": {"Regions": {"2": {"RegionID": 2}}}}"#);
        assert!(map.apply(regions, 0).derp_map);
        assert_eq!(
            map.derp_map.regions.keys().copied().collect::<Vec<_>>(),
            [2]
        );
        assert!(
            !map.apply(response(r#"{"DERPMap": {"Regions": null}}"#), 0)
                .derp_map
        );
        let scores = response(r#"{"DERPMap": {"HomeParams": {"RegionScore": {"2": 0.5}}}}"#);
        assert!(map.apply(scores, 0).derp_map);
        assert_eq!(
            map.derp_map.home_params.unwrap().region_score,
            BTreeMap::from([(2, 0.5)])
        );
    }
}
