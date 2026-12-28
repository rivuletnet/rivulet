//! Damaged copies of what other machines send: anybody who reaches the
//! port, peers of the tailnet, relays and the control server.
use crate::{
    damage::Damage,
    disco::Message,
    filter::{Acl, Filter, Header},
    key::NodePublic,
    netmap::Netmap,
    tailcfg::MapResponse,
};
use std::{net::SocketAddr, time::Instant};

#[test]
fn damaged_datagrams_are_refused_or_read() {
    let mut damage = Damage::new(7);
    let v4: SocketAddr = ([192, 0, 2, 1], 41641).into();
    let v6: SocketAddr = "[2001:db8::1]:41641".parse().unwrap();
    let messages = [
        Message::Ping {
            tx: [1; 12],
            node_key: Some(NodePublic([2; 32])),
        },
        Message::Pong {
            tx: [1; 12],
            source: v4,
        },
        Message::CallMeMaybe {
            endpoints: vec![v4, v6],
        },
    ];
    for message in &messages {
        let good = message.encode();
        assert!(Message::parse(&good).is_some());
        for _ in 0..5000 {
            Message::parse(&damage.of(&good));
        }
    }
    let request = crate::stun::request(&[3; 12]);
    let mut answer = vec![1, 1, 0, 12, 0x21, 0x12, 0xa4, 0x42];
    answer.extend_from_slice(&[3; 12]);
    answer.extend_from_slice(&[0, 0x20, 0, 8, 0, 1, 0x12, 0x34, 1, 2, 3, 4]);
    assert!(crate::stun::parse_response(&answer).is_some());
    for good in [request, answer] {
        for _ in 0..5000 {
            crate::stun::parse_response(&damage.of(&good));
        }
    }
}

#[test]
fn damaged_packets_of_a_peer_are_judged() {
    let mut damage = Damage::new(8);
    let now = Instant::now();
    let mut map = Netmap::default();
    map.apply(
        serde_json::from_str(crate::tailcfg::tests::GO_MAP).unwrap(),
        1,
    );
    let mut filter = Filter::default();
    filter.update(Acl::from_netmap(&map), vec![[100, 64, 0, 1].into()]);
    let mut v4 = vec![0x45, 0, 0, 28, 0, 0, 0, 0, 64, 6, 0, 0];
    v4.extend_from_slice(&[100, 64, 0, 2, 100, 64, 0, 1, 1, 2, 0, 22, 0, 0, 0, 0]);
    // An ICMP error that quotes a packet.
    let mut error = v4.clone();
    error[9] = 1;
    error[20..28].copy_from_slice(&[3, 1, 0, 0, 0, 0, 0, 0]);
    error.extend_from_slice(&v4);
    let mut v6 = vec![0x60, 0, 0, 0, 0, 16, 0, 64];
    v6.extend_from_slice(&[0xfd; 32]);
    v6.extend_from_slice(&[17, 0, 1, 4, 0, 0, 0, 0, 1, 2, 0, 53, 0, 8, 0, 0]);
    for good in [v4, error, v6] {
        assert!(Header::parse(&good).is_some());
        for _ in 0..5000 {
            let packet = damage.of(&good);
            filter.outbound(&packet, now);
            filter.inbound(&packet, now);
            crate::ping::advertised_disco_key(&packet);
        }
    }
}

#[test]
fn damaged_maps_are_refused_or_used() {
    let mut damage = Damage::new(9);
    let mut map = Netmap::default();
    let mut used = 0;
    for _ in 0..3000 {
        let json = damage.of(crate::tailcfg::tests::GO_MAP.as_bytes());
        if let Ok(response) = crate::control::decode::<MapResponse>("a map", &json) {
            used += 1;
            map.apply(response, 1);
            Acl::from_netmap(&map);
            map.lasting();
            map.next_expiry(1);
        }
    }
    assert!(used > 100, "{used}");
}
