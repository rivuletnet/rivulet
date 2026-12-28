//! Network identity: the engine identifies the network the platform
//! reports at the start and on every change, announces it with
//! `network_changed`, reports it in `daemon.info`, and every flow carries
//! the network it was admitted on. Waiting for a missing neighbor entry is
//! covered by the unit tests of `fingerprint`.
mod support;
use rivulet_control::{
    Event, EventKind, EventSource, EventSubscription, Handler, Update,
    methods::{Reply, Request},
    types::{
        ConfigInput, DnsQuery, Empty, Explain, ExplainSubject, Flow, FlowFilter, FlowPage,
        FlowScope, NetworkChangeKind, NetworkChanged, NetworkIdentity, NetworkKind,
        NetworkNameSource, NetworkNaming, PlanRequest, WifiNameReport,
    },
};
use rivulet_engine::{Engine, EngineOptions, Platform, PlatformNetwork};
use rivulet_tun::{DefaultInterface, DefaultRoutes};
use serde_json::json;
use std::sync::Arc;
use support::*;
use tokio::io::AsyncWriteExt;

fn config() -> String {
    json!({
        "nodes": [{"type": "fake", "name": "a", "label": "a"}],
        "final": "a",
    })
    .to_string()
}

fn wifi(gateway: &str, name: Option<&str>) -> PlatformNetwork {
    let mut routes = DefaultRoutes {
        ipv4: Some(DefaultInterface {
            index: 0,
            name: "en0".into(),
            gateway: Some(gateway.parse().unwrap()),
        }),
        ..DefaultRoutes::default()
    };
    routes.set_addresses(&["192.168.1.20".parse().unwrap()]);
    PlatformNetwork {
        routes,
        dns_servers: vec![format!("{gateway}:53").parse().unwrap()],
        kind: Some(NetworkKind::Wifi),
        wifi_name: name.map(str::to_owned),
        subnets: vec!["192.168.1.0/24".parse().unwrap()],
        ..PlatformNetwork::default()
    }
}

fn cellular(gateway: &str) -> PlatformNetwork {
    let mut routes = DefaultRoutes {
        ipv4: Some(DefaultInterface {
            index: 0,
            name: "pdp_ip0".into(),
            gateway: Some(gateway.parse().unwrap()),
        }),
        ..DefaultRoutes::default()
    };
    routes.set_addresses(&["10.64.3.9".parse().unwrap()]);
    PlatformNetwork {
        routes,
        kind: Some(NetworkKind::Cellular),
        subnets: vec!["10.64.0.0/16".parse().unwrap()],
        ..PlatformNetwork::default()
    }
}

fn on(network: PlatformNetwork) -> impl FnOnce(&mut EngineOptions) {
    move |options| {
        options.platform = Some(Platform::new(Arc::new(|_| Ok(())), None, network));
    }
}

async fn current(engine: &Engine) -> Option<NetworkIdentity> {
    info(engine).await.0
}

async fn info(engine: &Engine) -> (Option<NetworkIdentity>, bool) {
    let Ok(Reply::DaemonInfoMethod(info)) =
        engine.handle(Request::DaemonInfoMethod(Empty {})).await
    else {
        panic!("daemon.info failed")
    };
    (info.network, info.network_resolving)
}

/// The network once known: when the gateway's entry was missing at the
/// start, after the engine read the neighbor table again.
async fn settled(engine: &Engine) -> Option<NetworkIdentity> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let (network, resolving) = info(engine).await;
        if !resolving {
            return network;
        }
        assert!(std::time::Instant::now() < deadline, "still resolving");
        assert_eq!(network, None, "no network while resolving");
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

async fn active(engine: &Engine) -> Vec<Flow> {
    let Ok(Reply::FlowsList(list)) = engine
        .handle(Request::FlowsList(FlowPage {
            offset: 0,
            limit: 100,
            filter: FlowFilter::default(),
            scope: FlowScope::Active,
            sort: Default::default(),
            since_ms: None,
            until_ms: None,
        }))
        .await
    else {
        panic!("flows.list failed")
    };
    list.flows
}

async fn network_of(engine: &Engine, host: &str) -> Option<String> {
    active(engine)
        .await
        .into_iter()
        .find(|flow| flow.domain.as_deref() == Some(host))
        .unwrap_or_else(|| panic!("no flow to {host}"))
        .network_id
}

async fn next_change(events: &mut EventSubscription) -> NetworkChanged {
    loop {
        match tokio::time::timeout(WAIT, events.recv()).await.unwrap() {
            Update::Event(notice) => {
                if let Event::NetworkChanged(change) = notice.event {
                    return change;
                }
            }
            other => panic!("{other:?}"),
        }
    }
}

#[tokio::test]
async fn the_platforms_network_is_identified_on_every_change() {
    let home = wifi("192.168.1.1", Some("Home"));
    let f = start_with_listener(&config(), |options| {
        on(home.clone())(options);
        fake_sleep(options);
    })
    .await;
    let first = current(&f.engine).await.expect("identified at the start");
    assert_eq!(first.kind, NetworkKind::Wifi);
    assert_eq!(first.name, "Home");
    assert_eq!(first.wifi_name.as_deref(), Some("Home"));
    assert_eq!(first.gateway.as_deref(), Some("192.168.1.1"));
    assert_eq!(first.id.len(), 16);

    let mut changes = f.engine.events().subscribe(&[EventKind::NetworkChanged]);
    let mut warnings = f.engine.events().subscribe(&[EventKind::RoutesChanged]);
    let mut ends = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let (client, remote) = f.connect("L1", domain("home.test", 443)).await;
    assert_eq!(
        network_of(&f.engine, "home.test").await.as_deref(),
        Some(first.id.as_str())
    );

    // To cellular: another network, announced with the change.
    f.engine.platform_network_changed(cellular("10.64.0.1"));
    let change = next_change(&mut changes).await;
    assert_eq!(change.previous.as_deref(), Some(first.id.as_str()));
    assert_eq!(change.change, NetworkChangeKind::Interface);
    let mobile = change.network.clone().expect("on cellular");
    assert_eq!(mobile.kind, NetworkKind::Cellular);
    assert_eq!(mobile.name, "Cellular");
    assert_ne!(mobile.id, first.id);
    assert_eq!(current(&f.engine).await, Some(mobile.clone()));
    // `routes_changed` describes the change.
    let change = loop {
        match tokio::time::timeout(WAIT, warnings.recv()).await.unwrap() {
            Update::Event(notice) => {
                if let Event::RoutesChanged(change) = notice.event {
                    break change;
                }
            }
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(change.change, rivulet_control::RoutesChangeKind::Interface);

    // A flow keeps the network it was admitted on; new ones get the new one.
    let (other, other_remote) = f.connect("L1", domain("mobile.test", 443)).await;
    assert_eq!(
        network_of(&f.engine, "home.test").await.as_deref(),
        Some(first.id.as_str())
    );
    assert_eq!(
        network_of(&f.engine, "mobile.test").await.as_deref(),
        Some(mobile.id.as_str())
    );
    drop((client, remote));
    let end = loop {
        match tokio::time::timeout(WAIT, ends.recv()).await.unwrap() {
            Update::Event(notice) => match notice.event {
                Event::FlowClosed(end) if end.domain.as_deref() == Some("home.test") => break end,
                _ => {}
            },
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(end.network_id.as_deref(), Some(first.id.as_str()));
    drop((other, other_remote));

    // Another cellular network is the same network.
    f.engine.platform_network_changed(cellular("100.70.0.1"));
    let change = next_change(&mut changes).await;
    assert_eq!(change.previous.as_deref(), Some(mobile.id.as_str()));
    assert_eq!(change.network.as_ref().map(|n| &n.id), Some(&mobile.id));

    // Back home: the same identifier as before.
    f.engine.platform_network_changed(home.clone());
    let change = next_change(&mut changes).await;
    assert_eq!(change.network, Some(first.clone()));
    // Another Wi-Fi network with the same gateway and subnet differs by
    // its name.
    f.engine
        .platform_network_changed(wifi("192.168.1.2", Some("Cafe")));
    let cafe = next_change(&mut changes).await.network.unwrap();
    assert_ne!(cafe.id, first.id);
    assert_eq!(cafe.name, "Cafe");
    // Without a Wi-Fi name: the gateway, subnet and name servers.
    f.engine.platform_network_changed(wifi("192.168.1.3", None));
    let unnamed = next_change(&mut changes).await.network.unwrap();
    assert_eq!(unnamed.name, "Wi-Fi · 192.168.1.3");
    assert!(unnamed.wifi_name.is_none());

    // A wake looks again; on the same network that is no change, so the
    // next one announced is going offline.
    let mut resumes = f.engine.events().subscribe(&[EventKind::SystemResumed]);
    let asleep = std::time::Instant::now();
    f.engine.platform_will_sleep();
    sleep_for(std::time::Duration::from_secs(60));
    f.engine.platform_did_wake();
    // What passed between the two calls counts too.
    let slept = 60_000..=60_000 + asleep.elapsed().as_millis() as u64;
    let Update::Event(notice) = tokio::time::timeout(WAIT, resumes.recv()).await.unwrap() else {
        panic!("events lost");
    };
    let Event::SystemResumed(resume) = notice.event else {
        panic!("not a wake: {:?}", notice.event);
    };
    assert!(slept.contains(&resume.slept_ms), "{resume:?}");

    // Offline: no network, and flows admitted meanwhile carry none.
    f.engine
        .platform_network_changed(PlatformNetwork::default());
    let change = next_change(&mut changes).await;
    assert_ne!(change.change, NetworkChangeKind::Resumed);
    assert_eq!(change.previous.as_deref(), Some(unnamed.id.as_str()));
    assert_eq!(change.network, None);
    assert_eq!(current(&f.engine).await, None);
    let (client, remote) = f.connect("L1", domain("offline.test", 443)).await;
    assert_eq!(network_of(&f.engine, "offline.test").await, None);
    drop((client, remote));

    // The key is kept: after a restart the network has the same identifier.
    f.stop().await;
    let mut options = listener_options(&f.dir);
    on(home)(&mut options);
    let engine = Engine::start(f.hub.registry(), options, &config())
        .await
        .unwrap();
    assert_eq!(current(&engine).await, Some(first));
}

/// The name servers of a Wi-Fi network come over DHCP and, a moment later,
/// in a router advertisement, with an IPv6 address.
#[tokio::test]
async fn name_servers_that_come_late_make_no_other_network() {
    let joining = |connection| PlatformNetwork {
        connection: Some(connection),
        ..wifi("192.168.1.1", None)
    };
    let complete = |connection, dns: &str| {
        let mut network = joining(connection);
        network.routes.set_addresses(&[
            "192.168.1.20".parse().unwrap(),
            "2001:db8::20".parse().unwrap(),
        ]);
        network.dns_servers.push(dns.parse().unwrap());
        network
    };
    let f = start_with_listener(&config(), on(complete(1, "[fd00::1]:53"))).await;
    let home = current(&f.engine).await.unwrap();
    let mut changes = f.engine.events().subscribe(&[EventKind::NetworkChanged]);

    // Connected again: known once the name servers are all there.
    f.engine
        .platform_network_changed(PlatformNetwork::default());
    assert_eq!(next_change(&mut changes).await.network, None);
    f.engine.platform_network_changed(joining(2));
    f.engine
        .platform_network_changed(complete(2, "[fd00::1]:53"));
    let change = next_change(&mut changes).await;
    assert_eq!(change.previous, None);
    assert_eq!(change.network, Some(home.clone()));

    // Another name server while connected, and the address goes.
    f.engine.platform_network_changed(joining(2));
    let change = next_change(&mut changes).await;
    assert_eq!(change.previous.as_deref(), Some(home.id.as_str()));
    assert_eq!(change.network, Some(home.clone()));
    assert_eq!(list(&f.engine).await, std::slice::from_ref(&home));

    // Straight to another Wi-Fi network with the same gateway, subnet and
    // even address: another network, noticed although no route changed.
    let mut office = joining(3);
    office.dns_servers.push("[fd00::2]:53".parse().unwrap());
    f.engine.platform_network_changed(office);
    let change = next_change(&mut changes).await;
    assert_eq!(change.previous.as_deref(), Some(home.id.as_str()));
    assert_ne!(change.network.unwrap().id, home.id);
    assert_eq!(list(&f.engine).await.len(), 2);

    // One without IPv6 name servers is waited for the first time only.
    let plain = |connection| PlatformNetwork {
        connection: Some(connection),
        ..wifi("192.168.1.9", None)
    };
    f.engine.platform_network_changed(plain(4));
    let cafe = next_change(&mut changes).await.network.unwrap();
    f.engine
        .platform_network_changed(PlatformNetwork::default());
    assert_eq!(next_change(&mut changes).await.network, None);
    let asked = std::time::Instant::now();
    f.engine.platform_network_changed(plain(5));
    assert_eq!(next_change(&mut changes).await.network, Some(cafe.clone()));
    assert!(asked.elapsed() < std::time::Duration::from_secs(2));
    // It was another one that looks like it: its name servers tell.
    let mut other = plain(5);
    other.dns_servers.push("[fd00::9]:53".parse().unwrap());
    f.engine.platform_network_changed(other);
    let change = next_change(&mut changes).await;
    assert_eq!(change.previous.as_deref(), Some(cafe.id.as_str()));
    assert_ne!(change.network.unwrap().id, cafe.id);
}

async fn list(engine: &Engine) -> Vec<NetworkIdentity> {
    let Ok(Reply::NetworkList(list)) = engine.handle(Request::NetworkList(Empty {})).await else {
        panic!("network.list failed")
    };
    list
}

async fn set_name(
    engine: &Engine,
    network: &str,
    name: Option<&str>,
) -> Result<NetworkIdentity, String> {
    match engine
        .handle(Request::NetworkSetName(NetworkNaming {
            network: network.into(),
            name: name.map(str::to_owned),
        }))
        .await
    {
        Ok(Reply::NetworkSetName(network)) => Ok(network),
        Ok(other) => panic!("{other:?}"),
        Err(e) => Err(format!("{e:?}")),
    }
}

async fn report(
    engine: &Engine,
    network: &str,
    name: Option<&str>,
) -> Result<NetworkIdentity, String> {
    match engine
        .handle(Request::NetworkReportWifiName(WifiNameReport {
            network: network.into(),
            wifi_name: name.map(str::to_owned),
        }))
        .await
    {
        Ok(Reply::NetworkReportWifiName(network)) => Ok(network),
        Ok(other) => panic!("{other:?}"),
        Err(e) => Err(format!("{e:?}")),
    }
}

async fn next_named(events: &mut EventSubscription) -> NetworkIdentity {
    loop {
        match tokio::time::timeout(WAIT, events.recv()).await.unwrap() {
            Update::Event(notice) => {
                if let Event::NetworkNamed(network) = notice.event {
                    return network;
                }
            }
            other => panic!("{other:?}"),
        }
    }
}

/// Names: the user's, a Wi-Fi name an app reports (as on macOS and Android,
/// where the platform's snapshot has none), and the derived one; kept
/// across restarts by identifier, which the names leave alone.
#[tokio::test]
async fn networks_are_named_by_the_user_and_by_reported_wifi_names() {
    let home = wifi("192.168.1.1", None);
    let f = start_with_listener(&config(), on(home.clone())).await;
    let first = current(&f.engine).await.expect("identified at the start");
    assert_eq!(first.name, "Wi-Fi · 192.168.1.1");
    assert_eq!(first.name_source, NetworkNameSource::Derived);
    let mut named = f.engine.events().subscribe(&[EventKind::NetworkNamed]);

    // An app reports the Wi-Fi name it read.
    let reported = report(&f.engine, &first.id, Some("home-5g")).await.unwrap();
    assert_eq!(reported.id, first.id, "the identifier stays");
    assert_eq!(
        (reported.name.as_str(), reported.name_source),
        ("home-5g", NetworkNameSource::Wifi)
    );
    assert_eq!(next_named(&mut named).await, reported);
    assert_eq!(current(&f.engine).await, Some(reported.clone()));
    // Only for the current Wi-Fi network.
    let err = report(&f.engine, "0000000000000000", Some("x"))
        .await
        .unwrap_err();
    assert!(err.contains("not the current network"), "{err}");

    // The user names it, through `current`.
    let mine = set_name(&f.engine, "current", Some("家里")).await.unwrap();
    assert_eq!(
        (mine.name.as_str(), mine.name_source),
        ("家里", NetworkNameSource::User)
    );
    assert_eq!(mine.wifi_name.as_deref(), Some("home-5g"));
    assert_eq!(next_named(&mut named).await, mine);
    // The same name again changes nothing and sends nothing.
    assert_eq!(
        set_name(&f.engine, &first.id, Some("家里")).await.unwrap(),
        mine
    );
    let err = set_name(&f.engine, "0000000000000000", Some("x"))
        .await
        .unwrap_err();
    assert!(err.contains("NotFound"), "{err}");

    // Cellular cannot take a Wi-Fi name; the list has both, current first.
    let mut changes = f.engine.events().subscribe(&[EventKind::NetworkChanged]);
    f.engine.platform_network_changed(cellular("10.64.0.1"));
    let mobile = next_change(&mut changes).await.network.unwrap();
    let err = report(&f.engine, &mobile.id, Some("x")).await.unwrap_err();
    assert!(err.contains("not a Wi-Fi network"), "{err}");
    let networks = list(&f.engine).await;
    assert_eq!(networks.len(), 2);
    assert_eq!(networks[0].id, mobile.id);
    assert_eq!(networks[1], mine);
    // A past network can be named too.
    let renamed = set_name(&f.engine, &first.id, Some("家")).await.unwrap();
    assert_eq!(next_named(&mut named).await, renamed);

    // Back home without the app: the remembered names, the same identifier.
    f.engine.platform_network_changed(home.clone());
    let back = next_change(&mut changes).await.network.unwrap();
    assert_eq!(back.id, first.id);
    assert_eq!(back.name, "家");
    assert_eq!(back.wifi_name.as_deref(), Some("home-5g"));

    // Dropping the user's name falls back to the Wi-Fi name, then the
    // derived one when the app no longer reads it.
    let cleared = set_name(&f.engine, "current", None).await.unwrap();
    assert_eq!(cleared.name, "home-5g");
    let cleared = report(&f.engine, &first.id, None).await.unwrap();
    assert_eq!(cleared.name, "Wi-Fi · 192.168.1.1");
    assert_eq!(cleared.name_source, NetworkNameSource::Derived);
    set_name(&f.engine, "current", Some("家里")).await.unwrap();

    // Kept across restarts.
    f.stop().await;
    let mut options = listener_options(&f.dir);
    on(home)(&mut options);
    let engine = Engine::start(f.hub.registry(), options, &config())
        .await
        .unwrap();
    let again = current(&engine).await.unwrap();
    assert_eq!(
        (again.id.as_str(), again.name.as_str()),
        (first.id.as_str(), "家里")
    );
}

/// Rules on the current network: every new flow and lookup is decided for the
/// network the device is on by then, flows that are open stay as they are.
#[tokio::test]
async fn rules_follow_the_network() {
    let (office_dns, other_dns) = (DnsServer::start().await, DnsServer::start().await);
    office_dns.set("site.test", &["192.0.2.1"]);
    other_dns.set("site.test", &["192.0.2.2"]);
    let config = |rules: serde_json::Value| {
        json!({
            "nodes": [
                {"type": "fake", "name": "a", "label": "a"},
                {"type": "fake", "name": "b", "label": "b"},
                {"type": "fake", "name": "c", "label": "c"},
            ],
            "rules": rules,
            "final": "c",
            "dns": {
                "servers": [office_dns.entry("office"), other_dns.entry("other")],
                "rules": [{"wifi_ssid": "Office", "server": "office"}],
                "final": "other",
            },
        })
        .to_string()
    };
    let rules = json!([
        {"name": "office", "wifi_ssid": "Office", "to": "a"},
        {"network_type": "cellular", "to": "b"},
    ]);
    // The platform gives no Wi-Fi name, as on macOS and Android.
    let f = start_with_listener(&config(rules), on(wifi("192.168.1.1", None))).await;
    let id = current(&f.engine).await.unwrap().id;
    let explain = async || {
        let subject = ExplainSubject::Destination("site.test:443".into());
        let Ok(Reply::RouteExplain(explain)) = f
            .engine
            .handle(Request::RouteExplain(Explain::from(subject)))
            .await
        else {
            panic!("route.explain failed")
        };
        explain
    };
    let answer = async || {
        let query = DnsQuery {
            domain: "site.test".into(),
            query_type: None,
            origin: None,
        };
        let answer = f.engine.dns_query(&query).await.unwrap();
        answer["result"]["addresses"][0].clone()
    };
    let first_rule = |explain: &serde_json::Value| {
        explain["trace"]["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["event"] == "rule")
            .unwrap()["reason"]
            .clone()
    };

    let (unnamed, remote) = f.connect("L1", domain("site.test", 443)).await;
    assert_eq!(remote.name, "c");
    assert_eq!(answer().await, "192.0.2.2");
    let explained = explain().await;
    assert_eq!(
        first_rule(&explained),
        "wifi_name_unavailable",
        "{explained}"
    );

    // The app reports the name: no other network, yet other rules match.
    report(&f.engine, &id, Some("Office")).await.unwrap();
    let (office, office_remote) = f.connect("L1", domain("site.test", 443)).await;
    assert_eq!(office_remote.name, "a");
    assert_eq!(answer().await, "192.0.2.1", "not the answer cached before");

    // Candidate rules are previewed for the network the device is on.
    let request = PlanRequest {
        input: ConfigInput::Patch(
            json!([{"op": "replace_rule", "section": "rules", "rule": "office",
                "value": {"not": {"wifi_ssid": "Office"}, "to": "b"}}])
            .to_string(),
        ),
        base_dir: None,
        target: None,
        facts: None,
        file: false,
        profile: None,
    };
    let Ok(Reply::RoutePreviewMethod(preview)) =
        f.engine.handle(Request::RoutePreviewMethod(request)).await
    else {
        panic!("route.preview failed")
    };
    let after: Vec<_> = preview
        .changed
        .iter()
        .map(|c| c.after.outbound.as_deref())
        .collect();
    assert_eq!(after, [Some("c")], "{preview:?}");

    let mut changes = f.engine.events().subscribe(&[EventKind::NetworkChanged]);
    f.engine.platform_network_changed(cellular("10.64.0.1"));
    next_change(&mut changes).await;
    let (_mobile, remote) = f.connect("L1", domain("site.test", 443)).await;
    assert_eq!(remote.name, "b");
    assert_eq!(answer().await, "192.0.2.2");
    assert_eq!(first_rule(&explain().await), "wifi_ssid");
    // Open flows went on through the change.
    assert_eq!(f.engine.flow_count(), 3);
    drop((unnamed, office, office_remote));

    // A reload keeps the network.
    f.apply(
        &config(json!([{"network_type": "cellular", "to": "a"}])),
        None,
    )
    .await
    .unwrap();
    let (_reloaded, remote) = f.connect("L1", domain("site.test", 443)).await;
    assert_eq!(remote.name, "a");

    // Offline is not "another network".
    f.apply(
        &config(json!([{"not": {"network_type": "wifi"}, "to": "a"}])),
        None,
    )
    .await
    .unwrap();
    f.engine
        .platform_network_changed(PlatformNetwork::default());
    next_change(&mut changes).await;
    let (_offline, remote) = f.connect("L1", domain("site.test", 443)).await;
    assert_eq!(remote.name, "c");
    assert_eq!(first_rule(&explain().await), "network_unknown");
}

/// Without DNS rules, the answer to a hijacked name follows the route it
/// would take on the current network.
#[tokio::test]
async fn inferred_dns_follows_the_network() {
    let config = json!({
        "nodes": [{"type": "fake", "name": "a", "label": "a"}],
        "rules": [{"wifi_ssid": "Office", "action": "reject"}],
        "final": "a",
    });
    let f = start_with_listener(&config.to_string(), on(wifi("192.168.1.1", None))).await;
    let id = current(&f.engine).await.unwrap().id;
    let answered = async || {
        let query = DnsQuery {
            domain: "site.test".into(),
            query_type: None,
            origin: None,
        };
        f.engine.dns_query(&query).await.unwrap()["fact_key"].clone()
    };
    assert_eq!(answered().await, "dns.answer.proxy");
    report(&f.engine, &id, Some("Office")).await.unwrap();
    assert_eq!(answered().await, "dns.answer.block");
    report(&f.engine, &id, Some("Cafe")).await.unwrap();
    assert_eq!(answered().await, "dns.answer.proxy");
}

/// The static check says what the platform needs to know a Wi-Fi name.
#[tokio::test]
async fn checks_note_what_a_wifi_name_takes() {
    let hub = Hub::new();
    let text = json!({
        "nodes": [{"type": "fake", "name": "a", "label": "a"}],
        "rules": [{"not": {"any": [{"wifi_ssid": "Office"}, {"port": 1}]}, "to": "a"}],
        "final": "a",
    })
    .to_string();
    let report = rivulet_engine::check(&hub.registry(), &text, None)
        .await
        .unwrap();
    let notes: Vec<_> = report.notes.iter().map(|n| n.path.as_str()).collect();
    if cfg!(target_os = "linux") {
        assert!(notes.is_empty(), "{notes:?}");
    } else {
        assert_eq!(notes, ["/rules"]);
    }
}

/// iOS gives the name with the network; the same addresses under another
/// name are another network.
#[tokio::test]
async fn rules_follow_a_name_that_changes_alone() {
    let config = json!({
        "nodes": [
            {"type": "fake", "name": "a", "label": "a"},
            {"type": "fake", "name": "b", "label": "b"},
        ],
        "rules": [{"wifi_ssid": "Office", "to": "a"}],
        "final": "b",
    });
    let f = start_with_listener(&config.to_string(), on(wifi("192.168.1.1", Some("Cafe")))).await;
    let (_cafe, remote) = f.connect("L1", domain("site.test", 443)).await;
    assert_eq!(remote.name, "b");
    let mut changes = f.engine.events().subscribe(&[EventKind::NetworkChanged]);
    f.engine
        .platform_network_changed(wifi("192.168.1.1", Some("Office")));
    next_change(&mut changes).await;
    let (_office, remote) = f.connect("L1", domain("site.test", 443)).await;
    assert_eq!(remote.name, "a");
}

/// The name of the loopback interface, which on Windows is a translated one.
fn loopback() -> String {
    #[cfg(windows)]
    {
        let all = rivulet_windows::net::interfaces().unwrap();
        all.into_iter().find(|i| i.is_loopback()).unwrap().name
    }
    #[cfg(not(windows))]
    String::from(if cfg!(target_os = "macos") {
        "lo0"
    } else {
        "lo"
    })
}

/// Flows end when what their sockets are bound to is lost: those opened
/// offline once there is a network, those on an address the machine no
/// longer has a few seconds after the change, unless they still receive.
/// The others go on.
#[tokio::test]
async fn flows_on_a_lost_address_end() {
    // Loopback stands for an interface that exists, with and without the
    // address it had.
    let lo = loopback();
    let on_lo = |address: &str| {
        let mut network = wifi("192.168.1.1", None);
        network.routes.ipv4.as_mut().unwrap().name = lo.clone();
        network.routes.set_addresses(&[address.parse().unwrap()]);
        network
    };
    let config = json!({
        "nodes": [{"type": "fake", "name": "a", "label": "a", "delay_ms": 200}],
        "final": "a",
    });
    let f = start_with_listener(&config.to_string(), |options| {
        options.platform = Some(
            Platform::new(Arc::new(|_| Ok(())), None, on_lo("127.0.0.1")).with_bound_sockets(),
        );
    })
    .await;
    let mut changes = f.engine.events().subscribe(&[EventKind::RoutesChanged]);
    let mut closed = async || loop {
        if let Update::Event(notice) = tokio::time::timeout(WAIT, changes.recv()).await.unwrap()
            && let Event::RoutesChanged(change) = notice.event
        {
            break change.closed;
        }
    };
    let mut ends = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    let _kept = f.connect("L1", domain("kept.test", 443)).await;

    f.engine
        .platform_network_changed(PlatformNetwork::default());
    assert_eq!(closed().await, 0);
    let (_, sink) = f.hub.sink("L1", None).await;
    let (_offline, answer) = offer_datagrams_to(&f.hub, &sink, "in", domain("offline.test", 9000));
    assert!(matches!(outcome(answer).await, Outcome::Accepted(_)));
    f.wait_flows(2).await;
    // Dialed offline, connected once there is a network: on that one.
    let (_lost, closed_then) = tokio::join!(f.connect("L1", domain("lost.test", 443)), async {
        f.wait_flows(3).await;
        f.engine.platform_network_changed(on_lo("192.0.2.20"));
        closed().await
    });
    assert_eq!(closed_then, 1);
    let end = flow_end(&mut ends).await;
    assert_eq!(end.domain.as_deref(), Some("offline.test"));
    let (mut client, mut remote) = f.connect("L1", domain("answering.test", 443)).await;

    f.engine.platform_network_changed(cellular("10.64.0.1"));
    assert_eq!(closed().await, 0);
    remote.io.write_all(b"still here").await.unwrap();
    assert_eq!(read_exact(&mut client, 10).await, b"still here");

    // Longer than the time an address may be away.
    let end = tokio::time::timeout(WAIT * 2, ends.recv()).await.unwrap();
    let Update::Event(rivulet_control::Notice {
        event: Event::FlowClosed(end),
        ..
    }) = end
    else {
        panic!("{end:?}")
    };
    assert_eq!(end.domain.as_deref(), Some("lost.test"));
    let mut left: Vec<_> = active(&f.engine)
        .await
        .into_iter()
        .filter_map(|flow| flow.domain)
        .collect();
    left.sort();
    assert_eq!(left, ["answering.test", "kept.test"]);
}

/// Without a platform, the engine reads the system's network itself while
/// it follows it: the default route's interface and the gateway's entry in
/// the neighbor table. Only reads; nothing is sent.
#[tokio::test]
async fn the_systems_network_is_identified_at_the_start() {
    let f = start_with_listener(&config(), |o| o.watch_network = true).await;
    let routes = rivulet_tun::default_routes(&[]).unwrap();
    let network = settled(&f.engine).await;
    let Some(interface) = routes.ipv4.as_ref().or(routes.ipv6.as_ref()) else {
        assert_eq!(network, None, "offline");
        return;
    };
    let network = network.expect("a default route is a network");
    let kind = match rivulet_tun::link_kind(&interface.name) {
        rivulet_tun::LinkKind::Wifi => NetworkKind::Wifi,
        rivulet_tun::LinkKind::Wired => NetworkKind::Wired,
        rivulet_tun::LinkKind::Cellular => NetworkKind::Cellular,
        rivulet_tun::LinkKind::Other => NetworkKind::Other,
    };
    assert_eq!(network.kind, kind);
    assert_eq!(
        network.gateway,
        interface.gateway.map(|g| g.to_string()),
        "{network:?}"
    );
    // The same network on another start with the same key.
    f.stop().await;
    let mut options = listener_options(&f.dir);
    options.watch_network = true;
    let engine = Engine::start(f.hub.registry(), options, &config())
        .await
        .unwrap();
    assert_eq!(settled(&engine).await.map(|n| n.id), Some(network.id));
    // Without following the network there is none.
    engine.shutdown();
    let engine = Engine::start(f.hub.registry(), listener_options(&f.dir), &config())
        .await
        .unwrap();
    assert_eq!(current(&engine).await, None);
}
