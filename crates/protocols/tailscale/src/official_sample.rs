//! A whole map session and the registration answers shaped like what
//! Tailscale's control server sends (`testdata/`): `null` lists and
//! structs, `PeersChanged` as the first peer list, a `null` DERP region,
//! fields this node ignores, and the deltas that follow. Each message goes
//! through the same zstd and JSON decoding as on the wire, is merged into
//! the network map, and the map feeds what the endpoint builds from it.
use crate::{
    control::{decode, decompress},
    endpoint::status_for_test,
    filter::{Acl, Filter, Verdict},
    key::NodePublic,
    magicdns::{Claimed, MagicDns, Tailnet, View},
    netmap::Netmap,
    node::{Login, Status, peer_configs},
    tailcfg::{MapResponse, NodeId, RegisterResponse},
};
use rivulet_core::{
    addr::DomainName,
    component::{Claims, NameLookup, NameService},
};
use std::{collections::BTreeSet, net::IpAddr, sync::Arc, time::Instant};

const MAP_SESSION: &str = include_str!("../testdata/official-map-session.json");
const REGISTER: &str = include_str!("../testdata/official-register.json");

const ME: NodePublic = NodePublic([0x11; 32]);
const LAPTOP: NodeId = 1_000_000_000_000_001;
const ROUTER: NodeId = 1_000_000_000_000_002;
const NAS: NodeId = 1_000_000_000_000_003;
const OLD: NodeId = 1_000_000_000_000_004;
const PHONE: NodeId = 1_000_000_000_000_005;
const DESK: NodeId = 1_000_000_000_000_007;

/// The messages of the session, each compressed and decoded as on the wire.
fn messages() -> Vec<MapResponse> {
    let all: Vec<serde_json::Value> = serde_json::from_str(MAP_SESSION).unwrap();
    all.iter()
        .map(|message| {
            let json = serde_json::to_vec(message).unwrap();
            let frame = ruzstd::encoding::compress_to_vec(
                &json[..],
                ruzstd::encoding::CompressionLevel::Fastest,
            );
            decode("/machine/map", &decompress(&frame).unwrap()).unwrap()
        })
        .collect()
}

fn ipv4_tcp(source: [u8; 4], destination: [u8; 4], port: u16) -> Vec<u8> {
    let mut p = vec![0x45, 0, 0, 40, 0, 0, 0, 0, 64, 6, 0, 0];
    p.extend_from_slice(&source);
    p.extend_from_slice(&destination);
    p.extend_from_slice(&40000u16.to_be_bytes());
    p.extend_from_slice(&port.to_be_bytes());
    p.extend_from_slice(&[0; 16]);
    p
}

const SELF_V4: [u8; 4] = [100, 64, 0, 6];
const LAPTOP_V4: [u8; 4] = [100, 64, 0, 1];
const ROUTER_V4: [u8; 4] = [100, 64, 0, 2];

fn filter(map: &Netmap) -> Filter {
    let mut filter = Filter::default();
    let locals = map
        .node
        .iter()
        .flat_map(|n| n.addresses.iter().map(|a| a.addr()))
        .collect();
    filter.update(Acl::from_netmap(map), locals);
    filter
}

fn name(text: &str) -> DomainName {
    DomainName::new(text).unwrap()
}

#[test]
fn a_whole_map_session() {
    let messages = messages();
    let mut map = Netmap::default();
    let mut session = messages.into_iter();

    // The first message: everything, peers as `PeersChanged`.
    let changes = map.apply(session.next().unwrap(), 100);
    assert!(changes.node && changes.peers && changes.derp_map && changes.other);
    let me = map.node.as_ref().unwrap();
    assert_eq!((me.key, me.machine_authorized), (ME, true));
    assert!(me.disco_key.is_zero() && me.tags.is_empty());
    assert_eq!(map.domain, "example.github");
    assert_eq!(
        map.peers.keys().copied().collect::<Vec<_>>(),
        [LAPTOP, ROUTER, NAS, OLD, PHONE]
    );
    let laptop = &map.peers[&LAPTOP];
    assert_eq!(laptop.routes(), &laptop.addresses[..], "null AllowedIPs");
    assert_eq!(laptop.endpoints.len(), 2, "the zoned endpoint is skipped");
    assert_eq!(
        laptop.derp_region(),
        1,
        "HomeDERP wins over the legacy form"
    );
    let nas = &map.peers[&NAS];
    assert_eq!(nas.derp_region(), 9, "legacy DERP form");
    assert!(nas.hostinfo.hostname.is_empty() && nas.online == Some(false));
    assert_eq!(
        map.derp_map.regions.keys().copied().collect::<Vec<_>>(),
        [1, 2, 9, 21],
        "the null region is dropped"
    );
    assert!(map.derp_map.regions[&1].nodes[1].stun_only);
    assert!(map.derp_map.regions[&21].nodes.is_empty());
    assert_eq!(
        map.derp_map.home_params.as_ref().unwrap().region_score[&1],
        1.5
    );
    assert_eq!(map.user_profiles.len(), 2);

    // WireGuard peers: not the expired one; subnets but no exit routes.
    let (configs, regions) = peer_configs(
        &map,
        &ME,
        &crate::key::DiscoPublic::default(),
        true,
        false,
        None,
    );
    let mut keys: Vec<u8> = configs.iter().map(|c| c.key.0[0]).collect();
    keys.sort_unstable();
    assert_eq!(keys, [0xaa, 0xbb, 0xcc, 0xee]);
    let router = configs.iter().find(|c| c.key.0[0] == 0xbb).unwrap();
    let routes: Vec<String> = router.allowed_ips.iter().map(|n| n.to_string()).collect();
    assert_eq!(
        routes,
        ["100.64.0.2/32", "fd7a:115c:a1e0::2/128", "192.168.1.0/24"]
    );
    assert_eq!(regions[&NodePublic([0xcc; 32])], 9);

    // MagicDNS and the claims.
    let tailnet = Arc::new(Tailnet::default());
    let view = View::new(&map, Some(&ME), true, None);
    assert_eq!(view.suffix.as_deref(), Some("tail1234.ts.net"));
    tailnet.set(view);
    let dns = MagicDns::names(tailnet.clone());
    assert!(matches!(
        dns.lookup(&name("laptop.tail1234.ts.net"), false),
        NameLookup::Found { addresses, .. } if addresses.len() == 2
    ));
    assert!(matches!(
        dns.lookup(&name("nas"), true),
        NameLookup::Found { name, .. } if name.as_str() == "nas.tail1234.ts.net"
    ));
    assert!(matches!(
        dns.lookup(&name("db.tail1234.ts.net"), false),
        NameLookup::Found { addresses, .. }
            if addresses == ["100.101.102.103".parse::<IpAddr>().unwrap()]
    ));
    assert!(matches!(
        dns.lookup(&name("phone.other-tail.ts.net"), false),
        NameLookup::Found { .. }
    ));
    assert_eq!(
        dns.lookup(&name("nothing.tail1234.ts.net"), false),
        NameLookup::NotFound
    );
    assert_eq!(
        dns.lookup(&name("x.corp.example"), false),
        NameLookup::NotOwned
    );
    assert_eq!(
        dns.reverse("100.64.0.1".parse().unwrap()),
        Some(name("laptop.tail1234.ts.net"))
    );
    let claims = Claimed(tailnet.clone());
    assert!(claims.claims_ip("192.168.1.5".parse().unwrap()));
    assert!(!claims.claims_ip("8.8.8.8".parse().unwrap()));
    assert!(claims.claims_domain(&name("router.tail1234.ts.net")));
    assert!(!claims.claims_domain(&name("old.tail1234.ts.net")));

    // The ACL: CapGrant rules are skipped, the others apply.
    let mut acl = filter(&map);
    let now = Instant::now();
    assert_eq!(
        acl.inbound(&ipv4_tcp(LAPTOP_V4, SELF_V4, 80), now),
        Verdict::Allowed
    );
    assert_eq!(
        acl.inbound(&ipv4_tcp(ROUTER_V4, SELF_V4, 80), now),
        Verdict::Denied
    );
    assert_eq!(
        acl.inbound(&ipv4_tcp(ROUTER_V4, SELF_V4, 8080), now),
        Verdict::Allowed
    );

    // The status the control interface shows, in its declared shape.
    let snapshot = Arc::new(map.clone());
    let status = Status {
        map_connected: true,
        login: Login::LoggedIn,
        machine_key: Default::default(),
        node_key: Some(ME),
        netmap: Some(snapshot),
        home_derp: Some(1),
        wake_relay: None,
        last_error: None,
        active_peers: Arc::new(BTreeSet::new()),
        direct_paths: Arc::default(),
    };
    let mut json = status_for_test(&status, true, &tailnet.load());
    assert_eq!(json["state"], "running");
    assert_eq!(json["peers"].as_array().unwrap().len(), 5);
    json["name"] = serde_json::json!("ts");
    serde_json::from_value::<rivulet_control::types::TailscaleStatus>(json)
        .expect("the shape of tailscale.status");

    // A keep-alive changes nothing.
    assert!(!map.apply(session.next().unwrap(), 101).any());

    // Field patches, online and last-seen changes; a patch for an unknown
    // peer and a ping request are ignored.
    assert!(map.apply(session.next().unwrap(), 102).peers);
    let laptop = &map.peers[&LAPTOP];
    assert_eq!(laptop.derp_region(), 2);
    assert_eq!(laptop.endpoints, ["198.51.100.11:41641".parse().unwrap()]);
    assert_eq!(laptop.last_seen.0, Some(102));
    assert_eq!(map.peers[&NAS].online, Some(true));
    assert!(!map.peers.contains_key(&999));

    // A peer leaves, another joins with its user's profile.
    assert!(map.apply(session.next().unwrap(), 103).peers);
    assert!(!map.peers.contains_key(&PHONE) && map.peers.contains_key(&DESK));
    assert_eq!(
        map.user_profiles[&map.peers[&DESK].user].login_name,
        "third@github"
    );

    // Only new region scores: the regions stay.
    assert!(map.apply(session.next().unwrap(), 104).derp_map);
    assert_eq!(map.derp_map.regions.len(), 4);
    let scores = &map.derp_map.home_params.as_ref().unwrap().region_score;
    assert_eq!((scores.get(&1), scores[&2]), (None, 0.8));

    // The named filters replace everything, `PacketFilter` included.
    assert!(map.apply(session.next().unwrap(), 105).other);
    let mut acl = filter(&map);
    assert_eq!(
        acl.inbound(&ipv4_tcp(LAPTOP_V4, SELF_V4, 80), now),
        Verdict::Denied
    );
    assert_eq!(
        acl.inbound(&ipv4_tcp([100, 70, 1, 2], SELF_V4, 22), now),
        Verdict::Allowed
    );

    // New DNS settings without extra records.
    assert!(map.apply(session.next().unwrap(), 106).other);
    tailnet.set(View::new(&map, Some(&ME), true, None));
    assert_eq!(
        dns.lookup(&name("db.tail1234.ts.net"), false),
        NameLookup::NotFound
    );

    // This node again, with its home region.
    let changes = map.apply(session.next().unwrap(), 107);
    assert!(changes.node && !changes.peers);
    let me = map.node.as_ref().unwrap();
    assert_eq!(me.hostinfo.net_info.as_ref().unwrap().preferred_derp, 2);
    assert!(session.next().is_none());
}

#[test]
fn registration_answers() {
    let answers: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(REGISTER).unwrap();
    let answer = |name: &str| -> RegisterResponse {
        let json = serde_json::to_vec(&answers[name]).unwrap();
        decode("/machine/register", &json).unwrap()
    };
    let login = answer("needs_login");
    assert!(!login.machine_authorized && login.auth_url.starts_with("https://"));
    let done = answer("logged_in");
    assert!(done.machine_authorized && done.auth_url.is_empty());
    assert_eq!(done.login.login_name, "someone@github");
    let approval = answer("needs_approval");
    assert!(!approval.machine_authorized && approval.auth_url.is_empty());
    assert!(answer("key_expired").node_key_expired);
    assert!(!answer("refused").error.is_empty());
}
