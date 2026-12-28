//! Replay synthetic application traffic through the real control handler.
use super::*;
use rivulet_control::types::{FlowList, FlowScope, InsightReportQuery, InsightServices};
use serde_json::Value;
use tokio::time::{sleep, timeout};

pub(super) async fn services(f: &Fixture, network: Option<String>) -> InsightServices {
    let Reply::InsightServicesMethod(report) = f
        .engine
        .handle(Request::InsightServicesMethod(InsightServicesQuery {
            network,
        }))
        .await
        .unwrap()
    else {
        panic!()
    };
    report
}

async fn list(f: &Fixture, network: &str, scope: FlowScope, service: &str) -> FlowList {
    let params = json!({"scope":scope,"filter":{"network_id":network,"service":service}});
    let Reply::FlowsList(list) = f
        .engine
        .handle(Request::FlowsList(serde_json::from_value(params).unwrap()))
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(list.total, list.flows.len() as u64);
    assert!(
        list.flows
            .iter()
            .all(|flow| flow.network_id.as_deref() == Some(network)
                && flow.registrable_domain.as_deref() == Some(service)
                && flow.service.is_none())
    );
    list
}

async fn refused(f: &Fixture, host: &str) {
    let (_, sink) = f.hub.sink("L1", None).await;
    let (_client, answer) = offer_stream(&f.hub, &sink, "in", domain(host, 443));
    assert!(matches!(outcome(answer).await, Outcome::Rejected(_)));
}

#[tokio::test]
async fn first_failure_rejection_and_exact_network_pages() {
    let profile = json!({
        "nodes":[{"type":"fake","name":"a","label":"a"},{"type":"fake","name":"bad","label":"bad","mode":"fail_dns"}],
        "rules":[{"name":"deny-play","domain":"play.cedars.test","action":"reject"},
            {"domain":["www.cedars.test","www.cedars.test.example"],"to":"bad"}],
        "final":"a"
    });
    let s = Scenario::configured(&profile.to_string(), |_| {}).await;
    let f = &s.f;
    let wifi = s.network().await;
    refused(f, "www.cedars.test").await;
    let first = s.services().await;
    assert_eq!(first.activity.len(), 1);
    assert_eq!(first.activity[0].domain, "www.cedars.test");
    assert_eq!(first.activity[0].state, "failed");
    assert_eq!(
        first.activity[0].failure,
        Some(rivulet_control::types::TimingStage::Resolve)
    );
    assert!(first.activity[0].connect_ms.is_none());
    assert!(first.sites.iter().all(|s| s.icon_domain.is_none()));
    s.at(1);
    refused(f, "play.cedars.test").await;
    refused(f, "www.cedars.test.example").await;
    let _mail = f.connect("L1", domain("mail.cedars.test", 443)).await;
    let _login = f.connect("L1", domain("accounts.cedars.test", 443)).await;
    let _unrelated = f.connect("L1", domain("other.test", 443)).await;
    let report = s.services().await;
    let find = |host: &str| report.activity.iter().find(|a| a.domain == host).unwrap();
    assert_eq!(find("play.cedars.test").state, "rejected");
    assert!(find("play.cedars.test").failure.is_none());
    assert_eq!(find("mail.cedars.test").state, "active");
    assert_eq!(find("accounts.cedars.test").state, "active");
    assert_eq!(find("www.cedars.test.example").state, "failed");
    assert!(
        report
            .activity
            .iter()
            .all(|a| json!(a).get("labels").is_none())
    );
    let active = list(f, &wifi, FlowScope::Active, "cedars.test").await;
    let closed = list(f, &wifi, FlowScope::Closed, "cedars.test").await;
    let rejected = list(f, &wifi, FlowScope::Rejected, "cedars.test").await;
    assert_eq!((active.total, closed.total, rejected.total), (2, 1, 1));
    let failure = &closed.flows[0];
    assert_eq!((failure.uploaded_bytes, failure.downloaded_bytes), (0, 0));
    assert_eq!(failure.domain.as_deref(), Some("www.cedars.test"));
    assert_eq!(
        failure.end.as_ref().unwrap().reason,
        rivulet_control::FlowEndReason::Error
    );
    let refusal = rejected.flows[0].rejection.as_ref().unwrap();
    assert_eq!(refusal.reason, "rule 1 (deny-play)");
    assert!(refusal.details.is_some());
    assert_eq!(rejected.flows[0].route.reason, refusal.reason);
    for scope in [FlowScope::Active, FlowScope::Closed, FlowScope::Rejected] {
        assert_eq!(list(f, "other", scope, "cedars.test").await.total, 0);
        assert_eq!(list(f, &wifi, scope, "edars.test").await.total, 0);
    }
    quality::save(
        "activity.json",
        json!({
            "services":report, "active":active, "closed":closed, "rejected":rejected,
            "filter":{"network_id":wifi,"service":"cedars.test"}
        }),
    );
    let at = failure.ended_ms.unwrap();
    for (since, until, count) in [(at, at + 1, 1), (at - 1, at, 0), (at + 1, at + 2, 0)] {
        let page = json!({"scope":"closed", "since_ms":since,"until_ms":until,
            "filter":{"network_id":wifi,"service":"cedars.test"}});
        let Reply::FlowsList(result) = f
            .engine
            .handle(Request::FlowsList(serde_json::from_value(page).unwrap()))
            .await
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(result.total, count);
    }
    // Add successful mail traffic to the same aggregate as the failed visit.
    s.at(2);
    s.exchange(&domain("mail.cedars.test", 443), 1, false).await;
    let mixed = s.services().await;
    let counts: Vec<_> = mixed
        .rows
        .iter()
        .filter(|r| r.key.name.as_deref() == Some("cedars.test"))
        .map(|r| &r.counts)
        .collect();
    assert_eq!(counts.iter().map(|c| c.flows).sum::<u64>(), 2);
    assert_eq!(counts.iter().map(|c| c.failed).sum::<u64>(), 1);
    quality::save(
        "mixed.json",
        json!({
            "services":mixed, "active":active, "closed":list(f, &wifi, FlowScope::Closed, "cedars.test").await,
            "rejected":rejected, "filter":{"network_id":wifi,"service":"cedars.test"}
        }),
    );
    let mut query = InsightReportQuery {
        keep: Some(vec![]),
        ..Default::default()
    };
    let mut saw_flow = false;
    loop {
        let Reply::InsightReportMethod(page) = f
            .engine
            .handle(Request::InsightReportMethod(query))
            .await
            .unwrap()
        else {
            panic!()
        };
        for line in page.lines {
            assert!(!line.contains("cedars.test"), "{line}");
            saw_flow |= serde_json::from_str::<Value>(&line).unwrap()["kind"] == "flow";
        }
        let Some(after) = page.next else { break };
        query = InsightReportQuery {
            after: Some(after),
            ..Default::default()
        };
    }
    assert!(saw_flow);

    // Reload only the rule for the failed host. The earlier failure remains attributable to
    // the old generation and the active retry must use the new route.
    let mut retry = profile;
    retry["rules"][1] = json!({"name":"retry","domain":"www.cedars.test","to":"a"});
    let generation = f.apply(&retry.to_string(), None).await.unwrap();
    s.at(3);
    let _retry = f.connect("L1", domain("www.cedars.test", 443)).await;
    let latest = list(f, &wifi, FlowScope::Active, "cedars.test").await;
    let current = latest
        .flows
        .iter()
        .find(|r| r.domain == failure.domain)
        .unwrap();
    assert_eq!(current.generation, generation);
    assert_ne!(generation, failure.generation);
    assert_eq!(current.route.reason, "rule 2 (retry)");
    assert_eq!(current.route.outbound, "a");
    let retry_report = s.services().await;
    let retried = retry_report
        .activity
        .iter()
        .find(|a| a.domain == "www.cedars.test")
        .unwrap();
    assert_eq!(retried.state, "active");
    assert!(retried.failure.is_none());
    let prior = list(f, &wifi, FlowScope::Closed, "cedars.test").await;
    assert!(prior.flows.iter().any(|r| r.id == failure.id
        && r.generation == failure.generation
        && r.route.outbound == "bad"));
    quality::save(
        "retry.json",
        json!({
            "services":s.services().await, "active":latest, "closed":prior,
            "rejected":list(f, &wifi, FlowScope::Rejected, "cedars.test").await,
            "filter":{"network_id":wifi,"service":"cedars.test"}
        }),
    );
    s.switch(cellular()).await;
    assert!(s.services().await.activity.is_empty());
    refused(f, "play.cedars.test").await;
    assert_eq!(s.services().await.activity.len(), 1);
    assert_eq!(
        list(f, &wifi, FlowScope::Rejected, "cedars.test")
            .await
            .total,
        1
    );
    assert!(
        services(f, Some(wifi))
            .await
            .activity
            .iter()
            .any(|a| a.domain == "www.cedars.test")
    );
    s.at(19);
    assert!(s.services().await.activity.is_empty());
}

#[tokio::test]
async fn routing_dns_is_visible_before_a_flow_exists_and_timed_once() {
    use rivulet_dns::hickory_proto::op::{Message, ResponseCode};
    let dns = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let profile = json!({
        "dns":{"strategy":"ipv4_only","servers":[{"type":"udp","name":"local","server":"127.0.0.1",
            "port":dns.local_addr().unwrap().port(),"detour":"direct"}],"final":"local"},
        "nodes":[{"type":"fake","name":"a","label":"a","milestones":[["connected",100]]}],
        "rules":[{"ip_cidr":"127.0.0.0/8","resolve":true,"to":"a"}],"final":"a"
    });
    let s = Scenario::configured(&profile.to_string(), |_| {}).await;
    let f = &s.f;
    let net = s.network().await;
    let (_, sink) = f.hub.sink("L1", None).await;
    let (_client, answer) = offer_stream(&f.hub, &sink, "in", domain("chatgpt.com", 443));
    let mut buf = [0; 4096];
    let (n, peer) = timeout(WAIT, dns.recv_from(&mut buf))
        .await
        .unwrap()
        .unwrap();
    let req = Message::from_vec(&buf[..n]).unwrap();
    let report = s.services().await;
    assert_eq!(report.activity.len(), 1);
    assert_eq!(report.activity[0].state, "resolving");
    assert_eq!(report.activity[0].domain, "chatgpt.com");
    assert_eq!(
        list(f, &net, FlowScope::Active, "chatgpt.com").await.total,
        0
    );
    quality::save("resolving.json", &report);
    sleep(Duration::from_millis(25)).await;
    let mut reply = Message::response(req.metadata.id, req.metadata.op_code);
    reply.metadata.recursion_available = true;
    reply.metadata.response_code = ResponseCode::NXDomain;
    reply.add_query(req.queries[0].clone());
    dns.send_to(&reply.to_vec().unwrap(), peer).await.unwrap();
    timeout(WAIT, async {
        while list(f, &net, FlowScope::Active, "chatgpt.com").await.total == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(s.services().await.activity[0].state, "connecting");
    let _remote = f.hub.remote().await;
    assert!(matches!(outcome(answer).await, Outcome::Accepted(_)));
    let page = list(f, &net, FlowScope::Active, "chatgpt.com").await;
    let timing = page.flows[0].timing.as_ref().unwrap();
    assert!(timing.route_dns_ms.unwrap() >= 24.);
    assert!(timing.routing_ms.unwrap() >= timing.route_dns_ms.unwrap());
    assert!(timing.resolve_ms.is_none());
    assert!(timing.connect_ms.unwrap() >= 99.);
    let live = s.services().await;
    assert_eq!(live.activity[0].state, "active");
    assert_eq!(live.activity[0].routing_ms, timing.routing_ms);
    assert_eq!(live.activity[0].connect_ms, timing.connect_ms);
    quality::save("route-timing.json", page);
}

#[tokio::test]
async fn first_read_a_minute_after_a_short_connection_keeps_its_measured_stages() {
    let profile = json!({
        "nodes":[{"type":"fake","name":"a","label":"a","milestones":[["connected",12]]}],
        "final":"a"
    });
    let s = Scenario::configured(&profile.to_string(), |_| {}).await;
    let wifi = s.network().await;
    s.exchange(&domain("quick.cedars.test", 443), 1, false)
        .await;
    // Never poll during the dial, relay, or close.
    s.at(1);
    let report = s.services().await;
    let page = list(&s.f, &wifi, FlowScope::Closed, "cedars.test").await;
    let t = page.flows[0].timing.as_ref().unwrap();
    assert!(t.routing_ms.is_some() && t.connect_ms.unwrap() >= 11.);
    let visit = &report.activity[0];
    assert_eq!(visit.state, "closed");
    assert_eq!(visit.routing_ms, t.routing_ms);
    assert_eq!(visit.connect_ms, t.connect_ms);
    assert!(visit.failure.is_none());
    quality::save("short-visit.json", &report);
}

#[tokio::test]
async fn live_transfers_beat_idle_connections_and_repeated_tiny_pulses() {
    let f = start_with_listener(&config(), |o| {
        o.platform = Some(Platform::new(Arc::new(|_| Ok(())), None, wifi()));
        o.sample_interval = Duration::from_millis(40);
    })
    .await;
    timeout(WAIT, async {
        while services(&f, None).await.network.is_none() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let (mut client, mut remote) = f.connect("L1", domain("www.youtube.com", 443)).await;
    let (mut late, mut server) = f.connect("L1", socket("192.0.2.1:80")).await;
    let request = b"GET / HTTP/1.1\r\nHost: late.test\r\n\r\n";
    late.write_all(request).await.unwrap();
    read_exact(&mut server.io, request.len()).await;
    let first = services(&f, None).await;
    assert_eq!(first.activity[0].domain, "late.test");
    assert_eq!(first.activity[1].domain, "www.youtube.com");
    let mut traffic = f.engine.events().subscribe(&[EventKind::Traffic]);
    for _ in 0..2 {
        sleep(Duration::from_millis(3)).await;
        remote.io.write_all(b".").await.unwrap();
        read_exact(&mut client, 1).await;
        timeout(WAIT, async {
            loop {
                if let Update::Event(n) = traffic.recv().await
                    && let Event::Traffic(t) = n.event
                    && t.flows.iter().any(|flow| flow.downloaded_bytes > 0)
                {
                    break;
                }
            }
        })
        .await
        .unwrap();
    }
    let quiet = services(&f, None).await;
    assert_eq!(quiet.activity[0].domain, "late.test");
    assert!(quiet.activity[1].last_active_ms > quiet.activity[0].last_active_ms);
    remote.io.write_all(&[0; 512]).await.unwrap();
    read_exact(&mut client, 512).await;
    let resumed = services(&f, None).await;
    assert_eq!(resumed.activity[0].domain, "www.youtube.com");
    assert_eq!(resumed.activity[1], first.activity[0]);
    let mut ends = f.engine.events().subscribe(&[EventKind::FlowClosed]);
    late.shutdown().await.unwrap();
    // The app went first: the site that closes before it answers failed.
    assert_eq!(server.io.read(&mut [0; 8]).await.unwrap(), 0);
    server.io.shutdown().await.unwrap();
    flow_end(&mut ends).await;
    let ended = services(&f, None).await;
    assert_eq!(ended.activity[1].state, "closed");
    assert_eq!(
        ended.activity[1].last_active_ms,
        first.activity[0].last_active_ms
    );
}

#[tokio::test]
async fn completed_hosts_outlive_samples_and_signal_truncation() {
    let profile =
        json!({"nodes":[{"type":"fake","name":"a","label":"a","mode":"fail_dns"}],"final":"a"});
    let s = Scenario::configured(&profile.to_string(), |o| o.recent_flows = 3).await;
    for i in 0..220 {
        refused(&s.f, &format!("h{i}.test")).await;
    }
    let report = s.services().await;
    assert_eq!(report.activity.len(), 220);
    assert!(report.rows.len() < report.activity.len());
    assert!(!report.activity_truncated);
    s.at(5);
    // The first read rolls the slot. It can still see all keys until the
    // asynchronous writer replaces the in-memory slot with its disk form.
    let trimmed = timeout(WAIT, async {
        loop {
            let r = s.services().await;
            if r.rows.len() == 51 {
                break r;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(trimmed.activity.len(), 220);
    for i in 220..530 {
        refused(&s.f, &format!("h{i}.test")).await;
    }
    let full = s.services().await;
    assert!(full.activity_truncated);
    assert_eq!(full.activity.len(), 512);
    assert_eq!(full.activity[0].domain, "h529.test");
    assert!(serde_json::to_vec(&full.activity).unwrap().len() < 64 * 1024);
}

#[tokio::test]
async fn a_multiplexed_session_does_not_credit_unrelated_udp_traffic() {
    let s = Scenario::start().await;
    let (_, sink) = s.f.hub.sink("L1", None).await;
    let host = domain("open.spotify.com", 443);
    let (mut client, answer) = offer_datagrams_to(&s.f.hub, &sink, "in", host.clone());
    assert!(matches!(outcome(answer).await, Outcome::Accepted(_)));
    client.send(host, b"first");
    client.recv(WAIT).await.unwrap();
    assert_eq!(s.services().await.activity[0].domain, "open.spotify.com");
    client.send(domain("another.test", 443), b"second");
    client.recv(WAIT).await.unwrap();
    assert!(s.services().await.activity.is_empty());
    let mut ends = s.f.engine.events().subscribe(&[EventKind::FlowClosed]);
    drop(client);
    flow_end(&mut ends).await;
    let report = s.services().await;
    assert!(report.activity.is_empty());
    assert!(report.sites.iter().all(|s| s.icon_domain.is_none()));
}

#[tokio::test]
async fn an_empty_selector_is_visible_before_any_dial() {
    let empty = tempfile::NamedTempFile::new().unwrap();
    let profile = json!({
        "nodes":[{"type":"direct","name":"direct"}],
        "subscriptions":[{"type":"local","name":"feed","path":empty.path()}],
        "final":"feed"
    });
    let s = Scenario::configured(&profile.to_string(), |_| {}).await;
    refused(&s.f, "www.bilibili.com").await;
    let report = s.services().await;
    assert_eq!(report.activity[0].state, "rejected");
    assert_eq!(report.activity[0].domain, "www.bilibili.com");
    let page = list(
        &s.f,
        report.network.as_deref().unwrap(),
        FlowScope::Rejected,
        "bilibili.com",
    )
    .await;
    assert!(page.flows[0].route.reason.contains("no members"));
    assert!(page.flows[0].timing.is_none());
    assert!(report.rows.is_empty());
}
