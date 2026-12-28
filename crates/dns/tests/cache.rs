mod common;
use common::*;
use rivulet_dns::{
    Cache, CacheOptions, CachePolicy, CacheStatus, Question, Upstream, addresses,
    hickory_proto::{op::ResponseCode, rr::RecordType},
};
use std::{sync::Arc, time::Duration};
use tokio::time::{Instant, advance, sleep};

fn q(n: &str) -> Question {
    Question::new(&name(n), RecordType::A)
}
fn up(fake: &Arc<Fake>) -> Arc<dyn Upstream> {
    fake.clone()
}

#[tokio::test(start_paused = true)]
async fn hits_age_and_serve_stale_with_refresh() {
    let fake = Fake::new("s", FakeReply::ips(&["10.0.0.1"]));
    let cache = Cache::default();
    let server = up(&fake);
    let first = cache.query(&server, &q("a.test")).await.unwrap();
    assert_eq!(first.status, CacheStatus::Miss);
    assert_eq!(first.message.answers[0].ttl, 60);
    advance(Duration::from_secs(20)).await;
    let hit = cache.query(&server, &q("A.TEST")).await.unwrap();
    assert_eq!(hit.status, CacheStatus::Hit);
    assert_eq!(hit.message.answers[0].ttl, 40);
    assert_eq!(fake.calls(), 1);
    // After expiry the old answer is served at once with a tiny TTL, and refreshed.
    fake.set(FakeReply::ips(&["10.0.0.2"]).after(100));
    advance(Duration::from_secs(41)).await;
    let start = Instant::now();
    let stale = cache.query(&server, &q("a.test")).await.unwrap();
    assert_eq!(stale.status, CacheStatus::Stale);
    assert_eq!(start.elapsed(), Duration::ZERO);
    assert_eq!(stale.message.answers[0].ttl, 1);
    assert_eq!(
        addresses(&stale.message),
        ["10.0.0.1".parse::<std::net::IpAddr>().unwrap()]
    );
    // A second stale hit does not start another refresh.
    cache.query(&server, &q("a.test")).await.unwrap();
    sleep(Duration::from_millis(150)).await;
    assert_eq!(fake.calls(), 2);
    let fresh = cache.query(&server, &q("a.test")).await.unwrap();
    assert_eq!(fresh.status, CacheStatus::Hit);
    assert_eq!(
        addresses(&fresh.message),
        ["10.0.0.2".parse::<std::net::IpAddr>().unwrap()]
    );
}

#[tokio::test(start_paused = true)]
async fn serve_stale_can_be_disabled_and_ttls_clamped() {
    let policy = CachePolicy {
        serve_stale: false,
        min_ttl: 120,
        max_ttl: Some(300),
        ..Default::default()
    };
    let fake = Fake::with_policy("s", FakeReply::ips(&["10.0.0.1"]), policy);
    let server = up(&fake);
    let cache = Cache::default();
    // A 60 s answer is kept for the 120 s minimum.
    let first = cache.query(&server, &q("a.test")).await.unwrap();
    assert_eq!(first.message.answers[0].ttl, 120);
    advance(Duration::from_secs(100)).await;
    assert_eq!(
        cache.query(&server, &q("a.test")).await.unwrap().status,
        CacheStatus::Hit
    );
    advance(Duration::from_secs(30)).await;
    assert_eq!(
        cache.query(&server, &q("a.test")).await.unwrap().status,
        CacheStatus::Miss
    );
    let mut long = FakeReply::ips(&["10.0.0.1"]);
    long.ttl = 86400;
    fake.set(long);
    let capped = cache.query(&server, &q("b.test")).await.unwrap();
    assert_eq!(capped.message.answers[0].ttl, 300);
    // Disabled caching still answers and merges, but never stores.
    let off = Fake::with_policy(
        "off",
        FakeReply::ips(&["10.0.0.1"]),
        CachePolicy {
            enabled: false,
            ..Default::default()
        },
    );
    let server = up(&off);
    cache.query(&server, &q("a.test")).await.unwrap();
    cache.query(&server, &q("a.test")).await.unwrap();
    assert_eq!(off.calls(), 2);
}

#[tokio::test(start_paused = true)]
async fn merges_concurrent_queries() {
    let fake = Fake::new("s", FakeReply::ips(&["10.0.0.1"]).after(100));
    let server = up(&fake);
    let cache = Cache::default();
    let (qa, qb) = (q("a.test"), q("b.test"));
    let (a, b, c) = tokio::join!(
        cache.query(&server, &qa),
        cache.query(&server, &qa),
        cache.query(&server, &qb),
    );
    assert_eq!(a.unwrap().status, CacheStatus::Miss);
    assert_eq!(b.unwrap().status, CacheStatus::Merged);
    assert_eq!(c.unwrap().status, CacheStatus::Miss);
    assert_eq!(fake.calls(), 2);
    // A failure reaches every waiter and is not cached.
    let mut failing = FakeReply::ips(&[]).after(50);
    failing.error = Some(rivulet_core::error::FlowErrorKind::Timeout);
    fake.set(failing);
    let qc = q("c.test");
    let (x, y) = tokio::join!(cache.query(&server, &qc), cache.query(&server, &qc));
    assert_eq!(
        x.unwrap_err().kind,
        rivulet_core::error::FlowErrorKind::Timeout
    );
    assert_eq!(
        y.unwrap_err().kind,
        rivulet_core::error::FlowErrorKind::Timeout
    );
    assert_eq!(fake.calls(), 3);
    assert_eq!(cache.stats().in_flight, 0);
}

#[tokio::test(start_paused = true)]
async fn negative_answers_and_flushes() {
    let mut nx = FakeReply::code(ResponseCode::NXDomain);
    nx.ttl = 30;
    let fake = Fake::new("s", nx);
    let other = Fake::new("t", FakeReply::ips(&["10.0.0.1"]));
    let (server, other_server) = (up(&fake), up(&other));
    let cache = Cache::default();
    cache.query(&server, &q("gone.test")).await.unwrap();
    let hit = cache.query(&server, &q("gone.test")).await.unwrap();
    assert_eq!(hit.status, CacheStatus::Hit);
    assert_eq!(hit.message.metadata.response_code, ResponseCode::NXDomain);
    // SERVFAIL is never cached.
    fake.set(FakeReply::code(ResponseCode::ServFail));
    cache.query(&server, &q("broken.test")).await.unwrap();
    assert_eq!(
        cache
            .query(&server, &q("broken.test"))
            .await
            .unwrap()
            .status,
        CacheStatus::Miss
    );
    // Servers never see each other's entries; flushing one keeps the other.
    cache.query(&other_server, &q("gone.test")).await.unwrap();
    assert_eq!(other.calls(), 1);
    cache.flush_server(&tag("s"));
    assert_eq!(
        cache.query(&server, &q("gone.test")).await.unwrap().status,
        CacheStatus::Miss
    );
    assert_eq!(
        cache
            .query(&other_server, &q("gone.test"))
            .await
            .unwrap()
            .status,
        CacheStatus::Hit
    );
    cache.flush();
    assert_eq!(cache.stats().entries, 0);
}

#[tokio::test(start_paused = true)]
async fn capacity_evicts_least_recently_used() {
    let fake = Fake::new("s", FakeReply::ips(&["10.0.0.1"]));
    let server = up(&fake);
    let cache = Cache::new(CacheOptions {
        capacity: 650,
        ..Default::default()
    });
    for n in ["a.test", "b.test", "c.test"] {
        cache.query(&server, &q(n)).await.unwrap();
    }
    let stats = cache.stats();
    assert!(stats.bytes <= 650 && stats.entries == 2, "{stats:?}");
    // The newest entry survives.
    assert_eq!(
        cache.query(&server, &q("c.test")).await.unwrap().status,
        CacheStatus::Hit
    );
    assert_eq!(
        cache.query(&server, &q("a.test")).await.unwrap().status,
        CacheStatus::Miss
    );
}

#[tokio::test(start_paused = true)]
async fn stale_answers_have_an_age_limit() {
    let policy = CachePolicy {
        max_stale: Duration::from_secs(3600),
        ..Default::default()
    };
    let fake = Fake::with_policy("s", FakeReply::ips(&["10.0.0.1"]), policy);
    let server = up(&fake);
    let cache = Cache::default();
    cache.query(&server, &q("a.test")).await.unwrap();
    // Within the limit after expiry: served stale.
    advance(Duration::from_secs(60 + 1800)).await;
    let stale = cache.query(&server, &q("a.test")).await.unwrap();
    assert_eq!(stale.status, CacheStatus::Stale);
    sleep(Duration::from_millis(10)).await;
    assert_eq!(fake.calls(), 2);
    // The refresh stored a new entry; let it age past expiry plus the limit.
    advance(Duration::from_secs(60 + 3601)).await;
    let old = cache.query(&server, &q("a.test")).await.unwrap();
    assert_eq!(old.status, CacheStatus::Miss);
    assert_eq!(fake.calls(), 3);
    // The default limit is one day.
    assert_eq!(CachePolicy::default().max_stale, Duration::from_secs(86400));
}

#[tokio::test(start_paused = true)]
async fn answers_on_an_unverified_network_are_provisional() {
    let fake = Fake::new("s", FakeReply::ips(&["10.0.0.1"]));
    let cache = Cache::default();
    let server = up(&fake);
    let ip = |s: &str| s.parse::<std::net::IpAddr>().unwrap();
    // An answer from before stays as it is.
    cache.query(&server, &q("kept.test")).await.unwrap();
    cache.set_unverified(true);
    // A login page answers every name with its own address.
    fake.set(FakeReply::ips(&["10.253.0.80"]));
    let hijacked = cache.query(&server, &q("node.test")).await.unwrap();
    assert_eq!(addresses(&hijacked.message), [ip("10.253.0.80")]);
    let hit = cache.query(&server, &q("node.test")).await.unwrap();
    assert_eq!(hit.status, CacheStatus::Hit);
    assert!(hit.message.answers[0].ttl <= 1);
    // Kept at most a second, and never served stale.
    fake.set(FakeReply::ips(&["10.251.0.2"]));
    advance(Duration::from_millis(1100)).await;
    let again = cache.query(&server, &q("node.test")).await.unwrap();
    assert_eq!(again.status, CacheStatus::Miss);
    assert_eq!(addresses(&again.message), [ip("10.251.0.2")]);
    // Once verified, answers stored meanwhile go; older ones stay.
    fake.set(FakeReply::ips(&["10.0.0.9"]));
    cache.set_unverified(false);
    let after = cache.query(&server, &q("node.test")).await.unwrap();
    assert_eq!(after.status, CacheStatus::Miss);
    let kept = cache.query(&server, &q("kept.test")).await.unwrap();
    assert_eq!(kept.status, CacheStatus::Hit);
    assert_eq!(addresses(&kept.message), [ip("10.0.0.1")]);
    // And new answers are cached normally again.
    let normal = cache.query(&server, &q("node.test")).await.unwrap();
    assert_eq!(normal.status, CacheStatus::Hit);
    assert!(normal.message.answers[0].ttl > 1);
}

#[tokio::test(start_paused = true)]
async fn exported_answers_keep_their_age_in_another_cache() {
    let fake = Fake::new("s", FakeReply::ips(&["10.0.0.1"]));
    let cache = Cache::default();
    let server = up(&fake);
    cache.query(&server, &q("a.test")).await.unwrap();
    advance(Duration::from_secs(20)).await;
    let exported = cache.export();
    assert_eq!(exported.len(), 1);
    assert_eq!(exported[0].name, "a.test.");
    assert_eq!(exported[0].age_ms, 20_000);
    // Through JSON, as an upgrade sends it.
    let exported = serde_json::from_slice(&serde_json::to_vec(&exported).unwrap()).unwrap();
    let other = Cache::default();
    assert_eq!(other.import(exported), 1);
    let hit = other.query(&server, &q("a.test")).await.unwrap();
    assert_eq!(hit.status, CacheStatus::Hit);
    assert_eq!(hit.message.answers[0].ttl, 40);
    assert_eq!(fake.calls(), 1);
}

#[tokio::test]
async fn network_change_invalidates_an_answer_ready_for_a_waiter() {
    use rivulet_core::error::FlowErrorKind;
    let cache = Cache::default();
    let fake = Fake::new("system", FakeReply::ips(&["192.0.2.1"]));
    let server = up(&fake);
    let question = q("before-switch.test");
    let mut old = Box::pin(cache.query(&server, &question));
    tokio::select! { biased; _ = &mut old => panic!("exchange task has not run"), _ = std::future::ready(()) => {} }
    tokio::time::timeout(Duration::from_secs(2), async {
        while cache.stats().entries == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    cache.update_network(|| true);
    assert_eq!(old.await.unwrap_err().kind, FlowErrorKind::Cancelled);
    fake.set(FakeReply::ips(&["192.0.2.2"]));
    let new = cache.query(&server, &question).await.unwrap();
    assert_eq!(
        addresses(&new.message),
        [std::net::IpAddr::from([192, 0, 2, 2])]
    );
}

#[tokio::test(start_paused = true)]
async fn handover_preserves_aliases_header_edns_and_individual_ttls() {
    use rivulet_dns::hickory_proto::{
        op::Edns,
        rr::{
            RData, Record,
            rdata::{
                CNAME,
                opt::{ClientSubnet, EdnsOption},
            },
        },
    };
    let fake = Fake::new("s", FakeReply::ips(&["192.0.2.1"]));
    let server = up(&fake);
    let cache = Cache::default();
    let question = q("example.test");
    let mut answer = cache.query(&server, &question).await.unwrap().message;
    let alias = name("Alias.example.test.");
    answer.answers[0].name = alias.clone();
    answer.answers.insert(
        0,
        Record::from_rdata(question.name().clone(), 30, RData::CNAME(CNAME(alias))),
    );
    answer.metadata.checking_disabled = true;
    answer.metadata.authentic_data = true;
    let mut edns = Edns::new();
    edns.set_max_payload(1232).set_dnssec_ok(true);
    answer.edns = Some(edns);
    let saved = cache.export();
    // Exercise both the packed alias and the wire fallback for EDNS options.
    for with_subnet in [false, true] {
        let mut expected = answer.clone();
        if with_subnet {
            let subnet = ClientSubnet::new("192.0.2.0".parse().unwrap(), 24, 0);
            expected
                .edns
                .as_mut()
                .unwrap()
                .options_mut()
                .insert(EdnsOption::Subnet(subnet));
        }
        let mut entry = saved.clone();
        entry[0].message = expected.to_vec().unwrap();
        cache.flush();
        assert_eq!(cache.import(entry), 1);
        advance(Duration::from_secs(9)).await;
        let hit = cache.query(&server, &question).await.unwrap();
        assert_eq!(hit.status, CacheStatus::Hit);
        expected.answers[0].ttl -= 9;
        expected.answers[1].ttl -= 9;
        assert_eq!(hit.message.to_vec().unwrap(), expected.to_vec().unwrap());
    }
    assert_eq!(fake.calls(), 1);
}
