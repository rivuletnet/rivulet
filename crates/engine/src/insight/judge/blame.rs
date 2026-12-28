//! Which part of the network is to blame, of what the connections show.
//!
//! Every connection is asked one question: did it do worse than its like
//! usually does? Its answers are [`Vote`]s. A part (a site reached through a
//! way, a way, the network the device is on) is in trouble when more of its
//! votes are bad than chance would have it, over at least [`SPAN_MS`]. To
//! blame is the largest part that explains the bad ones and beside which
//! others did well *at the same moments*: a node, when what goes direct is
//! fine while it is not; the local network, when nothing is. Where nothing
//! beside it can tell, it says so ([`Part::WayOrLocal`]).
//!
//! It knows nothing of protocols, thresholds of milliseconds or kinds of
//! faults: only votes, and how unlikely they are.
use std::{
    cell::Cell,
    cmp::Reverse,
    collections::{BTreeMap, HashMap, HashSet},
};

/// How sure it has to be: what chance alone would do less than once in a
/// thousand times. The one level every comparison here uses. There are
/// thousands of judgements a day; at one in a hundred, noise alone was called
/// a trouble every few hours, and the faults of the lab were found no sooner.
const SURE: f64 = 0.001;
/// The share of the votes that is bad when nothing is wrong: a vote is bad
/// beyond the 90th percentile of what is usual, so one in ten is.
pub(super) const USUAL_BAD: f64 = 0.1;
/// Fewer bad votes than this are never a trouble, whatever else was seen:
/// three out of three are one in a thousand, and can be one page's
/// connections that a single lost packet held up.
const FEWEST: usize = 4;
/// The bad votes of a trouble are at least this far apart, and it is over
/// when this long passed without one: what an application opens together
/// fails together for any passing reason. As long as the criterion of a node
/// that stopped working has always asked for.
pub(super) const SPAN_MS: u64 = 10_000;
/// What counts is the last this long...
const RECENT_MS: u64 = 30_000;
/// ... or this many votes, where they come more seldom: enough for eight bad
/// ones to be unlikely at one in ten ...
const RECENT_VOTES: usize = 20;
/// ... but none older than this, which says nothing of now.
pub(super) const AGE_MS: u64 = 120_000;
/// Votes this close to a bad one were cast at the same moment. Half and
/// twice of it blame the same.
const MOMENT_MS: u64 = 1_000;
/// The share of bad votes of a part none of whose votes are fine: not one,
/// for the next might be.
const ALL_BAD: f64 = 0.995;

/// What a vote says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Sign {
    /// As good as usual.
    Fine,
    /// It got through, and nobody knows how long that usually takes: it
    /// speaks only against a part being broken altogether.
    Through,
    /// The way itself did badly, whatever lies behind it.
    Way,
    /// What was asked for did badly: the site, or anything before it.
    Site,
    /// It lost more than usual, on the way.
    Lossy,
}

impl Sign {
    pub fn bad(self) -> bool {
        matches!(self, Sign::Way | Sign::Site | Sign::Lossy)
    }
}

/// The way of everything that goes direct.
pub(super) const DIRECT: u16 = 0;
/// The way of the questions to the DNS servers of the network.
pub(super) const DNS: u16 = 1;
/// The first of the nodes' ways.
pub(super) const NODES: u16 = 2;

/// What a connection showed at a moment. Names are numbers here.
#[derive(Clone, Debug)]
pub(super) struct Vote {
    pub at_ms: u64,
    pub way: u16,
    pub site: u32,
    /// Zero for an unknown application.
    pub app: u32,
    /// The name a DNS server was asked for; zero when nobody was.
    pub asked: u32,
    pub sign: Sign,
    notes: Cell<u8>,
}

/// A larger part explained the vote: it is not held against its site too.
const EXPLAINED: u8 = 1;
/// The name was asked for again after it, and that one counts ([`by_name`]).
const AGAIN: u8 = 2;

impl Vote {
    pub fn new(at_ms: u64, way: u16, sign: Sign) -> Self {
        Vote {
            at_ms,
            way,
            site: 0,
            app: 0,
            asked: 0,
            sign,
            notes: Cell::new(0),
        }
    }
    fn is(&self, note: u8) -> bool {
        self.notes.get() & note != 0
    }
    fn note(&self, note: u8, on: bool) {
        let others = self.notes.get() & !note;
        self.notes.set(if on { others | note } else { others });
    }
}

/// A part of the network.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) enum Part {
    /// The network the device is on, or what lies right behind it.
    Local,
    /// The DNS servers of that network.
    Dns,
    /// All that goes one way: a node, or direct.
    Way(u16),
    /// The way or the local network: nothing beside it tells them apart.
    WayOrLocal(u16),
    /// A site, through the way given.
    Site(u16, u32),
    /// The same, or whatever is before it: nothing else was seen.
    SiteOrMore(u16, u32),
}

/// A part to blame.
#[derive(Clone, Debug)]
pub(super) struct Blame {
    pub part: Part,
    /// Another way did well beside it, so that it is not the local network.
    pub apart: bool,
    pub trouble: Trouble,
}

/// The chance of at least `k` of `n` where each is one with chance `p`;
/// one where that is what to expect, which no comparison here tells apart.
pub(super) fn at_least(k: u64, n: u64, p: f64) -> f64 {
    if k as f64 <= n as f64 * p || k == 0 {
        return 1.0;
    }
    if k > n {
        return 0.0;
    }
    let odds = p / (1.0 - p);
    sum(
        chance(k, n, p),
        (k..n).map(|i| (n - i) as f64 / (i + 1) as f64 * odds),
    )
}

/// The chance of at most `k` of `n`.
fn at_most(k: u64, n: u64, p: f64) -> f64 {
    if k as f64 >= n as f64 * p {
        return 1.0;
    }
    let odds = (1.0 - p) / p;
    sum(
        chance(k, n, p),
        (1..=k).rev().map(|i| i as f64 / (n - i + 1) as f64 * odds),
    )
}

/// The chance of exactly `k` of `n`.
fn chance(k: u64, n: u64, p: f64) -> f64 {
    let ways: f64 = (1..=k.min(n - k))
        .map(|i| ((n - i + 1) as f64 / i as f64).ln())
        .sum();
    (ways + k as f64 * p.ln() + (n - k) as f64 * (1.0 - p).ln()).exp()
}

/// The first term and those that follow, each the one before times a ratio
/// that only falls.
fn sum(first: f64, ratios: impl Iterator<Item = f64>) -> f64 {
    let (mut term, mut sum) = (first, first);
    for ratio in ratios {
        term *= ratio;
        sum += term;
        if term < sum * 1e-9 {
            break;
        }
    }
    sum
}

/// How many of `votes` are bad.
fn bad(votes: &[&Vote]) -> usize {
    let counted = votes.iter().filter(|v| !v.is(AGAIN));
    counted.filter(|v| v.sign.bad()).count()
}

/// How many `votes` are.
fn count(votes: &[&Vote]) -> usize {
    votes.iter().filter(|v| !v.is(AGAIN)).count()
}

/// No more are bad than the share that always is.
fn usual(votes: &[&Vote]) -> bool {
    bad(votes) as f64 <= count(votes) as f64 * USUAL_BAD
}

/// More are bad than chance has it.
pub(super) fn unusual(bad: usize, of: usize) -> bool {
    at_least(bad as u64, of as u64, USUAL_BAD) < SURE
}

/// A part in trouble.
#[derive(Clone, Debug)]
pub(super) struct Trouble {
    pub first_ms: u64,
    pub last_ms: u64,
    pub bad: usize,
    /// The moments it did badly: from a bad vote to the last one before a
    /// fine one.
    at: Vec<(u64, u64)>,
    /// The share of bad votes at those moments.
    share: f64,
}

impl Trouble {
    /// Nothing got through at its moments.
    fn whole(&self) -> bool {
        self.share == ALL_BAD
    }
    /// It went on long enough to be more than one moment's.
    fn lasted(&self) -> bool {
        self.last_ms - self.first_ms >= SPAN_MS
    }
    /// The votes cast at its moments.
    fn meanwhile<'a>(&self, votes: &[&'a Vote]) -> Vec<&'a Vote> {
        let mut moments = self.at.iter().peekable();
        votes
            .iter()
            .filter(|v| {
                while moments.next_if(|m| m.1 + MOMENT_MS < v.at_ms).is_some() {}
                moments.peek().is_some_and(|m| m.0 <= v.at_ms + MOMENT_MS)
            })
            .copied()
            .collect()
    }
    /// Those of `votes` that can say how others did at its moments: that
    /// something got through tells only when here nothing does.
    fn beside<'a>(&self, votes: &[&'a Vote]) -> Vec<&'a Vote> {
        let mut votes = self.meanwhile(votes);
        votes.retain(|v| self.whole() || v.sign != Sign::Through);
        votes
    }
    /// `votes` were as good as ever at its moments, and enough to tell.
    fn spares(&self, votes: &[&Vote]) -> bool {
        let votes = self.beside(votes);
        let (bad, of) = (bad(&votes), count(&votes));
        bad < of
            && at_most(bad as u64, of as u64, self.share) < SURE
            && !(bad > 1 && unusual(bad, of))
    }
    /// `votes` did badly at its moments too, as far as they tell.
    fn shared_by(&self, votes: &[&Vote]) -> bool {
        let votes = self.beside(votes);
        let (bad, of) = (bad(&votes), count(&votes));
        bad > 0 && (bad == of || bad > 1 && unusual(bad, of))
    }
}

/// Whether the trouble `votes` tell of is over at `now`: were it still
/// there, so many fine votes after the last bad one would be unlikely, and
/// it never paused for so long.
fn over(votes: &[&Vote], now: u64) -> bool {
    let at: Vec<usize> = (0..votes.len()).filter(|&i| votes[i].sign.bad()).collect();
    let (Some(&first), Some(&last)) = (at.first(), at.last()) else {
        return true;
    };
    let during = &votes[first..=last];
    let share = (bad(during) as f64 / count(during) as f64).min(ALL_BAD);
    let after = count(&votes[last + 1..]) as i32;
    let pause = at
        .windows(2)
        .map(|w| votes[w[1]].at_ms - votes[w[0]].at_ms)
        .fold(SPAN_MS, u64::max);
    (1.0 - share).powi(after) < SURE && now.saturating_sub(votes[last].at_ms) >= pause
}

/// What `votes` show, leaving out what was over before the latest trouble
/// began; none when they are nothing unusual.
fn unusual_of(mut votes: &[&Vote]) -> Option<Trouble> {
    let mut start = 0;
    let mut longest = 0;
    let mut before: Option<usize> = None;
    let mut first = None;
    for i in (0..votes.len()).filter(|&i| votes[i].sign.bad()) {
        if let Some(last) = before {
            let pause = votes[i].at_ms - votes[last].at_ms;
            if pause > longest {
                longest = pause;
                let head = &votes[start..i];
                let since = votes[first.unwrap_or(last)].at_ms;
                if bad(head) >= FEWEST
                    && unusual(bad(head), count(head))
                    && votes[last].at_ms - since >= SPAN_MS
                    && over(head, votes[i].at_ms)
                {
                    (start, longest, first) = (i, 0, None);
                }
            }
        }
        first.get_or_insert(i);
        before = Some(i);
    }
    votes = &votes[start..];
    let bad = bad(votes);
    if bad < FEWEST || !unusual(bad, count(votes)) {
        return None;
    }
    let mut at: Vec<(u64, u64)> = Vec::new();
    let mut running = false;
    for v in votes {
        match (v.sign.bad(), at.last_mut()) {
            (true, Some(moment)) if running => moment.1 = v.at_ms,
            (true, _) => at.push((v.at_ms, v.at_ms)),
            _ => {}
        }
        running = v.sign.bad();
    }
    let mut trouble = Trouble {
        first_ms: at[0].0,
        last_ms: at[at.len() - 1].1,
        bad,
        at,
        share: 1.0,
    };
    let of = count(&trouble.meanwhile(votes));
    trouble.share = (bad as f64 / of as f64).min(ALL_BAD);
    Some(trouble)
}

/// The trouble `votes` are in at `now`.
fn trouble(votes: &[&Vote], now: u64) -> Option<Trouble> {
    unusual_of(votes).filter(|t| t.lasted() && !over(votes, now))
}

/// The children (sites, applications) whose taking away leaves the rest
/// well.
struct Split<'a> {
    worst: Vec<u32>,
    trouble: Trouble,
    /// The rest is well, and more than those taken away.
    apart: bool,
    rest: Vec<&'a Vote>,
}

/// Takes away the child with the most bad votes until the rest is in no
/// trouble, and then those in trouble by themselves, which are lost among
/// many that are well; none when nothing is in trouble.
fn split<'a>(votes: &[&'a Vote], by: fn(&Vote) -> u32, now: u64) -> Option<Split<'a>> {
    let mut all = trouble(votes, now);
    // By bad votes, the most first; of equals the one seen first.
    let mut counts: HashMap<u32, (usize, Reverse<usize>)> = HashMap::new();
    for (i, v) in votes.iter().enumerate().filter(|(_, v)| v.sign.bad()) {
        counts.entry(by(v)).or_insert((0, Reverse(i))).0 += usize::from(!v.is(AGAIN));
    }
    let mut by_bad: Vec<(usize, Reverse<usize>, u32)> = counts
        .into_iter()
        .map(|(child, (n, at))| (n, at, child))
        .collect();
    by_bad.sort_unstable();
    let mut rest = votes.to_vec();
    let mut worst = Vec::new();
    while trouble(&rest, now).is_some() {
        let most = by_bad.pop()?.2;
        worst.push(most);
        rest.retain(|v| by(v) != most);
    }
    for (_, _, child) in by_bad.into_iter().rev().take_while(|c| c.0 >= FEWEST) {
        let (own, others): (Vec<_>, Vec<_>) = rest.iter().copied().partition(|v| by(v) == child);
        if let Some(own) = trouble(&own, now) {
            all.get_or_insert(own);
            worst.push(child);
            rest = others;
        }
    }
    let all = all?;
    let taken: Vec<&Vote> = votes
        .iter()
        .filter(|v| worst.contains(&by(v)))
        .copied()
        .collect();
    let trouble = trouble(&taken, now).unwrap_or(all);
    let mut left: Vec<u32> = trouble.meanwhile(&rest).iter().map(|v| by(v)).collect();
    left.sort_unstable();
    left.dedup();
    Some(Split {
        apart: worst.len() <= left.len() && trouble.spares(&rest),
        worst,
        trouble,
        rest,
    })
}

/// The application whose own doing the trouble at `sites` is: it alone has
/// it, at more than one site, or at a site where others are well.
fn own_doing(votes: &[&Vote], sites: &[u32], now: u64) -> Option<u32> {
    let alone = |votes: &[&Vote]| {
        let split = split(votes, |v| v.app, now)?;
        match split.worst[..] {
            [app] if split.apart => Some(app),
            _ => None,
        }
    };
    // Whose a connection is shows only after it began: one of an application
    // not known yet says nothing of how others do.
    let votes: Vec<&Vote> = votes.iter().filter(|v| v.app != 0).copied().collect();
    let app = alone(&votes)?;
    if let [site] = sites {
        let here: Vec<&Vote> = votes.iter().filter(|v| v.site == *site).copied().collect();
        if alone(&here) != Some(app) {
            return None;
        }
    }
    Some(app)
}

/// The latest of the votes of one way that say how it is now.
fn recent(votes: Vec<&Vote>, now: u64) -> Vec<&Vote> {
    let recent = votes.partition_point(|v| v.at_ms + RECENT_MS < now);
    let from = recent.min(votes.len().saturating_sub(RECENT_VOTES));
    votes[from..].to_vec()
}

/// `votes`, where the questions to DNS servers count by the name asked for: a
/// name nobody knows is asked for again and again, for one kind of record
/// after the other, and says no more of the server than once. Each server's
/// last word on a name holds, and takes back what it said before; a name
/// that did badly at one of them did badly. The bad votes before that word
/// only show since when.
fn by_name(votes: Vec<&Vote>) -> Vec<&Vote> {
    if votes.iter().all(|v| v.asked == 0) {
        return votes;
    }
    let mut answered: HashSet<(u32, u32)> = HashSet::new();
    let mut bad: HashSet<u32> = HashSet::new();
    let mut kept: Vec<&Vote> = Vec::with_capacity(votes.len());
    for vote in votes.into_iter().rev() {
        let of = (vote.site, vote.asked);
        if vote.asked != 0 {
            if answered.contains(&of) {
                continue;
            }
            if vote.sign.bad() {
                vote.note(AGAIN, !bad.insert(vote.asked));
            } else {
                answered.insert(of);
            }
        }
        kept.push(vote);
    }
    let mut fine: HashSet<u32> = HashSet::new();
    kept.retain(|v| {
        v.asked == 0 || v.sign.bad() || !bad.contains(&v.asked) && fine.insert(v.asked)
    });
    kept.reverse();
    kept
}

/// What a way shows.
enum Shows<'a> {
    /// Nothing wrong, as far as these votes go.
    Calm(Vec<&'a Vote>),
    /// One or a few of its sites are in trouble while the rest is well.
    Sites(Vec<(u32, Trouble)>, Vec<&'a Vote>),
    /// Its only trouble is at one site, and nothing says the rest is well.
    One(u32, Trouble),
    /// All of it.
    Whole(Trouble),
}

fn look<'a>(all: &[&'a Vote], way: u16, now: u64) -> Shows<'a> {
    if way == DNS {
        return match trouble(all, now) {
            Some(t) => Shows::One(0, t),
            None => Shows::Calm(all.to_vec()),
        };
    }
    // First whether the way itself may be to blame, with every vote.
    if let shows @ (Shows::Whole(_) | Shows::One(..)) = look_at(all.to_vec(), way, now) {
        return shows;
    }
    // Then its sites.
    look_at(unexplained(all), way, now)
}

/// The votes no larger part explained.
fn unexplained<'a>(votes: &[&'a Vote]) -> Vec<&'a Vote> {
    let unexplained = votes.iter().filter(|v| !v.is(EXPLAINED));
    unexplained.copied().collect()
}

fn look_at<'a>(mut votes: Vec<&'a Vote>, way: u16, now: u64) -> Shows<'a> {
    loop {
        // The path to a node is the same whatever the site.
        let path = (way >= NODES)
            .then(|| {
                let of_path = votes.iter().filter(|v| v.sign != Sign::Site);
                trouble(&of_path.copied().collect::<Vec<_>>(), now)
            })
            .flatten();
        let sites = split(&votes, |v| v.site, now);
        if let Some(sites) = &sites
            && let Some(app) = own_doing(&votes, &sites.worst, now)
        {
            votes.retain(|v| v.app != app);
            continue;
        }
        return match (path, sites) {
            (Some(path), _) => Shows::Whole(path),
            (None, None) => Shows::Calm(votes),
            (None, Some(s)) if s.apart => {
                let of = |site: &u32| (*site, s.trouble.clone());
                Shows::Sites(s.worst.iter().map(of).collect(), s.rest)
            }
            (None, Some(s)) if s.worst.len() == 1 => Shows::One(s.worst[0], s.trouble),
            (None, Some(s)) => Shows::Whole(s.trouble),
        };
    }
}

/// The parts to blame at `now`, of `votes` in the order they were cast.
pub(super) fn blame<'v>(votes: impl Iterator<Item = &'v Vote>, now: u64) -> Vec<Blame> {
    let mut ways: BTreeMap<u16, Vec<&Vote>> = BTreeMap::new();
    for vote in votes.filter(|v| v.at_ms + AGE_MS >= now) {
        ways.entry(vote.way).or_default().push(vote);
    }
    let mut whole: BTreeMap<u16, Trouble> = BTreeMap::new();
    let mut one: BTreeMap<u16, (u32, Trouble)> = BTreeMap::new();
    let mut calm: BTreeMap<u16, Vec<&Vote>> = BTreeMap::new();
    let mut sites: BTreeMap<u16, Vec<(u32, Trouble)>> = BTreeMap::new();
    for (&way, votes) in &mut ways {
        *votes = by_name(recent(std::mem::take(votes), now));
        match look(votes, way, now) {
            Shows::Calm(votes) => {
                calm.insert(way, votes);
            }
            Shows::Sites(found, rest) => {
                sites.insert(way, found);
                calm.insert(way, rest);
            }
            Shows::One(site, t) => {
                one.insert(way, (site, t));
            }
            Shows::Whole(t) => {
                whole.insert(way, t);
            }
        }
    }
    let mut hit = whole.clone();
    hit.extend(one.iter().map(|(way, (_, t))| (*way, t.clone())));
    let worst = hit.values().max_by_key(|t| t.bad).cloned();
    if let Some(worst) = &worst {
        // Whoever does badly at the very moments the worst does has the
        // same trouble; unless that is only a few of its sites, while the
        // others are as good as ever.
        for (way, rest) in calm.iter().filter(|(way, _)| **way != DNS) {
            if sites.contains_key(way) && worst.spares(rest) && usual(&worst.beside(rest)) {
                continue;
            }
            if let Some(t) = unusual_of(&worst.meanwhile(&ways[way])).filter(Trouble::lasted) {
                hit.insert(*way, t);
                sites.remove(way);
            }
        }
    }
    // Whether something that `t`, of `hit`, did not hit was well meanwhile.
    // Names say so only against a whole break.
    let spared = |t: &Trouble, hit: &BTreeMap<u16, Trouble>| {
        calm.iter().any(|(way, votes)| {
            !hit.contains_key(way) && (*way != DNS || t.whole()) && t.spares(votes)
        })
    };
    let mut out = Vec::new();
    match worst {
        Some(worst) if !whole.is_empty() || hit.len() > 1 => {
            // What goes direct shares everything but the node: when it is
            // well, so is the local network; when it is not, nothing else
            // vouches for that.
            let none = Vec::new();
            let direct = calm.get(&DIRECT).unwrap_or(&none);
            let shared = hit.contains_key(&DIRECT) || worst.shared_by(direct);
            let well = !shared && spared(&worst, &hit);
            if !well && hit.keys().any(|way| *way < NODES) {
                out.push(Blame {
                    part: Part::Local,
                    apart: false,
                    trouble: joined(hit.values()),
                });
            } else {
                out.extend(hit.iter().map(|(&way, t)| {
                    let part = match way {
                        DNS => Part::Dns,
                        DIRECT => Part::Way(way),
                        _ if well => Part::Way(way),
                        _ => Part::WayOrLocal(way),
                    };
                    Blame {
                        part,
                        apart: well,
                        trouble: t.clone(),
                    }
                }));
            }
            for vote in hit.keys().flat_map(|way| &ways[way]) {
                vote.note(EXPLAINED, vote.is(EXPLAINED) || vote.sign.bad());
            }
        }
        // One site through one way, and nothing to compare it with there.
        _ => {
            one.retain(|way, _| {
                *way == DNS || split(&unexplained(&ways[way]), |v| v.site, now).is_some()
            });
            out.extend(one.into_iter().map(|(way, (site, t))| Blame {
                part: match way {
                    DNS => Part::Dns,
                    _ => Part::SiteOrMore(way, site),
                },
                apart: spared(&t, &hit),
                trouble: t,
            }));
        }
    }
    out.extend(sites.into_iter().flat_map(|(way, sites)| {
        sites.into_iter().map(move |(site, trouble)| Blame {
            part: Part::Site(way, site),
            apart: true,
            trouble,
        })
    }));
    out
}

/// One trouble several ways are in.
fn joined<'a>(ways: impl Iterator<Item = &'a Trouble>) -> Trouble {
    ways.cloned()
        .reduce(|mut all, t| {
            all.first_ms = all.first_ms.min(t.first_ms);
            all.last_ms = all.last_ms.max(t.last_ms);
            all.bad += t.bad;
            all
        })
        .expect("a way in trouble")
}
