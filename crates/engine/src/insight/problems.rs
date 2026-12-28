//! The problems the user felt, running and past (`insight.problems`).
//!
//! Nothing here judges. A problem is the life of something the judgements
//! ([`super::judge`]) or the conclusions ([`crate::conclusions`]) say holds,
//! a [`Fact`]: it starts with the fact, ends with it, and what was measured
//! meanwhile is worked out from the intervals and kept, since those are gone
//! after two days. [`Insight::settle`] compares the facts of now with the
//! running problems whenever either source changed and before a query, so
//! that a missed event, a restart or an upgrade changes nothing.
//!
//! **One cause, one problem.** A fact with the same cause as a running
//! problem ([`absorbs`]) becomes one of its parts instead of a problem of
//! its own; one that was a problem already when the cause showed, and still
//! was, is taken in. A problem that ended because nothing was seen of it any
//! more goes on when its fact holds again within [`AGAIN_MS`]; one that was
//! well again in between is another one, with its own beginning and its own
//! name.
//!
//! **The file** ([`FILE`]) is lines of JSON, appended: a problem's record
//! when it starts, changes what it says, ends and is sealed with its curve
//! [`SEAL_MS`] later, the last line of a number counting; a number taken in
//! by another; and the networks the device was on. A cut last line is
//! ignored, so a crash costs at most what it was writing. It is rewritten
//! when half of it is outdated, keeping [`KEPT`] problems of the last
//! [`DAY_DAYS`] days. Only problems not sealed yet are held in memory, as
//! many as [`super::rollups::TargetLimits::problems`] says; when another
//! needs the room, one that ended is sealed early, or one that is only
//! recorded gives way to one the user is told of.
use super::{
    CONNECTED_STAGE, HOUR_MS, Insight, KEEP_MS, Key, NODE_STAGE, RESPONSE_STAGE, SLOT_MS, Stats,
    Subject,
    hist::Hist,
    hours::DAY_DAYS,
    judge::{MIN_STAGE_SAMPLES, Tracked},
    nodes::Context,
    usage::{ENOUGH, Held, Holding, app_name, clearly_slow, leg_of, measure, outbound_stage},
};
use crate::{router::Reading, sites};
use rivulet_control::types::{
    ConclusionAction, ConclusionEnd, ConclusionLevel, ConclusionObject, ConclusionObjectKind,
    FlowOriginKind, InsightAppBytes, InsightCauseKind, InsightCondition, InsightCurve, InsightLeg,
    InsightProblem, InsightProblemKind, InsightProblemMeasure, InsightProblemOutbound,
    InsightProblemPart, InsightProblemSite, InsightProblems, InsightProblemsQuery, InsightState,
    InsightSwitch, TrafficMinute,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io::{self, Write},
    path::Path,
};

pub(crate) const FILE: &str = "problems.jsonl";
/// Problems the file keeps.
const KEPT: usize = 400;
/// Changes of network it keeps.
const KEPT_NETWORKS: usize = 2000;
/// Notes that wait for [`Insight::settle`] at most.
const NOTES: usize = 128;
/// A problem whose fact holds again this soon after it ended goes on, unless
/// it was well in between.
const AGAIN_MS: u64 = 10 * 60_000;
/// Facts of one cause show this long before the cause does at most.
const TOGETHER_MS: u64 = 10 * 60_000;
/// A problem's curve goes on this long after it ended; then its record is
/// complete.
const SEAL_MS: u64 = 30 * 60_000;
/// And starts this long before it.
const LEAD_MS: u64 = 35 * 60_000;
/// Points of a kept curve at most.
const POINTS: u64 = 96;
/// A change of member this soon after a change of network is the group
/// getting used to it.
const SETTLING_MS: u64 = 60_000;
/// A problem that starts this soon after a change of network started with
/// it.
const WITH_NETWORK_MS: u64 = 2 * 60_000;
const SITES: usize = 8;
const APPS: usize = 4;
/// Sites remembered as affected, and apps counted, for a problem.
const AFFECTED: usize = 64;
/// Other nodes shown beside the one it is about.
const OTHERS: usize = 2;
/// Answers of the router a median needs.
pub(crate) const ROUTER_ENOUGH: u64 = 3;
const MINUTE_MS: u64 = 60_000;

/// Something that holds now.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Fact {
    pub kind: InsightProblemKind,
    /// The key of its sentence in the text table.
    pub text: String,
    pub object: ConclusionObject,
    /// The network it was found on.
    pub network: Option<String>,
    pub since_ms: u64,
    /// When it was last seen: now, for what simply holds.
    pub last_ms: u64,
    pub level: ConclusionLevel,
    pub action: Option<ConclusionAction>,
    pub slow_in: Option<InsightLeg>,
    /// The sites it was judged on, by key.
    pub sites: BTreeMap<String, InsightCondition>,
    /// The outbounds it was judged on.
    pub outbounds: BTreeSet<String>,
    /// Known from an earlier visit to the network: no problem of its own.
    pub remembered: bool,
}

impl Fact {
    /// Whether `other` is about the same thing on the same network.
    pub(crate) fn same(&self, other: &Fact) -> bool {
        self.network == other.network
            && Of::new(self.kind, &self.object) == Of::new(other.kind, &other.object)
    }
    /// It as a part of a problem.
    fn part(&self) -> InsightProblemPart {
        InsightProblemPart {
            kind: self.kind,
            object: self.object.clone(),
            site_name: None,
            started_ms: self.since_ms,
            ended_ms: None,
        }
    }
}

/// The key of what a problem says in the text table. What the judgements
/// `found`, mostly which state and whether only maybe there, is said as its
/// conclusion says it; a site that fails does not load.
pub(crate) fn sentence(
    kind: InsightProblemKind,
    object: ConclusionObjectKind,
    found: Option<(InsightState, bool)>,
) -> String {
    use InsightProblemKind::{Failing, Slow};
    let variant = match (kind, object, found) {
        (Failing, ConclusionObjectKind::Site, _) => "/site",
        (Slow | Failing, _, Some((state, unsure))) => {
            crate::conclusions::variant(Some(state), unsure && object == ConclusionObjectKind::Node)
        }
        _ => "",
    };
    format!("problem.{}{variant}", crate::logs::snake(kind))
}

/// A time a node or a network was slow.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Spell {
    /// The node, by its name then; none for the network itself.
    pub node: Option<String>,
    pub network: Option<String>,
    pub started_ms: u64,
    pub until_ms: u64,
}

/// What happened between two [`Insight::settle`]s.
#[derive(Clone, Debug)]
pub(crate) enum Note {
    /// A fact ended.
    Ended {
        kind: InsightProblemKind,
        object: ConclusionObject,
        end: ConclusionEnd,
        /// When it was last seen, from who saw it.
        last_ms: Option<u64>,
        /// When it was known to be over.
        at_ms: u64,
    },
    /// A group left a member that failed.
    Switched(InsightSwitch, u64),
    /// The device is on another network.
    Network(Option<String>, u64),
}

/// `a`, or `b` when that is the same trouble grown worse: slower and
/// failing are one problem of an object.
fn graver(a: InsightProblemKind, b: InsightProblemKind) -> InsightProblemKind {
    use InsightProblemKind::{DnsFailing, Failing};
    if matches!(a, Failing | DnsFailing) {
        a
    } else {
        b
    }
}

/// How bad what is said of a trouble is: slower or losing packets, failing
/// more, not working at all.
fn gravity(kind: InsightProblemKind, text: &str) -> u8 {
    use InsightProblemKind::{DnsFailing, Failing};
    match kind {
        Failing if text.ends_with("failing_more") => 1,
        Failing | DnsFailing => 2,
        _ => 0,
    }
}

/// What a problem is, whatever it says at the moment.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Of {
    /// None for how well something works.
    kind: Option<InsightProblemKind>,
    object: ConclusionObjectKind,
    name: String,
}

impl Of {
    fn new(kind: InsightProblemKind, object: &ConclusionObject) -> Of {
        use InsightProblemKind::{DnsFailing, DnsSlow, Failing, Slow};
        Of {
            kind: match kind {
                Slow | Failing => None,
                DnsSlow => Some(DnsFailing),
                kind => Some(kind),
            },
            object: object.kind,
            name: object.name.clone(),
        }
    }
}

/// A problem as the file keeps it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Record {
    problem: InsightProblem,
    /// The outbounds it was judged on.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    judged: BTreeSet<String>,
    /// Every site it affected, by key.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    affected: BTreeMap<String, InsightCondition>,
    /// Every app's bytes so far, sent and received.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    apps: BTreeMap<String, (u64, u64)>,
    /// The minutes up to here are counted.
    counted_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    curve: Option<InsightCurve>,
    /// The worst it was: what it is called once it is over. While it goes
    /// on it is called what it is now.
    worst: InsightProblemKind,
    /// The key of its sentence then. Absent only in records of earlier
    /// versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    worst_text: Option<String>,
    /// Nothing is added any more.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    sealed: bool,
}

/// A line of the file.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Line {
    Problem(Box<Record>),
    /// The problem `id` was taken in by `into`.
    Taken {
        id: u64,
        into: u64,
    },
    /// The device was on `id` from `at` on.
    Network {
        at: u64,
        id: Option<String>,
    },
    /// Problems before this were dropped for want of room.
    Dropped {
        before_ms: u64,
    },
}

/// What the file holds.
#[derive(Debug, Default)]
struct Kept {
    records: BTreeMap<u64, Record>,
    taken: BTreeMap<u64, u64>,
    networks: Vec<(u64, Option<String>)>,
    dropped_before: Option<u64>,
    lines: usize,
    next: u64,
}

impl Kept {
    fn read(dir: &Path) -> io::Result<Kept> {
        let bytes = match std::fs::read(dir.join(FILE)) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e),
        };
        let mut kept = Kept {
            next: 1,
            ..Kept::default()
        };
        // A line that cannot be read was cut by a crash, or is of a later
        // version: it says nothing.
        for line in bytes.split(|b| *b == b'\n').filter(|l| !l.is_empty()) {
            kept.lines += 1;
            if let Ok(line) = serde_json::from_slice(line) {
                kept.take(line);
            }
        }
        Ok(kept)
    }
    fn take(&mut self, line: Line) {
        match line {
            Line::Problem(mut record) => {
                record.find_sites();
                self.next = self.next.max(record.problem.id + 1);
                self.taken.remove(&record.problem.id);
                self.records.insert(record.problem.id, *record);
            }
            Line::Taken { id, into } => {
                self.next = self.next.max(id + 1);
                self.records.remove(&id);
                self.taken.insert(id, into);
            }
            Line::Network { at, id } => self.networks.push((at, id)),
            Line::Dropped { before_ms } => {
                self.dropped_before = self.dropped_before.max(Some(before_ms));
            }
        }
    }
    /// Drops what is too old or too much.
    fn prune(&mut self, now: u64) {
        let oldest = now.saturating_sub(DAY_DAYS as u64 * 24 * HOUR_MS);
        self.records
            .retain(|_, r| r.problem.ended_ms.is_none_or(|at| at >= oldest));
        while self.records.len() > KEPT {
            let Some((id, started)) = self
                .records
                .values()
                .filter(|r| r.sealed)
                .map(|r| (r.problem.id, r.problem.started_ms))
                .min_by_key(|(_, started)| *started)
            else {
                break;
            };
            self.records.remove(&id);
            self.dropped_before = self.dropped_before.max(Some(started + 1));
        }
        self.taken.retain(|_, into| self.records.contains_key(into));
        // The one it was on when the period starts stays.
        let keep = self
            .networks
            .partition_point(|(at, _)| *at < oldest)
            .saturating_sub(1)
            .max(self.networks.len().saturating_sub(KEPT_NETWORKS));
        self.networks.drain(..keep);
        self.dropped_before = self.dropped_before.filter(|at| *at >= oldest);
    }
    fn live(&self) -> usize {
        self.records.len()
            + self.taken.len()
            + self.networks.len()
            + usize::from(self.dropped_before.is_some())
    }
    fn encode(self) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        let dropped = self
            .dropped_before
            .map(|before_ms| Line::Dropped { before_ms });
        let networks = self
            .networks
            .into_iter()
            .map(|(at, id)| Line::Network { at, id });
        let records = self
            .records
            .into_values()
            .map(|r| Line::Problem(Box::new(r)));
        let taken = self
            .taken
            .into_iter()
            .map(|(id, into)| Line::Taken { id, into });
        for line in dropped
            .into_iter()
            .chain(networks)
            .chain(records)
            .chain(taken)
        {
            write_line(&mut out, &line)?;
        }
        Ok(out)
    }
}

fn write_line(out: &mut Vec<u8>, line: &Line) -> io::Result<()> {
    serde_json::to_writer(&mut *out, line)?;
    out.push(b'\n');
    Ok(())
}

/// A problem not sealed yet.
#[derive(Debug)]
struct Live {
    record: Record,
    /// When it was known to be over, if it is.
    over_ms: Option<u64>,
    /// Its own fact and its parts' hold.
    of: Of,
    /// What it says changed since its last line.
    changed: bool,
}

impl Live {
    /// Whether `fact`, which holds at `now`, is this problem going on.
    fn goes_on(&self, fact: &Fact, now: u64) -> bool {
        let p = &self.record.problem;
        let well = matches!(
            p.end,
            Some(ConclusionEnd::Recovered | ConclusionEnd::Overturned)
        );
        // Seen before the earlier time was known to be over.
        self.over_ms.is_none_or(|at| fact.since_ms <= at)
            || !well && now < p.last_ms.saturating_add(AGAIN_MS)
    }

    /// It is over, known `now`.
    fn end(&mut self, end: ConclusionEnd, last_ms: u64, now: u64) {
        self.record.end(end, last_ms);
        self.over_ms = Some(now);
        self.changed = true;
    }
}

/// The problems not sealed yet, and where the file stands.
#[derive(Debug, Default)]
pub(crate) struct Book {
    live: Vec<Live>,
    next: u64,
    /// The network the device is on, and since when; none before anything
    /// told.
    network: Option<(u64, Option<String>)>,
    /// Lines the file does not have yet.
    unsaved: Vec<u8>,
    unsaved_lines: usize,
    /// The file's lines, and those that count.
    lines: usize,
    outdated: usize,
    /// The file ends within a line: what follows starts a new one.
    cut: bool,
    /// Just read: what ended meanwhile ended at the last sample.
    resumed: bool,
}

impl Book {
    pub fn load(dir: &Path) -> io::Result<Book> {
        let kept = Kept::read(dir)?;
        let cut = {
            let bytes = std::fs::read(dir.join(FILE)).unwrap_or_default();
            bytes.last().is_some_and(|b| *b != b'\n')
        };
        let (lines, count) = (kept.lines, kept.live());
        Ok(Book {
            next: kept.next,
            network: kept.networks.last().cloned(),
            live: kept
                .records
                .into_values()
                .filter(|r| !r.sealed)
                .map(|record| Live {
                    of: Of::new(record.problem.kind, &record.problem.object),
                    over_ms: record.problem.ended_ms,
                    record,
                    changed: false,
                })
                .collect(),
            unsaved: Vec::new(),
            unsaved_lines: 0,
            lines,
            outdated: lines.saturating_sub(count),
            cut,
            resumed: true,
        })
    }

    fn line(&mut self, line: &Line, replaces: bool) {
        if write_line(&mut self.unsaved, line).is_ok() {
            self.unsaved_lines += 1;
            self.outdated += usize::from(replaces);
        }
    }

    /// Appends the lines the file misses, and rewrites it when half of it
    /// is outdated.
    fn save(&mut self, dir: &Path, now: u64) -> io::Result<()> {
        if self.unsaved.is_empty() {
            return Ok(());
        }
        rivulet_core::fs::private_dir(dir)?;
        let path = dir.join(FILE);
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        let before = file.metadata()?.len();
        let mut bytes = Vec::with_capacity(self.unsaved.len() + 1);
        if self.cut {
            bytes.push(b'\n');
        }
        bytes.extend_from_slice(&self.unsaved);
        if let Err(e) = file.write_all(&bytes) {
            // Whole or not at all, so that the lines can be tried again.
            let _ = file.set_len(before);
            return Err(e);
        }
        self.cut = false;
        self.lines += self.unsaved_lines;
        self.unsaved_lines = 0;
        self.unsaved = Vec::new();
        if self.lines >= 100 && self.outdated * 2 > self.lines
            || self.lines > 2 * KEPT + KEPT_NETWORKS
        {
            let mut kept = Kept::read(dir)?;
            kept.prune(now);
            self.lines = kept.live();
            self.outdated = 0;
            crate::state::write_atomic(&path, &kept.encode()?)?;
        }
        Ok(())
    }

    /// Notes the current network; the change, when it is another one.
    fn on_network(&mut self, id: Option<&str>, at: u64) {
        if self
            .network
            .as_ref()
            .is_some_and(|(_, had)| had.as_deref() == id)
        {
            return;
        }
        self.network = Some((at, id.map(str::to_owned)));
        self.line(
            &Line::Network {
                at,
                id: id.map(str::to_owned),
            },
            false,
        );
    }

    fn find(&self, of: &Of) -> Option<usize> {
        self.live.iter().position(|l| l.of == *of)
    }
}

/// How early in the order of causes a kind of problem comes.
fn rank(problem: &InsightProblem) -> u8 {
    use ConclusionObjectKind as O;
    use InsightProblemKind as K;
    match (problem.kind, problem.object.kind) {
        (K::CaptivePortal, _) => 0,
        (K::Slow | K::Failing, O::Network) => 1,
        (K::QuicUnreachable, O::Network) => 2,
        (K::Slow | K::Failing, O::Group) => 3,
        (K::Slow | K::Failing, O::Node) => 4,
        (K::Switched, _) => 5,
        _ => 6,
    }
}

/// Whether `other`, judged on `judged`, has the cause `root` is about.
fn absorbs(
    root: &InsightProblem,
    other: &InsightProblem,
    judged: &BTreeSet<String>,
    ctx: &Context,
) -> bool {
    use ConclusionObjectKind as O;
    use InsightProblemKind as K;
    if rank(root) >= rank(other)
        || (root.network_id != other.network_id && root.object.kind == O::Network)
    {
        return false;
    }
    let quality = matches!(
        other.kind,
        K::Slow | K::Failing | K::Switched | K::DnsSlow | K::DnsFailing
    );
    let through = |tag: &str| judged.len() == 1 && judged.contains(tag);
    let node = |tag: &str| match (&other.switch, other.kind, other.object.kind) {
        // A change of member is about the one that was left.
        (Some(switch), K::Switched, _) => switch.from == tag,
        (_, K::Slow | K::Failing, O::Node) => other.object.name == tag,
        (_, K::Slow | K::Failing, O::Site) => through(tag),
        _ => false,
    };
    match (root.kind, root.object.kind) {
        (K::CaptivePortal, _) => other.kind != K::CaptureExternal,
        (K::Slow | K::Failing, O::Network) => quality,
        (K::QuicUnreachable, O::Network) => quality && ctx.over_quic.iter().any(|tag| node(tag)),
        (K::Slow | K::Failing, O::Group) => {
            (other.kind == K::Switched && other.object.name == root.object.name)
                || ctx
                    .members
                    .get(&root.object.name)
                    .is_some_and(|members| members.iter().any(|tag| node(tag)))
        }
        (K::Slow | K::Failing, O::Node) => node(&root.object.name),
        _ => false,
    }
}

/// The facts of one cause can show this far apart: `other` started shortly
/// before `root` showed and had not ended by then, or it started while that
/// held. What goes on well after it is a problem of its own.
fn together(root: &InsightProblem, other: &InsightProblem, now: u64) -> bool {
    other.started_ms.saturating_add(TOGETHER_MS) >= root.started_ms
        && other.ended_ms.is_none_or(|at| at >= root.started_ms)
        && root
            .ended_ms
            .is_none_or(|at| other.started_ms <= at && now < at.saturating_add(AGAIN_MS))
}

fn condition(kind: InsightProblemKind) -> InsightCondition {
    match kind {
        InsightProblemKind::Slow => InsightCondition::Slow,
        InsightProblemKind::Failing => InsightCondition::Failing,
        _ => InsightCondition::Fine,
    }
}

fn worse(a: InsightCondition, b: InsightCondition) -> InsightCondition {
    use InsightCondition::{Failing, Fine, Slow};
    match (a, b) {
        (Failing, _) | (_, Failing) => Failing,
        (Slow, _) | (_, Slow) => Slow,
        _ => Fine,
    }
}

impl Record {
    /// Puts the sites of a record where their domains are now: it may have
    /// been written when another table put them together.
    fn find_sites(&mut self) {
        let p = &mut self.problem;
        p.object = site_object(p.object.clone());
        if p.site.is_some() {
            p.site = Some(sites::site(&p.object.name));
        }
        for part in &mut p.parts {
            part.object = site_object(part.object.clone());
        }
        let affected = self.affected.len();
        for (site, condition) in std::mem::take(&mut self.affected) {
            let of = self
                .affected
                .entry(sites::key_of(&site).to_owned())
                .or_default();
            *of = worse(*of, condition);
        }
        p.sites_total -= p.sites_total.min((affected - self.affected.len()) as u64);
        let mut found: Vec<InsightProblemSite> = Vec::new();
        for mut site in std::mem::take(&mut p.sites) {
            site.site = sites::site(sites::key_of(&site.site.key));
            match found.iter_mut().find(|s| s.site == site.site) {
                // The worst came first; times cannot be put together.
                Some(first) => {
                    first.flows += site.flows;
                    first.failed += site.failed;
                }
                None => found.push(site),
            }
        }
        p.sites = found;
        self.problem.sites_affected = self.sites_affected();
    }

    /// The sites that did badly, not only were in use.
    fn sites_affected(&self) -> u64 {
        let of = self.affected.values();
        of.filter(|c| **c != InsightCondition::Fine).count() as u64
    }

    fn new(id: u64, fact: &Fact, now: u64) -> Record {
        Record {
            problem: InsightProblem {
                id,
                kind: fact.kind,
                text: Some(fact.text.clone()),
                level: fact.level,
                site: (fact.object.kind == ConclusionObjectKind::Site)
                    .then(|| sites::site(&fact.object.name)),
                object: fact.object.clone(),
                network_id: fact.network.clone(),
                started_ms: fact.since_ms.min(now),
                last_ms: fact.last_ms.clamp(fact.since_ms.min(now), now),
                network_changed_ms: None,
                ended_ms: None,
                end: None,
                superseded_by: None,
                slow_in: fact.slow_in,
                measures: Vec::new(),
                outbounds: Vec::new(),
                sites: Vec::new(),
                sites_total: 0,
                sites_affected: 0,
                apps: Vec::new(),
                uploaded_bytes: 0,
                downloaded_bytes: 0,
                action: fact.action,
                switch: None,
                parts: Vec::new(),
            },
            judged: fact.outbounds.clone(),
            affected: fact.sites.clone(),
            apps: BTreeMap::new(),
            counted_ms: fact.since_ms.min(now) / MINUTE_MS * MINUTE_MS,
            curve: None,
            worst: fact.kind,
            worst_text: Some(fact.text.clone()),
            sealed: false,
        }
    }

    /// Its fact holds no more, and was last seen at `last_ms`.
    fn end(&mut self, end: ConclusionEnd, last_ms: u64) {
        self.problem.kind = self.worst;
        self.problem.text.clone_from(&self.worst_text);
        self.problem.last_ms = last_ms;
        self.problem.ended_ms = Some(last_ms);
        self.problem.end = Some(end);
    }

    fn affect(&mut self, sites: &BTreeMap<String, InsightCondition>) {
        for (site, condition) in sites {
            if let Some(had) = self.affected.get_mut(site) {
                *had = worse(*had, *condition);
            } else if self.affected.len() < AFFECTED {
                self.affected.insert(site.clone(), *condition);
            }
        }
    }

    /// Takes in what `fact`, its own, says now; whether that is news.
    fn learn(&mut self, fact: &Fact) -> bool {
        let p = &mut self.problem;
        let before = (p.kind, p.level, p.action, p.slow_in, p.ended_ms);
        p.kind = fact.kind;
        // No news of its own: what is wrong most may change by the second.
        p.text = Some(fact.text.clone());
        let worst = self.worst_text.as_deref().unwrap_or_default();
        if gravity(fact.kind, &fact.text) >= gravity(self.worst, worst) {
            self.worst = fact.kind;
            self.worst_text.clone_from(&p.text);
        }
        p.level = p.level.max(fact.level);
        p.action = fact.action.or(p.action);
        p.slow_in = p.slow_in.or(fact.slow_in);
        p.ended_ms = None;
        p.end = None;
        p.superseded_by = None;
        // No news of its own, or every settlement would write.
        p.last_ms = p.last_ms.max(fact.last_ms);
        let news = before != (p.kind, p.level, p.action, p.slow_in, p.ended_ms);
        if self.judged.len() < AFFECTED {
            self.judged.extend(fact.outbounds.iter().cloned());
        }
        self.affect(&fact.sites);
        news
    }

    /// Whether `larger`, which holds, explains it.
    fn is_of(&self, larger: &Fact) -> bool {
        use ConclusionObjectKind as O;
        use InsightProblemKind as K;
        let own = &self.problem;
        match (larger.kind, larger.object.kind) {
            (K::CaptivePortal, _) => own.kind != K::CaptivePortal,
            (K::Slow | K::Failing, O::Network) => {
                !matches!(own.kind, K::Slow | K::Failing) || own.object.kind != O::Network
            }
            (K::Slow | K::Failing, O::Node) => {
                own.object.kind == O::Site && self.judged.contains(&larger.object.name)
            }
            _ => false,
        }
    }

    /// Takes in a part; whether that is news.
    fn part(&mut self, part: InsightProblemPart) -> bool {
        let of = Of::new(part.kind, &part.object);
        let parts = &mut self.problem.parts;
        match parts.iter_mut().find(|p| Of::new(p.kind, &p.object) == of) {
            Some(had) => {
                let kind = graver(had.kind, part.kind);
                let news = had.kind != kind || had.ended_ms != part.ended_ms;
                had.kind = kind;
                had.started_ms = had.started_ms.min(part.started_ms);
                had.ended_ms = part.ended_ms;
                news
            }
            None => {
                parts.push(part);
                parts.sort_by_key(|p| p.started_ms);
                true
            }
        }
    }

    /// The stretch it was measured over, whole intervals.
    fn window(&self) -> (u64, u64) {
        let start = self.problem.started_ms;
        (start - start % SLOT_MS, self.problem.last_ms.max(start) + 1)
    }
}

/// What [`Insight::settle`] compares with.
pub(crate) struct Seen<'a> {
    /// The current network.
    pub network: Option<&'a str>,
    pub facts: Vec<Fact>,
    pub ctx: &'a Context,
    pub router: Reading,
    /// The traffic of a minute of the last hour.
    pub minute: &'a dyn Fn(u64) -> TrafficMinute,
}

/// Facts about one thing become one.
fn unified(facts: Vec<Fact>) -> Vec<(Of, Fact)> {
    let mut out: Vec<(Of, Fact)> = Vec::new();
    for fact in facts {
        let of = Of::new(fact.kind, &fact.object);
        let Some((_, had)) = out.iter_mut().find(|(o, _)| *o == of) else {
            out.push((of, fact));
            continue;
        };
        if gravity(fact.kind, &fact.text) > gravity(had.kind, &had.text) {
            had.kind = fact.kind;
            had.text = fact.text;
        }
        had.network = had.network.take().or(fact.network);
        had.since_ms = had.since_ms.min(fact.since_ms);
        had.last_ms = had.last_ms.max(fact.last_ms);
        had.level = had.level.max(fact.level);
        had.action = had.action.or(fact.action);
        had.slow_in = had.slow_in.or(fact.slow_in);
        had.remembered &= fact.remembered;
        for (site, condition) in fact.sites {
            let of = had.sites.entry(site).or_default();
            *of = worse(*of, condition);
        }
        had.outbounds.extend(fact.outbounds);
    }
    out
}

/// The facts of the troubles going on, one for each aggregate they show in.
pub(crate) fn facts_of(tracked: Vec<Tracked>) -> Vec<Fact> {
    let mut facts = Vec::new();
    for t in tracked {
        let site = match &t.key.subject {
            Subject::Domain(domain) => Some(sites::key_of(domain).to_owned()),
            _ => None,
        };
        let outbound = t.key.outbound.as_deref().map(str::to_owned);
        let network = || (ConclusionObjectKind::Network, t.key.network.to_string());
        let object = match t.cause {
            InsightCauseKind::LocalNetwork | InsightCauseKind::Dns => Some(network()),
            InsightCauseKind::Outbound => outbound
                .clone()
                .map(|outbound| (ConclusionObjectKind::Node, outbound)),
            InsightCauseKind::Service => {
                site.clone().map(|site| (ConclusionObjectKind::Site, site))
            }
        };
        let Some((kind, name)) = object else { continue };
        let object = ConclusionObject { kind, name };
        let kind = match (t.cause, t.state == InsightState::FailingMore) {
            (InsightCauseKind::Dns, true) => InsightProblemKind::DnsFailing,
            (InsightCauseKind::Dns, false) => InsightProblemKind::DnsSlow,
            (_, true) => InsightProblemKind::Failing,
            (_, false) => InsightProblemKind::Slow,
        };
        let to_node = [CONNECTED_STAGE, 2, NODE_STAGE]
            .iter()
            .any(|stage| t.slow_stages & (1 << stage) != 0);
        facts.push(Fact {
            kind,
            text: sentence(kind, object.kind, Some((t.state, t.unsure))),
            object,
            network: Some(t.key.network.to_string()),
            since_ms: t.since_ms,
            last_ms: t.last_ms,
            level: ConclusionLevel::RecordOnly,
            action: None,
            slow_in: match t.cause {
                InsightCauseKind::Outbound if to_node && !t.unsure => Some(InsightLeg::Node),
                InsightCauseKind::Service if t.slow_stages != 0 => Some(InsightLeg::Site),
                _ => None,
            },
            sites: site.into_iter().map(|s| (s, condition(kind))).collect(),
            outbounds: outbound.into_iter().collect(),
            remembered: false,
        });
    }
    facts
}

impl Insight {
    /// Keeps what happened for the next [`Insight::settle`], and wakes the
    /// one who runs it.
    pub(crate) fn note(&self, note: Option<Note>) {
        if let Some(note) = note {
            let mut notes = self.notes.lock().unwrap();
            if notes.len() < NOTES {
                notes.push(note);
            }
        }
        self.unsettled.notify_one();
    }

    /// Until something happened that [`Insight::settle`] should look at.
    pub(crate) async fn unsettled(&self) {
        self.unsettled.notified().await;
    }

    /// When the last sample came.
    fn last_sample(&self) -> u64 {
        self.state.lock().unwrap().hour.last_ms
    }

    /// Compares the facts of now with the running problems: starts, goes
    /// on, takes in and ends them, and saves what changed.
    pub(crate) fn settle(&self, seen: &Seen<'_>, now: u64) -> io::Result<()> {
        let mut book = self.book.lock().unwrap();
        let book = &mut *book;
        if self.state.lock().unwrap().detached {
            return Ok(());
        }
        let last_sample = self.last_sample();
        let notes = std::mem::take(&mut *self.notes.lock().unwrap());
        // Why, when last seen, and when known.
        let mut ended: Vec<(Of, ConclusionEnd, Option<u64>, u64)> = Vec::new();
        let mut switches = Vec::new();
        for note in notes {
            match note {
                Note::Ended {
                    kind,
                    object,
                    end,
                    last_ms,
                    at_ms,
                } => {
                    let object = site_object(object);
                    ended.push((Of::new(kind, &object), end, last_ms, at_ms));
                }
                Note::Switched(switch, at) => switches.push((switch, at)),
                Note::Network(id, at) => book.on_network(id.as_deref(), at),
            }
        }
        // Nothing told of the network the kernel started on.
        book.on_network(seen.network, now);
        let changed_at = book.network.as_ref().map(|(at, _)| *at);
        let here =
            |network: &Option<String>| network.is_none() || network.as_deref() == seen.network;
        let mut facts = unified(
            seen.facts
                .iter()
                .filter(|f| here(&f.network))
                .cloned()
                .collect(),
        );
        let bare = |fact: &Fact| Record::new(0, fact, now).problem;
        facts.sort_by_key(|(_, f)| (rank(&bare(f)), f.since_ms));

        // What holds: as a problem of its own, a part of one, or a new one.
        for (of, fact) in &facts {
            if let Some(i) = book.find(of) {
                let live = &mut book.live[i];
                if live.goes_on(fact, now) {
                    live.over_ms = None;
                    live.changed |= live.record.learn(fact);
                    continue;
                }
                // Another time: the earlier one is over.
                self.seal(&mut live.record, seen, now);
                let line = Line::Problem(Box::new(book.live.remove(i).record));
                book.line(&line, true);
            }
            let problem = bare(fact);
            let root = book.live.iter_mut().find(|l| {
                absorbs(&l.record.problem, &problem, &fact.outbounds, seen.ctx)
                    && together(&l.record.problem, &problem, now)
            });
            if let Some(root) = root {
                root.changed |= root.record.part(InsightProblemPart {
                    started_ms: problem.started_ms,
                    ..fact.part()
                });
                root.record.affect(&fact.sites);
                continue;
            }
            if fact.remembered || !self.room(book, fact.level, seen, now) {
                continue;
            }
            let mut record = Record::new(book.next, fact, now);
            book.next += 1;
            record.problem.network_changed_ms = changed_at.filter(|at| {
                let started = record.problem.started_ms;
                *at <= started && started <= at.saturating_add(WITH_NETWORK_MS)
            });
            book.live.push(Live {
                of: of.clone(),
                record,
                over_ms: None,
                changed: true,
            });
        }

        // What does not hold any more.
        let resumed = std::mem::take(&mut book.resumed);
        // Why something that started at `started` and was seen up to `last` is
        // over, and when it was last seen.
        let end_of = |of: &Of, network: &Option<String>, started: u64, last: Option<u64>| {
            let left = (!here(network)).then(|| changed_at.unwrap_or(now));
            let told = || ended.iter().rev().filter(|(o, ..)| o == of && !resumed);
            // What leaving ends is told as over, too, and what a new start
            // finds no more.
            let before = told().find(|(.., at)| left.is_none_or(|left| *at < left));
            let end = match (before, left) {
                (Some((_, end, ..)), _) => *end,
                (None, Some(_)) => ConclusionEnd::Left,
                (None, None) => ConclusionEnd::NoSamples,
            };
            let seen = told().filter_map(|(_, _, last, _)| *last).max();
            let seen = seen.or((resumed && last_sample > 0).then_some(last_sample));
            let at = seen.max(last).unwrap_or(now);
            let until = left.unwrap_or(now).min(now);
            (end, at.min(until).max(started))
        };
        for live in &mut book.live {
            let holds = |of: &Of| facts.iter().any(|(o, _)| o == of);
            let over = !holds(&live.of);
            let p = &mut live.record.problem;
            let last_ms = p.last_ms;
            for part in &mut p.parts {
                let of = Of::new(part.kind, &part.object);
                if part.ended_ms.is_none() && !holds(&of) {
                    let (_, at) = end_of(&of, &p.network_id, part.started_ms, None);
                    part.ended_ms = Some(at);
                    live.changed = true;
                }
            }
            if p.ended_ms.is_none() && over {
                let (end, at) = end_of(&live.of, &p.network_id, p.started_ms, Some(last_ms));
                live.end(end, at, now);
                if end == ConclusionEnd::Superseded {
                    // The largest cause is the first of the facts.
                    let larger = facts.iter().find(|(_, f)| live.record.is_of(f));
                    live.record.problem.superseded_by = larger.map(|(_, f)| f.part());
                }
            }
        }

        for (switch, at) in switches {
            if changed_at.is_some_and(|c| c <= at && at < c.saturating_add(SETTLING_MS)) {
                continue;
            }
            self.switched(book, switch, at, seen);
        }

        // Problems that turn out to have the cause of another.
        let mut i = 0;
        while i < book.live.len() {
            let own = &book.live[i].record;
            let root = book.live.iter().position(|l| {
                l.record.problem.id != own.problem.id
                    && absorbs(&l.record.problem, &own.problem, &own.judged, seen.ctx)
                    && together(&l.record.problem, &own.problem, now)
            });
            let Some(root) = root else {
                i += 1;
                continue;
            };
            let taken = book.live.remove(i).record;
            let into = &mut book.live[if root > i { root - 1 } else { root }];
            take_in(&mut into.record, &taken);
            into.changed = true;
            let line = Line::Taken {
                id: taken.problem.id,
                into: into.record.problem.id,
            };
            book.line(&line, true);
            i = 0;
        }

        for live in &mut book.live {
            count(&mut live.record, seen.minute, now);
        }
        let mut i = 0;
        while i < book.live.len() {
            let live = &mut book.live[i];
            let over = live
                .record
                .problem
                .ended_ms
                .is_some_and(|at| now >= at.saturating_add(SEAL_MS + SLOT_MS));
            if over {
                self.seal(&mut live.record, seen, now);
                let line = Line::Problem(Box::new(book.live.remove(i).record));
                book.line(&line, true);
                continue;
            }
            if live.changed {
                live.changed = false;
                self.fill(&mut live.record, seen, now);
                let line = Line::Problem(Box::new(live.record.clone()));
                book.line(&line, true);
            }
            i += 1;
        }
        book.save(&self.dir, now)
    }

    /// Whether there is room for another problem of `level`, after making
    /// some: the one that ended first is done with, or else the latest that
    /// is only recorded ends for the record.
    fn room(&self, book: &mut Book, level: ConclusionLevel, seen: &Seen<'_>, now: u64) -> bool {
        let limit = self.target_limits.lock().unwrap().problems();
        if book.live.len() < limit {
            return true;
        }
        let problem = |i: &usize| &book.live[*i].record.problem;
        let gives_way = (0..book.live.len())
            .filter(|i| problem(i).ended_ms.is_some())
            .min_by_key(|i| problem(i).ended_ms)
            .or_else(|| {
                (0..book.live.len())
                    .filter(|i| {
                        level > ConclusionLevel::RecordOnly
                            && problem(i).level == ConclusionLevel::RecordOnly
                    })
                    .max_by_key(|i| problem(i).started_ms)
            });
        let Some(i) = gives_way else {
            return false;
        };
        let mut record = book.live.remove(i).record;
        if record.problem.ended_ms.is_none() {
            let last_ms = record.problem.last_ms;
            // It may go on, but nobody follows it.
            record.end(ConclusionEnd::NoSamples, last_ms);
        }
        self.seal(&mut record, seen, now);
        book.line(&Line::Problem(Box::new(record)), true);
        true
    }

    /// Notes that a group left a member that failed.
    fn switched(&self, book: &mut Book, switch: InsightSwitch, at: u64, seen: &Seen<'_>) {
        let object = ConclusionObject {
            kind: ConclusionObjectKind::Group,
            name: switch.group.clone(),
        };
        let mut problem = Record::new(
            book.next,
            &Fact {
                kind: InsightProblemKind::Switched,
                text: sentence(InsightProblemKind::Switched, object.kind, None),
                object,
                network: seen.network.map(str::to_owned),
                since_ms: at,
                last_ms: at,
                level: ConclusionLevel::Handled,
                action: None,
                slow_in: None,
                sites: BTreeMap::new(),
                outbounds: BTreeSet::new(),
                remembered: false,
            },
            at,
        );
        problem.problem.switch = Some(switch.clone());
        problem.problem.ended_ms = Some(at);
        // The node it left has a problem of its own: this is what the
        // group did about it.
        if let Some(root) = book.live.iter_mut().find(|l| {
            absorbs(
                &l.record.problem,
                &problem.problem,
                &problem.judged,
                seen.ctx,
            ) && at
                <= l.record
                    .problem
                    .ended_ms
                    .unwrap_or(at)
                    .saturating_add(AGAIN_MS)
        }) {
            root.record.problem.switch = Some(switch);
            root.changed = true;
            return;
        }
        // Again before long: one story, from where it started.
        let of = Of::new(problem.problem.kind, &problem.problem.object);
        if let Some(i) = book.find(&of)
            && let live = &mut book.live[i]
            && at
                < live
                    .record
                    .problem
                    .ended_ms
                    .unwrap_or(at)
                    .saturating_add(AGAIN_MS)
        {
            if let Some(had) = &mut live.record.problem.switch {
                had.to = switch.to;
                had.reason = switch.reason;
                had.failures = switch.failures;
            }
            live.record.problem.last_ms = at;
            live.record.problem.ended_ms = Some(at);
            live.changed = true;
            return;
        }
        if self.room(book, problem.problem.level, seen, at) {
            book.next += 1;
            book.live.push(Live {
                of,
                record: problem,
                over_ms: Some(at),
                changed: true,
            });
        }
    }

    /// Works out the numbers of `r` from the intervals it ran over.
    fn fill(&self, r: &mut Record, seen: &Seen<'_>, now: u64) {
        let (since, until) = r.window();
        if since.saturating_add(KEEP_MS) <= now {
            // Part of it is gone: what was worked out before says more.
            if r.problem.ended_ms.is_some() && !r.problem.sites.is_empty() {
                return;
            }
        }
        let network = r.problem.network_id.clone();
        let on = |key: &Key| network.as_deref().is_none_or(|n| n == &*key.network);
        let mut slots: BTreeMap<u64, HashMap<Key, Stats>> = BTreeMap::new();
        if self
            .slots_in(since, until, &on, &mut |start, key, stats| {
                slots
                    .entry(start)
                    .or_default()
                    .entry(key)
                    .or_default()
                    .merge(&stats);
            })
            .is_err()
        {
            return;
        }
        let direct = |outbound: &str| seen.ctx.direct.contains(outbound);
        let object = r.problem.object.clone();
        let quality = matches!(
            r.problem.kind,
            InsightProblemKind::Slow | InsightProblemKind::Failing
        );
        let members = seen.ctx.members.get(&object.name);
        // Whether what goes through an outbound is touched by it.
        let touched = |outbound: &str| match object.kind {
            ConclusionObjectKind::Node => object.name == outbound,
            ConclusionObjectKind::Group => members.is_some_and(|m| m.iter().any(|m| m == outbound)),
            _ => true,
        };

        let usual_site = self.usual(&|key: &Key| {
            let Subject::Domain(domain) = &key.subject else {
                return None;
            };
            (on(key) && touched(key.outbound.as_deref()?)).then(|| sites::key_of(domain).to_owned())
        });
        // It is over only once the judgements have seen it fine for a while.
        // Those intervals are not what it was like: the last one that shows
        // it is the last that counts.
        if quality {
            let shows = |stats: &HashMap<Key, Stats>| {
                stats.iter().any(|(key, stats)| {
                    let (Subject::Domain(domain), Some(outbound)) = (&key.subject, &key.outbound)
                    else {
                        return false;
                    };
                    let site = sites::key_of(domain);
                    if !touched(outbound) || !r.affected.contains_key(site) {
                        return false;
                    }
                    if r.problem.kind == InsightProblemKind::Failing {
                        return stats.failed() > 0;
                    }
                    let usual = usual_site.get(site).and_then(|s| s.get(RESPONSE_STAGE));
                    stats
                        .stages
                        .get(RESPONSE_STAGE)
                        .is_some_and(|now| clearly_slow(&measure(now, 1, since, usual)))
                })
            };
            let last = slots
                .iter()
                .rev()
                .find(|(_, s)| shows(s))
                .map(|(at, _)| *at);
            if let Some(last) = last {
                slots.retain(|at, _| *at <= last);
            }
        }
        let mut by: HashMap<Key, Stats> = HashMap::new();
        for (key, stats) in slots.into_values().flatten() {
            by.entry(key).or_default().merge(&stats);
        }

        // The sites.
        #[derive(Default)]
        struct Site {
            flows: u64,
            failed: u64,
            response: Hist,
            bytes: u64,
        }
        let mut found: BTreeMap<String, Site> = BTreeMap::new();
        let mut outbounds: BTreeMap<String, (u64, u64)> = BTreeMap::new();
        for (key, stats) in &by {
            let (Subject::Domain(domain), Some(outbound)) = (&key.subject, &key.outbound) else {
                continue;
            };
            if !touched(outbound) {
                continue;
            }
            let site = sites::key_of(domain);
            if object.kind == ConclusionObjectKind::Site {
                if site != object.name {
                    continue;
                }
                let of = outbounds.entry(outbound.to_string()).or_default();
                of.0 += stats.flows;
                of.1 += stats.failed();
            }
            let of = found.entry(site.to_owned()).or_default();
            of.flows += stats.flows;
            of.failed += stats.failed();
            of.bytes = of.bytes.saturating_add(stats.up).saturating_add(stats.down);
            if let Some(hist) = stats.stages.get(RESPONSE_STAGE) {
                of.response.merge(hist, 1);
            }
        }
        if r.problem.kind == InsightProblemKind::Failing {
            // Few flows to a site are not judged; when most of them failed,
            // it was hit all the same.
            let hit = found
                .iter()
                .filter(|(_, s)| s.failed * 2 > s.flows)
                .map(|(site, _)| (site.clone(), InsightCondition::Failing))
                .collect();
            r.affect(&hit);
        }
        let mut list: Vec<(InsightProblemSite, u64)> = found
            .into_iter()
            .filter(|(site, _)| !quality || r.affected.contains_key(site))
            .map(|(site, of)| {
                let usual = usual_site.get(&site).and_then(|s| s.get(RESPONSE_STAGE));
                (
                    InsightProblemSite {
                        condition: r.affected.get(&site).copied().unwrap_or_default(),
                        site: sites::site(&site),
                        flows: of.flows,
                        failed: of.failed,
                        response: measure(&of.response, MIN_STAGE_SAMPLES, since, usual),
                    },
                    of.bytes,
                )
            })
            .collect();
        list.sort_by(|(a, x), (b, y)| {
            let worst = |s: &InsightProblemSite| match s.condition {
                InsightCondition::Failing => 0,
                InsightCondition::Slow => 1,
                InsightCondition::Fine => 2,
            };
            worst(a)
                .cmp(&worst(b))
                .then_with(|| b.failed.cmp(&a.failed))
                .then_with(|| y.cmp(x))
                .then_with(|| b.flows.cmp(&a.flows))
                .then_with(|| a.site.key.cmp(&b.site.key))
        });
        // What did well beside those it affected is not listed as one of them.
        r.problem.sites_affected = r.sites_affected();
        r.problem.sites_total = match r.problem.sites_affected {
            0 if quality => r.affected.len() as u64,
            0 => list.len() as u64,
            affected => {
                list.retain(|(s, _)| s.condition != InsightCondition::Fine);
                affected
            }
        };
        r.problem.sites = list.into_iter().take(SITES).map(|(s, _)| s).collect();
        r.problem.outbounds = outbounds
            .into_iter()
            .map(|(outbound, (flows, failed))| InsightProblemOutbound {
                outbound,
                flows,
                failed,
            })
            .collect();
        r.problem.outbounds.sort_by(|a, b| {
            b.flows
                .cmp(&a.flows)
                .then_with(|| a.outbound.cmp(&b.outbound))
        });
        if quality {
            self.compare(r, &by, seen, (since, until, now), &direct);
        }
    }

    /// The numbers side by side: the router, a direct connection, the node
    /// it is about and a few others.
    fn compare(
        &self,
        r: &mut Record,
        by: &HashMap<Key, Stats>,
        seen: &Seen<'_>,
        (since, until, now): (u64, u64, u64),
        direct: &dyn Fn(&str) -> bool,
    ) {
        let network = r.problem.network_id.clone();
        let on = |key: &Key| network.as_deref().is_none_or(|n| n == &*key.network);
        let object = r.problem.object.clone();
        let mut measures = Vec::new();
        let mut router = None;
        if network.is_some() && network.as_deref() == seen.network {
            let mut answers = Hist::default();
            for (_, ms) in seen
                .router
                .answers
                .iter()
                .filter(|(at, _)| (since..=until).contains(at))
            {
                answers.add_ms(*ms, 1);
            }
            if !answers.is_empty() {
                let usual = self.usual_router(network.as_deref().unwrap_or_default(), since, now);
                let time = measure(&answers, ROUTER_ENOUGH, since, Some(&usual));
                if time.enough {
                    router = Some(clearly_slow(&time));
                }
                measures.push(InsightProblemMeasure {
                    leg: InsightLeg::Router,
                    outbound: None,
                    slow: router == Some(true),
                    time,
                });
            }
        }
        if let Some(had) = r
            .problem
            .measures
            .iter()
            .find(|m| m.leg == InsightLeg::Router)
            && router.is_none()
        {
            // The answers of then are gone from memory.
            router = Some(had.slow);
            measures.retain(|m: &InsightProblemMeasure| m.leg != InsightLeg::Router);
            measures.push(had.clone());
        }
        if object.kind == ConclusionObjectKind::Site {
            r.problem.measures = measures;
            return;
        }
        let mut times: BTreeMap<String, Hist> = BTreeMap::new();
        for (key, stats) in by {
            let Some(outbound) = key.outbound.as_deref() else {
                continue;
            };
            if let Some(hist) = stats.stages.get(outbound_stage(direct(outbound))) {
                times.entry(outbound.to_owned()).or_default().merge(hist, 1);
            }
        }
        let usual = self.usual(&|key: &Key| {
            on(key)
                .then(|| key.outbound.as_deref().map(str::to_owned))
                .flatten()
        });
        let mut list: Vec<(bool, InsightProblemMeasure, u64)> = times
            .into_iter()
            .map(|(outbound, hist)| {
                let is_direct = direct(&outbound);
                let usual = usual
                    .get(&outbound)
                    .and_then(|s| s.get(outbound_stage(is_direct)));
                let time = measure(&hist, MIN_STAGE_SAMPLES, since, usual);
                (
                    is_direct,
                    InsightProblemMeasure {
                        leg: leg_of(is_direct),
                        slow: clearly_slow(&time),
                        outbound: Some(outbound),
                        time,
                    },
                    hist.total(),
                )
            })
            .collect();
        let is_subject = |m: &InsightProblemMeasure| {
            object.kind == ConclusionObjectKind::Node
                && m.outbound.as_deref() == Some(&*object.name)
        };
        // Direct first, the subject next, then the others by samples.
        list.sort_by(|(ad, a, an), (bd, b, bn)| {
            (!ad, !is_subject(a), std::cmp::Reverse(an), &a.outbound).cmp(&(
                !bd,
                !is_subject(b),
                std::cmp::Reverse(bn),
                &b.outbound,
            ))
        });
        let mut others = 0;
        let mut direct_slow = false;
        for (is_direct, m, _) in list {
            if is_direct {
                direct_slow |= m.slow;
            } else if !is_subject(&m) {
                others += 1;
                if others > OTHERS {
                    continue;
                }
            }
            measures.push(m);
        }
        // Everything got slower: the router says on which side of it.
        if object.kind == ConclusionObjectKind::Network
            && r.problem.kind == InsightProblemKind::Slow
        {
            r.problem.slow_in = match router {
                Some(true) => Some(InsightLeg::Router),
                Some(false) if direct_slow => Some(InsightLeg::Broadband),
                _ => None,
            };
        }
        r.problem.measures = measures;
    }

    /// The usual times to the router of `network` before `until`.
    fn usual_router(&self, network: &str, until: u64, now: u64) -> Hist {
        let Ok(span) = self.span(Some(until), Some(until), now) else {
            return Hist::default();
        };
        self.totals(&span, None, Some((network, until)), &Vec::new)
            .router
    }

    /// Completes the record of a problem that is over.
    fn seal(&self, r: &mut Record, seen: &Seen<'_>, now: u64) {
        self.fill(r, seen, now);
        r.curve = self.curve(r, seen.ctx, now);
        r.apps = r
            .problem
            .apps
            .iter()
            .map(|a| (a.key.clone(), (a.uploaded_bytes, a.downloaded_bytes)))
            .collect();
        r.sealed = true;
    }

    /// The times of what `r` is about, before, while and after it ran.
    fn curve(&self, r: &Record, ctx: &Context, now: u64) -> Option<InsightCurve> {
        let p = &r.problem;
        if p.kind != InsightProblemKind::Slow {
            return None;
        }
        let since = p.started_ms.saturating_sub(LEAD_MS);
        let until = p.ended_ms.map_or(now, |at| (at + SEAL_MS).min(now));
        let on = |key: &Key| p.network_id.as_deref().is_none_or(|n| n == &*key.network);
        // The outbound whose time shows it: the node, or the one of the
        // numbers side by side with the most samples; direct for a network.
        let outbound = match p.object.kind {
            ConclusionObjectKind::Node => Some(p.object.name.clone()),
            ConclusionObjectKind::Site => p.outbounds.first().map(|o| o.outbound.clone()),
            _ => p
                .measures
                .iter()
                .filter(|m| m.leg != InsightLeg::Router && m.time.enough)
                .max_by_key(|m| (m.slow, m.leg == InsightLeg::Site, m.time.samples))
                .and_then(|m| m.outbound.clone()),
        }?;
        let direct = ctx.direct.contains(&outbound);
        let site = (p.object.kind == ConclusionObjectKind::Site).then_some(&*p.object.name);
        let (stage, leg) = match site {
            Some(_) if !direct => (super::SITE_STAGE, InsightLeg::Site),
            _ => (outbound_stage(direct), leg_of(direct)),
        };
        let want = |key: &Key| {
            on(key)
                && key.outbound.as_deref() == Some(&*outbound)
                && site.is_none_or(
                    |s| matches!(&key.subject, Subject::Domain(d) if sites::key_of(d) == s),
                )
        };
        let slots = until.saturating_sub(since).div_ceil(SLOT_MS) + 1;
        let points = self
            .slot_points(since, until, stage, slots.div_ceil(POINTS), &want)
            .ok()?;
        if points.iter().filter(|p| p.median_ms.is_some()).count() < 3 {
            return None;
        }
        let usual = self.usual(&|key: &Key| want(key).then_some(()));
        let usual = usual
            .get(&())
            .and_then(|s| s.get(stage))
            .filter(|h| h.total() >= ENOUGH);
        Some(InsightCurve {
            leg,
            outbound: Some(outbound),
            points,
            usual_ms: usual.and_then(|h| h.quantile(0.5)),
            usual_low_ms: usual.and_then(|h| h.quantile(0.1)),
            usual_high_ms: usual.and_then(|h| h.quantile(0.9)),
        })
    }

    /// `insight.problems` at `now`, after [`Insight::settle`]; the numbers
    /// of the running ones worked out anew.
    pub(crate) fn problems(
        &self,
        query: &InsightProblemsQuery,
        seen: &Seen<'_>,
        now: u64,
    ) -> io::Result<InsightProblems> {
        let mut book = self.book.lock().unwrap();
        let since = query
            .since_ms
            .unwrap_or_else(|| now.saturating_sub(DAY_DAYS as u64 * 24 * HOUR_MS));
        let until = query.until_ms.unwrap_or(u64::MAX);
        let wanted = |p: &InsightProblem| {
            p.started_ms < until
                && p.ended_ms.is_none_or(|at| at >= since)
                && query
                    .network_id
                    .as_ref()
                    .is_none_or(|n| p.network_id.as_ref() == Some(n))
        };
        let mut kept = Kept::read(&self.dir)?;
        for live in &mut book.live {
            if live.record.problem.ended_ms.is_none() && wanted(&live.record.problem) {
                self.fill(&mut live.record, seen, now);
            }
            kept.records
                .insert(live.record.problem.id, live.record.clone());
        }
        let mut problems: Vec<InsightProblem> = kept
            .records
            .into_values()
            .map(|r| r.problem)
            .filter(wanted)
            .collect();
        problems.sort_by_key(|p| std::cmp::Reverse((p.ended_ms.is_none(), p.started_ms, p.id)));
        Ok(InsightProblems {
            at_ms: now,
            problems,
            complete_since_ms: kept.dropped_before.filter(|at| *at > since),
        })
    }

    /// The problem `id` with its curve; one taken in by another is the
    /// other.
    pub(crate) fn problem(
        &self,
        id: u64,
        seen: &Seen<'_>,
        now: u64,
    ) -> io::Result<Option<(InsightProblem, Option<InsightCurve>)>> {
        let mut book = self.book.lock().unwrap();
        let kept = Kept::read(&self.dir)?;
        let mut id = id;
        // A chain is as long as there are ranks of causes at most.
        for _ in 0..8 {
            match kept.taken.get(&id) {
                Some(into) => id = *into,
                None => break,
            }
        }
        if let Some(live) = book.live.iter_mut().find(|l| l.record.problem.id == id) {
            self.fill(&mut live.record, seen, now);
            let curve = self.curve(&live.record, seen.ctx, now);
            return Ok(Some((live.record.problem.clone(), curve)));
        }
        Ok(kept
            .records
            .get(&id)
            .map(|r| (r.problem.clone(), r.curve.clone())))
    }

    /// What the running problems say of sites and outbounds.
    pub(crate) fn holding(&self) -> Holding {
        let book = self.book.lock().unwrap();
        let mut holding = Holding::default();
        for live in &book.live {
            let p = &live.record.problem;
            let running = p.ended_ms.is_none();
            let held = |condition| Held {
                condition,
                problem: p.id,
                since_ms: p.started_ms,
                slow_in: p.slow_in,
            };
            for (site, condition) in live.record.affected.iter().filter(|_| running) {
                if *condition != InsightCondition::Fine {
                    Holding::add(&mut holding.sites, site.clone(), held(*condition));
                }
            }
            let parts = p
                .parts
                .iter()
                .filter(|part| part.ended_ms.is_none())
                .map(|part| (part.kind, &part.object));
            for (kind, object) in running
                .then_some((p.kind, &p.object))
                .into_iter()
                .chain(parts)
            {
                let of = match object.kind {
                    ConclusionObjectKind::Node => &mut holding.outbounds,
                    ConclusionObjectKind::Site => &mut holding.sites,
                    _ => continue,
                };
                if condition(kind) != InsightCondition::Fine {
                    Holding::add(of, object.name.clone(), held(condition(kind)));
                }
            }
        }
        holding
    }

    /// What was slow since `since`, and for how long each time.
    pub(super) fn slow_spells(&self, since: u64) -> Vec<Spell> {
        let book = self.book.lock().unwrap();
        let mut kept = Kept::read(&self.dir).unwrap_or_default();
        for live in &book.live {
            kept.records
                .insert(live.record.problem.id, live.record.clone());
        }
        let mut spells = Vec::new();
        for p in kept.records.values().map(|r| &r.problem) {
            // What a network's trouble took in was that network's doing.
            let parts = p
                .parts
                .iter()
                .filter(|_| p.object.kind != ConclusionObjectKind::Network)
                .map(|part| (part.kind, &part.object, part.started_ms, part.ended_ms));
            let own = (p.kind, &p.object, p.started_ms, p.ended_ms);
            for (kind, object, started_ms, ended_ms) in parts.chain([own]) {
                let until_ms = ended_ms.unwrap_or(p.last_ms).max(started_ms);
                let of = matches!(
                    object.kind,
                    ConclusionObjectKind::Network | ConclusionObjectKind::Node
                );
                if kind == InsightProblemKind::Slow && of && until_ms >= since {
                    spells.push(Spell {
                        node: (object.kind == ConclusionObjectKind::Node)
                            .then(|| object.name.clone()),
                        network: p.network_id.clone(),
                        started_ms: started_ms.max(since),
                        until_ms,
                    });
                }
            }
        }
        spells
    }

    /// The networks the device was on, from when on each.
    pub(crate) fn networks_been(&self) -> Vec<(u64, Option<String>)> {
        let _book = self.book.lock().unwrap();
        Kept::read(&self.dir)
            .map(|k| k.networks)
            .unwrap_or_default()
    }

    /// Saves the running problems with their numbers so far, for a
    /// shutdown or a handover.
    pub(super) fn close_book(&self, now: u64) -> io::Result<()> {
        let mut book = self.book.lock().unwrap();
        let lines: Vec<Line> = book
            .live
            .iter()
            .map(|l| Line::Problem(Box::new(l.record.clone())))
            .collect();
        for line in lines {
            book.line(&line, true);
        }
        book.save(&self.dir, now)
    }
}

/// A site's conclusion names the domain; a problem, its site.
pub(crate) fn site_object(mut object: ConclusionObject) -> ConclusionObject {
    if object.kind == ConclusionObjectKind::Site {
        object.name = sites::key_of(&object.name).to_owned();
    }
    object
}

/// `taken`, a problem of its own so far, becomes a part of `into`.
fn take_in(into: &mut Record, taken: &Record) {
    let p = &taken.problem;
    if p.kind == InsightProblemKind::Switched && into.problem.switch.is_none() {
        into.problem.switch = p.switch.clone();
    } else {
        if into.problem.switch.is_none() {
            into.problem.switch = p.switch.clone();
        }
        into.part(InsightProblemPart {
            kind: p.kind,
            object: p.object.clone(),
            site_name: None,
            started_ms: p.started_ms,
            ended_ms: p.ended_ms,
        });
    }
    for part in &p.parts {
        into.part(part.clone());
    }
    into.affect(&taken.affected);
    // What the judgements find says itself since when. A conclusion comes
    // after its first signs.
    let judged = Of::new(into.problem.kind, &into.problem.object)
        .kind
        .is_none();
    if !judged && p.started_ms < into.problem.started_ms {
        // The same trouble, seen from there first: its bytes are counted
        // up to where this one's start.
        into.problem.started_ms = p.started_ms;
        into.problem.network_changed_ms = p.network_changed_ms;
        into.problem.uploaded_bytes = p.uploaded_bytes;
        into.problem.downloaded_bytes = p.downloaded_bytes;
        into.apps = taken.apps.clone();
        into.counted_ms = taken.counted_ms;
    }
}

/// Counts the minutes that ended since the last time while the problem
/// ran: its bytes and the apps' that moved them.
fn count(r: &mut Record, minute: &dyn Fn(u64) -> TrafficMinute, now: u64) {
    let until = r.problem.last_ms / MINUTE_MS * MINUTE_MS;
    // A point event has its own minute, once that is over.
    let until = until.max((r.problem.started_ms / MINUTE_MS + 1) * MINUTE_MS);
    if until > now {
        return;
    }
    let mut at = r
        .counted_ms
        .max(now.saturating_sub(HOUR_MS) / MINUTE_MS * MINUTE_MS);
    while at < until {
        let minute = minute(at);
        if let Some(point) = &minute.point {
            let p = &mut r.problem;
            p.uploaded_bytes = p.uploaded_bytes.saturating_add(point.total.uploaded_bytes);
            p.downloaded_bytes = p
                .downloaded_bytes
                .saturating_add(point.total.downloaded_bytes);
        }
        for flow in &minute.flows {
            let Some(app) = &flow.app else { continue };
            if !r.apps.contains_key(app) && r.apps.len() >= AFFECTED {
                continue;
            }
            let of = r.apps.entry(app.clone()).or_default();
            of.0 = of.0.saturating_add(flow.bytes.uploaded_bytes);
            of.1 = of.1.saturating_add(flow.bytes.downloaded_bytes);
        }
        at += MINUTE_MS;
    }
    r.counted_ms = r.counted_ms.max(until);
    let mut apps: Vec<(&String, &(u64, u64))> = r.apps.iter().collect();
    apps.sort_by(|a, b| {
        (b.1.0.saturating_add(b.1.1))
            .cmp(&(a.1.0.saturating_add(a.1.1)))
            .then_with(|| a.0.cmp(b.0))
    });
    r.problem.apps = apps
        .into_iter()
        .take(APPS)
        .map(|(app, (up, down))| InsightAppBytes {
            kind: FlowOriginKind::App,
            key: app.clone(),
            name: app_name(FlowOriginKind::App, app),
            flows: 0,
            uploaded_bytes: *up,
            downloaded_bytes: *down,
        })
        .collect();
}

#[cfg(test)]
mod tests;
