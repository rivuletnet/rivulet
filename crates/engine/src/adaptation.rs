//! Evidence attached to the network epoch or to a live proxy instance.
//!
//! That IPv6, QUIC or large packets do not pass a path is concluded where
//! everything is that says what a trouble is due to ([`crate::insight`]:
//! [`Class`]); here is what follows from it, and what ends it.
//!
//! Most observations expire. The direct path's conclusion that IPv6 is
//! unreachable does not: only facts overturn it. While it holds, direct
//! connections dial IPv4 only, and some of them are shadowed by one IPv6
//! attempt of the kernel's own ([`PathState::begin_shadow`]): the first
//! direct connection after it was reached or on joining the network, then
//! after 5, 10, 20, 40 and 80 minutes of failed attempts in a row, then
//! every two hours. An attempt fails only if the path worked meanwhile. One
//! that connects, or any direct IPv6 connection that does, overturns it. With a
//! network identifier, the conclusion and the attempts' backoff are kept
//! per network ([`crate::conclusions`]) and come back when the device
//! joins it again.
//!
//! QUIC that is unreachable on a path lasts the same way on every path: while
//! it holds, QUIC to the path is refused at once so clients fall back to TCP,
//! and a refused attempt that is due is shadowed by sending the client's own
//! Initial once ([`PathState::begin_quic_shadow`]) on the same schedule. Any
//! answer to QUIC on the path overturns it. The direct path's is kept per
//! network.
//!
//! A path that loses large packets (an MTU black hole) lasts the same way:
//! two distinct destinations whose stalled TLS handshake a clamped
//! connection rescued within the window conclude it
//! ([`PathState::mtu_rescued`]); while it holds, the kernel's TCP
//! connections on the path fit a path MTU of 1280 from the start, and one
//! that is due is shadowed by an unclamped attempt
//! ([`PathState::begin_mtu_shadow`]). The direct path's also clamps the
//! connections to proxy nodes on the network and is kept per network.
//! Where connections cannot be clamped, nothing would act on it or
//! overturn it: stalls are only counted ([`PathState::mtu_stalled`]).
//!
//! The direct path is made anew for each network epoch (a new interface or
//! address, a wake). Once the new one knows its network
//! ([`PathState::bind`]), the conclusions of the earlier ones continue on it
//! when it is the same network (one start and one end per conclusion);
//! otherwise they end as left. On cellular data the scope is the carrier at
//! one access network: at another access network of the same carrier only
//! what the carrier has at its level continues, to be checked again (see
//! [`crate::conclusions::scope`]).
use crate::{
    conclusions::{Conclusions, Ipv6Facts, Ipv6Unreachable, MtuBlackhole, QuicUnreachable, Scope},
    engine::Inner,
    insight::{Attempt, Class, Destination, WINDOW},
    network::Network,
    snapshot::Instance,
};
use rivulet_control::{
    Event,
    types::{ConclusionEnd, ObservationPath, PathFact, PathObservation},
};
use rivulet_core::addr::DomainName;
use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::time::Instant;

mod captive;
#[cfg(test)]
pub(crate) use captive::HttpAnswer;
pub(crate) use captive::HttpWatch;

/// How long a node path's IPv6 observation holds.
const FAMILY_TTL: Duration = Duration::from_secs(1800);
/// How long a shadow attempt may take to connect.
pub(crate) const SHADOW_TIMEOUT: Duration = Duration::from_secs(4);
/// How long a client's QUIC Initial may go unanswered before its handshake
/// counts as failed, and how long a QUIC shadow attempt waits for an
/// answer: a server answers an Initial within a round trip, and common
/// clients resend theirs after about a second. The same as an IPv6 shadow
/// attempt's connect timeout.
pub(crate) const QUIC_REPLY_TIMEOUT: Duration = SHADOW_TIMEOUT;
/// The wait after 1 to 5 failed shadow attempts in a row: doubling from
/// the detection window, so a lasting state is settled after about 2.6
/// hours.
const SHADOW_BACKOFF: [Duration; 5] = [
    Duration::from_secs(5 * 60),
    Duration::from_secs(10 * 60),
    Duration::from_secs(20 * 60),
    Duration::from_secs(40 * 60),
    Duration::from_secs(80 * 60),
];
/// The wait after more failed shadow attempts.
const SHADOW_EVERY: Duration = Duration::from_secs(2 * 3600);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// The wait before the next shadow attempt after `failures` in a row, at
/// least one.
fn backoff(failures: u32) -> Duration {
    let i = failures.max(1) as usize - 1;
    SHADOW_BACKOFF.get(i).copied().unwrap_or(SHADOW_EVERY)
}

fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

/// An expiring observation.
#[derive(Debug)]
struct Record {
    id: u64,
    started_ms: u64,
    expires: Instant,
    expires_ms: u64,
    evidence: u64,
}

impl Record {
    fn new(now: Instant, ttl: Duration, evidence: u64) -> Self {
        let started_ms = crate::layers::now_ms();
        Self {
            id: next_id(),
            started_ms,
            expires: now + ttl,
            expires_ms: started_ms + ttl.as_millis() as u64,
            evidence,
        }
    }

    fn wire(&self, path: &ObservationPath, fact: PathFact) -> PathObservation {
        PathObservation {
            id: self.id,
            path: path.clone(),
            fact,
            evidence: self.evidence,
            started_ms: self.started_ms,
            expires_ms: Some(self.expires_ms),
            remembered: false,
            last_evidence_ms: None,
            next_shadow_ms: None,
            network_id: None,
            recheck: false,
            continued: false,
            ended: None,
        }
    }
}

/// The shadow attempts of a lasting IPv6 conclusion.
#[derive(Debug)]
struct Shadows {
    /// Restored from an earlier visit of the network.
    remembered: bool,
    /// Failed attempts in a row.
    failures: u32,
    /// When the last attempt ended (Unix milliseconds).
    last_ms: Option<u64>,
    /// The next direct connection from then on is shadowed.
    due: Instant,
    /// When the attempt under way began.
    running: Option<Instant>,
}

/// How long an IPv6 observation holds.
#[derive(Debug)]
enum Hold {
    /// A node path's, until it expires.
    Until { expires: Instant, expires_ms: u64 },
    /// The direct path's, until a fact overturns it.
    Lasting(Shadows),
}

/// That IPv6 is unreachable on a path.
#[derive(Debug)]
struct Family {
    id: u64,
    first_ms: u64,
    last_evidence_ms: u64,
    evidence: u64,
    hold: Hold,
    /// Restored for this cellular access network from the carrier's level,
    /// not confirmed here yet: kept for the access network once it is.
    recheck: bool,
}

impl Family {
    fn holds(&self, now: Instant) -> bool {
        match &self.hold {
            Hold::Until { expires, .. } => now < *expires,
            Hold::Lasting(_) => true,
        }
    }

    fn wire(&self, path: &ObservationPath, fact: PathFact) -> PathObservation {
        let (expires_ms, remembered, next_shadow_ms) = match &self.hold {
            Hold::Until { expires_ms, .. } => (Some(*expires_ms), false, None),
            Hold::Lasting(s) => {
                let wait = s.due.saturating_duration_since(Instant::now());
                (
                    None,
                    s.remembered,
                    Some(crate::layers::now_ms() + wait.as_millis() as u64),
                )
            }
        };
        PathObservation {
            id: self.id,
            path: path.clone(),
            fact,
            evidence: self.evidence,
            started_ms: self.first_ms,
            expires_ms,
            remembered,
            last_evidence_ms: Some(self.last_evidence_ms),
            next_shadow_ms,
            network_id: None,
            recheck: self.recheck,
            continued: false,
            ended: None,
        }
    }

    /// What is kept of a lasting one for its network.
    fn kept(&self, facts: Ipv6Facts, now_ms: u64) -> Option<Ipv6Unreachable> {
        let Hold::Lasting(s) = &self.hold else {
            return None;
        };
        Some(Ipv6Unreachable {
            first_evidence_ms: self.first_ms,
            last_evidence_ms: self.last_evidence_ms,
            evidence: self.evidence,
            failures: s.failures,
            last_shadow_ms: s.last_ms,
            facts,
            seen_ms: now_ms,
        })
    }

    /// What is kept of a QUIC conclusion for its network.
    fn kept_quic(&self, now_ms: u64) -> Option<QuicUnreachable> {
        let Hold::Lasting(s) = &self.hold else {
            return None;
        };
        Some(QuicUnreachable {
            first_evidence_ms: self.first_ms,
            last_evidence_ms: self.last_evidence_ms,
            evidence: self.evidence,
            failures: s.failures,
            last_shadow_ms: s.last_ms,
            seen_ms: now_ms,
        })
    }

    /// A lasting conclusion reached now: the next connection is shadowed,
    /// so that a wrong one ends with it.
    fn lasting(now: Instant) -> Self {
        let now_ms = crate::layers::now_ms();
        Self {
            id: next_id(),
            first_ms: now_ms,
            last_evidence_ms: now_ms,
            evidence: 3,
            hold: Hold::Lasting(Shadows {
                remembered: false,
                failures: 0,
                last_ms: None,
                due: now,
                running: None,
            }),
            recheck: false,
        }
    }

    /// A conclusion kept for the network, continued on joining it again:
    /// the next connection is shadowed.
    fn remembered(stored: &QuicUnreachable, now: Instant) -> Self {
        Self {
            id: next_id(),
            first_ms: stored.first_evidence_ms,
            last_evidence_ms: stored.last_evidence_ms,
            evidence: stored.evidence,
            hold: Hold::Lasting(Shadows {
                remembered: true,
                failures: stored.failures,
                last_ms: stored.last_shadow_ms,
                due: now,
                running: None,
            }),
            recheck: false,
        }
    }

    /// One more piece of evidence while it holds; whether that confirmed
    /// one restored to be checked again.
    fn confirm(&mut self) -> bool {
        self.evidence = self.evidence.saturating_add(1);
        self.last_evidence_ms = crate::layers::now_ms();
        std::mem::take(&mut self.recheck)
    }

    /// Starts a shadow attempt if one is due, returning the conclusion's
    /// identifier.
    fn begin_shadow(&mut self, now: Instant) -> Option<u64> {
        let Hold::Lasting(s) = &mut self.hold else {
            return None;
        };
        if s.running.is_some() || now < s.due {
            return None;
        }
        s.running = Some(now);
        Some(self.id)
    }

    /// The shadow attempt ended without overturning it: `failed`, or not
    /// made, which leaves it due. So does a failure while the path, which
    /// last worked at `worked`, did not work either. Whether a failure
    /// confirmed one restored to be checked again.
    fn shadow_ended(&mut self, failed: bool, worked: Option<Instant>, now: Instant) -> bool {
        let Hold::Lasting(s) = &mut self.hold else {
            return false;
        };
        let began = s.running.take();
        if failed && worked.zip(began).is_some_and(|(at, began)| at >= began) {
            s.failures = s.failures.saturating_add(1);
            s.last_ms = Some(crate::layers::now_ms());
            s.due = now + backoff(s.failures);
            return std::mem::take(&mut self.recheck);
        }
        false
    }

    /// Shadowed by the next connection from `at` on.
    fn due_at(&mut self, at: Instant) {
        if let Hold::Lasting(s) = &mut self.hold {
            s.due = at;
        }
    }
}

/// Evidence on whether QUIC passes a path.
#[derive(Debug, Default)]
struct QuicEvidence {
    /// Handshakes that went unanswered; without it, TCP to port 443 is
    /// answered.
    class: Class,
    conclusion: Option<Family>,
}

/// Evidence on whether large packets pass a path.
#[derive(Debug, Default)]
struct MtuEvidence {
    /// Handshakes that stalled and a clamped connection rescued.
    class: Class,
    conclusion: Option<Family>,
    /// Where connections cannot be clamped: the conclusive stalls counted,
    /// with when the first and the latest came (Unix milliseconds).
    stalls: Option<(u64, u64, u64)>,
}

#[derive(Debug, Default)]
struct Evidence {
    /// Connections over IPv6; without it, those over IPv4.
    ipv6: Class,
    family: Option<Family>,
    names: HashMap<DomainName, Record>,
    quic: QuicEvidence,
    mtu: MtuEvidence,
    captive: captive::CaptiveEvidence,
}

/// Where observations that start or end are announced, as
/// `observation_added` and `observation_cleared` events.
pub(crate) type Announce = Arc<dyn Fn(Event) + Send + Sync>;

/// The network a direct path is on, once it is known.
struct Binding {
    scope: Scope,
    /// What its conclusions are kept under, if anything.
    key: Option<String>,
    facts: Ipv6Facts,
    conclusions: Arc<Conclusions>,
}

/// What a path takes of an earlier epoch's conclusions.
enum Carry<'a> {
    /// All: the same network, or one not known then.
    All,
    /// Those the carrier has at its level, to be checked again: the same
    /// carrier at another access network.
    Carrier(&'a Conclusions),
    /// None: another network.
    Nothing,
}

pub(crate) struct PathState {
    path: ObservationPath,
    evidence: Mutex<Evidence>,
    announce: Option<Announce>,
    binding: OnceLock<Binding>,
    /// The direct paths of earlier network epochs, until this one knows its
    /// network: their conclusions continue here or end then.
    previous: Mutex<Vec<Arc<PathState>>>,
    /// A later path took over: this one announces and keeps nothing more.
    retired: AtomicBool,
}

impl std::fmt::Debug for PathState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PathState")
            .field("path", &self.path)
            .field("evidence", &self.evidence)
            .finish_non_exhaustive()
    }
}

/// What a change to the IPv6 conclusion asks for once the lock is
/// released.
#[derive(Default)]
#[must_use]
struct After {
    added: Option<PathObservation>,
    cleared: Option<PathObservation>,
    /// The conclusion to keep for the network: `Some(None)` removes it.
    keep: Option<Option<Ipv6Unreachable>>,
    /// The same for QUIC.
    keep_quic: Option<Option<QuicUnreachable>>,
    /// The same for the MTU black hole.
    keep_mtu: Option<Option<MtuBlackhole>>,
    /// The same for the captive portal's host.
    keep_captive: Option<Option<crate::conclusions::CaptivePortal>>,
    /// Why `cleared` ended; overturned when not said.
    why: Option<ConclusionEnd>,
}

impl PathState {
    pub(crate) fn new(path: ObservationPath, announce: Option<Announce>) -> Self {
        Self {
            path,
            evidence: Mutex::default(),
            announce,
            binding: OnceLock::new(),
            previous: Mutex::default(),
            retired: AtomicBool::new(false),
        }
    }

    /// Announces `observation`, with the network it is on when the path
    /// knows it. A retired path announces nothing.
    fn announce(
        &self,
        event: impl FnOnce(PathObservation) -> Event,
        mut observation: PathObservation,
    ) {
        if self.retired.load(Ordering::Relaxed) {
            return;
        }
        if observation.network_id.is_none() {
            observation.network_id = self.binding.get().map(|b| b.scope.network().to_owned());
        }
        if let Some(announce) = &self.announce {
            announce(event(observation));
        }
    }

    /// The scope of the direct path's conclusions, once the network is
    /// known.
    pub fn scope(&self) -> Option<Scope> {
        self.binding.get().map(|b| b.scope.clone())
    }

    /// Whether the path is on cellular data, where there are no captive
    /// portals.
    fn cellular(&self) -> bool {
        self.binding.get().is_some_and(|b| b.scope.is_cellular())
    }

    /// Whether the IPv6 conclusion lasts and the path keeps conclusions
    /// for its network: the direct path's.
    fn lasting(&self) -> bool {
        matches!(self.path, ObservationPath::Direct { .. })
    }

    /// What a lasting conclusion keeps for the network, if the path knows
    /// it. One restored to be checked again keeps nothing until it is
    /// confirmed.
    fn kept(&self, family: &Family) -> Option<Option<Ipv6Unreachable>> {
        let binding = self.binding.get()?;
        if family.recheck {
            return None;
        }
        Some(family.kept(binding.facts, crate::layers::now_ms()))
    }

    /// What a QUIC conclusion keeps for the network, if the path knows it.
    fn kept_quic(&self, conclusion: &Family) -> Option<Option<QuicUnreachable>> {
        self.binding.get()?;
        if conclusion.recheck {
            return None;
        }
        Some(conclusion.kept_quic(crate::layers::now_ms()))
    }

    fn finish(&self, after: After) {
        if self.retired.load(Ordering::Relaxed) {
            return;
        }
        if let Some(added) = after.added {
            self.announce(Event::ObservationAdded, added);
        }
        if let Some(mut cleared) = after.cleared {
            cleared.ended = Some(after.why.unwrap_or(ConclusionEnd::Overturned));
            self.announce(Event::ObservationCleared, cleared);
        }
        if let Some(binding) = self.binding.get()
            && let Some(key) = &binding.key
        {
            if let Some(keep) = after.keep {
                binding.conclusions.set_ipv6(key, keep);
            }
            if let Some(keep) = after.keep_quic {
                binding.conclusions.set_quic(key, keep);
            }
            if let Some(keep) = after.keep_mtu {
                binding.conclusions.set_mtu(key, keep);
            }
            if let Some(keep) = after.keep_captive {
                binding.conclusions.set_captive(key, keep);
            }
        }
    }

    /// Ends the IPv6 conclusion: a fact overturned it or it was cleared.
    fn overturn(&self, e: &mut Evidence) -> After {
        e.ipv6.passed();
        let Some(family) = e.family.take() else {
            return After::default();
        };
        let lasting = matches!(family.hold, Hold::Lasting(_));
        After {
            cleared: family
                .holds(Instant::now())
                .then(|| family.wire(&self.path, PathFact::Ipv6Unreachable)),
            keep: lasting.then_some(None),
            ..After::default()
        }
    }

    /// Ends the QUIC conclusion: QUIC was answered or it was cleared.
    fn overturn_quic(&self, e: &mut Evidence) -> After {
        e.quic.class.passed();
        let Some(conclusion) = e.quic.conclusion.take() else {
            return After::default();
        };
        After {
            cleared: Some(conclusion.wire(&self.path, PathFact::QuicUnreachable)),
            keep_quic: Some(None),
            ..After::default()
        }
    }

    /// The QUIC conclusion's identifier while it holds.
    pub fn quic(&self) -> Option<u64> {
        self.evidence
            .lock()
            .unwrap()
            .quic
            .conclusion
            .as_ref()
            .map(|c| c.id)
    }

    /// A client's QUIC Initial goes out on the path now.
    pub fn quic_sent(&self) -> Attempt {
        self.evidence.lock().unwrap().quic.class.attempt()
    }

    /// A client's QUIC Initial to `destination` went unanswered.
    pub fn quic_failed(&self, destination: Destination, attempt: Attempt) {
        let mut e = self.evidence.lock().unwrap();
        let after = if let Some(conclusion) = &mut e.quic.conclusion {
            // An attempt made before the conclusion.
            let confirmed = conclusion.confirm();
            After {
                added: confirmed.then(|| conclusion.wire(&self.path, PathFact::QuicUnreachable)),
                keep_quic: self.kept_quic(conclusion),
                ..After::default()
            }
        } else if e.quic.class.failed(destination, attempt) {
            e.quic.class.passed();
            let conclusion = Family::lasting(Instant::now());
            let after = After {
                added: Some(conclusion.wire(&self.path, PathFact::QuicUnreachable)),
                keep_quic: self.kept_quic(&conclusion),
                ..After::default()
            };
            e.quic.conclusion = Some(conclusion);
            after
        } else {
            After::default()
        };
        drop(e);
        self.finish(after);
    }

    /// QUIC was answered on the path: it passes.
    pub fn quic_answered(&self) {
        let mut e = self.evidence.lock().unwrap();
        let after = self.overturn_quic(&mut e);
        drop(e);
        self.finish(after);
    }

    /// TCP to port 443 was answered on the path.
    pub fn tcp_answered(&self) {
        self.evidence.lock().unwrap().quic.class.worked();
    }

    /// Starts a QUIC shadow attempt if the QUIC conclusion has one due,
    /// returning its identifier for [`PathState::end_quic_shadow`].
    pub fn begin_quic_shadow(&self) -> Option<u64> {
        let now = Instant::now();
        self.evidence
            .lock()
            .unwrap()
            .quic
            .conclusion
            .as_mut()?
            .begin_shadow(now)
    }

    /// The QUIC shadow attempt for conclusion `id` ended: it was answered,
    /// it was not, or it was not made.
    pub fn end_quic_shadow(&self, id: u64, answered: Option<bool>) {
        let now = Instant::now();
        let mut e = self.evidence.lock().unwrap();
        let worked = e.quic.class.last_worked();
        let Some(conclusion) = e.quic.conclusion.as_mut().filter(|c| c.id == id) else {
            return;
        };
        let after = match answered {
            Some(true) => self.overturn_quic(&mut e),
            Some(false) => {
                let confirmed = conclusion.shadow_ended(true, worked, now);
                After {
                    added: confirmed
                        .then(|| conclusion.wire(&self.path, PathFact::QuicUnreachable)),
                    keep_quic: self.kept_quic(conclusion),
                    ..After::default()
                }
            }
            None => {
                conclusion.shadow_ended(false, worked, now);
                After::default()
            }
        };
        drop(e);
        self.finish(after);
    }

    /// Ends the MTU conclusion: an unclamped attempt passed or it was
    /// cleared.
    fn overturn_mtu(&self, e: &mut Evidence) -> After {
        e.mtu.class.passed();
        let Some(conclusion) = e.mtu.conclusion.take() else {
            return After::default();
        };
        After {
            cleared: Some(conclusion.wire(&self.path, PathFact::MtuBlackhole)),
            keep_mtu: Some(None),
            ..After::default()
        }
    }

    /// What an MTU conclusion keeps for the network, if the path knows it.
    fn kept_mtu(&self, conclusion: &Family) -> Option<Option<MtuBlackhole>> {
        self.binding.get()?;
        Some(conclusion.kept_quic(crate::layers::now_ms()))
    }

    /// The MTU black hole conclusion's identifier while it holds.
    pub fn mtu(&self) -> Option<u64> {
        self.evidence
            .lock()
            .unwrap()
            .mtu
            .conclusion
            .as_ref()
            .map(|c| c.id)
    }

    /// A TLS handshake to `destination` stalled the way a lost large
    /// packet stalls it, and a clamped connection got through. Two
    /// distinct destinations within the window conclude that the path
    /// loses large packets.
    pub fn mtu_rescued(&self, destination: Destination) {
        let now = Instant::now();
        let mut e = self.evidence.lock().unwrap();
        let after = if let Some(conclusion) = &mut e.mtu.conclusion {
            conclusion.confirm();
            After {
                keep_mtu: self.kept_mtu(conclusion),
                ..After::default()
            }
        } else if e.mtu.class.rescued(destination) {
            e.mtu.class.passed();
            let mut conclusion = Family::lasting(now);
            conclusion.evidence = 2;
            // The same destination failed one way and passed the other:
            // there is less to check, and checking takes a connection.
            conclusion.due_at(now + backoff(0));
            let after = After {
                added: Some(conclusion.wire(&self.path, PathFact::MtuBlackhole)),
                keep_mtu: self.kept_mtu(&conclusion),
                ..After::default()
            };
            e.mtu.conclusion = Some(conclusion);
            after
        } else {
            After::default()
        };
        drop(e);
        self.finish(after);
    }

    /// Where connections cannot be clamped: a handshake stalled the way a
    /// lost large packet stalls it, and small packets passed. Only
    /// counted, a conclusion that is recorded (`conclusions.list` with
    /// `all`, the diagnostic report): nothing would act on it nor
    /// overturn it.
    pub fn mtu_stalled(&self) {
        let now_ms = crate::layers::now_ms();
        let mut e = self.evidence.lock().unwrap();
        let (count, _, last) = e.mtu.stalls.get_or_insert((0, now_ms, now_ms));
        *count = count.saturating_add(1);
        *last = now_ms;
    }

    /// The stalls counted where connections cannot be clamped: how many,
    /// the first and the latest (Unix milliseconds).
    pub fn mtu_stalls(&self) -> Option<(u64, u64, u64)> {
        self.evidence.lock().unwrap().mtu.stalls
    }

    /// A connection the path did not clamp received a segment larger than
    /// the clamp allows: large packets pass, whatever the conclusion says.
    pub fn mtu_passed(&self) {
        let mut e = self.evidence.lock().unwrap();
        if e.mtu.conclusion.is_none() {
            return;
        }
        let after = self.overturn_mtu(&mut e);
        drop(e);
        self.finish(after);
    }

    /// Starts an unclamped shadow attempt if the MTU conclusion has one
    /// due, returning its identifier for [`PathState::end_mtu_shadow`].
    pub fn begin_mtu_shadow(&self) -> Option<u64> {
        let now = Instant::now();
        self.evidence
            .lock()
            .unwrap()
            .mtu
            .conclusion
            .as_mut()?
            .begin_shadow(now)
    }

    /// The MTU shadow attempt for conclusion `id` ended: a full-size
    /// segment arrived (`Some(true)`), it stalled (`Some(false)`), or it
    /// told nothing.
    pub fn end_mtu_shadow(&self, id: u64, passed: Option<bool>) {
        let now = Instant::now();
        let mut e = self.evidence.lock().unwrap();
        let Some(conclusion) = e.mtu.conclusion.as_mut().filter(|c| c.id == id) else {
            return;
        };
        let after = match passed {
            Some(true) => self.overturn_mtu(&mut e),
            Some(false) => {
                // A stall was told from a path that is down already.
                conclusion.shadow_ended(true, Some(now), now);
                After {
                    keep_mtu: self.kept_mtu(conclusion),
                    ..After::default()
                }
            }
            None => {
                conclusion.shadow_ended(false, None, now);
                After::default()
            }
        };
        drop(e);
        self.finish(after);
    }

    pub fn family(&self) -> Option<u64> {
        let now = Instant::now();
        self.evidence
            .lock()
            .unwrap()
            .family
            .as_ref()
            .filter(|f| f.holds(now))
            .map(|f| f.id)
    }

    /// The network this direct path is on is known, with the scope of its
    /// conclusions. The conclusions of the earlier epochs' paths continue
    /// here when they were on the same scope (or did not know theirs);
    /// at another access network of the same carrier, those the carrier
    /// has at its level continue to be checked again; the rest end as
    /// left. Then those kept for the scope are restored: a conclusion in
    /// effect when the kernel stopped continues (`continued`), others
    /// start again as remembered. The first direct connection from now on
    /// is shadowed. Only the first call of a path counts.
    pub fn bind(&self, scope: Scope, facts: Ipv6Facts, conclusions: Arc<Conclusions>) {
        if !self.lasting() {
            return;
        }
        let key = scope.key();
        if self
            .binding
            .set(Binding {
                scope: scope.clone(),
                key: key.clone(),
                facts,
                conclusions: conclusions.clone(),
            })
            .is_err()
        {
            return;
        }
        let previous = std::mem::take(&mut *self.previous.lock().unwrap());
        for earlier in previous {
            earlier.retired.store(true, Ordering::Relaxed);
            match earlier.scope() {
                Some(theirs) if theirs == scope => self.take_over(&earlier, Carry::All),
                None => self.take_over(&earlier, Carry::All),
                Some(theirs) if theirs.other_access(&scope) => {
                    self.take_over(&earlier, Carry::Carrier(&conclusions))
                }
                Some(_) => self.take_over(&earlier, Carry::Nothing),
            }
        }
        let Some(key) = key else {
            // Nothing is kept without a carrier: what was reached here
            // lives as long as the path.
            conclusions.set_active(None);
            return;
        };
        let continued = conclusions.was_active(&key);
        let carrier = scope.carrier().map(str::to_owned);
        let cellular = scope.is_cellular();
        // At its access network, or else at the carrier's level, to be
        // checked again here.
        let (stored, stored_recheck) = match conclusions.ipv6(&key) {
            Some(stored) => (Some(stored), false),
            None => (
                carrier.as_deref().and_then(|c| conclusions.ipv6_carrier(c)),
                true,
            ),
        };
        let (stored_quic, quic_recheck) = match conclusions.quic(&key) {
            Some(stored) => (Some(stored), false),
            None => (
                carrier.as_deref().and_then(|c| conclusions.quic_carrier(c)),
                true,
            ),
        };
        // Where connections cannot be clamped nothing acts on it nor
        // overturns it: what an earlier version kept is dropped.
        let stored_mtu = conclusions.mtu(&key);
        let stored_mtu = if rivulet_transport::mtu::clamp_available() {
            stored_mtu
        } else {
            if stored_mtu.is_some() {
                conclusions.set_mtu(&key, None);
            }
            None
        };
        let stored_captive = if cellular {
            None
        } else {
            conclusions.captive(&key)
        };
        let now = Instant::now();
        let mut e = self.evidence.lock().unwrap();
        let after = match (&mut e.family, stored) {
            (Some(family), _) => {
                // Reached before the network was known, or continued.
                family.due_at(now);
                After {
                    keep: self.kept(family),
                    ..After::default()
                }
            }
            (None, Some(stored)) => {
                let failures = if stored.facts == facts {
                    stored.failures
                } else {
                    0
                };
                let family = Family {
                    id: next_id(),
                    first_ms: stored.first_evidence_ms,
                    last_evidence_ms: stored.last_evidence_ms,
                    evidence: stored.evidence,
                    hold: Hold::Lasting(Shadows {
                        remembered: true,
                        failures,
                        last_ms: stored.last_shadow_ms,
                        due: now,
                        running: None,
                    }),
                    recheck: stored_recheck,
                };
                let mut added = family.wire(&self.path, PathFact::Ipv6Unreachable);
                added.continued = continued && !stored_recheck;
                let after = After {
                    added: Some(added),
                    keep: self.kept(&family),
                    ..After::default()
                };
                e.family = Some(family);
                after
            }
            (None, None) => After::default(),
        };
        let after_quic = match (&mut e.quic.conclusion, stored_quic) {
            (Some(conclusion), _) => {
                conclusion.due_at(now);
                After {
                    keep_quic: self.kept_quic(conclusion),
                    ..After::default()
                }
            }
            (None, Some(stored)) => {
                let mut conclusion = Family::remembered(&stored, now);
                conclusion.recheck = quic_recheck;
                let mut added = conclusion.wire(&self.path, PathFact::QuicUnreachable);
                added.continued = continued && !quic_recheck;
                let after = After {
                    added: Some(added),
                    keep_quic: self.kept_quic(&conclusion),
                    ..After::default()
                };
                e.quic.conclusion = Some(conclusion);
                after
            }
            (None, None) => After::default(),
        };
        let after_mtu = match (&mut e.mtu.conclusion, stored_mtu) {
            (Some(conclusion), _) => {
                conclusion.due_at(now);
                After {
                    keep_mtu: self.kept_mtu(conclusion),
                    ..After::default()
                }
            }
            (None, Some(stored)) => {
                let conclusion = Family::remembered(&stored, now);
                let mut added = conclusion.wire(&self.path, PathFact::MtuBlackhole);
                added.continued = continued;
                let after = After {
                    added: Some(added),
                    keep_mtu: self.kept_mtu(&conclusion),
                    ..After::default()
                };
                e.mtu.conclusion = Some(conclusion);
                after
            }
            (None, None) => After::default(),
        };
        // No captive portals on cellular data: one reached before the
        // network was known was something else.
        let after_portal = if cellular {
            let mut after = self.overturn_captive(&mut e, false);
            after.why = Some(ConclusionEnd::Overturned);
            after
        } else {
            After::default()
        };
        drop(e);
        let after_captive = if cellular {
            After::default()
        } else {
            self.bind_captive(stored_captive)
        };
        self.finish(after);
        self.finish(after_quic);
        self.finish(after_mtu);
        self.finish(after_portal);
        self.finish(after_captive);
        conclusions.set_active(Some(&key));
    }

    /// Takes the conclusions of `earlier`, the path of an earlier epoch,
    /// as `carry` says; those not taken end as left. Ones this path
    /// reached itself in the meantime stay, the earlier's of the same
    /// kind end (the view keeps one conclusion of the two).
    fn take_over(&self, earlier: &PathState, carry: Carry<'_>) {
        let their_network = earlier.binding.get().map(|b| b.scope.network().to_owned());
        let now = Instant::now();
        let mut theirs = earlier.evidence.lock().unwrap();
        let mut ours = self.evidence.lock().unwrap();
        let mut left: Vec<PathObservation> = Vec::new();
        let mut rechecked: Vec<PathObservation> = Vec::new();
        let all = matches!(carry, Carry::All);
        let carrier = self
            .binding
            .get()
            .and_then(|b| b.scope.carrier().map(str::to_owned));
        let at_carrier = |kind: &str| match (&carry, carrier.as_deref()) {
            (Carry::Carrier(conclusions), Some(c)) => match kind {
                "ipv6" => conclusions.ipv6_carrier(c).is_some(),
                _ => conclusions.quic_carrier(c).is_some(),
            },
            _ => false,
        };
        if let Some(mut family) = theirs.family.take() {
            let wire = family.wire(&earlier.path, PathFact::Ipv6Unreachable);
            if ours.family.is_some() || !(all || at_carrier("ipv6")) {
                left.push(wire);
            } else {
                family.due_at(now);
                if !all {
                    family.recheck = true;
                    rechecked.push(family.wire(&self.path, PathFact::Ipv6Unreachable));
                }
                ours.family = Some(family);
            }
        }
        if let Some(mut conclusion) = theirs.quic.conclusion.take() {
            let wire = conclusion.wire(&earlier.path, PathFact::QuicUnreachable);
            if ours.quic.conclusion.is_some() || !(all || at_carrier("quic")) {
                left.push(wire);
            } else {
                conclusion.due_at(now);
                if !all {
                    conclusion.recheck = true;
                    rechecked.push(conclusion.wire(&self.path, PathFact::QuicUnreachable));
                }
                ours.quic.conclusion = Some(conclusion);
            }
        }
        if let Some(conclusion) = theirs.mtu.conclusion.take() {
            if ours.mtu.conclusion.is_some() || !all {
                left.push(conclusion.wire(&earlier.path, PathFact::MtuBlackhole));
            } else {
                ours.mtu.conclusion = Some(conclusion);
            }
        }
        if let Some((count, first, last)) = theirs.mtu.stalls.take()
            && all
        {
            let (c, f, l) = ours.mtu.stalls.get_or_insert((0, first, last));
            *c = c.saturating_add(count);
            *f = (*f).min(first);
            *l = (*l).max(last);
        }
        if let Some(portal) = theirs.captive.conclusion.take() {
            if ours.captive.conclusion.is_some() || !all {
                left.push(portal.wire(&earlier.path, false));
            } else {
                ours.captive.conclusion = Some(portal);
            }
        }
        for (name, record) in theirs.names.drain() {
            if record.expires <= Instant::now() {
                continue;
            }
            if !all || ours.names.contains_key(&name) {
                left.push(record.wire(
                    &earlier.path,
                    PathFact::SuspectDns {
                        name: name.as_str().to_owned(),
                    },
                ));
            } else {
                ours.names.insert(name, record);
            }
        }
        drop(ours);
        drop(theirs);
        for mut observation in left {
            observation.network_id.clone_from(&their_network);
            observation.ended = Some(ConclusionEnd::Left);
            self.announce(Event::ObservationCleared, observation);
        }
        for observation in rechecked {
            self.announce(Event::ObservationAdded, observation);
        }
    }

    /// The device went offline: the conclusions of the earlier epochs'
    /// paths end as left.
    pub(crate) fn leave_previous(&self, conclusions: &Arc<Conclusions>) {
        let previous = std::mem::take(&mut *self.previous.lock().unwrap());
        for earlier in previous {
            earlier.retired.store(true, Ordering::Relaxed);
            self.take_over(&earlier, Carry::Nothing);
        }
        conclusions.set_active(None);
    }

    /// Starts a shadow attempt if the direct path's conclusion has one due
    /// (see the module), returning the conclusion's identifier for
    /// [`PathState::end_shadow`].
    pub fn begin_shadow(&self) -> Option<u64> {
        let now = Instant::now();
        self.evidence
            .lock()
            .unwrap()
            .family
            .as_mut()?
            .begin_shadow(now)
    }

    /// The shadow attempt for conclusion `id` ended: it connected, it did
    /// not, or it was not made (no IPv6 address to try), which leaves it
    /// due for the next direct connection.
    pub fn end_shadow(&self, id: u64, connected: Option<bool>) {
        let now = Instant::now();
        let mut e = self.evidence.lock().unwrap();
        let worked = e.ipv6.last_worked();
        let Some(family) = e.family.as_mut().filter(|f| f.id == id) else {
            return;
        };
        let after = match connected {
            Some(true) => self.overturn(&mut e),
            Some(false) => {
                let confirmed = family.shadow_ended(true, worked, now);
                After {
                    added: confirmed.then(|| family.wire(&self.path, PathFact::Ipv6Unreachable)),
                    keep: self.kept(family),
                    ..After::default()
                }
            }
            None => {
                family.shadow_ended(false, worked, now);
                After::default()
            }
        };
        drop(e);
        self.finish(after);
    }

    pub fn name(&self, name: &DomainName) -> Option<u64> {
        self.evidence
            .lock()
            .unwrap()
            .names
            .get(name)
            .filter(|r| Instant::now() < r.expires)
            .map(|r| r.id)
    }

    pub fn suspect(&self, name: &DomainName) -> u64 {
        let now = Instant::now();
        let mut e = self.evidence.lock().unwrap();
        e.names.retain(|_, r| now < r.expires);
        if let Some(r) = e.names.get_mut(name) {
            r.evidence = r.evidence.saturating_add(1);
            return r.id;
        }
        if e.names.len() >= 4096
            && let Some(oldest) = e
                .names
                .iter()
                .min_by_key(|(_, r)| r.expires)
                .map(|(n, _)| n.clone())
        {
            e.names.remove(&oldest);
        }
        let record = Record::new(now, WINDOW, 1);
        let id = record.id;
        let added = record.wire(
            &self.path,
            PathFact::SuspectDns {
                name: name.as_str().to_owned(),
            },
        );
        e.names.insert(name.clone(), record);
        drop(e);
        self.announce(Event::ObservationAdded, added);
        id
    }

    /// A connection over the path starts: what it finds of the addresses
    /// it tries is evidence.
    pub fn dialing(self: &Arc<Self>) -> Arc<Dialing> {
        Arc::new(Dialing {
            attempt: self.evidence.lock().unwrap().ipv6.attempt(),
            path: self.clone(),
        })
    }

    /// The connection of `attempt` reached `ip` or failed to.
    fn address(&self, ip: IpAddr, name: Option<&DomainName>, success: bool, attempt: Attempt) {
        let now = Instant::now();
        let mut e = self.evidence.lock().unwrap();
        if ip.is_ipv6() && success {
            let after = self.overturn(&mut e);
            drop(e);
            self.finish(after);
            return;
        }
        if ip.is_ipv4() && !success {
            return;
        }
        if ip.is_ipv4() {
            e.ipv6.worked();
            return;
        }
        let destination = Destination {
            ip: Some(ip),
            name: name.cloned(),
        };
        let told_apart = e.ipv6.failed(destination, attempt);
        let after = if let Some(family) = e.family.as_mut() {
            let now_ms = crate::layers::now_ms();
            match &mut family.hold {
                // An expired node observation holds again.
                Hold::Until {
                    expires,
                    expires_ms,
                } if now >= *expires => {
                    *expires = now + FAMILY_TTL;
                    *expires_ms = now_ms + FAMILY_TTL.as_millis() as u64;
                    family.evidence = family.evidence.saturating_add(1);
                    family.last_evidence_ms = now_ms;
                    After {
                        added: Some(family.wire(&self.path, PathFact::Ipv6Unreachable)),
                        ..After::default()
                    }
                }
                Hold::Until { .. } => After::default(),
                Hold::Lasting(_) => {
                    let confirmed = family.confirm();
                    After {
                        added: confirmed
                            .then(|| family.wire(&self.path, PathFact::Ipv6Unreachable)),
                        keep: self.kept(family),
                        ..After::default()
                    }
                }
            }
        } else if told_apart {
            let mut family = Family::lasting(now);
            if !self.lasting() {
                family.hold = Hold::Until {
                    expires: now + FAMILY_TTL,
                    expires_ms: family.first_ms + FAMILY_TTL.as_millis() as u64,
                };
            }
            let after = After {
                added: Some(family.wire(&self.path, PathFact::Ipv6Unreachable)),
                keep: self.kept(&family),
                ..After::default()
            };
            e.family = Some(family);
            after
        } else {
            After::default()
        };
        drop(e);
        self.finish(after);
    }

    fn list(&self, out: &mut Vec<PathObservation>) {
        if self.retired.load(Ordering::Relaxed) {
            return;
        }
        let from = out.len();
        self.list_held(out);
        let network = self.binding.get().map(|b| b.scope.network().to_owned());
        for o in &mut out[from..] {
            o.network_id.clone_from(&network);
        }
    }

    fn list_held(&self, out: &mut Vec<PathObservation>) {
        let now = Instant::now();
        let e = self.evidence.lock().unwrap();
        if let Some(family) = &e.family
            && family.holds(now)
        {
            out.push(family.wire(&self.path, PathFact::Ipv6Unreachable));
        }
        if let Some(conclusion) = &e.quic.conclusion {
            out.push(conclusion.wire(&self.path, PathFact::QuicUnreachable));
        }
        if let Some(conclusion) = &e.mtu.conclusion {
            out.push(conclusion.wire(&self.path, PathFact::MtuBlackhole));
        }
        Self::list_captive(&e, &self.path, out);
        out.extend(
            e.names
                .iter()
                .filter(|(_, r)| now < r.expires)
                .map(|(name, r)| {
                    r.wire(
                        &self.path,
                        PathFact::SuspectDns {
                            name: name.as_str().to_owned(),
                        },
                    )
                }),
        );
    }

    fn clear(&self, id: u64) -> bool {
        let mut e = self.evidence.lock().unwrap();
        let family = e.family.as_ref().is_some_and(|f| f.id == id);
        let quic = e.quic.conclusion.as_ref().is_some_and(|c| c.id == id);
        let mtu = e.mtu.conclusion.as_ref().is_some_and(|c| c.id == id);
        let after = if family {
            e.ipv6.forget();
            self.overturn(&mut e)
        } else if quic {
            e.quic.class.forget();
            self.overturn_quic(&mut e)
        } else if mtu {
            self.overturn_mtu(&mut e)
        } else if let Some(after) = self.clear_captive(&mut e, id) {
            after
        } else {
            let name = e
                .names
                .iter()
                .find(|(_, r)| r.id == id)
                .map(|(name, _)| name.clone());
            After {
                cleared: name.and_then(|name| {
                    let r = e.names.remove(&name)?;
                    Some(r.wire(
                        &self.path,
                        PathFact::SuspectDns {
                            name: name.as_str().to_owned(),
                        },
                    ))
                }),
                ..After::default()
            }
        };
        drop(e);
        let cleared = family || quic || mtu || after.cleared.is_some();
        self.finish(After {
            why: Some(ConclusionEnd::Cleared),
            ..after
        });
        cleared
    }
}

impl Network {
    pub(crate) fn direct_path(&self) -> Arc<PathState> {
        let mut slot = self.observations.lock().unwrap();
        let network = self.egress.network_changes();
        if let Some((epoch, path)) = &*slot
            && *epoch == network
        {
            return path.clone();
        }
        let path = Arc::new(PathState::new(
            ObservationPath::Direct { network },
            self.announce_observations.get().cloned(),
        ));
        if let Some((_, earlier)) = slot.take() {
            // Its conclusions continue on this one or end once the network
            // is known; with those it took of epochs before, if it never
            // knew its own.
            let mut previous = std::mem::take(&mut *earlier.previous.lock().unwrap());
            previous.push(earlier);
            *path.previous.lock().unwrap() = previous;
        }
        *slot = Some((network, path.clone()));
        drop(slot);
        let platform = self.platform_captive.lock().unwrap().clone();
        if let Some((captive, portal)) = platform {
            path.system_captive(captive, portal);
        }
        path
    }
}

impl Instance {
    pub(crate) fn node_path(&self, announce: &Announce) -> Arc<PathState> {
        self.observations
            .get_or_init(|| {
                Arc::new(PathState::new(
                    ObservationPath::Node {
                        tag: self.component.tag.to_string(),
                        instance: self.id,
                    },
                    Some(announce.clone()),
                ))
            })
            .clone()
    }
}

impl Inner {
    /// The path a flow through `leaf` is observed on: the current
    /// network's direct path, or a proxy node's; none for endpoints,
    /// groups and `block`.
    pub(crate) fn observation_path(&self, leaf: &Instance) -> Option<Arc<PathState>> {
        if leaf.protocol == "direct" {
            Some(self.env.network.direct_path())
        } else if crate::dispatch::is_node(leaf) {
            Some(leaf.node_path(&self.announce_observations))
        } else {
            None
        }
    }

    fn paths(&self) -> Vec<Arc<PathState>> {
        let snapshot = self.snapshot.load();
        std::iter::once(self.env.network.direct_path())
            .chain(
                snapshot
                    .components
                    .values()
                    .filter_map(|i| i.observations.get().cloned()),
            )
            .collect()
    }
    pub(crate) fn observations(&self) -> Vec<PathObservation> {
        let mut out = Vec::new();
        for path in self.paths() {
            path.list(&mut out);
        }
        out.sort_by_key(|r| r.id);
        out
    }
    pub(crate) fn clear_observation(&self, id: u64) -> bool {
        self.paths().iter().any(|p| p.clear(id))
    }

    /// The MTU stalls counted on each path where connections cannot be
    /// clamped ([`PathState::mtu_stalled`]).
    pub(crate) fn mtu_stalls(&self) -> Vec<(ObservationPath, (u64, u64, u64))> {
        self.paths()
            .iter()
            .filter_map(|p| Some((p.path.clone(), p.mtu_stalls()?)))
            .collect()
    }
}

#[cfg(test)]
impl PathState {
    /// A connection to `ip` that ends as it begins.
    pub(crate) fn tried(self: &Arc<Self>, ip: &str, name: Option<&DomainName>, success: bool) {
        use rivulet_core::flow::AddressObserver;
        self.dialing().completed(ip.parse().unwrap(), name, success);
    }
}

/// A connection being made over a path, observing the addresses it tries.
#[derive(Debug)]
pub(crate) struct Dialing {
    path: Arc<PathState>,
    attempt: Attempt,
}

impl rivulet_core::flow::AddressObserver for Dialing {
    fn completed(&self, address: IpAddr, name: Option<&DomainName>, success: bool) {
        self.path.address(address, name, success, self.attempt);
    }
}

/// What a shadow attempt connects to.
#[derive(Debug)]
pub(crate) enum ShadowTarget {
    /// The connection's own IPv6 address.
    Address(std::net::SocketAddr),
    /// An IPv6 address of the connection's name, if it has one.
    Name(DomainName, u16),
}

/// Runs the shadow attempt `id` of the direct `path` through `direct`, the
/// direct outbound, and reports how it went: an IPv6 connection that
/// carries nothing and closes once it is up, given [`SHADOW_TIMEOUT`]. A
/// name is looked up for IPv6 addresses along with the real connection;
/// without one the attempt is left for the next direct connection.
pub(crate) async fn shadow(
    path: Arc<PathState>,
    id: u64,
    target: ShadowTarget,
    resolver: Arc<dyn rivulet_core::component::Resolver>,
    direct: Arc<Instance>,
    ctx: rivulet_core::flow::FlowContext,
) {
    let attempt = async {
        let address = match target {
            ShadowTarget::Address(address) => address,
            ShadowTarget::Name(name, port) => {
                let ips = resolver
                    .resolve(&name, rivulet_core::component::ResolveStrategy::Ipv6Only)
                    .await
                    .ok()?;
                std::net::SocketAddr::new(*ips.iter().find(|ip| ip.is_ipv6())?, port)
            }
        };
        let dialer = direct.dialer()?;
        let target = rivulet_core::addr::Target::Socket(address);
        let connected = tokio::time::timeout(SHADOW_TIMEOUT, dialer.connect(&ctx, &target)).await;
        Some(matches!(connected, Ok(Ok(_))))
    };
    let end = Instant::now() + SHADOW_TIMEOUT;
    let connected = attempt.await;
    settled(connected, end).await;
    path.end_shadow(id, connected);
}

/// A shadow attempt that failed at once waits until `end` like one that got
/// no answer: by then the path has shown whether it works at all.
pub(crate) async fn settled(passed: Option<bool>, end: Instant) {
    if passed == Some(false) {
        tokio::time::sleep_until(end).await;
    }
}

/// Chooses a new address representation before sending any payload.
pub(crate) fn apply_family(
    id: u64,
    direct: bool,
    target: &mut rivulet_core::addr::Target,
    name: Option<&DomainName>,
    ctx: &mut rivulet_core::flow::FlowContext,
) -> Option<rivulet_core::reason::Reason> {
    use rivulet_core::addr::Target;
    let action = match target {
        Target::Domain(..) if direct => "ipv4_only",
        Target::Socket(address) if address.is_ipv6() => match name {
            Some(name) => {
                *target = Target::Domain(name.clone(), address.port());
                if direct { "ipv4_only" } else { "send_domain" }
            }
            None if direct => "no_ipv4_target",
            None => "keep_literal",
        },
        _ => return None,
    };
    ctx.ipv4_only = direct;
    Some(rivulet_core::reason::Reason::route_family_unavailable(
        id,
        action.into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node() -> ObservationPath {
        ObservationPath::Node {
            tag: "n".into(),
            instance: 1,
        }
    }

    fn direct() -> ObservationPath {
        ObservationPath::Direct { network: 4 }
    }

    /// A path that collects what it announces.
    fn path(on: ObservationPath) -> (Arc<PathState>, Arc<Mutex<Vec<Event>>>) {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        let announce: Announce = Arc::new(move |e| sink.lock().unwrap().push(e));
        (Arc::new(PathState::new(on, Some(announce))), events)
    }

    /// IPv4 works between the failures of two IPv6 destinations.
    fn conclude(p: &Arc<PathState>) -> u64 {
        p.tried("2001:db8::1", None, false);
        p.tried("192.0.2.1", None, true);
        p.tried("2001:db8::2", None, false);
        p.family().expect("concluded")
    }

    /// The shadow attempt fails while IPv4 works.
    fn shadow_fails(p: &Arc<PathState>, id: u64) {
        p.tried("192.0.2.1", None, true);
        p.end_shadow(id, Some(false));
    }

    fn kinds(events: &Mutex<Vec<Event>>) -> Vec<&'static str> {
        events
            .lock()
            .unwrap()
            .iter()
            .map(|e| match e {
                Event::ObservationAdded(_) => "added",
                Event::ObservationCleared(_) => "cleared",
                _ => "other",
            })
            .collect()
    }

    const FACTS: Ipv6Facts = Ipv6Facts {
        route: true,
        global_address: true,
    };

    #[tokio::test(start_paused = true)]
    async fn independent_targets_and_expiring_evidence() {
        let (p, events) = path(node());
        let (a, b, v4) = ("2001:db8::1", "2001:db8::2", "192.0.2.1");
        let name = DomainName::new("one.test").unwrap();
        // One destination, by either of its addresses.
        for (ip, name) in [(b, Some(&name)), (a, Some(&name)), (a, None)] {
            p.tried(ip, name, false);
            p.tried(v4, None, true);
        }
        assert!(p.family().is_none());
        tokio::time::advance(WINDOW + Duration::from_secs(1)).await;
        p.tried(b, None, false);
        assert!(p.family().is_none());
        p.tried(v4, None, true);
        p.tried(a, None, false);
        let id = p.family().unwrap();
        // A node path's observation expires and holds again on evidence.
        tokio::time::advance(FAMILY_TTL).await;
        assert!(p.family().is_none());
        p.tried(b, None, false);
        assert_eq!(p.family(), Some(id));
        assert!(p.begin_shadow().is_none(), "node paths are not shadowed");
        tokio::time::advance(FAMILY_TTL).await;
        p.tried(b, None, true);
        p.tried(a, None, false);
        assert!(p.family().is_none());
        let id = p.suspect(&name);
        assert_eq!(p.name(&name), Some(id));
        tokio::time::advance(WINDOW).await;
        assert_eq!(p.name(&name), None);
        assert_eq!(kinds(&events), ["added", "added", "added"]);
    }

    #[tokio::test(start_paused = true)]
    async fn an_outage_is_not_ipv6_or_quic_failing() {
        use rivulet_core::flow::AddressObserver;
        let second = Duration::from_secs(1);
        let (p, _) = path(direct());
        // Everything works, then nothing does for eight seconds. What was
        // tried meanwhile fails, some of it only after IPv4 is back.
        p.tcp_answered();
        p.tried("192.0.2.1", None, true);
        let mut dials = Vec::new();
        let mut initials = Vec::new();
        for _ in 0..8 {
            tokio::time::advance(second).await;
            dials.push(p.dialing());
            initials.push(p.quic_sent());
        }
        for i in 0..8 {
            if i == 4 {
                p.tcp_answered();
                p.tried("192.0.2.1", None, true);
            }
            tokio::time::advance(second / 4).await;
            let ip = format!("2001:db8::{i}").parse().unwrap();
            dials[i].completed(ip, None, false);
            p.quic_failed(quic_to(&format!("192.0.2.{i}"), None), initials[i]);
        }
        assert!(p.family().is_none() && p.quic().is_none());
        // What fails once it works again does tell.
        p.tried("2001:db8::9", None, false);
        p.quic_failed(quic_to("192.0.2.9", None), p.quic_sent());
        assert!(p.family().is_some() && p.quic().is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn a_shadow_attempt_in_an_outage_says_nothing() {
        let (p, _) = path(direct());
        let (v6, quic) = (conclude(&p), conclude_quic(&p));
        tokio::time::advance(Duration::from_secs(1)).await;
        // Shadowed at once: a wrong conclusion ends with the next attempt.
        assert_eq!(p.begin_shadow(), Some(v6));
        assert_eq!(p.begin_quic_shadow(), Some(quic));
        tokio::time::advance(SHADOW_TIMEOUT).await;
        p.end_shadow(v6, Some(false));
        p.end_quic_shadow(quic, Some(false));
        // Nothing worked meanwhile: they are due still.
        assert_eq!(p.begin_shadow(), Some(v6));
        assert_eq!(p.begin_quic_shadow(), Some(quic));
        tokio::time::advance(SHADOW_TIMEOUT).await;
        p.end_shadow(v6, Some(true));
        p.end_quic_shadow(quic, Some(true));
        assert!(p.family().is_none() && p.quic().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn the_direct_conclusion_lasts_and_backs_off_its_shadows() {
        let (p, events) = path(direct());
        let id = conclude(&p);
        // No expiry; the next direct connection is shadowed.
        assert_eq!(p.begin_shadow(), Some(id));
        // One at a time.
        assert!(p.begin_shadow().is_none());
        shadow_fails(&p, id);
        let minutes = [5, 10, 20, 40, 80, 120, 120];
        for (i, wait) in minutes.iter().enumerate() {
            let wait = Duration::from_secs(wait * 60);
            tokio::time::advance(wait - Duration::from_secs(1)).await;
            assert!(p.begin_shadow().is_none(), "before attempt {}", i + 2);
            tokio::time::advance(Duration::from_secs(1)).await;
            assert_eq!(p.begin_shadow(), Some(id), "attempt {}", i + 2);
            shadow_fails(&p, id);
        }
        assert_eq!(p.family(), Some(id));
        // Without an IPv6 address the next direct connection tries again.
        tokio::time::advance(SHADOW_EVERY).await;
        assert_eq!(p.begin_shadow(), Some(id));
        p.end_shadow(id, None);
        assert_eq!(p.begin_shadow(), Some(id));
        // One that connects overturns it.
        p.end_shadow(id, Some(true));
        assert!(p.family().is_none());
        assert!(p.begin_shadow().is_none());
        assert_eq!(kinds(&events), ["added", "cleared"]);
        let mut out = Vec::new();
        p.list(&mut out);
        assert!(out.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn any_direct_ipv6_connection_overturns_it() {
        let (p, events) = path(direct());
        conclude(&p);
        p.tried("2001:db8::9", None, true);
        assert!(p.family().is_none());
        assert_eq!(kinds(&events), ["added", "cleared"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_network_keeps_its_conclusion_across_visits() {
        let conclusions = Arc::new(Conclusions::in_memory());
        // Concluded before the network was known: kept once it is.
        let (first, _) = path(direct());
        let id = conclude(&first);
        assert!(conclusions.ipv6("home").is_none());
        first.bind("home".into(), FACTS, conclusions.clone());
        let kept = conclusions.ipv6("home").expect("kept");
        assert_eq!((kept.evidence, kept.failures, kept.facts), (3, 0, FACTS));
        // Binding again changes nothing.
        first.bind("cafe".into(), FACTS, conclusions.clone());
        assert!(conclusions.ipv6("cafe").is_none());
        // Entering the network shadows the first direct connection.
        assert_eq!(first.begin_shadow(), Some(id));
        shadow_fails(&first, id);
        let kept = conclusions.ipv6("home").unwrap();
        assert_eq!(kept.failures, 1);
        assert!(kept.last_shadow_ms.is_some());

        // The next visit restores it, remembered, and shadows at once.
        tokio::time::advance(Duration::from_secs(3600)).await;
        let (again, events) = path(direct());
        again.bind("home".into(), FACTS, conclusions.clone());
        let restored = again.family().expect("restored");
        assert_ne!(restored, id);
        assert_eq!(kinds(&events), ["added"]);
        let mut out = Vec::new();
        again.list(&mut out);
        let [o] = &out[..] else { panic!("{out:?}") };
        assert!(o.remembered && o.expires_ms.is_none());
        assert_eq!(o.started_ms, kept.first_evidence_ms);
        assert_eq!(o.last_evidence_ms, Some(kept.last_evidence_ms));
        assert!(o.next_shadow_ms.unwrap() <= crate::layers::now_ms());
        assert_eq!(again.begin_shadow(), Some(restored));
        // The backoff goes on from the kept failures: two in a row now.
        shadow_fails(&again, restored);
        tokio::time::advance(Duration::from_secs(5 * 60)).await;
        assert!(again.begin_shadow().is_none());
        tokio::time::advance(Duration::from_secs(5 * 60)).await;
        assert_eq!(again.begin_shadow(), Some(restored));
        again.end_shadow(restored, None);
        assert_eq!(conclusions.ipv6("home").unwrap().failures, 2);

        // Changed IPv6 facts reset the backoff.
        let (changed, _) = path(direct());
        let facts = Ipv6Facts {
            route: true,
            global_address: false,
        };
        changed.bind("home".into(), facts, conclusions.clone());
        let id = changed.family().unwrap();
        assert_eq!(changed.begin_shadow(), Some(id));
        shadow_fails(&changed, id);
        let kept = conclusions.ipv6("home").unwrap();
        assert_eq!((kept.failures, kept.facts), (1, facts));

        // Clearing forgets it for the network.
        assert!(changed.clear(id));
        assert!(changed.family().is_none());
        assert!(conclusions.ipv6("home").is_none());
        let (later, _) = path(direct());
        later.bind("home".into(), FACTS, conclusions.clone());
        assert!(later.family().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn an_overturned_conclusion_is_forgotten_for_the_network() {
        let conclusions = Arc::new(Conclusions::in_memory());
        let (p, _) = path(direct());
        p.bind("home".into(), FACTS, conclusions.clone());
        let id = conclude(&p);
        assert!(conclusions.ipv6("home").is_some());
        assert_eq!(p.begin_shadow(), Some(id));
        p.end_shadow(id, Some(true));
        assert!(conclusions.ipv6("home").is_none());
    }

    fn quic_to(ip: &str, name: Option<&str>) -> Destination {
        Destination {
            ip: Some(ip.parse().unwrap()),
            name: name.map(|n| DomainName::new(n).unwrap()),
        }
    }

    /// An Initial to `destination` goes unanswered.
    fn quic_fails(p: &PathState, destination: Destination) {
        p.quic_failed(destination, p.quic_sent());
    }

    /// TCP to 443 works between two destinations' QUIC going unanswered.
    fn conclude_quic(p: &PathState) -> u64 {
        quic_fails(p, quic_to("192.0.2.1", None));
        p.tcp_answered();
        quic_fails(p, quic_to("192.0.2.2", None));
        p.quic().expect("concluded")
    }

    /// The shadow attempt goes unanswered while TCP works.
    fn quic_shadow_fails(p: &PathState, id: u64) {
        p.tcp_answered();
        p.end_quic_shadow(id, Some(false));
    }

    #[tokio::test(start_paused = true)]
    async fn quic_needs_two_destinations_and_tcp_between_them() {
        let (p, events) = path(direct());
        // One destination, however often and by whichever address, is
        // that destination's own trouble.
        for (ip, name) in [
            ("192.0.2.1", Some("one.test")),
            ("192.0.2.1", None),
            ("192.0.2.9", Some("one.test")),
        ] {
            quic_fails(&p, quic_to(ip, name));
            p.tcp_answered();
        }
        assert!(p.quic().is_none());
        // Without TCP that works in between, it is not QUIC in particular.
        let second = Duration::from_secs(1);
        let (q, _) = path(direct());
        q.tcp_answered();
        tokio::time::advance(second).await;
        quic_fails(&q, quic_to("192.0.2.1", None));
        quic_fails(&q, quic_to("192.0.2.2", None));
        q.tcp_answered();
        assert!(q.quic().is_none());
        // Evidence older than the window is gone.
        tokio::time::advance(WINDOW + second).await;
        quic_fails(&q, quic_to("192.0.2.3", None));
        assert!(q.quic().is_none());
        // Any answer to QUIC on the path starts over.
        q.quic_answered();
        q.tcp_answered();
        quic_fails(&q, quic_to("192.0.2.4", None));
        assert!(q.quic().is_none());
        q.tcp_answered();
        quic_fails(&q, quic_to("192.0.2.5", None));
        let id = q.quic().expect("concluded");
        let mut out = Vec::new();
        q.list(&mut out);
        let [o] = &out[..] else { panic!("{out:?}") };
        assert_eq!(
            (o.id, &o.fact, o.evidence),
            (id, &PathFact::QuicUnreachable, 3)
        );
        assert!(o.expires_ms.is_none() && !o.remembered);
        // The next attempt is shadowed. The wall clock goes on between the
        // conclusion and the list.
        assert!((o.started_ms..=crate::layers::now_ms()).contains(&o.next_shadow_ms.unwrap()));
        // A late failure is more evidence, not a new observation.
        quic_fails(&q, quic_to("192.0.2.7", None));
        out.clear();
        q.list(&mut out);
        assert_eq!(out[0].evidence, 4);
        assert!(kinds(&events).is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn quic_is_observed_per_path_beside_ipv6() {
        let (direct_path, _) = path(direct());
        let (node_path, node_events) = path(node());
        let (other, _) = path(ObservationPath::Node {
            tag: "m".into(),
            instance: 2,
        });
        let quic = conclude_quic(&node_path);
        assert!(direct_path.quic().is_none() && other.quic().is_none());
        // IPv6 and QUIC hold side by side, and clear one by one.
        let v6 = conclude(&node_path);
        let mut out = Vec::new();
        node_path.list(&mut out);
        assert_eq!(out.len(), 2);
        assert!(node_path.clear(quic));
        assert_eq!(node_path.family(), Some(v6));
        assert!(node_path.quic().is_none());
        assert!(!node_path.clear(quic));
        assert_eq!(kinds(&node_events), ["added", "added", "cleared"]);
        // Clearing starts over.
        quic_fails(&node_path, quic_to("192.0.2.7", None));
        quic_fails(&node_path, quic_to("192.0.2.8", None));
        assert!(node_path.quic().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn quic_lasts_on_a_node_and_backs_off_its_shadows() {
        let (p, events) = path(node());
        let id = conclude_quic(&p);
        // A node's QUIC observation does not expire: refused QUIC gives
        // no new evidence, so only shadows can overturn it.
        tokio::time::advance(FAMILY_TTL * 4).await;
        assert_eq!(p.quic(), Some(id));
        assert_eq!(p.begin_quic_shadow(), Some(id));
        assert!(p.begin_quic_shadow().is_none(), "one at a time");
        quic_shadow_fails(&p, id);
        for minutes in [5, 10, 20, 40, 80, 120, 120] {
            let wait = Duration::from_secs(minutes * 60);
            tokio::time::advance(wait - Duration::from_secs(1)).await;
            assert!(p.begin_quic_shadow().is_none(), "before {minutes} minutes");
            tokio::time::advance(Duration::from_secs(1)).await;
            assert_eq!(p.begin_quic_shadow(), Some(id), "after {minutes} minutes");
            quic_shadow_fails(&p, id);
        }
        // An attempt not made leaves it due.
        tokio::time::advance(SHADOW_EVERY).await;
        assert_eq!(p.begin_quic_shadow(), Some(id));
        p.end_quic_shadow(id, None);
        assert_eq!(p.begin_quic_shadow(), Some(id));
        // The IPv6 shadow is separate.
        assert!(p.begin_shadow().is_none());
        p.end_quic_shadow(id, Some(true));
        assert!(p.quic().is_none() && p.begin_quic_shadow().is_none());
        assert_eq!(kinds(&events), ["added", "cleared"]);
    }

    #[tokio::test(start_paused = true)]
    async fn quic_answered_overturns_it() {
        let (p, events) = path(direct());
        let id = conclude_quic(&p);
        // A shadow of an older conclusion changes nothing.
        p.end_quic_shadow(id + 1000, Some(true));
        assert_eq!(p.quic(), Some(id));
        p.quic_answered();
        assert!(p.quic().is_none());
        assert_eq!(kinds(&events), ["added", "cleared"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_network_keeps_its_quic_conclusion() {
        let conclusions = Arc::new(Conclusions::in_memory());
        let (first, _) = path(direct());
        first.bind("home".into(), FACTS, conclusions.clone());
        let id = conclude_quic(&first);
        let kept = conclusions.quic("home").expect("kept");
        assert_eq!((kept.evidence, kept.failures), (3, 0));
        assert!(conclusions.ipv6("home").is_none());
        tokio::time::advance(WINDOW).await;
        assert_eq!(first.begin_quic_shadow(), Some(id));
        quic_shadow_fails(&first, id);
        assert_eq!(conclusions.quic("home").unwrap().failures, 1);

        // Rejoining restores it, remembered, and shadows at once; the
        // backoff goes on from the kept failures.
        let (again, events) = path(direct());
        again.bind("home".into(), FACTS, conclusions.clone());
        let restored = again.quic().expect("restored");
        assert_eq!(kinds(&events), ["added"]);
        let mut out = Vec::new();
        again.list(&mut out);
        assert!(out[0].remembered && out[0].fact == PathFact::QuicUnreachable);
        assert_eq!(again.begin_quic_shadow(), Some(restored));
        quic_shadow_fails(&again, restored);
        tokio::time::advance(Duration::from_secs(10 * 60 - 1)).await;
        assert!(again.begin_quic_shadow().is_none());
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(again.begin_quic_shadow(), Some(restored));
        // Overturned, it is forgotten for the network.
        again.end_quic_shadow(restored, Some(true));
        assert!(conclusions.quic("home").is_none());

        // Concluded before the network was known: kept once it is, and the
        // next QUIC attempt is shadowed.
        let (early, _) = path(direct());
        let id = conclude_quic(&early);
        early.bind("cafe".into(), FACTS, conclusions.clone());
        assert!(conclusions.quic("cafe").is_some());
        assert_eq!(early.begin_quic_shadow(), Some(id));
        // Clearing forgets it.
        assert!(early.clear(id));
        assert!(conclusions.quic("cafe").is_none());
        // A node keeps nothing for any network.
        let (n, _) = path(node());
        n.bind("home".into(), FACTS, conclusions.clone());
        conclude_quic(&n);
        assert!(conclusions.quic("home").is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn without_a_network_nothing_is_kept() {
        let conclusions = Arc::new(Conclusions::in_memory());
        let (p, _) = path(direct());
        let id = conclude(&p);
        tokio::time::advance(Duration::from_secs(300)).await;
        assert_eq!(p.begin_shadow(), Some(id));
        p.end_shadow(id, Some(false));
        // Another path of the same network epoch knows nothing of it.
        let (other, _) = path(direct());
        other.bind("home".into(), FACTS, conclusions.clone());
        assert!(other.family().is_none());
        assert!(conclusions.ipv6("home").is_none());
    }
    fn mtu_to(ip: &str, name: Option<&str>) -> Destination {
        Destination {
            ip: Some(ip.parse().unwrap()),
            name: name.map(|n| DomainName::new(n).unwrap()),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn mtu_needs_two_destinations_within_the_window() {
        let (p, events) = path(direct());
        // The same destination, by address or by name, counts once.
        p.mtu_rescued(mtu_to("192.0.2.1", Some("a.test")));
        p.mtu_rescued(mtu_to("192.0.2.1", None));
        p.mtu_rescued(mtu_to("192.0.2.9", Some("a.test")));
        assert!(p.mtu().is_none());
        // A second one after the window starts over.
        tokio::time::advance(WINDOW + Duration::from_secs(1)).await;
        p.mtu_rescued(mtu_to("192.0.2.2", None));
        assert!(p.mtu().is_none());
        p.mtu_rescued(mtu_to("192.0.2.3", None));
        let id = p.mtu().expect("concluded");
        let mut out = Vec::new();
        p.list(&mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].fact, PathFact::MtuBlackhole);
        assert_eq!(out[0].evidence, 2);
        assert!(out[0].expires_ms.is_none() && out[0].next_shadow_ms.is_some());
        // More evidence adds up; the other facts are separate.
        p.mtu_rescued(mtu_to("192.0.2.4", None));
        assert!(p.quic().is_none() && p.family().is_none());
        let mut out = Vec::new();
        p.list(&mut out);
        assert_eq!(out[0].evidence, 3);
        assert!(p.clear(id));
        assert!(p.mtu().is_none());
        assert_eq!(kinds(&events), ["added", "cleared"]);
    }

    #[tokio::test(start_paused = true)]
    async fn every_rescue_on_a_node_counts() {
        // Every connection to a node goes to its server: rescues have no
        // destination to tell apart.
        let (p, events) = path(node());
        p.mtu_rescued(Destination::default());
        assert!(p.mtu().is_none());
        p.mtu_rescued(Destination::default());
        assert!(p.mtu().is_some());
        assert_eq!(kinds(&events), ["added"]);
    }

    #[tokio::test(start_paused = true)]
    async fn mtu_shadows_back_off_and_overturn() {
        let (p, events) = path(node());
        p.mtu_rescued(Destination::default());
        p.mtu_rescued(Destination::default());
        let id = p.mtu().unwrap();
        assert!(p.begin_mtu_shadow().is_none(), "first after the window");
        tokio::time::advance(WINDOW).await;
        assert_eq!(p.begin_mtu_shadow(), Some(id));
        assert!(p.begin_mtu_shadow().is_none(), "one at a time");
        p.end_mtu_shadow(id, Some(false));
        tokio::time::advance(Duration::from_secs(5 * 60 - 1)).await;
        assert!(p.begin_mtu_shadow().is_none());
        tokio::time::advance(Duration::from_secs(1)).await;
        // An attempt that tells nothing leaves it due.
        assert_eq!(p.begin_mtu_shadow(), Some(id));
        p.end_mtu_shadow(id, None);
        assert_eq!(p.begin_mtu_shadow(), Some(id));
        // The QUIC and IPv6 shadows are separate.
        assert!(p.begin_quic_shadow().is_none() && p.begin_shadow().is_none());
        // A shadow of an older conclusion changes nothing.
        p.end_mtu_shadow(id + 1000, Some(true));
        assert_eq!(p.mtu(), Some(id));
        p.end_mtu_shadow(id, Some(true));
        assert!(p.mtu().is_none() && p.begin_mtu_shadow().is_none());
        assert_eq!(kinds(&events), ["added", "cleared"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_network_keeps_its_mtu_conclusion() {
        let conclusions = Arc::new(Conclusions::in_memory());
        let (first, _) = path(direct());
        first.bind("home".into(), FACTS, conclusions.clone());
        first.mtu_rescued(mtu_to("192.0.2.1", None));
        first.mtu_rescued(mtu_to("192.0.2.2", None));
        let id = first.mtu().unwrap();
        let kept = conclusions.mtu("home").expect("kept");
        assert_eq!((kept.evidence, kept.failures), (2, 0));
        assert!(conclusions.quic("home").is_none());
        tokio::time::advance(WINDOW).await;
        assert_eq!(first.begin_mtu_shadow(), Some(id));
        first.end_mtu_shadow(id, Some(false));
        assert_eq!(conclusions.mtu("home").unwrap().failures, 1);

        // Rejoining restores it, remembered, and shadows the next
        // connection at once; where connections cannot be clamped,
        // nothing would act on it nor overturn it: it is dropped.
        let (again, events) = path(direct());
        again.bind("home".into(), FACTS, conclusions.clone());
        if !rivulet_transport::mtu::clamp_available() {
            assert!(again.mtu().is_none());
            assert!(conclusions.mtu("home").is_none());
            assert!(kinds(&events).is_empty());
            return;
        }
        let restored = again.mtu().expect("restored");
        assert_eq!(kinds(&events), ["added"]);
        let mut out = Vec::new();
        again.list(&mut out);
        assert!(out[0].remembered && out[0].fact == PathFact::MtuBlackhole);
        assert_eq!(again.begin_mtu_shadow(), Some(restored));
        again.end_mtu_shadow(restored, Some(true));
        assert!(conclusions.mtu("home").is_none());
        assert_eq!(kinds(&events), ["added", "cleared"]);

        // Clearing forgets it for the network; a node keeps nothing.
        let (early, _) = path(direct());
        early.mtu_rescued(mtu_to("192.0.2.1", None));
        early.mtu_rescued(mtu_to("192.0.2.2", None));
        early.bind("cafe".into(), FACTS, conclusions.clone());
        let id = early.mtu().unwrap();
        assert!(conclusions.mtu("cafe").is_some());
        assert_eq!(early.begin_mtu_shadow(), Some(id));
        assert!(early.clear(id));
        assert!(conclusions.mtu("cafe").is_none());
        let (n, _) = path(node());
        n.bind("home".into(), FACTS, conclusions.clone());
        n.mtu_rescued(Destination::default());
        n.mtu_rescued(Destination::default());
        assert!(n.mtu().is_some() && conclusions.mtu("home").is_none());
    }
}
