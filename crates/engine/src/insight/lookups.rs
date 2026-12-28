//! What the DNS servers answered in an interval: the questions each was
//! asked, those it did not answer, and how long its answers took.
//!
//! Only questions that left the kernel count: an answer from the cache, a
//! hosts file or a FakeIP range says nothing about a server. One that was
//! given up because another server answered first does not count either.
use super::{
    Insight,
    codec::{self, Reader, Writer},
    hist::Hist,
    store::{Strings, Table},
};
use rivulet_control::types::InsightExportLookups;
use std::{collections::HashMap, io, sync::Arc};

/// Servers and ways to them an interval keeps; the rest is not counted.
const SLOT_SERVERS: usize = 32;

/// A DNS server on a network, by the way it was asked.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct Server {
    pub network: Arc<str>,
    pub server: Arc<str>,
    /// The outbound the questions left through, if known.
    pub outbound: Option<Arc<str>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Answers {
    pub asked: u64,
    /// No answer, or one that says the server could not find out.
    pub failed: u64,
    /// How long the answers took.
    pub took: Hist,
}

impl Answers {
    fn add(&mut self, took_ms: Option<f64>) {
        self.asked += 1;
        match took_ms {
            Some(ms) => self.took.add_ms(ms, 1),
            None => self.failed += 1,
        }
    }
    fn merge(&mut self, other: &Answers) {
        self.asked += other.asked;
        self.failed += other.failed;
        self.took.merge(&other.took, 1);
    }
}

/// The servers asked in an interval.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Lookups(HashMap<Server, Answers>);

impl Lookups {
    pub(super) fn estimated_bytes(&self) -> usize {
        self.0.capacity() * size_of::<(Server, Answers)>()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    fn add(&mut self, server: Server, took_ms: Option<f64>) {
        if self.0.len() < SLOT_SERVERS || self.0.contains_key(&server) {
            self.0.entry(server).or_default().add(took_ms);
        }
    }
    pub fn merge(&mut self, other: Lookups) {
        for (server, answers) in other.0 {
            self.0.entry(server).or_default().merge(&answers);
        }
    }
    pub fn add_strings<'a>(&'a self, strings: &mut Strings<'a>) {
        for server in self.0.keys() {
            strings.add(&server.network);
            strings.add(&server.server);
            if let Some(outbound) = &server.outbound {
                strings.add(outbound);
            }
        }
    }
    pub fn encode(&self, w: &mut Writer, strings: &Strings<'_>) {
        w.uint(self.0.len() as u64);
        for (server, answers) in &self.0 {
            strings.encode_str(w, &server.network);
            strings.encode_str(w, &server.server);
            strings.encode_opt(w, server.outbound.as_deref());
            w.uint(answers.asked);
            w.uint(answers.failed);
            answers.took.encode(w);
        }
    }
    pub fn decode(r: &mut Reader<'_>, table: &Table) -> io::Result<Self> {
        let mut lookups = HashMap::new();
        for _ in 0..r.index(SLOT_SERVERS + 1)? {
            let server = Server {
                network: table.decode_str(r)?,
                server: table.decode_str(r)?,
                outbound: table.decode_opt(r)?,
            };
            let answers = Answers {
                asked: r.uint()?,
                failed: r.uint()?,
                took: Hist::decode(r)?,
            };
            if answers.failed > answers.asked {
                return Err(codec::corrupt("lookup failure count"));
            }
            lookups.insert(server, answers);
        }
        Ok(Self(lookups))
    }
    pub fn export(&self) -> Vec<InsightExportLookups> {
        let mut servers: Vec<_> = self.0.iter().collect();
        servers.sort_by(|a, b| a.0.cmp(b.0));
        servers
            .into_iter()
            .map(|(server, answers)| {
                let (first, counts) = answers.took.run().unwrap_or_default();
                InsightExportLookups {
                    network: server.network.to_string(),
                    server: server.server.to_string(),
                    outbound: server.outbound.as_deref().map(str::to_owned),
                    asked: answers.asked,
                    failed: answers.failed,
                    first_bucket: first as u32,
                    counts: counts.iter().map(|&c| u64::from(c)).collect(),
                }
            })
            .collect()
    }
}

impl Insight {
    /// Counts a question to `server` that ended at `now_ms`: how long its
    /// answer took, or none.
    pub fn record_lookup(&self, server: Server, took_ms: Option<f64>, now_ms: u64) {
        let mut state = self.state.lock().unwrap();
        if state.detached {
            return;
        }
        self.roll(&mut state, now_ms);
        state.slot.lookups.add(server, took_ms);
    }
}
