//! Tells the judgement of what is wrong ([`crate::insight::Sight`]) what the
//! connections and the DNS servers show, from the places where it happens:
//! an attempt to connect ended ([`Inner::saw_attempt`]), a stream ended
//! ([`Inner::saw_end`]), a DNS server was asked ([`Inner::saw_lookup`]), and
//! once a second what the streams are waiting for ([`Inner::judge`]).
//!
//! Streams tell, and QUIC by its handshake: whether any other datagram is
//! answered is the application's affair. Of those only that a session cannot
//! be opened through a node counts. The kernel's own connections do not, nor
//! do those to the local network.
use crate::{
    engine::Inner,
    flows::FlowEntry,
    insight::{EVENTS_BEFORE_MS, Family, Key, SILENT_MS, Server, Sight, Subject, Transport, What},
    snapshot::{Instance, Role},
    timing::Mark,
};
use rivulet_control::{
    Event,
    types::{InsightCauseEvent, InsightFinding, InsightFindings, Network, TimingStage},
};
use rivulet_core::{
    component::BoxFuture,
    error::{FlowError, FlowErrorKind},
    reason::ReasonCode,
    tag::Tag,
};
use std::{
    sync::{Arc, Mutex, OnceLock, Weak},
    time::Duration,
};
use tokio::time::Instant;

const SILENT: Duration = Duration::from_millis(SILENT_MS as u64);

impl FlowEntry {
    /// How long the stream has been connecting and the stage it is in, until
    /// that is told of.
    fn connecting(&self) -> Option<(Duration, TimingStage)> {
        let stream = self.network == Network::Tcp;
        stream.then(|| self.timing.connecting()).flatten()
    }

    /// Tells `saw` what the flow shows that it did not before.
    fn look(&self, now: Instant, mut saw: impl FnMut(What)) {
        if let Some((waits, stage)) = self.connecting() {
            if waits >= SILENT {
                self.timing.tell_connecting();
                saw(What::Connecting(stage));
            }
            return;
        }
        let turns = &self.moves.turns;
        if let Some(ms) = turns.take() {
            saw(What::Answered(f64::from(ms)));
        }
        let waits = turns.unanswered(self.activity.ms(now) as u32);
        if let Some(ms) = waits.filter(|ms| *ms >= SILENT_MS) {
            turns.tell();
            saw(What::Unanswered(f64::from(ms)));
        }
    }

    /// How long the flow has waited for an answer to what it sent.
    pub(crate) fn waits_for_answer(&self) -> Option<u32> {
        let at = self.activity.ms(Instant::now()) as u32;
        self.moves.turns.waiting(at)
    }

    /// Whether [`FlowEntry::look`] has to come back soon.
    fn waits(&self, now: Instant) -> bool {
        let turns = &self.moves.turns;
        self.connecting().is_some() || turns.unanswered(self.activity.ms(now) as u32).is_some()
    }
}

impl Inner {
    /// `entry` showed `what` on its way through `leaf`.
    fn saw(
        &self,
        entry: &FlowEntry,
        selectors: &[(Tag, Tag)],
        leaf: &Instance,
        what: What,
        aside: impl FnOnce() -> bool,
    ) {
        let direct = leaf.protocol == "direct";
        if leaf.is_block() || direct && entry.stays_near() {
            return;
        }
        let Some(key) = Key::of(entry, leaf.component.tag.as_str()) else {
            return;
        };
        let proxied = crate::dispatch::is_node(leaf);
        // What tells of the site rather than of the way to it.
        let of_site = match what {
            What::Broke(TimingStage::Confirm | TimingStage::Transfer)
            | What::Refused
            | What::Unanswered(_) => true,
            What::Connecting(_) | What::Failed(_) | What::Broke(_) => !proxied,
            _ => false,
        };
        if of_site && aside() {
            return;
        }
        let snapshot = self.snapshot.load();
        let group = crate::attention::automatic(&snapshot, selectors);
        let sight = Sight {
            key: &key,
            node: (!direct).then_some(leaf.hash),
            proxied,
            group: group.map(|group| group.component.tag.as_str()),
            app: entry.app_number(),
            asked: 0,
            flow: entry.id,
            what,
        };
        self.insight.see(&sight, self.now_ms());
    }

    /// Whether what keeps `entry` from its host is no trouble of its site's
    /// (`flows::activity::Index::is_aside`).
    pub(crate) fn is_aside(&self, entry: &FlowEntry) -> bool {
        self.recent
            .activity
            .is_aside(&self.flows, entry, self.now_ms())
    }

    /// An attempt to connect `entry` through `leaf` ended, failed in `stage`.
    pub(crate) fn saw_attempt(
        &self,
        entry: &FlowEntry,
        selectors: &[(Tag, Tag)],
        leaf: &Instance,
        result: Result<(), (&FlowError, TimingStage)>,
    ) {
        let what = match result {
            Ok(()) => {
                let timing = entry.timing.snapshot();
                What::Connected(timing.and_then(|t| {
                    if crate::dispatch::is_node(leaf) {
                        t.node_rtt_ms
                    } else {
                        t.connect_ms
                    }
                }))
            }
            Err((error, _)) if error.blocked_by_dns() => return,
            Err((error, stage)) => match error.kind {
                FlowErrorKind::Cancelled | FlowErrorKind::Dropped | FlowErrorKind::Rejected => {
                    return;
                }
                _ if crate::dispatch::is_node(leaf) && error.is_destination_reply() => {
                    What::Refused
                }
                _ => What::Failed(stage),
            },
        };
        self.saw(entry, selectors, leaf, what, || self.is_aside(entry));
    }

    /// `entry` ended.
    pub(crate) fn saw_end(&self, entry: &FlowEntry) {
        // One that never connected was told of by its attempts.
        if !entry.timing.reached(Mark::Handoff) {
            return;
        }
        let Some((selectors, leaf)) = entry.way() else {
            return;
        };
        let mut saw = |what| self.saw(entry, &selectors, &leaf, what, || self.is_aside(entry));
        entry.look(Instant::now(), &mut saw);
        if entry.network != Network::Tcp {
            return;
        }
        if let Some(stage) = entry.timing.snapshot().and_then(|t| t.failed_stage) {
            saw(What::Broke(stage));
        }
        let counts = entry.path.counts();
        let sides = [counts.inbound, counts.outbound].into_iter().flatten();
        let (segments, lost) = sides.fold((0, 0), |(segments, lost), side| {
            (segments + side.segments, lost + side.marked)
        });
        if segments > 0 {
            let ms = entry.activity.ms(Instant::now());
            saw(What::Lost { segments, lost, ms });
        }
    }

    /// The DNS server `server` was asked for a name, `asked` as a number, and
    /// that took `ms` milliseconds: until it `answered`, or until it was clear
    /// that it did not or could not tell.
    fn saw_lookup(&self, server: &Server, asked: u32, ms: f64, answered: bool) {
        let snapshot = self.snapshot.load();
        let outbound = server.outbound.as_deref().unwrap_or("direct");
        let leaf = Tag::new(outbound).ok().and_then(|tag| {
            let leaf = snapshot.routable(&tag)?;
            (leaf.protocol != "direct").then_some(leaf)
        });
        // Which member of a group it took is not known.
        let grouped = |leaf: &Instance| matches!(leaf.role, Role::Selector(_) | Role::AutoGroup(_));
        if leaf.is_some_and(|leaf| grouped(leaf)) {
            return;
        }
        let sight = Sight {
            key: &Key {
                network: server.network.clone(),
                subject: Subject::Server(server.server.clone()),
                outbound: Some(Arc::from(outbound)),
                family: Family::Unknown,
                transport: Transport::Any,
            },
            node: leaf.map(|leaf| leaf.hash),
            proxied: leaf.is_some_and(|leaf| crate::dispatch::is_node(leaf)),
            group: None,
            app: 0,
            asked,
            flow: 0,
            what: if answered {
                What::Answered(ms)
            } else {
                What::Unresolved(ms)
            },
        };
        self.insight.see(&sight, self.now_ms());
    }

    /// Looks at what the flows wait for, and judges what everything showed.
    /// Called once a second, while [`Inner::judging`].
    pub(crate) fn judge(&self) {
        let now = Instant::now();
        let active = self.flows.all();
        let mut batch = self.recent.activity.batch(&active, self.now_ms());
        for entry in &active {
            let mut way = None;
            entry.look(now, |what| {
                if let Some((selectors, leaf)) = way.get_or_insert_with(|| entry.way()) {
                    self.saw(entry, selectors, leaf, what, || batch.is_aside(entry));
                }
            });
        }
        let network = self.current_network().0;
        self.insight
            .judge(network.as_ref().map(|n| n.id.as_str()), self.now_ms());
    }

    /// Whether something may change though nothing moves: a flow waits, or a
    /// judgement is not settled.
    pub(crate) fn judging(&self) -> bool {
        let now = Instant::now();
        self.insight.unsettled_judgement() || !self.flows.select(|e| e.waits(now)).is_empty()
    }
}

/// The findings, and what the timeline has shortly before each: possible
/// causes. These read files.
impl Inner {
    /// Overlapping windows share a scan. Keep only the time and kind of
    /// matching events, never the flows or the complete event payloads.
    fn note_causes<'a>(
        timeline: &crate::timeline::Timeline,
        findings: impl IntoIterator<Item = &'a mut InsightFinding>,
    ) {
        use crate::timeline::{Kind, Line};
        use std::ops::ControlFlow;

        let mut findings: Vec<_> = findings.into_iter().collect();
        findings.sort_unstable_by_key(|f| f.since_ms);
        let start = |f: &InsightFinding| f.since_ms.saturating_sub(EVENTS_BEFORE_MS);
        for group in findings.chunk_by_mut(|a, b| start(b) <= a.since_ms) {
            let since = start(group[0]);
            let until = group[group.len() - 1].since_ms.saturating_add(1);
            for f in &mut *group {
                f.events.clear();
            }
            let _ = timeline.scan(since, until, Kind::Events, |line| {
                if let Line::Event(entry) = line {
                    let at = entry.at_ms;
                    let start = group.partition_point(|f| f.since_ms < at);
                    for f in group[start..]
                        .iter_mut()
                        .take_while(|f| f.since_ms.saturating_sub(EVENTS_BEFORE_MS) <= at)
                    {
                        let on = |id: Option<&str>| id == Some(f.network.as_str());
                        let related = match &entry.event {
                            Event::InsightFindingStarted(_) | Event::InsightFindingEnded(_) => {
                                false
                            }
                            Event::NetworkChanged(change) => {
                                on(change.previous.as_deref())
                                    || on(change.network.as_ref().map(|n| n.id.as_str()))
                            }
                            _ => on(entry.network_id.as_deref()),
                        };
                        if related {
                            f.events.push(InsightCauseEvent {
                                at_ms: at,
                                kind: entry.event.kind(),
                            });
                        }
                    }
                }
                ControlFlow::Continue(())
            });
            for f in group {
                f.events.sort_by_key(|e| e.at_ms);
            }
        }
    }

    /// `insight.findings`, judged when asked: nothing is judged while
    /// nothing moves.
    pub(crate) fn findings(&self, network: Option<&str>, now_ms: u64) -> InsightFindings {
        self.judge();
        let mut findings = self.insight.findings(network, now_ms);
        Self::note_causes(&self.timeline, &mut findings.findings);
        findings
    }

    /// Tells of what the judgements changed since the last call.
    pub(crate) fn tell_judged(&self) {
        let mut judged = self.insight.judged();
        if judged.began {
            self.measure_router();
        }
        let now = self.now_ms();
        for f in &judged.passed {
            self.problems_passed(f, now);
        }
        Self::note_causes(
            &self.timeline,
            judged.events.iter_mut().filter_map(|event| match event {
                Event::InsightFindingStarted(f) => Some(f),
                _ => None,
            }),
        );
        for event in judged.events {
            self.publish(event);
        }
    }
}

/// Wraps a DNS server to count what it answers and how fast.
pub(crate) struct Answering {
    pub inner: Arc<dyn rivulet_dns::Upstream>,
    pub engine: Arc<OnceLock<Weak<Inner>>>,
    /// The server is the system's or goes out direct.
    pub local: bool,
    /// When it last gave an address.
    pub served: Mutex<Option<Instant>>,
}

impl Answering {
    /// Whether the server found out what it was asked. One that refuses a
    /// name while it answers others blocks that one, as a server that filters
    /// advertisements does all the time.
    fn answered(&self, message: &rivulet_dns::hickory_proto::op::Message) -> bool {
        let mut served = self.served.lock().unwrap();
        if rivulet_dns::leads_somewhere(message) {
            *served = Some(Instant::now());
        }
        could_tell(message)
            || rivulet_dns::turns_away(message)
                && served.is_some_and(|at| at.elapsed() < rivulet_dns::SERVES)
    }

    /// The network now, as a number that every change of it raises.
    fn network(&self) -> Option<u64> {
        let inner = self.engine.get().and_then(Weak::upgrade)?;
        Some(inner.env.network.egress.network_changes())
    }

    /// Counts an exchange for `question` that took `elapsed` in the insight,
    /// `moved` when the network changed meanwhile: that nobody answered then
    /// says nothing of the server. Nor does what the kernel gave up itself.
    fn count(
        &self,
        question: &rivulet_dns::Question,
        exchange: &rivulet_dns::Exchange,
        elapsed: Duration,
        moved: bool,
    ) {
        use rivulet_dns::ServerKind;
        let info = self.inner.info();
        if matches!(info.kind, ServerKind::FakeIp | ServerKind::Tailscale) {
            return; // Nothing leaves the kernel.
        }
        let answered = match &exchange.result {
            Ok(message) => self.answered(message),
            Err(error) if error.policy_denied() || error.kind == FlowErrorKind::Cancelled => return,
            // There was no network to ask on.
            Err(error)
                if error
                    .reason()
                    .is_some_and(|r| r.code == ReasonCode::DnsSystemResolverUnavailable) =>
            {
                return;
            }
            Err(_) => false,
        };
        if moved && !answered {
            return;
        }
        let Some(inner) = self.engine.get().and_then(Weak::upgrade) else {
            return;
        };
        let (Some(network), _) = inner.current_network() else {
            return;
        };
        let outbound = match &exchange.path {
            Some(path) => Some(path.egress.as_str()),
            None => info.detour.as_ref().map(|tag| tag.as_str()),
        };
        let server = Server {
            network: Arc::from(network.id.as_str()),
            server: Arc::from(info.tag.as_str()),
            outbound: outbound.or(self.local.then_some("direct")).map(Arc::from),
        };
        let ms = elapsed.as_secs_f64() * 1000.0;
        // The name itself is not kept.
        let asked = crate::insight::number(&question.name().to_ascii());
        inner.saw_lookup(&server, asked, ms, answered);
        inner
            .insight
            .record_lookup(server, answered.then_some(ms), inner.now_ms());
    }
}

impl rivulet_dns::Upstream for Answering {
    fn info(&self) -> &rivulet_dns::ServerInfo {
        self.inner.info()
    }
    fn routes_by_policy(&self) -> bool {
        self.inner.routes_by_policy()
    }
    fn exchange<'a>(
        &'a self,
        question: &'a rivulet_dns::Question,
    ) -> BoxFuture<'a, rivulet_dns::Exchange> {
        Box::pin(async move {
            let (asked, network) = (Instant::now(), self.network());
            let exchange = self.inner.exchange(question).await;
            let moved = network != self.network();
            self.count(question, &exchange, asked.elapsed(), moved);
            exchange
        })
    }
    fn reset(&self) {
        self.inner.reset();
    }
    fn claims(&self) -> Option<Arc<dyn rivulet_core::component::Claims>> {
        self.inner.claims()
    }
}

/// The server found out whether the name exists and has such records.
fn could_tell(message: &rivulet_dns::hickory_proto::op::Message) -> bool {
    use rivulet_dns::hickory_proto::op::ResponseCode;
    matches!(
        message.metadata.response_code,
        ResponseCode::NoError | ResponseCode::NXDomain
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_findings_decode_only_events_once_and_keep_each_network_and_window() {
        use crate::timeline::{self, DECODES, Timeline};
        use rivulet_control::types::{NetworkChangeKind, NetworkChanged};

        let dir = tempfile::tempdir().unwrap();
        let end = timeline::KEEP_MS * 2 + 200_000;
        timeline::heavy_hour(dir.path(), end, 12);
        let timeline = Timeline::new(dir.path(), false);
        let finding = |network: &str, since_ms| -> InsightFinding {
            serde_json::from_value(serde_json::json!({
                "network": network, "states": [], "since_ms": since_ms,
                "window_start_ms": since_ms, "evidence": []
            }))
            .unwrap()
        };
        let mut findings = [
            finding("a", end),
            finding("b", end - 1),
            finding("a", end - 1),
        ];
        let change = Event::NetworkChanged(NetworkChanged {
            previous: Some("b".into()),
            network: None,
            change: NetworkChangeKind::Resumed,
        });
        timeline.event(end - 1, Some("a"), &change);
        let event = Event::RuleSetUpdated("rule".into());
        timeline.event(end, Some("a"), &event);
        timeline.event(end - EVENTS_BEFORE_MS - 1, Some("a"), &event);
        timeline.event(end - EVENTS_BEFORE_MS, Some("a"), &event);
        timeline.event(
            end,
            Some("a"),
            &Event::InsightFindingStarted(findings[0].clone()),
        );
        timeline.close(end).unwrap();
        timeline.event(end - 1, Some("a"), &event);
        DECODES.set(0);
        Inner::note_causes(&timeline, &mut findings);
        assert_eq!(DECODES.get(), 6);
        let times = |f: &InsightFinding| f.events.iter().map(|e| e.at_ms).collect::<Vec<_>>();
        assert_eq!(times(&findings[0]), [end - EVENTS_BEFORE_MS, end - 1, end]);
        assert_eq!(times(&findings[1]), [end - 1]);
        assert_eq!(findings[1].events[0].kind, change.kind());
        assert_eq!(
            times(&findings[2]),
            [end - EVENTS_BEFORE_MS - 1, end - EVENTS_BEFORE_MS, end - 1]
        );
    }

    /// A server that says there is no such name, or no such record, did its
    /// work; one that could not find out did not.
    #[test]
    fn a_server_that_could_not_tell_did_not_answer() {
        use rivulet_dns::hickory_proto::op::{Message, OpCode, ResponseCode};
        let said = |code| {
            let mut message = Message::response(1, OpCode::Query);
            message.metadata.response_code = code;
            could_tell(&message)
        };
        assert!(said(ResponseCode::NoError));
        assert!(said(ResponseCode::NXDomain));
        assert!(!said(ResponseCode::ServFail));
        assert!(!said(ResponseCode::Refused));
    }
}
