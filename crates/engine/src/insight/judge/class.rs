//! Which class of traffic a path does not pass: IPv6, QUIC, large packets.
//!
//! [`super::blame`] tells apart the parts connections have in common; a
//! class is what only some connections over the same path have. One of them
//! failing says little by itself: the whole path may be down. What tells
//! them apart is the same as there, others doing well meanwhile, and with
//! one path that is a matter of order: an attempt fails, then the path works
//! without the class (IPv4 connects, TCP to port 443 is answered), then an
//! attempt to another destination begins and fails as well
//! ([`Attempt::worked_since`]). In an outage nothing works between two
//! failures, and once it is over the next attempt succeeds.
//!
//! What follows from it, trying again and what overturns it is
//! [`crate::adaptation`]'s.
use rivulet_core::addr::DomainName;
use std::{net::IpAddr, time::Duration};
use tokio::time::Instant;

/// Attempts this far apart say nothing of each other.
pub(crate) const WINDOW: Duration = Duration::from_secs(300);

/// An attempt with the class: when it began, and when the path had last
/// worked without it by then.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Attempt {
    began: Instant,
    worked: Option<Instant>,
}

impl Attempt {
    /// Whether the path worked between the beginning of `earlier` and that
    /// of this one.
    fn worked_since(&self, earlier: &Self) -> bool {
        self.worked.is_some_and(|at| at >= earlier.began)
    }
}

/// A destination, by address and name; either may be unknown.
#[derive(Clone, Debug, Default)]
pub(crate) struct Destination {
    pub ip: Option<IpAddr>,
    pub name: Option<DomainName>,
}

impl Destination {
    /// Whether the two are known to be the same destination.
    fn same(&self, other: &Self) -> bool {
        matches!((self.ip, other.ip), (Some(a), Some(b)) if a == b)
            || matches!((&self.name, &other.name), (Some(a), Some(b)) if a == b)
    }
}

/// What connections showed of a class over a path.
#[derive(Debug, Default)]
pub(crate) struct Class {
    /// The two most recent distinct destinations it failed for, since it
    /// last passed.
    failures: Vec<(Destination, Attempt)>,
    /// When the path last worked without it.
    worked: Option<Instant>,
}

impl Class {
    /// The path worked without it.
    pub fn worked(&mut self) {
        self.worked = Some(Instant::now());
    }

    pub fn last_worked(&self) -> Option<Instant> {
        self.worked
    }

    /// An attempt with it begins.
    pub fn attempt(&self) -> Attempt {
        Attempt {
            began: Instant::now(),
            worked: self.worked,
        }
    }

    /// It passed: what failed before says nothing any more.
    pub fn passed(&mut self) {
        self.failures.clear();
    }

    /// Nothing is known of it, as on another network.
    pub fn forget(&mut self) {
        *self = Self::default();
    }

    /// Records `destination` among the latest within the window: one that
    /// is the same as an earlier one replaces it, adding what is known of
    /// it.
    fn record(&mut self, mut destination: Destination, attempt: Attempt) {
        self.failures.retain(|(prior, at)| {
            if !prior.same(&destination) {
                return attempt.began.duration_since(at.began) <= WINDOW;
            }
            destination.ip = destination.ip.or(prior.ip);
            destination.name = destination.name.take().or_else(|| prior.name.clone());
            false
        });
        if self.failures.len() == 2 {
            self.failures.remove(0);
        }
        self.failures.push((destination, attempt));
    }

    /// `attempt` failed. Whether the class is to blame: it failed for two
    /// distinct destinations, and the path worked in between.
    pub fn failed(&mut self, destination: Destination, attempt: Attempt) -> bool {
        self.record(destination, attempt);
        matches!(&self.failures[..], [(_, first), (_, second)] if second.worked_since(first))
    }

    /// `destination` failed with it and was reached without it right after:
    /// that the path works is proven each time. Whether two did.
    pub fn rescued(&mut self, destination: Destination) -> bool {
        self.record(destination, self.attempt());
        self.failures.len() == 2
    }
}
