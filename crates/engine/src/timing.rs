//! When a flow reached each point of its setup, and the stages derived from
//! them.
//!
//! Each point is one store of the time since admission; nothing here takes
//! a lock or makes a system call beyond reading the monotonic clock.
use rivulet_control::types::{FlowTiming, FlowWait, InsightLeg, TimingStage};
use rivulet_core::{
    error::{FlowError, FlowErrorKind},
    flow::Milestone,
};
use std::{
    net::IpAddr,
    sync::atomic::{AtomicU8, AtomicU32, Ordering},
    time::{Duration, Instant},
};

/// A point a flow reaches, in the order a flow reaches them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Mark {
    /// Admission to the first TCP attempt, unaffected by retries.
    FirstDial,
    /// Duration of the DNS lookup within that interval.
    RouteDns,
    /// The engine called the outbound (the latest attempt).
    Dial,
    Resolving,
    Resolved,
    Connected,
    Secured,
    Requested,
    Confirmed,
    /// The outbound handed over its connection.
    Handoff,
    FirstUpload,
    FirstDownload,
}
const MARKS: usize = 12;
impl From<Milestone> for Mark {
    fn from(milestone: Milestone) -> Self {
        match milestone {
            Milestone::Resolving => Mark::Resolving,
            Milestone::Resolved => Mark::Resolved,
            Milestone::Connected => Mark::Connected,
            Milestone::Secured => Mark::Secured,
            Milestone::Requested => Mark::Requested,
            Milestone::Confirmed => Mark::Confirmed,
        }
    }
}

const REUSED: u8 = 1;
/// The first upload was a TLS ClientHello.
const HANDSHAKE: u8 = 2;
/// The flow's outbound is `direct`: it has no node.
const DIRECT: u8 = 4;
/// A direct connection reached the destination at an IPv4 address.
const DESTINATION_V4: u8 = 8;
/// ... at an IPv6 address.
const DESTINATION_V6: u8 = 16;
/// A `traffic` event carried the stages.
const ANNOUNCED: u8 = 32;
/// The first upload was a QUIC Initial.
const QUIC: u8 = 64;
/// The latest attempt was told of as one that takes long.
const WAITED: u8 = 128;

/// The setup points of one flow: microseconds since admission plus one,
/// zero while not reached. RouteDns holds a duration in the same encoding.
#[derive(Debug)]
pub(crate) struct Timing {
    base: Instant,
    marks: [AtomicU32; MARKS],
    /// Round trip to the node the connection measured, as a mark.
    rtt: AtomicU32,
    flags: AtomicU8,
    /// The failed stage plus one, zero for none.
    failed: AtomicU8,
}

fn micros(duration: Duration) -> u32 {
    // Saturates after about 71 minutes; such a point counts as missing.
    u32::try_from(duration.as_micros())
        .unwrap_or(u32::MAX - 1)
        .saturating_add(1)
}

impl Timing {
    pub fn new(base: Instant) -> Self {
        Self {
            base,
            marks: Default::default(),
            rtt: AtomicU32::new(0),
            flags: AtomicU8::new(0),
            failed: AtomicU8::new(0),
        }
    }
    fn slot(&self, mark: Mark) -> &AtomicU32 {
        &self.marks[mark as usize]
    }
    fn has(&self, flag: u8) -> bool {
        self.flags.load(Ordering::Relaxed) & flag != 0
    }
    fn now(&self) -> u32 {
        micros(self.base.elapsed())
    }
    /// Whether the last attempt connected directly, without a node.
    pub fn direct(&self) -> bool {
        self.has(DIRECT)
    }
    /// How long the latest attempt to connect has taken so far and the stage
    /// it is in, until it is told of; none before the first, and once one
    /// connected.
    pub fn connecting(&self) -> Option<(Duration, TimingStage)> {
        if !self.setting_up() || self.has(WAITED) {
            return None;
        }
        let dialed = self.get(Mark::Dial)?;
        let dialed = Duration::from_micros(u64::from(dialed));
        let reached = |marks: &[Mark]| marks.iter().any(|mark| self.reached(*mark));
        let stage = if reached(&[Mark::Secured, Mark::Requested]) || self.has(REUSED) {
            // The node is there, and asked for the destination.
            TimingStage::Confirm
        } else if reached(&[Mark::Connected]) {
            TimingStage::Tls
        } else if reached(&[Mark::Resolving]) && !reached(&[Mark::Resolved]) {
            TimingStage::Resolve
        } else {
            TimingStage::Connect
        };
        Some((self.base.elapsed().saturating_sub(dialed), stage))
    }
    /// The latest attempt is told of as one that takes long.
    pub fn tell_connecting(&self) {
        self.flags.fetch_or(WAITED, Ordering::Relaxed);
    }
    /// Whether the flow reached `mark`.
    pub fn reached(&self, mark: Mark) -> bool {
        self.slot(mark).load(Ordering::Relaxed) != 0
    }
    /// Records `mark` now unless it was recorded already.
    pub fn mark(&self, mark: Mark) -> bool {
        self.slot(mark)
            .compare_exchange(0, self.now(), Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
    }
    /// A datagram session can wait for its first packet and route multiple
    /// peers concurrently. Only streams have a single admission-to-dial span.
    pub fn dial_stream(&self, direct: bool, route_dns: Option<Duration>) {
        if !self.reached(Mark::FirstDial) {
            if let Some(elapsed) = route_dns {
                self.slot(Mark::RouteDns)
                    .store(micros(elapsed), Ordering::Relaxed);
            }
            self.mark(Mark::FirstDial);
        }
        self.dial(direct);
    }
    /// Starts an attempt to connect: forgets what an earlier attempt
    /// reached.
    pub fn dial(&self, direct: bool) {
        for mark in [
            Mark::Resolving,
            Mark::Resolved,
            Mark::Connected,
            Mark::Secured,
            Mark::Requested,
            Mark::Confirmed,
        ] {
            self.slot(mark).store(0, Ordering::Relaxed);
        }
        self.rtt.store(0, Ordering::Relaxed);
        let direct = if direct { DIRECT } else { 0 };
        let kept = self.flags.load(Ordering::Relaxed) & (HANDSHAKE | QUIC | ANNOUNCED);
        self.flags.store(direct | kept, Ordering::Relaxed);
        self.slot(Mark::Dial).store(self.now(), Ordering::Relaxed);
    }
    /// What an outbound reports, until it hands over its connection.
    fn setting_up(&self) -> bool {
        !self.reached(Mark::Handoff)
    }
    /// The first report of a point counts: through a chain of outbounds
    /// the node is the first hop. The request and its confirmation are the
    /// exception: the last outbound's, the one that reached the
    /// destination, counts.
    pub fn milestone(&self, milestone: Milestone) {
        let mark = Mark::from(milestone);
        if !self.setting_up() {
            return;
        }
        if matches!(mark, Mark::Requested | Mark::Confirmed) {
            self.slot(mark).store(self.now(), Ordering::Relaxed);
        } else if !self.has(REUSED) {
            self.mark(mark);
        }
    }
    pub fn reused(&self, rtt: Option<Duration>) {
        if !self.setting_up() {
            return;
        }
        self.flags.fetch_or(REUSED, Ordering::Relaxed);
        for mark in [Mark::Resolved, Mark::Connected, Mark::Secured] {
            self.slot(mark).store(0, Ordering::Relaxed);
        }
        if let Some(rtt) = rtt {
            self.rtt.store(micros(rtt), Ordering::Relaxed);
        }
    }
    pub fn node_rtt(&self, rtt: Duration) {
        if self.setting_up() {
            self.rtt.store(micros(rtt), Ordering::Relaxed);
        }
    }
    pub fn destination_address(&self, address: IpAddr) {
        if self.setting_up() {
            let family = match address.to_canonical() {
                IpAddr::V4(_) => DESTINATION_V4,
                IpAddr::V6(_) => DESTINATION_V6,
            };
            self.flags.fetch_or(family, Ordering::Relaxed);
        }
    }
    /// The family of the address a direct connection reached the
    /// destination at.
    pub fn destination_family(&self) -> Option<crate::insight::Family> {
        let flags = self.flags.load(Ordering::Relaxed);
        if flags & DESTINATION_V4 != 0 {
            Some(crate::insight::Family::V4)
        } else if flags & DESTINATION_V6 != 0 {
            Some(crate::insight::Family::V6)
        } else {
            None
        }
    }
    /// The first upload, once: `data` is its first bytes. Whether it asks
    /// the other end for a handshake.
    pub fn first_upload(&self, data: &[u8], datagram: bool) -> bool {
        let handshake = if datagram {
            quic_initial(data).then_some(QUIC)
        } else {
            client_hello(data).then_some(HANDSHAKE)
        };
        let first = self.mark(Mark::FirstUpload);
        if first && let Some(handshake) = handshake {
            self.flags.fetch_or(handshake, Ordering::Relaxed);
        }
        first && handshake.is_some()
    }
    /// Records the stage a failed connection attempt failed in; none did for
    /// a name the DNS server blocks.
    pub fn connect_failed(&self, error: &FlowError) {
        if !error.blocked_by_dns() {
            self.fail(self.failure_stage(error));
        }
    }
    /// The stage a connection attempt that failed with `error` failed in.
    pub fn failure_stage(&self, error: &FlowError) -> TimingStage {
        if self.reached(Mark::Confirmed) || self.reached(Mark::Secured) {
            TimingStage::Confirm
        } else if self.reached(Mark::Connected) {
            // A protocol that waits for the node's answer before data
            // flows fails here when the node cannot reach the target.
            if error.is_destination_reply() {
                TimingStage::Confirm
            } else {
                TimingStage::Tls
            }
        } else if self.has(REUSED) {
            TimingStage::Confirm
        } else if self.reached(Mark::Resolved) || error.kind != FlowErrorKind::Dns {
            TimingStage::Connect
        } else {
            TimingStage::Resolve
        }
    }
    /// Records the stage a relay failed in: the transfer only once something
    /// was `received`. Before that nobody knows the site was reached, whether
    /// it reset the connection, or the node did for want of another way to
    /// say it could not reach it, or answered late that it could not.
    pub fn relay_failed(&self, received: bool) {
        self.fail(if received {
            TimingStage::Transfer
        } else {
            TimingStage::Confirm
        });
    }
    fn fail(&self, stage: TimingStage) {
        let _ =
            self.failed
                .compare_exchange(0, stage as u8 + 1, Ordering::Relaxed, Ordering::Relaxed);
    }
    fn get(&self, mark: Mark) -> Option<u32> {
        match self.slot(mark).load(Ordering::Relaxed) {
            0 | u32::MAX => None,
            at => Some(at - 1),
        }
    }
    /// The round trip of the flow's path: to the node as the connection
    /// measured it or as connecting took, or to a direct destination as
    /// connecting took. The transfer's thresholds scale with it.
    pub fn path_rtt(&self) -> Option<Duration> {
        let measured = match self.rtt.load(Ordering::Relaxed) {
            0 | u32::MAX => None,
            at => Some(at - 1),
        };
        let connect = || {
            let connected = self.get(Mark::Connected)?;
            let from = self.get(Mark::Resolved).or(self.get(Mark::Dial))?;
            Some(connected.saturating_sub(from))
        };
        let micros = if self.has(DIRECT) {
            connect()
        } else {
            measured.or_else(connect)
        };
        micros.map(|us| Duration::from_micros(u64::from(us)))
    }
    /// Whether the destination or the node failed the flow while it moved
    /// data.
    pub fn failed_in_transfer(&self) -> bool {
        self.failed.load(Ordering::Relaxed) == TimingStage::Transfer as u8 + 1
    }
    /// The stages once the first download arrived, the first time this is
    /// asked after it did: what a `traffic` event carries, once per flow.
    pub fn take_unannounced(&self) -> Option<Box<FlowTiming>> {
        if !self.reached(Mark::FirstDownload)
            || self.flags.fetch_or(ANNOUNCED, Ordering::Relaxed) & ANNOUNCED != 0
        {
            return None;
        }
        self.stages()
    }
    /// The stages so far, if the flow reached any point.
    pub fn stages(&self) -> Option<Box<FlowTiming>> {
        self.snapshot().map(Box::new)
    }

    /// Read the same milestones without allocating a box per live host sample.
    pub fn snapshot(&self) -> Option<FlowTiming> {
        let failed = match self.failed.load(Ordering::Relaxed) {
            0 => None,
            n => Some(STAGES[usize::from(n - 1)]),
        };
        let rtt = match self.rtt.load(Ordering::Relaxed) {
            0 | u32::MAX => None,
            at => Some(at - 1),
        };
        stages(
            |mark| self.get(mark),
            rtt,
            self.flags.load(Ordering::Relaxed),
            failed,
        )
    }
}

/// What outbounds report about a connection that is no flow.
impl rivulet_core::flow::TimingObserver for Timing {
    fn reached(&self, milestone: Milestone) {
        self.milestone(milestone);
    }
    fn reused(&self, rtt: Option<Duration>) {
        self.reused(rtt);
    }
    fn node_rtt(&self, rtt: Duration) {
        self.node_rtt(rtt);
    }
    fn destination_address(&self, address: IpAddr) {
        self.destination_address(address);
    }
}

const STAGES: [TimingStage; 5] = [
    TimingStage::Resolve,
    TimingStage::Connect,
    TimingStage::Tls,
    TimingStage::Confirm,
    TimingStage::Transfer,
];

fn ms(micros: u32) -> f64 {
    f64::from(micros) / 1000.0
}

fn stages(
    at: impl Fn(Mark) -> Option<u32>,
    measured_rtt: Option<u32>,
    flags: u8,
    failed_stage: Option<TimingStage>,
) -> Option<FlowTiming> {
    let span = |from: Option<u32>, to: Option<u32>| Some(to?.saturating_sub(from?));
    let (dial, resolved, connected, secured, confirmed) = (
        at(Mark::Dial),
        at(Mark::Resolved),
        at(Mark::Connected),
        at(Mark::Secured),
        at(Mark::Confirmed),
    );
    if dial.is_none() && failed_stage.is_none() {
        return None;
    }
    let reused = flags & REUSED != 0;
    let direct = flags & DIRECT != 0;
    let connect = span(resolved.or(dial), connected);
    let rtt = measured_rtt.or(connect.filter(|_| !direct));
    let site = if direct {
        None
    } else if let Some(confirmed) = confirmed {
        // The node answers one round trip after the request, once it
        // reached the target.
        span(
            at(Mark::Requested).or(secured).or(connected).or(dial),
            Some(confirmed),
        )
        .and_then(|waited| Some(waited.saturating_sub(rtt?)))
        .map(|site| (site, false))
    } else if flags & (HANDSHAKE | QUIC) != 0 {
        // The node reaches the target only once the ClientHello arrives, so
        // the answer takes the node a connection and a handshake round trip
        // to the target: half of it is comparable to a confirmed request.
        // QUIC has no connection before the handshake: one round trip.
        let trips = if flags & QUIC != 0 { 1 } else { 2 };
        span(at(Mark::FirstUpload), at(Mark::FirstDownload))
            .and_then(|answer| Some(answer.saturating_sub(rtt?) / trips))
            .map(|site| (site, true))
    } else {
        None
    };
    // Of the wait for the answer to a handshake, what the way there and
    // back does not explain. Only when the way was measured on its own and
    // open before the handshake was sent.
    let processing = (flags & (HANDSHAKE | QUIC) != 0)
        .then(|| {
            let upload = at(Mark::FirstUpload)?;
            let answer = span(Some(upload), at(Mark::FirstDownload))?;
            let way = if direct {
                connect.filter(|_| connected.is_some_and(|c| c <= upload))?
            } else {
                confirmed.filter(|c| *c <= upload)?;
                rtt?.saturating_add(site?.0)
            };
            Some(answer.saturating_sub(way))
        })
        .flatten();
    Some(FlowTiming {
        routing_ms: at(Mark::FirstDial).map(ms),
        route_dns_ms: at(Mark::RouteDns).map(ms),
        reused,
        resolve_ms: span(dial, resolved).map(ms),
        connect_ms: connect.map(ms),
        tls_ms: span(connected, secured).map(ms),
        node_rtt_ms: rtt.filter(|_| !direct).map(ms),
        site_ms: site.map(|(site, _)| ms(site)),
        site_estimated: site.is_some_and(|(_, estimated)| estimated),
        processing_ms: processing.map(ms),
        handoff_ms: at(Mark::Handoff).map(ms),
        first_download_ms: at(Mark::FirstDownload).map(ms),
        wait: wait(&at, rtt.filter(|_| !direct), connect, direct),
        slow_in: at(Mark::FirstDownload).and_then(|first| {
            let setup = connect
                .unwrap_or_default()
                .saturating_add(span(connected, secured).unwrap_or_default());
            let lookup = at(Mark::RouteDns)
                .unwrap_or_default()
                .saturating_add(span(dial, resolved).unwrap_or_default());
            // An estimate is half of what the site and the way to it took.
            let answer = site.map_or(0, |(site, estimated)| {
                site.saturating_mul(if estimated && flags & QUIC == 0 { 2 } else { 1 })
            });
            let parts = [
                (InsightLeg::Dns, lookup),
                (InsightLeg::Node, if direct { 0 } else { setup }),
                (InsightLeg::Site, if direct { setup } else { answer }),
                (InsightLeg::Processing, processing.unwrap_or_default()),
            ];
            slowest(first, parts)
        }),
        failed_stage,
    })
}

/// Where the time until the first data went. It is followed from point to
/// point, so the parts add up to it whatever was measured.
fn wait(
    at: impl Fn(Mark) -> Option<u32>,
    node_rtt: Option<u32>,
    connect: Option<u32>,
    direct: bool,
) -> FlowWait {
    let first = at(Mark::FirstDownload);
    let end = first.or(at(Mark::Handoff)).unwrap_or(u32::MAX);
    let mut now = 0;
    // The time to a point, from the latest one before it.
    let mut until = |point: Option<u32>| {
        let next = point.map_or(now, |p| p.min(end).max(now));
        next - std::mem::replace(&mut now, next)
    };
    let rtt = node_rtt.unwrap_or_default();
    let chosen = until(at(Mark::FirstDial).or(at(Mark::Dial)));
    let looked_up = at(Mark::RouteDns).unwrap_or_default().min(chosen);
    let mut node = until(at(Mark::Dial));
    let dns = looked_up + until(at(Mark::Resolved));
    for mark in [Mark::Connected, Mark::Secured, Mark::Requested] {
        node += until(at(mark));
    }
    // The node's word that it reached the site.
    let confirmed = until(at(Mark::Confirmed));
    let mut site = confirmed.saturating_sub(rtt);
    node += confirmed - site + until(at(Mark::Handoff));
    // A site that speaks first waits for nothing.
    let app = until(at(Mark::FirstUpload).filter(|sent| *sent < end));
    let answer = until(first);
    let beyond = answer.saturating_sub(rtt);
    node += answer - beyond;
    // How long the way on takes, when it was measured before.
    let way = if direct {
        connect
    } else {
        at(Mark::Confirmed).map(|_| site)
    };
    let on = way.map_or(beyond, |way| way.min(beyond));
    site += on;
    if direct {
        site += std::mem::take(&mut node);
    }
    FlowWait {
        routing_ms: ms(chosen - looked_up),
        dns_ms: ms(dns),
        node_ms: ms(node),
        site_ms: ms(site),
        processing_ms: ms(beyond - on),
        app_ms: ms(app),
    }
}

/// The part that took at least half of the wait for the first data, once that
/// was a second or longer.
fn slowest(first: u32, parts: [(InsightLeg, u32); 4]) -> Option<InsightLeg> {
    const SLOW: u32 = 1_000_000;
    let (leg, took) = parts.into_iter().max_by_key(|(_, took)| *took)?;
    (first >= SLOW && took >= first / 2).then_some(leg)
}

/// A TLS handshake record carrying a ClientHello.
fn client_hello(data: &[u8]) -> bool {
    matches!(data, [0x16, 0x03, _, _, _, 0x01, ..])
}

/// A QUIC long-header Initial packet of version 1 or 2.
fn quic_initial(data: &[u8]) -> bool {
    let [first, a, b, c, d, ..] = *data else {
        return false;
    };
    if first & 0xc0 != 0xc0 {
        return false;
    }
    let kind = (first >> 4) & 0x03;
    match u32::from_be_bytes([a, b, c, d]) {
        1 => kind == 0,
        0x6b33_43cf => kind == 1,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stages from points given in milliseconds.
    fn timing(points: &[(Mark, u32)], rtt: Option<u32>, flags: u8) -> FlowTiming {
        stages(
            |mark| {
                points
                    .iter()
                    .find(|(m, _)| *m == mark)
                    .map(|(_, at)| at * 1000)
            },
            rtt.map(|ms| ms * 1000),
            flags,
            None,
        )
        .unwrap()
    }

    /// The parts of the wait, which add up to `total`.
    fn parts(points: &[(Mark, u32)], rtt: Option<u32>, flags: u8, total: f64) -> [f64; 6] {
        let w = timing(points, rtt, flags).wait;
        let parts = [
            w.routing_ms,
            w.dns_ms,
            w.node_ms,
            w.site_ms,
            w.processing_ms,
            w.app_ms,
        ];
        assert_eq!(parts.iter().sum::<f64>(), total, "{w:?}");
        parts
    }

    #[test]
    fn the_parts_of_the_wait_add_up_to_it() {
        // A node that never confirms: connecting to the site and its
        // handshake are one wait.
        let unconfirmed = [
            (Mark::FirstDial, 5),
            (Mark::RouteDns, 4),
            (Mark::Dial, 5),
            (Mark::Resolved, 8),
            (Mark::Connected, 18),
            (Mark::Secured, 30),
            (Mark::Handoff, 30),
            (Mark::FirstUpload, 32),
            (Mark::FirstDownload, 542),
        ];
        assert_eq!(
            parts(&unconfirmed, None, HANDSHAKE, 542.0),
            [1.0, 7.0, 32.0, 500.0, 0.0, 2.0]
        );
        // One that does: there and back twice, and the site's own work.
        let confirmed = [
            (Mark::Dial, 0),
            (Mark::Confirmed, 60),
            (Mark::Handoff, 60),
            (Mark::FirstUpload, 61),
            (Mark::FirstDownload, 221),
        ];
        assert_eq!(
            parts(&confirmed, Some(20), REUSED | HANDSHAKE, 221.0),
            [0.0, 0.0, 40.0, 80.0, 100.0, 1.0]
        );
        let direct = [
            (Mark::Dial, 0),
            (Mark::Resolved, 3),
            (Mark::Connected, 13),
            (Mark::Handoff, 13),
            (Mark::FirstUpload, 14),
            (Mark::FirstDownload, 114),
        ];
        assert_eq!(
            parts(&direct, None, DIRECT | HANDSHAKE, 114.0),
            [0.0, 3.0, 0.0, 20.0, 90.0, 1.0]
        );
        // An attempt that failed before this one, and data sent before the
        // way was open.
        let again = [
            (Mark::FirstDial, 1),
            (Mark::FirstUpload, 2),
            (Mark::Dial, 301),
            (Mark::Connected, 311),
            (Mark::Handoff, 311),
            (Mark::FirstDownload, 400),
        ];
        assert_eq!(
            parts(&again, None, HANDSHAKE, 400.0),
            [1.0, 0.0, 320.0, 79.0, 0.0, 0.0]
        );
        // The site spoke first.
        let greeted = [
            (Mark::Dial, 0),
            (Mark::Connected, 10),
            (Mark::Handoff, 10),
            (Mark::FirstDownload, 50),
            (Mark::FirstUpload, 90),
        ];
        assert_eq!(
            parts(&greeted, None, DIRECT, 50.0),
            [0.0, 0.0, 0.0, 20.0, 30.0, 0.0]
        );
        // Nothing arrived, and the node was not reached at all.
        assert_eq!(
            parts(&unconfirmed[..7], None, 0, 30.0),
            [1.0, 7.0, 22.0, 0.0, 0.0, 0.0]
        );
        assert_eq!(
            parts(&unconfirmed[..4], None, 0, 8.0),
            [1.0, 7.0, 0.0, 0.0, 0.0, 0.0]
        );
    }

    #[test]
    fn new_tls_connection() {
        let t = timing(
            &[
                (Mark::Dial, 2),
                (Mark::Resolved, 12),
                (Mark::Connected, 42),
                (Mark::Secured, 75),
                (Mark::Handoff, 76),
                (Mark::FirstUpload, 77),
                (Mark::FirstDownload, 190),
            ],
            None,
            HANDSHAKE,
        );
        assert_eq!(t.resolve_ms, Some(10.0));
        assert_eq!(t.connect_ms, Some(30.0));
        assert_eq!(t.tls_ms, Some(33.0));
        assert_eq!(t.node_rtt_ms, Some(30.0));
        // 113 ms for the ClientHello's answer, one round trip to the node
        // less, halved for the node's connection and handshake.
        assert_eq!((t.site_ms, t.site_estimated), (Some(41.5), true));
        assert_eq!(
            (t.handoff_ms, t.first_download_ms),
            (Some(76.0), Some(190.0))
        );
        assert!(!t.reused);
    }

    #[test]
    fn a_slow_connection_tells_where_the_time_went() {
        // The name was looked up for a rule for 2 s, and the rest took half a second.
        let lookup = [
            (Mark::FirstDial, 2024),
            (Mark::RouteDns, 2020),
            (Mark::Dial, 2024),
            (Mark::Connected, 2026),
            (Mark::Handoff, 2027),
            (Mark::FirstUpload, 2028),
            (Mark::FirstDownload, 2492),
        ];
        assert_eq!(
            timing(&lookup, None, HANDSHAKE).slow_in,
            Some(InsightLeg::Dns)
        );
        // A node that takes long to connect to, and a site that takes long to answer.
        let node = [
            (Mark::Dial, 0),
            (Mark::Connected, 1100),
            (Mark::FirstUpload, 1101),
            (Mark::FirstDownload, 1500),
        ];
        assert_eq!(
            timing(&node, Some(40), HANDSHAKE).slow_in,
            Some(InsightLeg::Node)
        );
        assert_eq!(
            timing(&node, None, HANDSHAKE | DIRECT).slow_in,
            Some(InsightLeg::Site)
        );
        let site = [
            (Mark::Dial, 0),
            (Mark::Connected, 40),
            (Mark::FirstUpload, 41),
            (Mark::FirstDownload, 1500),
        ];
        assert_eq!(
            timing(&site, None, HANDSHAKE).slow_in,
            Some(InsightLeg::Site)
        );
        assert_eq!(
            timing(&site, None, HANDSHAKE | DIRECT).slow_in,
            Some(InsightLeg::Processing)
        );
        // An app that let its connection wait, and one that was quick enough.
        let idle = [
            (Mark::Dial, 0),
            (Mark::Connected, 40),
            (Mark::FirstUpload, 9000),
            (Mark::FirstDownload, 9300),
        ];
        assert_eq!(timing(&idle, None, HANDSHAKE).slow_in, None);
        let quick = [
            (Mark::Dial, 0),
            (Mark::Connected, 600),
            (Mark::FirstDownload, 900),
        ];
        assert_eq!(timing(&quick, None, 0).slow_in, None);
    }

    #[test]
    fn quic_reaches_the_site_in_one_round_trip() {
        let mut initial = [0; 1200];
        initial[..5].copy_from_slice(&[0xc3, 0, 0, 0, 1]);
        let recorder = Timing::new(Instant::now());
        recorder.first_upload(&initial, true);
        let t = timing(
            &[
                (Mark::Dial, 0),
                (Mark::FirstUpload, 10),
                (Mark::FirstDownload, 64),
            ],
            Some(30),
            recorder.flags.load(Ordering::Relaxed),
        );
        // 54 ms for the answer: to the node and back in 30, and on to the
        // site and back in 24.
        assert_eq!((t.site_ms, t.site_estimated), (Some(24.0), true));
    }

    #[test]
    fn without_resolution_connecting_starts_at_the_dial() {
        let t = timing(&[(Mark::Dial, 5), (Mark::Connected, 25)], None, 0);
        assert_eq!((t.resolve_ms, t.connect_ms), (None, Some(20.0)));
        // Not TLS: no estimate of the node's connection to the site.
        assert_eq!(t.site_ms, None);
    }

    #[test]
    fn confirmed_by_the_node() {
        let t = timing(
            &[
                (Mark::Dial, 0),
                (Mark::Connected, 30),
                (Mark::Secured, 60),
                (Mark::Confirmed, 140),
                (Mark::Handoff, 140),
            ],
            None,
            HANDSHAKE,
        );
        // 80 ms waiting, one round trip of it on the way.
        assert_eq!((t.site_ms, t.site_estimated), (Some(50.0), false));
        // A request sent late, after a preamble, counts from when it went out.
        let t = timing(
            &[
                (Mark::Dial, 0),
                (Mark::Connected, 30),
                (Mark::Secured, 60),
                (Mark::Requested, 100),
                (Mark::Confirmed, 180),
                (Mark::Handoff, 180),
            ],
            None,
            0,
        );
        assert_eq!((t.site_ms, t.site_estimated), (Some(50.0), false));
    }

    #[test]
    fn reused_session() {
        let t = timing(
            &[(Mark::Dial, 1), (Mark::Confirmed, 61), (Mark::Handoff, 61)],
            Some(20),
            REUSED,
        );
        assert!(t.reused);
        assert_eq!((t.connect_ms, t.tls_ms), (None, None));
        assert_eq!(t.node_rtt_ms, Some(20.0));
        assert_eq!(t.site_ms, Some(40.0));
        // Without a measured round trip there is none to subtract.
        let t = timing(&[(Mark::Dial, 1), (Mark::Confirmed, 61)], None, REUSED);
        assert_eq!((t.node_rtt_ms, t.site_ms), (None, None));
    }

    #[test]
    fn direct_has_no_node() {
        let t = timing(
            &[
                (Mark::Dial, 0),
                (Mark::Resolved, 3),
                (Mark::Connected, 13),
                (Mark::Handoff, 13),
                (Mark::FirstUpload, 14),
                (Mark::FirstDownload, 30),
            ],
            None,
            DIRECT | HANDSHAKE,
        );
        assert_eq!(t.connect_ms, Some(10.0));
        assert_eq!((t.node_rtt_ms, t.site_ms), (None, None));
    }

    #[test]
    fn the_target_s_own_part_is_what_the_way_does_not_explain() {
        // Directly: 100 ms for the answer, 10 of them on the way.
        let direct = [
            (Mark::Dial, 0),
            (Mark::Connected, 10),
            (Mark::Handoff, 10),
            (Mark::FirstUpload, 11),
            (Mark::FirstDownload, 111),
        ];
        let t = timing(&direct, None, DIRECT | HANDSHAKE);
        assert_eq!(t.processing_ms, Some(90.0));
        // What was sent is not known to be a handshake: it may not ask for
        // an answer.
        assert_eq!(timing(&direct, None, DIRECT).processing_ms, None);
        // Through a node: less the way to the node (20) and on to the
        // site (60 - 20).
        let node = [
            (Mark::Dial, 0),
            (Mark::Confirmed, 60),
            (Mark::Handoff, 60),
            (Mark::FirstUpload, 61),
            (Mark::FirstDownload, 221),
        ];
        let t = timing(&node, Some(20), REUSED | HANDSHAKE);
        assert_eq!((t.site_ms, t.processing_ms), (Some(40.0), Some(100.0)));
        // Without the node confirming, the way on is an estimate from this
        // very answer: there is nothing to take it from.
        let estimated = [
            (Mark::Dial, 0),
            (Mark::Connected, 30),
            (Mark::Secured, 60),
            (Mark::Handoff, 60),
            (Mark::FirstUpload, 61),
            (Mark::FirstDownload, 221),
        ];
        let t = timing(&estimated, None, HANDSHAKE);
        assert!(t.site_estimated);
        assert_eq!(t.processing_ms, None);
        // The handshake went out before the way was open: its wait began
        // too early.
        let early = [
            (Mark::Dial, 0),
            (Mark::FirstUpload, 2),
            (Mark::Confirmed, 60),
            (Mark::Handoff, 60),
            (Mark::FirstDownload, 200),
        ];
        let t = timing(&early, Some(20), REUSED | HANDSHAKE);
        assert_eq!(t.processing_ms, None);
    }

    #[test]
    fn recognizes_handshakes() {
        assert!(client_hello(&[0x16, 0x03, 0x01, 0x02, 0x00, 0x01, 0x00]));
        assert!(!client_hello(b"GET / HTTP/1.1\r\n"));
        assert!(!client_hello(&[0x17, 0x03, 0x03, 0x00, 0x10, 0x01]));
        assert!(quic_initial(&[0xc3, 0, 0, 0, 1, 8]));
        assert!(quic_initial(&[0xd3, 0x6b, 0x33, 0x43, 0xcf, 8]));
        // A Handshake packet of version 1, and a short header.
        assert!(!quic_initial(&[0xe3, 0, 0, 0, 1, 8]));
        assert!(!quic_initial(&[0x43, 0, 0, 0, 1, 8]));
    }

    #[test]
    fn records_once_and_forgets_on_reuse() {
        let t = Timing::new(Instant::now());
        t.dial(false);
        t.milestone(Milestone::Connected);
        let connected = t.get(Mark::Connected);
        assert!(connected.is_some());
        t.milestone(Milestone::Connected);
        assert_eq!(t.get(Mark::Connected), connected);
        // A dial that lost to an existing session does not count.
        t.reused(Some(Duration::from_millis(7)));
        t.milestone(Milestone::Secured);
        assert_eq!((t.get(Mark::Connected), t.get(Mark::Secured)), (None, None));
        let stages = t.stages().unwrap();
        assert!(stages.reused);
        assert_eq!(stages.node_rtt_ms, Some(7.0));
        // After the handoff nothing an outbound reports counts.
        t.mark(Mark::Handoff);
        t.node_rtt(Duration::from_millis(9));
        assert_eq!(t.stages().unwrap().node_rtt_ms, Some(7.0));
        // A new attempt starts over.
        let t = Timing::new(Instant::now() - Duration::from_millis(8));
        t.dial_stream(false, Some(Duration::from_micros(1234)));
        let routing = t.stages().unwrap().routing_ms.unwrap();
        t.reused(None);
        t.dial_stream(true, None);
        let retry = t.stages().unwrap();
        assert!(!retry.reused);
        assert_eq!(retry.routing_ms, Some(routing));
        assert_eq!(retry.route_dns_ms, Some(1.234));
    }

    #[test]
    fn tells_what_an_attempt_waits_for() {
        let waits_for = |t: &Timing| t.connecting().map(|(_, stage)| stage);
        let t = Timing::new(Instant::now());
        assert_eq!(waits_for(&t), None, "before the first");
        t.dial(false);
        assert_eq!(waits_for(&t), Some(TimingStage::Connect));
        for (milestone, stage) in [
            (Milestone::Resolving, TimingStage::Resolve),
            (Milestone::Resolved, TimingStage::Connect),
            (Milestone::Connected, TimingStage::Tls),
            (Milestone::Secured, TimingStage::Confirm),
        ] {
            t.milestone(milestone);
            assert_eq!(waits_for(&t), Some(stage), "{milestone:?}");
        }
        // Another attempt, which finds a session open, and one more.
        t.dial(false);
        assert_eq!(waits_for(&t), Some(TimingStage::Connect));
        t.reused(None);
        assert_eq!(waits_for(&t), Some(TimingStage::Confirm));
        t.dial(false);
        t.tell_connecting();
        assert_eq!(waits_for(&t), None, "told of once");
    }

    /// How long the site took is counted from this attempt's request, not
    /// from the one before's.
    #[test]
    fn a_retry_forgets_when_the_attempt_before_asked() {
        let before = Duration::from_millis(30);
        let t = Timing::new(Instant::now());
        t.dial(false);
        t.milestone(Milestone::Connected);
        t.milestone(Milestone::Requested);
        std::thread::sleep(before);
        // This one's protocol does not say when it asked.
        t.dial(false);
        t.milestone(Milestone::Connected);
        t.node_rtt(Duration::from_micros(10));
        let connected = t.get(Mark::Connected).unwrap();
        t.milestone(Milestone::Confirmed);
        let waited = t.get(Mark::Confirmed).unwrap() - connected;
        let site = t.stages().unwrap().site_ms.unwrap();
        assert!(site <= ms(waited), "{site} of {} ms", ms(waited));
    }

    #[test]
    fn failed_stages() {
        let fail = |milestones: &[Milestone], reused: bool, error: FlowError| {
            let t = Timing::new(Instant::now());
            t.dial(false);
            if reused {
                t.reused(None);
            }
            for &m in milestones {
                t.milestone(m);
            }
            t.connect_failed(&error);
            t.stages().unwrap().failed_stage.unwrap()
        };
        let io = || FlowError::new(FlowErrorKind::Io, "reset");
        let dns = || FlowError::new(FlowErrorKind::Dns, "no answer");
        assert_eq!(fail(&[], false, dns()), TimingStage::Resolve);
        assert_eq!(fail(&[], false, io()), TimingStage::Connect);
        assert_eq!(
            fail(&[Milestone::Resolved], false, io()),
            TimingStage::Connect
        );
        assert_eq!(fail(&[Milestone::Connected], false, io()), TimingStage::Tls);
        assert_eq!(
            fail(
                &[Milestone::Connected],
                false,
                FlowError::new(FlowErrorKind::Refused, "x").with_destination_reply()
            ),
            TimingStage::Confirm
        );
        assert_eq!(
            fail(&[Milestone::Connected, Milestone::Secured], false, io()),
            TimingStage::Confirm
        );
        assert_eq!(fail(&[], true, io()), TimingStage::Confirm);
        let relay = |received| {
            let t = Timing::new(Instant::now());
            t.dial(false);
            t.mark(Mark::Handoff);
            t.relay_failed(received);
            t.stages().unwrap().failed_stage
        };
        assert_eq!(relay(true), Some(TimingStage::Transfer));
        assert_eq!(relay(false), Some(TimingStage::Confirm));
    }
}
