use super::*;
use crate::insight::{MIN_SAMPLES, SCALE, Tally, hist::Hist};
use rivulet_control::types::{InsightCause, InsightCauseKind};

const HOME: &str = "home";
/// When the runs begin.
const T0: u64 = 1_795_737_600_000;
/// What an answer takes when nothing is wrong, and when something is slow.
const USUAL_MS: f64 = 80.0;
const SLOW_MS: f64 = 700.0;

fn key(subject: Subject, outbound: &str, transport: Transport) -> Key {
    Key {
        network: Arc::from(HOME),
        subject,
        outbound: Some(Arc::from(outbound)),
        family: Family::V4,
        transport,
    }
}

/// Everything takes [`USUAL_MS`], in enough samples to be known.
fn usual_tally() -> Tally {
    let mut hist = Hist::default();
    hist.add_ms(USUAL_MS, (MIN_SAMPLES as u32) * SCALE);
    let mut tally = Tally {
        flows: MIN_SAMPLES * u64::from(SCALE),
        segments: 100_000,
        lost: 100,
        answer: hist.clone(),
        ..Tally::default()
    };
    for stage in &mut tally.stages.0 {
        *stage = hist.clone();
    }
    tally
}

/// One connection: how it goes, once every so many seconds.
#[derive(Clone, Copy)]
struct Goes {
    out: &'static str,
    site: &'static str,
    app: u32,
    every_s: u64,
    quic: bool,
    /// The name a DNS server is asked for; zero for another one each time.
    asked: u32,
}

const DIRECT_WAY: &str = "direct";
const SERVER: &str = "router";
const SERVERS: [&str; 2] = [SERVER, "modem"];

/// A connection through `out` to `site` every three seconds.
fn goes(out: &'static str, site: &'static str) -> Goes {
    Goes {
        out,
        site,
        app: 1,
        every_s: 3,
        quic: false,
        asked: 0,
    }
}

struct Bench {
    judge: Judge,
    /// Seconds since [`T0`].
    at: u64,
    flow: u64,
    /// What was told and withdrawn, by when.
    told: Vec<(u64, InsightCause, Vec<InsightState>)>,
    ended: Vec<(u64, bool, InsightEnd)>,
}

impl Bench {
    fn new(usual: &[Goes]) -> Bench {
        let mut gather = usual::Gather::default();
        for g in usual {
            gather.add(&Self::key(g), &usual_tally());
        }
        let mut judge = Judge::default();
        judge.on_network(HOME);
        judge.usual = gather.finish();
        Bench {
            judge,
            at: 0,
            flow: 0,
            told: Vec::new(),
            ended: Vec::new(),
        }
    }
    fn key(g: &Goes) -> Key {
        let site: Arc<str> = Arc::from(g.site);
        if SERVERS.contains(&g.site) {
            return key(Subject::Server(site), g.out, Transport::Any);
        }
        let transport = if g.quic {
            Transport::Udp
        } else {
            Transport::Tcp
        };
        key(Subject::Domain(site), g.out, transport)
    }
    fn now(&self) -> u64 {
        T0 + self.at * 1000
    }
    fn show(&mut self, g: &Goes, what: What) -> bool {
        self.flow += 1;
        let key = Self::key(g);
        let node = g.out != DIRECT_WAY;
        let now = self.now();
        self.judge.see(
            &Sight {
                key: &key,
                node: node.then_some(7),
                proxied: node,
                group: None,
                app: g.app,
                asked: match g.asked {
                    0 if SERVERS.contains(&g.site) => 1000 + self.flow as u32,
                    asked => asked,
                },
                flow: self.flow,
                what,
            },
            now,
        )
    }
    /// `seconds` in which `all` go on, each as `how` says it does.
    fn run(&mut self, seconds: u64, all: &[Goes], how: impl Fn(&Goes, u64) -> What) {
        for _ in 0..seconds {
            self.at += 1;
            for (i, g) in all.iter().enumerate() {
                if (self.at + i as u64).is_multiple_of(g.every_s) {
                    self.show(g, how(g, self.at));
                }
            }
            for change in self.judge.step(self.now()) {
                match change {
                    Change::Began => {}
                    Change::Told(open) => {
                        let f = self.judge.finding(&open, None);
                        self.told.push((self.at, f.cause.unwrap(), f.states));
                    }
                    Change::Ended(open, end) => self.ended.push((self.at, open.told, end)),
                }
            }
        }
    }
    /// The parts told of, by kind, name and whether it may be more.
    fn blamed(&self) -> Vec<(InsightCauseKind, &str, bool)> {
        let of = |c: &InsightCause| c.outbound.as_ref().or(c.service.as_ref()).is_some();
        let mut out: Vec<_> = self
            .told
            .iter()
            .map(|(_, c, _)| {
                let name = c.outbound.as_deref().or(c.service.as_deref());
                assert_eq!(name.is_some(), of(c));
                (c.kind, name.unwrap_or_default(), c.unsure)
            })
            .collect();
        out.sort_unstable_by_key(|(_, name, _)| *name);
        out
    }
}

fn fine(_: &Goes, _: u64) -> What {
    What::Answered(USUAL_MS)
}

const WEB: [&str; 4] = ["a.example", "b.example", "c.example", "d.example"];

/// Four sites through `out`.
fn browsing(out: &'static str) -> Vec<Goes> {
    WEB.iter().map(|site| goes(out, site)).collect()
}

fn with(mut all: Vec<Goes>, more: impl IntoIterator<Item = Goes>) -> Vec<Goes> {
    all.extend(more);
    all
}

const LOCAL: (InsightCauseKind, &str, bool) = (InsightCauseKind::LocalNetwork, "", false);

fn node(tag: &str, unsure: bool) -> (InsightCauseKind, &str, bool) {
    (InsightCauseKind::Outbound, tag, unsure)
}

#[test]
fn a_node_is_to_blame_when_what_goes_direct_is_fine() {
    let all = with(browsing("n"), [goes(DIRECT_WAY, "x.example")]);
    let mut b = Bench::new(&all);
    b.run(60, &all, fine);
    assert_eq!(b.told.len(), 0);
    b.run(60, &all, |g, _| {
        What::Answered(if g.out == "n" { SLOW_MS } else { USUAL_MS })
    });
    assert_eq!(b.blamed(), [node("n", false)]);
    assert_eq!(b.told[0].2, [InsightState::Slower]);
    // Told half a minute after it was seen, withdrawn soon after it is over.
    let at = b.told[0].0 - 60;
    assert!((30..=50).contains(&at), "told after {at} s");
    b.run(60, &all, fine);
    let (at, told, end) = b.ended[0];
    assert!(told && end == InsightEnd::Recovered);
    assert!(at - 120 <= 30, "withdrawn after {} s", at - 120);
    assert_eq!(b.told.len(), 1);
}

#[test]
fn the_local_network_is_to_blame_when_nothing_is_fine() {
    let all = with(
        browsing("n"),
        [goes(DIRECT_WAY, "x.example"), goes(DIRECT_WAY, "y.example")],
    );
    let mut b = Bench::new(&all);
    b.run(60, &all, |_, _| What::Answered(SLOW_MS));
    assert_eq!(b.blamed(), [LOCAL]);
}

/// The same network on cellular data says whether that would be better.
#[test]
fn a_slow_local_network_is_compared_with_cellular_data() {
    let all = with(browsing("n"), [goes(DIRECT_WAY, "x.example")]);
    let mut b = Bench::new(&all);
    b.judge.cellular = Bench::new(&all).judge.usual;
    b.run(60, &all, |_, _| What::Answered(SLOW_MS));
    assert_eq!(b.blamed(), [LOCAL]);
    let finding = b.judge.finding(&b.judge.open[0], None);
    for evidence in &finding.evidence {
        let cellular = evidence.slower[0].cellular_median_ms.unwrap();
        assert!((cellular / USUAL_MS - 1.0).abs() < 0.3, "{evidence:?}");
    }
}

/// A site that does not work is found though many others are visited more.
#[test]
fn a_site_that_is_down_is_not_lost_among_many() {
    let mut all = Vec::new();
    for site in WEB {
        all.extend(
            [Goes {
                every_s: 1,
                ..goes("n", site)
            }; 3],
        );
    }
    let down = goes("n", "down.example");
    all.push(down);
    let mut b = Bench::new(&all);
    b.run(60, &all, |g, _| match g.site {
        "down.example" => What::Broke(TimingStage::Transfer),
        _ => What::Answered(USUAL_MS),
    });
    let blamed = b.blamed();
    assert_eq!(blamed.len(), 1, "{blamed:?}");
    assert_eq!(
        blamed[0],
        (InsightCauseKind::Service, "down.example", false)
    );
}

/// The usual setup of someone whose node for datagrams is another one: the
/// two nodes and what goes direct have only the network in common.
#[test]
fn a_node_for_quic_does_not_hide_the_local_network() {
    let quic = WEB.map(|site| Goes {
        quic: true,
        ..goes("u", site)
    });
    let all = with(browsing("n"), quic);
    let direct = [goes(DIRECT_WAY, "x.example"), goes(DIRECT_WAY, SERVER)];
    let everything = with(all.clone(), direct);
    let mut b = Bench::new(&everything);
    b.run(60, &everything, |_, _| What::Answered(SLOW_MS));
    assert_eq!(b.blamed(), [LOCAL]);
    // Of the two nodes one is slow: the other tells that it is that one.
    let mut b = Bench::new(&all);
    b.run(60, &all, |g, _| {
        What::Answered(if g.out == "n" { SLOW_MS } else { USUAL_MS })
    });
    assert_eq!(b.blamed(), [node("n", false)]);
    // And the one for datagrams is told of like any other.
    let mut b = Bench::new(&all);
    b.run(60, &all, |g, _| match g.out {
        "u" => What::Unanswered(3_500.0),
        _ => What::Answered(USUAL_MS),
    });
    assert_eq!(b.blamed(), [node("u", false)]);
}

#[test]
fn with_nothing_beside_it_a_node_may_be_the_local_network() {
    let all = browsing("n");
    let mut b = Bench::new(&all);
    b.run(60, &all, |_, _| What::Answered(SLOW_MS));
    assert_eq!(b.blamed(), [node("n", true)]);
}

/// Two nodes, each used for one site: what one second blamed must not be
/// lost to the next.
#[test]
fn nodes_used_for_one_site_each_are_judged_all_along() {
    let all = [goes("m", "a.example"), goes("n", "b.example")];
    let mut b = Bench::new(&all);
    b.run(60, &all, fine);
    b.run(60, &all, |_, _| What::Broke(TimingStage::Transfer));
    assert_eq!(b.blamed(), [node("m", true), node("n", true)]);
    assert_eq!(b.ended, []);
}

/// A site that is down where things go direct says nothing of the node.
#[test]
fn a_fault_on_the_direct_way_does_not_hide_a_slow_node() {
    let down = goes(DIRECT_WAY, "down.example");
    for others in [
        vec![goes(DIRECT_WAY, "x.example"), goes(DIRECT_WAY, "y.example")],
        // Nothing else goes direct, but it was known to be down before.
        Vec::new(),
    ] {
        let all = with(with(browsing("n"), [down]), others.clone());
        let mut b = Bench::new(&all);
        let direct = |g: &Goes| match g.site {
            "down.example" => What::Failed(TimingStage::Connect),
            _ => What::Answered(USUAL_MS),
        };
        b.run(60, &all, |g, _| direct(g));
        assert_eq!(b.blamed().len(), 1, "{:?}", b.told);
        assert_eq!(b.blamed()[0].1, "down.example");
        b.run(60, &all, |g, _| match g.out {
            "n" => What::Answered(SLOW_MS),
            _ => direct(g),
        });
        let blamed = b.blamed();
        assert_eq!(blamed.len(), 2, "{blamed:?}");
        assert_eq!(blamed[1], node("n", others.is_empty()));
        assert_eq!(b.ended, []);
    }
}

/// Two faults that begin together are no one fault of what they share.
#[test]
fn a_node_and_a_direct_site_that_go_bad_together_are_two_troubles() {
    let down = goes(DIRECT_WAY, "down.example");
    let others = [
        goes(DIRECT_WAY, "w.example"),
        goes(DIRECT_WAY, "x.example"),
        goes(DIRECT_WAY, "y.example"),
    ];
    let all = with(with(browsing("n"), [down]), others);
    let mut b = Bench::new(&all);
    b.run(120, &all, fine);
    b.run(60, &all, |g, _| match (g.out, g.site) {
        ("n", _) | (_, "down.example") => What::Answered(SLOW_MS),
        _ => What::Answered(USUAL_MS),
    });
    let site = (InsightCauseKind::Service, "down.example", false);
    assert_eq!(b.blamed(), [site, node("n", false)]);
}

#[test]
fn a_site_is_to_blame_when_others_the_same_way_are_fine() {
    let all = with(browsing("n"), [goes(DIRECT_WAY, "x.example")]);
    let mut b = Bench::new(&all);
    b.run(90, &all, |g, _| match g.site {
        "a.example" => What::Refused,
        _ => What::Answered(USUAL_MS),
    });
    assert_eq!(
        b.blamed(),
        [(InsightCauseKind::Service, "a.example", false)]
    );
    assert_eq!(b.told[0].2, [InsightState::FailingMore]);
}

#[test]
fn dns_that_does_not_answer_is_said_while_connections_do_well() {
    let all = with(browsing("n"), [goes(DIRECT_WAY, SERVER)]);
    let mut b = Bench::new(&all);
    b.run(60, &all, |g, _| match g.site {
        SERVER => NO_ANSWER,
        _ => What::Answered(USUAL_MS),
    });
    assert_eq!(b.blamed(), [DNS_SERVER]);
}

const NO_ANSWER: What = What::Unresolved(5_000.0);
const DNS_SERVER: (InsightCauseKind, &str, bool) = (InsightCauseKind::Dns, "", false);

fn asks(name: u32, every_s: u64) -> Goes {
    Goes {
        asked: name,
        every_s,
        ..goes(DIRECT_WAY, SERVER)
    }
}

/// However often a name is asked for, it is one: three of them that are not
/// answered, or slowly, say nothing of the server; four do.
#[test]
fn a_dns_server_is_judged_by_the_names_not_by_the_questions() {
    for bad in [NO_ANSWER, What::Answered(SLOW_MS)] {
        for names in [1, 3, 4] {
            let all = with(browsing("n"), (1..=names).map(|name| asks(name, 2)));
            let mut b = Bench::new(&with(all.clone(), [asks(0, 3)]));
            b.run(90, &all, |g, _| match g.site {
                SERVER => bad,
                _ => What::Answered(USUAL_MS),
            });
            let blamed = if names < 4 { vec![] } else { vec![DNS_SERVER] };
            assert_eq!(b.blamed(), blamed, "{names} names, {bad:?}");
            if let Some((at, ..)) = b.told.first() {
                assert!((30..=50).contains(at), "told after {at} s");
            }
        }
    }
}

/// A server that has no answer about one kind of record gives the others: the
/// names are looked up.
#[test]
fn a_dns_server_that_answers_for_a_name_otherwise_did_answer() {
    let server = goes(DIRECT_WAY, SERVER);
    let mut b = Bench::new(&[server]);
    for name in 1..=40 {
        b.show(&asks(name, 1), What::Answered(USUAL_MS));
        b.run(5, &[], fine);
        b.show(&asks(name, 1), NO_ANSWER);
    }
    assert_eq!(b.blamed(), []);
    // Of the two servers it is the one that never answers.
    let other = Goes {
        site: SERVERS[1],
        ..server
    };
    let mut b = Bench::new(&[server]);
    for name in 1..=40 {
        b.show(&asks(name, 1), NO_ANSWER);
        let beside = Goes {
            asked: name,
            ..other
        };
        b.show(&beside, What::Answered(USUAL_MS));
        b.run(3, &[], fine);
    }
    assert_eq!(b.blamed(), [DNS_SERVER]);
}

/// Names that are answered again are no trouble any more.
#[test]
fn a_dns_server_that_answers_again_is_well_soon() {
    let all: Vec<Goes> = (1..=6).map(|name| asks(name, 6)).collect();
    let mut b = Bench::new(&with(all.clone(), [asks(0, 3)]));
    b.run(60, &all, |_, _| NO_ANSWER);
    assert_eq!(b.blamed(), [DNS_SERVER]);
    b.run(30, &all, fine);
    let (at, told, end) = b.ended[0];
    assert!(told && end == InsightEnd::Recovered);
    assert!(at - 60 <= 20, "over after {} s", at - 60);
}

/// A lift, a change of access point: recorded, and nobody is told.
#[test]
fn what_is_over_soon_is_only_recorded() {
    let all = with(browsing("n"), [goes(DIRECT_WAY, "x.example")]);
    let mut b = Bench::new(&all);
    b.run(60, &all, fine);
    b.run(12, &all, |_, _| What::Unanswered(3_500.0));
    b.run(120, &all, fine);
    assert_eq!(b.told.len(), 0);
    assert!(b.ended.iter().all(|(_, told, _)| !told));
}

/// One application's own trouble, whatever it talks to, is not the network's.
#[test]
fn what_only_one_application_has_is_its_own_doing() {
    let own = WEB.map(|site| Goes {
        app: 2,
        ..goes("n", site)
    });
    let all = with(browsing("n"), own);
    let mut b = Bench::new(&all);
    b.run(120, &all, |g, _| {
        What::Answered(if g.app == 2 { SLOW_MS } else { USUAL_MS })
    });
    assert_eq!(b.told.len(), 0);
}

/// Nine of ten connections take no longer than the 90th percentile of what
/// is usual: that the tenth does is nothing.
#[test]
fn nothing_is_said_of_the_usual_spread() {
    let all = with(
        browsing("n"),
        [goes(DIRECT_WAY, "x.example"), goes(DIRECT_WAY, SERVER)],
    );
    let mut b = Bench::new(&all);
    // The same sequence every time.
    let state = std::cell::Cell::new(0x9e37_79b9_7f4a_7c15_u64);
    b.run(4 * 3600, &all, |_, _| {
        let mut x = state.get();
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        state.set(x);
        What::Answered(if x % 100 < 7 { SLOW_MS } else { USUAL_MS })
    });
    assert_eq!(b.told.len(), 0, "{:?}", b.told);
}

/// Nothing is compared with a guess: a site not known yet says only whether
/// anything gets through.
#[test]
fn what_is_not_known_to_be_usual_is_not_called_slow() {
    let all = with(browsing("n"), [goes(DIRECT_WAY, "x.example")]);
    let mut b = Bench::new(&[]);
    b.run(120, &all, |_, _| What::Answered(SLOW_MS));
    assert_eq!(b.told.len(), 0);
    // A node that does not answer needs no comparison.
    b.run(60, &all, |g, _| match g.out {
        "n" => What::Failed(TimingStage::Tls),
        _ => What::Answered(USUAL_MS),
    });
    assert_eq!(b.blamed(), [node("n", false)]);
}

/// What a trouble shows is not what is usual, until it has gone on for a day.
#[test]
fn a_trouble_is_not_learned() {
    let all = with(browsing("n"), [goes(DIRECT_WAY, "x.example")]);
    let mut b = Bench::new(&all);
    b.run(60, &all, fine);
    assert!(b.show(&all[0], What::Answered(USUAL_MS)));
    b.run(60, &all, |g, _| {
        What::Answered(if g.out == "n" { SLOW_MS } else { USUAL_MS })
    });
    assert!(!b.show(&all[0], What::Answered(SLOW_MS)));
    assert!(b.show(&all[4], What::Answered(USUAL_MS)), "the other way");
    b.at += LEARN_AFTER_MS / 1000;
    assert!(b.show(&all[0], What::Answered(SLOW_MS)));
}

/// A site where silence is usual, as with a chat that only sends.
#[test]
fn silence_where_it_is_usual_is_no_trouble() {
    let chat = goes("n", "chat.example");
    let all = with(browsing("n"), [chat]);
    let mut gather = usual::Gather::default();
    for g in browsing("n") {
        gather.add(&Bench::key(&g), &usual_tally());
    }
    let mut silent = usual_tally();
    silent.answer = Hist::default();
    let of = (MIN_SAMPLES as u32) * SCALE;
    silent.answer.add_ms(f64::from(2 * SILENT_MS), of);
    gather.add(&Bench::key(&chat), &silent);
    let mut b = Bench::new(&[]);
    b.judge.usual = gather.finish();
    b.run(120, &all, |g, _| match g.site {
        "chat.example" => What::Unanswered(3_100.0),
        _ => What::Answered(USUAL_MS),
    });
    assert_eq!(b.told.len(), 0);
}

/// A site that holds a request until it has something to say. While its page
/// is used, few of the requests are held; once it idles, all are.
#[test]
fn requests_a_site_holds_are_no_trouble() {
    let all = [goes("n", "chat.example"), goes("n", "mail.example")];
    let of = (MIN_SAMPLES as u32) * SCALE;
    for (held, blamed) in [(of / 50, 0), (0, 1)] {
        let mut usual = usual_tally();
        usual.answer.add_ms(25_000.0, held);
        let mut gather = usual::Gather::default();
        for g in &all {
            gather.add(&Bench::key(g), &usual);
        }
        let mut b = Bench::new(&[]);
        b.judge.usual = gather.finish();
        b.run(60, &all, |_, at| match at % 2 {
            0 => What::Unanswered(3_100.0),
            _ => What::Answered(25_000.0),
        });
        assert_eq!(b.told.len(), blamed, "{held} held: {:?}", b.told);
    }
}

/// What is answered in the end was slow. Only what never is has failed.
#[test]
fn a_late_answer_turns_a_failure_into_a_slow_one() {
    let site = goes("n", "a.example");
    let all = browsing("n");
    for (late, state) in [
        (true, InsightState::Slower),
        (false, InsightState::FailingMore),
    ] {
        let mut b = Bench::new(&all);
        b.run(60, &all, fine);
        for _ in 0..20 {
            b.run(3, &all, |g, _| match g.site {
                "a.example" => What::Unanswered(3_100.0),
                _ => What::Answered(USUAL_MS),
            });
            let asked = b.judge.votes.iter().rev().find(|c| c.over_ms == WAITS);
            let asked = u64::from(asked.unwrap().flow);
            let flows = std::mem::replace(&mut b.flow, asked - 1);
            if late {
                let votes = b.judge.votes.len();
                assert!(!b.show(&site, What::Answered(5_000.0)), "learned once");
                assert_eq!(b.judge.votes.len(), votes);
            }
            b.flow = flows;
        }
        assert_eq!(b.told.len(), 1);
        assert_eq!(b.told[0].2, [state]);
    }
}

/// Connections begun while a node hangs show it after that too, by getting
/// through late or failing: that was then.
#[test]
fn what_comes_of_a_wait_counts_when_it_was_told_of() {
    let all = with(browsing("n"), browsing(DIRECT_WAY));
    let late = [
        What::Connected(Some(8_000.0)),
        What::Connected(None),
        What::Failed(TimingStage::Connect),
        What::Failed(TimingStage::Tls),
    ];
    let mut b = Bench::new(&all);
    b.run(120, &all, fine);
    b.run(60, &all, |g, _| match g.out {
        "n" => What::Connecting(TimingStage::Connect),
        _ => What::Answered(USUAL_MS),
    });
    assert_eq!(b.blamed(), [node("n", false)]);
    let votes = b.judge.votes.len();
    let waiting: Vec<Cast> = b
        .judge
        .votes
        .iter()
        .filter(|c| c.over_ms == WAITS)
        .cloned()
        .collect();
    assert!(waiting.len() > 20);
    b.at += 5;
    let flow = b.flow;
    for (cast, late) in waiting.iter().zip(late.iter().cycle()) {
        let site = all.iter().find(|g| {
            let named = b.judge.names.get(cast.vote.site);
            g.out == "n" && named.is_some_and(|name| **name == *g.site)
        });
        b.flow = u64::from(cast.flow) - 1;
        b.show(site.unwrap(), *late);
    }
    b.flow = flow;
    assert_eq!(b.judge.votes.len(), votes, "no votes of now");
    assert!(!b.judge.votes.iter().any(|c| c.over_ms == WAITS));
    // Failed ones stay so, and one that took long is slow.
    let count = |stage: u8| b.judge.votes.iter().filter(|c| c.stage == stage).count();
    assert!(count(NODE_STAGE as u8) > 5 && count(FAILED | 1) > 5 && count(FAILED | 2) > 5);
    // One got through just now, whenever it began.
    assert_eq!(down(&b), None);
    b.run(20, &all, fine);
    assert_eq!(b.ended.len(), 1, "{:?}", b.ended);
}

/// The network is back, and what goes direct is as good as ever at once. The
/// last connections through the node finish late: that was the network.
#[test]
fn what_the_local_network_explained_is_not_held_against_a_node_after() {
    let all = with(browsing("n"), browsing(DIRECT_WAY));
    let mut b = Bench::new(&all);
    b.run(60, &all, fine);
    b.run(60, &all, |_, _| What::Connecting(TimingStage::Connect));
    let back = b.at;
    b.run(60, &all, |g, at| match g.out {
        "n" if at < back + 26 => What::Connected(Some(2_000.0)),
        _ => What::Answered(USUAL_MS),
    });
    let causes: Vec<_> = b.told.iter().map(|(_, c, _)| c.kind).collect();
    assert_eq!(causes, [InsightCauseKind::LocalNetwork]);
}

/// A node that had stopped working is in no trouble from when it works again,
/// and a few bad connections more do not bring that back.
#[test]
fn a_node_that_works_again_starts_anew() {
    let all = with(browsing("n"), browsing(DIRECT_WAY));
    let mut b = Bench::new(&all);
    b.run(60, &all, fine);
    b.run(60, &all, |g, _| match g.out {
        "n" => What::Failed(TimingStage::Connect),
        _ => What::Answered(USUAL_MS),
    });
    assert_eq!(b.blamed(), [node("n", false)]);
    assert!(b.judge.works_again("n", 7), "it ends at once");
    assert!(b.judge.open.is_empty());
    assert!(matches!(
        b.judge.changed.events[..],
        [Event::InsightFindingEnded(_)]
    ));
    let slow = What::Connected(Some(2_000.0));
    b.run(60, &all, |g, at| match g.out {
        "n" if at % 9 == 0 => slow,
        _ => What::Answered(USUAL_MS),
    });
    assert_eq!(b.told.len(), 1, "{:?}", b.told);
    assert!(!b.judge.works_again("n", 7));
}

/// More than usual is lost on the way through a node, whatever the sites.
#[test]
fn a_node_that_loses_packets_is_told_of() {
    let all = with(browsing("n"), [goes(DIRECT_WAY, "x.example")]);
    // A connection that ran for ten minutes may have lost them long ago.
    for (ms, blamed) in [(5_000, vec![node("n", false)]), (600_000, vec![])] {
        let mut b = Bench::new(&all);
        let lost = |lost| What::Lost {
            segments: 1000,
            lost,
            ms,
        };
        b.run(60, &all, |_, _| lost(1));
        assert_eq!(b.told.len(), 0);
        b.run(60, &all, |g, _| match g.out {
            "n" => lost(50),
            _ => What::Answered(USUAL_MS),
        });
        assert_eq!(b.blamed(), blamed);
        assert!(b.told.iter().all(|t| t.2 == [InsightState::Lossy]));
    }
}

/// QUIC the network does not pass is a conclusion of its own: once it is
/// drawn, what it was drawn from is held against nobody.
#[test]
fn quic_that_is_blocked_blames_no_site() {
    let quic = WEB.map(|site| Goes {
        quic: true,
        ..goes(DIRECT_WAY, site)
    });
    let all = with(browsing(DIRECT_WAY), quic);
    let mut b = Bench::new(&all);
    b.run(15, &all, |g, _| match g.quic {
        true => What::Unanswered(3_500.0),
        false => What::Answered(USUAL_MS),
    });
    b.judge.retain(|c| !c.quic);
    b.run(60, &browsing(DIRECT_WAY), fine);
    assert_eq!(b.told.len(), 0);
}

/// Which application a connection is of shows only after it connected: that
/// connecting goes well says nothing for the others.
#[test]
fn what_is_of_no_known_application_exonerates_nobody() {
    let all = with(
        browsing("n"),
        [goes(DIRECT_WAY, "x.example"), goes(DIRECT_WAY, "y.example")],
    );
    let mut b = Bench::new(&all);
    b.run(120, &all, fine);
    let connects = all.iter().map(|g| Goes { app: 0, ..*g });
    let both = with(all.clone(), connects);
    b.run(60, &both, |g, _| match (g.out, g.app) {
        ("n", 1) => What::Answered(SLOW_MS),
        (_, 0) => What::Connected(Some(USUAL_MS)),
        _ => What::Answered(USUAL_MS),
    });
    assert_eq!(b.blamed(), [node("n", false)]);
}

/// Where a connection that takes long is decides whom it is held against.
#[test]
fn taking_long_to_connect_is_held_against_the_part_it_waits_for() {
    let all = with(browsing("n"), browsing(DIRECT_WAY));
    for (stage, blamed) in [
        (TimingStage::Connect, vec![node("n", false)]),
        (TimingStage::Tls, vec![node("n", false)]),
        // Its name being looked up is the DNS servers' doing.
        (TimingStage::Resolve, vec![]),
    ] {
        let mut b = Bench::new(&all);
        b.run(120, &all, fine);
        b.run(60, &all, |g, _| match g.out {
            "n" => What::Connecting(stage),
            _ => What::Answered(USUAL_MS),
        });
        assert_eq!(b.blamed(), blamed, "{stage:?}");
    }
    // The node was asked for one site and waits for it.
    let site = all[0].site;
    let mut b = Bench::new(&all);
    b.run(120, &all, fine);
    b.run(60, &all, |g, _| match (g.out, g.site == site) {
        ("n", true) => What::Connecting(TimingStage::Confirm),
        _ => What::Answered(USUAL_MS),
    });
    assert_eq!(b.blamed(), [(InsightCauseKind::Service, site, false)]);
}

fn attempt(b: &mut Bench, g: &Goes, stage: Option<TimingStage>) {
    b.show(g, stage.map_or(What::Connected(None), What::Failed));
}

fn down(b: &Bench) -> Option<Down> {
    b.judge.down(Through::Node("n", 7), b.now())
}

#[test]
fn a_node_is_down_when_all_attempts_fail_while_others_get_through() {
    let (n, direct) = (goes("n", "a.example"), goes(DIRECT_WAY, "x.example"));
    let mut b = Bench::new(&[]);
    let tls = Some(TimingStage::Tls);
    attempt(&mut b, &n, tls);
    b.at += 5;
    attempt(&mut b, &n, tls);
    b.at += 5;
    attempt(&mut b, &n, Some(TimingStage::Connect));
    assert_eq!(down(&b), None, "nothing says that the network works");
    attempt(&mut b, &direct, None);
    let expected = Down {
        failures: 3,
        span_ms: 10_000,
        stage: TimingStage::Tls,
    };
    assert_eq!(down(&b), Some(expected));
    // The network goes too: the node cannot be told any more.
    b.at += 1;
    attempt(&mut b, &direct, Some(TimingStage::Connect));
    b.show(&direct, What::Connecting(TimingStage::Connect));
    assert_eq!(down(&b), Some(expected), "a site that is not known to work");
    // One that gets through ends it.
    b.at += 1;
    attempt(&mut b, &n, None);
    assert_eq!(down(&b), None);
}

/// Attempts count from when they fail, however long they had been told of as
/// waiting, and whatever got through meanwhile.
#[test]
fn attempts_that_hang_show_a_node_down_when_they_fail() {
    let (n, direct) = (goes("n", "a.example"), goes(DIRECT_WAY, "x.example"));
    let hang = |last: What| {
        let mut b = Bench::new(&[]);
        for _ in 0..3 {
            b.at += 5;
            b.show(&n, What::Connecting(TimingStage::Connect));
        }
        b.at = 20;
        b.show(&n, What::Connected(None));
        let mut at = [What::Failed(TimingStage::Connect); 3];
        at[2] = last;
        for (flow, what) in at.into_iter().enumerate() {
            b.at += 5;
            b.flow = flow as u64;
            b.show(&n, what);
        }
        b.show(&direct, What::Connected(None));
        down(&b).map(|d| (d.failures, d.span_ms))
    };
    assert_eq!(hang(What::Failed(TimingStage::Connect)), Some((3, 10_000)));
    assert_eq!(hang(What::Connected(None)), None);
}

/// Connections from before that break say nothing of the way there now.
#[test]
fn what_breaks_later_neither_shows_a_node_down_nor_that_it_works() {
    let (n, direct) = (goes("n", "a.example"), goes(DIRECT_WAY, "x.example"));
    let (connect, confirm) = (TimingStage::Connect, TimingStage::Confirm);
    let transfer = What::Broke(TimingStage::Transfer);
    for (attempts, end, failures) in [
        (What::Failed(connect), transfer, Some(3)),
        (What::Failed(connect), What::Broke(confirm), Some(3)),
        (transfer, transfer, None),
        // The node answers, that it cannot reach the site; or does not.
        (What::Failed(connect), What::Refused, None),
        (What::Failed(confirm), transfer, Some(3)),
    ] {
        let mut b = Bench::new(&[n]);
        for _ in 0..3 {
            b.show(&n, attempts);
            b.at += 5;
        }
        b.show(&n, end);
        attempt(&mut b, &direct, None);
        assert_eq!(
            down(&b).map(|d| d.failures),
            failures,
            "{attempts:?} {end:?}"
        );
    }
}

/// The router answers for names it knows while nothing passes beyond it.
#[test]
fn a_dns_server_vouches_for_the_network_unless_what_goes_direct_fails() {
    let (n, direct) = (goes("n", "a.example"), goes(DIRECT_WAY, "x.example"));
    let mut b = Bench::new(&[direct]);
    let connect = Some(TimingStage::Connect);
    for _ in 0..3 {
        attempt(&mut b, &n, connect);
        b.at += 5;
    }
    b.show(&goes(DIRECT_WAY, SERVER), What::Answered(5.0));
    assert!(down(&b).is_some());
    attempt(&mut b, &direct, connect);
    b.show(&goes(DIRECT_WAY, SERVER), What::Answered(5.0));
    assert_eq!(down(&b), None);
}

/// Retries of one connection, and failures all at once, say little.
#[test]
fn a_node_is_not_down_for_one_connection_or_one_moment() {
    let (n, direct) = (goes("n", "a.example"), goes(DIRECT_WAY, "x.example"));
    let mut b = Bench::new(&[]);
    attempt(&mut b, &direct, None);
    for _ in 0..5 {
        attempt(&mut b, &n, Some(TimingStage::Tls));
    }
    b.at += 9;
    attempt(&mut b, &direct, None);
    attempt(&mut b, &n, Some(TimingStage::Tls));
    assert_eq!(down(&b), None, "nine seconds");
    let mut b = Bench::new(&[]);
    for _ in 0..5 {
        b.flow = 1;
        attempt(&mut b, &n, Some(TimingStage::Tls));
        b.at += 5;
    }
    attempt(&mut b, &direct, None);
    assert_eq!(down(&b), None, "one connection");
}

/// After a change of network the old connections fail, which says nothing;
/// that something gets through does.
#[test]
fn failures_right_after_a_change_do_not_count() {
    let (n, direct) = (goes("n", "a.example"), goes(DIRECT_WAY, "x.example"));
    let mut b = Bench::new(&[]);
    b.judge.settle(b.now());
    for _ in 0..4 {
        attempt(&mut b, &n, Some(TimingStage::Tls));
        attempt(&mut b, &direct, None);
        b.at += 6;
    }
    assert_eq!(down(&b), None);
    b.at = GRACE_MS / 1000;
    attempt(&mut b, &n, Some(TimingStage::Tls));
    b.at += 5;
    attempt(&mut b, &n, Some(TimingStage::Tls));
    b.at += 5;
    attempt(&mut b, &n, Some(TimingStage::Tls));
    assert_eq!(down(&b).map(|d| d.failures), Some(3));
}

#[test]
fn another_network_starts_anew() {
    let all = browsing("n");
    let mut b = Bench::new(&all);
    b.run(60, &all, |_, _| What::Answered(SLOW_MS));
    assert_eq!(b.told.len(), 1);
    assert!(b.judge.on_network("cafe"));
    assert!(!b.judge.busy() && b.judge.stale);
    let [Event::InsightFindingEnded(f)] = &b.judge.changed.events[..] else {
        panic!("{:?}", b.judge.changed)
    };
    assert_eq!(
        (f.network.as_str(), f.ended),
        (HOME, Some(InsightEnd::NoSamples))
    );
}

/// Names and nodes are let go of once nothing speaks of them.
#[test]
fn the_names_are_bounded_by_the_votes() {
    let mut b = Bench::new(&[]);
    b.judge.keep = 32;
    for i in 0..5_000u64 {
        b.at += 1;
        b.flow = i;
        let name: &'static str = Box::leak(format!("s{i}.example").into_boxed_str());
        b.show(&goes("n", name), What::Connected(None));
    }
    assert!(b.judge.votes.len() <= 32);
    assert!(
        b.judge.names.ids.len() <= 2 * 32 + 65,
        "{}",
        b.judge.names.ids.len()
    );
}

#[test]
fn changing_node_hashes_on_one_site_reuses_only_unreferenced_ways() {
    let all = with(browsing("n"), [goes(DIRECT_WAY, "x.example")]);
    let mut b = Bench::new(&all);
    b.run(60, &all, |g, _| {
        What::Answered(if g.out == "n" { SLOW_MS } else { USUAL_MS })
    });
    assert_eq!(b.blamed(), [node("n", false)]);
    let judge = &mut b.judge;
    let open = judge.node_way("n", 7).unwrap();
    judge.forget();
    judge.keep = 32;
    let key = Bench::key(&all[0]);
    let mut sight = Sight {
        key: &key,
        node: None,
        proxied: true,
        group: None,
        app: 1,
        asked: 0,
        flow: 0,
        what: What::Connected(None),
    };
    for hash in 100..=u64::from(u16::MAX) + 200 {
        sight.node = Some(hash);
        sight.flow = hash;
        judge.see(&sight, T0 + 61_000);
        let way = judge.votes.back().unwrap().vote.way;
        assert!(way >= NODES && way != open);
        assert!(judge.nodes.len() <= judge.keep + TICKS + 1 + 64);
        for cast in &judge.votes {
            let slot = usize::from(cast.vote.way - NODES);
            assert_eq!(judge.nodes[slot].as_ref().unwrap().1, u64::from(cast.flow));
        }
    }
    assert_eq!(judge.node_way("n", 7), Some(open));
    assert!(judge.works_again("n", 7));
    assert!(judge.votes.iter().all(|c| !c.past));
}

#[test]
fn a_burst_of_successes_reads_no_unrelated_votes() {
    for keep in [VOTES_MOBILE, VOTES] {
        let g = goes("n", "one.example");
        let mut b = Bench::new(&[g]);
        b.judge.keep = keep;
        for _ in 0..keep {
            b.show(&g, What::Connected(None));
        }
        assert_eq!(b.judge.votes.len(), keep);
        assert_eq!(b.judge.by_flow.visits, 0);
        assert!(b.judge.by_flow.waiting.is_empty());

        b.show(&g, What::Connecting(TimingStage::Connect));
        let waiting = b.flow;
        for _ in 1..keep {
            b.show(&g, What::Connected(None));
        }
        assert_eq!(b.judge.by_flow.visits, 0);
        assert_eq!(b.judge.by_flow.latest.len(), keep);
        b.at += 4;
        b.flow = waiting - 1;
        b.show(&g, What::Connected(None));
        assert_eq!(b.judge.by_flow.visits, 1);
        assert!(b.judge.by_flow.waiting.is_empty());
        let oldest = &b.judge.votes[0];
        assert_eq!(oldest.over_ms, 4000);
        assert!(oldest.through);
        // A retry within a second updates only the matching vote.
        b.flow = waiting;
        b.show(&g, What::Failed(TimingStage::Tls));
        b.flow = waiting;
        b.show(&g, What::Failed(TimingStage::Connect));
        assert_eq!(b.judge.by_flow.visits, 3);
        assert_eq!(b.judge.votes.back().unwrap().tries, 2);
    }
}

#[test]
fn indexed_votes_match_reverse_search_after_merges_evictions_and_resets() {
    let mut b = Bench::new(&[]);
    b.judge.keep = 7;
    let mut now = T0;
    let check = |judge: &Judge| {
        let by_flow = &judge.by_flow;
        let mut latest = HashMap::new();
        let mut waiting = BTreeSet::new();
        for (at, c) in judge.votes.iter().enumerate().rev() {
            let position = by_flow.first + at as u64;
            if !c.server {
                latest.entry((c.flow, c.vote.way)).or_insert(position);
            }
            if c.over_ms == WAITS {
                waiting.insert((c.flow, c.vote.way, position));
            }
        }
        assert_eq!(by_flow.latest, latest);
        assert_eq!(by_flow.waiting, waiting);
    };
    let show = |judge: &mut Judge, flow, hash, at, what| {
        let key = Bench::key(&goes("n", "one.example"));
        judge.see(
            &Sight {
                key: &key,
                node: Some(hash),
                proxied: true,
                group: None,
                app: 1,
                asked: 0,
                flow,
                what,
            },
            at,
        );
        check(judge);
    };
    let judge = &mut b.judge;
    let wait = What::Connecting(TimingStage::Tls);
    let fail = What::Failed(TimingStage::Tls);
    let ok = What::Connected(None);
    show(judge, 1, 7, now, ok);
    show(judge, 1, 7, now + 999, wait);
    assert_eq!(judge.votes.len(), 1);
    show(judge, 1, 7, now + 1000, wait);
    show(judge, 1, 8, now + 1000, wait);
    assert_eq!(judge.votes.len(), 3);
    show(judge, 1, 7, now + 3000, fail);
    assert_eq!(judge.votes[1].tries, 1);
    assert_eq!(judge.votes[0].over_ms, WAITS);
    assert_eq!(judge.votes[2].over_ms, WAITS);
    show(judge, 1, 7, now + 3100, ok);
    assert_eq!(judge.votes[0].over_ms, 3100);
    now += 4000;
    for i in 2..24 {
        show(judge, i, 7, now, if i % 2 == 0 { wait } else { ok });
    }
    judge.retain(|c| c.flow % 3 != 0);
    check(judge);
    show(judge, 22, 7, now, ok);
    show(judge, 23, 7, now, fail);
    now += blame::AGE_MS + 1;
    show(judge, 24, 7, now, wait);
    assert_eq!(judge.votes.len(), 1);
    judge.on_network("cafe");
    check(judge);
    show(judge, 24, 7, now, ok);
    assert!(judge.votes.is_empty(), "a sight from the old network");
    judge.on_network(HOME);
    show(judge, 24, 7, now, wait);
    judge.settle(now);
    check(judge);
    show(judge, 24, 7, now, ok);
    assert_eq!(judge.votes[0].over_ms, 0);
}
