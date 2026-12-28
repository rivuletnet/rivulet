//! The time to the network's own router, which tells the Wi-Fi or the cable
//! from the line behind it.
//!
//! Nothing here runs on a schedule. A burst of [`COUNT`] pings goes out when
//! something else is measured anyway: a latency test, a judgement that found
//! something, a look at the overview. At most one per [`EVERY_MS`], so a
//! busy moment costs a few hundred bytes on the local network. The answers go
//! into the hour's record ([`crate::insight`]), which gives the usual time;
//! the latest few stay in memory for the numbers of now.
use crate::engine::Inner;
use rivulet_control::types::InsightRouterState;
use rivulet_tun::DefaultRoutes;
use std::{
    collections::VecDeque,
    io,
    net::IpAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

/// Pings of a burst.
const COUNT: u16 = 4;
/// How long each waits: a router on a loaded Wi-Fi can take hundreds of
/// milliseconds, and one that needs longer counts as silent.
const TIMEOUT: Duration = Duration::from_millis(1500);
/// The least time between bursts.
const EVERY_MS: u64 = 60_000;
/// The latest answers kept, of the current network only.
const KEPT: usize = 60;

/// What the bursts on the current network found.
#[derive(Debug, Default)]
struct Found {
    network: Option<Arc<str>>,
    state: InsightRouterState,
    /// When each answer came and its time in milliseconds.
    answers: VecDeque<(u64, f64)>,
    /// When the last burst went out.
    asked_ms: u64,
}

/// The router of the current network.
#[derive(Debug, Default)]
pub(crate) struct Router(Mutex<Found>);

/// What is known of the router now.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Reading {
    pub state: InsightRouterState,
    /// The answers, oldest first.
    pub answers: Vec<(u64, f64)>,
}

/// The router and its interface's index: IPv4's, or IPv6's on a network
/// without IPv4.
fn address(routes: &DefaultRoutes) -> Option<(IpAddr, u32)> {
    [routes.ipv4.as_ref(), routes.ipv6.as_ref()]
        .into_iter()
        .flatten()
        .find_map(|i| Some((i.gateway?, i.index)))
}

impl Router {
    fn lock(&self) -> std::sync::MutexGuard<'_, Found> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// What is known on `network`.
    pub fn reading(&self, network: Option<&str>) -> Reading {
        let found = self.lock();
        if found.network.is_none() || found.network.as_deref() != network {
            return Reading::default();
        }
        Reading {
            state: found.state,
            answers: found.answers.iter().copied().collect(),
        }
    }

    /// Whether a burst on `network` is due at `now_ms`, and claims it.
    fn claim(&self, network: &str, now_ms: u64) -> bool {
        let mut found = self.lock();
        if found.network.as_deref() != Some(network) {
            *found = Found {
                network: Some(network.into()),
                ..Found::default()
            };
        } else if found.asked_ms != 0 && now_ms < found.asked_ms.saturating_add(EVERY_MS) {
            return false;
        }
        found.asked_ms = now_ms;
        true
    }

    /// Takes in what a burst on `network` at `now_ms` found; the answers to
    /// keep and how many were missing, unless the device moved on.
    fn learn(
        &self,
        network: &str,
        result: io::Result<Vec<Option<Duration>>>,
        now_ms: u64,
    ) -> Option<(Vec<f64>, u32)> {
        let mut found = self.lock();
        if found.network.as_deref() != Some(network) {
            return None;
        }
        let answers = match result {
            Ok(answers) => answers,
            Err(e) => {
                // A system that forbids it does so for good; anything else
                // may pass.
                if matches!(
                    e.kind(),
                    io::ErrorKind::PermissionDenied | io::ErrorKind::Unsupported
                ) {
                    found.state = InsightRouterState::Unsupported;
                }
                return None;
            }
        };
        let times: Vec<f64> = answers
            .iter()
            .flatten()
            .map(|d| d.as_secs_f64() * 1000.0)
            .collect();
        let missing = (answers.len() - times.len()) as u32;
        if !times.is_empty() {
            found.state = InsightRouterState::Measured;
        } else if found.answers.is_empty() {
            found.state = InsightRouterState::NoAnswer;
        }
        for ms in &times {
            if found.answers.len() == KEPT {
                found.answers.pop_front();
            }
            found.answers.push_back((now_ms, *ms));
        }
        Some((times, missing))
    }

    fn without(&self, network: &str, state: InsightRouterState) {
        let mut found = self.lock();
        *found = Found {
            network: Some(network.into()),
            state,
            ..Found::default()
        };
    }
}

impl Inner {
    /// Measures the router along with something else that is measured now,
    /// unless it was a moment ago. Returns at once.
    pub(crate) fn measure_router(&self) {
        // With the clock held still by a test, the network is made up too.
        if self.clock_held() {
            return;
        }
        let Some(network) = self.flows.network_arc() else {
            return;
        };
        let Some((address, scope)) = address(&self.env.network.current_routes()) else {
            self.router.without(&network, InsightRouterState::NoRouter);
            return;
        };
        let Some(inner) = self.weak.upgrade() else {
            return;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if !self.router.claim(&network, self.now_ms()) {
            return;
        }
        let egress = self.env.egress();
        runtime.spawn(async move {
            let changes = inner.env.network.egress.network_changes();
            let result =
                rivulet_transport::icmp::ping(&egress, address, scope, COUNT, TIMEOUT).await;
            // On another network by now: the answers are of neither.
            if inner.env.network.egress.network_changes() != changes {
                return;
            }
            let now = inner.now_ms();
            if let Some((answers, missing)) = inner.router.learn(&network, result, now) {
                inner
                    .insight
                    .record_router(&network, &answers, missing, now);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answered(ms: &[u64]) -> io::Result<Vec<Option<Duration>>> {
        Ok(ms
            .iter()
            .map(|ms| Some(Duration::from_millis(*ms)))
            .collect())
    }

    #[test]
    fn a_burst_a_minute_at_most_and_only_of_the_current_network() {
        let router = Router::default();
        assert!(router.claim("home", 1_000));
        assert!(!router.claim("home", 1_000 + EVERY_MS - 1));
        assert!(router.claim("home", 1_000 + EVERY_MS));
        assert_eq!(
            router.learn("home", answered(&[2, 3]), 5),
            Some((vec![2.0, 3.0], 0))
        );
        assert_eq!(
            router.reading(Some("home")).state,
            InsightRouterState::Measured
        );
        // Another network starts over, and a late answer of the old one is
        // dropped.
        assert!(router.claim("office", 1_001 + EVERY_MS));
        assert_eq!(router.learn("home", answered(&[2]), 6), None);
        assert_eq!(router.reading(Some("office")), Reading::default());
        assert_eq!(router.reading(Some("home")), Reading::default());
    }

    #[test]
    fn says_why_there_is_no_time() {
        let router = Router::default();
        assert!(router.claim("home", 1));
        router.learn("home", Ok(vec![None, None]), 1);
        assert_eq!(
            router.reading(Some("home")).state,
            InsightRouterState::NoAnswer
        );
        router.learn("home", Err(io::ErrorKind::PermissionDenied.into()), 2);
        assert_eq!(
            router.reading(Some("home")).state,
            InsightRouterState::Unsupported
        );
    }

    #[test]
    fn keeps_a_bounded_number_of_answers() {
        let router = Router::default();
        assert!(router.claim("home", 1));
        for i in 0..100 {
            router.learn("home", answered(&[1, 2]), i);
        }
        assert_eq!(router.reading(Some("home")).answers.len(), KEPT);
    }
}
