use super::super::{
    Family, Transport,
    hours::load,
    judge::{SLOW_EXTRA_MS, SLOW_RATIO},
};
use super::*;
use rivulet_control::types::{
    InsightMeasure, InsightRouterState, TrafficBytes, TrafficContribution, TrafficPoint,
};
use std::sync::Arc;

/// 2026-11-27 00:00:00 UTC.
const T0: u64 = 1_795_737_600_000;
const HOME: &str = "home";

fn object(kind: ConclusionObjectKind, name: &str) -> ConclusionObject {
    ConclusionObject {
        kind,
        name: name.to_owned(),
    }
}

/// In a fact's `last_ms`: it holds when it is told of.
const NOW: u64 = 0;

fn holds(
    kind: InsightProblemKind,
    of: ConclusionObjectKind,
    name: &str,
    since_ms: u64,
    outbounds: &[&str],
) -> Fact {
    Fact {
        kind,
        text: sentence(kind, of, None),
        object: object(of, name),
        network: Some(HOME.into()),
        since_ms,
        last_ms: NOW,
        level: ConclusionLevel::TellsWhy,
        action: None,
        slow_in: None,
        sites: BTreeMap::new(),
        outbounds: outbounds.iter().map(|o| (*o).to_owned()).collect(),
        remembered: false,
    }
}

fn node_down(tag: &str, since: u64) -> Fact {
    holds(
        InsightProblemKind::Failing,
        ConclusionObjectKind::Node,
        tag,
        since,
        &[tag],
    )
}

fn network_slow(since: u64) -> Fact {
    holds(
        InsightProblemKind::Slow,
        ConclusionObjectKind::Network,
        HOME,
        since,
        &["a", "b"],
    )
}

struct Bench {
    dir: tempfile::TempDir,
    insight: Insight,
    ctx: Context,
    network: Option<String>,
}

impl Bench {
    fn new() -> Bench {
        let dir = tempfile::tempdir().unwrap();
        let insight = open(dir.path());
        let mut ctx = Context::default();
        ctx.direct.insert("direct".into());
        ctx.over_quic.insert("hy".into());
        ctx.members
            .insert("proxy".into(), vec!["a".into(), "b".into(), "hy".into()]);
        Bench {
            dir,
            insight,
            ctx,
            network: Some(HOME.into()),
        }
    }
    fn settle_with(&self, at: u64, facts: &[Fact], router: Reading) {
        let at_last = |mut fact: Fact| {
            if fact.last_ms == NOW {
                fact.last_ms = at;
            }
            fact
        };
        let seen = Seen {
            network: self.network.as_deref(),
            facts: facts.iter().cloned().map(at_last).collect(),
            ctx: &self.ctx,
            router,
            minute: &|_| TrafficMinute::default(),
        };
        self.insight.settle(&seen, at).unwrap();
    }
    fn settle(&self, at: u64, facts: &[Fact]) {
        self.settle_with(at, facts, Reading::default());
    }
    fn list(&self, at: u64) -> InsightProblems {
        let seen = Seen {
            network: self.network.as_deref(),
            facts: Vec::new(),
            ctx: &self.ctx,
            router: Reading::default(),
            minute: &|_| TrafficMinute::default(),
        };
        self.insight
            .problems(&InsightProblemsQuery::default(), &seen, at)
            .unwrap()
    }
    fn one(&self, at: u64) -> InsightProblem {
        let list = self.list(at).problems;
        assert_eq!(list.len(), 1, "{list:#?}");
        list.into_iter().next().unwrap()
    }
    fn file(&self) -> std::path::PathBuf {
        self.dir.path().join(super::super::DIR).join(FILE)
    }
    fn reopen(&mut self) {
        self.insight = open(self.dir.path());
    }
    fn ended(&self, fact: &Fact, end: ConclusionEnd, at: u64) {
        self.over(fact, end, at, at);
    }
    /// `fact`, last seen at `last_ms`, is over, as is known at `at_ms`.
    fn over(&self, fact: &Fact, end: ConclusionEnd, last_ms: u64, at_ms: u64) {
        self.insight.note(Some(Note::Ended {
            kind: fact.kind,
            object: fact.object.clone(),
            end,
            last_ms: Some(last_ms),
            at_ms,
        }));
    }
    fn switched(&self, from: &str, to: &str, at: u64) {
        self.insight.note(Some(Note::Switched(
            InsightSwitch {
                group: "proxy".into(),
                from: from.into(),
                to: to.into(),
                reason: None,
                failures: None,
            },
            at,
        )));
    }
}

fn open(dir: &Path) -> Insight {
    let (insight, problem) = Insight::with_offset(dir, false, Box::new(|_| 0));
    assert_eq!(problem, None);
    insight
}

fn minutes(n: u64) -> u64 {
    T0 + n * MINUTE_MS
}

#[test]
fn facts_of_one_cause_are_one_problem() {
    // The node first, then everything: the network it is.
    let b = Bench::new();
    let node = node_down("a", minutes(0));
    b.settle(minutes(0), std::slice::from_ref(&node));
    let first = b.one(minutes(0)).id;
    let facts = [node.clone(), network_slow(minutes(5))];
    b.settle(minutes(5), &facts);
    let p = b.one(minutes(5));
    assert_eq!(p.object.kind, ConclusionObjectKind::Network);
    assert_eq!(p.started_ms, minutes(5), "since when the judgement says");
    assert_eq!(p.parts.len(), 1);
    assert_eq!(p.parts[0].object, node.object);
    assert_eq!(p.parts[0].started_ms, minutes(0));
    // The number the client may still hold leads to it.
    let seen = Seen {
        network: Some(HOME),
        facts: Vec::new(),
        ctx: &b.ctx,
        router: Reading::default(),
        minute: &|_| TrafficMinute::default(),
    };
    let (of_first, _) = b
        .insight
        .problem(first, &seen, minutes(5))
        .unwrap()
        .unwrap();
    assert_eq!(of_first.id, p.id);

    // A node that was down long before is another matter.
    let b = Bench::new();
    b.settle(minutes(0), std::slice::from_ref(&node));
    b.settle(minutes(30), &[node, network_slow(minutes(30))]);
    assert_eq!(b.list(minutes(30)).problems.len(), 2);
}

#[test]
fn quic_unreachable_explains_the_nodes_that_need_it_only() {
    let b = Bench::new();
    let quic = holds(
        InsightProblemKind::QuicUnreachable,
        ConclusionObjectKind::Network,
        HOME,
        minutes(1),
        &[],
    );
    b.settle(
        minutes(1),
        &[
            node_down("hy", minutes(0)),
            node_down("a", minutes(0)),
            quic,
        ],
    );
    let list = b.list(minutes(1)).problems;
    let mut of: Vec<_> = list
        .iter()
        .map(|p| (p.kind, p.object.name.as_str(), p.parts.len()))
        .collect();
    of.sort();
    assert_eq!(
        of,
        [
            (InsightProblemKind::Failing, "a", 0),
            (InsightProblemKind::QuicUnreachable, HOME, 1),
        ]
    );
}

#[test]
fn a_site_belongs_to_the_node_it_goes_through() {
    let b = Bench::new();
    let site = |name: &str, through: &[&str]| {
        holds(
            InsightProblemKind::Slow,
            ConclusionObjectKind::Site,
            name,
            minutes(0),
            through,
        )
    };
    b.settle(
        minutes(0),
        &[
            site("one.test", &["a"]),
            site("two.test", &["a", "b"]),
            node_down("a", minutes(0)),
        ],
    );
    let list = b.list(minutes(0)).problems;
    assert_eq!(list.len(), 2, "{list:#?}");
    let node = list.iter().find(|p| p.object.name == "a").unwrap();
    assert_eq!(node.parts[0].object.name, "one.test");
}

#[test]
fn a_change_of_member_belongs_to_the_node_that_was_left() {
    // Before the node is known to be down, and after.
    for later in [false, true] {
        let b = Bench::new();
        b.settle(minutes(0), &[]);
        let node = node_down("a", minutes(20));
        if later {
            b.settle(minutes(20), std::slice::from_ref(&node));
        }
        b.switched("a", "b", minutes(20));
        b.settle(
            minutes(20),
            if later {
                std::slice::from_ref(&node)
            } else {
                &[]
            },
        );
        if !later {
            assert_eq!(b.one(minutes(20)).kind, InsightProblemKind::Switched);
            b.settle(minutes(21), std::slice::from_ref(&node));
        }
        let p = b.one(minutes(21));
        assert_eq!(p.kind, InsightProblemKind::Failing);
        assert_eq!(p.switch.as_ref().unwrap().to, "b");
        assert_eq!(p.parts, []);
    }
    // On its own, twice before long: one, from the first to the last.
    let b = Bench::new();
    b.settle(minutes(0), &[]);
    b.switched("a", "b", minutes(20));
    b.switched("b", "hy", minutes(22));
    b.settle(minutes(22), &[]);
    let p = b.one(minutes(22));
    let switch = p.switch.unwrap();
    assert_eq!((switch.from.as_str(), switch.to.as_str()), ("a", "hy"));
    // A group finding its way on a new network is no problem.
    let mut b = Bench::new();
    b.settle(minutes(0), &[]);
    b.network = Some("cafe".into());
    b.insight
        .note(Some(Note::Network(Some("cafe".into()), minutes(20))));
    b.switched("a", "b", minutes(20) + 5_000);
    b.settle(minutes(21), &[]);
    assert_eq!(b.list(minutes(21)).problems, []);
}

#[test]
fn a_problem_nothing_was_seen_of_goes_on_within_ten_minutes_and_is_another_one_after() {
    let b = Bench::new();
    let node = node_down("a", minutes(0));
    b.settle(minutes(0), std::slice::from_ref(&node));
    b.ended(&node, ConclusionEnd::NotInUse, minutes(3));
    b.settle(minutes(4), &[]);
    let p = b.one(minutes(4));
    assert_eq!(
        (p.ended_ms, p.end),
        (Some(minutes(3)), Some(ConclusionEnd::NotInUse))
    );
    b.settle(minutes(12), &[node_down("a", minutes(12))]);
    let again = b.one(minutes(12));
    assert_eq!((again.id, again.ended_ms, again.end), (p.id, None, None));
    b.ended(&node, ConclusionEnd::NotInUse, minutes(13));
    b.settle(minutes(13), &[]);
    b.settle(minutes(24), &[node_down("a", minutes(24))]);
    let list = b.list(minutes(24)).problems;
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].started_ms, minutes(24), "the running one first");
    assert_eq!(list[1].ended_ms, Some(minutes(13)));
}

/// How long it lasted ends with the last time something was wrong, not when
/// that was known: while it runs, and once it is over.
#[test]
fn a_problem_lasts_until_it_was_last_seen() {
    let b = Bench::new();
    let slow = |last: u64| Fact {
        last_ms: last,
        ..network_slow(minutes(0))
    };
    b.settle(minutes(1), &[slow(minutes(1))]);
    for at in [38, 40, 45, 52] {
        b.settle(minutes(at), &[slow(minutes(at.min(40)))]);
    }
    let p = b.one(minutes(52));
    assert_eq!((p.last_ms, p.ended_ms), (minutes(40), None));
    b.over(
        &slow(minutes(40)),
        ConclusionEnd::Recovered,
        minutes(40),
        minutes(55),
    );
    b.settle(minutes(55), &[]);
    let p = b.one(minutes(55));
    assert_eq!((p.last_ms, p.ended_ms), (minutes(40), Some(minutes(40))));
    // It came back before it was known to be over: the same one.
    let mut again = slow(minutes(56));
    again.since_ms = minutes(54);
    b.settle(minutes(56), &[again]);
    let p = b.one(minutes(56));
    assert_eq!((p.last_ms, p.ended_ms), (minutes(56), None));
}

/// What was well again and then goes wrong is something else: it begins
/// then, and is called what it is.
/// It is said to be explained by a larger trouble only when it was, and by
/// which where that is known.
#[test]
fn what_took_the_place_of_a_problem_is_with_it() {
    use InsightProblemKind::{CaptivePortal, DnsSlow, Slow};
    let dns = holds(
        DnsSlow,
        ConclusionObjectKind::Network,
        HOME,
        minutes(1),
        &[],
    );
    let ends = |end: Option<ConclusionEnd>, then: &[Fact]| {
        let b = Bench::new();
        b.settle(minutes(1), std::slice::from_ref(&dns));
        // Long after, so that the larger one does not take it in.
        if let Some(end) = end {
            b.ended(&dns, end, minutes(40));
        }
        b.settle(minutes(40), then);
        let list = b.list(minutes(40)).problems;
        let p = list.into_iter().find(|p| p.kind == DnsSlow).unwrap();
        let by = p.superseded_by.map(|by| (by.kind, by.object));
        (p.end.unwrap(), by)
    };
    let network = network_slow(minutes(39));
    let here = object(ConclusionObjectKind::Network, HOME);
    let superseded = Some(ConclusionEnd::Superseded);
    assert_eq!(
        ends(superseded, std::slice::from_ref(&network)),
        (ConclusionEnd::Superseded, Some((Slow, here.clone())))
    );
    let portal = holds(
        CaptivePortal,
        ConclusionObjectKind::Network,
        HOME,
        minutes(39),
        &[],
    );
    assert_eq!(
        ends(superseded, &[network.clone(), portal]),
        (ConclusionEnd::Superseded, Some((CaptivePortal, here)))
    );
    // A node does not explain what the DNS servers do.
    assert_eq!(
        ends(superseded, &[node_down("a", minutes(39))]),
        (ConclusionEnd::Superseded, None)
    );
    // Something larger goes on, but that is not why.
    let no_samples = Some(ConclusionEnd::NoSamples);
    assert_eq!(
        ends(no_samples, std::slice::from_ref(&network)),
        (ConclusionEnd::NoSamples, None)
    );
    // Nobody told why.
    assert_eq!(ends(None, &[network]), (ConclusionEnd::NoSamples, None));
}

#[test]
fn a_problem_that_was_well_again_is_another_one_the_next_time() {
    let b = Bench::new();
    let site = |kind, since| {
        holds(
            kind,
            ConclusionObjectKind::Site,
            "example.com",
            since,
            &["a"],
        )
    };
    let failing = site(InsightProblemKind::Failing, minutes(0));
    b.settle(minutes(0), std::slice::from_ref(&failing));
    b.ended(&failing, ConclusionEnd::Recovered, minutes(3));
    b.settle(minutes(3), &[]);
    b.settle(minutes(6), &[site(InsightProblemKind::Slow, minutes(6))]);
    let list = b.list(minutes(6)).problems;
    let seen = |i: usize| (list[i].kind, list[i].started_ms, list[i].ended_ms);
    assert_eq!(list.len(), 2, "{list:#?}");
    assert_eq!(seen(0), (InsightProblemKind::Slow, minutes(6), None));
    assert_eq!(
        seen(1),
        (InsightProblemKind::Failing, minutes(0), Some(minutes(3)))
    );
}

/// The network's trouble does not begin with what was over before it.
#[test]
fn what_was_over_before_a_cause_is_no_part_of_it() {
    let b = Bench::new();
    let node = node_down("a", minutes(0));
    b.settle(minutes(0), std::slice::from_ref(&node));
    b.ended(&node, ConclusionEnd::Recovered, minutes(2));
    b.settle(minutes(2), &[]);
    b.settle(minutes(5), &[network_slow(minutes(5))]);
    let list = b.list(minutes(5)).problems;
    assert_eq!(list.len(), 2, "{list:#?}");
    assert_eq!(list[0].started_ms, minutes(5));
    assert_eq!(list[0].parts, []);
}

/// While it goes on it is called what it is now; once it is over, the worst
/// it was.
#[test]
fn a_problem_is_called_what_it_is() {
    let b = Bench::new();
    let is = |kind| {
        holds(
            kind,
            ConclusionObjectKind::Site,
            "example.com",
            minutes(0),
            &["a"],
        )
    };
    b.settle(minutes(0), &[is(InsightProblemKind::Failing)]);
    b.settle(minutes(4), &[is(InsightProblemKind::Slow)]);
    assert_eq!(b.one(minutes(4)).kind, InsightProblemKind::Slow);
    b.settle(minutes(6), &[]);
    assert_eq!(b.one(minutes(6)).kind, InsightProblemKind::Failing);
}

/// Its sentence says what is wrong most, and names the local network with a
/// node that cannot be told from it; that it lies there is then not known.
/// Once over it is the worst it was, and not working at all is worse than
/// failing more.
#[test]
fn a_problem_says_what_is_wrong_most() {
    let table = std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo");
    let table = std::fs::read_to_string(Path::new(&table).join("../../apps/text.toml")).unwrap();
    let judged = |cause, state, unsure| {
        let mut key = load::sample(HOME, "a", Transport::Tcp, 20.0).key;
        key.subject = Subject::Domain(Arc::from("one.test"));
        let tracked = Tracked {
            key,
            cause,
            state,
            unsure,
            since_ms: minutes(0),
            last_ms: minutes(0),
            slow_stages: 1 << NODE_STAGE,
        };
        facts_of(vec![tracked]).remove(0)
    };
    let node = |state, unsure| judged(InsightCauseKind::Outbound, state, unsure);
    use InsightState::{FailingMore, Lossy, Slower};
    for (fact, says) in [
        (node(Slower, false), "slow"),
        (node(Lossy, false), "slow/lossy"),
        (node(FailingMore, false), "failing/failing_more"),
        (node(Slower, true), "slow/unsure"),
        (node(Lossy, true), "slow/unsure_lossy"),
        (node(FailingMore, true), "failing/unsure_failing_more"),
        (node_down("a", minutes(0)), "failing"),
        (
            judged(InsightCauseKind::LocalNetwork, Lossy, false),
            "slow/lossy",
        ),
        (judged(InsightCauseKind::Dns, Slower, false), "dns_slow"),
        (judged(InsightCauseKind::Service, Slower, true), "slow"),
        (
            judged(InsightCauseKind::Service, FailingMore, false),
            "failing/site",
        ),
    ] {
        assert_eq!(fact.text, format!("problem.{says}"));
        let words = [format!("\n{says} = "), format!("\n\"{says}\" = ")];
        let problems = table.split_once("\n[problem]").unwrap().1;
        let problems = problems.split_once("\n[").unwrap().0;
        assert!(words.iter().any(|w| problems.contains(w)), "{says}");
    }
    assert_eq!(node(Slower, false).slow_in, Some(InsightLeg::Node));
    assert_eq!(node(Slower, true).slow_in, None);

    let b = Bench::new();
    let says = |at| b.one(minutes(at)).text.unwrap();
    b.settle(minutes(0), &[node(Lossy, true)]);
    assert_eq!(says(0), "problem.slow/unsure_lossy");
    b.settle(
        minutes(1),
        &[node(FailingMore, false), node_down("a", minutes(0))],
    );
    assert_eq!(says(1), "problem.failing");
    b.settle(minutes(2), &[node(FailingMore, false)]);
    assert_eq!(says(2), "problem.failing/failing_more");
    b.settle(minutes(3), &[]);
    assert_eq!(says(3), "problem.failing");
}

#[test]
fn what_outlives_its_cause_becomes_a_problem_of_its_own() {
    let b = Bench::new();
    let node = node_down("a", minutes(1));
    b.settle(minutes(1), &[network_slow(minutes(0)), node.clone()]);
    assert_eq!(b.one(minutes(1)).parts.len(), 1);
    b.settle(minutes(10), std::slice::from_ref(&node));
    let p = b.one(minutes(10));
    assert!(p.ended_ms.is_some() && p.parts[0].ended_ms.is_none());
    // Still marked while it is only a part.
    assert!(b.insight.holding().outbounds.contains_key("a"));
    b.settle(minutes(21), std::slice::from_ref(&node));
    let list = b.list(minutes(21)).problems;
    assert_eq!(list.len(), 2, "{list:#?}");
    assert_eq!(
        (list[0].object.name.as_str(), list[0].ended_ms),
        ("a", None)
    );
    // And stays one.
    b.settle(minutes(22), std::slice::from_ref(&node));
    assert_eq!(b.list(minutes(22)).problems.len(), 2);
}

#[test]
fn an_earlier_visit_and_another_network_start_nothing() {
    let b = Bench::new();
    let mut known = holds(
        InsightProblemKind::Ipv6Unreachable,
        ConclusionObjectKind::Network,
        HOME,
        minutes(0),
        &[],
    );
    known.remembered = true;
    let mut elsewhere = node_down("a", minutes(0));
    elsewhere.network = Some("cafe".into());
    b.settle(minutes(0), &[known, elsewhere]);
    assert_eq!(b.list(minutes(0)).problems, []);
}

#[test]
fn nothing_is_written_while_nothing_changes() {
    let b = Bench::new();
    let node = node_down("a", minutes(0));
    b.settle(minutes(0), std::slice::from_ref(&node));
    let length = || std::fs::metadata(b.file()).unwrap().len();
    let before = length();
    for minute in 1..60 {
        b.settle(minutes(minute), std::slice::from_ref(&node));
        b.list(minutes(minute));
    }
    assert_eq!(length(), before);
    // The end, and the record once it is complete.
    b.settle(minutes(60), &[]);
    b.settle(minutes(96), &[]);
    let text = std::fs::read_to_string(b.file()).unwrap();
    assert_eq!(
        text.lines().count(),
        4,
        "a network, a start, an end, a seal"
    );
    b.settle(minutes(200), &[]);
    assert_eq!(std::fs::read_to_string(b.file()).unwrap(), text);
}

#[test]
fn a_restart_goes_on_and_ends_what_ended_meanwhile() {
    let mut b = Bench::new();
    let (still, over) = (node_down("a", minutes(0)), node_down("b", minutes(0)));
    b.settle(minutes(0), &[still.clone(), over]);
    let mut sample = load::sample(HOME, "a", Transport::Tcp, 20.0);
    sample.kernel = false;
    b.insight.record(&sample, minutes(3));
    b.insight.flush(minutes(3)).unwrap();
    // No shutdown: the process was killed.
    b.reopen();
    b.settle(minutes(30), std::slice::from_ref(&still));
    let list = b.list(minutes(30)).problems;
    assert_eq!(list.len(), 2);
    assert_eq!(
        (list[0].object.name.as_str(), list[0].ended_ms),
        ("a", None)
    );
    assert_eq!(list[1].ended_ms, Some(minutes(3)), "the last sample");
}

#[test]
fn a_handover_passes_the_book_on() {
    let b = Bench::new();
    let node = node_down("a", minutes(0));
    b.settle(minutes(0), std::slice::from_ref(&node));
    let (new, _) = Insight::with_offset(b.dir.path(), true, Box::new(|_| 0));
    let seen = |facts: &[Fact]| (facts.to_vec(), Reading::default());
    let settle = |insight: &Insight, at, facts: &[Fact]| {
        let (facts, router) = seen(facts);
        insight
            .settle(
                &Seen {
                    network: Some(HOME),
                    facts,
                    ctx: &b.ctx,
                    router,
                    minute: &|_| TrafficMinute::default(),
                },
                at,
            )
            .unwrap();
    };
    // The new process writes nothing before it owns the files, the old one
    // nothing after.
    settle(&new, minutes(1), &[]);
    b.insight.detach(minutes(2)).unwrap();
    let kept = std::fs::read(b.file()).unwrap();
    settle(&b.insight, minutes(3), &[]);
    assert_eq!(std::fs::read(b.file()).unwrap(), kept);
    assert_eq!(new.attach(), None);
    settle(&new, minutes(4), std::slice::from_ref(&node));
    let p = b.one(minutes(4));
    assert_eq!((p.started_ms, p.ended_ms), (minutes(0), None));
}

#[test]
fn the_file_keeps_a_bounded_number_and_says_where_it_starts() {
    let b = Bench::new();
    let hour = |i: u64| T0 + i * HOUR_MS;
    // Every hour another node down for a moment.
    for i in 0..(KEPT as u64 + 300) {
        let node = node_down(&format!("n{i}"), hour(i));
        b.settle(hour(i), std::slice::from_ref(&node));
        b.settle(hour(i) + MINUTE_MS, &[]);
    }
    let now = hour(KEPT as u64 + 300);
    b.settle(now, &[]);
    let list = b.list(now);
    let lines = std::fs::read_to_string(b.file()).unwrap().lines().count();
    assert!(lines <= 2 * KEPT + KEPT_NETWORKS, "{lines}");
    assert!(list.problems.len() >= KEPT - 1, "{}", list.problems.len());
    let oldest = list.problems.iter().map(|p| p.started_ms).min().unwrap();
    let since = list.complete_since_ms.expect("some were dropped");
    assert!(since > hour(0) && since <= oldest, "{since} {oldest}");
}

#[test]
fn a_problem_older_than_the_layers_goes() {
    let mut kept = Kept::default();
    let mut record = Record::new(1, &node_down("a", minutes(0)), minutes(0));
    record.problem.ended_ms = Some(minutes(5));
    record.sealed = true;
    kept.take(Line::Problem(Box::new(record)));
    kept.take(Line::Taken { id: 2, into: 1 });
    for (at, id) in [(0, "x"), (1, "y"), (2, "z")] {
        kept.take(Line::Network {
            at: minutes(at),
            id: Some(id.into()),
        });
    }
    let days = DAY_DAYS as u64 * 24 * HOUR_MS;
    kept.prune(minutes(5) + days);
    assert_eq!((kept.records.len(), kept.taken.len()), (1, 1));
    kept.prune(minutes(6) + days);
    assert_eq!((kept.records.len(), kept.taken.len()), (0, 0));
    // Where the device was when the period starts.
    assert_eq!(kept.networks, [(minutes(2), Some("z".into()))]);
}

/// A network slow through everything, with `router_ms` answers from the
/// router against a usual 3 ms.
fn slow_network(router_ms: Option<f64>) -> Option<InsightLeg> {
    let b = Bench::new();
    let mut sample = load::sample(HOME, "direct", Transport::Tcp, 20.0);
    sample.direct = true;
    sample.kernel = false;
    sample.key.family = Family::V4;
    sample.key.subject = Subject::Domain(Arc::from("one.test"));
    let mut add = |ms: f64, at: u64| {
        sample.values = [None, Some(ms), None, None, None, Some(ms)];
        b.insight.record(&sample, at);
    };
    for _ in 0..200 {
        add(20.0, minutes(1));
    }
    b.insight.record_router(HOME, &[3.0; 30], 0, minutes(1));
    // The next hour merges this one into the reference.
    for _ in 0..10 {
        add(20.0 * SLOW_RATIO + 2.0 * SLOW_EXTRA_MS, minutes(70));
    }
    b.insight.flush(minutes(70)).unwrap();
    let router = router_ms.map_or_else(Reading::default, |ms| Reading {
        state: InsightRouterState::Measured,
        answers: vec![(minutes(71), ms); 4],
    });
    b.settle_with(minutes(72), &[network_slow(minutes(70))], router);
    let p = b.one(minutes(72));
    let direct = p
        .measures
        .iter()
        .find(|m| m.leg == InsightLeg::Site)
        .expect("a direct connection");
    assert!(direct.slow, "{direct:?}");
    p.slow_in
}

#[test]
fn the_router_tells_the_wifi_from_the_line() {
    assert_eq!(slow_network(Some(200.0)), Some(InsightLeg::Router));
    assert_eq!(slow_network(Some(3.0)), Some(InsightLeg::Broadband));
    // Without an answer nothing is claimed.
    assert_eq!(slow_network(None), None);
}

#[test]
fn the_apps_that_moved_the_most_are_those_of_its_minutes() {
    let bytes = |down| TrafficBytes {
        uploaded_bytes: 0,
        downloaded_bytes: down,
    };
    let minute = |at: u64| {
        let flow = |app: &str, down| TrafficContribution {
            id: 1,
            generation: 1,
            started_ms: at,
            app: Some(app.to_owned()),
            service: None,
            network_id: None,
            outbound: None,
            bytes: bytes(down),
        };
        TrafficMinute {
            point: Some(TrafficPoint {
                time_ms: at,
                interval_ms: MINUTE_MS,
                total: bytes(110),
                outbounds: BTreeMap::new(),
                split: None,
                peak_download_rate: 0,
                peak_upload_rate: 0,
                partial: false,
            }),
            flows: vec![flow("small", 10), flow("big", 100)],
            ..TrafficMinute::default()
        }
    };
    let mut r = Record::new(1, &node_down("a", minutes(0)), minutes(0));
    r.problem.last_ms = minutes(2) + 5;
    count(&mut r, &minute, minutes(2) + 5);
    // Not twice.
    count(&mut r, &minute, minutes(2) + 50);
    r.end(ConclusionEnd::Recovered, minutes(3));
    count(&mut r, &minute, minutes(10));
    assert_eq!(r.problem.downloaded_bytes, 330);
    let apps: Vec<_> = r
        .problem
        .apps
        .iter()
        .map(|a| (a.key.as_str(), a.downloaded_bytes))
        .collect();
    assert_eq!(apps, [("big", 300), ("small", 30)]);
}

/// Every field of a record comes back, numbers beside a leg too.
#[test]
fn a_full_record_reads_back() {
    let fact = node_down("a", minutes(0));
    let mut record = Record::new(7, &fact, minutes(0));
    let time = InsightMeasure {
        samples: 13,
        enough: true,
        now_ms: Some(143.67514218359972),
        from_ms: Some(minutes(0)),
        usual_ms: Some(3.4),
        usual_low_ms: Some(2.0),
        usual_high_ms: Some(4.5),
    };
    record.problem.measures = vec![InsightProblemMeasure {
        leg: InsightLeg::Node,
        outbound: Some("a".into()),
        slow: true,
        time: time.clone(),
    }];
    record.problem.sites = vec![InsightProblemSite {
        site: sites::site("one.test"),
        condition: InsightCondition::Slow,
        flows: 18,
        failed: 0,
        response: time,
    }];
    record.apps.insert("app".into(), (1, 2));
    let mut line = Vec::new();
    write_line(&mut line, &Line::Problem(Box::new(record.clone()))).unwrap();
    match serde_json::from_slice(&line).unwrap() {
        Line::Problem(back) => assert_eq!(*back, record),
        other => panic!("{other:?}"),
    }
}

/// The table of sites changes with the kernel; what was written before
/// follows it.
#[test]
fn a_kept_problem_names_its_sites_as_they_are_put_together_now() {
    let mut record = Record::new(7, &node_down("a", minutes(0)), minutes(0));
    record.problem.object = ConclusionObject {
        kind: ConclusionObjectKind::Site,
        name: "ytimg.com".into(),
    };
    record.problem.site = Some(sites::site("ytimg.com"));
    let affected = [
        ("googlevideo.com", InsightCondition::Failing, 5),
        ("youtube.com", InsightCondition::Slow, 3),
        ("one.test", InsightCondition::Slow, 1),
    ];
    for (key, condition, flows) in affected {
        record.affected.insert(key.into(), condition);
        record.problem.sites.push(InsightProblemSite {
            site: rivulet_control::types::SiteKey {
                key: key.into(),
                name: Some("Listed".into()),
            },
            condition,
            flows,
            failed: 1,
            response: InsightMeasure::default(),
        });
    }
    record.problem.sites_total = 9;
    let mut kept = Kept::default();
    kept.take(Line::Problem(Box::new(record)));
    let back = &kept.records[&7];
    assert_eq!(back.problem.object.name, "youtube.com");
    assert_eq!(back.problem.site, Some(sites::site("youtube.com")));
    let affected: Vec<_> = back
        .affected
        .iter()
        .map(|(k, c)| (k.as_str(), *c))
        .collect();
    assert_eq!(
        affected,
        [
            ("one.test", InsightCondition::Slow),
            ("youtube.com", InsightCondition::Failing)
        ]
    );
    let listed: Vec<_> = back
        .problem
        .sites
        .iter()
        .map(|s| (s.site.clone(), s.condition, s.flows, s.failed))
        .collect();
    assert_eq!(
        listed,
        [
            (sites::site("youtube.com"), InsightCondition::Failing, 8, 2),
            (sites::site("one.test"), InsightCondition::Slow, 1, 1)
        ]
    );
    assert_eq!(back.problem.sites_total, 8);
    assert_eq!(back.problem.sites_affected, 2);
}

#[test]
fn a_full_book_makes_room_for_what_the_user_is_told_of() {
    let b = Bench::new();
    b.insight
        .set_target_limits(crate::insight::rollups::TargetLimits::PHONE);
    let site = |i: u64| {
        let mut fact = holds(
            InsightProblemKind::Failing,
            ConclusionObjectKind::Site,
            &format!("s{i}.test"),
            minutes(i),
            &["a", "b"],
        );
        fact.level = ConclusionLevel::RecordOnly;
        fact
    };
    let mut facts: Vec<Fact> = (0..8).map(site).collect();
    b.settle(minutes(8), &facts);
    // One more that is only recorded finds no room.
    facts.push(site(9));
    b.settle(minutes(9), &facts);
    assert_eq!(b.list(minutes(9)).problems.len(), 8);
    // A node down does: the latest site ends for the record.
    facts.push(node_down("c", minutes(10)));
    b.settle(minutes(10), &facts);
    let list = b.list(minutes(10)).problems;
    assert_eq!(list.len(), 9);
    assert_eq!(list[0].object.name, "c");
    let over: Vec<&str> = list
        .iter()
        .filter(|p| p.ended_ms.is_some())
        .map(|p| p.object.name.as_str())
        .collect();
    assert_eq!(over, ["s7.test"]);
    // It may go on: nothing took its place.
    let end = list.iter().find_map(|p| p.end);
    assert_eq!(end, Some(ConclusionEnd::NoSamples));
    // What ended gives way first.
    facts.retain(|f| f.object.name != "s0.test");
    b.settle(minutes(11), &facts);
    facts.push(node_down("d", minutes(12)));
    b.settle(minutes(12), &facts);
    let list = b.list(minutes(12)).problems;
    let running: Vec<&str> = list
        .iter()
        .filter(|p| p.ended_ms.is_none())
        .map(|p| p.object.name.as_str())
        .collect();
    assert_eq!(running.len(), 8, "{running:?}");
    assert!(running.contains(&"d") && running.contains(&"c"));
}
