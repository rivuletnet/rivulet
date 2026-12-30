mod common;
use common::*;
use rivulet_core::{error::FlowErrorKind, tag::Tag};
use rivulet_dns::{
    Cache, GroupOutcome, MemberResult, Question, Upstream, addresses,
    hickory_proto::{op::ResponseCode, rr::RecordType},
};
use rivulet_route::RuleSet;
use serde_json::{Value, json};
use std::{collections::BTreeMap, net::IpAddr, sync::Arc, time::Duration};
use tokio::time::Instant;

fn group(settings: Value, members: &[(&str, Arc<Fake>)]) -> Arc<dyn Upstream> {
    group_with_sets(settings, members, BTreeMap::new())
}
fn group_with_sets(
    settings: Value,
    members: &[(&str, Arc<Fake>)],
    sets: BTreeMap<Tag, RuleSet>,
) -> Arc<dyn Upstream> {
    let factory = rivulet_dns::Factory::new("group").unwrap();
    let validated =
        rivulet_core::component::SettingsFactory::validate(&factory, &settings).unwrap();
    let servers = members
        .iter()
        .map(|(t, s)| (tag(t), s.clone() as Arc<dyn Upstream>))
        .collect();
    let ctx = rivulet_dns::ServerContext::new(
        tag("group"),
        None,
        build_context(CountingDialer::new()),
        Cache::default(),
    )
    .with_servers(servers)
    .with_rule_sets(Arc::new(sets));
    rivulet_dns::ServerFactory::build(&factory, &validated, ctx).unwrap()
}
fn q() -> Question {
    Question::new(&name("site.test"), RecordType::A)
}
fn ips(list: &[&str]) -> Vec<IpAddr> {
    list.iter().map(|s| s.parse().unwrap()).collect()
}

#[tokio::test(start_paused = true)]
async fn first_accepted_answer_wins() {
    let slow = Fake::new("slow", FakeReply::ips(&["10.0.0.1"]).after(300));
    let fast = Fake::new("fast", FakeReply::ips(&["10.0.0.2"]).after(100));
    let g = group(
        json!({"servers": ["slow", "fast"]}),
        &[("slow", slow.clone()), ("fast", fast.clone())],
    );
    let start = Instant::now();
    let exchange = g.exchange(&q()).await;
    assert_eq!(start.elapsed(), Duration::from_millis(100));
    assert_eq!(addresses(&exchange.result.unwrap()), ips(&["10.0.0.2"]));
    let report = exchange.group.unwrap();
    assert!(
        matches!(&report.outcome, GroupOutcome::Selected { server } if server.as_str() == "fast")
    );
    assert!(matches!(report.members[0].result, MemberResult::Cancelled));
    // Private addresses are not filtered by default.
    let lan = Fake::new("lan", FakeReply::ips(&["192.168.1.1"]));
    let g = group(json!({"servers": ["lan"]}), &[("lan", lan)]);
    assert_eq!(
        addresses(&g.exchange(&q()).await.result.unwrap()),
        ips(&["192.168.1.1"])
    );
}

#[tokio::test(start_paused = true)]
async fn rejected_answers_fall_back_to_otherwise_speculatively() {
    // The local server answers fast with an address outside the accepted range.
    let local = Fake::new("local", FakeReply::ips(&["203.0.113.9"]).after(50));
    let remote = Fake::new("remote", FakeReply::ips(&["198.51.100.1"]).after(200));
    let settings = json!({"servers": ["local"], "otherwise": "remote",
                          "accept": {"all_ips": {"ip_cidr": ["10.0.0.0/8"]}}});
    let members = [("local", local.clone()), ("remote", remote.clone())];
    let g = group(settings.clone(), &members);
    let start = Instant::now();
    let exchange = g.exchange(&q()).await;
    // Speculative: the total is the slower of the two, not their sum.
    assert_eq!(start.elapsed(), Duration::from_millis(200));
    assert_eq!(addresses(&exchange.result.unwrap()), ips(&["198.51.100.1"]));
    let report = exchange.group.unwrap();
    assert!(matches!(report.outcome, GroupOutcome::Otherwise));
    assert!(matches!(
        report.members[0].result,
        MemberResult::Answer {
            accepted: Some(false),
            ..
        }
    ));
    let otherwise = report.otherwise.unwrap();
    assert!(otherwise.speculative && otherwise.used);
    // Without speculation the fallback starts after the members finish.
    let mut lazy = settings.clone();
    lazy["speculative"] = json!(false);
    let g = group(lazy, &members);
    let start = Instant::now();
    g.exchange(&q()).await.result.unwrap();
    assert_eq!(start.elapsed(), Duration::from_millis(250));
    // An accepted answer discards the speculative query's result.
    local.set(FakeReply::ips(&["10.1.2.3"]).after(50));
    let g = group(settings, &members);
    let start = Instant::now();
    let exchange = g.exchange(&q()).await;
    assert_eq!(start.elapsed(), Duration::from_millis(50));
    assert_eq!(addresses(&exchange.result.unwrap()), ips(&["10.1.2.3"]));
    let otherwise = exchange.group.unwrap().otherwise.unwrap();
    assert!(otherwise.speculative && !otherwise.used);
    assert_eq!(remote.calls(), 3);
}

#[tokio::test(start_paused = true)]
async fn failures_and_response_codes() {
    let servfail = Fake::new("servfail", FakeReply::code(ResponseCode::ServFail));
    let refused = Fake::new("refused", FakeReply::code(ResponseCode::Refused).after(10));
    let mut timeout = FakeReply::ips(&[]).after(20);
    timeout.error = Some(FlowErrorKind::Timeout);
    let timeout = Fake::new("timeout", timeout);
    let nx = Fake::new("nx", FakeReply::code(ResponseCode::NXDomain).after(30));
    let good = Fake::new("good", FakeReply::ips(&["10.0.0.7"]).after(40));
    let members = [
        ("servfail", servfail),
        ("refused", refused),
        ("timeout", timeout),
        ("nx", nx),
        ("good", good),
    ];
    // NXDOMAIN is a usable answer by default.
    let g = group(
        json!({"servers": ["servfail", "refused", "timeout", "nx", "good"]}),
        &members,
    );
    let exchange = g.exchange(&q()).await;
    assert_eq!(
        exchange.result.unwrap().metadata.response_code,
        ResponseCode::NXDomain
    );
    let report = exchange.group.unwrap();
    let reasons: Vec<_> = report
        .members
        .iter()
        .map(|m| match &m.result {
            MemberResult::Failure { reason } => reason.clone(),
            MemberResult::Answer { rcode, .. } => rcode.clone(),
            MemberResult::Cancelled => "cancelled".into(),
        })
        .collect();
    assert_eq!(
        reasons,
        ["servfail", "refused", "timeout", "nxdomain", "cancelled"]
    );
    // Configured as a failure, NXDOMAIN makes the group wait for the good answer.
    let g = group(
        json!({"servers": ["servfail", "refused", "timeout", "nx", "good"], "fail_on_nxdomain": true}),
        &members,
    );
    assert_eq!(
        addresses(&g.exchange(&q()).await.result.unwrap()),
        ips(&["10.0.0.7"])
    );
    // Only failures: the last failure response is returned.
    let g = group(json!({"servers": ["servfail", "refused"]}), &members);
    let exchange = g.exchange(&q()).await;
    assert_eq!(
        exchange.result.unwrap().metadata.response_code,
        ResponseCode::Refused
    );
    assert!(matches!(
        exchange.group.unwrap().outcome,
        GroupOutcome::Failed
    ));
}

#[tokio::test(start_paused = true)]
async fn unaccepted_answers_and_rule_set_conditions() {
    let foreign = Fake::new("foreign", FakeReply::ips(&["203.0.113.1", "10.0.0.1"]));
    let g = group(
        json!({"servers": ["foreign"], "accept": {"all_ips": {"ip_cidr": "10.0.0.0/8"}}}),
        &[("foreign", foreign.clone())],
    );
    let exchange = g.exchange(&q()).await;
    assert_eq!(addresses(&exchange.result.unwrap()).len(), 2);
    assert!(matches!(
        exchange.group.unwrap().outcome,
        GroupOutcome::NotAccepted { .. }
    ));
    // any_ip accepts the same answer.
    let g = group(
        json!({"servers": ["foreign"], "accept": {"any_ip": {"ip_cidr": "10.0.0.0/8"}}}),
        &[("foreign", foreign.clone())],
    );
    assert!(matches!(
        g.exchange(&q()).await.group.unwrap().outcome,
        GroupOutcome::Selected { .. }
    ));
    // Answer addresses must pass through the accept rule even on the LAN.
    let set = RuleSet::parse(
        rivulet_config::rules::RuleSetFormat::Json,
        br#"{"version": 3, "rules": [{"ip_cidr": ["10.0.0.0/8"]}]}"#,
    )
    .unwrap();
    let g = group_with_sets(
        json!({"servers": ["foreign"], "accept": {"any_ip": {"rule_set": "cn"}}}),
        &[("foreign", foreign)],
        BTreeMap::from([(tag("cn"), set)]),
    );
    assert!(matches!(
        g.exchange(&q()).await.group.unwrap().outcome,
        GroupOutcome::Selected { .. }
    ));
}

#[tokio::test(start_paused = true)]
async fn answers_without_addresses_always_pass() {
    // An empty AAAA answer passes any_ip instead of falling back.
    let member = Fake::new("member", FakeReply::ips(&[]));
    let fallback = Fake::new("fallback", FakeReply::ips(&["2001:db8::1"]));
    let group = group(
        json!({"servers": ["member"], "otherwise": "fallback", "speculative": false,
               "accept": {"any_ip": {"ip_cidr": "10.0.0.0/8"}}}),
        &[("member", member.clone()), ("fallback", fallback.clone())],
    );
    let exchange = group
        .exchange(&Question::new(&name("v4only.test"), RecordType::AAAA))
        .await;
    assert!(exchange.result.unwrap().answers.is_empty());
    let report = serde_json::to_value(exchange.group.unwrap()).unwrap();
    assert_eq!(report["outcome"], "selected");
    assert_eq!(report["members"][0]["accepted"], true);
    assert_eq!(fallback.calls(), 0);
}

fn nested(name: &str, settings: Value, servers: &[(&str, Arc<dyn Upstream>)]) -> Arc<dyn Upstream> {
    build(
        "group",
        name,
        settings,
        CountingDialer::new(),
        &Cache::default(),
        servers,
    )
}

struct Counted {
    inner: Arc<dyn Upstream>,
    starts: Arc<std::sync::atomic::AtomicUsize>,
}

impl Upstream for Counted {
    fn info(&self) -> &rivulet_dns::ServerInfo {
        self.inner.info()
    }

    fn exchange<'a>(
        &'a self,
        question: &'a Question,
    ) -> rivulet_core::component::BoxFuture<'a, rivulet_dns::Exchange> {
        self.starts
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.inner.exchange(question)
    }
}

#[tokio::test(start_paused = true)]
async fn diamonds_expand_once_per_server_and_per_question() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let leaf = Fake::new(
        "leaf",
        FakeReply::ips(&["10.0.0.1", "2001:db8::1"]).after(100),
    );
    let starts = Arc::new(AtomicUsize::new(0));
    let mut root: Arc<dyn Upstream> = leaf.clone();
    const DEPTH: usize = 8;
    for level in 0..DEPTH {
        let child = root.info().tag.as_str();
        let wrap = |side| {
            let name = format!("{side}{level}");
            let inner = nested(&name, json!({"servers": [child]}), &[(child, root.clone())]);
            Arc::new(Counted {
                inner,
                starts: starts.clone(),
            }) as Arc<dyn Upstream>
        };
        let (left, right) = (wrap("left"), wrap("right"));
        let (a, b) = (left.info().tag.as_str(), right.info().tag.as_str());
        root = nested(
            &format!("root{level}"),
            json!({"servers": [a, b]}),
            &[(a, left.clone()), (b, right.clone())],
        );
    }
    let v4 = q();
    let v6 = Question::new(&name("site.test"), RecordType::AAAA);
    let (a, b) = tokio::join!(root.exchange(&v4), root.exchange(&v6));
    assert_eq!(addresses(&a.result.unwrap()), ips(&["10.0.0.1"]));
    assert_eq!(addresses(&b.result.unwrap()), ips(&["2001:db8::1"]));
    assert_eq!(a.group.unwrap().answer_server(), Some(&tag("leaf")));
    assert_eq!(leaf.calls(), 2);
    assert_eq!(starts.load(Ordering::Relaxed), 2 * 2 * DEPTH);
    root.exchange(&v4).await.result.unwrap();
    assert_eq!(leaf.calls(), 3);
}

#[tokio::test(start_paused = true)]
async fn shared_fallback_judges_its_own_answer_and_keeps_its_report() {
    for speculative in [true, false] {
        let leaf = Fake::new("leaf", FakeReply::ips(&["10.0.0.1"]).after(50));
        let fallback = nested(
            "fallback",
            json!({"servers": ["leaf"], "accept": {"all_ips": {"ip_cidr": "10.0.0.0/8"}}}),
            &[("leaf", leaf.clone())],
        );
        let root = nested(
            "root",
            json!({"servers": ["leaf"], "accept": {"all_ips": {"ip_cidr": "192.168.0.0/16"}},
                   "otherwise": "fallback", "speculative": speculative}),
            &[("leaf", leaf.clone()), ("fallback", fallback)],
        );
        let start = Instant::now();
        let exchange = root.exchange(&q()).await;
        assert_eq!(leaf.calls(), 1);
        assert_eq!(start.elapsed(), Duration::from_millis(50));
        assert_eq!(addresses(&exchange.result.unwrap()), ips(&["10.0.0.1"]));
        let report = exchange.group.unwrap();
        assert_eq!(report.answer_server(), Some(&tag("leaf")));
        assert!(matches!(
            report.members[0].result,
            MemberResult::Answer {
                accepted: Some(false),
                ..
            }
        ));
        let otherwise = report.otherwise.unwrap();
        assert!(otherwise.used);
        assert_eq!(otherwise.speculative, speculative);
        let fallback = otherwise.group.unwrap();
        assert!(matches!(
            fallback.members[0].result,
            MemberResult::Answer {
                accepted: Some(true),
                ..
            }
        ));
    }
}

#[tokio::test(start_paused = true)]
async fn cancelling_one_branch_keeps_the_other_consumer_running() {
    let slow = Fake::new("slow", FakeReply::ips(&["10.0.0.1"]).after(100));
    let fast = Fake::new("fast", FakeReply::ips(&["203.0.113.1"]).after(10));
    let race = nested(
        "race",
        json!({"servers": ["slow", "fast"]}),
        &[("slow", slow.clone()), ("fast", fast)],
    );
    let root = nested(
        "root",
        json!({"servers": ["race", "slow"], "accept": {"all_ips": {"ip_cidr": "10.0.0.0/8"}}}),
        &[("race", race), ("slow", slow.clone())],
    );
    let exchange = root.exchange(&q()).await;
    let report = exchange.group.unwrap();
    assert_eq!(report.members[0].answer_server, Some(tag("fast")));
    assert_eq!(report.answer_server(), Some(&tag("slow")));
    assert_eq!(slow.calls(), 1);
    // The last consumer going away must release the whole unfinished graph.
    let before = Arc::strong_count(&slow);
    assert!(
        tokio::time::timeout(Duration::from_millis(1), root.exchange(&q()))
            .await
            .is_err()
    );
    assert_eq!(slow.calls(), 2);
    assert_eq!(Arc::strong_count(&slow), before);
}
