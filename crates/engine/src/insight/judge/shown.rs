//! What the troubles going on look like from outside: as findings with
//! their evidence, and by aggregate.
use super::{
    super::{
        ANSWER, FAILURE_STAGES, Insight, Key, Subject, Transport,
        hist::Hist,
        query::{failure_counts, wire_key, wire_stage},
    },
    Cast, FAILED, Judge, Label, Open,
    blame::{Sign, unusual},
    rate,
};
use rivulet_control::types::{
    InsightCause, InsightCauseKind, InsightEnd, InsightEvidence, InsightFinding, InsightFindings,
    InsightSlowStage, InsightState,
};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

const STATES: [InsightState; 3] = [
    InsightState::Slower,
    InsightState::FailingMore,
    InsightState::Lossy,
];

fn place(state: InsightState) -> Option<usize> {
    STATES.iter().position(|s| *s == state)
}

/// `casts`, of the questions for one name to a DNS server only the last.
fn once<'a>(casts: impl Iterator<Item = &'a Cast>) -> Vec<&'a Cast> {
    let mut casts: Vec<&Cast> = casts.collect();
    let mut asked = BTreeSet::new();
    casts.reverse();
    casts.retain(|c| c.vote.asked == 0 || asked.insert((c.vote.site, c.vote.asked)));
    casts.reverse();
    casts
}

/// What is wrong with what `casts` are of: every state that is unusual by
/// itself, the most common first; that one in any case.
pub(super) fn states_of<'a>(casts: impl Iterator<Item = &'a Cast>) -> Vec<InsightState> {
    let mut counts = [0usize; STATES.len()];
    let casts = once(casts);
    let of = casts.len();
    for cast in casts {
        if let Some(i) = cast.state().and_then(place) {
            counts[i] += 1;
        }
    }
    let mut order: Vec<usize> = (0..STATES.len()).filter(|i| counts[*i] > 0).collect();
    order.sort_by_key(|i| Reverse(counts[*i]));
    order
        .into_iter()
        .enumerate()
        .filter(|(n, i)| *n == 0 || unusual(counts[*i], of))
        .map(|(_, i)| STATES[i])
        .collect()
}

/// A trouble, in one of the aggregates it shows in.
#[derive(Clone, Debug)]
pub(crate) struct Tracked {
    pub key: Key,
    pub cause: InsightCauseKind,
    /// What is wrong most.
    pub state: InsightState,
    /// What lies before the cause may be the reason too.
    pub unsure: bool,
    pub since_ms: u64,
    /// When it was last seen.
    pub last_ms: u64,
    /// A bit per stage that was slow.
    pub slow_stages: u8,
}

impl Judge {
    /// The votes `open` rests on, by the aggregate they are of: up to the
    /// last bad one, for what comes after shows how it is when it is over,
    /// and of those aggregates only that did badly.
    fn evidence(&self, open: &Open) -> BTreeMap<Key, Vec<&Cast>> {
        let mut out: BTreeMap<Key, Vec<&Cast>> = BTreeMap::new();
        let votes = self.votes_of(open.label, open.since_ms);
        for cast in votes.filter(|c| c.vote.at_ms <= open.last_ms) {
            out.entry(self.key_of(cast)).or_default().push(cast);
        }
        out.retain(|_, casts| casts.iter().any(|c| c.vote.sign.bad()));
        out
    }

    /// The aggregate `cast` is of.
    fn key_of(&self, cast: &Cast) -> Key {
        Key {
            network: self.network.clone(),
            subject: match self.names.get(cast.vote.site) {
                Some(name) if cast.server => Subject::Server(name.clone()),
                Some(name) => Subject::Domain(name.clone()),
                None => Subject::NoDomain,
            },
            outbound: Some(Arc::from(self.outbound(cast.vote.way))),
            family: cast.family,
            transport: match (cast.server, cast.quic) {
                (true, _) => Transport::Any,
                (_, true) => Transport::Udp,
                _ => Transport::Tcp,
            },
        }
    }

    fn cause(&self, open: &Open) -> InsightCause {
        let (mut outbound, mut service) = (None, None);
        let kind = match open.label {
            Label::Local => InsightCauseKind::LocalNetwork,
            Label::Dns => InsightCauseKind::Dns,
            Label::Way(way) => {
                outbound = Some(self.outbound(way).to_owned());
                InsightCauseKind::Outbound
            }
            Label::Site(site) => {
                service = self.names.get(site).map(|name| name.to_string());
                InsightCauseKind::Service
            }
        };
        let or_local = open.unsure && kind == InsightCauseKind::Outbound;
        InsightCause {
            kind,
            outbound,
            site_name: None,
            service,
            unsure: open.unsure,
            text: or_local.then(|| "word.insight_cause.outbound_or_local".to_owned()),
        }
    }

    /// What `open` is, with its evidence, but for what it may come from.
    pub(super) fn finding(&self, open: &Open, ended: Option<InsightEnd>) -> InsightFinding {
        let evidence = self.evidence(open);
        let first = evidence.values().flatten().map(|c| c.vote.at_ms).min();
        InsightFinding {
            network: self.network.to_string(),
            states: open.states.clone(),
            cause: Some(self.cause(open)),
            since_ms: open.since_ms,
            window_start_ms: first.unwrap_or(open.since_ms),
            window_end_ms: Some(open.last_ms + 1),
            ended,
            slower_stages: (0..=ANSWER)
                .filter(|s| open.slow & 1 << s != 0)
                .map(wire_stage)
                .collect(),
            failure_stages: (0..FAILURE_STAGES.len())
                .filter(|s| open.failed & 1 << s != 0)
                .map(|s| FAILURE_STAGES[s])
                .collect(),
            evidence: evidence
                .iter()
                .map(|(key, casts)| self.shown(open, key, casts))
                .collect(),
            events: Vec::new(),
        }
    }

    fn shown(&self, open: &Open, key: &Key, casts: &[&Cast]) -> InsightEvidence {
        let outbound = key.outbound.as_deref().unwrap_or_default();
        let since_ms = casts.first().map_or(0, |c| c.vote.at_ms);
        let casts = &once(casts.iter().copied());
        let mut failures = [0u64; FAILURE_STAGES.len()];
        for cast in casts {
            if cast.state() == Some(InsightState::FailingMore) {
                failures[usize::from(cast.stage & !FAILED)] += 1;
            }
        }
        let failed: u64 = failures.iter().sum();
        let slower = (0..=ANSWER).filter_map(|stage| {
            let of_stage = || casts.iter().filter(|c| usize::from(c.stage) == stage);
            if !of_stage().any(|c| c.vote.sign.bad()) {
                return None;
            }
            let mut hist = Hist::default();
            of_stage().for_each(|c| hist.add_ms(f64::from(c.ms), 1));
            let usually = self.usual.time(outbound, key, stage)?;
            // The nodes and the sites are others there, but the same ones.
            let cellular = self.cellular.time(outbound, key, stage);
            Some(InsightSlowStage {
                stage: wire_stage(stage),
                samples: hist.total(),
                median_ms: hist.quantile(0.5)?,
                reference_median_ms: usually.median,
                reference_p90_ms: usually.p90,
                cellular_median_ms: cellular
                    .filter(|_| open.label == Label::Local)
                    .map(|usually| usually.median),
            })
        });
        let lossy: Vec<f64> = casts
            .iter()
            .filter(|c| c.vote.sign == Sign::Lossy)
            .map(|c| f64::from(c.ms))
            .collect();
        let had: BTreeSet<_> = casts.iter().filter_map(|c| place(c.state()?)).collect();
        InsightEvidence {
            key: wire_key(key),
            site_name: None,
            states: had.into_iter().map(|i| STATES[i]).collect(),
            since_ms,
            flows: casts.len() as u64,
            failure_rate: rate(failed, casts.len() as u64),
            reference_failure_rate: self.usual.site(outbound, key).failing,
            failures: failure_counts(&failures),
            lossy: lossy.len() as u64,
            loss_rate: (!lossy.is_empty()).then(|| lossy.iter().sum::<f64>() / lossy.len() as f64),
            slower: slower.collect(),
        }
    }
}

impl Insight {
    /// The troubles going on, by the aggregates they show in, told or not.
    pub(crate) fn tracked(&self) -> Vec<Tracked> {
        let judge = self.judge.lock().unwrap();
        let mut out = Vec::new();
        for open in &judge.open {
            let cause = judge.cause(open);
            for (key, casts) in judge.evidence(open) {
                let slow = casts
                    .iter()
                    .filter(|c| c.state() == Some(InsightState::Slower));
                out.push(Tracked {
                    key,
                    cause: cause.kind,
                    state: open.states.first().copied().unwrap_or(InsightState::Slower),
                    unsure: cause.unsure,
                    since_ms: open.since_ms,
                    last_ms: open.last_ms,
                    slow_stages: slow.fold(0, |bits, c| bits | 1 << c.stage),
                });
            }
        }
        out
    }

    /// `insight.findings` at `now_ms`: every trouble going on, those not
    /// told yet too, but for what they may come from.
    pub fn findings(&self, network: Option<&str>, now_ms: u64) -> InsightFindings {
        let judge = self.judge.lock().unwrap();
        let here = network.is_none_or(|network| *network == *judge.network);
        let open = judge.open.iter().filter(|_| here);
        InsightFindings {
            at_ms: now_ms,
            findings: open.map(|open| judge.finding(open, None)).collect(),
        }
    }

    /// What the troubles going on say of each aggregate: its states, and a
    /// bit per stage that is slow.
    pub(in super::super) fn states(&self) -> BTreeMap<Key, (Vec<InsightState>, u8)> {
        let judge = self.judge.lock().unwrap();
        let mut out: BTreeMap<Key, (Vec<InsightState>, u8)> = BTreeMap::new();
        for open in &judge.open {
            for (key, casts) in judge.evidence(open) {
                let (states, slow) = out.entry(key).or_default();
                for cast in &casts {
                    if cast.state() == Some(InsightState::Slower) {
                        *slow |= 1 << cast.stage;
                    }
                }
                for state in states_of(casts.iter().copied()) {
                    if !states.contains(&state) {
                        states.push(state);
                    }
                }
            }
        }
        out
    }
}
