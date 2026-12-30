//! What is wrong with the network now, and where.
//!
//! One judgement answers for everything the kernel says of its quality: is
//! anyone affected now, in which part does it lie, is that part broken, slow
//! or losing packets, how sure is that, and is it over. It rests on real
//! connections only, each compared with what is usual for its like
//! ([`usual`]), and on one rule for where the trouble lies ([`blame`]).
//!
//! Whoever sees a connection do something says so with a [`Sight`]:
//! connecting ended, a request was answered or is still not, the connection
//! ended. The judgement is made once a second while anything moves
//! ([`Insight::judge`]). A part that most of the last [`TICKS`] judgements
//! blame is recorded; when something has been to blame for [`HOLD_MS`], it is
//! told, so that a break of a few seconds is only recorded. It ends when most
//! of the last [`TICKS`] judgements no longer blame it: seconds after the
//! connections do well again.
//!
//! A node all attempts through which fail is told at once ([`Judge::down`]):
//! that takes no comparison, only proof that the network itself works.
//!
//! What a part in trouble shows is not learned as usual, from the first bad
//! vote on and until it has been so for [`LEARN_AFTER_MS`]: by then it is.
mod blame;
mod class;
mod shown;
mod usual;

pub(crate) use class::{Attempt, Class, Destination, WINDOW};
pub(crate) use shown::Tracked;

use super::{
    ANSWER, CONNECTED_STAGE, FAILURE_STAGES, Family, Insight, Key, NODE_STAGE, Subject, Transport,
};
use blame::{Blame, DIRECT, DNS, NODES, Part, Sign, Vote};
use rivulet_control::{
    Event,
    types::{InsightEnd, InsightFinding, InsightState, TimingStage},
};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    sync::Arc,
};
use usual::Usual;

/// The judgements that decide together, one a second.
const TICKS: usize = (blame::SPAN_MS / 1000) as usize;
/// Something is to blame this long before the user is told: shorter ones
/// (a lift, a change of access point) are over before anyone could act.
const HOLD_MS: u64 = 30_000;
/// A connection or an answer that takes longer than this has not come: it
/// speaks before it is over.
pub(crate) const SILENT_MS: u32 = 3_000;
/// What a connection shows within this time is one vote, the worst.
const ONE_VOTE_MS: u64 = 1_000;
/// After a network change or a wake, nothing counts for this long: the new
/// path is still being set up.
pub(crate) const GRACE_MS: u64 = 30_000;
/// A trouble that lasted this long is learned as usual. A day has every hour
/// in it once, and an evening that is slow every day has ended by then.
const LEARN_AFTER_MS: u64 = 24 * 60 * 60_000;
/// Timeline events from this long before a trouble began are possible
/// causes.
pub(crate) const EVENTS_BEFORE_MS: u64 = 120_000;

/// The attempts that failed count this long towards a node that stopped
/// working: long enough for a few independent connections of a user who is
/// browsing.
const DOWN_MS: u64 = 60_000;
/// Failures it takes: one or two are the noise of any path...
const DOWN_FAILURES: u32 = 3;
/// ... from this many connections: one's retries say little.
const DOWN_FLOWS: usize = 2;

/// Votes kept: on a desktop, two minutes of 34 a second; on a phone, 8.
pub(crate) const VOTES: usize = 4096;
pub(crate) const VOTES_MOBILE: usize = 1024;

/// A stage needs this many flows for its median to say anything.
pub(super) const MIN_STAGE_SAMPLES: u64 = 5;
/// Of two medians, one is clearly longer from this many times the other: one
/// bucket of the histograms is 26 % wide.
pub(super) const SLOW_RATIO: f64 = usual::RATIO;
/// And at least this much longer, in milliseconds.
pub(super) const SLOW_EXTRA_MS: f64 = 30.0;

/// A median of `ms` is clearly slower than one of `usual`.
pub fn clearly_slower(ms: f64, usual: f64) -> bool {
    ms >= SLOW_RATIO * usual && ms - usual >= SLOW_EXTRA_MS
}

/// One way fails more than others with at least this many failures and
/// flows: three failures of five flows say little.
const MORE_FAILURES: u64 = 5;
pub(crate) const MORE_FLOWS: u64 = 20;
/// At a failure rate at least this many times that of the others, and at
/// least this rate.
const FAILING_RATIO: f64 = 3.0;
const FAILING_RATE: f64 = 0.10;

pub(crate) fn rate(failed: u64, flows: u64) -> f64 {
    if flows == 0 {
        0.0
    } else {
        failed as f64 / flows as f64
    }
}

/// `failed` of `flows` is clearly more than the rate `usual`.
pub(crate) fn failing_more(failed: u64, flows: u64, usual: f64) -> bool {
    let now = rate(failed, flows);
    failed >= MORE_FAILURES
        && flows >= MORE_FLOWS
        && now >= FAILING_RATIO * usual
        && now >= FAILING_RATE
}

/// What a connection, or a question to a DNS server, showed.
#[derive(Clone, Copy, Debug)]
pub(crate) enum What {
    /// It is connected; how long the way took, when that was measured: a
    /// round trip to the node, or connecting to the site directly.
    Connected(Option<f64>),
    /// Connecting has taken [`SILENT_MS`] so far and is in this stage.
    Connecting(TimingStage),
    /// An attempt to connect failed in this stage.
    Failed(TimingStage),
    /// The node was reached, and answered that it cannot reach the site.
    Refused,
    /// It failed in this stage after it had connected, some time ago.
    Broke(TimingStage),
    /// A request, or a question, was answered after this many milliseconds.
    Answered(f64),
    /// A request has not been answered for this many milliseconds. It may
    /// still be.
    Unanswered(f64),
    /// A DNS server did not answer within this many milliseconds, or could
    /// not tell.
    Unresolved(f64),
    /// It ended after this many milliseconds, having counted this many
    /// segments and those of them lost or out of order.
    Lost { segments: u64, lost: u64, ms: u64 },
}

/// Who showed what.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Sight<'a> {
    pub key: &'a Key,
    /// The configuration hash of the node or endpoint it goes through; none
    /// for what goes direct.
    pub node: Option<u64>,
    /// The node connects to the site for it. Otherwise how connecting went
    /// is the site's to answer for, whatever the way.
    pub proxied: bool,
    /// The innermost automatic group on its way.
    pub group: Option<&'a str>,
    /// Its application, by any number; zero when unknown.
    pub app: u32,
    /// The name a DNS server was asked for, as [`number`] has it; zero for a
    /// connection.
    pub asked: u32,
    pub flow: u64,
    pub what: What,
}

/// A number for `name`, never zero: enough to tell applications, or names
/// looked up, from each other without keeping them.
pub(crate) fn number(name: &str) -> u32 {
    let hash = crate::attention::fingerprint(name);
    ((hash ^ (hash >> 32)) as u32).max(1)
}

/// Names by number, zero for none. A number is given again only once
/// nothing kept has it.
#[derive(Debug, Default)]
struct Names {
    ids: HashMap<Arc<str>, u32>,
    list: Vec<Option<Arc<str>>>,
    free: Vec<u32>,
}

impl Names {
    fn id(&mut self, name: &str) -> u32 {
        if let Some(id) = self.ids.get(name) {
            return *id;
        }
        let name: Arc<str> = Arc::from(name);
        let id = self.free.pop().unwrap_or_else(|| {
            self.list.push(None);
            self.list.len() as u32
        });
        self.list[id as usize - 1] = Some(name.clone());
        self.ids.insert(name, id);
        id
    }
    fn get(&self, id: u32) -> Option<&Arc<str>> {
        self.list.get((id as usize).checked_sub(1)?)?.as_ref()
    }
    fn keep(&mut self, live: &BTreeSet<u32>) {
        self.ids.retain(|_, id| live.contains(id));
        for (i, slot) in self.list.iter_mut().enumerate() {
            let id = i as u32 + 1;
            if slot.is_some() && !live.contains(&id) {
                *slot = None;
                self.free.push(id);
            }
        }
    }
}

/// A vote and what it rests on.
#[derive(Clone, Debug)]
struct Cast {
    vote: Vote,
    /// The low half of the flow's number: enough to tell a few apart.
    flow: u32,
    /// The automatic group on the way, by name; zero for none.
    group: u32,
    /// The milliseconds of `stage`, for one that took time; the share of the
    /// segments lost, for one that lost some.
    ms: f32,
    /// The stage that took time, or [`FAILED`] and an index into
    /// [`FAILURE_STAGES`]; [`NOTHING`].
    stage: u8,
    /// The attempts that failed in it.
    tries: u8,
    /// Something of it got to the other end of the way.
    through: bool,
    /// How long after the vote that was over which it is of. [`WAITS`]: it is
    /// not, and what comes of it amends the vote.
    over_ms: u32,
    /// It was of a trouble that is over, which explains it.
    past: bool,
    /// A question to a DNS server, whose tag is the site.
    server: bool,
    /// A datagram session's: its QUIC handshake, or that it cannot be opened.
    quic: bool,
    family: Family,
}

const FAILED: u8 = 0x80;
const NOTHING: u8 = 0x7f;
const WAITS: u32 = u32::MAX;
/// Indices into [`FAILURE_STAGES`].
const IN_RESOLVE: u8 = 0;
const IN_TRANSFER: u8 = 4;

impl Cast {
    /// Whether it says anything of the part it was seen in: that the name of
    /// a node has no address is its DNS servers' doing.
    fn tells(&self) -> bool {
        self.server || self.stage != FAILED | IN_RESOLVE
    }
    /// Whether it says anything of how things are now.
    fn counts(&self) -> bool {
        !self.past && self.tells()
    }
    /// When it showed what it shows in the end; that it still waits, when it
    /// was told of.
    fn shown_ms(&self) -> u64 {
        let over = self.over_ms != WAITS;
        self.vote.at_ms + u64::from(if over { self.over_ms } else { 0 })
    }
    fn state(&self) -> Option<InsightState> {
        match self.vote.sign {
            Sign::Fine | Sign::Through => None,
            Sign::Lossy => Some(InsightState::Lossy),
            Sign::Way | Sign::Site if self.stage & FAILED != 0 => Some(InsightState::FailingMore),
            Sign::Way | Sign::Site => Some(InsightState::Slower),
        }
    }
}

/// Positions in the vote deque, numbered from `first` so popping the
/// front never moves the other entries. Only the latest vote for a flow
/// and way can match the one-second window. Older waits, however, can
/// still be amended, most recent first.
#[derive(Debug, Default)]
struct ByFlow {
    first: u64,
    latest: HashMap<(u32, u16), u64>,
    waiting: BTreeSet<(u32, u16, u64)>,
    #[cfg(test)]
    visits: usize,
}

impl ByFlow {
    fn add(&mut self, at: usize, cast: &Cast) {
        let position = self.first + at as u64;
        if !cast.server {
            self.latest.insert((cast.flow, cast.vote.way), position);
        }
        if cast.over_ms == WAITS {
            self.waiting.insert((cast.flow, cast.vote.way, position));
        }
    }

    fn pop(&mut self, cast: &Cast) {
        let key = (cast.flow, cast.vote.way);
        if !cast.server && self.latest.get(&key) == Some(&self.first) {
            self.latest.remove(&key);
        }
        if cast.over_ms == WAITS {
            self.waiting.remove(&(cast.flow, cast.vote.way, self.first));
        }
        self.first += 1;
    }

    fn index(&mut self, position: u64) -> usize {
        #[cfg(test)]
        {
            self.visits += 1;
        }
        (position - self.first) as usize
    }
}

/// What a trouble is called: its part, whatever else is not certain.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Label {
    /// First, for it goes before the parts it takes in.
    Local,
    Dns,
    Way(u16),
    Site(u32),
}

impl Label {
    fn of(part: Part) -> Self {
        match part {
            Part::Local => Label::Local,
            Part::Dns => Label::Dns,
            Part::Way(way) | Part::WayOrLocal(way) => Label::Way(way),
            Part::Site(_, site) | Part::SiteOrMore(_, site) => Label::Site(site),
        }
    }
    /// `cast` was seen in it.
    fn holds(self, cast: &Cast) -> bool {
        match self {
            Label::Local => true,
            Label::Dns => cast.server,
            Label::Way(way) => cast.vote.way == way,
            Label::Site(site) => cast.vote.site == site && !cast.server,
        }
    }
}

/// One judgement of a part.
#[derive(Clone, Copy, Debug)]
struct Blamed {
    label: Label,
    /// Nothing beside it was well, so that it may be more than this part.
    unsure: bool,
    /// It is not the local network.
    apart: bool,
    first_ms: u64,
}

/// A trouble going on.
#[derive(Clone, Debug)]
struct Open {
    label: Label,
    unsure: bool,
    /// It was told of as something that is not the local network. What it
    /// shows is explained by that, and says nothing of what is around it.
    known: bool,
    /// Its first bad vote, and its last.
    since_ms: u64,
    last_ms: u64,
    told: bool,
    /// What was wrong when it last was: its states, and a bit for each stage
    /// that was slow and for each that failed.
    states: Vec<InsightState>,
    slow: u8,
    failed: u8,
}

/// An attempt through a way that stopped working.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Down {
    pub failures: u32,
    /// From the first to the last failure counted.
    pub span_ms: u64,
    /// The stage most of them failed in; the latest wins a tie.
    pub stage: TimingStage,
}

/// What stopped working, or did not.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Through<'a> {
    /// A node, by tag and configuration hash.
    Node(&'a str, u64),
    /// Every member of an automatic group.
    Group(&'a str),
}

/// The votes, and the troubles they tell of.
#[derive(Debug)]
pub(crate) struct Judge {
    /// The network the votes are of; empty while it is not known.
    network: Arc<str>,
    votes: VecDeque<Cast>,
    by_flow: ByFlow,
    keep: usize,
    names: Names,
    /// The nodes' ways by [`NODES`]: tag and configuration hash; none for a
    /// number free again.
    nodes: Vec<Option<(Arc<str>, u64)>>,
    /// The outbounds of [`DIRECT`] and [`DNS`].
    direct: [Arc<str>; 2],
    usual: Usual,
    /// What is usual on cellular data, to compare a slow network with.
    cellular: Usual,
    /// `usual` is not this network's yet.
    stale: bool,
    /// The last [`TICKS`] judgements.
    ticks: VecDeque<Vec<Blamed>>,
    /// Since when each of them has blamed something.
    blamed_ms: Option<u64>,
    open: Vec<Open>,
    /// What changed, for [`Insight::judged`].
    changed: Judged,
    judged_ms: u64,
    grace_until_ms: u64,
}

impl Default for Judge {
    fn default() -> Self {
        Judge {
            network: Arc::from(""),
            votes: VecDeque::new(),
            by_flow: ByFlow::default(),
            keep: VOTES,
            names: Names::default(),
            nodes: Vec::new(),
            direct: ["direct", "direct"].map(Arc::from),
            usual: Usual::default(),
            cellular: Usual::default(),
            stale: false,
            ticks: VecDeque::new(),
            blamed_ms: None,
            open: Vec::new(),
            changed: Judged::default(),
            judged_ms: 0,
            grace_until_ms: 0,
        }
    }
}

/// What the judgements changed.
#[derive(Debug, Default)]
pub(crate) struct Judged {
    /// A trouble began: worth measuring what is near.
    pub began: bool,
    /// The troubles told, started or ended, in order. What they may come
    /// from is not in them yet.
    pub events: Vec<Event>,
    /// Those that ended before they were told.
    pub passed: Vec<InsightFinding>,
}

impl Judge {
    pub(super) fn estimated_bytes(&self) -> usize {
        self.votes.capacity() * size_of::<Cast>()
            + self.by_flow.latest.capacity() * size_of::<((u32, u16), u64)>()
            + self.by_flow.waiting.len() * size_of::<(u32, u16, u64)>()
            + self.open.capacity() * size_of::<Open>()
            + self
                .ticks
                .iter()
                .map(|t| t.capacity() * size_of::<Blamed>())
                .sum::<usize>()
    }

    /// Whether anything is unsettled, so that the judgement has to go on
    /// though nothing moves.
    pub fn busy(&self) -> bool {
        !self.open.is_empty() || self.ticks.iter().any(|t| !t.is_empty())
    }

    /// Goes on with `network`, empty while it is not known: whatever was
    /// wrong was wrong on the one before. Whether it is another one.
    fn on_network(&mut self, network: &str) -> bool {
        if *self.network == *network {
            return false;
        }
        for open in std::mem::take(&mut self.open) {
            self.ended(&open, InsightEnd::NoSamples);
        }
        self.network = Arc::from(network);
        self.forget();
        self.ticks.clear();
        self.blamed_ms = None;
        self.usual = Usual::default();
        self.stale = true;
        true
    }

    fn ended(&mut self, open: &Open, end: InsightEnd) {
        let finding = self.finding(open, Some(end));
        if open.told {
            let event = Event::InsightFindingEnded(finding);
            self.changed.events.push(event);
        } else {
            self.changed.passed.push(finding);
        }
    }

    /// The trouble at `label` is over: what was seen there was that.
    fn put_behind(&mut self, label: Label) {
        for cast in self.votes.iter_mut().filter(|c| label.holds(c)) {
            cast.past = true;
        }
        for tick in &mut self.ticks {
            tick.retain(|b| label != Label::Local && b.label != label);
        }
    }

    /// The node `tag` of configuration `hash`, which had stopped working
    /// altogether, works again; whether that ends a trouble.
    fn works_again(&mut self, tag: &str, hash: u64) -> bool {
        let Some(way) = self.node_way(tag, hash) else {
            return false;
        };
        let label = Label::Way(way);
        let open = self.open.iter().position(|open| open.label == label);
        let open = open.map(|at| self.open.remove(at));
        if let Some(open) = &open {
            self.ended(open, InsightEnd::Recovered);
        }
        self.put_behind(label);
        open.is_some()
    }

    /// The network changed, or the device woke: what was seen was of the
    /// path before.
    pub fn settle(&mut self, now_ms: u64) {
        self.grace_until_ms = now_ms + GRACE_MS;
        self.forget();
    }

    pub fn in_grace(&self, now_ms: u64) -> bool {
        now_ms < self.grace_until_ms
    }

    /// Forgets what was seen so far.
    pub fn forget(&mut self) {
        self.votes.clear();
        self.by_flow = ByFlow::default();
    }

    fn retain(&mut self, keep: impl FnMut(&Cast) -> bool) {
        let before = self.votes.len();
        self.votes.retain(keep);
        if self.votes.len() != before {
            self.by_flow = ByFlow::default();
            for (at, cast) in self.votes.iter().enumerate() {
                self.by_flow.add(at, cast);
            }
        }
    }

    fn node_way(&self, tag: &str, hash: u64) -> Option<u16> {
        let at = self.nodes.iter().position(|node| {
            node.as_ref()
                .is_some_and(|(t, h)| **t == *tag && *h == hash)
        })?;
        Some(NODES + at as u16)
    }

    fn node(&mut self, tag: &str, hash: u64) -> Option<u16> {
        if let Some(way) = self.node_way(tag, hash) {
            return Some(way);
        }
        let mut free = self.nodes.iter().position(Option::is_none);
        // Even a single site can outlive many configurations. Sweep before
        // growing, leaving room for every vote and label and a batch of new
        // identities. At the number limit never alias a way still in use.
        if free.is_none()
            && (self.nodes.len() > usize::from(u16::MAX - NODES)
                || self.nodes.len()
                    >= self.votes.len()
                        + self.open.len()
                        + self.ticks.iter().map(Vec::len).sum::<usize>()
                        + 64)
        {
            self.sweep();
            free = self.nodes.iter().position(Option::is_none);
        }
        let at = free.unwrap_or(self.nodes.len());
        let way = NODES.checked_add(u16::try_from(at).ok()?)?;
        let node = Some((Arc::from(tag), hash));
        if free.is_some() {
            self.nodes[at] = node;
        } else {
            self.nodes.push(node);
        }
        Some(way)
    }

    fn tag(&self, way: u16) -> Option<&Arc<str>> {
        let at = usize::from(way.checked_sub(NODES)?);
        Some(&self.nodes.get(at)?.as_ref()?.0)
    }

    /// Lets go of the names and nodes nothing kept speaks of.
    fn sweep(&mut self) {
        let mut names: BTreeSet<u32> = BTreeSet::new();
        let mut ways: BTreeSet<u16> = BTreeSet::new();
        for cast in &self.votes {
            names.extend([cast.vote.site, cast.group]);
            ways.insert(cast.vote.way);
        }
        let labels = self.ticks.iter().flatten().map(|b| b.label);
        for label in labels.chain(self.open.iter().map(|o| o.label)) {
            match label {
                Label::Way(way) => drop(ways.insert(way)),
                Label::Site(site) => drop(names.insert(site)),
                Label::Local | Label::Dns => {}
            }
        }
        self.names.keep(&names);
        for (i, node) in self.nodes.iter_mut().enumerate() {
            if !ways.contains(&(NODES + i as u16)) {
                *node = None;
            }
        }
    }

    /// Whether what `subject` shows through `outbound` is no measure of what
    /// is usual: the path is still being set up, or it is part of a trouble
    /// that began less than [`LEARN_AFTER_MS`] ago.
    fn blames(&self, subject: &Subject, outbound: Option<&str>, now_ms: u64) -> bool {
        if self.in_grace(now_ms) {
            return true;
        }
        self.open
            .iter()
            .filter(|o| now_ms.saturating_sub(o.since_ms) < LEARN_AFTER_MS)
            .any(|o| match o.label {
                Label::Local => true,
                Label::Dns => matches!(subject, Subject::Server(_)),
                Label::Way(way) => outbound == Some(self.outbound(way)),
                Label::Site(site) => {
                    subject.name().is_some() && subject.name() == self.names.get(site)
                }
            })
    }

    /// The outbound of `way`.
    fn outbound(&self, way: u16) -> &str {
        let direct = self.direct.get(usize::from(way));
        direct.or_else(|| self.tag(way)).map_or("", |tag| &**tag)
    }

    /// Takes in `sight` at `now_ms`; whether its numbers are to be learned
    /// as usual.
    pub fn see(&mut self, sight: &Sight<'_>, now_ms: u64) -> bool {
        let Some(outbound) = sight.key.outbound.as_deref() else {
            return false;
        };
        // One admitted before the network was known is of this one.
        let on = &sight.key.network;
        if !on.is_empty() && *on != self.network {
            return false;
        }
        let subject = &sight.key.subject;
        let server = matches!(subject, Subject::Server(_));
        let of_site = self.usual.site(outbound, sight.key);
        let of_way = self.usual.way(outbound);
        let proxied = sight.proxied;
        // What does not say whose fault it is counts against a site only
        // when that one is known to work.
        let (known, failed) = (of_site.works, |stage| (f64::NAN, FAILED | stage));
        let timed = |usually: Option<usual::Usually>, ms: f64, bad: Sign, stage: usize| {
            let sign = match usually {
                Some(usually) if usually.exceeded(ms) => bad,
                Some(_) => Sign::Fine,
                None => Sign::Through,
            };
            (sign, (ms, stage as u8))
        };
        let (sign, (ms, stage)) = match sight.what {
            What::Connected(ms) => {
                let (usually, bad, stage) = if proxied {
                    (of_way.and_then(|w| w.path), Sign::Way, NODE_STAGE)
                } else {
                    (of_site.connect, Sign::Site, CONNECTED_STAGE)
                };
                match ms {
                    Some(ms) => timed(usually, ms, bad, stage),
                    None => (Sign::Through, (f64::NAN, NOTHING)),
                }
            }
            What::Answered(ms) => timed(of_site.answer, ms, Sign::Site, ANSWER),
            What::Unanswered(ms) => match of_site.answer {
                Some(usually) if usually.exceeded(ms) => (Sign::Site, failed(IN_TRANSFER)),
                _ => return !self.blames(subject, Some(outbound), now_ms),
            },
            What::Connecting(_) | What::Failed(_) | What::Broke(_) | What::Refused => {
                let stage = match sight.what {
                    What::Connecting(stage) | What::Failed(stage) | What::Broke(stage) => stage,
                    _ => TimingStage::Confirm,
                };
                let at = FAILURE_STAGES.iter().position(|s| *s == stage).unwrap_or(1) as u8;
                match stage {
                    TimingStage::Resolve if proxied => (Sign::Way, failed(at)),
                    TimingStage::Confirm | TimingStage::Transfer if known => {
                        (Sign::Site, failed(at))
                    }
                    TimingStage::Connect | TimingStage::Tls if proxied => (Sign::Way, failed(at)),
                    TimingStage::Connect | TimingStage::Tls if known => (Sign::Site, failed(at)),
                    _ => return false,
                }
            }
            // It did answer for that name meanwhile, only not for every kind
            // of record.
            What::Unresolved(ms) if self.answered(sight, now_ms, ms) => return false,
            What::Unresolved(_) if known => (Sign::Site, failed(IN_RESOLVE)),
            What::Lost { segments, lost, ms } => {
                // At the usual rate, fewer than one flow of ten this long
                // would lose as much: what "beyond the 90th percentile" is
                // for a count.
                let rare = of_way.and_then(|w| w.loss).is_some_and(|rate| {
                    lost > 0
                        && blame::at_least(lost, segments, rate.min(1.0 - 1e-9)) < blame::USUAL_BAD
                });
                // When it lost them nobody knows. One that ran for longer than
                // it takes a trouble to be over may have done so before.
                if !rare || ms > blame::SPAN_MS {
                    return !self.blames(subject, Some(outbound), now_ms);
                }
                (Sign::Lossy, (lost as f64 / segments as f64, NOTHING))
            }
            What::Unresolved(_) => return false,
        };
        let way = match sight.node {
            Some(hash) => {
                let Some(way) = self.node(outbound, hash) else {
                    return false;
                };
                way
            }
            None if server => DNS,
            None => DIRECT,
        };
        let (through, tries) = match sight.what {
            What::Connected(_) | What::Answered(_) | What::Refused => (true, 0),
            What::Failed(_) => (false, 1),
            // One that breaks later shows neither.
            _ => (false, 0),
        };
        let over = through || matches!(sight.what, What::Failed(_) | What::Broke(_));
        let waits = matches!(sight.what, What::Connecting(_) | What::Unanswered(_));
        // It was told of, and learned, as a silence.
        let late =
            !server && matches!(sight.what, What::Answered(ms) if ms >= f64::from(SILENT_MS));
        if over
            && !server
            && self.amend(sight.flow as u32, way, now_ms, through, |cast| {
                // What took long but not longer than usual where it was timed
                // was held up before that.
                if sign.bad() {
                    (cast.vote.sign, cast.ms, cast.stage) = (sign, ms as f32, stage);
                }
                cast.tries = tries;
            })
        {
            return !late && !self.blames(subject, Some(outbound), now_ms);
        }
        // That something works counts at once: the path is there.
        if sign.bad() && self.in_grace(now_ms) {
            return false;
        }
        if let Some(tag) = self.direct.get_mut(usize::from(way))
            && **tag != *outbound
        {
            *tag = Arc::from(outbound);
        }
        let site = match subject.name() {
            Some(name) => self.names.id(name),
            None => 0,
        };
        let group = sight.group.map_or(0, |group| self.names.id(group));
        let at_ms = now_ms.max(self.votes.back().map_or(0, |c| c.vote.at_ms));
        let mut vote = Vote::new(at_ms, way, sign);
        (vote.site, vote.app, vote.asked) = (site, sight.app, sight.asked);
        self.cast(Cast {
            vote,
            flow: sight.flow as u32,
            group,
            ms: ms as f32,
            stage,
            tries,
            through,
            over_ms: if waits { WAITS } else { 0 },
            past: false,
            server,
            quic: sight.key.transport == Transport::Udp,
            family: sight.key.family,
        });
        !late && !self.blames(subject, Some(outbound), now_ms)
    }

    /// Whether the server `sight` is of answered another question for the same
    /// name in the last `ms` milliseconds.
    fn answered(&self, sight: &Sight<'_>, now_ms: u64, ms: f64) -> bool {
        let Some(server) = sight.key.subject.name().and_then(|n| self.names.ids.get(n)) else {
            return false;
        };
        let since = now_ms.saturating_sub(ms as u64);
        let of = |v: &Vote| v.asked == sight.asked && v.site == *server && !v.sign.bad();
        let meanwhile = self.votes.iter().rev();
        meanwhile
            .take_while(|c| c.vote.at_ms >= since)
            .any(|c| c.server && c.vote.asked != 0 && of(&c.vote))
    }

    /// What `flow` waited for on `way` when it was told of as waiting is over
    /// at `now_ms`, and whether it got `through`: `how` amends that vote. It
    /// was cast when it went badly; how long it takes to find that out says
    /// nothing of now. False when it was not told of.
    fn amend(
        &mut self,
        flow: u32,
        way: u16,
        now_ms: u64,
        through: bool,
        how: impl FnOnce(&mut Cast),
    ) -> bool {
        if self.by_flow.waiting.is_empty() {
            return false;
        }
        let range = (flow, way, 0)..=(flow, way, u64::MAX);
        let Some(&key) = self.by_flow.waiting.range(range).next_back() else {
            return false;
        };
        let cast = &mut self.votes[self.by_flow.index(key.2)];
        cast.over_ms = now_ms.saturating_sub(cast.vote.at_ms) as u32;
        if cast.over_ms != WAITS {
            self.by_flow.waiting.remove(&key);
        }
        cast.through = through;
        how(cast);
        true
    }

    fn cast(&mut self, cast: Cast) {
        // The worst of what a connection shows at a moment counts.
        let since = cast.vote.at_ms.saturating_sub(ONE_VOTE_MS - 1);
        // Each question to a DNS server is one of its own.
        let key = (cast.flow, cast.vote.way);
        if !cast.server
            && let Some(&position) = self.by_flow.latest.get(&key)
            && let before = &mut self.votes[self.by_flow.index(position)]
            && before.vote.at_ms >= since
        {
            let waiting = before.over_ms == WAITS;
            let tries = before.tries.saturating_add(cast.tries);
            let through = before.through || cast.through;
            let (at_ms, over_ms) = (before.vote.at_ms, cast.over_ms);
            let later = (cast.vote.at_ms - at_ms) as u32;
            let worse = !before.vote.sign.bad() && cast.vote.sign != Sign::Through;
            // Whose it is may show only now.
            let app = before.vote.app.max(cast.vote.app);
            // A failure on the way there says more than one behind it.
            if worse || before.tries == 0 && cast.tries > 0 {
                *before = cast;
                before.vote.at_ms = at_ms;
            }
            before.over_ms = over_ms.saturating_add(later);
            if waiting != (before.over_ms == WAITS) {
                let key = (before.flow, before.vote.way, position);
                if waiting {
                    self.by_flow.waiting.remove(&key);
                } else {
                    self.by_flow.waiting.insert(key);
                }
            }
            (before.tries, before.through, before.vote.app) = (tries, through, app);
            return;
        }
        while self.votes.len() >= self.keep
            || self
                .votes
                .front()
                .is_some_and(|c| c.vote.at_ms + blame::AGE_MS < cast.vote.at_ms)
        {
            let old = self.votes.pop_front().unwrap();
            self.by_flow.pop(&old);
        }
        self.by_flow.add(self.votes.len(), &cast);
        self.votes.push_back(cast);
        // Rarely enough to cost nothing, often enough to bound the names.
        if self.names.ids.len() > 2 * self.votes.len() + 64 {
            self.sweep();
        }
    }

    /// Whether `through` stopped working: every attempt since the last that
    /// got through failed, in at least [`DOWN_FAILURES`] attempts of
    /// [`DOWN_FLOWS`] connections, [`blame::SPAN_MS`] apart, while the
    /// network itself works: the last thing another way showed is that it
    /// gets through. That a DNS server answers, which may be the router, says
    /// so only while nothing shows that what goes direct does not.
    pub fn down(&self, through: Through<'_>, now_ms: u64) -> Option<Down> {
        if self.in_grace(now_ms) {
            return None;
        }
        let of = |cast: &Cast| match through {
            Through::Node(tag, hash) => cast
                .vote
                .way
                .checked_sub(NODES)
                .and_then(|at| self.nodes[usize::from(at)].as_ref())
                .is_some_and(|(t, h)| **t == *tag && *h == hash),
            Through::Group(name) => self.names.get(cast.group).is_some_and(|n| **n == *name),
        };
        // The last to end first, whenever it began.
        let votes = self.votes.iter().rev();
        let mut recent: Vec<&Cast> = votes
            .take_while(|c| c.vote.at_ms + DOWN_MS >= now_ms)
            .collect();
        recent.sort_by_key(|c| Reverse(c.shown_ms()));
        let failures: Vec<&Cast> = recent
            .iter()
            .filter(|c| of(c))
            .take_while(|c| !c.through)
            .filter(|c| c.tries > 0)
            .copied()
            .collect();
        let (last, first) = (failures.first()?, failures.last()?);
        let count: u32 = failures.iter().map(|c| u32::from(c.tries)).sum();
        let flows: BTreeSet<u32> = failures.iter().map(|c| c.flow).collect();
        let span_ms = last.shown_ms() - first.shown_ms();
        if count < DOWN_FAILURES || flows.len() < DOWN_FLOWS || span_ms < blame::SPAN_MS {
            return None;
        }
        let mut latest = BTreeMap::new();
        for cast in recent.iter().filter(|c| !of(c)) {
            latest.entry(cast.vote.way).or_insert(cast.through);
        }
        if latest.get(&DIRECT) == Some(&false) {
            latest.remove(&DNS);
        }
        latest.values().any(|through| *through).then(|| Down {
            failures: count,
            span_ms,
            stage: most_common(failures.iter().rev().map(|c| c.stage & !FAILED)),
        })
    }

    /// The parts to blame at `now_ms`. Those known already are looked at by
    /// themselves, and the others without them: a site that has been down for
    /// an hour does not make a slow node look like the local network.
    fn blamed_at(&self, now_ms: u64) -> Vec<Blamed> {
        let mut blamed: Vec<Blamed> = Vec::new();
        if !self.votes.iter().any(|c| c.vote.sign.bad()) {
            return blamed;
        }
        let known: Vec<Label> = self
            .open
            .iter()
            .filter(|o| o.known)
            .map(|o| o.label)
            .collect();
        let of = |label: Label, way: u16| {
            let votes = self
                .votes
                .iter()
                .filter(move |c| c.counts() && label.holds(c));
            blame::blame(votes.filter(|c| c.vote.way == way).map(|c| &c.vote), now_ms)
        };
        for label in &known {
            let mut ways: Vec<u16> = self
                .votes
                .iter()
                .filter(|c| label.holds(c))
                .map(|c| c.vote.way)
                .collect();
            ways.sort_unstable();
            ways.dedup();
            for found in ways.into_iter().flat_map(|way| of(*label, way)) {
                // A node that does well again may leave a site that does not.
                let label = match (label, Label::of(found.part)) {
                    (Label::Way(_), Label::Site(site)) => self.site(site),
                    _ => Some(*label),
                };
                note(&mut blamed, label, false, &found);
            }
        }
        let others = self
            .votes
            .iter()
            .filter(|c| c.counts() && !known.iter().any(|label| label.holds(c)));
        for found in blame::blame(others.map(|c| &c.vote), now_ms) {
            let label = match Label::of(found.part) {
                Label::Site(site) => self.site(site),
                label => Some(label),
            };
            let unsure = matches!(found.part, Part::WayOrLocal(_) | Part::SiteOrMore(..));
            note(&mut blamed, label, unsure, &found);
        }
        blamed.sort_unstable_by_key(|b| b.label);
        blamed
    }

    /// What `site` is called; none for several sites, or none, without a
    /// name to give.
    fn site(&self, site: u32) -> Option<Label> {
        let mut of_site = self.votes.iter().filter(|c| c.vote.site == site);
        (site != 0).then(|| match of_site.any(|c| c.server) {
            true => Label::Dns,
            false => Label::Site(site),
        })
    }

    /// Judges the votes at `now_ms`, and what that changes in the troubles.
    fn step(&mut self, now_ms: u64) -> Vec<Change> {
        let blamed = self.blamed_at(now_ms);
        if self.ticks.len() == TICKS {
            self.ticks.pop_front();
        }
        self.ticks.push_back(blamed.clone());
        if self.ticks.iter().all(Vec::is_empty) {
            self.blamed_ms = None;
        } else {
            self.blamed_ms.get_or_insert(now_ms);
        }
        let mut most: BTreeMap<Label, usize> = BTreeMap::new();
        for b in self.ticks.iter().flatten() {
            *most.entry(b.label).or_default() += 1;
        }
        most.retain(|_, n| 2 * *n > self.ticks.len());
        let mut changes = Vec::new();
        for b in &blamed {
            // The local network explains whatever else there is.
            if !most.contains_key(&b.label)
                || self
                    .open
                    .iter()
                    .any(|o| o.label == b.label || o.label == Label::Local)
            {
                continue;
            }
            self.open.push(Open {
                label: b.label,
                unsure: b.unsure,
                known: false,
                since_ms: b.first_ms,
                last_ms: b.first_ms,
                told: false,
                states: Vec::new(),
                slow: 0,
                failed: 0,
            });
            changes.push(Change::Began);
        }
        let local = self.open.iter().any(|o| o.label == Label::Local);
        let mut open = std::mem::take(&mut self.open);
        open.iter_mut().for_each(|open| self.look_at(open));
        let (open, ended): (Vec<Open>, Vec<Open>) = open.into_iter().partition(|open| {
            most.contains_key(&open.label) && (!local || open.label == Label::Local)
        });
        self.open = open;
        // What the local network explained shows no trouble of what is behind
        // it, the moment it does well again.
        if ended.iter().any(|open| open.label == Label::Local) {
            self.put_behind(Label::Local);
        }
        for open in ended {
            let end = if self.taken_in(&open) {
                InsightEnd::Superseded
            } else if self.well_again(&open) {
                InsightEnd::Recovered
            } else {
                InsightEnd::NoSamples
            };
            changes.push(Change::Ended(open, end));
        }
        let hold = self.blamed_ms.is_some_and(|at| at + HOLD_MS <= now_ms);
        for open in &mut self.open {
            if let Some(b) = blamed.iter().find(|b| b.label == open.label)
                && hold
                && !open.told
            {
                open.told = true;
                open.unsure = b.unsure;
                open.known = b.apart;
                changes.push(Change::Told(open.clone()));
            }
        }
        changes
    }

    /// The votes `label` was seen in since `since_ms`.
    fn votes_of(&self, label: Label, since_ms: u64) -> impl Iterator<Item = &Cast> {
        let votes = self.votes.iter();
        votes.filter(move |c| label.holds(c) && c.tells() && c.vote.at_ms >= since_ms)
    }

    /// Notes what is wrong with `open` now; what was, when nothing is.
    fn look_at(&self, open: &mut Open) {
        let states = shown::states_of(self.votes_of(open.label, open.since_ms));
        if states.is_empty() {
            return;
        }
        open.states = states;
        for cast in self.votes_of(open.label, open.since_ms) {
            if cast.vote.sign.bad() {
                open.last_ms = open.last_ms.max(cast.vote.at_ms);
            }
            match cast.state() {
                Some(InsightState::Slower) => open.slow |= 1 << cast.stage,
                Some(InsightState::FailingMore) => open.failed |= 1 << (cast.stage & !FAILED),
                _ => {}
            }
        }
    }

    /// A larger part that is in trouble took `open` in.
    fn taken_in(&self, open: &Open) -> bool {
        self.open.iter().any(|larger| match larger.label {
            Label::Local => true,
            Label::Way(way) => {
                matches!(open.label, Label::Site(_) | Label::Dns)
                    && self
                        .votes_of(open.label, open.since_ms)
                        .any(|c| c.vote.way == way)
            }
            Label::Dns | Label::Site(_) => false,
        })
    }

    /// Something went well after the last bad vote of `open`.
    fn well_again(&self, open: &Open) -> bool {
        self.votes_of(open.label, open.since_ms)
            .last()
            .is_some_and(|c| !c.vote.sign.bad())
    }
}

/// Adds `found`, called `label`, to `blamed`.
fn note(blamed: &mut Vec<Blamed>, label: Option<Label>, unsure: bool, found: &Blame) {
    let Some(label) = label else {
        return;
    };
    let first_ms = found.trouble.first_ms;
    match blamed.iter_mut().find(|b| b.label == label) {
        Some(b) => {
            b.unsure &= unsure;
            b.apart |= found.apart;
            b.first_ms = b.first_ms.min(first_ms);
        }
        None => blamed.push(Blamed {
            label,
            unsure,
            apart: found.apart,
            first_ms,
        }),
    }
}

/// The most frequent stage; among equals the latest.
fn most_common(stages: impl Iterator<Item = u8>) -> TimingStage {
    let mut counts = [(0usize, 0usize); FAILURE_STAGES.len()];
    for (i, stage) in stages.enumerate() {
        counts[usize::from(stage)].0 += 1;
        counts[usize::from(stage)].1 = i;
    }
    let most = (0..counts.len()).max_by_key(|i| counts[*i]).unwrap_or(1);
    FAILURE_STAGES[most]
}

/// What a step changed in the troubles.
enum Change {
    Began,
    Told(Open),
    Ended(Open, InsightEnd),
}

impl Insight {
    /// Takes in what a connection or a question showed at `now_ms`.
    pub(crate) fn see(&self, sight: &Sight<'_>, now_ms: u64) {
        let learn = self.judge.lock().unwrap().see(sight, now_ms);
        if learn && !sight.key.network.is_empty() {
            self.learn(sight, now_ms);
        }
    }

    /// The device is on `network` now; none while it is not known.
    pub(crate) fn on_network(&self, network: Option<&str>) {
        let changed = self
            .judge
            .lock()
            .unwrap()
            .on_network(network.unwrap_or_default());
        if changed {
            // Whoever settles the problems reads what is usual there.
            self.unsettled.notify_one();
        }
    }

    /// Judges what was seen up to `now_ms` on `network`. Called once a
    /// second while anything moves or [`Insight::unsettled_judgement`].
    pub(crate) fn judge(&self, network: Option<&str>, now_ms: u64) {
        self.on_network(network);
        // Without a name nothing is known to be usual there.
        if network.is_none() {
            return;
        }
        let mut judge = self.judge.lock().unwrap();
        // Another call for the same second, as after a rest.
        if now_ms.abs_diff(judge.judged_ms) < ONE_VOTE_MS / 2 {
            return;
        }
        judge.judged_ms = now_ms;
        let changes = judge.step(now_ms);
        if changes.is_empty() {
            return;
        }
        if changes.iter().any(|c| matches!(c, Change::Began)) {
            let mut state = self.state.lock().unwrap();
            state
                .fresh
                .drop_blamed(|key| judge.blames(&key.subject, key.outbound.as_deref(), now_ms));
        }
        for change in changes {
            match change {
                Change::Began => judge.changed.began = true,
                Change::Told(open) => {
                    let finding = judge.finding(&open, None);
                    let event = Event::InsightFindingStarted(finding);
                    judge.changed.events.push(event);
                }
                Change::Ended(open, end) => judge.ended(&open, end),
            }
        }
        drop(judge);
        // Whoever settles the problems tells of it.
        self.unsettled.notify_one();
    }

    /// The node `tag` of configuration `hash`, which had stopped working,
    /// works again.
    pub(crate) fn works_again(&self, tag: &str, hash: u64) {
        if self.judge.lock().unwrap().works_again(tag, hash) {
            self.unsettled.notify_one();
        }
    }

    /// What the judgements changed since the last call.
    pub(crate) fn judged(&self) -> Judged {
        std::mem::take(&mut self.judge.lock().unwrap().changed)
    }

    /// Whether a judgement is due though nothing moves.
    pub(crate) fn unsettled_judgement(&self) -> bool {
        self.judge.lock().unwrap().busy()
    }

    /// Whether what `key` shows is part of no trouble, and to be learned.
    pub(super) fn usual_of(&self, key: &Key, now_ms: u64) -> bool {
        let judge = self.judge.lock().unwrap();
        !judge.blames(&key.subject, key.outbound.as_deref(), now_ms)
    }

    /// What is usual was not read yet since the network changed.
    pub(crate) fn usual_is_stale(&self) -> bool {
        self.judge.lock().unwrap().stale
    }

    /// Reads what is usual on the current network anew, and on `cellular`
    /// when that is another one. Reads files.
    pub(crate) fn refresh_usual(&self, cellular: Option<&str>) {
        let network = self.judge.lock().unwrap().network.clone();
        let gather = |network: &str| {
            let mut gather = usual::Gather::default();
            let tallies = self.usual_tallies(|key| *key.network == *network);
            for (key, tally) in tallies.unwrap_or_default() {
                gather.add(&key, &tally);
            }
            gather.finish()
        };
        let usual = if network.is_empty() {
            Usual::default()
        } else {
            gather(&network)
        };
        let cellular = match cellular {
            Some(cellular) if *cellular != *network => gather(cellular),
            _ => Usual::default(),
        };
        let mut judge = self.judge.lock().unwrap();
        if judge.network == network {
            (judge.usual, judge.cellular, judge.stale) = (usual, cellular, false);
        }
    }

    /// Whether `through` stopped working ([`Judge::down`]).
    pub(crate) fn down(&self, through: Through<'_>, now_ms: u64) -> Option<Down> {
        self.judge.lock().unwrap().down(through, now_ms)
    }

    /// The path changed under the connections: see [`Judge::settle`].
    pub(crate) fn settle_judgement(&self, now_ms: u64) {
        self.judge.lock().unwrap().settle(now_ms);
    }

    /// The network does not pass QUIC: that explains whatever it showed.
    pub(crate) fn forget_quic(&self) {
        self.judge.lock().unwrap().retain(|c| !c.quic);
    }

    /// What was seen so far was of a network not known yet.
    pub(crate) fn forget_judgement(&self) {
        self.judge.lock().unwrap().forget();
    }

    /// Sets how many votes are kept.
    pub(crate) fn set_votes(&self, keep: usize) {
        self.judge.lock().unwrap().keep = keep;
    }

    /// Instances of these outbounds were replaced: what the old ones showed
    /// says nothing of the new.
    pub(crate) fn replaced_outbounds<'a>(&self, tags: impl Iterator<Item = &'a str>) {
        let mut judge = self.judge.lock().unwrap();
        let tags: BTreeSet<&str> = tags.collect();
        let ways: BTreeSet<u16> = (0..judge.nodes.len() as u16)
            .map(|at| NODES + at)
            .filter(|way| judge.tag(*way).is_some_and(|tag| tags.contains(&**tag)))
            .collect();
        judge.retain(|c| !ways.contains(&c.vote.way));
    }
}

#[cfg(test)]
mod tests;
