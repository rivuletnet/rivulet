//! What the answers to names say of the network's DNS servers: a name nobody
//! can look up is that name's affair, however often it is asked for.
use super::*;
use rivulet_control::types::{DnsQuery, InsightExportQuery};
use rivulet_core::{component::BoxFuture, error::FlowError};
use rivulet_dns::{PlatformAnswer, PlatformRecord, PlatformResolver, Question};
use tokio::sync::{Notify, Semaphore};

/// What the server of the network does with a name.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Does {
    Answers,
    /// It takes long.
    Late,
    Fails,
    /// The platform gave the question up when the network changed.
    GivesUp,
    /// It says nothing until told to fail.
    Waits,
}

/// As a phone's platform: names go through it, one record type at a time.
struct Names {
    does: Box<dyn Fn(&str) -> Does + Send + Sync>,
    asked: Notify,
    /// Closed when told.
    fail: Semaphore,
}

impl PlatformResolver for Names {
    fn lookup<'a>(
        &'a self,
        _interface: u32,
        question: &'a Question,
    ) -> BoxFuture<'a, Result<PlatformAnswer, FlowError>> {
        Box::pin(async move {
            let name = question.name().to_ascii();
            let failed = |kind| Err(FlowError::new(kind, "no answer"));
            match (self.does)(name.trim_end_matches('.')) {
                Does::Answers => {}
                Does::Late => tokio::time::sleep(Duration::from_millis(150)).await,
                Does::Fails => return failed(FlowErrorKind::Dns),
                Does::GivesUp => return failed(FlowErrorKind::Cancelled),
                Does::Waits => {
                    self.asked.notify_one();
                    let _ = self.fail.acquire().await;
                    return failed(FlowErrorKind::Dns);
                }
            }
            Ok(PlatformAnswer::Records(vec![PlatformRecord {
                name,
                kind: 1,
                // Asked for again every time.
                ttl: 0,
                data: vec![192, 0, 2, 1],
            }]))
        })
    }
}

/// A phone on whose network names starting with `bad` are looked up as
/// `bad` says, and all others are answered at once.
async fn phone(bad: Does) -> (Scenario, Arc<Names>) {
    let names = Arc::new(Names {
        does: Box::new(move |name| match name.starts_with("bad") {
            true => bad,
            false => Does::Answers,
        }),
        asked: Notify::new(),
        fail: Semaphore::new(0),
    });
    let resolver = names.clone();
    let mut network = wifi();
    network.routes.ipv4.as_mut().unwrap().index = 7;
    let mut profile: serde_json::Value = serde_json::from_str(&config()).unwrap();
    profile["dns"] =
        json!({"servers": [{"type": "system", "name": "network"}], "final": "network"});
    let s = Scenario::configured(&profile.to_string(), |o| {
        o.platform =
            Some(Platform::new(Arc::new(|_| Ok(())), None, network).with_dns_resolver(resolver));
    })
    .await;
    for i in 0..2 * USUAL {
        s.look_up(&format!("usual{i}.test"), "A").await;
    }
    s.flows(&domain("one.test", 443), USUAL, 1, false).await;
    s.reference().await;
    (s, names)
}

impl Scenario {
    async fn look_up(&self, name: &str, query_type: &str) {
        let query = DnsQuery {
            domain: name.into(),
            query_type: Some(query_type.into()),
            origin: None,
        };
        let _ = self.f.engine.dns_query(&query).await;
    }
    /// The questions counted so far, and those that got no answer.
    async fn lookups(&self) -> (u64, u64) {
        let query = InsightExportQuery::default();
        let Ok(Reply::InsightExportMethod(export)) = self
            .f
            .engine
            .handle(Request::InsightExportMethod(query))
            .await
        else {
            panic!("insight.export failed")
        };
        let slots = export.current.unwrap().slots;
        let lookups = slots.iter().flat_map(|s| &s.lookups);
        lookups.fold((0, 0), |(asked, failed), l| {
            (asked + l.asked, failed + l.failed)
        })
    }
}

const KINDS: [&str; 3] = ["A", "AAAA", "HTTPS"];

/// An application asks for a name that has no answer, for each kind of record
/// and every few seconds again, while a few others are answered: the server
/// is fine.
#[tokio::test]
async fn one_name_without_an_answer_is_not_the_server() {
    for bad in [Does::Fails, Does::Late] {
        let (s, _) = phone(bad).await;
        for second in FAULT..FAULT + 60 {
            s.second(second);
            if second % 5 == 0 {
                for kind in KINDS {
                    s.look_up("bad.test", kind).await;
                }
            }
            if second % 20 == 0 {
                s.look_up(&format!("fine{second}.test"), "A").await;
            }
            assert_eq!(s.findings().await.findings, [], "{bad:?} at {second}");
        }
        s.f.engine.shutdown();
    }
}

/// A few applications ask for a few names, and none is answered: that is the
/// server, found as soon as ever.
#[tokio::test]
async fn several_names_without_an_answer_are_the_server() {
    for (bad, state) in [
        (Does::Fails, InsightState::FailingMore),
        (Does::Late, InsightState::Slower),
    ] {
        let (s, _) = phone(bad).await;
        let (found, at) = s
            .told(FAULT, async |s, second| {
                if second % 3 == 0 {
                    let name = format!("bad{}.test", second / 3 % 6);
                    s.look_up(&name, "A").await;
                    s.look_up(&name, "AAAA").await;
                }
            })
            .await;
        assert!(
            TOLD.contains(&(at - FAULT)),
            "{bad:?} told at {}",
            at - FAULT
        );
        assert_eq!(found.cause.unwrap().kind, InsightCauseKind::Dns);
        assert_eq!(found.states, [state]);
        // By name, not by question.
        assert!(found.evidence[0].flows <= 6, "{:?}", found.evidence);
        s.f.engine.shutdown();
    }
}

/// What the platform gave up itself, what was still asked when the network
/// changed and what nobody could be asked is not counted against any server.
#[tokio::test]
async fn a_question_given_up_says_nothing_of_the_server() {
    let (s, _) = phone(Does::GivesUp).await;
    let before = s.lookups().await;
    for i in 0..10 {
        s.look_up(&format!("bad{i}.test"), "A").await;
    }
    assert_eq!(s.lookups().await, before);
    s.f.engine.shutdown();

    let (s, names) = phone(Does::Waits).await;
    let before = s.lookups().await;
    let asking = s.look_up("bad.test", "A");
    let moving = async {
        names.asked.notified().await;
        s.switch(cellular()).await;
        names.fail.close();
    };
    tokio::join!(asking, moving);
    // Asked on the network it is on now, one without an answer counts.
    assert_eq!(s.lookups().await, before);
    s.look_up("bad.test", "A").await;
    assert_eq!(s.lookups().await, (before.0 + 1, before.1 + 1));
    // This one has no interface to ask on.
    s.switch(wifi()).await;
    s.look_up("bad.test", "A").await;
    assert_eq!(s.lookups().await, (before.0 + 1, before.1 + 1));
    s.f.engine.shutdown();
}

/// The server failed, and then nobody asks it any more: whether it is well
/// again nobody knows, and nothing took its place. No site was affected, for
/// all that were in use.
#[tokio::test]
async fn a_trouble_nothing_is_seen_of_any_more_ends_as_that() {
    let (s, _) = phone(Does::Fails).await;
    let site = domain("one.test", 443);
    let (_, at) = s
        .told(FAULT, async |s, second| {
            if second % 3 == 0 {
                s.look_up(&format!("bad{second}.test"), "A").await;
                s.exchange(&site, 1, false).await;
            }
        })
        .await;
    let mut events = s.f.engine.events().subscribe(&[
        EventKind::InsightFindingEnded,
        EventKind::AttentionResolved,
        EventKind::ConclusionEnded,
    ]);
    for second in at + 1..at + 130 {
        s.second(second);
        s.findings().await;
    }
    let mut ends = Vec::new();
    while let Ok(Update::Event(notice)) =
        tokio::time::timeout(Duration::from_millis(200), events.recv()).await
    {
        let event = json!(notice.event);
        ends.push(event["data"]["ended"].clone());
    }
    assert_eq!(ends, ["no_samples"; 3]);
    let problems = json!(s.problems().await);
    let problem = &problems["problems"][0];
    assert_eq!(problem["kind"], "dns_failing", "{problems}");
    assert_eq!(problem["end"], "no_samples");
    assert_eq!(problem.get("superseded_by"), None);
    assert_eq!(problem["sites"][0]["site"]["key"], "one.test");
    assert_eq!(problem["sites_total"], 1);
    assert_eq!(problem["sites_affected"], 0);
    s.f.engine.shutdown();
}
