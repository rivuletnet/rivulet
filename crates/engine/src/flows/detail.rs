//! What the kernel sees of a flow while setting it up and relaying it: the
//! address its connection reached, the session it went over, what the
//! client's first data said, which side ended it, its traffic over time and
//! where its name and addresses came from.
use rivulet_control::{
    FlowEndReason,
    types::{
        ClosedBy, DnsLookupFact, FakeIpQuery, FlowDns, FlowHandshake, FlowSession, Network,
        RateCurve,
    },
};
use rivulet_core::flow::{LookupFacts, SessionFacts};
use std::net::SocketAddr;

/// What was reported about a flow while it ran.
#[derive(Debug, Default)]
pub(crate) struct Detail {
    /// From an outbound or endpoint that reports it; the path's otherwise.
    pub remote: Option<SocketAddr>,
    pub session: Option<SessionFacts>,
    pub handshake: Option<Box<FlowHandshake>>,
    pub lookups: Vec<LookupFacts>,
    pub fakeip: Option<FakeIpQuery>,
    /// How one side dropped it after its answer.
    pub dropped: Option<crate::relay::Failure>,
}

/// At most this many lookups are kept: one per address family, again for
/// a retry.
const MAX_LOOKUPS: usize = 4;

impl Detail {
    pub fn looked_up(&mut self, lookup: LookupFacts) {
        if self.lookups.len() < MAX_LOOKUPS {
            self.lookups.push(lookup);
        }
    }
    /// The wire form of the DNS part, absent when nothing was recorded.
    pub fn dns(&self) -> Option<FlowDns> {
        (self.fakeip.is_some() || !self.lookups.is_empty()).then(|| FlowDns {
            fakeip: self.fakeip.clone(),
            lookups: self
                .lookups
                .iter()
                .map(|l| DnsLookupFact {
                    query_type: l.query_type.into(),
                    server: l.server.as_ref().map(|server| match &l.via {
                        Some(via) => format!("{server} → {via}"),
                        None => server.to_string(),
                    }),
                    addresses: l.addresses.iter().map(ToString::to_string).collect(),
                    ttl: l.ttl,
                    elapsed_ms: l.elapsed.as_secs_f64() * 1000.0,
                    cached: l.cached,
                })
                .collect(),
        })
    }
    pub fn session(&self) -> Option<FlowSession> {
        self.session.map(|s| FlowSession {
            id: s.id,
            established_ms: s.established_ms,
            flows: s.flows,
        })
    }
}

/// The FakeIP query a destination address was handed out for.
pub(crate) fn fakeip_query(ip: std::net::IpAddr, queried_ms: u64) -> FakeIpQuery {
    FakeIpQuery {
        queried_ms,
        query_type: if ip.to_canonical().is_ipv4() {
            "A"
        } else {
            "AAAA"
        }
        .into(),
    }
}

/// Which side ended a flow that ended for `reason`; `client_first` is
/// what the relay saw finish first, for a stream that completed.
pub(crate) fn closed_by(
    reason: FlowEndReason,
    network: Network,
    client_first: Option<bool>,
) -> Option<ClosedBy> {
    Some(match reason {
        FlowEndReason::Completed => match (network, client_first) {
            (Network::Tcp, Some(true)) => ClosedBy::Client,
            (Network::Tcp, Some(false)) => ClosedBy::Remote,
            (Network::Tcp, None) => return None,
            // A datagram session completes when its client ends it.
            _ => ClosedBy::Client,
        },
        FlowEndReason::Error => ClosedBy::Error,
        FlowEndReason::IdleTimeout => ClosedBy::Idle,
        FlowEndReason::Closed
        | FlowEndReason::Reload
        | FlowEndReason::SelectorChanged
        | FlowEndReason::Shutdown => ClosedBy::Kernel,
        _ => return None,
    })
}

/// Points of a [`Curve`] at most.
pub(crate) const MAX_POINTS: usize = 360;
/// A curve starts this long after its flow.
pub(crate) const CURVE_AFTER_MS: u64 = 5_000;
/// Each point starts this long.
const FIRST_STEP_MS: u64 = 1_000;

/// A flow's traffic over time, from [`CURVE_AFTER_MS`] after it started,
/// on its activity clock.
#[derive(Debug)]
pub(crate) struct Curve {
    step_ms: u64,
    up: Vec<u64>,
    down: Vec<u64>,
}

impl Default for Curve {
    fn default() -> Self {
        Self {
            step_ms: FIRST_STEP_MS,
            up: Vec::new(),
            down: Vec::new(),
        }
    }
}

impl Curve {
    /// `bytes` (up, down) moved in the interval that ended `at_ms` after
    /// the flow started. Ignored before the curve starts.
    pub fn add(&mut self, at_ms: u64, [up, down]: [u64; 2]) {
        if at_ms <= CURVE_AFTER_MS {
            return;
        }
        // The point holding the interval's last millisecond.
        let offset = at_ms - CURVE_AFTER_MS - 1;
        while offset / self.step_ms >= MAX_POINTS as u64 {
            self.halve();
        }
        let index = (offset / self.step_ms) as usize;
        if self.up.len() <= index {
            // Grow by doubling but never past the cap, so a curve holds at
            // most [`MAX_POINTS`] points of each direction.
            let room = (index + 1).max(self.up.capacity() * 2).min(MAX_POINTS);
            for v in [&mut self.up, &mut self.down] {
                v.reserve_exact(room - v.len());
                v.resize(index + 1, 0);
            }
        }
        self.up[index] += up;
        self.down[index] += down;
    }
    /// Adds neighbours together and doubles the step.
    fn halve(&mut self) {
        let pairs = |v: &mut Vec<u64>| {
            *v = v.chunks(2).map(|pair| pair.iter().sum()).collect();
        };
        pairs(&mut self.up);
        pairs(&mut self.down);
        self.step_ms *= 2;
    }
    /// The wire form; `origin_ms` is the wall clock time of the flow's
    /// activity clock origin. Absent before the first point.
    pub fn to_wire(&self, origin_ms: u64) -> Option<RateCurve> {
        (!self.up.is_empty()).then(|| RateCurve {
            start_ms: origin_ms + CURVE_AFTER_MS,
            step_ms: self.step_ms,
            up: self.up.clone(),
            down: self.down.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_curve_never_holds_more_than_the_cap() {
        let mut c = Curve::default();
        for s in 0..(3 * 3600) {
            c.add(CURVE_AFTER_MS + 1 + s * 1000, [1, 1]);
            assert!(c.up.capacity() <= MAX_POINTS && c.down.capacity() <= MAX_POINTS);
        }
    }

    #[test]
    fn a_curve_starts_after_five_seconds_one_point_a_second() {
        let mut c = Curve::default();
        c.add(4_000, [9, 9]);
        c.add(5_000, [9, 9]);
        assert!(c.to_wire(100).is_none(), "nothing before five seconds");
        c.add(6_000, [1, 10]);
        c.add(7_000, [2, 20]);
        // A sample that came late leaves a gap of zeros.
        c.add(9_500, [3, 30]);
        let wire = c.to_wire(100).unwrap();
        assert_eq!((wire.start_ms, wire.step_ms), (5_100, 1_000));
        assert_eq!(wire.up, [1, 2, 0, 0, 3]);
        assert_eq!(wire.down, [10, 20, 0, 0, 30]);
    }

    #[test]
    fn a_long_curve_keeps_at_most_360_points_merging_neighbours() {
        let mut c = Curve::default();
        // An hour and a half of one byte up and two down a second.
        for second in 6..=(5 + 5_400) {
            c.add(second * 1_000, [1, 2]);
        }
        let wire = c.to_wire(0).unwrap();
        assert!(wire.up.len() <= MAX_POINTS, "{}", wire.up.len());
        // 5400 seconds over 360 points: the step doubled four times.
        assert_eq!(wire.step_ms, 16_000);
        assert_eq!(wire.up.len(), 5_400usize.div_ceil(16));
        assert!(wire.up[..wire.up.len() - 1].iter().all(|&n| n == 16));
        assert_eq!(wire.up.iter().sum::<u64>(), 5_400);
        assert_eq!(wire.down.iter().sum::<u64>(), 10_800);
        // Any length stays within the cap.
        c.add(10 * 24 * 3_600 * 1_000, [5, 5]);
        let wire = c.to_wire(0).unwrap();
        assert!(wire.up.len() <= MAX_POINTS);
        assert_eq!(wire.up.iter().sum::<u64>(), 5_405);
    }

    #[test]
    fn closed_by_names_each_side() {
        use FlowEndReason as R;
        let tcp = Network::Tcp;
        assert_eq!(
            closed_by(R::Completed, tcp, Some(true)),
            Some(ClosedBy::Client)
        );
        assert_eq!(
            closed_by(R::Completed, tcp, Some(false)),
            Some(ClosedBy::Remote)
        );
        assert_eq!(closed_by(R::Completed, tcp, None), None);
        assert_eq!(
            closed_by(R::Completed, Network::Udp, None),
            Some(ClosedBy::Client)
        );
        assert_eq!(closed_by(R::IdleTimeout, tcp, None), Some(ClosedBy::Idle));
        assert_eq!(closed_by(R::Error, tcp, Some(true)), Some(ClosedBy::Error));
        for reason in [R::Closed, R::Reload, R::SelectorChanged, R::Shutdown] {
            assert_eq!(closed_by(reason, tcp, None), Some(ClosedBy::Kernel));
        }
    }
}
