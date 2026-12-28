//! What is usual on the network the device is on: how long the way to each
//! node takes and what it loses, how long each site takes to answer through
//! each way, and whether it works at all.
//!
//! It is made of the reference ([`super::reference`]) and the hours not
//! merged into it yet, whenever the interval files are written: a table small
//! enough to look into for every connection.
use super::super::{
    ANSWER, CONNECTED_STAGE, Key, MIN_SAMPLES, NODE_STAGE, SCALE, Subject, Tally, Transport,
    hist::Hist,
};
use super::SILENT_MS;
use std::{collections::HashMap, sync::Arc};

/// A usual time, in milliseconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Usually {
    pub median: f64,
    /// Nine of ten take no longer.
    pub p90: f64,
    /// More than one in a hundred take [`SILENT_MS`] or longer: requests are
    /// held there until there is something to say, and how many are at a
    /// moment depends on what is open, not on the network.
    pub holds: bool,
}

/// One connection took clearly longer at least this many times the usual
/// median: one bucket of the histograms is 26 % wide.
pub(super) const RATIO: f64 = 1.5;
/// And at least this much longer. The jitter of single round trips of tens
/// of milliseconds is as large as they are, and nobody notices: with 30 or
/// 50, two or three of 39 quiet runs of the lab were blamed on something,
/// with 100 one.
pub(super) const EXTRA_MS: f64 = 100.0;

impl Usually {
    fn of(hist: &Hist) -> Option<Self> {
        if hist.total() < MIN_SAMPLES * u64::from(SCALE) {
            return None;
        }
        Some(Usually {
            median: hist.quantile(0.5)?,
            p90: hist.quantile(0.9)?,
            holds: hist.at_least_ms(f64::from(SILENT_MS)) * 100 > hist.total(),
        })
    }
    /// `ms` is clearly more than that.
    pub fn exceeded(self, ms: f64) -> bool {
        ms > self.p90
            && ms >= RATIO * self.median
            && ms - self.median >= EXTRA_MS
            && !(self.holds && ms >= f64::from(SILENT_MS))
    }
}

/// A site through a way, or a DNS server.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct OfSite {
    /// Connecting to it directly.
    pub connect: Option<Usually>,
    /// From a request to its answer.
    pub answer: Option<Usually>,
    /// The share that fails, of enough.
    pub failing: Option<f64>,
    /// It is known to work: no more than one in ten fail.
    pub works: bool,
}

/// All that goes through an outbound.
#[derive(Debug, Default)]
pub(crate) struct OfWay {
    /// A round trip to the node.
    pub path: Option<Usually>,
    /// The share of the segments lost or out of order, had one more been.
    pub loss: Option<f64>,
    /// Over TCP and over QUIC, which answers sooner or not at all.
    sites: [HashMap<Arc<str>, OfSite>; 2],
    servers: HashMap<Arc<str>, OfSite>,
}

/// What is usual, by outbound.
#[derive(Debug, Default)]
pub(crate) struct Usual(HashMap<Arc<str>, OfWay>);

/// Collects tallies of one network.
#[derive(Default)]
pub(super) struct Gather {
    ways: HashMap<Arc<str>, Tally>,
    sites: HashMap<(Arc<str>, Subject, bool), Tally>,
}

impl Gather {
    pub fn add(&mut self, key: &Key, tally: &Tally) {
        let Some(outbound) = &key.outbound else {
            return;
        };
        if key.subject == Subject::Other {
            return;
        }
        let quic = key.transport == Transport::Udp;
        if key.subject.name().is_some() {
            self.sites
                .entry((outbound.clone(), key.subject.clone(), quic))
                .or_default()
                .merge(tally, 1);
        }
        if !quic && !matches!(key.subject, Subject::Server(_)) {
            self.ways
                .entry(outbound.clone())
                .or_default()
                .merge(tally, 1);
        }
    }
    pub fn finish(self) -> Usual {
        let mut usual = Usual::default();
        let time = |tally: &Tally, stage| tally.stages.get(stage).and_then(Usually::of);
        let one = u64::from(SCALE);
        for (outbound, tally) in self.ways {
            usual.0.insert(
                outbound,
                OfWay {
                    path: time(&tally, NODE_STAGE),
                    loss: (tally.segments > 0)
                        .then(|| (tally.lost + one) as f64 / (tally.segments + one) as f64),
                    ..OfWay::default()
                },
            );
        }
        for ((outbound, subject, quic), tally) in self.sites {
            let failing = tally
                .enough()
                .then(|| super::rate(tally.failed(), tally.flows));
            let of = OfSite {
                connect: time(&tally, CONNECTED_STAGE),
                answer: Usually::of(&tally.answer),
                failing,
                works: failing.is_some_and(|rate| rate <= super::blame::USUAL_BAD),
            };
            let way = usual.0.entry(outbound).or_default();
            match subject {
                Subject::Server(name) => way.servers.insert(name, of),
                Subject::Domain(name) => way.sites[usize::from(quic)].insert(name, of),
                _ => None,
            };
        }
        usual
    }
}

impl Usual {
    pub fn way(&self, outbound: &str) -> Option<&OfWay> {
        self.0.get(outbound)
    }
    pub fn site(&self, outbound: &str, key: &Key) -> OfSite {
        let way = self.0.get(outbound);
        way.and_then(|way| match &key.subject {
            Subject::Domain(name) => {
                way.sites[usize::from(key.transport == Transport::Udp)].get(name)
            }
            Subject::Server(name) => way.servers.get(name),
            _ => None,
        })
        .copied()
        .unwrap_or_default()
    }
    /// What takes how long at `stage` usually, of what `key` is of through
    /// `outbound`.
    pub fn time(&self, outbound: &str, key: &Key, stage: usize) -> Option<Usually> {
        match stage {
            NODE_STAGE => self.way(outbound)?.path,
            CONNECTED_STAGE => self.site(outbound, key).connect,
            ANSWER => self.site(outbound, key).answer,
            _ => None,
        }
    }
}
