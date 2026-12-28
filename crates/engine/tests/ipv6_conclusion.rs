//! The direct path's conclusion that IPv6 is unreachable, kept per
//! network: restored at the start and on rejoining the network, shadowed by
//! an IPv6 attempt on the first direct connection there, backed off when
//! that fails and overturned when it connects. Detection, the backoff
//! sequence and the file are covered by the unit tests of `adaptation`
//! and `conclusions`.
mod support;
use rivulet_control::{
    Event, EventKind, EventSource, Handler, Update,
    methods::{Reply, Request},
    types::{Empty, NetworkKind, PathFact, PathObservation},
};
use rivulet_engine::{Engine, Platform, PlatformNetwork};
use rivulet_tun::{DefaultInterface, DefaultRoutes};
use serde_json::json;
use std::{sync::Arc, time::Duration};
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn wifi() -> PlatformNetwork {
    let mut routes = DefaultRoutes {
        ipv4: Some(DefaultInterface {
            index: 0,
            name: "en0".into(),
            gateway: Some("192.168.1.1".parse().unwrap()),
        }),
        ..DefaultRoutes::default()
    };
    routes.set_addresses(&["192.168.1.20".parse().unwrap()]);
    PlatformNetwork {
        routes,
        kind: Some(NetworkKind::Wifi),
        wifi_name: Some("Home".into()),
        subnets: vec!["192.168.1.0/24".parse().unwrap()],
        ..PlatformNetwork::default()
    }
}

fn cellular() -> PlatformNetwork {
    let mut routes = DefaultRoutes {
        ipv4: Some(DefaultInterface {
            index: 1,
            name: "pdp_ip0".into(),
            gateway: None,
        }),
        ..DefaultRoutes::default()
    };
    routes.set_addresses(&["10.64.0.2".parse().unwrap()]);
    PlatformNetwork {
        routes,
        kind: Some(NetworkKind::Cellular),
        ..PlatformNetwork::default()
    }
}

async fn network(engine: &Engine) -> String {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let Ok(Reply::DaemonInfoMethod(info)) =
            engine.handle(Request::DaemonInfoMethod(Empty {})).await
        else {
            panic!("daemon.info failed")
        };
        if let Some(network) = info.network {
            return network.id;
        }
        assert!(std::time::Instant::now() < deadline, "no network");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn observations(engine: &Engine) -> Vec<PathObservation> {
    let Ok(Reply::ObservationsList(list)) =
        engine.handle(Request::ObservationsList(Empty {})).await
    else {
        panic!("observations.list failed")
    };
    list.into_iter()
        .filter(|o| o.fact == PathFact::Ipv6Unreachable)
        .collect()
}

async fn switch(engine: &Engine, to: PlatformNetwork) -> String {
    let mut changes = engine.events().subscribe(&[EventKind::NetworkChanged]);
    engine.platform_network_changed(to);
    loop {
        match tokio::time::timeout(Duration::from_secs(10), changes.recv())
            .await
            .expect("a network change")
        {
            Update::Event(notice) => {
                if let Event::NetworkChanged(change) = notice.event
                    && let Some(network) = change.network
                {
                    return network.id;
                }
            }
            other => panic!("{other:?}"),
        }
    }
}

/// A direct connection to `name:port` through the engine that carries a
/// message both ways.
async fn direct(f: &Fixture, name: &str, port: u16) {
    let (_, sink) = f.hub.sink("L1", None).await;
    let (mut client, answer) = offer_stream(&f.hub, &sink, "in", domain(name, port));
    assert!(matches!(outcome(answer).await, Outcome::Accepted(_)));
    client.write_all(b"ping").await.unwrap();
    let mut back = [0; 4];
    client.read_exact(&mut back).await.unwrap();
    assert_eq!(&back, b"ping");
}

/// Echoes every connection to `listener`.
fn echo(listener: tokio::net::TcpListener) {
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (mut r, mut w) = stream.split();
                let _ = tokio::io::copy(&mut r, &mut w).await;
            });
        }
    });
}

/// Waits for `check` to hold of the IPv6 observations.
async fn until(engine: &Engine, what: &str, check: impl Fn(&[PathObservation]) -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        if check(&observations(engine).await) {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_network_keeps_its_conclusion_until_a_shadow_connects() {
    let dns = DnsServer::start().await;
    let v4 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = v4.local_addr().unwrap().port();
    echo(v4);
    dns.set("dual.test", &["127.0.0.1", "::1"]);
    let config = json!({
        "dns": {"servers": [dns.entry("local")], "final": "local"},
        "nodes": [{"type": "fake", "name": "proxy", "label": "proxy"}],
        "rules": [{"domain": "proxied.test", "to": "proxy"}],
        "final": "direct",
    })
    .to_string();
    let hub = Hub::new();
    let dir = tempfile::tempdir().unwrap();
    let options = || {
        let mut o = listener_options(&dir);
        o.platform = Some(Platform::new(Arc::new(|_| Ok(())), None, wifi()));
        o
    };
    // Learn the network's identifier, then keep a conclusion for it.
    let engine = Engine::start(hub.registry(), options(), &config)
        .await
        .unwrap();
    let home = network(&engine).await;
    assert!(observations(&engine).await.is_empty());
    engine.shutdown();
    drop(engine);
    std::fs::write(
        dir.path().join("state/network-conclusions.json"),
        json!({"version": 1, "ipv6_unreachable": {home.clone(): {
            "first_evidence_ms": 1_000, "last_evidence_ms": 2_000, "evidence": 3,
            "failures": 4, "facts": {"route": false, "global_address": false},
            "seen_ms": std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64,
        }}})
        .to_string(),
    )
    .unwrap();

    let f = Fixture {
        engine: Engine::start(hub.registry(), options(), &config)
            .await
            .unwrap(),
        hub,
        dir,
    };
    assert_eq!(network(&f.engine).await, home);
    until(&f.engine, "restored at the start", |o| {
        o.len() == 1 && o[0].remembered && o[0].expires_ms.is_none()
    })
    .await;
    let restored = observations(&f.engine).await.remove(0);
    assert_eq!(restored.started_ms, 1_000);
    assert_eq!(restored.last_evidence_ms, Some(2_000));
    // Another network has none; rejoining restores it.
    switch(&f.engine, cellular()).await;
    until(&f.engine, "none on cellular", <[_]>::is_empty).await;
    assert_eq!(switch(&f.engine, wifi()).await, home);
    until(&f.engine, "restored on rejoining", |o| o.len() == 1).await;

    // Neither time nor a proxied connection makes an attempt.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (_, sink) = f.hub.sink("L1", None).await;
    let (_client, answer) = offer_stream(&f.hub, &sink, "in", domain("proxied.test", 443));
    assert!(matches!(outcome(answer).await, Outcome::Accepted(_)));
    tokio::time::sleep(Duration::from_millis(300)).await;
    let [o] = &observations(&f.engine).await[..] else {
        panic!()
    };
    assert!(o.next_shadow_ms.unwrap() <= now_ms(), "{o:?}");
    kept(&f, "nothing tried", |k| {
        k["ipv6_unreachable"][&home]["failures"] == 4
    })
    .await;

    // The first direct connection is shadowed; nothing listens on IPv6,
    // so the attempt fails and the next one waits (the fifth failure in a
    // row: 80 minutes).
    direct(&f, "dual.test", port).await;
    until(&f.engine, "a failed shadow backs off", |o| {
        o.len() == 1 && o[0].next_shadow_ms.unwrap() > now_ms() + 79 * 60_000
    })
    .await;
    kept(&f, "the failure is saved", |k| {
        k["ipv6_unreachable"][&home]["failures"] == 5
    })
    .await;

    // IPv6 answers now; rejoining the network shadows the next direct
    // connection at once, which connects and overturns the conclusion.
    let Ok(v6) = tokio::net::TcpListener::bind(("::1", port)).await else {
        eprintln!("no IPv6 loopback: skipping the overturn");
        return;
    };
    echo(v6);
    let mut cleared = f
        .engine
        .events()
        .subscribe(&[EventKind::ObservationCleared]);
    switch(&f.engine, cellular()).await;
    switch(&f.engine, wifi()).await;
    direct(&f, "dual.test", port).await;
    tokio::time::timeout(Duration::from_secs(10), cleared.recv())
        .await
        .expect("overturned");
    assert!(observations(&f.engine).await.is_empty());
    kept(&f, "the overturn is saved", |k| {
        k["ipv6_unreachable"][&home].is_null()
    })
    .await;
}

/// Waits for the saved conclusions, written in the background, to satisfy
/// `check`.
async fn kept(f: &Fixture, what: &str, check: impl Fn(&serde_json::Value) -> bool) {
    let path = f.dir.path().join("state/network-conclusions.json");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let kept = std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or(serde_json::Value::Null);
        if check(&kept) {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "{what}: {kept}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}
