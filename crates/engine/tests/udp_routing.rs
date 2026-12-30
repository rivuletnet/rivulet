//! A multiplexed UDP association with one working route and stalled DNS.
mod support;
use rivulet_core::{buf::BufPool, component::BoxFuture, datagram::Datagram, error::FlowError};
use rivulet_dns::{PlatformAnswer, PlatformResolver, Question};
use rivulet_engine::{Platform, PlatformNetwork};
use serde_json::json;
use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
    time::Duration,
};
use support::*;
use tokio::sync::{Notify, Semaphore};

struct Held {
    asked: Notify,
    names: Mutex<HashSet<String>>,
    release: Semaphore,
}

impl PlatformResolver for Held {
    fn lookup<'a>(
        &'a self,
        _: u32,
        question: &'a Question,
    ) -> BoxFuture<'a, Result<PlatformAnswer, FlowError>> {
        Box::pin(async move {
            self.names
                .lock()
                .unwrap()
                .insert(question.name().to_ascii());
            self.asked.notify_one();
            let _ = self.release.acquire().await;
            Ok(PlatformAnswer::NameError)
        })
    }
}

async fn association() -> (Arc<Held>, Fixture, ClientDatagrams) {
    let held = Arc::new(Held {
        asked: Notify::new(),
        names: Mutex::default(),
        release: Semaphore::new(0),
    });
    let profile = json!({
        "nodes": [{"type": "fake", "name": "echo", "label": "echo"}],
        "rules": [{"ip_cidr": "10.0.0.0/8", "resolve": true, "to": "echo"}],
        "final": "echo",
        "dns": {"servers": [{"type": "system", "name": "network"}], "final": "network"}
    });
    let f = start_with_listener(&profile.to_string(), |o| {
        let mut network = PlatformNetwork::default();
        network.routes.ipv4 = Some(rivulet_tun::DefaultInterface {
            index: 7,
            name: "if7".into(),
            gateway: None,
        });
        o.platform = Some(
            Platform::new(Arc::new(|_| Ok(())), None, network).with_dns_resolver(held.clone()),
        );
    })
    .await;
    let (_, sink) = f.hub.sink("L1", None).await;
    let (client, rx) = offer_datagrams(&f.hub, &sink, "in");
    assert!(matches!(outcome(rx).await, Outcome::Accepted(_)));
    (held, f, client)
}

#[tokio::test(start_paused = true)]
async fn closing_during_a_lookup_releases_the_buffer_before_dns_answers() {
    let (held, f, client) = association().await;
    let pool = BufPool::new(1024);
    let mut payload = pool.allocate(0, 1024, 0);
    payload.commit(1024);
    client
        .to_engine
        .send(Datagram {
            peer: domain("held.test", 443),
            payload,
        })
        .unwrap();
    tokio::time::timeout(WAIT, held.asked.notified())
        .await
        .unwrap();
    assert_eq!(pool.stats().used, 1024);
    drop(client);
    f.wait_flows(0).await;
    assert_eq!(pool.stats().used, 0);
}

#[tokio::test(start_paused = true)]
async fn stalled_lookups_are_bounded_and_do_not_displace_an_open_route() {
    let (held, f, mut client) = association().await;
    let fast = socket("192.0.2.1:443");
    client.send(fast.clone(), b"open");
    assert_eq!(
        client.recv(WAIT).await,
        Some((fast.clone(), b"open".to_vec()))
    );

    let slow = |i| domain(&format!("held{i}.test"), 443);
    for n in 0..33 {
        client.send(slow(1), &[n]);
    }
    tokio::time::timeout(WAIT, held.asked.notified())
        .await
        .unwrap();
    // A reply from the open route is a barrier behind each burst.
    for burst in [2..=4095, 4096..=8192] {
        for i in burst {
            client.send(slow(i), b"x");
        }
        client.send(fast.clone(), b"still open");
        assert_eq!(
            client.recv(WAIT).await,
            Some((fast.clone(), b"still open".to_vec()))
        );
        assert_eq!(f.hub.opens("echo"), 1);
    }
    tokio::time::timeout(WAIT, async {
        while held.names.lock().unwrap().len() < 256 {
            held.asked.notified().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(held.names.lock().unwrap().len(), 256);
    held.release.close();
    let mut first = Vec::new();
    let mut others = HashSet::new();
    for _ in 0..32 + 255 {
        let (peer, bytes) = client.recv(WAIT).await.unwrap();
        if peer == slow(1) {
            first.extend(bytes);
        } else {
            assert!(others.insert(peer));
        }
    }
    assert_eq!(first, (0..32).collect::<Vec<_>>());
    assert_eq!(others, (2..=256).map(slow).collect());
    client.send(slow(8192), b"room");
    assert_eq!(
        client.recv(WAIT).await,
        Some((slow(8192), b"room".to_vec()))
    );
    assert_eq!(f.hub.opens("echo"), 258);
    drop(client);
    f.wait_flows(0).await;
}

#[tokio::test(start_paused = true)]
async fn a_full_association_keeps_active_peers_until_idle() {
    let profile = json!({
        "nodes": [{"type": "fake", "name": "echo", "label": "echo"}],
        "final": "echo"
    });
    let f = start_with_listener(&profile.to_string(), |o| {
        o.udp_idle_timeout = Duration::from_secs(10);
    })
    .await;
    let (_, sink) = f.hub.sink("L1", None).await;
    let (mut client, rx) = offer_datagrams(&f.hub, &sink, "in");
    assert!(matches!(outcome(rx).await, Outcome::Accepted(_)));
    let peer = |port| socket(&format!("192.0.2.1:{port}"));
    for i in 1..=4096 {
        client.send(peer(i), b"x");
        assert_eq!(client.recv(WAIT).await, Some((peer(i), b"x".to_vec())));
    }
    tokio::time::advance(Duration::from_secs(6)).await;
    client.send(peer(4097), b"full");
    client.send(peer(1), b"active");
    assert_eq!(client.recv(WAIT).await, Some((peer(1), b"active".to_vec())));
    assert_eq!(f.hub.opens("echo"), 4096);
    tokio::time::advance(Duration::from_secs(5)).await;
    tokio::task::yield_now().await;
    client.send(peer(4097), b"space");
    assert_eq!(
        client.recv(WAIT).await,
        Some((peer(4097), b"space".to_vec()))
    );
    client.send(peer(1), b"same");
    assert_eq!(client.recv(WAIT).await, Some((peer(1), b"same".to_vec())));
    assert_eq!(f.hub.opens("echo"), 4097);
    drop(client);
    f.wait_flows(0).await;
}
